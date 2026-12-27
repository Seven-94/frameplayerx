//! The panels that float in the room: their sizes, what sits on or beside
//! another, and which is drawn over which.

use super::perf_overlay;
use crate::input::hands_free;
use crate::settings::UI_SCALES;
use crate::ui;
use crate::world::Panel;
use fp_render::Renderer;
use glam::{Mat4, Quat, Vec2, Vec3};
use std::ops::{Index, IndexMut};
use std::time::Duration;

pub(super) const MAIN: usize = 0;
pub(super) const BAR: usize = 1;
pub(super) const ADJUST: usize = 2;
pub(super) const KEYBOARD: usize = 3;
/// The audio and subtitles picker, above the control bar.
pub(super) const TRACKS: usize = 4;
/// Show controls, below the picture while the control bar is hidden: with
/// hands-free navigation there is no trigger to bring the bar back.
pub(super) const WAKE: usize = 5;
/// How far down it is: about where the bar starts, and clear of what you
/// watch, as a default screen's bottom edge is about 23° down and a cinema's
/// screen may stand well above you.
pub(super) const WAKE_DOWN_DEG: f32 = 36.0;
/// Metres away.
pub(super) const WAKE_DISTANCE: f32 = 1.05;
/// Show controls shows only while the head points this close to it, so it is
/// out of sight while you watch.
pub(super) const WAKE_REVEAL_DEG: f32 = 10.0;
/// Its panel, mostly clear, reaches as far as that at the smallest interface
/// size too: wherever the key shows, so does the dot to bring onto it.
const WAKE_PX: [u32; 2] = [560, 560];
/// A toast over the video, above where the control bar sits. Nothing to point
/// at, so the rays pass through it and don't show for it.
pub(super) const TOAST: usize = 6;
/// The time of day and when the video ends, above the control bar's left end
/// and shown with it. Nothing to point at, like the toast.
pub(super) const CLOCK: usize = 7;
/// The clock pill's widest, in points.
const CLOCK_PTS: f32 = 440.0;
/// Skip intro, Skip credits or Up next, above the control bar's right end
/// while the server's markers offer one, with the bar shown or not.
pub(super) const SKIP: usize = 8;
/// The control bar's body in pixels.
const BAR_PX: [u32; 2] = [1400, 268];
/// Metres per pixel of the control bar and of the picker on it.
const BAR_M_PER_PX: f32 = 1.2 / 1400.0;
/// The audio and subtitles picker's body in pixels: as wide as what the
/// control bar holds (inside its margins, of points 1.25 pixels each), so
/// that the picker can reach from end to end of it.
const PICKER_PX: [u32; 2] = [BAR_PX[0] - 2 * ui::player::BAR_MARGIN as u32 * 5 / 4, 560];
/// The performance overlay's quad layer (the panels' are their indices).
const PERF_LAYER: u64 = 9;
/// The panels with a strip of keys beside them that scroll their lists
/// hands-free.
const SCROLLED: [usize; 3] = [MAIN, ADJUST, TRACKS];
/// The strips' first quad layer.
const SCROLL_LAYER: u64 = PERF_LAYER + 1;
/// How much nearer (metres) a panel drawn under another must get before it
/// is drawn over it instead (see [`back_to_front`]).
const LAYER_ORDER_SLACK: f32 = 0.1;
/// A scroll strip's width in points: two keys and the room round them (see
/// `ui::widgets::scroll_strip`).
const SCROLL_STRIP_PTS: f32 = 120.0;
/// The performance overlay's place when routing input: after the panels that
/// take it, which the toast doesn't.
pub(super) const PERF: usize = TOAST;

/// The panels, by their index ([`MAIN`] and on), and those that go with them.
pub(super) struct Panels {
    all: [Panel; 9],
    /// The keys beside each of [`SCROLLED`], in that order.
    strips: [Panel; 3],
    /// The performance overlay's.
    pub(super) perf: Panel,
    /// Their quad layers last frame, back to front.
    order: Vec<u64>,
}

impl Index<usize> for Panels {
    type Output = Panel;
    fn index(&self, i: usize) -> &Panel {
        &self.all[i]
    }
}

