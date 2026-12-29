//! When the eye pictures last drawn can be shown again: while they show the
//! same, and the head and the gaze stay near.

use super::{EyeView, PanelId};
use crate::foveation::Foveation;
use crate::params::{CinemaParams, SceneParams};
use glam::{Mat4, Vec2, Vec3, Vec4};

/// How far an eye may move, in metres, before its picture is drawn again:
/// the runtime turns a picture it shows again to follow the head, but
/// can't shift it.
pub(super) const REUSE_MOVE: f32 = 0.003;
/// The same in a cinema, whose nearest seats are within a metre: half a pixel
/// there, where 3 mm made them jump by five.
pub(super) const REUSE_MOVE_CINEMA: f32 = 0.0003;
/// How far the head may turn, in degrees: further, the edge of a picture
/// shown again would come into view.
const REUSE_TURN_DEG: f32 = 5.0;
/// How far the gaze may move, in degrees: well inside foveated rendering's
/// 30° of full detail round where the picture was drawn for.
const REUSE_GAZE_DEG: f32 = 15.0;
/// The longest the same eye pictures are shown.
const REUSE_FOR: std::time::Duration = std::time::Duration::from_millis(500);

/// How far an HDR scene's peak brightness (a PQ code) may drift before the
/// eye pictures are drawn again for it: it is read back a couple of frames
/// after each new picture, in small steps that the next picture takes in
/// anyway, and a cut moves it much further.
const REUSE_HDR: f32 = 0.01;

/// Why eye pictures were drawn rather than shown again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redraw {
    /// The first frame, or none the runtime can show again.
    First,
    NewFrame,
    /// A setting, the subtitles, the cinema or the foveation changed.
    Changed,
    /// The HDR scene's brightness moved.
    Hdr,
    /// What is drawn into the eyes changed: a menu fading, the subtitles.
    InEyes,
    /// Comfort focus follows the eyes every frame.
    Focus,
    Moved,
    Turned,
    Looked,
    /// The same pictures were shown for as long as they may be.
    Waited,
    /// The aurora drifted on.
    Aurora,
    /// The film's light on a cinema moved on without a new picture.
    FilmLight,
}

impl Redraw {
    const ALL: [Redraw; 12] = [
        Redraw::First,
        Redraw::NewFrame,
        Redraw::Changed,
        Redraw::Hdr,
        Redraw::InEyes,
        Redraw::Focus,
        Redraw::Moved,
        Redraw::Turned,
        Redraw::Looked,
        Redraw::Waited,
        Redraw::Aurora,
        Redraw::FilmLight,
    ];

    fn label(self) -> &'static str {
        match self {
            Redraw::First => "first",
            Redraw::NewFrame => "new frame",
            Redraw::Changed => "changed",
            Redraw::Hdr => "HDR",
            Redraw::InEyes => "in the eyes",
            Redraw::Focus => "comfort focus",
            Redraw::Moved => "head moved",
            Redraw::Turned => "head turned",
            Redraw::Looked => "gaze moved",
            Redraw::Waited => "waited",
            Redraw::Aurora => "aurora",
            Redraw::FilmLight => "film light",
        }
    }
}

/// Eye passes drawn, by why, and shown again
/// ([`Renderer::take_eye_frames`]).
///
/// [`Renderer::take_eye_frames`]: super::Renderer::take_eye_frames
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EyeFrames {
    pub drawn: [u64; Redraw::ALL.len()],
    pub reused: u64,
}

impl EyeFrames {
    pub fn drawn(&self, why: Redraw) -> u64 {
        self.drawn[why as usize]
    }

    pub fn total_drawn(&self) -> u64 {
        self.drawn.iter().sum()
    }
}

impl std::fmt::Display for EyeFrames {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let why: Vec<String> = Redraw::ALL
            .iter()
            .filter(|&&r| self.drawn(r) > 0)
            .map(|&r| format!("{} {}", r.label(), self.drawn(r)))
            .collect();
        write!(f, "drawn {}", self.total_drawn())?;
        if !why.is_empty() {
            write!(f, " ({})", why.join(", "))?;
        }
        write!(f, ", shown again {}", self.reused)
    }
}

