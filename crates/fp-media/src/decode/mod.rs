//! Decoding one stream: [`Decoder`], which takes packets and gives frames,
//! whatever does the work.
//!
//! - `open`: the ways of decoding a stream, tried the best first.
//! - `native`: the Frame's hardware decoder ([`crate::v4l2`]).
//! - `wrapper`: FFmpeg's decoders for the same hardware.
//! - `on_gpu`: a PC's GPU (`crate::gpu`).
//! - `paired`: 3D and interlaced video, decoded by a decoder inside.
//! - `hardware`: what hardware decoders may do, and the sessions held on them.
//!
//! Where one of the two hardware decoders doesn't exist, a stand-in never
//! opened takes its place (`no_native`, `no_gpu`), so that nothing here
//! depends on the system it is built for.

mod hardware;
#[cfg_attr(not(target_os = "linux"), path = "no_native.rs")]
mod native;
#[cfg_attr(not(target_arch = "x86_64"), path = "no_gpu.rs")]
mod on_gpu;
mod open;
mod owned;
mod paired;
mod rpus;
mod startup;
#[cfg(test)]
mod tests;
mod wrapper;

pub(crate) use hardware::{HW_SESSIONS, SHARED_QUEUE};
pub use hardware::{
    av1_hardware, hardware_sessions, hevc_10bit_hardware, pc_hardware, set_hevc_10bit_hardware,
    set_shared_frames, shared_frames,
};
pub use open::HwDecode;
pub(crate) use open::on_all_cpus;
pub(crate) use owned::Parameters;
pub use owned::{Frame, Packet};

use crate::nal::NalReader;
use crate::{Error, Result, check};
use fp_ffmpeg_sys as ff;
use native::Native;
use on_gpu::OnGpu;
use owned::copy_out;
use paired::Paired;
use rpus::Rpus;
use startup::Startup;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wrapper::Wrapper;

pub struct Decoder {
    /// FFmpeg decoder; null while the native decoder is active.
    ctx: *mut ff::AVCodecContext,
    native: Option<Box<Native>>,
    /// What `ctx` decodes on, when it is a PC's GPU.
    gpu: Option<Box<OnGpu>>,
    /// Set when `ctx` is one of FFmpeg's V4L2 decoders.
    wrapper: Option<Box<Wrapper>>,
    /// Packets to feed the FFmpeg decoder before new ones (after a fallback).
    replay: VecDeque<Packet>,
    /// End of stream goes in after `replay`, from `receive`: the fallback
    /// came after it was sent, so nothing more will be.
    replay_end: bool,
    pub name: String,
    pub hardware: bool,
    /// Why a hardware decoder that was tried is not the one decoding: its
    /// open failed, or it failed once running.
    pub hardware_error: Option<Arc<Error>>,
    /// Who held the driver when it found no room for this stream.
    pub hardware_holders: crate::SessionHolders,
    pub time_base: ff::AVRational,
    /// The input's [`Input::origin`](crate::input::Input::origin), taken off
    /// every time.
    pub(crate) origin: f64,
    /// Reads H.264 and HEVC packets' NAL units.
    nal: Option<NalReader>,
    /// A Dolby Vision stream's RPUs, for its hardware decoder's frames.
    rpus: Option<Rpus>,
    skip: Option<Skip>,
    /// 3D video decoded by the decoder this holds, its eyes paired.
    paired: Option<Paired>,
    /// Packets precise seeks left out.
    pub(crate) left_out: u64,
    #[cfg(test)]
    pub(crate) bsf_check: Option<crate::v4l2::AnnexbFilter>,
}

/// What a precise seek leaves out: frames shown mostly before its target.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Skip {
    /// The target in the decoder's time base.
    target: f64,
    /// The duration of frames without one, in the same units.
    frame_duration: f64,
    /// The media timeline's start in the same units, where frames without
    /// a timestamp count as shown.
    start: f64,
}

impl Skip {
    /// Whether a frame at `pts` lasting `duration` (0 when unknown), both
    /// in the decoder's time base, shows mostly before the target.
    pub(crate) fn drops(self, pts: i64, duration: i64) -> bool {
        let pts = if pts == ff::AV_NOPTS_VALUE {
            self.start
        } else {
            pts as f64
        };
        let duration = if duration > 0 {
            duration as f64
        } else {
            self.frame_duration
        };
        pts + duration * 0.5 < self.target
    }
}