impl IndexMut<usize> for Panels {
    fn index_mut(&mut self, i: usize) -> &mut Panel {
        &mut self.all[i]
    }
}

impl Panels {
    pub(super) fn new() -> Self {
        let mut all = [
            floating_panel([1600, 1000], 1.8, 1.25),
            growing_panel(BAR_PX, BAR_PX[0] as f32 * BAR_M_PER_PX, 1.25),
            floating_panel([900, 1020], 0.75, 1.25),
            growing_panel([1200, 540], 1.0, 1.25),
            // As fine as the bar it sits on, and growing with it.
            growing_panel(PICKER_PX, PICKER_PX[0] as f32 * BAR_M_PER_PX, 1.25),
            // As fine as the bar it stands in for.
            growing_panel(WAKE_PX, WAKE_PX[0] as f32 * BAR_M_PER_PX, 1.25),
            growing_panel([1100, 90], 1100.0 * BAR_M_PER_PX, 1.25),
            clock_panel(),
            growing_panel([760, 240], 760.0 * BAR_M_PER_PX, 1.25),
        ];
        all[BAR].refresh = Some(Duration::from_millis(250));
        all[ADJUST].refresh = Some(Duration::from_millis(1000));
        all[TRACKS].refresh = Some(Duration::from_millis(1000));
        all[TOAST].refresh = Some(Duration::from_millis(100));
        all[CLOCK].refresh = Some(Duration::from_millis(1000));
        all[MAIN].refresh = Some(Duration::from_millis(1000));
        Self {
            strips: SCROLLED.map(|owner| scroll_strip_panel(&all[owner])),
            all,
            perf: perf_overlay::panel(),
            order: Vec::new(),
        }
    }

    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = &mut Panel> {
        self.all.iter_mut()
    }

    /// The scroll strips and the performance overlay too.
    pub(super) fn every(&mut self) -> impl Iterator<Item = &mut Panel> {
        self.all
            .iter_mut()
            .chain([&mut self.perf])
            .chain(&mut self.strips)
    }

    /// The one the preview and tests call `name`.
    pub(super) fn named(&self, name: &str) -> Option<&Panel> {
        Some(match name {
            "main" => &self.all[MAIN],
            "bar" => &self.all[BAR],
            "adjust" => &self.all[ADJUST],
            "keyboard" => &self.all[KEYBOARD],
            "tracks" => &self.all[TRACKS],
            "wake" => &self.all[WAKE],
            "toast" => &self.all[TOAST],
            "clock" => &self.all[CLOCK],
            "skip" => &self.all[SKIP],
            "perf" => &self.perf,
            "scroll" => &self.strips[0],
            _ => return None,
        })
    }

    /// Paints them all again next frame, but the performance overlay, which
    /// changes only with its readings.
    pub(super) fn request_repaint(&mut self) {
        for p in self.all.iter_mut().chain(&mut self.strips) {
            p.request_repaint();
        }
    }

    /// One that the rays are drawn for is up. The toast and the performance
    /// overlay don't count: they stay up while you watch.
    pub(super) fn any_ui(&self) -> bool {
        self.all
            .iter()
            .enumerate()
            .any(|(i, p)| i != TOAST && p.visible)
    }

    /// What a pointer can land on, in the order of their indices: the
    /// panels up to the toast, which rays pass through as they do the clock,
    /// the performance overlay at [`PERF`], then the scroll strips and Skip.
    pub(super) fn pointable(&mut self) -> [&mut Panel; 11] {
        let [a, b, c, d, e, wake, _toast, _clock, skip] = &mut self.all;
        let [s0, s1, s2] = &mut self.strips;
        [a, b, c, d, e, wake, &mut self.perf, s0, s1, s2, skip]
    }

    /// Shows keys to scroll with beside the lists on show, if the `head`
    /// points.
    pub(super) fn show_strips(&mut self, head: bool) {
        for (strip, &owner) in self.strips.iter_mut().zip(&SCROLLED) {
            let owner = &self.all[owner];
            strip.visible = head && owner.visible && !hands_free::lists(&owner.ctx).is_empty();
        }
    }

