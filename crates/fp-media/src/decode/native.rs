//! Decoding with the Frame's hardware decoder, driven directly
//! ([`crate::v4l2`]), and what happens when it fails.

use super::owned::Parameters;
use super::startup::Startup;
use super::{Decoder, Frame, HwDecode, Packet, Skip};
use crate::v4l2::V4l2Decoder;
use crate::{Error, Result};
use fp_ffmpeg_sys as ff;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long the native decoder waits, its failed session closed, before
/// starting again when it failed to start with nothing else on the driver
/// ([`Decoder::leave_native`]). A guess: how long the firmware takes to
/// recover after a crash hasn't been measured.
const RESTART_WAIT: Duration = Duration::from_secs(2);

/// Whether `why`, a native decoder failing before its first frame, is it
/// being short of room rather than refusing the stream. A refusal to admit it
/// says who holds the driver already.
fn start_failure(why: &Error) -> bool {
    why.out_of_room() && !matches!(why, Error::HardwareBusy(..))
}

/// Waits for `time`, or until the player closes (`quit`): then false.
fn wait(time: Duration, quit: Option<&AtomicBool>) -> bool {
    let until = Instant::now() + time;
    loop {
        if quit.is_some_and(|q| q.load(Ordering::Acquire)) {
            return false;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(Duration::from_millis(20)));
    }
}

/// What the player asked of its decoder, for one started in its place.
#[derive(Default)]
struct Asked {
    share: bool,
    interrupt: Option<Arc<AtomicBool>>,
}

pub(super) struct Native {
    dec: V4l2Decoder,
    asked: Asked,
    /// For opening what takes over.
    par: Parameters,
    hw: HwDecode,
    startup: Startup,
    /// Startup packets to send again before new ones, into a decoder
    /// started afresh after it failed to start.
    replay: VecDeque<Packet>,
    /// It has been started again once: a failure now goes to the fallback.
    restarted: bool,
}

impl Native {
    fn open(par: Parameters, time_base: ff::AVRational, hw: HwDecode) -> Result<Native> {
        Ok(Native {
            dec: V4l2Decoder::open(par.as_ptr(), time_base)?,
            asked: Asked::default(),
            par,
            hw,
            startup: Startup::new(),
            replay: VecDeque::new(),
            restarted: false,
        })
    }

    /// As [`Decoder::send`], what is to be sent again first.
    pub(super) fn send(&mut self, pkt: *const ff::AVPacket) -> Result<bool> {
        while let Some(p) = self.replay.front() {
            if !self.dec.send(p.as_ptr())? {
                return Ok(false);
            }
            self.startup.sent(p.as_ptr());
            self.replay.pop_front();
        }
        let accepted = self.dec.send(pkt)?;
        if accepted {
            self.startup.sent(pkt);
        }
        Ok(accepted)
    }

    /// As [`Decoder::receive`], the frames `skip` drops left out.
    pub(super) fn receive(
        &mut self,
        frame: &mut Frame,
        skip: Option<Skip>,
    ) -> Result<Option<bool>> {
        let received = self.dec.receive(frame.0, |pts, duration| {
            skip.is_none_or(|s| !s.drops(pts, duration))
        })?;
        if received == Some(true) {
            self.startup.over();
        }
        Ok(received)
    }

    /// Whether the end of the stream was sent.
    pub(super) fn ended(&self) -> bool {
        self.dec.ended()
    }

    pub(super) fn share_frames(&mut self) {
        self.asked.share = true;
        self.dec.share_frames();
    }

    pub(super) fn set_interrupt(&mut self, flag: Arc<AtomicBool>) {
        self.asked.interrupt = Some(flag.clone());
        self.dec.set_interrupt(flag);
    }

    pub(super) fn flush(&mut self) {
        self.dec.flush();
        self.startup.forget();
        self.replay.clear();
    }
}

impl Decoder {
    pub(super) fn open_native(
        par: *const ff::AVCodecParameters,
        time_base: ff::AVRational,
        hw: HwDecode,
    ) -> Result<Decoder> {
        let native = Native::open(Parameters::copy(par)?, time_base, hw)?;
        let mut dec = Decoder::empty(time_base);
        dec.name = format!("v4l2 ({})", native.dec.device);
        dec.hardware = true;
        dec.native = Some(Box::new(native));
        Ok(dec)
    }

