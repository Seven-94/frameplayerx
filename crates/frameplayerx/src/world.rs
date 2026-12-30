//! UI panels placed in the world, and controller pointing at them.

use crate::input::controls::{CLICK, GRIP, PUSH_DEADZONE, SCROLL_SPEED};
use egui::{Event, Modifiers, PointerButton, Pos2};
use fp_render::{PanelId, QuadDraw, QuadTexture, Renderer};
use fp_xr::Hand;
use glam::{Mat4, Quat, Vec2, Vec3};
use std::time::{Duration, Instant};

/// A flat UI surface rendered with egui.
pub struct Panel {
    pub ctx: egui::Context,
    pub id: Option<PanelId>,
    /// Texture size in pixels.
    pub px: [u32; 2],
    /// Pixels per egui point, before [`Panel::set_scale`].
    pub ppp: f32,
    /// Settings › Interface size.
    scale: f32,
    /// See [`Panel::growing`].
    grows: bool,
    base_size: Vec2,
    /// Size in metres.
    pub size: Vec2,
    /// Centre and orientation; the panel faces +Z of this transform.
    pub pose: Mat4,
    pub visible: bool,
    /// Nothing on it to press or scroll: a ray stops on it and a grip takes
    /// it, but the trigger and stick act as if pointing at nothing.
    pub display_only: bool,
    /// The part of it that shows, in egui points, when that's less than all
    /// of it: rays pass through the rest.
    pub solid: Option<egui::Rect>,
    pub opacity: f32,
    /// How far a hands-free hold on it has got, 0 to 1: a ring round the
    /// dot.
    pub hold: Option<f32>,
    /// The hands' dot is a layer of its own, not drawn in this panel's
    /// picture.
    dot_apart: bool,
    /// 0 hidden → 1 shown, following `visible` over a short fade.
    fade: f32,
    events: Vec<Event>,
    /// Text copied or cut in it, for the clipboard to take.
    pub copied: Option<String>,
    hovered: bool,
    last_paint: Option<Instant>,
    /// Repaint at least this often while visible (live content).
    pub refresh: Option<Duration>,
    repaint_requested: bool,
    /// When egui asked to be run again, further ahead than the next frame.
    repaint_at: Option<Instant>,
}

impl Panel {
    pub fn new(px: [u32; 2], size: Vec2, ppp: f32) -> Panel {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(ppp);
        ctx.options_mut(|o| o.input_options.max_click_dist = CLICK_REACH);
        crate::ui::theme::apply(&ctx);
        Panel {
            ctx,
            id: None,
            px,
            ppp,
            scale: 1.0,
            grows: false,
            base_size: size,
            size,
            pose: Mat4::IDENTITY,
            visible: false,
            display_only: false,
            solid: None,
            opacity: 1.0,
            hold: None,
            dot_apart: false,
            fade: 0.0,
            events: Vec::new(),
            copied: None,
            hovered: false,
            last_paint: None,
            refresh: None,
            repaint_requested: true,
            repaint_at: None,
        }
    }

    /// Size of the panel in egui points.
    pub fn points(&self) -> egui::Vec2 {
        let ppp = if self.grows {
            self.ppp
        } else {
            self.ppp * self.scale
        };
        egui::vec2(self.px[0] as f32 / ppp, self.px[1] as f32 / ppp)
    }

    /// A panel whose layout is fixed (it cannot scroll or wrap): the whole
    /// panel grows with [`Panel::set_scale`] instead of its contents. Its
    /// texture should already be fine enough for the largest scale.
    pub fn growing(mut self) -> Panel {
        self.grows = true;
        self
    }

    /// Size in metres at scale 1.
    pub fn base_size(&self) -> Vec2 {
        self.base_size
    }

    /// See [`Panel::growing`].
    pub fn grows(&self) -> bool {
        self.grows
    }

    /// Makes text and controls `scale` times their size: laid out afresh in
    /// the same panel, or for a [`Panel::growing`] one, the panel itself
    /// that much bigger.
    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
        if self.grows {
            self.size = self.base_size * scale;
        } else {
            // egui's zoom is its pixels per point: the panel's times the
            // scale.
            self.ctx.set_pixels_per_point(self.ppp * scale);
        }
        self.repaint_requested = true;
    }

    /// The panel is `k` times its usual distance away, having been pushed
    /// back or pulled in: what a pointer may wander by during a press, in
    /// points, grows with it (see [`distance_factor`]).
    pub fn set_distance_factor(&mut self, k: f32) {
        if distance_factor(&self.ctx) != k {
            self.ctx
                .data_mut(|d| d.insert_temp(egui::Id::new(DISTANCE_FACTOR), k));
        }
    }

    /// Ray hit: distance along the ray and position in egui points.
    pub fn hit(&self, origin: Vec3, dir: Vec3) -> Option<(f32, Pos2)> {
        let (t, p) = ray_to_plane(self.pose, origin, dir)?;
        let (hw, hh) = (self.size.x / 2.0, self.size.y / 2.0);
        if p.x.abs() > hw || p.y.abs() > hh {
            return None;
        }
        let u = p.x / self.size.x + 0.5;
        let v = 0.5 - p.y / self.size.y;
        let pts = self.points();
        let pos = Pos2::new(u * pts.x, v * pts.y);
        if self.solid.is_some_and(|s| !s.contains(pos)) {
            return None;
        }
        Some((t, pos))
    }

    /// World position of a point given in egui points.
    pub fn world_point(&self, p: Pos2) -> Vec3 {
        let pts = self.points();
        let x = (p.x / pts.x - 0.5) * self.size.x;
        let y = (0.5 - p.y / pts.y) * self.size.y;
        self.pose.transform_point3(Vec3::new(x, y, 0.002))
    }

    pub fn push(&mut self, e: Event) {
        self.events.push(e);
        self.repaint_requested = true;
    }

    pub fn request_repaint(&mut self) {
        self.repaint_requested = true;
    }

    /// Leaves the hands' dot out of this panel's picture, while it is a layer
    /// of its own.
    pub fn set_dot_apart(&mut self, apart: bool) {
        if self.dot_apart != apart {
            self.dot_apart = apart;
            self.repaint_requested = true;
        }
    }

    /// Whether egui should run this frame.
    pub fn needs_paint(&self) -> bool {
        if !self.visible {
            return false;
        }
        if self.repaint_requested || !self.events.is_empty() || self.last_paint.is_none() {
            return true;
        }
        if self.repaint_at.is_some_and(|at| Instant::now() >= at) {
            return true;
        }
        match (self.refresh, self.last_paint) {
            (Some(r), Some(t)) => t.elapsed() >= r,
            _ => false,
        }
    }

    /// Nothing is waiting to be put into it.
    #[cfg(test)]
    pub fn idle(&self) -> bool {
        self.events.is_empty()
    }

    /// egui's input for one pass: the queued events, over the whole panel.
    pub(crate) fn input(&mut self, time: f64) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, self.points())),
            time: Some(time),
            events: std::mem::take(&mut self.events),
            focused: true,
            ..Default::default()
        }
    }

    /// Runs egui with the queued input and paints into the renderer.
    pub fn paint(
        &mut self,
        renderer: &mut Renderer,
        time: f64,
        ui: impl FnMut(&egui::Context),
    ) -> fp_render::Result<()> {
        if self.id.is_none() {
            self.id = Some(renderer.create_panel(self.px[0], self.px[1])?);
        }
        let input = self.input(time);
        let (hovered, hold, dot_apart) = (self.hovered, self.hold, self.dot_apart);
        let mut ui = ui;
        let out = self.ctx.run(input, |ctx| {
            crate::input::hands_free::clear_lists(ctx);
            ui(ctx);
            // The pointer's dot, drawn with the panel so it sits exactly on
            // it (a quad layer would cover one drawn in the scene), unless
            // it is a layer of its own.
            if hovered
                && !dot_apart
                && let Some(p) = ctx.input(|i| i.pointer.hover_pos())
            {
                let painter = ctx.layer_painter(egui::LayerId::new(
                    egui::Order::Debug,
                    egui::Id::new("pointer-dot"),
                ));
                painter.circle_filled(p, 7.0, egui::Color32::from_black_alpha(110));
                painter.circle_filled(p, 5.0, egui::Color32::WHITE);
                if let Some(hold) = hold {
                    painter.circle_stroke(p, 13.0, (3.0, egui::Color32::from_black_alpha(160)));
                    if hold > 0.0 {
                        // Clockwise from the top.
                        let points = (0..=32)
                            .map(|i| {
                                let angle = hold * std::f32::consts::TAU * i as f32 / 32.0
                                    - std::f32::consts::FRAC_PI_2;
                                p + egui::Vec2::angled(angle) * 13.0
                            })
                            .collect();
                        painter.add(egui::Shape::line(points, (3.0, crate::ui::theme::ACCENT)));
                    }
                }
            }
        });
        for command in out.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.copied = Some(text);
            }
        }
        let delay = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |v| v.repaint_delay);
        let repaint = delay < Duration::from_millis(100);
        // Later, as when a confirm button turns back, it runs at that time.
        let later = (!repaint).then(|| Instant::now().checked_add(delay));
        self.repaint_at = later.flatten();
        let prims = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        if let Some(id) = self.id {
            renderer.paint_panel(id, &prims, &out.textures_delta, out.pixels_per_point)?;
        }
        self.last_paint = Some(Instant::now());
        self.repaint_requested = repaint;
        Ok(())
    }

    /// Moves the fade towards `visible`: in over 0.15 s, out over 0.25 s.
    pub fn update_fade(&mut self, dt: f32) {
        self.fade = if self.visible {
            (self.fade + dt / 0.15).min(1.0)
        } else {
            (self.fade - dt / 0.25).max(0.0)
        };
    }

    /// Visible and done fading in: nothing about its look is animating.
    pub fn fully_shown(&self) -> bool {
        self.visible && self.fade >= 1.0 && self.opacity >= 0.999
    }

    /// Drawn at all: visible, or still fading out.
    pub fn shown(&self) -> bool {
        self.fade > 0.01 || self.visible
    }

    pub fn quad(&self) -> Option<QuadDraw> {
        let id = self.id?;
        // Smoothstep, so the fade starts and ends gently.
        let f = self.fade * self.fade * (3.0 - 2.0 * self.fade);
        let opacity = self.opacity * f;
        (self.shown() && opacity > 0.01).then(|| {
            QuadDraw::panel(
                QuadTexture::Panel(id),
                self.pose,
                self.size.x,
                self.size.y,
                opacity,
            )
        })
    }

    pub fn wants_keyboard(&self) -> bool {
        self.ctx.wants_keyboard_input()
    }
}

/// Places a panel `distance` metres in front of `anchor` (a yaw-only pose at
/// eye height), `offset_y` metres up, rotated `yaw_deg` around the viewer
/// (positive = to the left). Positive `tilt_deg` turns the panel's face
/// upwards, for panels below eye level.
pub fn place(anchor: Mat4, yaw_deg: f32, distance: f32, offset_y: f32, tilt_deg: f32) -> Mat4 {
    anchor
        * Mat4::from_rotation_y(yaw_deg.to_radians())
        * Mat4::from_translation(Vec3::new(0.0, offset_y, -distance))
        * Mat4::from_rotation_x(-tilt_deg.to_radians())
}

