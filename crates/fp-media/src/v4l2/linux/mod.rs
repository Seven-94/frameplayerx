//! The decoder itself and its buffers: opening, waiting and seeking.

mod capture;
mod device;
mod holders;
mod output;
mod pictures;

#[cfg(not(target_arch = "x86_64"))]
pub(crate) use device::has_decoder;
pub(super) use holders::free_steam_browser_decoder;

use super::admission::out_of_memory;
use super::bitstream::{AnnexbFilter, Codec, av1c_config_obus};
use super::buffers::{MAX_BROKEN_PICTURES, lendable};
use super::driver::{Driver, clamps_overdeclared_dpb};
use super::layout::{Nv12Layout, Q10cLayout, fourcc};
use super::sys::*;
use super::timestamps::Timestamps;
use crate::decode::Packet;
use crate::{Error, Result};
use device::{err, find_device, fourcc_str, ioctl, which_driver};
use fp_ffmpeg_sys as ff;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const NV12: u32 = fourcc(b"NV12");
const Q10C: u32 = fourcc(b"Q10C");
/// Give up when the device makes no progress for this long.
const STALL: Duration = Duration::from_secs(5);

/// An mmapped V4L2 buffer plane.
struct Mapping {
    ptr: *mut u8,
    len: usize,
}

impl Mapping {
    fn new(fd: &OwnedFd, len: usize, offset: u32, write: bool) -> std::io::Result<Mapping> {
        let prot = if write {
            libc::PROT_READ | libc::PROT_WRITE
        } else {
            libc::PROT_READ
        };
        // SAFETY: maps a buffer the driver exported at `offset`.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                prot,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                offset as libc::off_t,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Mapping {
            ptr: ptr as *mut u8,
            len,
        })
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: unmaps our own mapping.
        unsafe { libc::munmap(self.ptr as *mut c_void, self.len) };
    }
}

/// Where a picture sits in a CAPTURE buffer.
#[derive(Clone, Copy, Debug)]
enum Layout {
    Nv12(Nv12Layout),
    Q10c(Q10cLayout),
}

impl Layout {
    /// Bytes from the start of the buffer to the end of the picture.
    fn end(&self) -> usize {
        match self {
            Layout::Nv12(l) => l.end(),
            Layout::Q10c(l) => l.size,
        }
    }

    fn visible(&self) -> (u32, u32) {
        match self {
            Layout::Nv12(l) => (l.width, l.height),
            Layout::Q10c(l) => (l.width, l.height),
        }
    }

    fn stride(&self) -> usize {
        match self {
            Layout::Nv12(l) => l.stride,
            Layout::Q10c(l) => l.stride,
        }
    }
}

struct Capture {
    bufs: Vec<Mapping>,
    /// Coded size (CAPTURE format) the buffers were allocated for.
    allocated_for: (u32, u32),
    layout: Layout,
    /// Buffer we hold after a LAST flag until decoding resumes.
    held: Option<u32>,
    /// The buffers as DMA-BUFs when frames are shared, else empty.
    exports: Vec<Arc<Export>>,
    /// Names this set of buffers ([`crate::SharedPicture::set`]).
    set: u64,
    /// Buffers lent out with frames, queued again when they come back.
    lent: Vec<bool>,
    /// Buffers the decoder keeps, never lent ([`CaptureCount::keep`]).
    ///
    /// [`CaptureCount::keep`]: super::buffers::CaptureCount::keep
    keep: u32,
}

impl Capture {
    /// Whether a buffer just dequeued may be lent: the decoder keeps at
    /// least what it needs without it.
    fn can_lend(&self) -> bool {
        !self.exports.is_empty()
            && lendable(self.bufs.len(), self.lent(), self.held.is_some(), self.keep)
    }

    fn lent(&self) -> usize {
        self.lent.iter().filter(|&&l| l).count()
    }
}

/// A CAPTURE buffer exported as a DMA-BUF. The decoder holds it while
/// the buffer is allocated, and every frame lent from it while it lives,
/// so its descriptor stays open for the renderer.
struct Export {
    fd: OwnedFd,
    id: u64,
}

/// Numbers buffers and buffer sets for [`crate::SharedPicture`].
static NEXT_SHARED: AtomicU64 = AtomicU64::new(1);

/// One dequeued CAPTURE buffer.
struct Dequeued {
    index: u32,
    id: u64,
    bytesused: usize,
    flags: u32,
}

