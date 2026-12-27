//! Where everything is in the room: which way is forward, where the panels
//! go from there, and where they were moved.

use super::panels::{WAKE_DISTANCE, WAKE_DOWN_DEG};
use super::{ADJUST, App, BAR, CLOCK, FrameInput, KEYBOARD, MAIN, PERF, SKIP, TOAST, TRACKS, WAKE};
use crate::input::controls::{GRIP, Steady, TILT, angles, pushed, rise, wrap};
use crate::playback::Playback;
use crate::settings::{
    ADJUST_BESIDE_DEG, BAR_DOWN_DEG, PERF_DISTANCE, PanelOffsets, straight_down,
};
use crate::world::{
    anchor_facing, anchor_from_head, follow, place, place_around, place_below, player_frame,
    screen_lift_deg, turned_with_picture,
};
use fp_core::format::Projection;
use fp_core::view::ViewSettings;
use fp_xr::Hand;
use glam::{Mat4, Quat, Vec2, Vec3};

/// How far below where you face the browse panel sits, degrees: what is in
/// front of you is a little below eye level (the panel's top bar, Quit
/// among it, is then about level with your eyes). It stands upright there,
/// like a flat screen, rather than tilting back towards your eyes.
const BELOW_DEG: f32 = 7.0;
/// How far the library panel, the adjust panel and the control bar sit,
/// before being pushed back or pulled in.
const LIBRARY_DISTANCE: f32 = 1.5;
const ADJUST_DISTANCE: f32 = 1.15;
const BAR_DISTANCE: f32 = 1.05;
/// How far a held panel can be pushed back or pulled in, as a share of its
/// usual distance: the library goes from 1 m to 3 m.
const FURTHER: std::ops::RangeInclusive<f32> = -1.0 / 3.0..=1.0;

/// Which way is forward, and where the panels were moved.
pub(super) struct Placement {
    pub(super) room: Room,
    /// The next frame makes forward where the head faces.
    pub(super) recenter: bool,
    /// Where the panels that move sit now (saved when let go).
    pub(super) offsets: PanelOffsets,
    drag: Option<PanelDrag>,
    /// Where the adjust panel was placed from when the trigger went down on
    /// it (see [`App::place_panels`]).
    adjust_hold: Option<Mat4>,
}

/// The room's frame of reference, once the headset has said where it is.
#[derive(Clone, Copy, Default)]
pub(super) struct Room {
    /// Forward, and where the eyes were.
    pub(super) anchor: Option<Mat4>,
    /// Where the aurora's floor is centred and which way its tiles run:
    /// where you stood and faced at the last recenter, level.
    pub(super) surroundings: Option<(Vec3, Quat)>,
}

/// A panel held by a grip: which panel and hand, and where the hand pointed
/// and the panel was (turn, tilt and height) when this way of moving it
/// began.
#[derive(Clone, Copy)]
struct PanelDrag {
    panel: usize,
    hand: usize,
    /// Tilting it to face you as it goes (grip and trigger) rather than
    /// moving it straight (the grip alone).
    tilts: bool,
    start: (f32, f32),
    from: [f32; 2],
    raised: f32,
    steady: Steady,
}

impl Placement {
    pub(super) fn new(offsets: PanelOffsets) -> Self {
        Self {
            room: Room::default(),
            recenter: true,
            offsets,
            drag: None,
            adjust_hold: None,
        }
    }

    /// Goes on in `room` as the profile before left it, if it was ever in
    /// one.
    pub(super) fn stay_in(&mut self, room: Room) {
        if room.anchor.is_some() {
            self.room = room;
            self.recenter = false;
        }
    }

    /// The hand that holds a panel.
    pub(super) fn held_by(&self) -> Option<usize> {
        self.drag.map(|d| d.hand)
    }
}

impl App {
    /// Forward becomes where the head faces, and the browse panel comes
    /// back in front, wherever it was moved. A flat screen comes back in
    /// front too (its yaw and pitch only place it; a 180°/360° picture keeps
    /// its turn), so the two line up. The adjust panel keeps its place
    /// beside the player.
    pub(super) fn recenter(&mut self) {
        self.placement.recenter = true;
        self.placement.drag = None;
        self.placement.offsets.main = [0.0, 0.0];
        self.placement.offsets.raised[0] = 0.0;
        self.settings.panel_offsets = self.placement.offsets;
        if let Some(p) = &mut self.playback
            && p.format.projection == Projection::Flat
            && (p.settings.yaw, p.settings.pitch) != (0.0, 0.0)
        {
            // Its place isn't kept with the video, so nothing is left to save.
            p.settings.yaw = 0.0;
            p.settings.pitch = 0.0;
        }
    }

