//! A flat video on a screen of its own: where it stands, the floor it stays
//! above, and its corners, which a grip takes hold of to resize it.

use super::App;
use crate::input::controls::{GRIP, Steady, angles, pushed, wrap};
use crate::settings::SCREEN_WIDTH;
use crate::world::{
    above_floor, corner_scale, flat_screen_pose, near_corner, on_screen, screen_point,
};
use fp_core::format::Projection;
use fp_core::view::ViewSettings;
use fp_render::QuadDraw;
use fp_xr::Hand;
use glam::{Mat4, Vec2, Vec3};

/// How near a flat screen's corner the laser takes hold of it, inside or
/// out, as a share of how far away the screen is: about 5°.
const CORNER_REACH: f32 = 0.09;
/// How far above the aurora's floor a flat screen's lowest edge stays,
/// metres.
const FLOOR_CLEARANCE: f32 = 0.1;
/// The bracket at a corner the laser is near: its strokes' length and
/// thickness, as shares of how far away the screen is (about 5° and 0.6°).
const BRACKET_ARM: f32 = 0.085;
const BRACKET_WIDTH: f32 = 0.01;

#[derive(Default)]
pub(super) struct FlatScreen {
    /// The screen as last drawn (see [`fp_render::Renderer::screen_shape`]).
    pub(super) shape: Option<Vec3>,
    /// The aurora's floor round it, which it stays above.
    pub(super) floor: Option<f32>,
    resize: Option<Resize>,
    /// The bracket to show at a corner: the screen's pose and shape, the
    /// corner and whether it is held (see [`corner_bracket`]).
    cue: Option<(Mat4, Vec3, Vec2, bool)>,
    /// The corner the laser was near last frame, to tick as it comes onto one.
    hover: Option<Vec2>,
}

/// A flat screen's corner held by a grip: which hand and corner (x and y
/// each 1 or -1), where the hand pointed when it took hold, and the width
/// the screen had then.
#[derive(Clone, Copy)]
struct Resize {
    hand: usize,
    corner: Vec2,
    start: (f32, f32),
    from: f32,
    steady: Steady,
}

impl FlatScreen {
    /// The hand that holds a corner.
    pub(super) fn held_by(&self) -> Option<usize> {
        self.resize.map(|r| r.hand)
    }

    /// Lets go of a corner held; the width the screen had before.
    pub(super) fn let_go(&mut self) -> Option<f32> {
        self.resize.take().map(|r| r.from)
    }

    /// Shows no corner until the laser is found near one again.
    pub(super) fn hide_bracket(&mut self) {
        self.cue = None;
    }

    pub(super) fn bracket(&self, eye: Vec3) -> Option<[QuadDraw; 2]> {
        self.cue
            .map(|(pose, shape, corner, held)| corner_bracket(pose, shape, corner, held, eye))
    }
}

impl App {
    /// A flat video on a screen of its own, not in a cinema: the trigger
    /// drags it and Height raises it.
    pub(super) fn screen_movable(&self) -> bool {
        self.playback
            .as_ref()
            .is_some_and(|p| p.format.projection == Projection::Flat)
            && !self.scenery.cinema.showing
    }

    /// A flat screen of its own as it is drawn: its pose and its shape (see
    /// [`fp_render::Renderer::screen_shape`]), once a frame of it has been.
    fn screen_geometry(&self, anchor: Mat4) -> Option<(Mat4, Vec3)> {
        let p = self.playback.as_ref().filter(|_| self.screen_movable())?;
        let s = p.shown_settings(&self.settings.default_view);
        let height = s.screen_height + self.floor_lift(anchor, &s);
        let pose = flat_screen_pose(anchor, s.yaw, s.pitch, s.screen_distance, height);
        Some((pose, self.screen.shape?))
    }