// SAFETY: one thread drives a decoder at a time.
unsafe impl Send for Decoder {}

impl Drop for Decoder {
    fn drop(&mut self) {
        if self.hardware && !self.ctx.is_null() {
            HW_SESSIONS.fetch_sub(1, Ordering::Relaxed);
        }
        // SAFETY: we own the context (null-safe).
        unsafe { ff::avcodec_free_context(&mut self.ctx) };
    }
}

impl Decoder {
    /// Nothing to decode with yet.
    fn empty(time_base: ff::AVRational) -> Decoder {
        Decoder {
            ctx: std::ptr::null_mut(),
            native: None,
            gpu: None,
            wrapper: None,
            replay: VecDeque::new(),
            replay_end: false,
            name: String::new(),
            hardware: false,
            hardware_error: None,
            hardware_holders: Default::default(),
            time_base,
            origin: 0.0,
            nal: None,
            rpus: None,
            skip: None,
            paired: None,
            left_out: 0,
            #[cfg(test)]
            bsf_check: None,
        }
    }

    pub fn as_ptr(&self) -> *mut ff::AVCodecContext {
        self.ctx
    }

    /// Why a hardware decoder tried before this one isn't decoding. When this
    /// one is FFmpeg's for the same hardware, that shows only should it fail
    /// as well.
    fn set_hardware_error(&mut self, why: Arc<Error>, holders: crate::SessionHolders) {
        if let Some(wrapper) = self.wrapper.as_mut() {
            wrapper.before = Some((why, holders));
        } else if !self.hardware {
            self.hardware_error = Some(why);
            self.hardware_holders = holders;
        }
    }