pub(crate) struct V4l2Decoder {
    // Field order matters for drop: mappings before the fd.
    out_bufs: Vec<Mapping>,
    cap: Option<Capture>,
    fd: OwnedFd,
    pub device: String,
    /// Which driver the device is: it decides how big streams start.
    driver: Driver,
    codec: Codec,
    /// The stream's size: what the decoder and its messages go by, also
    /// while OUTPUT is declared [`DECLARED_START_SIZE`].
    ///
    /// [`DECLARED_START_SIZE`]: super::driver::DECLARED_START_SIZE
    stream_size: (u32, u32),
    /// The CAPTURE format: NV12, or Q10C for 10-bit streams.
    pixelformat: u32,
    /// The primer trick is active (declared OUTPUT size was lowered).
    primed: bool,
    bsf: Option<AnnexbFilter>,
    /// `configOBUs` from an `av1C` record, prepended if a keyframe or
    /// first packet omits its in-band sequence header OBU.
    av1_config_obus: Vec<u8>,
    /// Whether a packet has been queued since open or the last flush.
    sent_any_packet: bool,
    /// IRAP pictures with parameter sets unlike the hvcC's were seen
    /// (logged).
    in_band_parameter_sets: bool,
    /// An SPS's over-declared DPB of 6 was lowered to 5 (logged).
    clamped_dpb: bool,
    /// The largest DPB of the SPSs sent to the device, in the extradata
    /// and in the packets ([`larger_dpb`]), which sizes CAPTURE.
    ///
    /// [`larger_dpb`]: super::buffers::larger_dpb
    dpb: Option<crate::nal::Dpb>,
    /// CAPTURE buffers flagged as broken since the last good picture.
    broken_in_a_row: u32,
    /// Packets queued since the decoder last gave a CAPTURE buffer back.
    unanswered: u32,
    /// It made no progress for [`STALL`].
    stalled: bool,
    out_free: Vec<u32>,
    /// Filtered packets waiting for a free OUTPUT buffer, with their ids.
    pending: VecDeque<(Packet, u64)>,
    ts: Timestamps,
    /// After a seek, frames before the first new packet's pts are
    /// leading pictures of the new random access point: dropped.
    pts_floor: Option<i64>,
    arm_floor: bool,
    /// A resolution change was signalled; waiting for the LAST buffer.
    drc_pending: bool,
    /// End of stream: bitstream filter drained / STOP sent / LAST seen.
    eos_input: bool,
    stop_sent: bool,
    finished: bool,
    /// A LAST buffer was dequeued; handled on the next receive.
    last_seen: bool,
    pool: *mut ff::AVBufferPool,
    pool_size: usize,
    color: (
        ff::AVColorRange,
        ff::AVColorSpace,
        ff::AVColorTransferCharacteristic,
        ff::AVColorPrimaries,
    ),
    pub frames: u64,
    /// Of `frames`, those lent out in their buffers.
    shared_frames: u64,
    /// Set when the player closes: waits for the device stop early.
    interrupt: Option<Arc<AtomicBool>>,
    /// Lend buffers with frames instead of copying the pictures out
    /// ([`V4l2Decoder::share_frames`]).
    share: bool,
    /// Lent buffers whose frames were dropped, as (set, index), for the
    /// decoder to queue again. Frames outlive the decoder: theirs are
    /// then ignored.
    returns: Arc<Mutex<Vec<(u64, u32)>>>,
}

// SAFETY: one thread drives a decoder at a time; the raw pointers are
// owned FFmpeg objects.
unsafe impl Send for V4l2Decoder {}

impl Drop for V4l2Decoder {
    fn drop(&mut self) {
        crate::decode::HW_SESSIONS.fetch_sub(1, Ordering::Relaxed);
        if self.cap.as_ref().is_some_and(|c| !c.exports.is_empty()) {
            log::info!(
                "V4L2: {} pictures, {} of them read in the decoder's buffers, {} copied",
                self.frames,
                self.shared_frames,
                self.frames - self.shared_frames
            );
        }
        for t in [BUF_TYPE_OUTPUT_MPLANE, BUF_TYPE_CAPTURE_MPLANE] {
            let mut t = t as i32;
            let _ = ioctl(&self.fd, VIDIOC_STREAMOFF, &mut t);
        }
        // SAFETY: frees our own pool (the pool lives on until frames still
        // holding its buffers are freed); `bsf` frees itself on Drop.
        unsafe {
            ff::av_buffer_pool_uninit(&mut self.pool);
        }
    }
}

