//! Decoding on a PC's GPU ([`crate::gpu`]): FFmpeg's decoder, which another
//! takes over from when the GPU can't go on.

use super::owned::Parameters;
use super::startup::Startup;
use super::{Decoder, Frame, HW_SESSIONS, HwDecode};
use crate::gpu::Gpu;
use crate::{Error, Result, check};
use fp_ffmpeg_sys as ff;
use std::ffi::CStr;
use std::sync::atomic::Ordering;

pub(super) use crate::gpu::{Way, ways};

fn refused() -> Error {
    Error::Unsupported("the GPU refused the stream".into())
}

/// The GPU an FFmpeg decoder runs on, and what another needs to take over.
pub(super) struct OnGpu {
    gpu: Gpu,
    par: Parameters,
    startup: Startup,
    /// The end of the stream was sent.
    ended: bool,
}

impl OnGpu {
    /// What came of sending `pkt` to FFmpeg's decoder: an error is why the
    /// GPU can't go on, and then `pkt` is for the decoder taking over.
    pub(super) fn sent(&mut self, pkt: *const ff::AVPacket, sent: Result<bool>) -> Result<bool> {
        let accepted = sent?;
        if self.gpu.refused() {
            return Err(refused());
        }
        if accepted {
            if pkt.is_null() {
                self.ended = true;
            } else {
                self.startup.keep(pkt);
            }
        }
        Ok(accepted)
    }

    /// Why the GPU can't go on, if so, after FFmpeg's decoder answered `r`
    /// when asked for a frame.
    pub(super) fn gave_up(&self, r: i32) -> Option<Error> {
        if r != ff::AVERROR_EAGAIN
            && r != ff::AVERROR_EOF_
            && let Err(e) = check(r, "decode on the GPU")
        {
            return Some(e);
        }
        self.gpu.refused().then(refused)
    }

    /// Replaces a frame of FFmpeg's decoder with one for the player, or lets
    /// go of it when that fails.
    pub(super) fn take(&mut self, frame: &mut Frame) -> Result<()> {
        // SAFETY: a decoded frame, our reference given up on failure.
        unsafe {
            if let Err(e) = self.gpu.take(frame.0) {
                ff::av_frame_unref(frame.0);
                return Err(e);
            }
        }
        self.startup.over();
        Ok(())
    }

    pub(super) fn share_frames(&mut self) {
        self.gpu.share = true;
    }

    pub(super) fn flush(&mut self) {
        self.ended = false;
        self.startup.forget();
    }
}

impl Decoder {
    /// Opens the decoder `name` on the GPU.
    pub(super) fn open_on_gpu(
        way: Way,
        name: &CStr,
        par: *const ff::AVCodecParameters,
        time_base: ff::AVRational,
    ) -> Result<Decoder> {
        // SAFETY: par is valid for the call; the lookup gives a static
        // descriptor or null.
        unsafe {
            let codec = ff::avcodec_find_decoder_by_name(name.as_ptr());
            if codec.is_null() {
                return Err(Error::Unsupported(format!("no decoder {name:?}")));
            }
            let on = Box::new(OnGpu {
                gpu: Gpu::open(way, &*par)?,
                par: Parameters::copy(par)?,
                startup: Startup::new(),
                ended: false,
            });
            let mut dec = Self::try_open_with(codec, par, time_base, true, false, false, |ctx| {
                on.gpu.attach(ctx)
            })?;
            dec.name = format!("{} ({})", way.name(), dec.name);
            dec.gpu = Some(on);
            Ok(dec)
        }
    }

    /// Hands over from a decoder the GPU can't go on with to the next way
    /// it decodes, or to software, replaying startup packets into it.
    pub(super) fn leave_gpu(&mut self, why: &Error) -> Result<()> {
        let Some(on) = self.gpu.take() else {
            return Ok(());
        };
        log::warn!(
            "{}: {why}; trying another decoder{}",
            self.name,
            on.startup.resumes()
        );
        // SAFETY: our own context, null afterwards; it goes before the GPU
        // it uses.
        unsafe { ff::avcodec_free_context(&mut self.ctx) };
        if std::mem::take(&mut self.hardware) {
            HW_SESSIONS.fetch_sub(1, Ordering::Relaxed);
        }
        let par = on.par.as_ptr();
        // SAFETY: our copy of the parameters.
        let (ways, name) = ways(unsafe { (*par).codec_id });
        let tried = ways.iter().position(|&w| w == on.gpu.way);
        let mut next = ways[tried.map_or(ways.len(), |i| i + 1)..]
            .iter()
            .find_map(|&way| {
                Self::open_on_gpu(way, name, par, self.time_base)
                    .inspect_err(|e| log::info!("decoder unavailable: {e}"))
                    .ok()
            })
            .map_or_else(
                || Self::open_with(par, self.time_base, HwDecode::Off, false),
                Ok,
            )?;
        std::mem::swap(&mut self.ctx, &mut next.ctx);
        std::mem::swap(&mut self.hardware, &mut next.hardware);
        self.name = std::mem::take(&mut next.name);
        self.gpu = next.gpu.take();
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.gpu.share = on.gpu.share;
        }
        self.hardware_error = (!self.hardware).then(|| why.to_string());
        self.replay_end = on.ended;
        let rest = std::mem::take(&mut self.replay);
        self.replay = on.startup.into_packets().chain(rest).collect();
        log::info!("now decoding with {}", self.name);
        Ok(())
    }
}