    /// How far a flat screen's lowest edge is above the floor's clearance
    /// (see [`above_floor`]) while the aurora's floor shows round it,
    /// metres: below when negative.
    fn floor_room(&self, anchor: Mat4, s: &ViewSettings) -> Option<f32> {
        let floor = self.screen.floor?;
        let shape = self.screen.shape?;
        let middle =
            anchor.w_axis.y + s.screen_height + s.screen_distance * s.pitch.to_radians().sin();
        Some(above_floor(
            middle,
            shape.y / 2.0,
            s.pitch,
            floor + FLOOR_CLEARANCE,
        ))
    }

    /// How far a flat screen is lifted to stay above the aurora's floor
    /// rather than reach into it: a floor that cut across the screen's
    /// foot, drawn behind it, would show it nearer than it is.
    pub(super) fn floor_lift(&self, anchor: Mat4, s: &ViewSettings) -> f32 {
        self.floor_room(anchor, s)
            .map_or(0.0, |room| (-room).max(0.0))
    }

    /// [`App::floor_lift`] of the open video's screen as it shows now.
    pub(super) fn shown_floor_lift(&self) -> f32 {
        match (self.placement.room.anchor, &self.playback) {
            (Some(anchor), Some(p)) => {
                self.floor_lift(anchor, &p.shown_settings(&self.settings.default_view))
            }
            _ => 0.0,
        }
    }

