//! What a hardware decoder was sent while it starts up.

use super::Packet;
use fp_ffmpeg_sys as ff;

/// The most packets kept.
const STARTUP_PACKETS: usize = 240;

/// The packets a hardware decoder was sent before its first frame, for the
/// one that takes over should it fail by then. None are kept once it gave a
/// frame, or when there are too many.
pub(super) struct Startup(Option<Vec<Packet>>);

impl Startup {
    pub(super) fn new() -> Startup {
        Startup(Some(Vec::new()))
    }

    pub(super) fn keep(&mut self, pkt: *const ff::AVPacket) {
        let Some(kept) = self.0.as_mut() else {
            return;
        };
        let copy = Packet::new();
        // SAFETY: adds a reference to the caller's packet.
        if kept.len() < STARTUP_PACKETS && unsafe { ff::av_packet_ref(copy.as_ptr(), pkt) } >= 0 {
            kept.push(copy);
        } else {
            self.0 = None;
        }
    }

    /// Whether everything sent so far is here, so that a decoder taking over
    /// misses nothing.
    pub(super) fn complete(&self) -> bool {
        self.0.is_some()
    }

    /// It gave a frame.
    pub(super) fn over(&mut self) {
        self.0 = None;
    }

    /// After a seek: what was sent before it is no use.
    pub(super) fn forget(&mut self) {
        if let Some(kept) = self.0.as_mut() {
            kept.clear();
        }
    }

    pub(super) fn into_packets(self) -> impl Iterator<Item = Packet> {
        self.0.into_iter().flatten()
    }

    /// What a log line about another decoder taking over adds.
    pub(super) fn resumes(&self) -> &'static str {
        if self.complete() {
            ""
        } else {
            " (resumes at the next keyframe)"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_are_kept_until_a_frame_or_too_many() {
        let send = |s: &mut Startup, n: usize| (0..n).for_each(|_| s.keep(Packet::new().as_ptr()));
        let mut s = Startup::new();
        send(&mut s, 3);
        s.forget();
        assert!(s.complete(), "a seek starts it over");
        send(&mut s, STARTUP_PACKETS);
        assert!(s.complete());
        send(&mut s, 1);
        assert!(!s.complete());
        assert_eq!(s.into_packets().count(), 0);

        let mut s = Startup::new();
        send(&mut s, 2);
        s.over();
        send(&mut s, 2);
        s.forget();
        assert!(!s.complete());

        let mut s = Startup::new();
        send(&mut s, 2);
        assert_eq!(s.into_packets().count(), 2);
    }
}