    /// Puts the picker, the clock, Skip and the toast on the control bar.
    pub(super) fn place_on_bar(&mut self) {
        let all = &mut self.all;
        all[TRACKS].pose = above_bar(&all[BAR], &all[TRACKS]);
        all[CLOCK].pose = clock_pose(&all[BAR], &all[CLOCK]);
        let height = |all: &[Panel; 9], i: usize| all[i].visible.then_some(all[i].size.y);
        let picker = height(all, TRACKS);
        all[SKIP].pose = skip_pose(&all[BAR], picker, &all[SKIP]);
        // Above the picker and Skip, when they show.
        let above = [picker, height(all, SKIP)]
            .into_iter()
            .flatten()
            .reduce(|a, b| a + b);
        all[TOAST].pose = toast_pose(&all[BAR], above, &all[TOAST]);
    }

    /// Puts each scroll strip's left edge at its panel's body, which stops
    /// short of the panel's edge by the room for its shadow.
    pub(super) fn place_strips(&mut self) {
        for (strip, &owner) in self.strips.iter_mut().zip(&SCROLLED) {
            let owner = &self.all[owner];
            let metres_per_pt = owner.size.x / owner.points().x;
            let body = owner.size.x / 2.0 - ui::widgets::SHADOW_ROOM.right as f32 * metres_per_pt;
            let x = body + strip.size.x / 2.0;
            strip.pose = owner.pose * Mat4::from_translation(Vec3::new(x, 0.0, 0.0));
        }
    }

    /// Tells each, and the strip beside it, how many times its usual distance
    /// it is, by `factor` of its index.
    pub(super) fn set_distance_factors(&mut self, factor: impl Fn(usize) -> f32) {
        for (i, p) in self.all.iter_mut().enumerate() {
            p.set_distance_factor(factor(i));
        }
        for (strip, &owner) in self.strips.iter_mut().zip(&SCROLLED) {
            strip.set_distance_factor(factor(owner));
        }
    }

    /// Paints the scroll strips and scrolls by what is pressed on them. A
    /// strip's keys follow its panel's lists, so it paints after it, `painted`
    /// telling which did.
    pub(super) fn paint_strips(&mut self, renderer: &mut Renderer, time: f64, painted: [bool; 9]) {
        for (strip, &owner) in self.strips.iter_mut().zip(&SCROLLED) {
            if painted[owner] {
                strip.request_repaint();
            }
            if !strip.needs_paint() {
                continue;
            }
            let owner = &mut self.all[owner];
            let lists = hands_free::lists(&owner.ctx);
            let mut asked = None;
            let r = strip.paint(renderer, time, |ctx| {
                asked = ui::widgets::scroll_strip(ctx, &lists);
            });
            if let Err(e) = r {
                log::error!("painting a scroll strip: {e}");
            }
            if let Some((list, dir)) = asked {
                hands_free::scroll(&owner.ctx, list, dir);
                owner.request_repaint();
            }
        }
    }

    /// Those showing, back to front as seen from `eye`, with their quad
    /// layers.
    pub(super) fn back_to_front(&mut self, eye: Vec3) -> Vec<(u64, &Panel)> {
        let mut shown: Vec<(u64, &Panel)> = (0..)
            .zip(&self.all)
            .chain([(PERF_LAYER, &self.perf)])
            .chain((SCROLL_LAYER..).zip(&self.strips))
            .filter(|(_, p)| p.shown())
            .collect();
        let distance = |p: &Panel| (p.pose.w_axis.truncate() - eye).length();
        let keys = back_to_front(
            &self.order,
            shown.iter().map(|(key, p)| (*key, distance(p))).collect(),
        );
        shown.sort_by_key(|(key, _)| keys.iter().position(|k| k == key));
        self.order = keys;
        shown
    }
}

pub(super) fn panel(px: [u32; 2], width_m: f32, ppp: f32) -> Panel {
    let size = Vec2::new(width_m, width_m * px[1] as f32 / px[0] as f32);
    Panel::new(px, size, ppp)
}

