//! Steadies each hand's pointer ray with a One Euro filter (Casiez, Roussel
//! and Vogel, 2012), the speed-led smoothing toolkits use for pointers: hard
//! while the ray creeps, so shake is held back, and hardly at all while it
//! sweeps, so it doesn't trail.

use fp_xr::Hand;
use glam::{Quat, Vec3};

/// The cut-off (Hz) with the ray at rest, and how much it rises (Hz) for
/// each degree a second the ray's end moves. The rise is what shake in a
/// moving hand gets through by, and what keeps a sweep from trailing: at
/// most by 1 / (2π × rise) degrees, half a degree here. SteamVR steadies its
/// own laser with this filter (`overlayFiltering…` in its
/// default.vrsettings): the same at rest, and a rise of about 0.1 if its
/// units are what they seem, which trails by over a degree.
const REST_HZ: f32 = 1.0;
const RISE_HZ: f32 = 0.3;
/// The speed is eased too (Hz), so shake back and forth averages out of it.
const SPEED_HZ: f32 = 1.0;
/// How long a ray is taken to be when it wasn't drawn last frame: the length
/// one pointing at nothing is drawn.
const DEFAULT_REACH: f32 = 2.0;

#[derive(Clone, Copy)]
struct Filtered {
    pos: Vec3,
    rot: Quat,
    /// Last frame's tracked aim.
    last: (Vec3, Quat),
    /// How fast the ray's end moves, eased: degrees a second as seen from
    /// the hand, as a turn (around the axis) so opposite shakes cancel.
    velocity: Vec3,
}

#[derive(Default)]
pub(crate) struct AimStabilizer {
    steady: [Option<Filtered>; 2],
}

impl AimStabilizer {
    /// Replaces each hand's aim with its steadied one. `reach` is how far
    /// each hand's ray reached last frame.
    pub(crate) fn apply(&mut self, hands: &mut [Hand; 2], reach: [Option<f32>; 2], dt: f32) {
        for ((hand, steady), reach) in hands.iter_mut().zip(&mut self.steady).zip(reach) {
            *steady = match (hand.aim, steady.take()) {
                (Some(aim), Some(f)) if dt > 0.0 => {
                    Some(step(f, aim, reach.unwrap_or(DEFAULT_REACH), dt))
                }
                (Some((pos, rot)), _) => Some(Filtered {
                    pos,
                    rot,
                    last: (pos, rot),
                    velocity: Vec3::ZERO,
                }),
                (None, _) => None,
            };
            hand.aim = steady.map(|f| (f.pos, f.rot));
        }
    }

    /// Starts again from the tracked rays, when the play space moved.
    pub(crate) fn reset(&mut self) {
        self.steady = [None; 2];
    }
}

