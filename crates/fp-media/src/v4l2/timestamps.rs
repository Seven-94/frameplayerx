//! The presentation times of the packets in the decoder.

/// Maps the V4L2 buffer timestamps we hand out to packet timing. Ids count
/// up from 1; 0 marks the primer. Seeks raise a floor below which ids are
/// stale.
#[derive(Default)]
pub(crate) struct Timestamps {
    next: u64,
    floor: u64,
    map: std::collections::BTreeMap<u64, (i64, i64)>,
}

/// Ids kept before the oldest entries are forgotten (packets that never
/// produced a frame, e.g. dropped by the decoder).
const TIMESTAMPS_KEPT: usize = 256;

impl Timestamps {
    pub(crate) fn insert(&mut self, pts: i64, duration: i64) -> u64 {
        self.next = self.next.max(self.floor) + 1;
        self.map.insert(self.next, (pts, duration));
        while self.map.len() > TIMESTAMPS_KEPT {
            self.map.pop_first();
        }
        self.next
    }

    /// Timing of a decoded frame; `None` for the primer and stale ids.
    pub(crate) fn get(&self, id: u64) -> Option<(i64, i64)> {
        if id <= self.floor {
            return None;
        }
        self.map.get(&id).copied()
    }

    /// Forgets everything queued so far (a seek).
    pub(crate) fn invalidate(&mut self) {
        self.floor = self.next;
        self.map.clear();
    }

    /// V4L2 timestamps are a `timeval`; ids travel in it unchanged.
    pub(crate) fn to_timeval(id: u64) -> (i64, i64) {
        ((id / 1_000_000) as i64, (id % 1_000_000) as i64)
    }

    pub(crate) fn from_timeval(sec: i64, usec: i64) -> u64 {
        (sec.max(0) as u64) * 1_000_000 + usec.max(0) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_round_trip_and_invalidate() {
        let mut t = Timestamps::default();
        let a = t.insert(100, 1);
        let b = t.insert(200, 1);
        assert!(a >= 1 && b > a);
        let (s, u) = Timestamps::to_timeval(b);
        assert_eq!(Timestamps::from_timeval(s, u), b);
        assert_eq!(t.get(a), Some((100, 1)));
        assert_eq!(t.get(0), None, "primer");
        t.invalidate();
        assert_eq!(t.get(b), None, "stale after a seek");
        let c = t.insert(300, 1);
        assert!(c > b);
        assert_eq!(t.get(c), Some((300, 1)));
        let big = 1_234_567_890;
        let (s, u) = Timestamps::to_timeval(big);
        assert_eq!((s, u), (1234, 567_890));
        assert_eq!(Timestamps::from_timeval(s, u), big);
        for i in 0..1000 {
            t.insert(i, 1);
        }
        assert!(t.map.len() <= TIMESTAMPS_KEPT);
    }
}