    /// A flat screen, and the panels that move, back where they start,
    /// wherever they were moved. A 180°/360°
    /// picture's turn is the video's own adjustment and stays (its Reset
    /// puts that back).
    pub(super) fn reset_placement(&mut self) {
        self.placement.drag = None;
        self.placement.adjust_hold = None;
        self.placement.offsets = Default::default();
        self.settings.panel_offsets = self.placement.offsets;
        if let Some(p) = &mut self.playback
            && p.format.projection == Projection::Flat
        {
            // Its place isn't kept with the video, so nothing is left to save.
            p.settings.yaw = 0.0;
            p.settings.pitch = 0.0;
            // Moving it by hand sets its height and distance too, which are
            // kept with the video.
            let d = self.settings.default_view;
            let start = (d.screen_height, d.screen_distance);
            if (p.settings.screen_height, p.settings.screen_distance) != start {
                (p.settings.screen_height, p.settings.screen_distance) = start;
                p.settings_dirty = true;
            }
        }
    }

    /// The room's frame of reference for the panels and the video.
    pub(super) fn anchor(&mut self, input: &FrameInput) -> Mat4 {
        if let Some((pos, rot)) = input.head {
            if self.placement.recenter || self.placement.room.anchor.is_none() {
                // Level at start; a recenter faces where you look, and so
                // does the start when the head points, which reaches only
                // what is in front of it.
                let anchor = if self.placement.room.anchor.is_some() || self.settings.head_points()
                {
                    anchor_facing(pos, rot)
                } else {
                    anchor_from_head(pos, rot)
                };
                self.placement.room.anchor = Some(anchor);
                // The surroundings stay in the room from here, level, however
                // the anchor follows the head.
                let ahead = anchor.to_scale_rotation_translation().1 * Vec3::NEG_Z;
                let turn = (-ahead.x).atan2(-ahead.z);
                let turn = if ahead.x.hypot(ahead.z) > 1e-3 {
                    turn
                } else {
                    0.0
                };
                self.placement.room.surroundings = Some((pos, Quat::from_rotation_y(turn)));
                self.placement.recenter = false;
            } else if let Some(anchor) = self.placement.room.anchor
                && self.follows()
            {
                self.placement.room.anchor = Some(follow(anchor, (pos, rot), input.dt));
            }
        }
        let mut anchor = self.placement.room.anchor.unwrap_or(Mat4::IDENTITY);
        // A 180°/360° video is drawn from wherever the head is (it was
        // filmed from one spot), so it moves along when you lean; panels
        // fixed in the room then seem to slide against it. During such a
        // video the panels keep to the head's position (not its turning),
        // so they stay put relative to the picture. It never rolls, even
        // when following turned the anchor on its side.
        if let (Some((pos, _)), Some(p)) = (input.head, &self.playback)
            && p.format.projection != Projection::Flat
        {
            let (_, rot, _) = anchor.to_scale_rotation_translation();
            anchor = anchor_facing(pos, rot);
        }
        anchor
    }

    /// Whether the flat screen and panels follow the head: the setting is
    /// on, the video (if any) is flat (around a 180°/360° one you look
    /// about) and not in a cinema (a room trailing the head would swim), and
    /// no panel is being moved.
    fn follows(&self) -> bool {
        self.settings.follow
            && !self.scenery.cinema.showing
            && !self.settings.head_points()
            && self.placement.drag.is_none()
            && self
                .playback
                .as_ref()
                .is_none_or(|p| p.format.projection == Projection::Flat)
    }

    /// The picture: what its yaw and pitch turn (by dragging it, or the
    /// Position sliders). A flat screen, the control bar and a cinema are
    /// placed from it; a 180°/360° picture turns the same way. A flat
    /// screen starts upright, straight ahead at eye height. With `raised`,
    /// also turned up to the middle of a flat screen Height has raised: the
    /// subtitles go with the screen, the panels don't.
    pub(super) fn picture_anchor(&self, anchor: Mat4, raised: bool) -> Mat4 {
        match &self.playback {
            Some(p) => {
                let s = p.shown_settings(&self.settings.default_view);
                let lift = if raised {
                    self.screen_lift(anchor, p, &s)
                } else {
                    0.0
                };
                turned_with_picture(anchor, s.yaw, s.pitch + lift)
            }
            None => anchor,
        }
    }

