//! When the viewer last did something, which keeps the controls up.

use fp_xr::Hand;
use glam::Vec3;
use std::time::{Duration, Instant};

pub(super) struct Activity {
    last: Instant,
    /// Each hand's ray direction when it last counted as moving.
    aims: [Option<Vec3>; 2],
}

impl Activity {
    pub(super) fn new() -> Self {
        Self {
            last: Instant::now(),
            aims: [None; 2],
        }
    }

    /// They are doing something now.
    pub(super) fn note(&mut self) {
        self.last = Instant::now();
    }

    pub(super) fn idle_for(&self) -> Duration {
        self.last.elapsed()
    }

    /// Notes what the hands do: point at a panel (`over_ui`), or give a
    /// command (`commanded`).
    pub(super) fn track(&mut self, hands: &[Hand; 2], over_ui: bool, commanded: bool) {
        // Pointing at a panel only counts as activity while the ray moves
        // or a trigger or grip is pulled: a hand resting with its ray on the
        // control bar must not keep it up forever.
        let mut moved = false;
        for (hand, aim) in hands.iter().zip(&mut self.aims) {
            if let Some((_, rot)) = hand.aim {
                let dir = rot * Vec3::NEG_Z;
                match *aim {
                    Some(prev) if prev.angle_between(dir) < 4f32.to_radians() => {}
                    _ => {
                        moved |= aim.is_some();
                        *aim = Some(dir);
                    }
                }
            }
        }
        let pulling = hands.iter().any(|h| h.trigger > 0.3 || h.squeeze > 0.5);
        if (over_ui && (moved || pulling)) || commanded {
            self.note();
        }
    }
}