/// A panel whose body is `px` pixels and `width_m` wide, floating with
/// room round it for its shadow (ui::widgets::SHADOW_ROOM) at the same
/// scale.
fn floating_panel(px: [u32; 2], width_m: f32, ppp: f32) -> Panel {
    let room = ui::widgets::SHADOW_ROOM;
    let extra = [
        ((room.left + room.right) as f32 * ppp).round() as u32,
        ((room.top + room.bottom) as f32 * ppp).round() as u32,
    ];
    let full = [px[0] + extra[0], px[1] + extra[1]];
    panel(full, width_m * full[0] as f32 / px[0] as f32, ppp)
}

/// A [`floating_panel`] with a fixed layout (the control bar, the
/// keyboard), which grows with Settings › Interface size: its texture is
/// fine enough for the largest size from the start.
fn growing_panel(px: [u32; 2], width_m: f32, ppp: f32) -> Panel {
    let s = *UI_SCALES.end();
    let px = px.map(|n| (n as f32 * s).round() as u32);
    floating_panel(px, width_m, ppp * s).growing()
}

/// The clock's panel, growing with the control bar at its scale: room round
/// the pill for its shadow, but below, where the bar is.
fn clock_panel() -> Panel {
    let room = ui::widgets::SHADOW_ROOM;
    let pts = [
        CLOCK_PTS + (room.left + room.right) as f32,
        room.top as f32 + ui::player::CLOCK_HEIGHT + ui::player::CLOCK_GAP,
    ];
    let ppp = 1.25 * *UI_SCALES.end();
    let px = pts.map(|n| (n * ppp).round() as u32);
    panel(px, pts[0] * 1.25 * BAR_M_PER_PX, ppp).growing()
}

/// The strip of scroll keys beside `owner`: as tall as it, with points the
/// same size, so each key sits level with its list. Wide enough for the
/// largest interface size, unless the owner grows instead.
fn scroll_strip_panel(owner: &Panel) -> Panel {
    let most = if owner.grows() { 1.0 } else { *UI_SCALES.end() };
    let width = (SCROLL_STRIP_PTS * owner.ppp * most).round() as u32;
    let metres_per_px = owner.base_size().x / owner.px[0] as f32;
    let strip = Panel::new(
        [width, owner.px[1]],
        Vec2::new(width as f32 * metres_per_px, owner.base_size().y),
        owner.ppp,
    );
    if owner.grows() {
        strip.growing()
    } else {
        strip
    }
}

/// The head (`head`, its position and turn) points within `deg` degrees of
/// the middle of `panel`.
pub(super) fn looks_near((pos, rot): (Vec3, Quat), panel: &Panel, deg: f32) -> bool {
    let to = (panel.pose.w_axis.truncate() - pos).normalize_or_zero();
    (rot * Vec3::NEG_Z).angle_between(to) < deg.to_radians()
}

/// Where the audio and subtitles picker goes: on the control bar's plane,
/// right on top of it, its right edge over the end of what the bar holds.
/// Its bottom edge meets the top of the bar's body, so neither panel covers
/// the other's controls.
fn above_bar(bar: &Panel, picker: &Panel) -> Mat4 {
    let room = ui::widgets::SHADOW_ROOM;
    // Metres per point of each.
    let b = bar.size.x / bar.points().x;
    let p = picker.size.x / picker.points().x;
    let top = bar.size.y / 2.0 - room.top as f32 * b;
    let right = bar.size.x / 2.0 - (room.right as f32 + ui::player::BAR_MARGIN as f32) * b;
    let x = right + room.right as f32 * p - picker.size.x / 2.0;
    let y = top + picker.size.y / 2.0;
    bar.pose * Mat4::from_translation(Vec3::new(x, y, 0.0))
}

