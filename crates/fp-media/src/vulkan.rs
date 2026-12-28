//! Hardware decoding on the renderer's own Vulkan device: it draws a picture
//! from the image the decoder wrote, with nothing copied, as the Frame's
//! renderer reads its decoder's buffers.
//!
//! The decoder reads its older pictures while it makes new ones, and the
//! renderer may be drawing one of them. So the images stay in the general
//! layout, which both read at once (`tools/ffmpeg-vulkan.patch` has FFmpeg
//! do so), and only what writes one has to be waited for.

use crate::frame::Lent;
use crate::gpu::next_id;
use crate::{Error, PixelLayout, Result, SharedPicture, check};
use ash::{ext, khr, vk};
use fp_core::sync::lock;
use fp_ffmpeg_sys as ff;
use std::any::Any;
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int};
use std::sync::{Arc, Mutex, Weak};

/// How long the GPU may take to decode a picture before it counts as hung.
const DECODE_NS: u64 = 2_000_000_000;

/// NVIDIA's PCI vendor.
const NVIDIA: u32 = 0x10de;

/// The first PCI device of NVIDIA's Blackwell GPUs (RTX 50). Their drivers
/// leave parts of older pictures in H.264 decoded with Vulkan, and Direct3D
/// doesn't: <https://bugzilla.mozilla.org/show_bug.cgi?id=2105037>.
const BLACKWELL: u32 = 0x2900;

/// The renderer's device, made to decode as well.
pub struct RendererDevice {
    pub entry: ash::Entry,
    pub instance: ash::Instance,
    pub physical: vk::PhysicalDevice,
    pub device: ash::Device,
    /// The extensions the device was made with.
    pub extensions: Vec<&'static CStr>,
    /// The queue family the renderer draws with.
    pub graphics: u32,
    /// Queue families of which the first queue is the decoder's alone: one
    /// that computes, and one that decodes.
    pub compute: u32,
    pub decode: u32,
    /// Keeps the device alive for pictures that outlive the renderer.
    pub keep: Arc<dyn Any + Send + Sync>,
}

/// The renderer's device as every decoder shares it, so that they take turns
/// on its queues.
struct Device {
    renderer: Weak<RendererDevice>,
    ffmpeg: Buffer,
}

static DEVICE: Mutex<Option<Device>> = Mutex::new(None);

/// Decodes on `device`, while it lives, what it can.
pub fn set_decoder_device(device: Option<&Arc<RendererDevice>>) {
    let made = device.and_then(|d| match ffmpeg_device(d) {
        Ok(ffmpeg) => Some(Device {
            renderer: Arc::downgrade(d),
            ffmpeg,
        }),
        Err(e) => {
            log::warn!("decoding with Vulkan: {e}");
            None
        }
    });
    *lock(&DEVICE) = made;
}

/// The renderer's device and FFmpeg's reference to it.
fn device() -> Result<(Arc<RendererDevice>, Buffer)> {
    let mut device = lock(&DEVICE);
    if let Some(d) = device.as_ref() {
        if let Some(renderer) = d.renderer.upgrade() {
            return Ok((renderer, d.ffmpeg.another()?));
        }
        *device = None;
    }
    Err(Error::Unsupported(
        "the renderer's GPU has no Vulkan video".into(),
    ))
}

/// A reference to something of FFmpeg's.
struct Buffer(*mut ff::AVBufferRef);

// SAFETY: FFmpeg counts references atomically.
unsafe impl Send for Buffer {}

impl Buffer {
    fn another(&self) -> Result<Buffer> {
        // SAFETY: a live reference.
        let b = unsafe { ff::av_buffer_ref(self.0) };
        if b.is_null() {
            return Err(Error::HardwareMemory("out of memory".into()));
        }
        Ok(Buffer(b))
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: our own reference.
        unsafe { ff::av_buffer_unref(&mut self.0) };
    }
}

type LockQueue = unsafe extern "C" fn(*mut ff::AVHWDeviceContext, u32, u32);

