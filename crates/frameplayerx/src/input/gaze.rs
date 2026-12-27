//! Whether to follow the eye tracker's gaze. A tracker can go wrong partway
//! through a session, placing the gaze far from where the eyes look until
//! the app starts again; foveated rendering then keeps its detail there and
//! blurs what you look at. Eyes rarely stay far from where the head faces,
//! as the head turns first, so a gaze that does is set aside until it comes
//! back.

use glam::Vec3;

/// Past this many degrees from where the head faces, a gaze counts as far
/// off.
const FAR_DEG: f32 = 35.0;
/// How quickly, in seconds, the share of far-off readings follows the
/// latest ones.
const SETTLE_SECS: f32 = 1.0;
/// The gaze is set aside once more than this share of recent readings are
/// far off.
const SET_ASIDE: f32 = 0.5;
/// And followed again once fewer than this share are.
const FOLLOW_AGAIN: f32 = 0.2;

#[derive(Default)]
pub struct GazeCheck {
    /// The share of recent readings that were far off.
    far: f32,
    set_aside: bool,
}

impl GazeCheck {
    /// `gaze`, a direction, unless readings have stayed far from `ahead`,
    /// where the head faces; `dt` seconds after the last.
    pub fn check(&mut self, gaze: Option<Vec3>, ahead: Option<Vec3>, dt: f32) -> Option<Vec3> {
        let (Some(g), Some(a)) = (gaze, ahead) else {
            return gaze.filter(|_| !self.set_aside);
        };
        let far = (g.angle_between(a).to_degrees() > FAR_DEG) as u32 as f32;
        self.far += (far - self.far) * (1.0 - (-dt.max(0.0) / SETTLE_SECS).exp());
        if !self.set_aside && self.far > SET_ASIDE {
            self.set_aside = true;
            log::warn!(
                "eye gaze has stayed over {FAR_DEG:.0}° from where the head faces: \
                 foveated rendering stays straight ahead until it comes back"
            );
        } else if self.set_aside && self.far < FOLLOW_AGAIN {
            self.set_aside = false;
            log::info!("eye gaze is back near where the head faces: followed again");
        }
        gaze.filter(|_| !self.set_aside)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    fn turned(deg: f32) -> Vec3 {
        Quat::from_rotation_y(deg.to_radians()) * Vec3::NEG_Z
    }

    #[test]
    fn a_gaze_far_from_where_the_head_faces_is_set_aside_until_it_comes_back() {
        let mut check = GazeCheck::default();
        let ahead = Some(Vec3::NEG_Z);
        let at = |check: &mut GazeCheck, deg, secs: f32| {
            let mut out = None;
            for _ in 0..(secs * 90.0) as usize {
                out = check.check(Some(turned(deg)), ahead, 1.0 / 90.0);
            }
            out
        };
        // Looking about, and a glance well to the side, are followed.
        assert!(at(&mut check, 20.0, 2.0).is_some());
        assert!(at(&mut check, 50.0, 0.3).is_some(), "a glance");
        assert!(at(&mut check, 10.0, 1.0).is_some());
        // Held far off, it is set aside: none, as without eye tracking.
        assert!(at(&mut check, 48.0, 2.0).is_none());
        assert!(check.set_aside);
        // A moment back near the middle isn't enough; staying there is.
        assert!(at(&mut check, 15.0, 0.3).is_none());
        assert!(at(&mut check, 15.0, 2.0).is_some());
    }

    #[test]
    fn without_a_head_or_a_gaze_nothing_changes() {
        let mut check = GazeCheck::default();
        assert_eq!(check.check(None, Some(Vec3::NEG_Z), 0.1), None);
        let g = Some(turned(60.0));
        for _ in 0..100 {
            assert_eq!(check.check(g, None, 0.1), g);
        }
    }
}