/// A quad drawn into the eyes, as it shows: its panel's picture by version.
#[derive(Clone, Copy)]
pub(super) struct QuadShows {
    pub(super) texture: Option<(PanelId, u64)>,
    pub(super) corners: [Vec3; 4],
    pub(super) uv: [Vec2; 2],
    pub(super) color: [f32; 4],
    pub(super) eye: Option<usize>,
}

impl QuadShows {
    /// The same quad within [`REUSE_MOVE`] of where it was: during a
    /// 180°/360° video the subtitles and panels move with the head's
    /// position.
    fn same(&self, other: &Self) -> bool {
        self.texture == other.texture
            && self.uv == other.uv
            && self.color == other.color
            && self.eye == other.eye
            && self
                .corners
                .iter()
                .zip(&other.corners)
                .all(|(a, b)| a.distance(*b) <= REUSE_MOVE)
    }
}

/// What eye pictures show, apart from where the head is.
#[derive(Clone)]
pub(super) struct Shows {
    /// The scene's parameters without what follows the head, nor the HDR
    /// scene's peak (`hdr`).
    pub(super) params: SceneParams,
    pub(super) hdr: f32,
    pub(super) frame: Option<u64>,
    pub(super) subtitles: u64,
    pub(super) cinema: Option<CinemaParams>,
    pub(super) foveation: Foveation,
    pub(super) anti_shimmer: bool,
    pub(super) extent: (u32, u32),
    pub(super) quads: Vec<QuadShows>,
}

impl Shows {
    /// Why pictures drawn for `self` don't show `now`, if they don't.
    pub(super) fn differs(&self, now: &Shows) -> Option<Redraw> {
        if self.frame != now.frame {
            return Some(Redraw::NewFrame);
        }
        let changed = bytemuck::bytes_of(&self.params) != bytemuck::bytes_of(&now.params)
            || self.subtitles != now.subtitles
            || self.cinema != now.cinema
            || self.foveation != now.foveation
            || self.anti_shimmer != now.anti_shimmer
            || self.extent != now.extent;
        if changed {
            return Some(Redraw::Changed);
        }
        let same_quads = self.quads.len() == now.quads.len()
            && self.quads.iter().zip(&now.quads).all(|(a, b)| a.same(b));
        if !same_quads {
            return Some(Redraw::InEyes);
        }
        ((self.hdr - now.hdr).abs() > REUSE_HDR).then_some(Redraw::Hdr)
    }
}

/// `p` without what follows the head (each eye's view, in a cinema the
/// screen's depth in each eye, and where a 180°/360° picture is placed,
/// which only a flat screen is drawn from), the gaze (see [`moved`]) and
/// the HDR scene's peak.
pub(super) fn shown_params(p: &SceneParams) -> SceneParams {
    let mut p = *p;
    p.inv_view_proj = [Mat4::ZERO; 2];
    p.fovea = Vec4::ZERO;
    (p.fill.z, p.fill.w) = (0.0, 0.0);
    p.hdr.x = 0.0;
    if p.mode[0] != 0 {
        p.screen_inv = Mat4::ZERO;
    }
    p
}

/// Where the eyes were and looked when a frame was drawn.
#[derive(Clone, Copy, Debug)]
pub(super) struct Still {
    pub(super) eyes: [Vec3; 2],
    pub(super) forward: Vec3,
    pub(super) gaze: Option<Vec3>,
    pub(super) at: std::time::Instant,
}

impl Still {
    pub(super) fn of(eyes: &[EyeView; 2], gaze: Option<Vec3>, at: std::time::Instant) -> Still {
        let to_world = eyes.map(|e| e.view.inverse());
        Still {
            eyes: to_world.map(|m| m.w_axis.truncate()),
            forward: (to_world[0].z_axis + to_world[1].z_axis).truncate(),
            gaze,
            at,
        }
    }
}