    /// How many degrees a raised flat screen's middle has gone up (see
    /// [`screen_lift_deg`]); none in a cinema, whose room isn't raised.
    fn screen_lift(&self, anchor: Mat4, p: &Playback, s: &ViewSettings) -> f32 {
        if p.format.projection == Projection::Flat && !self.scenery.cinema.showing {
            let height = s.screen_height + self.floor_lift(anchor, s);
            screen_lift_deg(s.screen_distance, height, s.pitch)
        } else {
            0.0
        }
    }

    /// The player, which the control bar is placed from (see
    /// [`player_frame`]).
    /// It starts turned [`BAR_DOWN_DEG`] down, as if the bar had been moved
    /// there, and the adjust panel placed from it goes along.
    fn player_anchor(&self, anchor: Mat4) -> Mat4 {
        let [yaw, pitch] = self.placement.offsets.bar;
        self.player_turned(anchor, [yaw, pitch - BAR_DOWN_DEG], false)
    }

    /// [`player_frame`] for the playing video, then turned `bar`; `raised`
    /// as for [`App::picture_anchor`].
    fn player_turned(&self, anchor: Mat4, bar: [f32; 2], raised: bool) -> Mat4 {
        match &self.playback {
            Some(p) => {
                let s = p.shown_settings(&self.settings.default_view);
                let flat = p.format.projection == Projection::Flat;
                let lift = if raised {
                    self.screen_lift(anchor, p, &s)
                } else {
                    0.0
                };
                player_frame(anchor, flat, [s.yaw, s.pitch + lift], bar)
            }
            None => player_frame(anchor, false, [0.0; 2], bar),
        }
    }

