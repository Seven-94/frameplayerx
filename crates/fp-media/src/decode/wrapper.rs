//! Decoding with FFmpeg's V4L2 decoders, tried after our own, and software
//! taking over when one fails.

use super::owned::Parameters;
use super::startup::Startup;
use super::{Decoder, HwDecode};
use crate::{Error, Result, SessionHolders, check};
use fp_ffmpeg_sys as ff;
use std::sync::Arc;

/// What software needs to take over from one of FFmpeg's V4L2 decoders.
pub(super) struct Wrapper {
    par: Parameters,
    pub(super) startup: Startup,
    /// Why our own decoder, tried first, isn't the one decoding, and who held
    /// the driver: it says more than this one's failure, which follows from
    /// the same.
    pub(super) before: Option<(Arc<Error>, SessionHolders)>,
}

impl Wrapper {
    pub(super) fn new(par: *const ff::AVCodecParameters) -> Result<Wrapper> {
        Ok(Wrapper {
            par: Parameters::copy(par)?,
            startup: Startup::new(),
            before: None,
        })
    }

    /// Why it can't go on, if so, after answering `r` when asked for a frame.
    /// Damaged data is no reason.
    pub(super) fn gave_up(&self, r: i32) -> Option<Error> {
        let fine = [
            ff::AVERROR_EAGAIN,
            ff::AVERROR_EOF_,
            ff::AVERROR_INVALIDDATA_,
        ];
        check(r, "receive frame")
            .err()
            .filter(|_| !fine.contains(&r))
    }
}

impl Decoder {
    /// Hands over to software, replaying startup packets into it. The driver
    /// can let one of these decoders open and then have no room for it.
    pub(super) fn leave_wrapper(&mut self, why: Error) -> Result<()> {
        let Some(wrapper) = self.wrapper.take() else {
            return Ok(());
        };
        let Wrapper {
            par,
            startup,
            before,
        } = *wrapper;
        log::warn!(
            "{}: {why}; decoding in software{}",
            self.name,
            startup.resumes()
        );
        self.close_ctx();
        let mut next = Self::open_with(par.as_ptr(), self.time_base, HwDecode::Off, false)?;
        std::mem::swap(&mut self.ctx, &mut next.ctx);
        self.name = std::mem::take(&mut next.name);
        let (why, holders) = before.unwrap_or_else(|| (Arc::new(why), Default::default()));
        self.hardware_error = Some(why);
        self.hardware_holders = holders;
        self.replay_startup(startup);
        log::info!("now decoding with {}", self.name);
        Ok(())
    }
}