impl V4l2Decoder {
    /// Opens the device and configures the bitstream queue. CAPTURE is
    /// set up later, when the decoder reports the stream's format.
    pub(crate) fn open(
        par: *const ff::AVCodecParameters,
        time_base: ff::AVRational,
    ) -> Result<V4l2Decoder> {
        // SAFETY: par belongs to an open stream.
        let p = unsafe { &*par };
        let codec = Codec::from_ffmpeg(p.codec_id)
            .ok_or_else(|| Error::Unsupported("codec not handled by V4L2".into()))?;
        let eight_bit_420 = [
            ff::AV_PIX_FMT_NONE,
            ff::AV_PIX_FMT_YUV420P,
            ff::AV_PIX_FMT_YUVJ420P,
        ];
        let pixelformat = if eight_bit_420.contains(&p.format) {
            NV12
        } else if p.format == ff::AV_PIX_FMT_YUV420P10LE
            && matches!(codec, Codec::Hevc | Codec::Av1)
        {
            Q10C
        } else {
            return Err(Error::Unsupported(format!(
                "V4L2 path takes 8-bit 4:2:0, or 10-bit 4:2:0 HEVC/AV1 (pixel format {})",
                p.format
            )));
        };
        if p.width <= 0 || p.height <= 0 {
            return Err(Error::Unsupported("V4L2: stream size unknown".into()));
        }
        // The queues are set up for whole frames (FIELD_NONE); fields
        // from an interlaced H.264 stream (1080i Blu-ray) are not
        // something this path was built or tested for. Software decodes
        // 1080 H.264 easily.
        if codec == Codec::H264 && crate::info::interlaced(p) {
            return Err(Error::Unsupported(
                "V4L2 path takes progressive H.264 only (this is interlaced)".into(),
            ));
        }
        let stream_size = (p.width as u32, p.height as u32);
        let extradata = if p.extradata.is_null() || p.extradata_size <= 0 {
            &[][..]
        } else {
            // SAFETY: the stream's extradata holds extradata_size bytes.
            unsafe { std::slice::from_raw_parts(p.extradata, p.extradata_size as usize) }
        };
        let bsf =
            if codec.annexb_filter().is_some() {
                Some(AnnexbFilter::open(par, time_base)?.ok_or_else(|| {
                    Error::Unsupported("Annex B bitstream filter unavailable".into())
                })?)
            } else {
                None
            };
        let av1_config_obus = if codec == Codec::Av1 {
            av1c_config_obus(extradata).to_vec()
        } else {
            Vec::new()
        };
        let (device, fd) = find_device(codec)?;
        let driver = which_driver(&fd, codec);
        log::debug!("V4L2 {device}: {driver:?} driver");
        let dpb = if codec == Codec::Av1 {
            None
        } else if clamps_overdeclared_dpb(driver, codec, pixelformat == Q10C, stream_size) {
            crate::nal::clamp_extradata_dpb(extradata)
        } else {
            crate::nal::extradata_dpb(codec == Codec::Hevc, extradata)
        };
        let mut dec = V4l2Decoder {
            out_bufs: Vec::new(),
            cap: None,
            fd,
            device,
            driver,
            codec,
            stream_size,
            pixelformat,
            primed: false,
            bsf,
            av1_config_obus,
            sent_any_packet: false,
            in_band_parameter_sets: false,
            clamped_dpb: false,
            dpb,
            broken_in_a_row: 0,
            unanswered: 0,
            stalled: false,
            out_free: Vec::new(),
            pending: VecDeque::new(),
            ts: Timestamps::default(),
            pts_floor: None,
            arm_floor: false,
            drc_pending: false,
            eos_input: false,
            stop_sent: false,
            finished: false,
            last_seen: false,
            pool: std::ptr::null_mut(),
            pool_size: 0,
            color: (p.color_range, p.color_space, p.color_trc, p.color_primaries),
            frames: 0,
            shared_frames: 0,
            interrupt: None,
            share: false,
            returns: Arc::default(),
        };
        crate::decode::HW_SESSIONS.fetch_add(1, Ordering::Relaxed); // until Drop
        dec.start_output()
            .map_err(|e| out_of_memory(e, || dec.memory_holders()))?;
        log::info!(
            "V4L2 decoder {} for {codec:?} {}x{} to {}{}",
            dec.device,
            stream_size.0,
            stream_size.1,
            fourcc_str(pixelformat),
            if dec.primed {
                " (admission workaround: primer)"
            } else {
                ""
            }
        );
        Ok(dec)
    }