    /// Where each panel goes: the control bar from the player (see
    /// `player_anchor`), the audio and subtitles picker on top of it, and
    /// the adjust panel at its own place beside the bar, upright, going
    /// wherever the bar goes.
    pub(super) fn place_panels(&mut self, anchor: Mat4, kb_target: Option<usize>) {
        let bar_anchor = self.player_anchor(anchor);
        // The adjust panel holds still while the trigger is held on it: its
        // yaw and pitch sliders move a flat screen, and with it the bar and
        // this panel, away from the pointer. It catches up when let go.
        let held = self.pointer.pressed() == Some(ADJUST);
        let adjust_anchor = match self.placement.adjust_hold.filter(|_| held) {
            Some(hold) => hold,
            None => {
                self.placement.adjust_hold = held.then_some(bar_anchor);
                bar_anchor
            }
        };
        let bar_k = self.nearer_or_further(BAR);
        let [main_up, adjust_up, bar_up, perf_up] = self.placement.offsets.raised;
        // To the right, clear of the control bar's end as it grows with the
        // interface size or comes closer.
        let half_angle = |w: f32, d: f32| (w / 2.0 / d).atan().to_degrees();
        let bar = &self.panels[BAR];
        let beside = -ADJUST_BESIDE_DEG
            - (half_angle(bar.size.x, BAR_DISTANCE * bar_k)
                - half_angle(bar.base_size().x, BAR_DISTANCE));
        let [my, mp] = self.placement.offsets.main;
        let [ay, ap] = self.placement.offsets.adjust;
        let main_k = self.nearer_or_further(MAIN);
        let main_d = LIBRARY_DISTANCE * main_k;
        self.panels[MAIN].pose = place_below(anchor, my, mp, main_d, BELOW_DEG)
            * Mat4::from_translation(Vec3::new(0.0, main_up * main_k, 0.0));
        // Pushed back or pulled in, it stays as far below where you look.
        let bar_drop = (bar_up - 0.32) * bar_k;
        self.panels[BAR].pose = place(bar_anchor, 0.0, BAR_DISTANCE * bar_k, bar_drop, 22.0);
        // It goes down with a lowered screen, which would otherwise cover it.
        self.panels[WAKE].pose = place_around(
            self.player_turned(anchor, [0.0; 2], true),
            0.0,
            -WAKE_DOWN_DEG,
            WAKE_DISTANCE,
            0.0,
        );
        self.panels.place_on_bar();
        let adjust_k = self.nearer_or_further(ADJUST);
        let adjust_d = ADJUST_DISTANCE * adjust_k;
        // Moved straight up or down, the bar takes it along too.
        let adjust_lift = adjust_up * adjust_k + bar_up * bar_k;
        self.panels[ADJUST].pose =
            place_around(adjust_anchor, beside + ay, ap, adjust_d, adjust_lift);
        // The keyboard sits below the panel it types into, turned with it, so
        // it is where that panel was moved to.
        let up_deg = |lift: f32, distance: f32| lift.atan2(distance).to_degrees();
        let (kb_from, [ky, kp]) = match kb_target {
            Some(ADJUST) => (
                adjust_anchor,
                [beside + ay, ap + up_deg(adjust_lift, adjust_d)],
            ),
            Some(_) => (
                anchor,
                [
                    my,
                    mp - BELOW_DEG + up_deg(main_up, panel_plane(MAIN, mp).0),
                ],
            ),
            None => (anchor, [0.0, 0.0]),
        };
        let kb_anchor = place_around(kb_from, ky, kp, 0.0, 0.0);
        let (keys_below, empty) = self.keyboard_strip(kb_target);
        self.panels[KEYBOARD].pose = if kb_target == Some(TRACKS) {
            let bar = &self.panels[BAR];
            let below = (bar.size.y + self.panels[KEYBOARD].size.y) / 2.0 - empty;
            bar.pose * Mat4::from_translation(Vec3::new(0.0, -below, 0.03))
        } else {
            // The keys stay put whether or not suggestions show over them.
            place(kb_anchor, 0.0, 0.95, -0.55, 35.0)
                * Mat4::from_translation(Vec3::new(0.0, keys_below, 0.0))
        };
        // From the same point as the library panel, so it stays in the room or
        // follows along with the menus.
        let start = perf_start_yaw(
            self.panels[MAIN].size.x,
            self.panels[BAR].size.x,
            self.panels.perf.size.x,
        );
        let [py, pp] = self.placement.offsets.perf;
        let perf_k = self.nearer_or_further(PERF);
        let perf_d = PERF_DISTANCE * perf_k;
        let perf_lift = perf_up - straight_down(PERF_DISTANCE);
        self.panels.perf.pose = place_around(anchor, start + py, pp, perf_d, perf_lift * perf_k);

        self.panels.place_strips();
        let (offsets, kb_on_bar) = (self.placement.offsets, kb_target == Some(TRACKS));
        self.panels
            .set_distance_factors(|i| panel_distance_factor(&offsets, i, kb_on_bar));
        self.panels
            .perf
            .set_distance_factor(self.nearer_or_further(PERF));
    }

    /// How many times its usual distance `panel` is, having been pushed back
    /// or pulled in (1 for one that can't be).
    fn nearer_or_further(&self, panel: usize) -> f32 {
        further_slot(panel).map_or(1.0, |i| 1.0 + self.placement.offsets.further[i])
    }

    /// What each panel is moved about: the adjust panel, which sits beside
    /// the control bar, about that, the bar about a flat screen, and the
    /// library panel and the performance overlay in the room.
    fn moved_about(&self, anchor: Mat4) -> impl Fn(usize) -> Quat + use<> {
        let rotation = |m: Mat4| m.to_scale_rotation_translation().1;
        let room = rotation(anchor);
        let beside_bar = rotation(self.player_anchor(anchor));
        let flat = self
            .playback
            .as_ref()
            .is_some_and(|p| p.format.projection == Projection::Flat);
        let under = if flat {
            rotation(self.picture_anchor(anchor, false))
        } else {
            room
        };
        move |panel| match panel {
            ADJUST => beside_bar,
            BAR => under,
            _ => room,
        }
    }

    /// The panel that moves when `panel` is taken hold of.
    fn moved_with(&self, panel: usize) -> Option<usize> {
        match panel {
            KEYBOARD => self
                .keyboard_target()
                .map(|t| if t == TRACKS { BAR } else { t }),
            MAIN | ADJUST | PERF => Some(panel),
            BAR | TRACKS if self.playback.is_some() => Some(BAR),
            _ => None,
        }
    }

