//! Native V4L2 stateful (memory-to-memory) video decoder for H.264, HEVC
//! and AV1.
//!
//! FFmpeg's `*_v4l2m2m` wrappers cannot open large streams on the Steam
//! Frame: the qcom iris driver's admission check (`check_core_mbps_mbpf`)
//! multiplies the *new* session's macroblocks per frame by the number of
//! open instances, idle ones and encoders too (Steam's own `vrlink` and its
//! recording among them), so an 8192x4096 stream fails `VIDIOC_REQBUFS` with
//! `ENOMEM` as soon as one other instance exists, although the hardware
//! decodes it at well over 60 fps. Past [`MAX_SESSION_MACROBLOCKS`] it fails
//! with nothing else open.
//!
//! This decoder drives the device directly and works around the check:
//!
//! 1. The OUTPUT (bitstream) queue is configured for the stream's size. When
//!    `REQBUFS` fails with `ENOMEM`, the declared height is lowered to the
//!    largest 32-aligned height the driver accepts ([`capped_height`]).
//! 2. In that case an embedded IDR picture (the "primer") is queued ahead of
//!    the stream: a black HEVC frame of 8192x4080, which has just few enough
//!    macroblocks to pass the check when CAPTURE is allocated, yet needs the
//!    same 8192x4096 buffers as the stream ([`primer_matches`]).
//! 3. When the real stream's `SOURCE_CHANGE` arrives, the existing CAPTURE
//!    buffers are reused ([`can_reuse_capture`]): decoding resumes with
//!    `V4L2_DEC_CMD_START`, which skips the check `STREAMON` would run again.
//!
//! Reuse is only allowed when the new CAPTURE format is exactly the one the
//! buffers were allocated for. Resuming a much larger stream on buffers of a
//! smaller one (even with big enough CAPTURE buffers, e.g. imported DMA-BUFs)
//! makes the firmware write past its internal buffers: SMMU faults and a
//! firmware restart that takes down every other decoder session (tested).
//! Any other resolution change reallocates CAPTURE the standard way.
//!
//! Seeks never restart a queue (that would re-run the check): queued
//! bitstream from before the seek is decoded and its frames are dropped by
//! timestamp.
//!
//! The player's decoder lends its CAPTURE buffers out with the frames,
//! exported as DMA-BUFs ([`crate::SharedPicture`]), and the renderer reads
//! the pictures there; a buffer is queued again once its frame is dropped.
//! It then asks for what the decoder has to keep ([`CaptureNeeds`]) plus
//! [`MAX_LENT`], and at least [`CAPTURE_BUFFERS`]. In NV12 the decoder keeps
//! what the driver asks for (1 on the Frame: 8 buffers). On the driver
//! before SteamOS 0.5.10, Q10C buffers are the decoder's reference pictures,
//! so it also keeps the stream's DPB (13 buffers for an 8K stream with a DPB
//! of 5). A buffer is lent only while the decoder keeps that many without
//! it ([`lendable`]), so decoding never waits on the renderer. Otherwise,
//! and whenever frames aren't shared ([`crate::decode::shared_frames`],
//! [`shareable`]), the picture is copied out into a pooled `AVFrame` and
//! the buffer goes straight back.
//!
//! 10-bit HEVC comes out correctly only as Q10C, Qualcomm's compressed TP10
//! ([`Q10cLayout`]): asked for NV12, the decoder clamps the 10-bit samples
//! to 8 bits instead of scaling them. Q10C pictures are lent or copied out
//! whole, and only the GPU reads them. They get no primer: the driver sizes
//! Q10C CAPTURE buffers by the exact picture height (8192x4080 and
//! 8192x4096 differ) and ignores a requested one, so a 10-bit 8K stream the
//! admission check refuses decodes in software.
//!
//! SteamOS 0.5.10 replaced the driver with one that follows the mainline
//! Linux driver ([`Driver`], told apart by what it reports). Its reference
//! pictures are buffers of its own, whatever the CAPTURE format: the
//! CAPTURE buffers just hold the decoded pictures handed to the player.
//! Every buffer it allocates goes into one address space all its sessions
//! share, in a slot of the buffer's size rounded up to a power of two, so a
//! CAPTURE buffer over [`SMALL_SLOT`] (64 MiB), as an 8192x4096 10-bit
//! picture's is, takes 128 MiB. Its working buffers come in two sets. The
//! first is allocated at OUTPUT `STREAMON`, computed from the OUTPUT size
//! declared; it is still allocated when CAPTURE `STREAMON` allocates the
//! reference pictures and the second set, computed from the stream's own
//! size. Started the usual way, a stream with buffers that big needs more
//! slots than there are. So the decoder declares [`DECLARED_START_SIZE`]
//! for it ([`declared_start_size`]), and the stream's own size comes with
//! its source change. CAPTURE buffers that big ([`adds_after_streamon`])
//! then start with the driver's minimum, and the rest are added one at a
//! time with `VIDIOC_CREATE_BUFS` after CAPTURE `STREAMON`, by when the
//! first set has been released, until one finds no memory
//! ([`AddedCount`]). Of them the decoder keeps the stream's reorder count
//! plus one ([`CaptureNeeds::keep_reordered`]). At 8192x4096 with a DPB of
//! 6, the motion-vector working buffer (`BUF_COMV`, [`dpb6_comv_size`]) is
//! 512 bytes over 256 MiB and takes a 512 MiB slot: 8-bit streams that big
//! declare [`DECLARED_START_SIZE`] too, while 10-bit ones lower an SPS's
//! over-declared level-6.1 DPB of 6 to 5 ([`clamps_overdeclared_dpb`]) so
//! their buffers fit in the 23 slots of 128 MiB. Every other stream, and
//! every stream on the earlier driver, starts as described above.
//!
//! [`MAX_SESSION_MACROBLOCKS`]: admission::MAX_SESSION_MACROBLOCKS
//! [`capped_height`]: admission::capped_height
//! [`primer_matches`]: admission::primer_matches
//! [`can_reuse_capture`]: layout::can_reuse_capture
//! [`CaptureNeeds`]: buffers::CaptureNeeds
//! [`MAX_LENT`]: buffers::MAX_LENT
//! [`CAPTURE_BUFFERS`]: buffers::CAPTURE_BUFFERS
//! [`lendable`]: buffers::lendable
//! [`shareable`]: buffers::shareable
//! [`Q10cLayout`]: layout::Q10cLayout
//! [`Driver`]: driver::Driver
//! [`SMALL_SLOT`]: driver::SMALL_SLOT
//! [`DECLARED_START_SIZE`]: driver::DECLARED_START_SIZE
//! [`declared_start_size`]: driver::declared_start_size
//! [`adds_after_streamon`]: driver::adds_after_streamon
//! [`AddedCount`]: buffers::AddedCount
//! [`CaptureNeeds::keep_reordered`]: buffers::CaptureNeeds::keep_reordered
//! [`dpb6_comv_size`]: driver::dpb6_comv_size
//! [`clamps_overdeclared_dpb`]: driver::clamps_overdeclared_dpb