/// A panel `distance` metres away, turned `yaw_deg` (left positive) and
/// `pitch_deg` (up positive) about the viewer, facing them.
pub fn place_around(
    anchor: Mat4,
    yaw_deg: f32,
    pitch_deg: f32,
    distance: f32,
    offset_y: f32,
) -> Mat4 {
    anchor
        * Mat4::from_rotation_y(yaw_deg.to_radians())
        * Mat4::from_rotation_x(pitch_deg.to_radians())
        * Mat4::from_translation(Vec3::new(0.0, offset_y, -distance))
}

/// A panel `below_deg` below where you face, `distance` metres away, but
/// upright like a flat screen rather than tilted back towards your eyes;
/// turned `yaw_deg` and `pitch_deg` about the viewer by where it was moved.
pub fn place_below(
    anchor: Mat4,
    yaw_deg: f32,
    pitch_deg: f32,
    distance: f32,
    below_deg: f32,
) -> Mat4 {
    let below = below_deg.to_radians();
    place_around(
        anchor,
        yaw_deg,
        pitch_deg,
        distance * below.cos(),
        -distance * below.sin(),
    )
}

/// `anchor` turned about the viewer the way the renderer turns a 180°/360°
/// picture for its yaw and pitch (degrees, left and up positive), so a panel
/// placed from it moves with the picture. Roll is left out: it levels a
/// crooked camera, and a panel rolled with it would no longer be level.
pub fn turned_with_picture(anchor: Mat4, yaw_deg: f32, pitch_deg: f32) -> Mat4 {
    anchor
        * Mat4::from_euler(
            glam::EulerRot::YXZ,
            yaw_deg.to_radians(),
            pitch_deg.to_radians(),
            0.0,
        )
}

/// The player the control bar is placed from: below a flat screen turned
/// `picture` (yaw and pitch, degrees), so it goes along when the screen
/// moves; in the room (`anchor`) during a 180°/360° video, whose yaw and
/// pitch turn only the picture. Then turned by where the bar itself was
/// moved, `bar`.
pub fn player_frame(anchor: Mat4, flat: bool, picture: [f32; 2], bar: [f32; 2]) -> Mat4 {
    let from = if flat {
        turned_with_picture(anchor, picture[0], picture[1])
    } else {
        anchor
    };
    place_around(from, bar[0], bar[1], 0.0, 0.0)
}

/// Where a flat screen's middle sits: turned `yaw` and `pitch` (degrees)
/// about the viewer, `distance` metres away, then raised `height` metres
/// straight up the room, so raising it doesn't tilt it.
pub fn flat_screen_pose(anchor: Mat4, yaw: f32, pitch: f32, distance: f32, height: f32) -> Mat4 {
    let raised = anchor * Mat4::from_translation(Vec3::new(0.0, height, 0.0));
    turned_with_picture(raised, yaw, pitch) * Mat4::from_translation(Vec3::new(0.0, 0.0, -distance))
}

/// How many degrees higher a flat screen's middle is, seen from the viewer,
/// for being raised `height` metres (see [`flat_screen_pose`]): what turns
/// the control bar and the subtitles up with it.
pub fn screen_lift_deg(distance: f32, height: f32, pitch_deg: f32) -> f32 {
    let p = pitch_deg.to_radians();
    (height + distance * p.sin())
        .atan2(distance * p.cos())
        .to_degrees()
        - pitch_deg
}

/// Where a ray meets a flat screen whose middle is at `pose` (facing its
/// +Z), `shape` its width, height and curve (radians across its width, as
/// from `Renderer::screen_shape`): how far along the ray, and across and up
/// from its middle, metres along its surface, which runs on past its edges.
/// As the renderer finds it, a curved screen being a cylinder round the
/// viewer's side.
pub fn on_screen(pose: Mat4, shape: Vec3, origin: Vec3, dir: Vec3) -> Option<(f32, Vec2)> {
    let inv = pose.inverse();
    let o = inv.transform_point3(origin);
    let d = inv.transform_vector3(dir).normalize_or_zero();
    let arc = shape.z;
    if arc < 1e-3 {
        if d.z >= -1e-6 {
            return None;
        }
        let t = -o.z / d.z;
        let p = o + t * d;
        return (t > 0.0).then_some((t, Vec2::new(p.x, p.y)));
    }
    let r = shape.x / arc;
    let (oc, dd) = (Vec2::new(o.x, o.z - r), Vec2::new(d.x, d.z));
    let (qa, qb, qc) = (dd.dot(dd), 2.0 * oc.dot(dd), oc.dot(oc) - r * r);
    let disc = qb * qb - 4.0 * qa * qc;
    if disc < 0.0 || qa < 1e-9 {
        return None;
    }
    let t = (-qb + disc.sqrt()) / (2.0 * qa);
    let p = o + t * d;
    (t > 0.0).then(|| (t, Vec2::new(p.x.atan2(r - p.z) * r, p.y)))
}

/// The point `at` metres across and up a screen of `shape` (see
/// [`on_screen`]), in the screen's own space, and which way its surface
/// runs there: across it, then up.
pub fn screen_point(shape: Vec3, at: Vec2) -> (Vec3, Vec3) {
    if shape.z < 1e-3 {
        return (at.extend(0.0), Vec3::X);
    }
    let r = shape.x / shape.z;
    let phi = at.x / r;
    let p = Vec3::new(r * phi.sin(), at.y, r * (1.0 - phi.cos()));
    (p, Vec3::new(phi.cos(), 0.0, phi.sin()))
}

/// Which corner of a screen `size` metres the point `at` on it (see
/// [`on_screen`]) is within `reach` metres of, inside or out: x and y each
/// 1 or -1.
pub fn near_corner(at: Vec2, size: Vec2, reach: f32) -> Option<Vec2> {
    let corner = Vec2::new(at.x.signum(), at.y.signum());
    (at.distance(corner * size / 2.0) <= reach).then_some(corner)
}

/// How many times bigger a screen `size` metres becomes to bring its
/// `corner` (x and y each 1 or -1) to `at` (see [`on_screen`]), keeping its
/// shape: whichever of its width or height the point is further out along.
/// It grows about its middle, unless that would take its bottom edge below
/// `floor` (metres up the screen from its middle as drawn), which then
/// holds the bottom edge; `unlifted` is where its middle would be were it
/// not held up. Only the held corner's way out counts: across the middle,
/// it is as small as it goes.
pub fn corner_scale(at: Vec2, size: Vec2, corner: Vec2, unlifted: f32, floor: f32) -> f32 {
    let size = size.max(Vec2::splat(1e-3));
    let wide = 2.0 * (at.x * corner.x).max(0.0);
    let free = 2.0 * ((at.y - unlifted) * corner.y).max(0.0);
    let tall = if unlifted - free / 2.0 >= floor {
        free
    } else if corner.y > 0.0 {
        at.y - floor
    } else {
        // A bottom corner held at the floor: only its width says.
        0.0
    };
    (wide / size.x).max(tall / size.y)
}

/// How far a flat screen's lowest edge is above `clearance`, metres (below
/// when negative, and it is lifted that much): its middle `middle` metres up
/// the room, `half_height` metres tall either side of it and tilted back
/// `pitch_deg` to face the viewer.
pub fn above_floor(middle: f32, half_height: f32, pitch_deg: f32, clearance: f32) -> f32 {
    middle - half_height * pitch_deg.to_radians().cos() - clearance
}

/// Where a ray meets the plane through `pose` facing its +Z: the distance
/// along the ray, and the point in the plane's own coordinates.
pub fn ray_to_plane(pose: Mat4, origin: Vec3, dir: Vec3) -> Option<(f32, Vec3)> {
    let inv = pose.inverse();
    let o = inv.transform_point3(origin);
    let d = inv.transform_vector3(dir);
    if d.z.abs() < 1e-6 {
        return None;
    }
    let t = -o.z / d.z;
    (t > 0.0).then(|| (t, o + d * t))
}

/// Looking further up or down than this, the gaze says little about which way
/// you face: a slight lean of the head swings it far round, and past straight
/// up it points behind you.
const STEEP_DEG: f32 = 70.0;

fn looks_steeply(orientation: Quat) -> bool {
    let up = (orientation * Vec3::NEG_Z).y.clamp(-1.0, 1.0).asin();
    up.abs() > STEEP_DEG.to_radians()
}

/// The way someone faces, as a turn about the room's vertical (radians, left
/// positive): where they look, or square to their ears when that is nearly
/// straight up or down.
pub fn heading(orientation: Quat) -> f32 {
    let ahead = if looks_steeply(orientation) {
        Vec3::Y.cross(orientation * Vec3::X)
    } else {
        orientation * Vec3::NEG_Z
    };
    (-ahead.x).atan2(-ahead.z)
}

/// Yaw-only anchor at the head position.
pub fn anchor_from_head(position: Vec3, orientation: Quat) -> Mat4 {
    Mat4::from_rotation_translation(Quat::from_rotation_y(heading(orientation)), position)
}

/// Looking less than this far up or down, a recenter levels out: what
/// you'd see as straight ahead (a seated glance a little up or down) puts
/// a flat screen upright at eye height, not tilted and raised or lowered
/// with the glance. Lying back looks further up than this.
const LEVEL_WITHIN_DEG: f32 = 20.0;

/// The anchor a recenter sets: at the head position, facing where it looks,
/// up or down too (level when nearly so, see [`LEVEL_WITHIN_DEG`]), but
/// never rolled. Nearly straight up or down there is no level to keep to, so
/// it is square to the head there.
pub fn anchor_facing(position: Vec3, orientation: Quat) -> Mat4 {
    if looks_steeply(orientation) {
        return Mat4::from_rotation_translation(orientation, position);
    }
    let yaw = heading(orientation);
    let pitch = (orientation * Vec3::NEG_Z).y.clamp(-1.0, 1.0).asin();
    let pitch = if pitch.abs() < LEVEL_WITHIN_DEG.to_radians() {
        0.0
    } else {
        pitch
    };
    Mat4::from_rotation_translation(
        Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch),
        position,
    )
}

/// How closely a followed anchor trails the head: the gap halves every this
/// many seconds.
const FOLLOW_HALF_LIFE_S: f32 = 0.1;

/// The Follow setting: `anchor` moved `dt` seconds' worth towards the head's
/// pose (turn, tilt and position), so what is placed from it stays in front
/// of you.
pub fn follow(anchor: Mat4, head: (Vec3, Quat), dt: f32) -> Mat4 {
    let (_, rot, pos) = anchor.to_scale_rotation_translation();
    let k = 1.0 - 0.5_f32.powf(dt.max(0.0) / FOLLOW_HALF_LIFE_S);
    Mat4::from_rotation_translation(rot.slerp(head.1, k), pos.lerp(head.0, k))
}

/// Per-hand trigger state with hysteresis.
#[derive(Default, Clone, Copy)]
struct Trigger {
    down: bool,
    /// Pulled past the press point on the same frame as the other hand: held
    /// back a frame so egui sees each press at its own spot.
    pending: bool,
}

impl Trigger {
    /// Returns Some(pressed) on a transition.
    fn update(&mut self, value: f32, allow_press: bool) -> Option<bool> {
        let pulled = CLICK.holds(self.down || self.pending, value);
        if pulled && !self.down && !allow_press {
            self.pending = true;
            return None;
        }
        self.pending = false;
        let changed = pulled != self.down;
        self.down = pulled;
        changed.then_some(pulled)
    }
}

/// Where each hand points this frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Aim {
    pub origin: Vec3,
    pub dir: Vec3,
    /// Index into the panel list and the hit position.
    pub hit: Option<(usize, f32, Pos2)>,
    /// The hit panel's orientation and metres per point, for the dot.
    face: Option<(Quat, f32)>,
}