/// `AVVulkanDeviceQueueFamily`, from FFmpeg's `hwcontext_vulkan.h`, as the
/// other two here.
#[repr(C)]
struct QueueFamily {
    index: c_int,
    queues: c_int,
    flags: vk::QueueFlags,
    codecs: vk::VideoCodecOperationFlagsKHR,
}

/// `AVVulkanDeviceContext`.
#[repr(C)]
struct FfmpegDevice {
    alloc: *const vk::AllocationCallbacks<'static>,
    get_proc_addr: vk::PFN_vkGetInstanceProcAddr,
    instance: vk::Instance,
    physical: vk::PhysicalDevice,
    device: vk::Device,
    features: vk::PhysicalDeviceFeatures2<'static>,
    instance_extensions: *const *const c_char,
    instance_extensions_len: c_int,
    device_extensions: *const *const c_char,
    device_extensions_len: c_int,
    /// Family and number of queues: graphics, transfer, compute, encoding
    /// and decoding. FFmpeg still asks for them, besides `families`.
    fixed_families: [[c_int; 2]; 5],
    lock_queue: Option<LockQueue>,
    unlock_queue: Option<LockQueue>,
    families: [QueueFamily; 64],
    families_len: c_int,
}

/// `AVVkFrame`, up to what is read here.
#[repr(C)]
struct FfmpegFrame {
    images: [vk::Image; 8],
    tiling: vk::ImageTiling,
    memory: [vk::DeviceMemory; 8],
    size: [usize; 8],
    flags: vk::MemoryPropertyFlags,
    access: [vk::AccessFlags; 8],
    layouts: [vk::ImageLayout; 8],
    semaphores: [vk::Semaphore; 8],
    semaphore_values: [u64; 8],
}

// Where FFmpeg 7.1 has them.
const _: () = {
    use std::mem::offset_of;
    assert!(offset_of!(FfmpegDevice, device_extensions) == 296);
    assert!(offset_of!(FfmpegDevice, lock_queue) == 352);
    assert!(offset_of!(FfmpegDevice, families_len) == 1392);
    assert!(offset_of!(FfmpegFrame, layouts) == 236);
    assert!(offset_of!(FfmpegFrame, semaphore_values) == 336);
};

/// What FFmpeg's device uses for as long as it lives.
struct Kept {
    _device: Arc<dyn Any + Send + Sync>,
    extensions: Vec<*const c_char>,
}

unsafe extern "C" fn free_kept(ctx: *mut ff::AVHWDeviceContext) {
    // SAFETY: the Box `ffmpeg_device` leaked, freed once, with the device.
    drop(unsafe { Box::from_raw((*ctx).user_opaque.cast::<Kept>()) });
}

/// FFmpeg's device over the renderer's.
fn ffmpeg_device(d: &RendererDevice) -> Result<Buffer> {
    // SAFETY: a fresh context, filled in before it is initialised.
    unsafe {
        let buf = ff::av_hwdevice_ctx_alloc(ff::AV_HWDEVICE_TYPE_VULKAN);
        if buf.is_null() {
            return Err(Error::Unsupported("FFmpeg has no Vulkan".into()));
        }
        let buf = Buffer(buf);
        let ctx = (*buf.0).data.cast::<ff::AVHWDeviceContext>();
        let kept = Box::new(Kept {
            _device: d.keep.clone(),
            extensions: d.extensions.iter().map(|e| e.as_ptr()).collect(),
        });
        let v = &mut *(*ctx).hwctx.cast::<FfmpegDevice>();
        v.get_proc_addr = d.entry.static_fn().get_instance_proc_addr;
        v.instance = d.instance.handle();
        v.physical = d.physical;
        v.device = d.device.handle();
        v.features.s_type = vk::StructureType::PHYSICAL_DEVICE_FEATURES_2;
        v.device_extensions = kept.extensions.as_ptr();
        v.device_extensions_len = kept.extensions.len() as c_int;
        let family = |index: u32, flags| QueueFamily {
            index: index as c_int,
            queues: 1,
            flags,
            codecs: vk::VideoCodecOperationFlagsKHR::empty(),
        };
        // The images are shared among these. Nothing FFmpeg does here needs
        // a graphics queue, so it never takes the renderer's.
        let families = [
            family(d.graphics, vk::QueueFlags::GRAPHICS),
            family(
                d.compute,
                vk::QueueFlags::COMPUTE | vk::QueueFlags::TRANSFER,
            ),
            family(d.decode, vk::QueueFlags::VIDEO_DECODE_KHR),
        ];
        v.families_len = families.len() as c_int;
        for (to, from) in v.families.iter_mut().zip(families) {
            *to = from;
        }
        let (compute, decode) = (d.compute as c_int, d.decode as c_int);
        v.fixed_families = [[-1, 0], [compute, 1], [compute, 1], [-1, 0], [decode, 1]];
        (*ctx).user_opaque = Box::into_raw(kept).cast();
        (*ctx).free = Some(free_kept);
        check(ff::av_hwdevice_ctx_init(buf.0), "Vulkan in FFmpeg")?;
        Ok(buf)
    }
}