fn step(f: Filtered, (pos, rot): (Vec3, Quat), reach: f32, dt: f32) -> Filtered {
    let ease = |hz: f32| {
        let r = std::f32::consts::TAU * hz * dt;
        r / (r + 1.0)
    };
    let (last_pos, last_rot) = f.last;
    let (from, to) = (last_rot * Vec3::NEG_Z, rot * Vec3::NEG_Z);
    // The ray's turn, and the hand's move as the turn it gives the ray's end.
    let turn = from.cross(to) + from.cross(pos - last_pos) / reach.max(0.1);
    let velocity = f.velocity + ease(SPEED_HZ) * (turn * 1f32.to_degrees() / dt - f.velocity);
    let k = ease(REST_HZ + RISE_HZ * velocity.length());
    Filtered {
        pos: f.pos.lerp(pos, k),
        rot: f.rot.slerp(rot, k).normalize(),
        last: (pos, rot),
        velocity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 90.0;

    fn hands(aim: (Vec3, Quat)) -> [Hand; 2] {
        let mut h = [Hand::default(); 2];
        h[1].aim = Some(aim);
        h
    }

    fn yaw(deg: f32) -> Quat {
        Quat::from_rotation_y(deg.to_radians())
    }

    fn run(s: &mut AimStabilizer, aim: (Vec3, Quat)) -> (Vec3, Quat) {
        let mut h = hands(aim);
        s.apply(&mut h, [None, Some(2.0)], DT);
        h[1].aim.unwrap()
    }

    /// Degrees between where two aims point.
    fn degrees(a: Quat, b: Quat) -> f32 {
        let (a, b) = (a * Vec3::NEG_Z, b * Vec3::NEG_Z);
        a.cross(b).length().atan2(a.dot(b)).to_degrees()
    }

    #[test]
    fn first_frame_is_the_tracked_ray() {
        let mut s = AimStabilizer::default();
        let aim = (Vec3::new(0.1, 1.2, -0.3), yaw(10.0));
        assert_eq!(run(&mut s, aim), aim);
    }

    #[test]
    fn shake_is_held_back() {
        let mut s = AimStabilizer::default();
        run(&mut s, (Vec3::ZERO, Quat::IDENTITY));
        let mut worst: f32 = 0.0;
        for i in 0..90 {
            // About the frame-to-frame shake of a Frame controller held still.
            let shake = if i % 2 == 0 { 0.05 } else { -0.05 };
            let (_, rot) = run(&mut s, (Vec3::ZERO, yaw(shake)));
            worst = worst.max(degrees(rot, Quat::IDENTITY));
        }
        assert!(worst < 0.005, "{worst}°");
    }

    #[test]
    fn a_sudden_turn_is_followed_within_a_few_frames() {
        let mut s = AimStabilizer::default();
        run(&mut s, (Vec3::ZERO, Quat::IDENTITY));
        let mut rot = Quat::IDENTITY;
        for _ in 0..4 {
            rot = run(&mut s, (Vec3::ZERO, yaw(40.0))).1;
        }
        let off = degrees(rot, yaw(40.0));
        assert!(off < 0.1, "{off}°");
    }

    #[test]
    fn a_slow_drift_is_followed_closely() {
        let mut s = AimStabilizer::default();
        let mut at = 0.0;
        let mut lag = 0.0;
        for _ in 0..90 {
            at += 5.0 * DT;
            let (_, rot) = run(&mut s, (Vec3::ZERO, yaw(at)));
            lag = degrees(rot, yaw(at));
        }
        assert!(lag < 0.4, "{lag}° behind at 5°/s");
    }

    #[test]
    fn shake_is_held_back_in_a_moving_hand_too() {
        let mut s = AimStabilizer::default();
        let mut still = AimStabilizer::default();
        let mut worst: f32 = 0.0;
        for i in 0..180 {
            let t = i as f32 * DT;
            let shake = 0.1 * (std::f32::consts::TAU * 9.0 * t).sin();
            let shaken = run(&mut s, (Vec3::ZERO, yaw(8.0 * t + shake))).1;
            let smooth = run(&mut still, (Vec3::ZERO, yaw(8.0 * t))).1;
            if i > 90 {
                worst = worst.max(degrees(shaken, smooth));
            }
        }
        assert!(worst < 0.05, "{worst}° of 0.1°");
    }

    #[test]
    fn a_small_move_is_held_back() {
        let mut s = AimStabilizer::default();
        run(&mut s, (Vec3::ZERO, Quat::IDENTITY));
        let (pos, _) = run(&mut s, (Vec3::new(0.001, 0.0, 0.0), Quat::IDENTITY));
        assert!(pos.x < 0.0001, "{}", pos.x);
    }

    #[test]
    fn frame_rate_changes_little() {
        let settle = |dt: f32| {
            let mut s = AimStabilizer::default();
            let mut h = hands((Vec3::ZERO, Quat::IDENTITY));
            s.apply(&mut h, [None, Some(2.0)], dt);
            let mut t = 0.0;
            loop {
                let mut h = hands((Vec3::ZERO, yaw(1.0)));
                s.apply(&mut h, [None, Some(2.0)], dt);
                t += dt;
                if t >= 0.1 {
                    return degrees(h[1].aim.unwrap().1, Quat::IDENTITY);
                }
            }
        };
        let (at90, at120) = (settle(1.0 / 90.0), settle(1.0 / 120.0));
        assert!((at90 - at120).abs() < 0.1, "{at90}° vs {at120}°");
    }

    #[test]
    fn a_lost_hand_starts_again() {
        let mut s = AimStabilizer::default();
        run(&mut s, (Vec3::ZERO, Quat::IDENTITY));
        let mut h = [Hand::default(); 2];
        s.apply(&mut h, [None, None], DT);
        assert!(h[1].aim.is_none());
        let aim = (Vec3::ONE, yaw(3.0));
        assert_eq!(run(&mut s, aim), aim);
    }
}