/// Where the clock goes: on the control bar's plane, its bottom edge on the
/// top of the bar's body and its pill's left edge over the start of what the
/// bar holds.
fn clock_pose(bar: &Panel, clock: &Panel) -> Mat4 {
    let room = ui::widgets::SHADOW_ROOM;
    // Metres per point of each.
    let b = bar.size.x / bar.points().x;
    let c = clock.size.x / clock.points().x;
    let top = bar.size.y / 2.0 - room.top as f32 * b;
    let left = -bar.size.x / 2.0 + (room.left as f32 + ui::player::BAR_MARGIN as f32) * b;
    let x = left - room.left as f32 * c + clock.size.x / 2.0;
    let y = top + clock.size.y / 2.0;
    bar.pose * Mat4::from_translation(Vec3::new(x, y, 0.0))
}

/// Where Skip intro, Skip credits and Up next go: on the control bar's
/// plane, its bottom edge on the top of the bar's body, or `above` it by the
/// open audio and subtitles picker, and its card's right edge over the end
/// of what the bar holds.
fn skip_pose(bar: &Panel, above: Option<f32>, skip: &Panel) -> Mat4 {
    let room = ui::widgets::SHADOW_ROOM;
    // Metres per point of each.
    let b = bar.size.x / bar.points().x;
    let k = skip.size.x / skip.points().x;
    let top = bar.size.y / 2.0 - room.top as f32 * b + above.unwrap_or(0.0);
    let right = bar.size.x / 2.0 - (room.right as f32 + ui::player::BAR_MARGIN as f32) * b;
    let x = right + room.right as f32 * k - skip.size.x / 2.0;
    let y = top + skip.size.y / 2.0;
    bar.pose * Mat4::from_translation(Vec3::new(x, y, 0.0))
}

/// Centred above the control bar's body, and above the picker, `above` metres
/// tall, when it is open.
fn toast_pose(bar: &Panel, above: Option<f32>, toast: &Panel) -> Mat4 {
    let room = ui::widgets::SHADOW_ROOM.top as f32 * bar.size.x / bar.points().x;
    let y = bar.size.y / 2.0 - room + above.unwrap_or(0.0) + toast.size.y / 2.0;
    bar.pose * Mat4::from_translation(Vec3::new(0.0, y, 0.0))
}