impl Aim {
    fn at(panels: &[&mut Panel], origin: Vec3, orientation: Quat) -> Self {
        let dir = orientation * Vec3::NEG_Z;
        let hit = panels
            .iter()
            .enumerate()
            .filter(|(_, p)| p.visible)
            .filter_map(|(i, p)| p.hit(origin, dir).map(|(t, point)| (i, t, point)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let face = hit.map(|(i, _, _)| {
            let p = &panels[i];
            let rot = p.pose.to_scale_rotation_translation().1;
            (rot, p.size.x / p.points().x)
        });
        Self {
            origin,
            dir,
            hit,
            face,
        }
    }
}

/// How far (in panel points) the pointer may move during a press and still
/// click; beyond it, the press drags. egui's default of 6 is for a mouse: a
/// pulled trigger tips a controller further than that. This is about two
/// degrees of the ray (the main panel is about 18 points a degree).
const CLICK_REACH: f32 = 40.0;
const MOUSE_CLICK_REACH: f32 = 6.0;

const DISTANCE_FACTOR: &str = "distance-factor";

/// Across the dot, in panel points: as drawn in a panel's picture.
const DOT_POINTS: f32 = 14.0;

/// How many times its usual distance the panel drawn by `ctx` is (see
/// [`Panel::set_distance_factor`]): a wander in points that is the same
/// angle of the ray at any distance is this many times bigger.
pub fn distance_factor(ctx: &egui::Context) -> f32 {
    ctx.data(|d| d.get_temp(egui::Id::new(DISTANCE_FACTOR)))
        .unwrap_or(1.0)
}

#[derive(Default)]
pub struct Pointer {
    triggers: [Trigger; 2],
    /// Each hand's grip was held last frame.
    grips: [bool; 2],
    /// The hand driving the UI.
    pub active: usize,
    /// Panel that received the last press, so the release goes there too.
    pressed_panel: Option<usize>,
    /// The hand whose trigger made that press: only its let-go ends it.
    pressed_hand: Option<usize>,
    /// The active press came from a mouse rather than a controller hand.
    pressed_mouse: bool,
    hovered_panel: Option<usize>,
    /// That panel is display-only.
    hovering_display_only: bool,
    /// The rays are being drawn. A display-only panel shows where one lands
    /// only then: it's up while you watch, with the rays hidden.
    pub rays_shown: bool,
    pub aims: [Option<Aim>; 2],
    /// How far along each hand's ray a flat screen is, where it points at
    /// the screen (or just off a corner) and at no panel: the ray ends there,
    /// so you can see what it points at.
    pub screen_reach: [Option<f32>; 2],
}

/// Result of routing mouse input to panels.
#[derive(Default, Debug, Clone, Copy)]
pub struct MouseRouted {
    pub over_ui: bool,
    /// `Alt + left press` landed on a panel, to move it.
    pub grab: Option<usize>,
}

/// Result of routing controller input to panels.
#[derive(Default, Debug, Clone, Copy)]
pub struct Routed {
    /// The active hand points at some panel.
    pub over_ui: bool,
    /// A trigger was pressed on a panel this frame: which hand, for haptics.
    pub pressed: Option<usize>,
    /// A trigger was pressed while not pointing at any panel.
    pub click_outside: bool,
    /// A grip was squeezed while that hand pointed at a panel: (panel, hand),
    /// to move the panel.
    pub grab: Option<(usize, usize)>,
    /// A grip was squeezed while that hand pointed at no panel.
    pub grip_outside: Option<usize>,
}

impl Pointer {
    fn hover_panel(&mut self, panels: &mut [&mut Panel], hit: Option<(usize, f32, Pos2)>) {
        self.hovering_display_only = hit.is_some_and(|(i, _, _)| panels[i].display_only);
        let target = hit.map(|(i, _, _)| i);
        if self.hovered_panel != target {
            if let Some(old) = self.hovered_panel
                && let Some(p) = panels.get_mut(old)
            {
                p.push(Event::PointerGone);
                p.hovered = false;
            }
            self.hovered_panel = target;
        }
        if let Some((i, _, _)) = hit {
            panels[i].hovered = true;
        }
    }

    /// The head's ray in place of the hands' (see [`crate::input::hands_free`]):
    /// the panel and point its dot is on. The dot stays put on the frame a
    /// press goes down (`move_dot` false).
    pub fn route_head(
        &mut self,
        panels: &mut [&mut Panel],
        (pos, rot): (Vec3, Quat),
        move_dot: bool,
    ) -> Option<(usize, Pos2)> {
        Self::set_reach(panels, false);
        if self.pressed_mouse {
            self.let_go(panels, None);
        }
        self.aims = [None; 2];
        let hit = Aim::at(panels, pos, rot)
            .hit
            .filter(|(i, _, _)| !panels[*i].display_only);
        self.hover_panel(panels, hit);
        let (i, _, point) = hit?;
        if move_dot {
            panels[i].push(Event::PointerMoved(point));
        }
        Some((i, point))
    }

    /// Routes the virtual mouse ray, left button and scroll wheel into panel
    /// events.
    pub fn route_mouse(
        &mut self,
        panels: &mut [&mut Panel],
        (pos, rot): (Vec3, Quat),
        left_transition: Option<bool>,
        alt_held: bool,
        wheel_lines: egui::Vec2,
    ) -> MouseRouted {
        Self::set_reach(panels, true);
        if self.pressed_hand.is_some() {
            self.let_go(panels, None);
        }
        self.aims = [None; 2];
        let mut routed = MouseRouted::default();
        let hit = Aim::at(panels, pos, rot).hit;
        let display_only = |panels: &[&mut Panel], h: &(usize, f32, Pos2)| panels[h.0].display_only;
        let hover = hit.filter(|h| self.rays_shown || !display_only(panels, h));
        self.hover_panel(panels, hover);
        if let Some((pi, _, point)) = hover {
            let p = &mut panels[pi];
            routed.over_ui = !p.display_only;
            if crate::ui::widgets::list_took_press(&p.ctx) {
                p.push(Event::PointerMoved(point + egui::Vec2::splat(1e4)));
            }
            p.push(Event::PointerMoved(point));
            if wheel_lines != egui::Vec2::ZERO && !p.display_only {
                p.push(Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: wheel_lines,
                    modifiers: Modifiers::NONE,
                });
            }
        }
        match left_transition {
            Some(true) if alt_held && hit.is_some() => {
                routed.grab = hit.map(|(pi, _, _)| pi);
            }
            Some(true) => {
                if let Some((pi, _, point)) = hit.filter(|h| !display_only(panels, h)) {
                    panels[pi].push(Event::PointerButton {
                        pos: point,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    });
                    self.pressed_panel = Some(pi);
                    self.pressed_mouse = true;
                }
            }
            Some(false) if self.pressed_mouse => {
                self.let_go(panels, hit);
            }
            _ => {}
        }
        routed
    }

    /// A ray's reach is an angle: on a panel pushed further away, the same
    /// wander covers more of it.
    fn set_reach(panels: &mut [&mut Panel], mouse: bool) {
        for p in panels {
            let dist = if mouse {
                MOUSE_CLICK_REACH
            } else {
                CLICK_REACH * distance_factor(&p.ctx)
            };
            if p.ctx.options(|o| o.input_options.max_click_dist) != dist {
                p.ctx.options_mut(|o| o.input_options.max_click_dist = dist);
            }
        }
    }

    /// Ends the press on its panel, where `hit` (the pressing hand's ray) is
    /// if that's still on the panel. A press let go off its panel isn't a
    /// click.
    fn let_go(&mut self, panels: &mut [&mut Panel], hit: Option<(usize, f32, Pos2)>) {
        self.pressed_hand = None;
        self.pressed_mouse = false;
        let Some(pi) = self.pressed_panel.take() else {
            return;
        };
        let pos = match hit {
            Some((p, _, pos)) if p == pi => pos,
            _ => Pos2::new(-1.0, -1.0),
        };
        panels[pi].push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
    }

    /// Routes the hands' rays and triggers into panel events.
    pub fn route(&mut self, panels: &mut [&mut Panel], hands: &[Hand; 2], dt: f32) -> Routed {
        Self::set_reach(panels, false);
        if self.pressed_mouse {
            self.let_go(panels, None);
        }
        let mut routed = Routed::default();
        for (i, h) in hands.iter().enumerate() {
            self.aims[i] = h.aim.map(|(pos, rot)| Aim::at(panels, pos, rot));
        }
        // A trigger press makes that hand the active one. If both cross the
        // press point on the same frame, the second waits a frame so egui
        // sees each press at its own spot.
        let mut transitions = [None, None];
        for (i, h) in hands.iter().enumerate() {
            let allow_press = transitions.iter().all(|t| *t != Some(true));
            transitions[i] = self.triggers[i].update(h.trigger, allow_press);
            if transitions[i] == Some(true) {
                self.active = i;
            }
        }
        if self.aims[self.active].is_none()
            && let Some(other) = (0..2).find(|&i| self.aims[i].is_some())
        {
            self.active = other;
        }
        let aim = self.aims[self.active];
        // The panels have one pointer, so a press is one hand's. The other
        // hand pressing lets go of it first, before the pointer moves to
        // where that hand points: typing with both hands, the next key is
        // often pressed before the last is let go. Without this egui saw a
        // second press on a button already down, gave that key's click to
        // the first, and the first hand's let-go was lost with it.
        if transitions[self.active] == Some(true)
            && let Some(h) = self.pressed_hand.filter(|&h| h != self.active)
        {
            let held = self.aims[h].and_then(|a| a.hit);
            self.let_go(panels, held);
        }
        let hit = aim.and_then(|a| a.hit);
        let display_only = |panels: &[&mut Panel], h: &(usize, f32, Pos2)| panels[h.0].display_only;
        // Hover changes.
        let hover = hit.filter(|h| self.rays_shown || !display_only(panels, h));
        self.hover_panel(panels, hover);
        if let Some((pi, _, pos)) = hover {
            let p = &mut panels[pi];
            routed.over_ui = !p.display_only;
            // egui takes a press as a click until the pointer has been too
            // far from it; a list has taken this one.
            if crate::ui::widgets::list_took_press(&p.ctx) {
                p.push(Event::PointerMoved(pos + egui::Vec2::splat(1e4)));
            }
            p.push(Event::PointerMoved(pos));
            // A hand holding something with its grip pushes it with its
            // thumbstick, and doesn't scroll what it points at.
            let h = &hands[self.active];
            let gripping = GRIP.lasts(h.squeeze);
            let stick = h.stick;
            if stick.y.abs() > PUSH_DEADZONE && !p.display_only && !gripping {
                p.push(Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, stick.y * SCROLL_SPEED * dt),
                    modifiers: Modifiers::NONE,
                });
            }
        }
        // Squeezing a grip while pointing at a panel grabs it; the trigger
        // doesn't click while that grip is held.
        for (i, h) in hands.iter().enumerate() {
            let grip = GRIP.begins(h.squeeze);
            if grip
                && !self.grips[i]
                && let Some(aim) = self.aims[i]
            {
                match aim.hit {
                    Some((pi, _, _)) => routed.grab = Some((pi, i)),
                    None => routed.grip_outside = Some(i),
                }
            }
            self.grips[i] = grip;
        }
        let gripping = self.grips[self.active];
        match transitions[self.active] {
            Some(true) if gripping && hit.is_some() => {}
            Some(true) => {
                if let Some((pi, _, pos)) = hit.filter(|h| !display_only(panels, h)) {
                    panels[pi].push(Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    });
                    routed.pressed = Some(self.active);
                    self.pressed_panel = Some(pi);
                    self.pressed_hand = Some(self.active);
                } else {
                    routed.click_outside = true;
                }
            }
            _ => {}
        }
        // Let go by the hand that pressed, whether or not it is still the
        // active one.
        if let Some(h) = self.pressed_hand
            && transitions[h] == Some(false)
        {
            let held = self.aims[h].and_then(|a| a.hit);
            self.let_go(panels, held);
        }
        routed
    }

    /// The panel the active hand points at.
    pub fn hovered(&self) -> Option<usize> {
        self.hovered_panel.filter(|_| !self.hovering_display_only)
    }

    /// The panel the trigger is held on, from press to release.
    pub fn pressed(&self) -> Option<usize> {
        self.pressed_panel
    }

    /// How long hand `i`'s ray was drawn last, if it was.
    pub fn reach(&self, i: usize) -> Option<f32> {
        self.aims[i].as_ref().map(|a| self.ray_length(i, a))
    }

    /// How long hand `i`'s ray is drawn: to the panel it points at (5 m at
    /// most), else the flat screen, else 2 m.
    fn ray_length(&self, i: usize, a: &Aim) -> f32 {
        match (a.hit, self.screen_reach[i]) {
            (Some((_, t, _)), _) => t.min(5.0),
            (None, Some(t)) => t,
            (None, None) => 2.0,
        }
    }

    /// Pointer rays and cursor dots to draw.
    pub fn quads(&self, eye: Vec3, show: bool) -> Vec<QuadDraw> {
        let mut out = Vec::new();
        if !show {
            return out;
        }
        for (i, aim) in self.aims.iter().enumerate() {
            let Some(a) = aim else { continue };
            let active = i == self.active;
            let len = self.ray_length(i, a);
            let end = a.origin + a.dir * len;
            let alpha = if active { 0.85 } else { 0.35 };
            let color = [0.55 * alpha, 0.75 * alpha, 1.0 * alpha, alpha];
            out.push(QuadDraw::line(
                a.origin + a.dir * 0.02,
                end,
                if active { 0.004 } else { 0.0025 },
                eye,
                color,
            ));
        }
        out
    }

    /// Whether a hand's ray drives the pointer, rather than the head or the
    /// mouse.
    pub fn hands_point(&self) -> bool {
        self.aims.iter().any(Option::is_some)
    }

    /// The rays as quad layers: each a thin strip from the hand to what it
    /// points at, turned to face the eye, then the active hand's dot where
    /// it lands. The dot is a layer too, so it moves with its ray: painted
    /// into the panel's picture, it showed a frame or more behind.
    pub fn ray_layers(&self, eye: Vec3, show: bool) -> Vec<crate::app::LayerDraw> {
        let mut out = Vec::new();
        if !show {
            return out;
        }
        for (i, aim) in self.aims.iter().enumerate() {
            let Some(a) = aim else { continue };
            let active = i == self.active;
            let len = self.ray_length(i, a) - 0.02;
            if len <= 0.01 {
                continue;
            }
            let start = a.origin + a.dir * 0.02;
            let centre = start + a.dir * (len / 2.0);
            let x = a.dir.normalize_or_zero();
            let to_eye = eye - centre;
            let z = (to_eye - x * to_eye.dot(x)).normalize_or_zero();
            if z == Vec3::ZERO {
                continue;
            }
            let y = z.cross(x);
            let rot = Quat::from_mat3(&glam::Mat3::from_cols(x, y, z));
            out.push(crate::app::LayerDraw::Ray {
                active,
                pose: (centre, rot),
                size: Vec2::new(len, if active { 0.006 } else { 0.004 }),
            });
        }
        if let Some(a) = self.aims[self.active]
            && let (Some((_, t, _)), Some((rot, metres_per_point))) = (a.hit, a.face)
        {
            out.push(crate::app::LayerDraw::Dot {
                pose: (a.origin + a.dir * t, rot),
                size: Vec2::splat(DOT_POINTS * metres_per_point),
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::bindings::{Bindings, RIGHT};
    use crate::input::controls::{Cmd, Context, Controls};
    use crate::ui::widgets::ListArea;

    fn panel_in_front() -> Panel {
        let mut p = Panel::new([800, 400], Vec2::new(1.6, 0.8), 1.0);
        p.pose = Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0));
        p.visible = true;
        p
    }

    #[test]
    fn a_ray_finds_a_screens_corners_flat_or_curved() {
        // A default screen: 6 m by 3.375 m, 4 m ahead.
        let pose = Mat4::from_translation(Vec3::new(0.0, 0.0, -4.0));
        let size = Vec2::new(6.0, 3.375);
        for arc in [0.0, 1.0] {
            let shape = size.extend(arc);
            // Aimed where the top right corner is drawn, a ray meets it.
            let (corner, _) = screen_point(shape, size / 2.0);
            let dir = pose.transform_point3(corner).normalize();
            let (_, at) = on_screen(pose, shape, Vec3::ZERO, dir).expect("meets it");
            assert!(at.abs_diff_eq(size / 2.0, 1e-3), "{arc}: {at}");
            assert_eq!(near_corner(at, size, 0.3), Some(Vec2::ONE));
        }
        // Just outside a corner counts too; the middle doesn't.
        let outside = size / 2.0 + Vec2::splat(0.1);
        assert_eq!(near_corner(outside, size, 0.3), Some(Vec2::ONE));
        assert_eq!(
            near_corner(Vec2::new(-2.9, -1.6), size, 0.3),
            Some(Vec2::NEG_ONE)
        );
        assert_eq!(near_corner(Vec2::ZERO, size, 0.3), None);
        // Taken out to twice the corner's width or height, whichever is
        // further, it doubles about its middle; across the middle, it is as
        // small as it goes.
        let free = |at: Vec2, corner| corner_scale(at, size, corner, 0.0, f32::NEG_INFINITY);
        assert!((free(Vec2::new(6.0, 0.5), Vec2::ONE) - 2.0).abs() < 1e-5);
        assert!((free(Vec2::new(1.0, 3.375), Vec2::ONE) - 2.0).abs() < 1e-5);
        assert_eq!(free(Vec2::new(-1.0, -1.0), Vec2::ONE), 0.0);
        // Held up off the floor (its middle would be 0.5 m lower), the
        // bottom edge stays where it is: the top grows to the pointer, and a
        // bottom corner goes by its width alone.
        let held = |at: Vec2, corner| corner_scale(at, size, corner, -0.5, -1.6875);
        let top = held(Vec2::new(1.0, 2.0), Vec2::ONE);
        assert!((top * 3.375 - (2.0 + 1.6875)).abs() < 1e-4, "{top}");
        let bottom = held(Vec2::new(3.3, -2.5), Vec2::new(1.0, -1.0));
        assert!((bottom - 1.1).abs() < 1e-5, "{bottom}");
        // A screen 2 m above clearance, 1.7 m either side of its middle.
        assert!((above_floor(3.7, 1.7, 0.0, 0.0) - 2.0).abs() < 1e-5);
        assert!(above_floor(1.2, 1.7, 0.0, 0.1) < 0.0, "lifted");
        // Facing away, a ray meets nothing.
        assert!(on_screen(pose, size.extend(0.0), Vec3::ZERO, Vec3::Z).is_none());
    }

    #[test]
    fn a_raised_flat_screen_goes_straight_up_and_stays_upright() {
        let pose = flat_screen_pose(Mat4::IDENTITY, 0.0, 0.0, 4.0, 1.0);
        let (_, rot, at) = pose.to_scale_rotation_translation();
        assert!(at.abs_diff_eq(Vec3::new(0.0, 1.0, -4.0), 1e-5), "{at}");
        assert!(rot.abs_diff_eq(Quat::IDENTITY, 1e-5), "upright: {rot}");
        // Its middle is 14° higher, which the bar and subtitles follow.
        assert!((screen_lift_deg(4.0, 1.0, 0.0) - 14.036).abs() < 1e-2);
        assert!(screen_lift_deg(4.0, 0.0, 10.0).abs() < 1e-4);
        // Swung up 10° as well: raised along the room's up, not the screen's.
        let pose = flat_screen_pose(Mat4::IDENTITY, 0.0, 10.0, 4.0, 1.0);
        let at = pose.w_axis.truncate();
        let swung = 4.0 * 10f32.to_radians().sin();
        assert!((at.y - (1.0 + swung)).abs() < 1e-4, "{at}");
        let lift = screen_lift_deg(4.0, 1.0, 10.0);
        assert!(((10.0 + lift).to_radians().tan() - at.y / -at.z).abs() < 1e-4);
    }

    #[test]
    fn ray_hits_map_to_points() {
        let p = panel_in_front();
        let (t, pt) = p.hit(Vec3::ZERO, Vec3::NEG_Z).unwrap();
        assert!((t - 2.0).abs() < 1e-5);
        assert!((pt.x - 400.0).abs() < 0.5 && (pt.y - 200.0).abs() < 0.5);
        // Upper-left corner region.
        let dir = (Vec3::new(-0.7, 0.35, -2.0)).normalize();
        let (_, pt) = p.hit(Vec3::ZERO, dir).unwrap();
        assert!(pt.x < 60.0 && pt.y < 30.0, "{pt:?}");
        assert!(p.hit(Vec3::ZERO, Vec3::Z).is_none(), "behind the viewer");
        assert!(
            p.hit(Vec3::ZERO, Vec3::new(1.0, 0.0, -0.1).normalize())
                .is_none(),
            "off to the side"
        );
        let back = p.world_point(pt);
        assert!((back.z + 2.0).abs() < 0.01);
    }

    /// A hand pointing at (x, y) in the points of [`panel_in_front`].
    fn at(x: f32, y: f32) -> Option<(Vec3, Quat)> {
        let dir = Vec3::new((x - 400.0) / 500.0, (200.0 - y) / 500.0, -2.0).normalize();
        Some((Vec3::ZERO, Quat::from_rotation_arc(Vec3::NEG_Z, dir)))
    }

    /// A frame's pass over the panel, a frame after the last.
    fn pass(
        p: &mut Panel,
        ptr: &mut Pointer,
        hands: &[Hand; 2],
        time: &mut f64,
        ui: impl FnMut(&mut egui::Ui),
    ) {
        ptr.route(&mut [&mut *p], hands, 0.011);
        *time += 0.011;
        let input = p.input(*time);
        let mut ui = ui;
        let _ = p.ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |u| {
                    ui(u);
                });
        });
    }

    /// A frame as the app has it: the pointer first, and what it says of the
    /// hands to the controls. With what the panel was sent.
    fn routed(
        panel: &mut Panel,
        pointer: &mut Pointer,
        c: &mut Controls,
        h: &[Hand; 2],
    ) -> (Vec<Cmd>, Routed, Vec<bool>) {
        panel.events.clear();
        let routed = pointer.route(&mut [&mut *panel], h, 0.01);
        let cx = Context {
            over_ui: routed.over_ui,
            click_outside: routed.click_outside,
            grip_outside: routed.grip_outside,
            movable: true,
            playing: true,
            dt: 0.01,
            ..Default::default()
        };
        let presses = panel.events.iter().filter_map(|e| match e {
            Event::PointerButton { pressed, .. } => Some(*pressed),
            _ => None,
        });
        (
            c.update(h, Quat::IDENTITY, cx, &Bindings::default()),
            routed,
            presses.collect(),
        )
    }

    #[test]
    fn the_pointer_and_the_controls_take_a_pull_the_same_way() {
        let mut panel = panel_in_front();
        let (mut p, mut c) = (Pointer::default(), Controls::default());
        let mut h = [Hand::default(), Hand::default()];
        h[RIGHT].active = true;
        h[RIGHT].aim = at(400.0, 200.0);
        // Pulled and let go in steps, as a finger does.
        let pull = || (0..=20).chain((0..20).rev()).map(|i| i as f32 / 20.0);

        // On a panel, a pull is one click there and nothing else.
        let mut sent = Vec::new();
        for v in pull() {
            h[RIGHT].trigger = v;
            let (cmds, _, presses) = routed(&mut panel, &mut p, &mut c, &h);
            assert_eq!(cmds, vec![], "at {v}");
            sent.extend(presses);
        }
        assert_eq!(sent, [true, false]);
        // With the grip, which has taken the panel, it doesn't click.
        h[RIGHT].squeeze = 1.0;
        let (_, first, _) = routed(&mut panel, &mut p, &mut c, &h);
        assert_eq!(first.grab, Some((0, RIGHT)));
        for v in pull() {
            h[RIGHT].trigger = v;
            let (_, _, presses) = routed(&mut panel, &mut p, &mut c, &h);
            assert!(presses.is_empty(), "at {v}");
        }
        h[RIGHT].squeeze = 0.0;
        routed(&mut panel, &mut p, &mut c, &h);

        // Off the panels, a pull shows or hides the controls, once.
        h[RIGHT].aim = at(2000.0, 200.0);
        let mut out = Vec::new();
        for v in pull() {
            h[RIGHT].trigger = v;
            out.extend(routed(&mut panel, &mut p, &mut c, &h).0);
        }
        assert_eq!(out, [Cmd::ToggleUi]);
        // The grip there takes the screen, and a pull tilts it: one far
        // enough to click but not to tilt does nothing.
        let mut taken = |squeeze: f32, trigger: f32| {
            (h[RIGHT].squeeze, h[RIGHT].trigger) = (squeeze, trigger);
            let mut cmds = routed(&mut panel, &mut p, &mut c, &h).0;
            cmds.retain(|c| !matches!(c, Cmd::MoveTo { .. } | Cmd::DragTo { .. }));
            cmds
        };
        assert_eq!(taken(1.0, 0.0), [Cmd::MoveBegin]);
        assert_eq!(taken(1.0, 0.65), vec![]);
        assert_eq!(taken(1.0, 0.75), [Cmd::DragEnd, Cmd::DragBegin]);
        assert_eq!(taken(1.0, 0.4), vec![], "eased, it still tilts");
        assert_eq!(taken(1.0, 0.3), [Cmd::DragEnd, Cmd::MoveBegin]);
        assert_eq!(taken(0.5, 0.0), vec![], "eased, it still holds");
        assert_eq!(taken(0.4, 0.0), [Cmd::DragEnd]);
    }

    #[test]
    fn the_pointer_stays_on_the_ray() {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].active = true;
        // The controller tips with the pull, wanders while held, tips back.
        let script = [
            (0.0, 400.0, 200.0),
            (0.3, 403.0, 204.0),
            (0.7, 406.0, 208.0),
            (1.0, 409.0, 212.0),
            (1.0, 414.0, 209.0),
            (0.6, 411.0, 206.0),
            (0.3, 405.0, 203.0),
            (0.0, 401.0, 200.0),
        ];
        let mut buttons = 0;
        for (v, x, y) in script {
            hands[1].trigger = v;
            hands[1].aim = at(x, y);
            p.events.clear();
            ptr.route(&mut [&mut p], &hands, 0.011);
            let ray = Pos2::new(x, y);
            for e in &p.events {
                let pos = match e {
                    Event::PointerMoved(pos) => *pos,
                    Event::PointerButton { pos, .. } => {
                        buttons += 1;
                        *pos
                    }
                    _ => continue,
                };
                assert!(pos.distance(ray) < 0.05, "{pos:?} at {ray:?}");
            }
        }
        assert_eq!(buttons, 2);
    }

    #[test]
    fn a_press_that_wanders_is_still_a_click_up_to_the_click_distance() {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].active = true;
        let mut time = 0.0;
        let mut clicks = 0;
        let mut frame = |p: &mut Panel, ptr: &mut Pointer, hands: &[Hand; 2]| {
            pass(p, ptr, hands, &mut time, |ui| {
                let size = egui::vec2(800.0, 400.0);
                if ui
                    .allocate_exact_size(size, egui::Sense::click())
                    .1
                    .clicked()
                {
                    clicks += 1;
                }
            });
        };
        hands[1].aim = at(400.0, 200.0);
        frame(&mut p, &mut ptr, &hands);
        frame(&mut p, &mut ptr, &hands);
        let mut press_and_wander = |by: f32, distance_factor: f32| {
            p.set_distance_factor(distance_factor);
            hands[1].aim = at(400.0, 200.0);
            frame(&mut p, &mut ptr, &hands);
            hands[1].trigger = 1.0;
            frame(&mut p, &mut ptr, &hands);
            hands[1].aim = at(400.0 + by, 200.0);
            frame(&mut p, &mut ptr, &hands);
            hands[1].trigger = 0.0;
            frame(&mut p, &mut ptr, &hands);
        };
        press_and_wander(CLICK_REACH - 5.0, 1.0);
        press_and_wander(CLICK_REACH + 5.0, 1.0);
        // Pushed twice as far back, the same angle is twice the points.
        press_and_wander(2.0 * CLICK_REACH - 5.0, 2.0);
        assert_eq!(clicks, 2);
    }

    /// A header, then a list of `rows` below it (50 points each): its scroll
    /// offset and clicked rows.
    fn list(ui: &mut egui::Ui, rows: usize, offset: &mut f32, clicks: &mut u32) {
        ui.allocate_exact_size(egui::vec2(800.0, 100.0), egui::Sense::hover());
        let out = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show_list(ui, |ui| {
                for _ in 0..rows {
                    let size = egui::vec2(800.0, 50.0);
                    if ui
                        .allocate_exact_size(size, egui::Sense::click())
                        .1
                        .clicked()
                    {
                        *clicks += 1;
                    }
                }
            });
        *offset = out.state.offset.y;
    }

    #[test]
    fn a_list_takes_a_press_along_its_direction_and_follows_it_until_the_let_go() {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].active = true;
        let mut time = 0.0;
        let (mut offset, mut clicks) = (0.0, 0);
        let mut frame = |p: &mut Panel, ptr: &mut Pointer, hands: &[Hand; 2]| {
            pass(p, ptr, hands, &mut time, |ui| {
                list(ui, 40, &mut offset, &mut clicks);
            });
            (offset, clicks)
        };
        hands[1].aim = at(400.0, 350.0);
        for _ in 0..3 {
            frame(&mut p, &mut ptr, &hands);
        }

        // A click's wander up and down leaves the list where it is, and it is
        // still a click.
        hands[1].trigger = 1.0;
        frame(&mut p, &mut ptr, &hands);
        hands[1].aim = at(400.0, 330.0);
        assert_eq!(frame(&mut p, &mut ptr, &hands).0, 0.0);
        hands[1].trigger = 0.0;
        assert_eq!(frame(&mut p, &mut ptr, &hands), (0.0, 1));

        // Sideways is nothing to a list, up to the click distance.
        hands[1].aim = at(400.0, 350.0);
        frame(&mut p, &mut ptr, &hands);
        hands[1].trigger = 1.0;
        frame(&mut p, &mut ptr, &hands);
        hands[1].aim = at(435.0, 350.0);
        assert_eq!(frame(&mut p, &mut ptr, &hands).0, 0.0);
        hands[1].trigger = 0.0;
        assert_eq!(frame(&mut p, &mut ptr, &hands), (0.0, 2));

        // Past its reach it takes the press: point for point from there, with
        // no jump, and on past its own edge (the header starts at 100).
        hands[1].aim = at(400.0, 350.0);
        frame(&mut p, &mut ptr, &hands);
        hands[1].trigger = 1.0;
        frame(&mut p, &mut ptr, &hands);
        let mut last = 350.0;
        let mut want = 0.0;
        for y in [335.0, 325.0, 315.0, 290.0, 240.0, 140.0, 60.0] {
            hands[1].aim = at(400.0, y);
            if 350.0 - y > 25.0 {
                want += last - y;
            }
            last = y;
            let (got, _) = frame(&mut p, &mut ptr, &hands);
            assert!((got - want).abs() < 0.1, "at {y}: {got}, not {want}");
        }
        // Held still so as not to flick; a press it took isn't a click.
        for _ in 0..15 {
            frame(&mut p, &mut ptr, &hands);
        }
        hands[1].trigger = 0.0;
        frame(&mut p, &mut ptr, &hands);
        for _ in 0..20 {
            frame(&mut p, &mut ptr, &hands);
        }
        let (rested, clicked) = frame(&mut p, &mut ptr, &hands);
        assert!((rested - want).abs() < 0.1, "{rested}, not {want}");
        assert_eq!(clicked, 2);

        // Flicked, it coasts on after the let-go.
        hands[1].aim = at(400.0, 350.0);
        frame(&mut p, &mut ptr, &hands);
        hands[1].trigger = 1.0;
        frame(&mut p, &mut ptr, &hands);
        for y in [320.0, 290.0, 260.0, 230.0, 200.0] {
            hands[1].aim = at(400.0, y);
            frame(&mut p, &mut ptr, &hands);
        }
        hands[1].trigger = 0.0;
        let (flicked, _) = frame(&mut p, &mut ptr, &hands);
        for _ in 0..100 {
            frame(&mut p, &mut ptr, &hands);
        }
        let (coasted, _) = frame(&mut p, &mut ptr, &hands);
        assert!(coasted > flicked + 100.0, "{coasted} {flicked}");
    }

    #[test]
    fn a_list_let_go_off_its_panel_stays_where_it_is() {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].active = true;
        let mut time = 0.0;
        let (mut offset, mut clicks) = (0.0, 0);
        let mut frame = |p: &mut Panel, ptr: &mut Pointer, hands: &[Hand; 2]| {
            pass(p, ptr, hands, &mut time, |ui| {
                list(ui, 40, &mut offset, &mut clicks);
            });
            offset
        };
        hands[1].aim = at(400.0, 350.0);
        for _ in 0..3 {
            frame(&mut p, &mut ptr, &hands);
        }
        hands[1].trigger = 1.0;
        frame(&mut p, &mut ptr, &hands);
        for y in [320.0, 300.0, 280.0] {
            hands[1].aim = at(400.0, y);
            frame(&mut p, &mut ptr, &hands);
        }
        let dragged = frame(&mut p, &mut ptr, &hands);
        hands[1].aim = at(400.0, -300.0);
        hands[1].trigger = 0.0;
        frame(&mut p, &mut ptr, &hands);
        hands[1].aim = at(400.0, 350.0);
        for _ in 0..30 {
            frame(&mut p, &mut ptr, &hands);
        }
        assert_eq!(frame(&mut p, &mut ptr, &hands), dragged);
    }

    #[test]
    fn a_list_that_fits_never_takes_a_press() {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].active = true;
        let mut time = 0.0;
        let (mut offset, mut clicks) = (0.0, 0);
        let mut frame = |p: &mut Panel, ptr: &mut Pointer, hands: &[Hand; 2]| {
            pass(p, ptr, hands, &mut time, |ui| {
                list(ui, 4, &mut offset, &mut clicks);
            });
            (offset, clicks)
        };
        hands[1].aim = at(400.0, 250.0);
        for _ in 0..3 {
            frame(&mut p, &mut ptr, &hands);
        }
        hands[1].trigger = 1.0;
        frame(&mut p, &mut ptr, &hands);
        hands[1].aim = at(400.0, 220.0);
        frame(&mut p, &mut ptr, &hands);
        hands[1].trigger = 0.0;
        assert_eq!(frame(&mut p, &mut ptr, &hands), (0.0, 1));
    }

    /// A page that scrolls down: `above` points of header, then a 208 points
    /// tall row of six cards (256 wide) that scrolls sideways, as Home's,
    /// then 1000 more. The page's and the row's offsets, and clicked cards.
    fn page_with_rail(
        ui: &mut egui::Ui,
        above: f32,
        page: &mut f32,
        rail: &mut f32,
        clicks: &mut u32,
    ) {
        let out = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show_list(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                ui.allocate_exact_size(egui::vec2(800.0, above), egui::Sense::hover());
                // As `page::carousel`: room for a lifted card.
                egui::Frame::new()
                    .outer_margin(egui::Margin {
                        left: -16,
                        right: -16,
                        top: -8,
                        bottom: 0,
                    })
                    .show(ui, |ui| {
                        let out = egui::ScrollArea::horizontal()
                            .id_salt("rail")
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                            )
                            .show_rail(ui, |ui| {
                                egui::Frame::new()
                                    .inner_margin(egui::Margin {
                                        left: 16,
                                        right: 16,
                                        top: 8,
                                        bottom: 0,
                                    })
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 20.0;
                                            for _ in 0..6 {
                                                let size = egui::vec2(256.0, 200.0);
                                                if ui
                                                    .allocate_exact_size(size, egui::Sense::click())
                                                    .1
                                                    .clicked()
                                                {
                                                    *clicks += 1;
                                                }
                                            }
                                        });
                                    });
                            });
                        *rail = out.state.offset.x;
                    });
                ui.allocate_exact_size(egui::vec2(800.0, 1000.0), egui::Sense::hover());
            });
        *page = out.state.offset.y;
    }

    /// Presses on [`page_with_rail`], each from its first point through the
    /// rest, then held still (so as not to flick) and let go: the page's and
    /// the row's offsets after each, and the cards clicked.
    fn presses_on_page_with_rail(
        above: f32,
        presses: &[Vec<(f32, f32)>],
    ) -> (Vec<(f32, f32)>, u32) {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].active = true;
        let mut time = 0.0;
        let (mut page, mut rail, mut clicks) = (0.0, 0.0, 0);
        let mut frame = |p: &mut Panel, ptr: &mut Pointer, hands: &[Hand; 2]| {
            pass(p, ptr, hands, &mut time, |ui| {
                page_with_rail(ui, above, &mut page, &mut rail, &mut clicks);
            });
            (page, rail)
        };
        let mut after = Vec::new();
        for path in presses {
            let (x, y) = path[0];
            hands[1].aim = at(x, y);
            for _ in 0..3 {
                frame(&mut p, &mut ptr, &hands);
            }
            hands[1].trigger = 1.0;
            frame(&mut p, &mut ptr, &hands);
            for &(x, y) in &path[1..] {
                hands[1].aim = at(x, y);
                frame(&mut p, &mut ptr, &hands);
            }
            for _ in 0..15 {
                frame(&mut p, &mut ptr, &hands);
            }
            hands[1].trigger = 0.0;
            for _ in 0..5 {
                frame(&mut p, &mut ptr, &hands);
            }
            after.push(frame(&mut p, &mut ptr, &hands));
        }
        (after, clicks)
    }

    /// From `from` to `to` in `steps` even steps, `from` first.
    fn sweep(from: (f32, f32), to: (f32, f32), steps: usize) -> Vec<(f32, f32)> {
        (0..=steps)
            .map(|i| {
                let t = i as f32 / steps as f32;
                (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)
            })
            .collect()
    }

    #[test]
    fn a_row_in_a_page_scrolls_sideways() {
        // The row's cards are at 100 to 300. It takes the press at the step
        // past its reach, 30 points along, and follows it from there.
        let (after, clicks) =
            presses_on_page_with_rail(100.0, &[sweep((400.0, 200.0), (250.0, 200.0), 10)]);
        let (page, rail) = after[0];
        assert_eq!(page, 0.0);
        assert!((rail - 135.0).abs() < 0.5, "{rail}");
        assert_eq!(clicks, 0);
    }

    #[test]
    fn a_row_below_the_pages_first_view_scrolls_sideways() {
        // Below the panel's 400 points until the page is scrolled 330 down,
        // which brings its cards to 120 to 320.
        let (after, clicks) = presses_on_page_with_rail(
            450.0,
            &[
                sweep((400.0, 380.0), (400.0, 50.0), 11),
                sweep((400.0, 250.0), (250.0, 250.0), 10),
            ],
        );
        let (page, rail) = after[0];
        assert!((page - 330.0).abs() < 0.5, "{page}");
        assert_eq!(rail, 0.0);
        let (page2, rail2) = after[1];
        assert_eq!(page2, page);
        assert!((rail2 - 135.0).abs() < 0.5, "{rail2}");
        assert_eq!(clicks, 0);
    }

    #[test]
    fn a_row_takes_a_press_on_it_only() {
        // Near the page's top, the row was offered all of the view below it.
        let (after, clicks) =
            presses_on_page_with_rail(100.0, &[sweep((400.0, 360.0), (250.0, 360.0), 10)]);
        assert_eq!(after[0], (0.0, 0.0));
        assert_eq!(clicks, 0);
    }

    #[test]
    fn a_sideways_drag_on_a_row_leaves_the_page_still() {
        // A wrist's sweep arcs: 150 points sideways, 60 up.
        let (after, _) =
            presses_on_page_with_rail(100.0, &[sweep((400.0, 200.0), (250.0, 140.0), 10)]);
        let (page, rail) = after[0];
        assert_eq!(page, 0.0);
        assert!(rail > 100.0, "{rail}");
    }

    #[test]
    fn a_drag_up_on_a_row_scrolls_the_page_not_the_row_until_let_go() {
        // Up with some sideways wander, then sideways while still held.
        let mut path = sweep((400.0, 280.0), (370.0, 120.0), 8);
        path.extend(sweep((370.0, 120.0), (200.0, 120.0), 8));
        let (after, clicks) =
            presses_on_page_with_rail(100.0, &[path, sweep((400.0, 80.0), (250.0, 80.0), 10)]);
        let (page, rail) = after[0];
        assert!((page - 140.0).abs() < 0.5, "{page}");
        assert_eq!(rail, 0.0);
        // The next press, on the cards the page moved up to -40 to 160, is
        // free to go sideways.
        let (page2, rail2) = after[1];
        assert_eq!(page2, page);
        assert!(rail2 > 100.0, "{rail2}");
        assert_eq!(clicks, 0);
    }

    #[test]
    fn a_diagonal_drag_goes_the_way_it_went_further() {
        // Both reaches passed in one step: 40 sideways, 30 up.
        let (after, _) = presses_on_page_with_rail(
            100.0,
            &[vec![(400.0, 200.0), (360.0, 170.0), (300.0, 170.0)]],
        );
        let (page, rail) = after[0];
        assert_eq!(page, 0.0);
        assert!(rail > 50.0, "{rail}");
    }

    #[test]
    fn a_press_on_a_drawer_scrolls_the_drawer_not_the_page_under_it() {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].active = true;
        let mut time = 0.0;
        let (mut page, mut drawer) = (0.0, 0.0);
        let mut frame = |p: &mut Panel, ptr: &mut Pointer, hands: &[Hand; 2]| {
            pass(p, ptr, hands, &mut time, |ui| {
                // A page that scrolls down, across the whole panel.
                let out = egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show_list(ui, |ui| {
                        ui.allocate_exact_size(egui::vec2(800.0, 2000.0), egui::Sense::hover());
                    });
                page = out.state.offset.y;
                // Over its right half, as `page::drawer`: a list of its own.
                egui::Area::new(egui::Id::new("drawer"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(egui::pos2(400.0, 0.0))
                    .show(ui.ctx(), |ui| {
                        ui.set_min_size(egui::vec2(400.0, 400.0));
                        let out = egui::ScrollArea::vertical()
                            .max_height(400.0)
                            .auto_shrink(false)
                            .show_list(ui, |ui| {
                                ui.allocate_exact_size(
                                    egui::vec2(400.0, 2000.0),
                                    egui::Sense::hover(),
                                );
                            });
                        drawer = out.state.offset.y;
                    });
            });
            (page, drawer)
        };
        hands[1].aim = at(600.0, 350.0);
        for _ in 0..3 {
            frame(&mut p, &mut ptr, &hands);
        }
        hands[1].trigger = 1.0;
        frame(&mut p, &mut ptr, &hands);
        for y in [320.0, 290.0, 260.0, 230.0, 200.0, 170.0, 150.0] {
            hands[1].aim = at(600.0, y);
            frame(&mut p, &mut ptr, &hands);
        }
        for _ in 0..15 {
            frame(&mut p, &mut ptr, &hands);
        }
        hands[1].trigger = 0.0;
        frame(&mut p, &mut ptr, &hands);
        // It takes the press 30 points up, with that step, and follows it
        // the rest of the 200.
        let (page, drawer) = frame(&mut p, &mut ptr, &hands);
        assert_eq!(page, 0.0);
        assert!((drawer - 200.0).abs() < 0.5, "{drawer}");

        // Beside the drawer, the page takes it.
        hands[1].aim = at(200.0, 350.0);
        frame(&mut p, &mut ptr, &hands);
        hands[1].trigger = 1.0;
        frame(&mut p, &mut ptr, &hands);
        for y in [320.0, 290.0, 260.0] {
            hands[1].aim = at(200.0, y);
            frame(&mut p, &mut ptr, &hands);
        }
        for _ in 0..15 {
            frame(&mut p, &mut ptr, &hands);
        }
        hands[1].trigger = 0.0;
        frame(&mut p, &mut ptr, &hands);
        let (page2, drawer2) = frame(&mut p, &mut ptr, &hands);
        assert!((page2 - 90.0).abs() < 0.5, "{page2}");
        assert_eq!(drawer2, drawer);
    }

    #[test]
    fn a_press_on_a_slider_moves_the_slider_not_its_list() {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].active = true;
        let mut time = 0.0;
        let (mut offset, mut value) = (0.0, 0.5);
        let mut frame = |p: &mut Panel, ptr: &mut Pointer, hands: &[Hand; 2]| {
            pass(p, ptr, hands, &mut time, |ui| {
                let out = egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show_list(ui, |ui| {
                        crate::ui::widgets::slider(ui, &mut value, 0.0..=1.0, 700.0);
                        ui.allocate_exact_size(egui::vec2(800.0, 2000.0), egui::Sense::hover());
                    });
                offset = out.state.offset.y;
            });
            (offset, value)
        };
        hands[1].aim = at(350.0, 18.0);
        for _ in 0..3 {
            frame(&mut p, &mut ptr, &hands);
        }
        assert!(crate::ui::widgets::over_slider(&p.ctx));
        hands[1].trigger = 1.0;
        frame(&mut p, &mut ptr, &hands);
        // Within the click distance the knob stays.
        hands[1].aim = at(365.0, 25.0);
        let (_, v) = frame(&mut p, &mut ptr, &hands);
        assert!((v - 0.5).abs() < 1e-3, "{v}");
        // Beyond it, down and right: the knob moves, the list doesn't.
        for (x, y) in [(400.0, 40.0), (440.0, 60.0), (480.0, 80.0)] {
            hands[1].aim = at(x, y);
            frame(&mut p, &mut ptr, &hands);
        }
        let (scrolled, v) = frame(&mut p, &mut ptr, &hands);
        assert_eq!(scrolled, 0.0);
        assert!(v > 0.6, "{v}");
    }

    #[test]
    fn trigger_clicks_go_to_the_panel() {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].aim = Some((Vec3::ZERO, Quat::IDENTITY));
        hands[1].active = true;
        let r = ptr.route(&mut [&mut p], &hands, 0.016);
        assert!(r.over_ui);
        assert_eq!(r.pressed, None);
        hands[1].trigger = 0.9;
        let r = ptr.route(&mut [&mut p], &hands, 0.016);
        assert_eq!(r.pressed, Some(1));
        hands[1].trigger = 0.5; // hysteresis: still down
        let r = ptr.route(&mut [&mut p], &hands, 0.016);
        assert_eq!(r.pressed, None);
        // A quick double-click only needs to lift past 0.45 and pull past 0.6.
        hands[1].trigger = 0.4;
        ptr.route(&mut [&mut p], &hands, 0.016);
        hands[1].trigger = 0.65;
        let r = ptr.route(&mut [&mut p], &hands, 0.016);
        assert_eq!(r.pressed, Some(1));
        hands[1].trigger = 0.1;
        ptr.route(&mut [&mut p], &hands, 0.016);
        let presses: Vec<bool> = p
            .events
            .iter()
            .filter_map(|e| match e {
                Event::PointerButton { pressed, .. } => Some(*pressed),
                _ => None,
            })
            .collect();
        assert_eq!(presses, vec![true, false, true, false]);
        assert_eq!(ptr.active, 1);
    }

    #[test]
    fn typing_with_both_hands_clicks_every_key() {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        // Left hand on key A (left half), right hand on key B (right half).
        let at = |x: f32| {
            let dir = Vec3::new(x, 0.0, -2.0).normalize();
            Some((Vec3::ZERO, Quat::from_rotation_arc(Vec3::NEG_Z, dir)))
        };
        hands[0].aim = at(-0.4);
        hands[1].aim = at(0.4);
        let mut time = 0.0;
        let mut typed = Vec::new();
        let mut frame =
            |p: &mut Panel, ptr: &mut Pointer, hands: &[Hand; 2], typed: &mut Vec<char>| {
                ptr.route(&mut [&mut *p], hands, 0.016);
                time += 0.016;
                let input = p.input(time);
                let _ = p.ctx.run(input, |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                            ui.horizontal(|ui| {
                                for k in ['A', 'B'] {
                                    let size = egui::vec2(400.0, 400.0);
                                    let (_, r) = ui.allocate_exact_size(size, egui::Sense::click());
                                    if r.clicked() {
                                        typed.push(k);
                                    }
                                }
                            });
                        });
                });
            };
        // Laid out before egui can tell what the pointer is on.
        frame(&mut p, &mut ptr, &hands, &mut typed);
        frame(&mut p, &mut ptr, &hands, &mut typed);
        // A pressed, then B pressed before A is let go: a quick "AB".
        hands[0].trigger = 1.0;
        frame(&mut p, &mut ptr, &hands, &mut typed);
        hands[1].trigger = 1.0;
        frame(&mut p, &mut ptr, &hands, &mut typed);
        hands[0].trigger = 0.0;
        frame(&mut p, &mut ptr, &hands, &mut typed);
        hands[1].trigger = 0.0;
        frame(&mut p, &mut ptr, &hands, &mut typed);
        assert_eq!(typed, vec!['A', 'B']);

        // Both triggers crossing the press point on the exact same frame still
        // click both keys across consecutive frames.
        typed.clear();
        hands[0].trigger = 1.0;
        hands[1].trigger = 1.0;
        frame(&mut p, &mut ptr, &hands, &mut typed);
        frame(&mut p, &mut ptr, &hands, &mut typed);
        hands[0].trigger = 0.0;
        hands[1].trigger = 0.0;
        frame(&mut p, &mut ptr, &hands, &mut typed);
        assert_eq!(typed, vec!['A', 'B']);
    }

    #[test]
    fn a_ray_off_the_panels_ends_on_the_screen() {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].aim = Some((Vec3::ZERO, Quat::from_rotation_y(std::f32::consts::PI)));
        ptr.route(&mut [&mut p], &hands, 0.016);
        let end = |ptr: &Pointer| {
            let c = ptr.quads(Vec3::Y, true)[0].corners;
            ((c[2] + c[3]) / 2.0).length()
        };
        assert!((end(&ptr) - 2.0).abs() < 1e-4, "{}", end(&ptr));
        ptr.screen_reach[1] = Some(4.5);
        assert!((end(&ptr) - 4.5).abs() < 1e-4, "{}", end(&ptr));
    }

    #[test]
    fn a_grip_takes_hold_and_its_thumbstick_scrolls_nothing() {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].aim = Some((Vec3::ZERO, Quat::IDENTITY));
        hands[1].stick = Vec2::new(0.0, 1.0);
        let wheeled = |p: &mut Panel| {
            let any = p
                .events
                .iter()
                .any(|e| matches!(e, Event::MouseWheel { .. }));
            p.events.clear();
            any
        };
        ptr.route(&mut [&mut p], &hands, 0.016);
        assert!(wheeled(&mut p), "the stick scrolls what it points at");
        hands[1].squeeze = 1.0;
        let r = ptr.route(&mut [&mut p], &hands, 0.016);
        assert_eq!(r.grab, Some((0, 1)));
        assert!(!wheeled(&mut p), "held, it pushes the panel instead");

        // Squeezed pointing at no panel: the screen's to take.
        hands[1].squeeze = 0.0;
        ptr.route(&mut [&mut p], &hands, 0.016);
        hands[1].aim = Some((Vec3::ZERO, Quat::from_rotation_y(std::f32::consts::PI)));
        hands[1].squeeze = 1.0;
        let r = ptr.route(&mut [&mut p], &hands, 0.016);
        assert_eq!((r.grab, r.grip_outside), (None, Some(1)));
    }

    #[test]
    fn a_display_only_panel_stops_the_ray_and_takes_a_grip_and_nothing_else() {
        let mut p = panel_in_front();
        p.display_only = true;
        let mut ptr = Pointer {
            rays_shown: true,
            ..Default::default()
        };
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].aim = Some((Vec3::ZERO, Quat::IDENTITY));
        hands[1].stick = Vec2::new(0.0, 1.0);
        let r = ptr.route(&mut [&mut p], &hands, 0.016);
        assert!(ptr.aims[1].unwrap().hit.is_some(), "the ray stops on it");
        assert!(p.hovered, "with its dot");
        assert!(!r.over_ui, "the stick still seeks");
        assert_eq!(ptr.hovered(), None, "nothing to page");
        assert!(
            !p.events
                .iter()
                .any(|e| matches!(e, Event::MouseWheel { .. }))
        );

        hands[1].trigger = 0.9;
        let r = ptr.route(&mut [&mut p], &hands, 0.016);
        assert!(r.click_outside, "the controls still come back");
        assert_eq!(r.pressed, None);
        assert_eq!(ptr.pressed(), None);
        hands[1].trigger = 0.1;
        ptr.route(&mut [&mut p], &hands, 0.016);
        assert!(
            !p.events
                .iter()
                .any(|e| matches!(e, Event::PointerButton { .. }))
        );

        hands[1].squeeze = 1.0;
        let r = ptr.route(&mut [&mut p], &hands, 0.016);
        assert_eq!(r.grab, Some((0, 1)));
    }

    #[test]
    fn with_the_rays_hidden_a_display_only_panel_shows_no_dot_but_a_grip_still_takes_it() {
        let mut p = panel_in_front();
        p.display_only = true;
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].aim = Some((Vec3::ZERO, Quat::IDENTITY));
        ptr.route(&mut [&mut p], &hands, 0.016);
        assert!(!p.hovered);
        assert!(
            p.events.is_empty(),
            "no repaint for every frame it's aimed at"
        );
        hands[1].squeeze = 1.0;
        let r = ptr.route(&mut [&mut p], &hands, 0.016);
        assert_eq!(r.grab, Some((0, 1)));
    }

    #[test]
    fn rays_pass_through_the_part_of_a_panel_that_doesnt_show() {
        let mut p = panel_in_front();
        let pts = p.points();
        assert!(p.hit(Vec3::ZERO, Vec3::NEG_Z).is_some());
        p.solid = Some(egui::Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(pts.x, pts.y / 4.0),
        ));
        assert!(
            p.hit(Vec3::ZERO, Vec3::NEG_Z).is_none(),
            "the middle is empty"
        );
        let up = Vec3::new(0.0, p.size.y * 0.4, -p.pose.w_axis.truncate().length());
        assert!(p.hit(Vec3::ZERO, up.normalize()).is_some(), "the top shows");
    }

    #[test]
    fn clicking_empty_space_is_reported() {
        let mut p = panel_in_front();
        let mut ptr = Pointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[0].aim = Some((Vec3::ZERO, Quat::from_rotation_y(std::f32::consts::PI)));
        hands[0].trigger = 1.0;
        let r = ptr.route(&mut [&mut p], &hands, 0.016);
        assert!(r.click_outside && !r.over_ui);
        assert_eq!(ptr.active, 0);
    }

    #[test]
    fn turned_panels_follow_the_picture() {
        let head = Vec3::new(0.0, 1.6, 0.0);
        let anchor = anchor_from_head(head, Quat::from_rotation_y(0.4));
        let anchor_rot = anchor.to_scale_rotation_translation().1;
        let (yaw, pitch) = (35.0_f32, -20.0_f32);
        // Where the renderer shows the picture's centre: rays are turned by
        // the inverse of the anchor's rotation, then of the picture's
        // (fp-render params.rs).
        let picture = (Mat4::from_quat(anchor_rot)
            * Mat4::from_euler(
                glam::EulerRot::YXZ,
                yaw.to_radians(),
                pitch.to_radians(),
                0.0,
            ))
        .transform_vector3(Vec3::NEG_Z);
        let turned = turned_with_picture(anchor, yaw, pitch);
        let ahead =
            (place(turned, 0.0, 1.0, 0.0, 0.0).transform_point3(Vec3::ZERO) - head).normalize();
        assert!(ahead.distance(picture) < 1e-4, "{ahead} vs {picture}");
        assert!(ahead.y < -0.3, "negative pitch moves it down");
        // The bar's spot below the view stays below it, at the same distance.
        let bar = place(turned, 0.0, 1.05, -0.32, 22.0).transform_point3(Vec3::ZERO);
        let rest = place(anchor, 0.0, 1.05, -0.32, 22.0).transform_point3(Vec3::ZERO);
        assert!(((bar - head).length() - (rest - head).length()).abs() < 1e-4);
        assert!((bar - head).dot(picture) > 0.9 * (bar - head).length());
        // No roll: the panel's right edge stays level.
        let right = turned.transform_vector3(Vec3::X);
        assert!(right.y.abs() < 1e-5, "{right}");
        assert_eq!(turned_with_picture(anchor, 0.0, 0.0), anchor);
    }

    #[test]
    fn placement_faces_the_viewer() {
        let anchor = anchor_from_head(
            Vec3::new(0.0, 1.6, 0.0),
            Quat::from_rotation_y(0.3) * Quat::from_rotation_x(0.4),
        );
        let m = place(anchor, 0.0, 2.0, 0.0, 0.0);
        let centre = m.transform_point3(Vec3::ZERO);
        assert!((centre.y - 1.6).abs() < 1e-4, "pitch ignored for placement");
        assert!(((centre - Vec3::new(0.0, 1.6, 0.0)).length() - 2.0).abs() < 1e-4);
        let normal = m.transform_vector3(Vec3::Z);
        assert!(
            normal.dot(Vec3::new(0.0, 1.6, 0.0) - centre) > 0.0,
            "faces the viewer"
        );
        let low = place(anchor, 0.0, 1.0, -0.5, 30.0);
        assert!(
            low.transform_vector3(Vec3::Z).y > 0.3,
            "tilted panels face up"
        );
        let left = place(anchor, 30.0, 1.0, 0.0, 0.0).transform_point3(Vec3::ZERO);
        let fwd = anchor.transform_vector3(Vec3::NEG_Z);
        let right = anchor.transform_vector3(Vec3::X);
        assert!(
            left.dot(fwd) > 0.0 && (left - Vec3::new(0.0, 1.6, 0.0)).dot(right) < 0.0,
            "positive yaw is to the left"
        );
    }

    #[test]
    fn a_scaled_panel_still_fills_its_texture() {
        let pass = |p: &mut Panel| {
            let input = p.input(0.0);
            let (mut size, mut ppp) = (egui::Vec2::ZERO, 0.0);
            let _ = p.ctx.run(input, |ctx| {
                size = ctx.screen_rect().size();
                ppp = ctx.pixels_per_point();
            });
            (size, ppp)
        };
        let mut p = Panel::new([1000, 600], Vec2::new(1.0, 0.6), 1.25);
        // egui lays out its very first pass at a size of its own; a panel
        // has been painted a few times before its scale can change.
        pass(&mut p);
        pass(&mut p);
        for scale in [1.4, 0.8, 1.0, 1.4] {
            p.set_scale(scale);
            let (size, ppp) = pass(&mut p);
            assert!((ppp - 1.25 * scale).abs() < 1e-5, "{scale}: ppp {ppp}");
            assert!((size.x * ppp - 1000.0).abs() < 0.5, "{scale}: {size:?}");
            assert!((size.y * ppp - 600.0).abs() < 0.5, "{scale}: {size:?}");
        }
    }

    #[test]
    fn recentering_faces_where_you_look_without_rolling() {
        let head = Vec3::new(0.2, 1.1, -0.3);
        // Turned 30° left, looking 40° up, head tilted on its side.
        let look = Quat::from_euler(
            glam::EulerRot::YXZ,
            30f32.to_radians(),
            40f32.to_radians(),
            0.0,
        );
        let rolled = look * Quat::from_rotation_z(70f32.to_radians());
        let a = anchor_facing(head, rolled);
        let ahead = a.transform_vector3(Vec3::NEG_Z);
        assert!((ahead - look * Vec3::NEG_Z).length() < 1e-5, "{ahead}");
        assert!(a.transform_vector3(Vec3::X).y.abs() < 1e-5, "no roll");
        assert_eq!(a.w_axis.truncate(), head);
        // A panel placed from it sits where you look, facing you.
        let m = place(a, 0.0, 2.0, 0.0, 0.0);
        let centre = m.transform_point3(Vec3::ZERO);
        assert!(((centre - head).normalize() - look * Vec3::NEG_Z).length() < 1e-5);
    }

    /// Where the control bar and the adjust panel beside it go, as the app
    /// places them (`place_panels`): (bar, adjust panel).
    fn player(anchor: Mat4, flat: bool, picture: [f32; 2], bar: [f32; 2]) -> (Mat4, Mat4) {
        let from = player_frame(anchor, flat, picture, bar);
        (
            place(from, 0.0, 1.05, -0.32, 22.0),
            place_around(from, -52.0, 0.0, 1.15, 0.0),
        )
    }

    fn centre(m: Mat4) -> Vec3 {
        m.transform_point3(Vec3::ZERO)
    }

    #[test]
    fn a_vr_pictures_yaw_and_pitch_leave_the_controls_where_they_are() {
        let anchor = anchor_from_head(Vec3::new(0.0, 1.2, 0.0), Quat::IDENTITY);
        let still = player(anchor, false, [0.0, 0.0], [0.0, 0.0]);
        let turned = player(anchor, false, [40.0, -25.0], [0.0, 0.0]);
        assert!(
            centre(still.0).distance(centre(turned.0)) < 1e-5,
            "bar moved"
        );
        assert!(
            centre(still.1).distance(centre(turned.1)) < 1e-5,
            "adjust panel moved"
        );
    }

    #[test]
    fn the_controls_go_with_a_flat_screen_and_the_adjust_panel_with_the_bar() {
        let anchor = anchor_from_head(Vec3::new(0.0, 1.2, 0.0), Quat::IDENTITY);
        let (bar, adjust) = player(anchor, true, [0.0, 0.0], [0.0, 0.0]);
        // The screen turned 30° left: the bar and adjust panel turn 30°
        // about the viewer with it.
        let (bar2, adjust2) = player(anchor, true, [30.0, 0.0], [0.0, 0.0]);
        let turn = Quat::from_rotation_y(30f32.to_radians());
        let eye = anchor.w_axis.truncate();
        let about_eye = |p: Vec3| eye + turn * (p - eye);
        assert!(about_eye(centre(bar)).distance(centre(bar2)) < 1e-4);
        assert!(about_eye(centre(adjust)).distance(centre(adjust2)) < 1e-4);
        // The bar moved on its own: the adjust panel goes along, the screen
        // (placed from the picture, not the bar) doesn't.
        let (bar3, adjust3) = player(anchor, true, [0.0, 0.0], [-20.0, 0.0]);
        let moved = Quat::from_rotation_y(-20f32.to_radians());
        assert!((eye + moved * (centre(bar) - eye)).distance(centre(bar3)) < 1e-4);
        assert!((eye + moved * (centre(adjust) - eye)).distance(centre(adjust3)) < 1e-4);
    }

    #[test]
    fn a_flat_screen_and_the_adjust_panel_start_upright_at_eye_height() {
        let eye = Vec3::new(0.0, 1.2, 0.0);
        // Recentered with a glance a little down.
        let glance = Quat::from_rotation_x(-8f32.to_radians());
        let anchor = anchor_facing(eye, glance);
        let screen = place(turned_with_picture(anchor, 0.0, 0.0), 0.0, 3.0, 0.0, 0.0);
        assert!(
            (centre(screen).y - eye.y).abs() < 1e-4,
            "screen not at eye height"
        );
        assert!(
            screen.transform_vector3(Vec3::Y).abs_diff_eq(Vec3::Y, 1e-5),
            "screen tilted"
        );
        let (_, adjust) = player(anchor, true, [0.0, 0.0], [0.0, 0.0]);
        assert!(
            adjust.transform_vector3(Vec3::Y).abs_diff_eq(Vec3::Y, 1e-5),
            "adjust tilted"
        );
    }

    #[test]
    fn the_browse_panel_starts_upright_a_little_below_where_you_face() {
        let eye = Vec3::new(0.0, 1.2, 0.0);
        let anchor = anchor_from_head(eye, Quat::IDENTITY);
        let panel = place_below(anchor, 0.0, 0.0, 1.5, 7.0);
        assert!(
            panel.transform_vector3(Vec3::Y).abs_diff_eq(Vec3::Y, 1e-5),
            "browse panel tilted"
        );
        let down = 7f32.to_radians();
        let expected = eye + Vec3::new(0.0, -down.sin(), -down.cos()) * 1.5;
        assert!(centre(panel).distance(expected) < 1e-4);
        // Moved up and aside, it still faces you.
        let moved = place_below(anchor, 30.0, 20.0, 1.5, 7.0);
        assert!(moved.transform_vector3(Vec3::Z).dot(eye - centre(moved)) > 0.0);
    }

    #[test]
    fn a_recenter_glancing_a_little_up_or_down_levels_out() {
        let head = Vec3::new(0.0, 1.2, 0.0);
        for deg in [-15.0_f32, -5.0, 10.0, 19.0] {
            let a = anchor_facing(head, Quat::from_rotation_x(deg.to_radians()));
            let ahead = a.transform_vector3(Vec3::NEG_Z);
            assert!(ahead.y.abs() < 1e-5, "{deg}° not levelled: {ahead}");
        }
        // Lying back looks further up: that is kept.
        let a = anchor_facing(head, Quat::from_rotation_x(60f32.to_radians()));
        assert!(a.transform_vector3(Vec3::NEG_Z).y > 0.8);
    }

    #[test]
    fn a_recenter_lying_flat_is_the_right_way_up_and_keeps_your_front() {
        let head = Vec3::new(0.0, 0.6, 0.0);
        // Turned 30° left, looking nearly straight up and past it, the head
        // leaning a little to either side.
        for deg in [75.0_f32, 89.0, 90.0, 91.0, 105.0] {
            for lean in [-5.0_f32, 0.0, 5.0] {
                let rot = Quat::from_rotation_y(30f32.to_radians())
                    * Quat::from_rotation_z(lean.to_radians())
                    * Quat::from_rotation_x(deg.to_radians());
                let a = anchor_facing(head, rot);
                for axis in [Vec3::NEG_Z, Vec3::Y] {
                    let off = a.transform_vector3(axis).angle_between(rot * axis);
                    assert!(off < 1e-2, "{deg}°, {lean}°: {axis} is {off} off");
                }
                // The room stays where your feet point, not behind you.
                let front = heading(rot).to_degrees();
                assert!((front - 30.0).abs() < 1.0, "{deg}°, {lean}°: {front}°");
                // Set again from itself, as each frame of a 180° video does.
                let again = anchor_facing(head, a.to_scale_rotation_translation().1);
                assert!(again.abs_diff_eq(a, 1e-4), "{deg}°, {lean}°: moved");
            }
        }
    }

    #[test]
    fn a_growing_panel_keeps_its_layout_and_grows() {
        let mut p = Panel::new([1500, 600], Vec2::new(1.0, 0.4), 1.5).growing();
        let points = p.points();
        p.set_scale(1.5);
        assert_eq!(p.points(), points, "same layout");
        assert_eq!(p.size, Vec2::new(1.5, 0.6));
        p.set_scale(1.0);
        assert_eq!(p.size, p.base_size());
    }

    #[test]
    fn follow_keeps_the_anchor_in_front_of_the_head() {
        let anchor = anchor_from_head(Vec3::new(0.0, 1.6, 0.0), Quat::IDENTITY);
        // Turned, lying back a little and on your side, and moved.
        let head = (
            Vec3::new(0.4, 1.0, -0.2),
            Quat::from_euler(glam::EulerRot::YXZ, 1.2, 0.5, 1.5),
        );
        let dt = 1.0 / 90.0;
        // It trails a little after one frame...
        let a = follow(anchor, head, dt);
        let (_, rot, pos) = a.to_scale_rotation_translation();
        assert!(rot.angle_between(Quat::IDENTITY) > 0.01);
        assert!(rot.angle_between(head.1) > 0.5);
        assert!(pos.distance(head.0) > 0.3);
        // ...and has caught up within a second.
        let a = (0..90).fold(anchor, |a, _| follow(a, head, dt));
        let (_, rot, pos) = a.to_scale_rotation_translation();
        assert!(rot.angle_between(head.1) < 0.01, "{rot}");
        assert!(pos.distance(head.0) < 0.01, "{pos}");
    }
}