mod admission;
mod bitstream;
mod buffers;
mod driver;
mod layout;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(test)]
mod samples;
#[cfg(target_os = "linux")]
mod sys;
mod timestamps;

pub(crate) use bitstream::{AnnexbFilter, Codec};
#[cfg_attr(target_arch = "x86_64", allow(unused_imports))]
pub(crate) use buffers::SHARED_QUEUE;
#[cfg(target_os = "linux")]
pub(crate) use linux::V4l2Decoder;
#[cfg(all(target_os = "linux", not(target_arch = "x86_64")))]
pub(crate) use linux::has_decoder;

/// Ends the helper processes of Steam's browser that hold the hardware
/// decoder, to make room on it for a video: Steam starts them again and
/// redraws its window. Its main process, which is Steam's window, is never
/// ended. Each is asked to end and killed if still there after a second;
/// after three this gives up, blocking meanwhile. How many it ended, none
/// when none held the decoder.
#[cfg(target_os = "linux")]
pub fn free_steam_browser_decoder() -> std::io::Result<usize> {
    linux::free_steam_browser_decoder()
}

/// No Steam Frame, no decoder to free.
#[cfg(not(target_os = "linux"))]
pub fn free_steam_browser_decoder() -> std::io::Result<usize> {
    Ok(0)
}

/// Whether the native decoder may be tried at all: not on a PC, whose video
/// devices are webcams, and `FRAMEPLAYERX_V4L2=0` turns it off.
pub(crate) fn enabled() -> bool {
    !fp_core::on_a_pc() && !matches!(std::env::var("FRAMEPLAYERX_V4L2").as_deref(), Ok("0"))
}
