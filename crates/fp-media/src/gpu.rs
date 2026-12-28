//! Hardware decoding on a PC, by FFmpeg's decoders for its GPU: with Vulkan
//! ([`crate::vulkan`]) where the renderer draws a picture from the image it
//! was decoded into, and on Windows with Direct3D 11 (`crate::d3d11`) for
//! what that doesn't decode.

use crate::frame::{Lent, set_shared};
use crate::{Error, Result, check};
use fp_ffmpeg_sys as ff;
use std::ffi::CStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Pictures the player queues ahead: each has memory of its own, not some the
/// decoder waits for, and a PC has other work that can hold it up.
pub(crate) const SHARED_QUEUE: usize = 6;

/// How a GPU is asked to decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    Vulkan,
    #[cfg(windows)]
    Direct3d,
}

impl Way {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Way::Vulkan => "vulkan",
            #[cfg(windows)]
            Way::Direct3d => "d3d11",
        }
    }

    /// The format of its pictures.
    fn format(self) -> ff::AVPixelFormat {
        match self {
            Way::Vulkan => ff::AV_PIX_FMT_VULKAN,
            #[cfg(windows)]
            Way::Direct3d => ff::AV_PIX_FMT_D3D11,
        }
    }
}

/// The ways to decode `codec`, the best first, and the FFmpeg decoder that
/// does. Its AV1 decoder has no other way, unlike the others.
pub(crate) fn ways(codec: ff::AVCodecID) -> (&'static [Way], &'static CStr) {
    const ALL: &[Way] = &[
        Way::Vulkan,
        #[cfg(windows)]
        Way::Direct3d,
    ];
    #[cfg(windows)]
    const DIRECT3D: &[Way] = &[Way::Direct3d];
    match codec {
        ff::AV_CODEC_ID_H264 => (ALL, c"h264"),
        ff::AV_CODEC_ID_HEVC => (ALL, c"hevc"),
        ff::AV_CODEC_ID_AV1 => (ALL, c"av1"),
        #[cfg(windows)]
        ff::AV_CODEC_ID_VP9 => (DIRECT3D, c"vp9"),
        #[cfg(windows)]
        ff::AV_CODEC_ID_MPEG2VIDEO => (DIRECT3D, c"mpeg2video"),
        // Not WMV3 as well: some of its files come out garbled, as they do
        // from FFmpeg's own tools.
        #[cfg(windows)]
        ff::AV_CODEC_ID_VC1 => (DIRECT3D, c"vc1"),
        _ => (&[], c""),
    }
}

/// Whether [`ways`] has one for the codec FFmpeg calls `name` that a Frame's
/// decoder doesn't take, in 8 bits or, with `ten_bit`, in 10.
pub(crate) fn takes_besides(name: &str, ten_bit: bool) -> bool {
    cfg!(windows)
        && match name {
            "vp9" => true,
            "mpeg2video" | "vc1" => !ten_bit,
            _ => false,
        }
}

/// Whether the GPU decodes 8-bit AV1.
pub(crate) fn has_av1() -> bool {
    #[cfg(windows)]
    return crate::d3d11::has_av1();
    #[cfg(not(windows))]
    crate::vulkan::has_av1()
}

enum Api {
    Vulkan(crate::vulkan::Gpu),
    #[cfg(windows)]
    Direct3d(crate::d3d11::Gpu),
}

/// What FFmpeg asks for while it decodes.
struct Asked {
    /// The format wanted.
    format: ff::AVPixelFormat,
    /// Set when FFmpeg found it can't decode the stream on the GPU after all.
    refused: AtomicBool,
}

/// The GPU's side of one FFmpeg decoder.
pub(crate) struct Gpu {
    api: Api,
    pub(crate) way: Way,
    asked: Box<Asked>,
    /// Pictures go to the renderer, which can read shared ones.
    pub(crate) share: bool,
}

impl Gpu {
    /// Gets the GPU ready for the stream `par`, or says why it can't decode
    /// it this way.
    pub(crate) fn open(way: Way, par: &ff::AVCodecParameters) -> Result<Gpu> {
        Ok(Gpu {
            api: match way {
                Way::Vulkan => Api::Vulkan(crate::vulkan::Gpu::open(par)?),
                #[cfg(windows)]
                Way::Direct3d => Api::Direct3d(crate::d3d11::Gpu::open(par)?),
            },
            way,
            asked: Box::new(Asked {
                format: way.format(),
                refused: AtomicBool::new(false),
            }),
            share: false,
        })
    }

