//! FFmpeg's packets, frames and stream parameters, each freed by its owner.

use crate::{Error, Result, check};
use fp_ffmpeg_sys as ff;

/// An owned `AVPacket`.
pub struct Packet(pub(crate) *mut ff::AVPacket);
// SAFETY: packets are reference counted buffers; ownership moves between threads.
unsafe impl Send for Packet {}

impl Packet {
    pub fn new() -> Packet {
        // SAFETY: allocation; checked by users through as_ptr non-null.
        Packet(unsafe { ff::av_packet_alloc() })
    }
    pub fn as_ptr(&self) -> *mut ff::AVPacket {
        self.0
    }
    pub fn stream_index(&self) -> usize {
        // SAFETY: valid packet.
        unsafe { (*self.0).stream_index.max(0) as usize }
    }
    /// Releases the data, leaving the packet empty for the next read.
    pub fn unref(&mut self) {
        // SAFETY: valid packet.
        unsafe { ff::av_packet_unref(self.0) };
    }
    /// Moves the contents into a fresh packet, leaving this one empty.
    pub fn take(&mut self) -> Packet {
        let p = Packet::new();
        // SAFETY: both packets are valid.
        unsafe { ff::av_packet_move_ref(p.0, self.0) };
        p
    }
    pub fn size(&self) -> usize {
        // SAFETY: valid packet.
        unsafe { (*self.0).size.max(0) as usize }
    }
}

impl Default for Packet {
    fn default() -> Self {
        Packet::new()
    }
}

impl Drop for Packet {
    fn drop(&mut self) {
        // SAFETY: we own the packet.
        unsafe { ff::av_packet_free(&mut self.0) };
    }
}

/// An owned `AVFrame`.
pub struct Frame(pub(crate) *mut ff::AVFrame);
// SAFETY: as for Packet.
unsafe impl Send for Frame {}

impl Frame {
    pub fn new() -> Frame {
        // SAFETY: allocation.
        Frame(unsafe { ff::av_frame_alloc() })
    }
    pub fn as_ptr(&self) -> *mut ff::AVFrame {
        self.0
    }
    /// Gives the underlying reference away and allocates a fresh empty frame.
    pub fn take_raw(&mut self) -> *mut ff::AVFrame {
        // SAFETY: allocation, as in `new`.
        std::mem::replace(&mut self.0, unsafe { ff::av_frame_alloc() })
    }

    /// How long a frame of sound lasts, seconds.
    pub(crate) fn sound_secs(&self) -> f64 {
        // SAFETY: the frame we own, decoded or blank.
        let f = unsafe { &*self.0 };
        f64::from(f.nb_samples) / f64::from(f.sample_rate.max(1))
    }
}

impl Default for Frame {
    fn default() -> Self {
        Frame::new()
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: we own the frame.
        unsafe { ff::av_frame_free(&mut self.0) };
    }
}

/// A copy of a stream's codec parameters.
pub(crate) struct Parameters(*mut ff::AVCodecParameters);

impl Parameters {
    pub(crate) fn copy(par: *const ff::AVCodecParameters) -> Result<Parameters> {
        // SAFETY: a fresh allocation the copy is made into, freed on failure.
        unsafe {
            let mut p = ff::avcodec_parameters_alloc();
            if p.is_null() || ff::avcodec_parameters_copy(p, par) < 0 {
                ff::avcodec_parameters_free(&mut p);
                return Err(Error::Unsupported("codec parameters copy".into()));
            }
            Ok(Parameters(p))
        }
    }

    /// Those of an open decoder.
    pub(super) fn of_context(ctx: *const ff::AVCodecContext) -> Result<Parameters> {
        // SAFETY: a fresh allocation, filled from the caller's decoder and
        // freed with `par`.
        unsafe {
            let par = Parameters(ff::avcodec_parameters_alloc());
            check(
                ff::avcodec_parameters_from_context(par.0, ctx),
                "read a decoder's setup",
            )?;
            Ok(par)
        }
    }

    pub(crate) fn as_ptr(&self) -> *mut ff::AVCodecParameters {
        self.0
    }
}

impl Drop for Parameters {
    fn drop(&mut self) {
        // SAFETY: ours, allocated by avcodec_parameters_alloc.
        unsafe { ff::avcodec_parameters_free(&mut self.0) };
    }
}

/// Replaces a frame that references a hardware decoder's buffer with a copy
/// in ordinary memory, giving the buffer straight back to the decoder.
/// FFmpeg's V4L2 decoders hand out their CAPTURE buffers themselves, and the
/// player holds more frames (queue, picture on screen) than the 8 buffers
/// they get: with the picture standing still (paused, or the video closing)
/// the decoder then waits forever for a free one ("All capture buffers
/// returned to userspace"), the video never finishes closing and its
/// hardware session stays taken, so later videos decode in software.
pub(super) fn copy_out(frame: &mut Frame) -> Result<()> {
    // SAFETY: frame holds a decoded picture; the copy is allocated with its
    // format and size before av_frame_copy fills it.
    unsafe {
        let src = frame.0;
        if (*src).format == ff::AV_PIX_FMT_DRM_PRIME {
            return Ok(()); // descriptors, not pixels (never requested)
        }
        let mut dst = ff::av_frame_alloc();
        if dst.is_null() {
            return Err(Error::Unsupported("out of memory for a frame".into()));
        }
        (*dst).format = (*src).format;
        (*dst).width = (*src).width;
        (*dst).height = (*src).height;
        let copied = check(ff::av_frame_get_buffer(dst, 0), "frame copy buffer")
            .and_then(|_| check(ff::av_frame_copy(dst, src), "frame copy"))
            .and_then(|_| check(ff::av_frame_copy_props(dst, src), "frame copy props"));
        if let Err(e) = copied {
            ff::av_frame_free(&mut dst);
            return Err(e);
        }
        ff::av_frame_unref(src);
        ff::av_frame_move_ref(src, dst);
        ff::av_frame_free(&mut dst);
    }
    Ok(())
}