    /// Squeezing a grip on the library panel, the control bar, the adjust
    /// panel or the performance overlay takes hold of it with that hand: it
    /// moves straight round the viewer and up or down, or with the trigger
    /// as well, tilts to face them as it goes, as the picture does (see
    /// `controls`). Where it is let go is saved: the bar's relative to a flat
    /// screen, the adjust panel's relative to the bar, so each goes along
    /// when what it is placed from moves. Squeezing one on the keyboard moves
    /// the panel it types into, and the keyboard with it; on the audio and
    /// subtitles picker, the bar it sits on.
    /// While one is held, that hand's thumbstick pushes it back or pulls it
    /// in, keeping its size, so it looks smaller further away.
    pub(super) fn move_panels(
        &mut self,
        grab: Option<(usize, usize)>,
        hands: &[Hand; 2],
        anchor: Mat4,
        dt: f32,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) {
        let frame_of = self.moved_about(anchor);
        let grab = grab.and_then(|(panel, hand)| Some((self.moved_with(panel)?, hand)));
        if let Some((panel, hand)) = grab
            && let Some((_, rot)) = hands[hand].aim
        {
            let start = angles(rot, frame_of(panel));
            self.placement.drag = Some(panel_drag(
                &self.placement.offsets,
                panel,
                hand,
                start,
                false,
                &hands[hand],
            ));
            buzz.push((hand, 0.3, 14));
        }
        let Some(mut d) = self.placement.drag else {
            return;
        };
        let h = &hands[d.hand];
        if !GRIP.lasts(h.squeeze) {
            self.placement.drag = None;
            self.settings.panel_offsets = self.placement.offsets;
            return;
        }
        let slot = further_slot(d.panel).unwrap_or(0);
        if let Some((_, rot)) = h.aim {
            let (y, p) = angles(rot, frame_of(d.panel));
            let tilts = TILT.holds(d.tilts, h.trigger);
            if tilts != d.tilts {
                // The other way of moving, from where it is now.
                d = panel_drag(&self.placement.offsets, d.panel, d.hand, (y, p), tilts, h);
            }
            let turn = Vec2::new(wrap(y - d.start.0), p - d.start.1);
            let hold = if d.tilts { h.trigger } else { h.squeeze };
            if let Some(turn) = d.steady.step(turn, hold, dt) {
                let [oy, op] = d.from;
                let yaw = wrap(oy + turn.x);
                if d.tilts {
                    *turn_of(&mut self.placement.offsets, d.panel) =
                        [yaw, (op + turn.y).clamp(-45.0, 45.0)];
                } else {
                    *turn_of(&mut self.placement.offsets, d.panel) = [yaw, op];
                    // Up the panel's face, keeping the spot taken under the
                    // pointer.
                    let (distance, normal) = panel_plane(d.panel, op);
                    let (from, to) = (d.start.1 - normal, d.start.1 + turn.y - normal);
                    self.placement.offsets.raised[slot] =
                        (d.raised + rise(distance, from, to)).clamp(-distance, distance);
                }
                self.activity.note();
            }
        }
        let f = &mut self.placement.offsets.further[slot];
        *f = (pushed(1.0 + *f, h.stick.y, dt) - 1.0).clamp(*FURTHER.start(), *FURTHER.end());
        self.placement.drag = Some(d);
    }

    /// Moves a panel dragged with Alt and the mouse's left button.
    pub(super) fn move_panel_with_mouse(
        &mut self,
        grab: Option<usize>,
        ray_rot: Quat,
        anchor: Mat4,
    ) {
        let frame_of = self.moved_about(anchor);
        let grab = grab.and_then(|panel| {
            let panel = self.moved_with(panel)?;
            Some((panel, *turn_of(&mut self.placement.offsets, panel)))
        });
        let (updated, ended) = self.aiming.mouse.update_panel_drag(grab, ray_rot, frame_of);
        if let Some((panel, to)) = updated {
            *turn_of(&mut self.placement.offsets, panel) = to;
            self.activity.note();
        } else if ended {
            self.settings.panel_offsets = self.placement.offsets;
        }
    }
}

/// Where `panel`'s push or pull is kept in the panel offsets; none for one
/// that can't be moved.
fn further_slot(panel: usize) -> Option<usize> {
    match panel {
        MAIN => Some(0),
        ADJUST => Some(1),
        BAR => Some(2),
        PERF => Some(3),
        _ => None,
    }
}

