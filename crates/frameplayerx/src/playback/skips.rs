//! What a server marks in a video: Skip intro, Skip recap and Skip credits
//! while they play, intros skipped without a press, and Up next in an
//! episode's last credits when the series' next episode follows.

use fp_core::source::{Segment, SegmentKind};

/// Credits ending this close to the end of the video are its last.
const END_SLACK: f64 = 3.0;
/// How long Up next counts down with Autoplay on, in seconds of playing.
pub const COUNTDOWN: f64 = 10.0;

/// What the player offers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Offer {
    /// Skip intro, Skip recap or Skip credits: a jump to `to`.
    Skip { kind: SegmentKind, to: f64 },
    /// The series' next episode, in the last credits. With Autoplay on, it
    /// starts once `left` seconds more have played.
    UpNext { left: Option<f64> },
}

/// The offer for one video as it plays.
#[derive(Clone, Debug, Default)]
pub struct Skips {
    /// The segment playing at the last offer.
    current: Option<usize>,
    /// The segment whose offer was hidden, until it is left.
    hidden: Option<usize>,
    /// Where Up next started counting down, in the video's time.
    countdown_from: Option<f64>,
    /// The furthest the video has got since it last began.
    reached: f64,
}

fn end(s: &Segment, duration: f64) -> f64 {
    s.end.unwrap_or(duration).min(duration)
}

fn plays_at(s: &Segment, t: f64, duration: f64) -> bool {
    s.start <= t && t < end(s, duration) - 0.5
}

impl Skips {
    /// The offer at `t` of a video `duration` long: Up next in its last
    /// credits when `next` (the series' next episode follows), counting
    /// down with `autoplay`.
    pub fn offer(
        &mut self,
        segments: &[Segment],
        t: f64,
        duration: f64,
        next: bool,
        autoplay: bool,
    ) -> Option<Offer> {
        let at = segments.iter().position(|s| plays_at(s, t, duration));
        self.current = at;
        if self.hidden != at {
            self.hidden = None;
        }
        let Some(i) = at.filter(|_| self.hidden.is_none()) else {
            self.countdown_from = None;
            return None;
        };
        let s = &segments[i];
        let end = end(s, duration);
        let last = s.kind == SegmentKind::Credits && end >= duration - END_SLACK;
        if !(last && next) {
            self.countdown_from = None;
            return Some(Offer::Skip {
                kind: s.kind,
                to: end,
            });
        }
        let from = match self.countdown_from {
            Some(from) if from <= t => from,
            _ => t,
        };
        self.countdown_from = Some(from);
        Some(Offer::UpNext {
            left: autoplay.then(|| (COUNTDOWN - (t - from)).max(0.0)),
        })
    }

    /// Where the intro playing at `t` ends, to go there without a press.
    /// None once the video has been further: an intro gone back to plays.
    /// Call it at every `t`, so it knows.
    pub fn past_intro(&mut self, segments: &[Segment], t: f64, duration: f64) -> Option<f64> {
        let back = t < self.reached;
        self.reached = self.reached.max(t);
        segments
            .iter()
            .filter(|s| !back && s.kind == SegmentKind::Intro)
            .find(|s| plays_at(s, t, duration))
            .map(|s| end(s, duration))
    }

    /// The video ended: played again, its intro is new again.
    pub fn ended(&mut self) {
        self.reached = 0.0;
    }

    /// Hides the offer until its segment is left.
    pub fn hide(&mut self) {
        self.hidden = self.current;
        self.countdown_from = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segments() -> Vec<Segment> {
        vec![
            Segment {
                kind: SegmentKind::Intro,
                start: 10.0,
                end: Some(70.0),
            },
            Segment {
                kind: SegmentKind::Credits,
                start: 500.0,
                end: Some(506.0),
            },
            Segment {
                kind: SegmentKind::Credits,
                start: 900.0,
                end: None,
            },
        ]
    }

    #[test]
    fn an_intro_offers_a_skip_to_its_end_and_nothing_outside_it() {
        let mut s = Skips::default();
        let skip = s.offer(&segments(), 30.0, 1000.0, true, true);
        assert_eq!(
            skip,
            Some(Offer::Skip {
                kind: SegmentKind::Intro,
                to: 70.0
            })
        );
        assert_eq!(s.offer(&segments(), 80.0, 1000.0, true, true), None);
    }

    #[test]
    fn credits_with_more_after_them_are_skipped_not_up_next() {
        let mut s = Skips::default();
        assert_eq!(
            s.offer(&segments(), 502.0, 1000.0, true, true),
            Some(Offer::Skip {
                kind: SegmentKind::Credits,
                to: 506.0
            })
        );
    }

    #[test]
    fn the_last_credits_offer_up_next_counting_down_as_they_play() {
        let mut s = Skips::default();
        let at = |s: &mut Skips, t| s.offer(&segments(), t, 1000.0, true, true);
        assert_eq!(at(&mut s, 903.0), Some(Offer::UpNext { left: Some(10.0) }));
        assert_eq!(at(&mut s, 907.0), Some(Offer::UpNext { left: Some(6.0) }));
        assert_eq!(at(&mut s, 920.0), Some(Offer::UpNext { left: Some(0.0) }));
        // A skip back starts it again.
        assert_eq!(at(&mut s, 901.0), Some(Offer::UpNext { left: Some(10.0) }));
    }

    #[test]
    fn without_autoplay_up_next_waits_and_without_a_next_the_credits_are_skipped() {
        let mut s = Skips::default();
        assert_eq!(
            s.offer(&segments(), 950.0, 1000.0, true, false),
            Some(Offer::UpNext { left: None })
        );
        assert_eq!(
            s.offer(&segments(), 950.0, 1000.0, false, true),
            Some(Offer::Skip {
                kind: SegmentKind::Credits,
                to: 1000.0
            })
        );
    }

    #[test]
    fn an_intro_is_passed_once_and_plays_when_gone_back_to() {
        let mut s = Skips::default();
        let at = |s: &mut Skips, t| s.past_intro(&segments(), t, 1000.0);
        assert_eq!(at(&mut s, 9.0), None);
        assert_eq!(at(&mut s, 10.0), Some(70.0));
        assert_eq!(at(&mut s, 70.0), None);
        assert_eq!(at(&mut s, 502.0), None, "credits keep their button");
        assert_eq!(at(&mut s, 10.0), None);
        assert_eq!(at(&mut s, 40.0), None);
        s.ended();
        assert_eq!(at(&mut s, 0.0), None);
        assert_eq!(at(&mut s, 10.0), Some(70.0));
        // Resumed part way through one.
        assert_eq!(at(&mut Skips::default(), 40.0), Some(70.0));
    }

    #[test]
    fn a_hidden_offer_stays_hidden_until_its_segment_is_left() {
        let mut s = Skips::default();
        s.offer(&segments(), 950.0, 1000.0, true, true);
        s.hide();
        assert_eq!(s.offer(&segments(), 960.0, 1000.0, true, true), None);
        s.offer(&segments(), 100.0, 1000.0, true, true);
        assert!(s.offer(&segments(), 960.0, 1000.0, true, true).is_some());
    }
}