    /// Has `ctx`, not opened yet, decode on the GPU, while this lives.
    ///
    /// # Safety
    /// `ctx` is a decoder's context, closed before this is dropped.
    pub(crate) unsafe fn attach(&self, ctx: *mut ff::AVCodecContext) -> Result<()> {
        let device = match &self.api {
            Api::Vulkan(g) => g.ffmpeg(),
            #[cfg(windows)]
            Api::Direct3d(g) => g.ffmpeg(),
        };
        // SAFETY: as above; `asked` is boxed, so it stays where it is.
        unsafe {
            (*ctx).hw_device_ctx = ff::av_buffer_ref(device);
            if (*ctx).hw_device_ctx.is_null() {
                return Err(Error::Unsupported("out of memory".into()));
            }
            (*ctx).opaque = (&raw const *self.asked).cast_mut().cast();
            (*ctx).get_format = Some(pick_format);
            // More would each hold on to pictures and decode no faster.
            (*ctx).thread_count = 1;
        }
        Ok(())
    }

    /// Whether FFmpeg found it can't decode the stream on the GPU.
    pub(crate) fn refused(&self) -> bool {
        self.asked.refused.load(Ordering::Relaxed)
    }

    /// Replaces a picture of the decoder's with one for the renderer, or a
    /// copy in memory.
    ///
    /// # Safety
    /// `frame` holds a decoded frame.
    pub(crate) unsafe fn take(&mut self, frame: *mut ff::AVFrame) -> Result<()> {
        // SAFETY: valid frames; each new one is moved into `frame` or freed.
        unsafe {
            if (*frame).format != self.asked.format {
                return Ok(());
            }
            // FFmpeg takes only the right and bottom edges off these.
            if (*frame).crop_left != 0 || (*frame).crop_top != 0 {
                return Err(Error::Unsupported(
                    "a picture cropped at the left or top".into(),
                ));
            }
            let mut to = ff::av_frame_alloc();
            if to.is_null() {
                return Err(Error::Unsupported("out of memory for a frame".into()));
            }
            let taken = self
                .hand_over(&*frame, to)
                .and_then(|()| check(ff::av_frame_copy_props(to, frame), "frame copy props"));
            if taken.is_ok() {
                ff::av_frame_unref(frame);
                ff::av_frame_move_ref(frame, to);
            }
            ff::av_frame_free(&mut to);
            taken.map(drop)
        }
    }

    /// # Safety
    /// `from` is a frame of the decoder's, `to` an empty one.
    unsafe fn hand_over(&mut self, from: &ff::AVFrame, to: *mut ff::AVFrame) -> Result<()> {
        if self.share && crate::decode::shared_frames() {
            // SAFETY: as above.
            let lent = unsafe { self.lend(from) };
            match lent {
                Ok(lent) => {
                    let size = (from.width as u32, from.height as u32);
                    // SAFETY: `to` is an empty frame.
                    return unsafe { set_shared(&mut *to, Box::new(lent), size) };
                }
                Err(e) => {
                    log::warn!("sharing the decoder's pictures: {e}; copying them instead");
                    self.share = false;
                }
            }
        }
        // SAFETY: as above.
        unsafe {
            check(
                ff::av_hwframe_transfer_data(to, from, 0),
                "copy from the GPU",
            )
        }
        .map(drop)
    }

    /// # Safety
    /// `from` is a frame of the decoder's.
    unsafe fn lend(&mut self, from: &ff::AVFrame) -> Result<Lent> {
        // SAFETY: as above.
        unsafe {
            match &mut self.api {
                Api::Vulkan(g) => g.lend(from),
                #[cfg(windows)]
                Api::Direct3d(g) => g.lend(from),
            }
        }
    }
}

/// FFmpeg asks which of the formats it can decode to it should take: the
/// GPU's, or none, as another decoder does it better in software.
unsafe extern "C" fn pick_format(
    ctx: *mut ff::AVCodecContext,
    mut formats: *const ff::AVPixelFormat,
) -> ff::AVPixelFormat {
    // SAFETY: a list ending in NONE, and what `attach` put there.
    unsafe {
        let asked = &*(*ctx).opaque.cast::<Asked>();
        while *formats != ff::AV_PIX_FMT_NONE {
            if *formats == asked.format {
                return asked.format;
            }
            formats = formats.add(1);
        }
        asked.refused.store(true, Ordering::Relaxed);
    }
    ff::AV_PIX_FMT_NONE
}

/// Names a buffer, or a set of them.
pub(crate) fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