/// The largest picture the GPU decodes of streams like `par`.
fn largest(d: &RendererDevice, par: &ff::AVCodecParameters) -> Result<vk::Extent2D> {
    use vk::{
        VideoChromaSubsamplingFlagsKHR as Chroma, VideoCodecOperationFlagsKHR as Codec,
        VideoComponentBitDepthFlagsKHR as Depth,
    };
    const HALF: Chroma = Chroma::TYPE_420;
    const FULL: Chroma = Chroma::TYPE_444;
    let (depth, chroma) = match par.format {
        ff::AV_PIX_FMT_NONE | ff::AV_PIX_FMT_YUV420P | ff::AV_PIX_FMT_YUVJ420P => {
            (Depth::TYPE_8, HALF)
        }
        ff::AV_PIX_FMT_YUV420P10LE => (Depth::TYPE_10, HALF),
        ff::AV_PIX_FMT_YUV420P12LE => (Depth::TYPE_12, HALF),
        ff::AV_PIX_FMT_YUV444P | ff::AV_PIX_FMT_YUVJ444P => (Depth::TYPE_8, FULL),
        ff::AV_PIX_FMT_YUV444P10LE => (Depth::TYPE_10, FULL),
        ff::AV_PIX_FMT_YUV444P12LE => (Depth::TYPE_12, FULL),
        _ => {
            return Err(Error::Unsupported(
                "no Vulkan decoder has this format".into(),
            ));
        }
    };
    let main = match (depth, chroma) {
        (Depth::TYPE_8, HALF) => ff::AV_PROFILE_HEVC_MAIN,
        (Depth::TYPE_10, HALF) => ff::AV_PROFILE_HEVC_MAIN_10,
        _ => ff::AV_PROFILE_HEVC_REXT,
    };
    // Measuring how bright an HDR picture is takes its chroma as half size.
    let hdr = matches!(
        par.color_trc,
        ff::AVCOL_TRC_SMPTE2084 | ff::AVCOL_TRC_ARIB_STD_B67
    );
    if chroma == FULL && (hdr || !d.extensions.contains(&ext::ycbcr_2plane_444_formats::NAME)) {
        return Err(Error::Unsupported(
            "chroma of full size isn't drawn from Vulkan's images here".into(),
        ));
    }
    let (codec, extension) = match par.codec_id {
        ff::AV_CODEC_ID_H264 => (Codec::DECODE_H264, khr::video_decode_h264::NAME),
        ff::AV_CODEC_ID_HEVC => (Codec::DECODE_H265, khr::video_decode_h265::NAME),
        ff::AV_CODEC_ID_AV1 => (Codec::DECODE_AV1, khr::video_decode_av1::NAME),
        _ => {
            return Err(Error::Unsupported(
                "no Vulkan decoder for this codec".into(),
            ));
        }
    };
    let unsupported = || Error::Unsupported("this GPU's Vulkan doesn't decode this codec".into());
    if !d.extensions.contains(&extension) {
        return Err(unsupported());
    }
    // SAFETY: the device's own GPU.
    let gpu = unsafe { d.instance.get_physical_device_properties(d.physical) };
    if codec == Codec::DECODE_H264 && gpu.vendor_id == NVIDIA && gpu.device_id >= BLACKWELL {
        return Err(Error::Unsupported(
            "this GPU's Vulkan decodes H.264 wrongly".into(),
        ));
    }
    // What FFmpeg asks for once it has read the stream.
    let mut h264 = vk::VideoDecodeH264ProfileInfoKHR::default()
        .std_profile_idc(vk::native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH);
    let mut h265 = vk::VideoDecodeH265ProfileInfoKHR::default().std_profile_idc(main as _);
    let mut av1 = vk::VideoDecodeAV1ProfileInfoKHR::default()
        .std_profile(vk::native::StdVideoAV1Profile_STD_VIDEO_AV1_PROFILE_MAIN)
        .film_grain_support(true);
    let mut h264_caps = vk::VideoDecodeH264CapabilitiesKHR::default();
    let mut h265_caps = vk::VideoDecodeH265CapabilitiesKHR::default();
    let mut av1_caps = vk::VideoDecodeAV1CapabilitiesKHR::default();
    let mut decode = vk::VideoDecodeCapabilitiesKHR::default();
    let profile = vk::VideoProfileInfoKHR::default()
        .video_codec_operation(codec)
        .chroma_subsampling(chroma)
        .luma_bit_depth(depth)
        .chroma_bit_depth(depth);
    let caps = vk::VideoCapabilitiesKHR::default().push_next(&mut decode);
    let (profile, mut caps) = match codec {
        Codec::DECODE_H264 => (profile.push_next(&mut h264), caps.push_next(&mut h264_caps)),
        Codec::DECODE_H265 => (profile.push_next(&mut h265), caps.push_next(&mut h265_caps)),
        _ => (profile.push_next(&mut av1), caps.push_next(&mut av1_caps)),
    };
    let video = khr::video_queue::Instance::new(&d.entry, &d.instance);
    // SAFETY: the device's own GPU, and chains of initialised structs.
    unsafe {
        (video.fp().get_physical_device_video_capabilities_khr)(d.physical, &profile, &mut caps)
    }
    .result()
    .map_err(|_| unsupported())?;
    Ok(caps.max_coded_extent)
}