/// Where `panel`'s turn and tilt are kept.
fn turn_of(offsets: &mut PanelOffsets, panel: usize) -> &mut [f32; 2] {
    match panel {
        MAIN => &mut offsets.main,
        ADJUST => &mut offsets.adjust,
        PERF => &mut offsets.perf,
        _ => &mut offsets.bar,
    }
}

/// `panel` taken by `hand`'s grip while it points at `start`, tilting or
/// moving straight from where it is.
fn panel_drag(
    offsets: &PanelOffsets,
    panel: usize,
    hand: usize,
    start: (f32, f32),
    tilts: bool,
    h: &Hand,
) -> PanelDrag {
    let mut offsets = *offsets;
    PanelDrag {
        panel,
        hand,
        tilts,
        start,
        from: *turn_of(&mut offsets, panel),
        raised: further_slot(panel).map_or(0.0, |i| offsets.raised[i]),
        steady: Steady::start(if tilts { h.trigger } else { h.squeeze }),
    }
}

/// What `panel`, tilted `pitch` degrees, moves straight up and down along:
/// how far that is at its usual distance, and how far up (degrees) it
/// faces from.
fn panel_plane(panel: usize, pitch: f32) -> (f32, f32) {
    match panel {
        MAIN => (LIBRARY_DISTANCE * BELOW_DEG.to_radians().cos(), pitch),
        ADJUST => (ADJUST_DISTANCE, pitch),
        BAR => (BAR_DISTANCE, pitch - BAR_DOWN_DEG),
        _ => (PERF_DISTANCE, pitch),
    }
}

/// How many times its usual distance `panel` is, for how far a ray may
/// wander on it (see [`crate::world::Panel::set_distance_factor`]): what
/// sits on the control bar goes back or comes in with it.
fn panel_distance_factor(offsets: &PanelOffsets, panel: usize, kb_on_bar: bool) -> f32 {
    let slot = match panel {
        TRACKS | CLOCK | SKIP | TOAST => further_slot(BAR),
        KEYBOARD if kb_on_bar => further_slot(BAR),
        _ => further_slot(panel),
    };
    slot.map_or(1.0, |i| 1.0 + offsets.further[i])
}