    /// Replaces a failed native decoder with the next candidates (FFmpeg's
    /// V4L2 wrapper, then software), replaying startup packets into it.
    /// One that failed to start with no other program on the driver wasn't
    /// short of room: its firmware can refuse a session for a while after
    /// crashing (Steam's store trailers have done that), so it is started
    /// once more, [`RESTART_WAIT`] after its session closed, and then goes
    /// to software.
    pub(super) fn leave_native(&mut self, why: Error) -> Result<()> {
        let Some(native) = self.native.take() else {
            return Ok(());
        };
        let Native {
            dec,
            asked,
            par,
            hw,
            startup,
            replay,
            restarted,
        } = *native;
        let start = startup.complete() && start_failure(&why);
        let others = if start {
            dec.other_programs()
        } else {
            Vec::new()
        };
        let alone = start && others.is_empty();
        let restart = alone && !restarted && !dec.ended();
        if restart {
            log::warn!(
                "{}: {why}; nothing else holds the driver: starting it again in {} s",
                self.name,
                RESTART_WAIT.as_secs_f32()
            );
        } else {
            log::warn!(
                "{}: {why}; falling back to FFmpeg decoding{}",
                self.name,
                startup.resumes()
            );
        }
        let again: VecDeque<Packet> = startup.into_packets().chain(replay).collect();
        // FFmpeg's V4L2 wrapper feeds the device the same way, so a stream
        // the hardware flags as broken goes straight to software, as does
        // one it couldn't start with nothing else on it: firmware refusing
        // a session refuses the wrapper's too. So does one it went silent
        // on, as nothing tells when the wrapper gets no answer.
        let next_hw = if dec.pictures_broken() || dec.stalled() || alone {
            HwDecode::Off
        } else {
            hw
        };
        let holders = match &why {
            Error::HardwareBusy(_, h) => Some(h.clone()),
            why if why.out_of_memory() => Some(dec.memory_holders()),
            _ => None,
        };
        // Close the failed device session before opening the next decoder:
        // FFmpeg's V4L2 wrapper needs a session of its own, and the driver
        // refuses one more while Steam holds others, so it went to software.
        drop(dec);
        if restart {
            if !wait(RESTART_WAIT, asked.interrupt.as_deref()) {
                return Err(Error::Interrupted);
            }
            match V4l2Decoder::open(par.as_ptr(), self.time_base) {
                Ok(dec) => {
                    log::info!("{}: started again", self.name);
                    let mut native = Native {
                        dec,
                        asked: Asked::default(),
                        par,
                        hw,
                        startup: Startup::new(),
                        replay: again,
                        restarted: true,
                    };
                    if asked.share {
                        native.share_frames();
                    }
                    if let Some(flag) = asked.interrupt {
                        native.set_interrupt(flag);
                    }
                    self.native = Some(Box::new(native));
                    return Ok(());
                }
                Err(e) => log::warn!("{}: starting again: {e}", self.name),
            }
        }
        let mut next = Self::open_with(par.as_ptr(), self.time_base, next_hw, false)?;
        std::mem::swap(&mut self.ctx, &mut next.ctx);
        self.name = std::mem::take(&mut next.name);
        self.hardware = next.hardware;
        self.wrapper = next.wrapper.take();
        let mut holders = holders.unwrap_or_else(|| std::mem::take(&mut next.hardware_holders));
        if start {
            holders.nobody_else = alone;
            if holders.programs.is_empty() {
                holders.programs = others;
            }
        }
        self.set_hardware_error(Arc::new(why), holders);
        self.replay = again;
        log::info!("now decoding with {}", self.name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_to_start_again_ends_when_the_player_closes() {
        assert!(wait(Duration::from_millis(30), None));
        let quit = Arc::new(AtomicBool::new(false));
        assert!(wait(Duration::from_millis(30), Some(&quit)));
        let closes = {
            let quit = quit.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                quit.store(true, Ordering::Release);
            })
        };
        let start = Instant::now();
        assert!(!wait(Duration::from_secs(30), Some(&quit)));
        assert!(start.elapsed() < Duration::from_secs(5));
        closes.join().unwrap();
    }

    #[test]
    fn a_start_short_of_room_is_told_from_a_refusal() {
        assert!(start_failure(&Error::HardwareMemory("STREAMON".into())));
        assert!(start_failure(&Error::HardwareTaken("STREAMON".into())));
        // A stream it can't decode, or one it said it had no room for.
        assert!(!start_failure(&Error::Unsupported(
            "V4L2: 10 pictures in a row flagged as broken".into()
        )));
        assert!(!start_failure(&Error::HardwareBusy(
            "held by Steam".into(),
            Default::default()
        )));
        assert!(!start_failure(&Error::HardwareTooBig("8192x8192".into())));
    }
}