/// Whether the GPU decodes 8-bit AV1.
#[cfg(not(windows))]
pub(crate) fn has_av1() -> bool {
    let Ok((renderer, _)) = device() else {
        return false;
    };
    // SAFETY: a plain structure, which may be all zero.
    let mut par: ff::AVCodecParameters = unsafe { std::mem::zeroed() };
    (par.codec_id, par.format) = (ff::AV_CODEC_ID_AV1, ff::AV_PIX_FMT_YUV420P);
    largest(&renderer, &par).is_ok()
}

/// The GPU's side of one FFmpeg decoder.
pub(crate) struct Gpu {
    renderer: Arc<RendererDevice>,
    ffmpeg: Buffer,
    set: Option<Set>,
}

/// The images a decoder writes in turn.
struct Set {
    /// Keeps the images, and with them their handles, from being used for
    /// others.
    frames: Buffer,
    id: u64,
    /// The names of those seen.
    buffers: HashMap<vk::Image, u64>,
}

impl Gpu {
    /// Gets the GPU ready for the stream `par`, or says why it can't decode
    /// it.
    pub(crate) fn open(par: &ff::AVCodecParameters) -> Result<Gpu> {
        let (renderer, ffmpeg) = device()?;
        let most = largest(&renderer, par)?;
        if par.width.max(0) as u32 > most.width || par.height.max(0) as u32 > most.height {
            return Err(Error::HardwareTooBig(format!(
                "{}x{}",
                par.width, par.height
            )));
        }
        Ok(Gpu {
            renderer,
            ffmpeg,
            set: None,
        })
    }