    /// Closes FFmpeg's decoder, for another to take its place.
    fn close_ctx(&mut self) {
        // SAFETY: our own context, null afterwards.
        unsafe { ff::avcodec_free_context(&mut self.ctx) };
        if std::mem::take(&mut self.hardware) {
            HW_SESSIONS.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// Has the decoder that took over given what the one before it was sent,
    /// then what was still waiting.
    fn replay_startup(&mut self, startup: Startup) {
        self.replay_end = startup.ended;
        let rest = std::mem::take(&mut self.replay);
        self.replay = startup.into_packets().chain(rest).collect();
    }

    /// Sends a packet (or end of stream when `pkt` is null). Returns false if
    /// the decoder is full and frames must be received first.
    pub(crate) fn send(&mut self, pkt: *const ff::AVPacket) -> Result<bool> {
        if let Some(paired) = self.paired.as_mut() {
            let sent = paired.send(pkt);
            self.follow_paired();
            return sent;
        }
        if self.leaves_out(pkt) {
            self.left_out += 1;
            return Ok(true);
        }
        if let Some(r) = self.rpus.as_mut()
            && !pkt.is_null()
        {
            // SAFETY: a packet of the caller's.
            r.sent(unsafe { &*pkt });
        }
        // Round again when the native decoder is started again after
        // failing: it takes the startup packets, then this one. Without one,
        // FFmpeg's decoder takes them below.
        while let Some(native) = self.native.as_mut() {
            match native.send(pkt) {
                // A refusal by the bitstream filter is returned: it skips the
                // damaged stretch rather than falling back to software for
                // the rest of the file.
                Err(e) if !e.is_annexb_refused() => self.leave_native(e)?,
                sent => return sent,
            }
        }
        #[cfg(test)]
        if let Some(bsf) = self.bsf_check.as_mut()
            && !pkt.is_null()
        {
            bsf.send(pkt)?;
            bsf.drain(|_| Ok(()))?;
        }
        loop {
            let again = self.replay.front().map(|p| p.as_ptr().cast_const());
            let Some(accepted) = self.send_ffmpeg(again.unwrap_or(pkt))? else {
                continue;
            };
            if again.is_none() || !accepted {
                return Ok(accepted);
            }
            self.replay.pop_front();
        }
    }

    /// Sends a packet to FFmpeg's decoder: `None` when the hardware couldn't
    /// go on and another took over, which hasn't had the packet.
    fn send_ffmpeg(&mut self, pkt: *const ff::AVPacket) -> Result<Option<bool>> {
        let mut sent = self.send_to_ctx(pkt);
        if let Some(gpu) = self.gpu.as_mut() {
            sent = gpu.sent(pkt, sent);
        } else if let Some(wrapper) = self.wrapper.as_mut() {
            if let Ok(true) = sent {
                wrapper.startup.sent(pkt);
            }
        } else {
            return sent.map(Some);
        }
        match sent {
            Ok(accepted) => Ok(Some(accepted)),
            Err(why) => {
                self.leave_hardware(why)?;
                Ok(None)
            }
        }
    }

    /// Has another decoder take over from FFmpeg's in hardware.
    fn leave_hardware(&mut self, why: Error) -> Result<()> {
        if self.gpu.is_some() {
            self.leave_gpu(why)
        } else {
            self.leave_wrapper(why)
        }
    }

    fn send_to_ctx(&mut self, pkt: *const ff::AVPacket) -> Result<bool> {
        if self.ctx.is_null() {
            return Err(Error::Unsupported("decoder closed after a failure".into()));
        }
        // SAFETY: ctx is open; pkt valid or null.
        let r = unsafe { ff::avcodec_send_packet(self.ctx, pkt) };
        if r == ff::AVERROR_EAGAIN || r == ff::AVERROR_EOF_ {
            return Ok(false);
        }
        if r == ff::AVERROR_INVALIDDATA_ {
            log::debug!("{}: skipping invalid packet", self.name);
            return Ok(true);
        }
        check(r, "send packet")?;
        Ok(true)
    }

    /// Receives a frame. `Ok(None)` means more input is needed, `Ok(Some(false))`
    /// means the decoder is fully drained.
    pub fn receive(&mut self, frame: &mut Frame) -> Result<Option<bool>> {
        if let Some(paired) = self.paired.as_mut() {
            let received = paired.receive(frame);
            self.follow_paired();
            return received;
        }
        if let Some(native) = self.native.as_mut() {
            match native.receive(frame, self.skip) {
                Ok(received) => {
                    if received == Some(true) {
                        self.skip = None;
                        if let Some(rpus) = self.rpus.as_mut() {
                            rpus.attach(frame.0);
                        }
                    }
                    return Ok(received);
                }
                Err(e) => {
                    let ended = native.ended();
                    self.leave_native(e)?;
                    if !ended {
                        return Ok(None);
                    }
                    self.replay_end = true;
                }
            }
        }
        if self.ctx.is_null() {
            return Err(Error::Unsupported("decoder closed after a failure".into()));
        }
        loop {
            // SAFETY: ctx is open; frame valid.
            let r = unsafe { ff::avcodec_receive_frame(self.ctx, frame.0) };
            let gpu = self.gpu.as_ref().and_then(|gpu| gpu.gave_up(r));
            let wrapper = self.wrapper.as_ref().and_then(|w| w.gave_up(r));
            if let Some(why) = gpu.or(wrapper) {
                self.leave_hardware(why)?;
                if self.replay_end {
                    continue;
                }
                return Ok(None);
            }
            if r == ff::AVERROR_EAGAIN {
                if self.replay_end {
                    if self.send(std::ptr::null())? {
                        self.replay_end = false;
                    }
                    continue;
                }
                return Ok(None);
            }
            if r == ff::AVERROR_EOF_ {
                return Ok(Some(false));
            }
            check(r, "receive frame")?;
            if let Some(s) = self.skip {
                // SAFETY: a decoded frame, our reference to it dropped when
                // it is left out.
                unsafe {
                    let f = &*frame.0;
                    if s.drops(f.best_effort_timestamp, f.duration) {
                        ff::av_frame_unref(frame.0);
                        continue;
                    }
                }
                self.skip = None;
            }
            if let Some(gpu) = self.gpu.as_mut() {
                if let Err(why) = gpu.take(frame) {
                    self.leave_gpu(why)?;
                    if self.replay_end {
                        continue;
                    }
                    return Ok(None);
                }
            } else if let Some(wrapper) = self.wrapper.as_mut() {
                copy_out(frame)?;
                wrapper.startup.over();
            }
            if let Some(rpus) = self.rpus.as_mut() {
                rpus.attach(frame.0);
            }
            return Ok(Some(true));
        }
    }

    /// Leaves out what a precise seek to `target` (media seconds) throws
    /// away: frames shown mostly before it are dropped before they are
    /// copied, and the pictures among them that no other picture is decoded
    /// from are not decoded at all. Frames without a duration count as
    /// lasting `frame_duration`. Ends at the first frame kept, or a flush.
    pub(crate) fn skip_before(&mut self, target: f64, frame_duration: f64) {
        let tb = crate::q2d(self.time_base);
        let skip = (tb > 0.0).then(|| Skip {
            target: (target + self.origin) / tb,
            frame_duration: frame_duration / tb,
            start: self.origin / tb,
        });
        match self.paired.as_mut() {
            Some(paired) => paired.skip_before(skip, target, frame_duration),
            None => self.skip = skip,
        }
    }

    /// Whether `pkt` holds only pictures a precise seek skips that no other
    /// picture needs.
    fn leaves_out(&mut self, pkt: *const ff::AVPacket) -> bool {
        let (Some(skip), Some(nal)) = (self.skip, self.nal.as_mut()) else {
            return false;
        };
        if pkt.is_null() {
            return false;
        }
        // SAFETY: a valid packet holding `size` bytes at `data`.
        unsafe {
            let p = &*pkt;
            if p.pts == ff::AV_NOPTS_VALUE || p.data.is_null() || !skip.drops(p.pts, p.duration) {
                return false;
            }
            nal.disposable(std::slice::from_raw_parts(p.data, p.size.max(0) as usize))
        }
    }

    /// Lets the hardware decoder lend its buffers as shared frames while
    /// [`shared_frames`] is on: the player's video decoder only, whose
    /// frames go to the renderer alone. Nothing for 3D pairing, which works
    /// on copies, but on a PC, where the GPU pairs the eyes. Fields are
    /// put together in memory everywhere.
    pub(crate) fn share_frames(&mut self) {
        if let Some(paired) = self.paired.as_mut() {
            if fp_core::on_a_pc() && !matches!(paired, Paired::Deinterlace(_)) {
                paired.inner_mut().share_frames();
            }
            return;
        }
        if let Some(native) = self.native.as_mut() {
            native.share_frames();
        }
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.share_frames();
        }
    }

    /// A flag that, once set, cuts the native decoder's waits for the
    /// device short (the player sets it when closing).
    pub(crate) fn set_interrupt(&mut self, flag: Arc<AtomicBool>) {
        if let Some(paired) = self.paired.as_mut() {
            paired.inner_mut().set_interrupt(flag);
        } else if let Some(native) = self.native.as_mut() {
            native.set_interrupt(flag);
        }
    }

    #[cfg(test)]
    pub(crate) fn enable_annexb_check(&mut self, input: &crate::input::Input, index: usize) {
        if let Some(paired) = self.paired.as_mut() {
            paired.inner_mut().enable_annexb_check(input, index);
            return;
        }
        if self.native.is_some() {
            return;
        }
        if let Some(&st) = input.streams().get(index) {
            // SAFETY: `st` is valid while `input` lives.
            self.bsf_check = unsafe {
                crate::v4l2::AnnexbFilter::open((*st).codecpar, (*st).time_base)
                    .ok()
                    .flatten()
            };
        }
    }

    pub fn flush(&mut self) {
        self.skip = None;
        if let Some(rpus) = self.rpus.as_mut() {
            rpus.forget();
        }
        #[cfg(test)]
        if let Some(bsf) = self.bsf_check.as_mut() {
            bsf.flush();
        }
        if let Some(paired) = self.paired.as_mut() {
            return paired.flush();
        }
        if let Some(native) = self.native.as_mut() {
            return native.flush();
        }
        self.replay.clear();
        self.replay_end = false;
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.flush();
        }
        if let Some(wrapper) = self.wrapper.as_mut() {
            wrapper.startup.forget();
        }
        if !self.ctx.is_null() {
            // SAFETY: ctx is open.
            unsafe { ff::avcodec_flush_buffers(self.ctx) };
        }
    }

    /// Best-effort presentation time of a decoded frame in seconds on the
    /// media's timeline.
    pub fn frame_time(&self, frame: &Frame) -> Option<f64> {
        // SAFETY: valid frame.
        let ts = unsafe { (*frame.0).best_effort_timestamp };
        (ts != ff::AV_NOPTS_VALUE).then(|| ts as f64 * crate::q2d(self.time_base) - self.origin)
    }

    pub fn frame_duration(&self, frame: &Frame) -> f64 {
        // SAFETY: valid frame.
        let d = unsafe { (*frame.0).duration };
        if d > 0 {
            d as f64 * crate::q2d(self.time_base)
        } else {
            0.0
        }
    }
}