    /// Has the driver take the stream's packets.
    fn start_output(&mut self) -> Result<()> {
        for t in [EVENT_SOURCE_CHANGE, EVENT_EOS] {
            let mut s = EventSubscription {
                type_: t,
                ..Default::default()
            };
            ioctl(&self.fd, VIDIOC_SUBSCRIBE_EVENT, &mut s)
                .map_err(|e| err("subscribe event", e))?;
        }
        self.setup_output()?;
        let mut t = BUF_TYPE_OUTPUT_MPLANE as i32;
        ioctl(&self.fd, VIDIOC_STREAMON, &mut t).map_err(|e| err("STREAMON output", e))?;
        if self.primed
            && let Some((primer, _)) = self.codec.primer()
        {
            self.queue_bitstream(primer, 0)?;
        }
        Ok(())
    }

    /// The decoder flagged too many pictures in a row as broken: it
    /// can't decode this stream, however it is fed.
    pub(crate) fn pictures_broken(&self) -> bool {
        self.broken_in_a_row >= MAX_BROKEN_PICTURES
    }

    /// It took packets and went silent.
    pub(crate) fn stalled(&self) -> bool {
        self.stalled
    }

    /// End of stream was sent (until a flush).
    pub(crate) fn ended(&self) -> bool {
        self.eos_input
    }

    pub(super) fn dequeue_events(&mut self) -> Result<()> {
        loop {
            let mut ev = Event::default();
            match ioctl(&self.fd, VIDIOC_DQEVENT, &mut ev) {
                Ok(()) => {}
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) => return Ok(()),
                Err(e) => return Err(err("DQEVENT", e)),
            }
            if ev.type_ == EVENT_SOURCE_CHANGE {
                if self.cap.is_none() {
                    self.setup_capture()?;
                } else {
                    log::debug!("V4L2 source change");
                    self.drc_pending = true;
                }
            }
        }
    }

    /// Lend buffers with frames instead of copying the pictures out,
    /// while [`crate::decode::shared_frames`] is on. Before the first
    /// packet: it decides how many buffers are allocated.
    pub(crate) fn share_frames(&mut self) {
        self.share = true;
    }

    pub(crate) fn set_interrupt(&mut self, flag: Arc<AtomicBool>) {
        self.interrupt = Some(flag);
    }

    pub(super) fn interrupted(&self) -> bool {
        self.interrupt
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Acquire))
    }

    pub(super) fn wait(&self, ms: i32) {
        let mut p = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN | libc::POLLOUT | libc::POLLPRI,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        let r = unsafe { libc::poll(&mut p, 1, ms) };
        if r > 0 && p.revents & libc::POLLERR != 0 {
            // Nothing queued on either side yet: avoid a hot loop.
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Discards everything before a seek. Queues keep streaming (a
    /// restart would re-run the driver's admission check): bitstream
    /// already queued still decodes, and its frames are dropped.
    pub(crate) fn flush(&mut self) {
        self.pending.clear();
        if let Some(bsf) = self.bsf.as_mut() {
            bsf.flush();
        }
        self.sent_any_packet = false;
        self.ts.invalidate();
        self.pts_floor = None;
        self.arm_floor = true;
        self.broken_in_a_row = 0;
        self.unanswered = 0;
        if !self.stop_sent || self.drc_pending {
            // Mid-stream (a pending resolution change is handled by the
            // next receive): nothing to restart.
            self.eos_input = false;
            return;
        }
        if self.last_seen {
            self.last_seen = false;
            self.finished = true;
        }
        if !self.finished {
            // Let the drain finish so decoding can be restarted.
            let start = Instant::now();
            while !self.finished && start.elapsed() < Duration::from_secs(2) && !self.interrupted()
            {
                match self.dequeue_capture() {
                    Ok(Some(d)) if d.flags & BUF_FLAG_LAST != 0 => {
                        if let Some(c) = self.cap.as_mut() {
                            c.held = Some(d.index);
                        }
                        self.finished = true;
                    }
                    Ok(Some(d)) => {
                        let _ = self.queue_capture(d.index);
                    }
                    Ok(None) => self.wait(20),
                    Err(_) => break,
                }
            }
        }
        if let Err(e) = self.resume() {
            log::warn!("V4L2 restart after end of stream: {e}");
        }
        self.eos_input = false;
        self.stop_sent = false;
        self.finished = false;
    }
}