/// Layer keys back to front, given each panel's distance from the eye: the
/// furthest first, so nearer panels cover further ones. Panels about as far
/// away keep `last`'s order, and one that has just appeared (a toast, the
/// keyboard) goes in among them by its distance. SteamVR shows a layer's
/// new picture a frame after its new place, so two trading places (the
/// library and the performance overlay, as the head moved) flashed one's
/// picture where the other is.
fn back_to_front(last: &[u64], mut far: Vec<(u64, f32)>) -> Vec<u64> {
    far.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut kept: Vec<(u64, f32)> = last
        .iter()
        .filter_map(|k| far.iter().find(|(key, _)| key == k).copied())
        .collect();
    let holds = kept.iter().enumerate().all(|(i, &(_, a))| {
        kept[i + 1..]
            .iter()
            .all(|&(_, b)| a + LAYER_ORDER_SLACK >= b)
    });
    if !holds {
        return far.into_iter().map(|(key, _)| key).collect();
    }
    for &(key, d) in far.iter().filter(|(key, _)| !last.contains(key)) {
        let at = kept.iter().position(|&(_, b)| b < d).unwrap_or(kept.len());
        kept.insert(at, (key, d));
    }
    kept.into_iter().map(|(key, _)| key).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{Pointer, place};

    #[test]
    fn the_dot_shows_wherever_show_controls_does() {
        let mut wake = Panels::new().all.into_iter().nth(WAKE).unwrap();
        wake.set_scale(*UI_SCALES.start());
        wake.pose = Mat4::from_translation(Vec3::new(0.0, 0.0, -WAKE_DISTANCE));
        wake.visible = true;
        for way in 0..16 {
            let way = Quat::from_rotation_z(way as f32 * std::f32::consts::TAU / 16.0);
            let tilt = Quat::from_rotation_x((WAKE_REVEAL_DEG - 0.1).to_radians());
            let head = (Vec3::ZERO, way * tilt);
            assert!(looks_near(head, &wake, WAKE_REVEAL_DEG));
            let hit = Pointer::default().route_head(&mut [&mut wake], head, true);
            assert!(hit.is_some(), "{way:?}");
        }
    }

    #[test]
    fn layers_go_furthest_first() {
        assert_eq!(back_to_front(&[], vec![(0, 1.0), (9, 1.5)]), [9, 0]);
    }

    #[test]
    fn layers_about_as_far_away_keep_their_order() {
        // The overlay now a little further than the library, as the head moved.
        assert_eq!(back_to_front(&[0, 9], vec![(0, 1.47), (9, 1.5)]), [0, 9]);
    }

    #[test]
    fn layers_trade_places_once_clearly_nearer() {
        assert_eq!(back_to_front(&[0, 9], vec![(0, 1.0), (9, 1.5)]), [9, 0]);
    }

    #[test]
    fn a_new_layer_goes_in_by_its_distance_and_the_rest_keep_their_order() {
        assert_eq!(
            back_to_front(&[0], vec![(0, 1.47), (9, 1.5), (3, 0.9)]),
            [9, 0, 3]
        );
        // A toast appearing doesn't swap the library and the overlay.
        assert_eq!(
            back_to_front(&[0, 9], vec![(0, 1.47), (9, 1.5), (5, 1.0)]),
            [0, 9, 5]
        );
    }

    #[test]
    fn a_toast_sits_above_the_bar_and_any_picker() {
        let mut bar = growing_panel(BAR_PX, BAR_PX[0] as f32 * BAR_M_PER_PX, 1.25);
        let mut toast = growing_panel([1100, 90], 1100.0 * BAR_M_PER_PX, 1.25);
        bar.pose = place(Mat4::IDENTITY, 0.0, 1.05, -0.32, 22.0);
        let height = |pose: Mat4| bar.pose.inverse().transform_point3(pose.w_axis.truncate());
        toast.pose = toast_pose(&bar, None, &toast);
        let alone = height(toast.pose);
        assert!(alone.x.abs() < 1e-5, "centred: {alone}");
        assert!(
            alone.y - toast.size.y / 2.0 > 0.0,
            "clear of the bar's middle"
        );
        let with_picker = height(toast_pose(&bar, Some(0.5), &toast));
        assert!((with_picker.y - alone.y - 0.5).abs() < 1e-5);
    }

    #[test]
    fn the_picker_sits_on_the_bar_without_covering_it() {
        for scale in [1.0, 1.4] {
            let mut bar = growing_panel(BAR_PX, BAR_PX[0] as f32 * BAR_M_PER_PX, 1.25);
            let mut picker = growing_panel([850, 560], 850.0 * BAR_M_PER_PX, 1.25);
            bar.set_scale(scale);
            picker.set_scale(scale);
            bar.pose = place(Mat4::IDENTITY, 0.0, 1.05, -0.32, 22.0);
            picker.pose = above_bar(&bar, &picker);
            let room = ui::widgets::SHADOW_ROOM;
            let pts = bar.points();
            let bar_top = bar.world_point(egui::pos2(pts.x / 2.0, room.top as f32));
            let picker_pts = picker.points();
            let picker_bottom = picker.world_point(egui::pos2(picker_pts.x / 2.0, picker_pts.y));
            // In the same plane, the picker's bottom edge on the bar's body's
            // top one, and its body's right end over the end of the bar's
            // content.
            let axis = |v: Vec3| bar.pose.transform_vector3(v);
            assert!(axis(Vec3::Z).abs_diff_eq(picker.pose.transform_vector3(Vec3::Z), 1e-5));
            assert!((bar_top - picker_bottom).dot(axis(Vec3::Z)).abs() < 1e-5);
            let gap = (picker_bottom - bar_top).dot(axis(Vec3::Y));
            assert!(gap.abs() < 1e-4, "{scale}: {gap}");
            let margin = room.right as f32 + ui::player::BAR_MARGIN as f32;
            let content_end = bar.world_point(egui::pos2(pts.x - margin, pts.y / 2.0));
            let body_end = picker.world_point(egui::pos2(
                picker_pts.x - room.right as f32,
                picker_pts.y / 2.0,
            ));
            let off = (content_end - body_end).dot(axis(Vec3::X));
            assert!(off.abs() < 1e-4, "{scale}: {off}");
        }
    }
}