/// Why the pictures drawn `then` can't be shown `now`, turned to follow
/// the head, if they can't: too long since, the eyes moved by `reach`, the
/// head turned or, when `foveated`, the gaze left their detailed middle.
pub(super) fn moved(then: &Still, now: &Still, reach: f32, foveated: bool) -> Option<Redraw> {
    let looked = match (then.gaze, now.gaze) {
        (Some(a), Some(b)) => a.angle_between(b) >= REUSE_GAZE_DEG.to_radians(),
        (a, b) => a.is_some() != b.is_some(),
    };
    if now.at.saturating_duration_since(then.at) >= REUSE_FOR {
        Some(Redraw::Waited)
    } else if then
        .eyes
        .iter()
        .zip(&now.eyes)
        .any(|(a, b)| a.distance(*b) >= reach)
    {
        Some(Redraw::Moved)
    } else if then.forward.angle_between(now.forward) >= REUSE_TURN_DEG.to_radians() {
        Some(Redraw::Turned)
    } else if foveated && looked {
        Some(Redraw::Looked)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;
    use std::time::{Duration, Instant};

    #[test]
    fn eye_pictures_are_shown_again_only_while_the_head_and_gaze_stay_near() {
        let start = Instant::now();
        let at = |x: f32, turn: f32, gaze: f32, ms: u64| Still {
            eyes: [
                Vec3::new(x - 0.032, 1.6, 0.0),
                Vec3::new(x + 0.032, 1.6, 0.0),
            ],
            forward: Quat::from_rotation_y(turn.to_radians()) * Vec3::Z,
            gaze: Some(Quat::from_rotation_y(gaze.to_radians()) * Vec3::NEG_Z),
            at: start + Duration::from_millis(ms),
        };
        let then = at(0.0, 0.0, 0.0, 0);
        assert_eq!(
            moved(&then, &at(0.002, 4.0, 12.0, 100), REUSE_MOVE, true),
            None
        );
        // Too far for a cinema's nearest seats.
        assert_eq!(
            moved(&then, &at(0.002, 0.0, 0.0, 100), REUSE_MOVE_CINEMA, true),
            Some(Redraw::Moved)
        );
        let why = |x, turn, gaze, ms, foveated| {
            moved(&then, &at(x, turn, gaze, ms), REUSE_MOVE, foveated)
        };
        assert_eq!(why(0.004, 0.0, 0.0, 100, true), Some(Redraw::Moved));
        assert_eq!(why(0.0, 6.0, 0.0, 100, true), Some(Redraw::Turned));
        assert_eq!(why(0.0, 0.0, 20.0, 100, true), Some(Redraw::Looked));
        // Without foveation the gaze doesn't count.
        assert_eq!(why(0.0, 0.0, 20.0, 100, false), None);
        assert_eq!(why(0.0, 0.0, 0.0, 600, true), Some(Redraw::Waited));
    }

    #[test]
    fn an_hdr_scenes_brightness_draws_again_only_once_it_moves_more_than_a_step() {
        let shows = |frame, hdr, white: f32| {
            let mut params: SceneParams = bytemuck::Zeroable::zeroed();
            params.hdr.y = white;
            Shows {
                params: shown_params(&params),
                hdr,
                frame: Some(frame),
                subtitles: 0,
                cinema: None,
                foveation: Foveation::Low,
                anti_shimmer: false,
                extent: (2160, 2160),
                quads: Vec::new(),
            }
        };
        let then = shows(1, 0.60, 0.58);
        assert_eq!(then.differs(&shows(1, 0.605, 0.58)), None);
        assert_eq!(then.differs(&shows(1, 0.62, 0.58)), Some(Redraw::Hdr));
        assert_eq!(then.differs(&shows(2, 0.60, 0.58)), Some(Redraw::NewFrame));
        assert_eq!(then.differs(&shows(1, 0.60, 0.50)), Some(Redraw::Changed));
    }
}