    /// With the laser showing, pointing near a flat screen's corner shows a
    /// bracket there, and a grip squeezed there takes hold of the corner:
    /// the screen grows or shrinks to keep it under the pointer, keeping its
    /// shape and its middle (or its bottom edge, while the aurora's floor
    /// holds it up), steadied as any drag, and the thumbstick pushes
    /// it away or brings it closer, as while moving it. Returns `grip`, a
    /// grip squeezed off the panels, unless it took a corner.
    pub(super) fn resize_screen(
        &mut self,
        grip: Option<usize>,
        hands: &[Hand; 2],
        anchor: Mat4,
        dt: f32,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) -> Option<usize> {
        let room = anchor.to_scale_rotation_translation().1;
        let geometry = self
            .screen_geometry(anchor)
            .filter(|_| self.pointer.rays_shown);
        // Where each ray meets the screen, if on it or near enough a corner,
        // and how near a corner counts.
        let meets = |h: &Hand| {
            let (pose, shape) = geometry?;
            let (origin, rot) = h.aim?;
            let (t, at) = on_screen(pose, shape, origin, rot * Vec3::NEG_Z)?;
            let reach = (pose.w_axis.truncate() - origin).length() * CORNER_REACH;
            let edges = shape.truncate() / 2.0 + Vec2::splat(reach);
            (at.abs().cmple(edges).all()).then_some((t, at, reach))
        };
        let near = |h: &Hand| {
            let (_, at, reach) = meets(h)?;
            near_corner(at, geometry?.1.truncate(), reach)
        };
        // The rays end on the screen, so you can see what they point at.
        for (i, h) in hands.iter().enumerate() {
            let off_panels = self.pointer.aims[i].is_some_and(|a| a.hit.is_none());
            self.pointer.screen_reach[i] = meets(h).filter(|_| off_panels).map(|(t, _, _)| t);
        }
        let mut grip = grip;
        if self.screen.resize.is_none()
            && let Some(i) = grip
            && let (Some(corner), Some((_, rot))) = (near(&hands[i]), hands[i].aim)
            && let Some(p) = &self.playback
        {
            self.screen.resize = Some(Resize {
                hand: i,
                corner,
                start: angles(rot, room),
                from: p.settings.screen_width,
                steady: Steady::start(hands[i].squeeze),
            });
            buzz.push((i, 0.3, 14));
            grip = None;
        }
        let Some(mut r) = self.screen.resize else {
            // Shown only while nothing else is being moved, with a tick as
            // the laser comes onto a corner.
            let moving = self.placement.held_by().is_some() || self.gestures.moves_picture();
            let active = self.pointer.active;
            let hover = (!moving && self.pointer.screen_reach[active].is_some())
                .then(|| geometry.zip(near(&hands[active])))
                .flatten();
            if let Some(((pose, shape), corner)) = hover {
                self.screen.cue = Some((pose, shape, corner, false));
                if self.screen.hover != Some(corner) {
                    buzz.push((active, 0.15, 8));
                }
            }
            self.screen.hover = hover.map(|(_, corner)| corner);
            return grip;
        };
        self.screen.hover = None;
        let h = &hands[r.hand];
        if !GRIP.lasts(h.squeeze) || geometry.is_none() {
            self.screen.resize = None;
            return grip;
        }
        // The width shown, and where its middle would be and the floor's
        // clearance is, up the screen from its middle as drawn, while the
        // floor holds it up.
        let held = self.playback.as_ref().map(|p| {
            let shown = p.shown_settings(&self.settings.default_view);
            let floor = self
                .floor_room(anchor, &shown)
                .map_or((0.0, f32::NEG_INFINITY), |room| {
                    let lift = (-room).max(0.0);
                    let half = self.screen.shape.map_or(0.0, |s| s.y / 2.0);
                    (-lift, -lift - half - room)
                });
            (shown.screen_width, floor)
        });
        if let (
            Some((origin, rot)),
            Some((pose, shape)),
            Some(p),
            Some((shown, (unlifted, floor))),
        ) = (h.aim, geometry, &mut self.playback, held)
        {
            let (yaw, pitch) = angles(rot, room);
            let turn = Vec2::new(wrap(yaw - r.start.0), pitch - r.start.1);
            if let Some(at) = r.steady.step(turn, h.squeeze, dt) {
                let (yaw, pitch) = (
                    (r.start.0 + at.x).to_radians(),
                    (r.start.1 + at.y).to_radians(),
                );
                let dir = room
                    * Vec3::new(
                        -yaw.sin() * pitch.cos(),
                        pitch.sin(),
                        -yaw.cos() * pitch.cos(),
                    );
                if let Some((_, on)) = on_screen(pose, shape, origin, dir) {
                    let scale = corner_scale(on, shape.truncate(), r.corner, unlifted, floor);
                    let width = (shown * scale).clamp(*SCREEN_WIDTH.start(), *SCREEN_WIDTH.end());
                    p.settings_dirty |= width != p.settings.screen_width;
                    p.settings.screen_width = width;
                }
            }
            let d = pushed(p.settings.screen_distance, h.stick.y, dt).clamp(1.0, 20.0);
            p.settings_dirty |= d != p.settings.screen_distance;
            p.settings.screen_distance = d;
            self.screen.cue = Some((pose, shape, r.corner, true));
        }
        self.activity.note();
        self.screen.resize = Some(r);
        grip
    }
}

/// The bracket at a flat screen's `corner` (x and y each 1 or -1) the laser
/// is near, or that a grip has taken hold of (`held`): two strokes along its
/// edges, just outside them.
fn corner_bracket(pose: Mat4, shape: Vec3, corner: Vec2, held: bool, eye: Vec3) -> [QuadDraw; 2] {
    let distance = (pose.w_axis.truncate() - eye).length();
    let (arm, width) = (distance * BRACKET_ARM, distance * BRACKET_WIDTH);
    let (at, across) = screen_point(shape, corner * shape.truncate() / 2.0);
    let (across, up) = (across * corner.x, Vec3::Y * corner.y);
    // Out from the corner by the strokes' width, and as far towards the eye.
    let tip = at + (across + up + Vec3::Z) * width;
    let world = |p: Vec3| pose.transform_point3(p);
    let color = if held {
        [0.55, 0.75, 1.0, 1.0]
    } else {
        [0.85; 4]
    };
    // Each runs on past the tip by half its width, so the two meet square.
    let end = |toward: Vec3| {
        let from = tip + toward * width / 2.0;
        QuadDraw::line(world(from), world(tip - toward * arm), width, eye, color)
    };
    [end(across), end(up)]
}