/// Degrees left of forward where the performance overlay starts: just clear of
/// the library panel and the control bar, given their widths and its own.
fn perf_start_yaw(library: f32, bar: f32, perf: f32) -> f32 {
    let half = |width: f32, distance: f32| (width / 2.0 / distance).atan().to_degrees();
    half(library, LIBRARY_DISTANCE).max(half(bar, BAR_DISTANCE)) + 2.0 + half(perf, PERF_DISTANCE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::panels::Panels;
    use crate::settings::Settings;
    use crate::ui::Action;
    use fp_library::Library;

    #[test]
    fn recentering_brings_the_browse_panel_back_in_front_however_it_was_moved() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().expect("library"));
        app.placement.offsets.main = [20.0, 5.0];
        app.placement.offsets.raised[0] = 0.3;
        app.placement.offsets.further[0] = 0.5;
        app.recenter();
        assert_eq!(
            (app.placement.offsets.main, app.placement.offsets.raised[0]),
            ([0.0; 2], 0.0)
        );
        assert_eq!(
            app.placement.offsets.further[0], 0.5,
            "as far away as it was put"
        );
        assert_eq!(app.settings.panel_offsets, app.placement.offsets);
    }

    #[test]
    fn put_back_without_a_video_brings_the_browse_panel_back() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().expect("library"));
        app.placement.offsets.main = [20.0, 5.0];
        app.placement.offsets.further[0] = 0.5;
        app.placement.offsets.raised[0] = 0.3;
        app.settings.panel_offsets = app.placement.offsets;
        assert!(app.playback.is_none());
        app.apply(Action::ResetPlacement);
        assert_eq!(app.placement.offsets, Default::default());
        assert_eq!(app.settings.panel_offsets, Default::default());
    }

    #[test]
    fn a_held_panel_is_pushed_back_and_kept_in_reach() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().expect("library"));
        let distance = |app: &App| app.panels[MAIN].pose.w_axis.truncate().length();
        app.place_panels(Mat4::IDENTITY, None);
        assert!((distance(&app) - 1.5).abs() < 1e-3);
        app.placement.offsets.further[0] = 1.0;
        app.place_panels(Mat4::IDENTITY, None);
        assert!((distance(&app) - 3.0).abs() < 1e-3);
        // Pulled in while held, it stops at 1 m.
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].squeeze = 1.0;
        hands[1].stick = Vec2::new(0.0, -1.0);
        app.placement.drag = Some(panel_drag(
            &app.placement.offsets,
            MAIN,
            1,
            (0.0, 0.0),
            false,
            &hands[1],
        ));
        for _ in 0..30 {
            app.move_panels(None, &hands, Mat4::IDENTITY, 0.1, &mut Vec::new());
        }
        app.place_panels(Mat4::IDENTITY, None);
        assert!((distance(&app) - 1.0).abs() < 1e-3, "{}", distance(&app));
    }

    #[test]
    fn the_adjust_panel_keeps_its_place_beside_the_bar() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().expect("library"));
        let beside = |app: &mut App| {
            app.place_panels(Mat4::IDENTITY, None);
            app.panels[BAR].pose.inverse() * app.panels[ADJUST].pose
        };
        let lower = beside(&mut app);
        // As before the bar started lower: as if moved back up.
        app.placement.offsets.bar = [0.0, BAR_DOWN_DEG];
        assert!(beside(&mut app).abs_diff_eq(lower, 1e-4));
        // The bar moved straight, or turned aside, takes it along.
        app.placement.offsets.raised[2] = 0.1;
        assert!(beside(&mut app).abs_diff_eq(lower, 1e-4));
        app.placement.offsets.bar = [10.0, -5.0];
        assert!(beside(&mut app).abs_diff_eq(lower, 1e-4));
    }

    #[test]
    fn a_held_panel_moves_straight_or_with_the_trigger_tilts() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().expect("library"));
        let aimed = |pitch: f32| Some((Vec3::ZERO, Quat::from_rotation_x(pitch.to_radians())));
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].squeeze = 1.0;
        hands[1].aim = aimed(-7.0);
        let hold = |app: &mut App, hands: &[Hand; 2], grab| {
            app.move_panels(grab, hands, Mat4::IDENTITY, 0.1, &mut Vec::new());
            for _ in 0..30 {
                app.move_panels(None, hands, Mat4::IDENTITY, 0.1, &mut Vec::new());
            }
        };
        // The grip alone: 10° up the pointer, straight up, staying upright,
        // and the spot taken stays under it.
        hold(&mut app, &hands, Some((MAIN, 1)));
        hands[1].aim = aimed(3.0);
        hold(&mut app, &hands, None);
        let plane = LIBRARY_DISTANCE * BELOW_DEG.to_radians().cos();
        let up = app.placement.offsets.raised[0];
        let want = rise(plane, -7.0, 3.0);
        assert!((up - want).abs() < 1e-3, "{up} {want}");
        assert_eq!(app.placement.offsets.main[1], 0.0, "upright");
        // With the trigger, it tilts from there instead.
        hands[1].trigger = 1.0;
        hold(&mut app, &hands, None);
        hands[1].aim = aimed(13.0);
        hold(&mut app, &hands, None);
        assert!(
            (app.placement.offsets.main[1] - 10.0).abs() < 1e-2,
            "{:?}",
            app.placement.offsets.main
        );
        assert_eq!(app.placement.offsets.raised[0], up, "as high");
        // Let go, it stays.
        hands[1].squeeze = 0.0;
        hold(&mut app, &hands, None);
        assert!(app.placement.drag.is_none());
        assert_eq!(app.settings.panel_offsets, app.placement.offsets);
    }

    #[test]
    fn the_performance_overlay_starts_in_view_and_clear_of_the_other_panels() {
        let half = |width: f32, distance: f32| (width / 2.0 / distance).atan().to_degrees();
        for scale in [0.8, 1.0, 1.5] {
            let mut panels = Panels::new();
            for p in panels.every() {
                p.set_scale(scale);
            }
            let widths = [&panels[MAIN], &panels[BAR], &panels.perf].map(|p| p.size.x);
            let [library, bar, perf] = widths;
            let yaw = perf_start_yaw(library, bar, perf);
            let inner = yaw - half(perf, PERF_DISTANCE);
            assert!(inner > half(library, 1.5), "{scale}: {inner}");
            assert!(inner > half(bar, 1.05), "{scale}: {inner}");
            if scale == 1.0 {
                let outer = yaw + half(perf, PERF_DISTANCE);
                assert!(outer < 55.0, "{outer}° is beyond the edge of the view");
            }
        }
    }
}