    /// FFmpeg's reference to the device, which stays this one's.
    pub(crate) fn ffmpeg(&self) -> *mut ff::AVBufferRef {
        self.ffmpeg.0
    }

    /// Gives the renderer the image a picture is in, once it is decoded.
    ///
    /// # Safety
    /// `from` is a frame of the decoder's.
    pub(crate) unsafe fn lend(&mut self, from: &ff::AVFrame) -> Result<Lent> {
        // SAFETY: a Vulkan frame has its images in the first pointer and
        // what they were made as with it. Only this decoder changes them,
        // which this thread runs.
        let (picture, made) = unsafe {
            let made = (*from.hw_frames_ctx).data.cast::<ff::AVHWFramesContext>();
            (&*from.data[0].cast::<FfmpegFrame>(), &*made)
        };
        let layout = match made.sw_format {
            // The renderer reads chroma of any size.
            ff::AV_PIX_FMT_NV12 | ff::AV_PIX_FMT_NV24 => PixelLayout::Nv12,
            // 12 bits are in the high ones too, so they read as 10 with more
            // between.
            ff::AV_PIX_FMT_P010LE
            | ff::AV_PIX_FMT_P012LE
            | ff::AV_PIX_FMT_P410LE
            | ff::AV_PIX_FMT_P412LE => PixelLayout::P010,
            other => {
                return Err(Error::Unsupported(format!("images of format {other}")));
            }
        };
        let semaphores = [picture.semaphores[0]];
        let values = [picture.semaphore_values[0]];
        let wait = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        // SAFETY: the picture's semaphore, which lives as long as it does.
        unsafe { self.renderer.device.wait_semaphores(&wait, DECODE_NS) }
            .map_err(|e| Error::Unsupported(format!("waiting for a picture: {e}")))?;
        // SAFETY: a frame of the decoder's.
        let set = unsafe { self.set_of(from) }?;
        let image = picture.images[0];
        let buffer = *set.buffers.entry(image).or_insert_with(next_id);
        let (stride, rows) = (
            made.width as u32 * layout.bytes_per_sample(),
            made.height as u32,
        );
        let uv_offset = stride as usize * rows as usize;
        // SAFETY: a new reference to the frame, freed below.
        let held = Held(unsafe { ff::av_frame_clone(from) });
        if held.0.is_null() {
            return Err(Error::HardwareMemory("out of memory for a frame".into()));
        }
        Ok(Lent {
            picture: SharedPicture {
                fd: -1,
                #[cfg(windows)]
                uv_fd: -1,
                image: vk::Handle::as_raw(image),
                len: uv_offset + uv_offset / 2,
                stride,
                rows,
                uv_offset,
                buffer,
                set: set.id,
            },
            layout,
            release: Some(Box::new(move || drop(held))),
        })
    }

    /// The images `frame` is one of.
    ///
    /// # Safety
    /// As [`Gpu::lend`].
    unsafe fn set_of(&mut self, frame: &ff::AVFrame) -> Result<&mut Set> {
        // SAFETY: both are live references.
        let same = |s: &Set| unsafe { (*s.frames.0).data == (*frame.hw_frames_ctx).data };
        if !self.set.as_ref().is_some_and(same) {
            // SAFETY: as above.
            let frames = Buffer(unsafe { ff::av_buffer_ref(frame.hw_frames_ctx) });
            self.set = Some(Set {
                frames,
                id: next_id(),
                buffers: HashMap::new(),
            });
        }
        self.set
            .as_mut()
            .filter(|s| !s.frames.0.is_null())
            .ok_or_else(|| Error::HardwareMemory("out of memory".into()))
    }
}

/// A frame of FFmpeg's, kept while the renderer has its image.
struct Held(*mut ff::AVFrame);

// SAFETY: an owned frame, only ever freed.
unsafe impl Send for Held {}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: ours, freed once.
        unsafe { ff::av_frame_free(&mut self.0) };
    }
}
