//! A part of the video that repeats, between two marks set as it plays.

/// The shortest part, so one marked twice in the same place can be watched.
const SHORTEST: f64 = 1.0;

/// Without a start it begins at the video's beginning; without an end it
/// lasts to the video's.
#[derive(Default)]
pub struct LoopPart {
    start: Option<f64>,
    end: Option<f64>,
    /// How often the video had been sought when it last played inside the
    /// part. Reaching the end by a seek leaves the part instead.
    inside: Option<u64>,
}

impl LoopPart {
    /// Marks the start at `t`; an end before it belonged to another part.
    pub fn mark_start(&mut self, t: f64) {
        self.end = self.end.filter(|&end| end > t);
        self.start = Some(match self.end {
            Some(end) => t.min(end - SHORTEST).max(0.0),
            None => t,
        });
    }

    /// Marks the end at `t`, which the video, sought `seeks` times, is at; a
    /// start after it belonged to another part.
    pub fn mark_end(&mut self, t: f64, seeks: u64) {
        self.start = self.start.filter(|&start| start <= t);
        self.end = Some(t.max(self.start.unwrap_or(0.0) + SHORTEST));
        self.inside = Some(seeks);
    }

    pub fn clear(&mut self) {
        *self = LoopPart::default();
    }

    /// The same part for the video opened again, whose seeks are counted
    /// anew: it repeats once the video plays inside it.
    pub fn reopened(&self) -> LoopPart {
        LoopPart {
            inside: None,
            ..*self
        }
    }

    /// Where it starts and ends in a video `duration` long, once either is
    /// marked.
    pub fn range(&self, duration: f64) -> Option<(f64, f64)> {
        (self.start.is_some() || self.end.is_some())
            .then(|| (self.start.unwrap_or(0.0), self.end.unwrap_or(duration)))
    }

    /// Whether the video, sought `seeks` times, stays in it.
    pub fn repeats(&self, seeks: u64) -> bool {
        self.inside == Some(seeks)
    }

    /// Where to go back to with the video playing at `t`, sought `seeks`
    /// times; `over`, at its own end. Call it as the video plays, so it
    /// knows how the end was reached.
    pub fn again(&mut self, t: f64, seeks: u64, over: bool) -> Option<f64> {
        let (start, end) = self.range(f64::INFINITY)?;
        if t >= end || over {
            return (self.inside == Some(seeks)).then_some(start);
        }
        if t >= start {
            self.inside = Some(seeks);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_played_through_starts_again() {
        let mut part = LoopPart::default();
        assert_eq!(part.again(50.0, 0, true), None, "nothing marked");
        part.mark_start(10.0);
        assert_eq!(part.range(100.0), Some((10.0, 100.0)));
        assert_eq!(part.again(10.1, 0, false), None);
        assert_eq!(part.again(99.9, 0, true), Some(10.0), "no end: the video's");
        part.mark_end(20.0, 1);
        assert_eq!(part.range(100.0), Some((10.0, 20.0)));
        assert_eq!(part.again(20.0, 1, false), Some(10.0));
        assert_eq!(part.again(10.0, 2, false), None);
        assert_eq!(part.again(20.1, 2, false), Some(10.0));
        part.clear();
        assert_eq!(part.again(20.1, 2, false), None);
    }

    #[test]
    fn a_seek_past_the_end_leaves_the_part_until_it_is_played_again() {
        let mut part = LoopPart::default();
        part.mark_start(10.0);
        part.mark_end(20.0, 0);
        assert_eq!(part.again(15.0, 1, false), None);
        assert_eq!(part.again(40.0, 2, false), None);
        assert_eq!(part.again(100.0, 2, true), None);
        assert_eq!(part.again(5.0, 3, false), None, "before it: plays into it");
        assert_eq!(part.again(12.0, 3, false), None);
        assert_eq!(part.again(20.0, 3, false), Some(10.0));
    }

    #[test]
    fn a_part_kept_through_a_reopen_repeats_once_played_in() {
        let mut part = LoopPart::default();
        part.mark_start(10.0);
        part.mark_end(20.0, 4);
        // Opened again past its end, the new player's seeks start over.
        let mut past = part.reopened();
        assert_eq!(past.range(100.0), Some((10.0, 20.0)));
        assert_eq!(past.again(40.0, 4, false), None, "no jump back");
        let mut inside = part.reopened();
        assert_eq!(inside.again(15.0, 1, false), None);
        assert_eq!(inside.again(20.0, 1, false), Some(10.0));
    }

    #[test]
    fn a_mark_on_the_wrong_side_begins_another_part() {
        let mut part = LoopPart::default();
        part.mark_start(10.0);
        part.mark_end(20.0, 0);
        part.mark_start(30.0);
        assert_eq!(part.range(100.0), Some((30.0, 100.0)));
        part.mark_end(5.0, 0);
        assert_eq!(part.range(100.0), Some((0.0, 5.0)));
    }

    #[test]
    fn both_marks_in_one_place_leave_a_second() {
        let mut part = LoopPart::default();
        part.mark_start(10.0);
        part.mark_end(10.0, 0);
        assert_eq!(part.range(100.0), Some((10.0, 11.0)));
        part.mark_start(10.8);
        assert_eq!(part.range(100.0), Some((10.0, 11.0)));
    }
}
