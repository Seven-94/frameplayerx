//! Each frame: where the panels go, painting them, and what the compositor
//! draws.

use super::*;
use crate::playback::skips::Offer;
use crate::playback::styled_subtitles::StyledSubtitles;
use fp_media::ass::Drawn;
use fp_media::audio::surround;
use fp_render::SubtitleOverlay;
use fp_render::{CinemaParams, CinemaRoom};

/// The cinema round a flat video: whether it showed last frame, and its
/// house lights.
pub(super) struct Cinema {
    showing: bool,
    lights: f32,
    /// How far the zoom control has pulled towards the next row, and when
    /// it last did.
    pub(super) row_pull: f32,
    pub(super) pulled_at: f64,
}

impl Default for Cinema {
    fn default() -> Self {
        Self {
            showing: false,
            lights: 1.0,
            row_pull: 0.0,
            pulled_at: f64::NEG_INFINITY,
        }
    }
}

/// How much zoom moves a row: half a second of the stick held fully over.
pub(super) const ROW_PULL: f32 = 0.4;

impl Cinema {
    /// The house lights `dt` seconds on (see [`lights_at`]).
    fn lights_at(&mut self, state: PlayerState, has_frame: bool, dt: f32, dim_secs: f32) -> f32 {
        self.lights = lights_at(self.lights, state, has_frame, dt, dim_secs);
        self.lights
    }
}

/// House lights at `lights` (0 down, 1 up) `dt` seconds on: going down over
/// `dim_secs` while a video plays, up when it stops, held while it buffers.
fn lights_at(lights: f32, state: PlayerState, has_frame: bool, dt: f32, dim_secs: f32) -> f32 {
    let dt = dt.max(0.0);
    match state {
        PlayerState::Playing if has_frame => (lights - dt / dim_secs).max(0.0),
        PlayerState::Playing | PlayerState::Buffering => lights,
        PlayerState::Paused | PlayerState::Ended | PlayerState::Failed => {
            (lights + dt / 0.7).min(1.0)
        }
    }
}

/// How opaque the black over your room is, dimmed by `dim` with the house
/// lights at `lights`. The eyes take half the light for far more than half
/// as bright, so the light goes down by the screen's gamma: at 0.5 the room
/// looks half as bright.
fn room_shade(dim: f32, lights: f32) -> f32 {
    let bright = 1.0 - dim.clamp(0.0, 1.0) * (1.0 - lights);
    1.0 - bright.powf(2.2)
}

impl App {
    /// Forward becomes where the head faces, and the browse panel comes
    /// back in front, wherever it was moved. A flat screen comes back in
    /// front too (its yaw and pitch only place it; a 180°/360° picture keeps
    /// its turn), so the two line up. The adjust panel keeps its place
    /// beside the player.
    pub(super) fn recenter(&mut self) {
        self.reanchor = true;
        self.panel_drag = None;
        self.offsets.main = [0.0, 0.0];
        self.offsets.raised[0] = 0.0;
        self.settings.panel_offsets = self.offsets;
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
        self.panel_drag = None;
        self.adjust_hold = None;
        self.offsets = Default::default();
        self.settings.panel_offsets = self.offsets;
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

    /// The visible panel with a text field in focus.
    pub(super) fn keyboard_target(&self) -> Option<usize> {
        [MAIN, ADJUST, TRACKS]
            .into_iter()
            .find(|&i| self.panels[i].visible && self.panels[i].wants_keyboard())
    }

    /// The floating keyboard shows under a text field being typed in, unless
    /// a keyboard with letter keys is connected to type with and Show
    /// keyboard, in its place, wasn't pressed.
    pub(super) fn floating_keyboard_wanted(&self) -> bool {
        self.keyboard_target().is_some() && (!self.ui.km_status.keyboard || self.ui.keyboard_anyway)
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
        use crate::input::controls::{GRIP, GRIP_HOLD, angles, pushed, rise, tilting, wrap};
        // The adjust panel sits beside the control bar, turned with the
        // picture; the library panel and the overlay are placed in the room.
        let room = anchor.to_scale_rotation_translation().1;
        let rotation = |m: Mat4| m.to_scale_rotation_translation().1;
        // Each is moved about what it is placed from: the adjust panel
        // about the control bar, the bar about a flat screen.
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
        let frame_of = move |panel: usize| match panel {
            ADJUST => beside_bar,
            BAR => under,
            _ => room,
        };
        let grab = grab.and_then(|(panel, hand)| match panel {
            KEYBOARD => self.keyboard_target().map(|t| {
                let panel = if t == TRACKS { BAR } else { t };
                (panel, hand)
            }),
            MAIN | ADJUST | PERF => Some((panel, hand)),
            BAR | TRACKS if self.playback.is_some() => Some((BAR, hand)),
            _ => None,
        });
        if let Some((panel, hand)) = grab
            && let Some((_, rot)) = hands[hand].aim
        {
            let start = angles(rot, frame_of(panel));
            self.panel_drag = Some(panel_drag(
                &self.offsets,
                panel,
                hand,
                start,
                false,
                &hands[hand],
            ));
            buzz.push((hand, 0.3, 14));
        }
        let Some(mut d) = self.panel_drag else {
            return;
        };
        let h = &hands[d.hand];
        if h.squeeze <= GRIP * GRIP_HOLD {
            self.panel_drag = None;
            self.settings.panel_offsets = self.offsets;
            return;
        }
        let slot = further_slot(d.panel).unwrap_or(0);
        if let Some((_, rot)) = h.aim {
            let (y, p) = angles(rot, frame_of(d.panel));
            let tilts = tilting(d.tilts, h.trigger);
            if tilts != d.tilts {
                // The other way of moving, from where it is now.
                d = panel_drag(&self.offsets, d.panel, d.hand, (y, p), tilts, h);
            }
            let turn = Vec2::new(wrap(y - d.start.0), p - d.start.1);
            let hold = if d.tilts { h.trigger } else { h.squeeze };
            if let Some(turn) = d.steady.step(turn, hold, dt) {
                let [oy, op] = d.from;
                let yaw = wrap(oy + turn.x);
                if d.tilts {
                    *turn_of(&mut self.offsets, d.panel) = [yaw, (op + turn.y).clamp(-45.0, 45.0)];
                } else {
                    *turn_of(&mut self.offsets, d.panel) = [yaw, op];
                    // Up the panel's face, keeping the spot taken under the
                    // pointer.
                    let (distance, normal) = panel_plane(d.panel, op);
                    let (from, to) = (d.start.1 - normal, d.start.1 + turn.y - normal);
                    self.offsets.raised[slot] =
                        (d.raised + rise(distance, from, to)).clamp(-distance, distance);
                }
                self.last_activity = Instant::now();
            }
        }
        let f = &mut self.offsets.further[slot];
        *f = (pushed(1.0 + *f, h.stick.y, dt) - 1.0).clamp(*FURTHER.start(), *FURTHER.end());
        self.panel_drag = Some(d);
    }

    /// A flat screen of its own as it is drawn: its pose and its shape (see
    /// [`Renderer::screen_shape`]), once a frame of it has been.
    fn screen_geometry(&self, anchor: Mat4) -> Option<(Mat4, Vec3)> {
        let p = self.playback.as_ref().filter(|_| self.screen_movable())?;
        let s = p.shown_settings(&self.settings.default_view);
        let height = s.screen_height + self.floor_lift(anchor, &s);
        let pose = flat_screen_pose(anchor, s.yaw, s.pitch, s.screen_distance, height);
        Some((pose, self.screen_shape?))
    }

    /// How far a flat screen's lowest edge is above the floor's clearance
    /// (see [`above_floor`]) while the aurora's floor shows round it,
    /// metres: below when negative.
    fn floor_room(&self, anchor: Mat4, s: &fp_core::view::ViewSettings) -> Option<f32> {
        let floor = self.floor_shown?;
        let shape = self.screen_shape?;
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
    pub(super) fn floor_lift(&self, anchor: Mat4, s: &fp_core::view::ViewSettings) -> f32 {
        self.floor_room(anchor, s)
            .map_or(0.0, |room| (-room).max(0.0))
    }

    /// [`App::floor_lift`] of the open video's screen as it shows now.
    pub(super) fn shown_floor_lift(&self) -> f32 {
        match (self.anchor, &self.playback) {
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
        use crate::input::controls::{GRIP, GRIP_HOLD, Steady, angles, pushed, wrap};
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
        if self.screen_resize.is_none()
            && let Some(i) = grip
            && let (Some(corner), Some((_, rot))) = (near(&hands[i]), hands[i].aim)
            && let Some(p) = &self.playback
        {
            self.screen_resize = Some(ScreenResize {
                hand: i,
                corner,
                start: angles(rot, room),
                from: p.settings.screen_width,
                steady: Steady::start(hands[i].squeeze),
            });
            buzz.push((i, 0.3, 14));
            grip = None;
        }
        let Some(mut r) = self.screen_resize else {
            // Shown only while nothing else is being moved, with a tick as
            // the laser comes onto a corner.
            let moving =
                self.panel_drag.is_some() || self.drag_start.is_some() || self.move_start.is_some();
            let active = self.pointer.active;
            let hover = (!moving && self.pointer.screen_reach[active].is_some())
                .then(|| geometry.zip(near(&hands[active])))
                .flatten();
            if let Some(((pose, shape), corner)) = hover {
                self.corner_cue = Some((pose, shape, corner, false));
                if self.corner_hover != Some(corner) {
                    buzz.push((active, 0.15, 8));
                }
            }
            self.corner_hover = hover.map(|(_, corner)| corner);
            return grip;
        };
        self.corner_hover = None;
        let h = &hands[r.hand];
        if h.squeeze <= GRIP * GRIP_HOLD || geometry.is_none() {
            self.screen_resize = None;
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
                    let half = self.screen_shape.map_or(0.0, |s| s.y / 2.0);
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
            self.corner_cue = Some((pose, shape, r.corner, true));
        }
        self.last_activity = Instant::now();
        self.screen_resize = Some(r);
        grip
    }

    pub fn frame(&mut self, renderer: &mut Renderer, mut input: FrameInput) -> FrameOutput {
        self.update();
        self.watch_headset(input.headset_off);
        self.screen_shape = renderer.screen_shape();
        if self.already_open && !input.unfocused {
            self.already_open = false;
            self.ui.long_toast(tr!("toast-already-open"));
            self.panels[MAIN].request_repaint();
        }
        if input.recentred {
            self.recenter();
            self.mouse.reseed_on_recenter();
            self.aim_steady.reset();
        }
        let reach = [0, 1].map(|i| self.pointer.reach(i));
        self.aim_steady.apply(&mut input.hands, reach, input.dt);
        // A tracked hand's grip is how far its fingers curl, as they do to
        // point: it doesn't grab.
        for hand in input.hands.iter_mut().filter(|h| h.tracked) {
            hand.squeeze = 0.0;
        }
        crate::input::controls::pull_triggers(&mut input.hands, &self.settings.controls);
        let mut km_events = Vec::new();
        if let Some(reader) = &mut self.evdev {
            km_events = reader.poll(!input.unfocused);
            let status = reader.status();
            if self.ui.km_status != status {
                self.ui.km_status = status;
                self.panels[MAIN].request_repaint();
            }
        }
        if !self.injected_km.is_empty() {
            let queued = std::mem::take(&mut self.injected_km);
            if !input.unfocused {
                km_events.extend(queued);
            }
        }
        let settings = &self.settings.keyboard_mouse;
        let hands_free = self.settings.hands_free;
        let status = &self.ui.km_status;
        let head_ui =
            hands_free || (settings.point_with_head && (status.keys || status.gamepad.is_some()));
        self.km_click = if self.ui.km_listening.is_some() {
            Default::default()
        } else {
            let typing = self.keyboard_target().is_some();
            // The press that brings the dot back from the mouse clicks
            // nothing: what it would land on wasn't being pointed at.
            if head_ui && !hands_free && self.mouse.give_up_dot(&km_events, typing) {
                self.head_pointer.take_over();
                self.km_controls.drop_click();
                Default::default()
            } else {
                self.km_controls.click(&km_events, settings, typing)
            }
        };
        self.mouse.click(self.km_click, &mut km_events);
        let mouse_frame = self.mouse.begin_frame(
            &input.hands,
            &km_events,
            self.settings.keyboard_mouse.pointer_speed,
            self.settings.keyboard_mouse.natural_scroll,
        );
        if head_ui != self.head_ui {
            self.head_ui = head_ui;
            for panel in &mut self.panels {
                hands_free::set_enabled(&panel.ctx, head_ui);
                panel.request_repaint();
            }
        }
        // Hands-free, nothing but time gives the dot back from the mouse.
        let mouse_points = mouse_frame.busy || (mouse_frame.active && !hands_free);
        let head = self.head_pointer.aim(
            input.head_aim.filter(|_| head_ui),
            &input.hands,
            self.pointer.pressed().is_some()
                || self.panel_drag.is_some()
                || self.mouse.is_dragging_panel()
                || mouse_points,
            input.dt,
        );
        // A click where a controller's dot is, or with none of the three
        // pointing, is a trigger pulled.
        if self.km_click.held && head.is_none() && !mouse_frame.active {
            input.hands[self.pointer.active].trigger = 1.0;
        }
        let anchor = self.anchor(&input);
        let eye = input.head.map(|h| h.0).unwrap_or(anchor.w_axis.truncate());
        self.update_visibility();
        let kb_target = self.keyboard_target();
        if kb_target.is_none() {
            self.ui.keyboard_anyway = false;
        }
        // With a keyboard connected, Show keyboard stands in its place.
        self.panels[KEYBOARD].visible = kb_target.is_some();
        self.place_panels(anchor, kb_target);
        self.panels[WAKE].visible = hands_free
            && self.playback.is_some()
            && !self.ui_visible
            && head.is_some_and(|h| looks_near(h, &self.panels[WAKE], WAKE_REVEAL_DEG));
        for (strip, &owner) in self.scroll_strips.iter_mut().zip(&SCROLLED) {
            let owner = &self.panels[owner];
            strip.visible =
                head.is_some() && owner.visible && !hands_free::lists(&owner.ctx).is_empty();
        }
        let mut buzz = Vec::new();
        let head_hit = self.route_input(&input, anchor, head, mouse_frame, &km_events, &mut buzz);
        self.panels[KEYBOARD].visible = self.keyboard_target().is_some();
        // Where the compositor draws the rays, it draws the hands' dot too.
        let dot_apart = input.layers && self.pointer.rays_shown && self.pointer.hands_point();
        for p in pointable(&mut self.panels, &mut self.perf, &mut self.scroll_strips) {
            p.set_dot_apart(dot_apart);
        }
        let opening = self.open_seq;
        let hover = self.paint_panels(renderer, &input, kb_target);
        self.paint_seek_preview(renderer, &input, hover.filter(|_| opening == self.open_seq));
        self.hold_head(head, head_hit, input.dt);
        self.perf_overlay(renderer, &input);
        let (frame, video, passthrough) = self.video(renderer, &input, anchor);
        let (quads, layers) = self.compose(&input, eye);
        FrameOutput {
            frame,
            video,
            quads,
            layers,
            passthrough,
            buzz,
            quit: self.quit,
            restart: self.restart,
        }
    }

    /// Pauses the video as the headset comes off, once: played again from
    /// the phone, it plays.
    fn watch_headset(&mut self, off: bool) {
        let came_off = off && !self.headset_off;
        self.headset_off = off;
        if came_off
            && self.playback.as_ref().is_some_and(|p| {
                matches!(
                    p.player.state(),
                    PlayerState::Playing | PlayerState::Buffering
                )
            })
        {
            self.pause_unwatched();
        }
    }

    /// Pauses the open video while the headset is off, with the controls up
    /// for when it is back on.
    pub(super) fn pause_unwatched(&mut self) {
        if let Some(p) = &self.playback {
            log::info!("the headset is off: paused");
            p.player.pause();
            self.ui_visible = true;
        }
    }

    /// Background work, remote commands and saving the open video's state.
    fn update(&mut self) {
        self.poll_jobs();
        if Instant::now() >= self.battery_due {
            self.battery_due = Instant::now() + BATTERY_EVERY;
            let battery = crate::platform::battery::read();
            if battery != self.battery {
                self.battery = battery;
                self.panels[MAIN].request_repaint();
                self.panels[CLOCK].request_repaint();
            }
        }
        if let Some(p) = &mut self.playback {
            p.repeat_part();
        }
        // Up next plays on with Autoplay; Loop video keeps to the one
        // playing.
        if let Some(p) = &mut self.playback
            && p.player.state() == PlayerState::Ended
        {
            p.skips.ended();
            if self.settings.loop_video {
                self.play_again();
            } else if let Some(i) = self
                .queue
                .up_next(self.settings.autoplay, self.settings.loop_playlist)
            {
                self.play_queued(i);
            }
        }
        self.update_skip();
        self.give_up_slow_open();
        self.services
            .set_worker_busy(self.playback.is_some() || self.ui.opening.is_some());
        self.sync_locks();
        self.check_mounts();
        self.remote_events();
        let was_skipping = self.ui.skipping_damaged;
        let mut bar_changed = false;
        if let Some(p) = &mut self.playback {
            p.save_progress(&self.services.library, false);
            p.sync_watch();
            p.save_key(&self.services.library, false);
            let noticed = p.watch_decoding(self.settings.hardware_decoding);
            let (skipping, finished) = p.poll_damage_skip();
            self.ui.skipping_damaged = skipping;
            bar_changed = finished || noticed;
        } else {
            self.ui.skipping_damaged = false;
        }
        self.free_decoder_unasked();
        if self.ui.skipping_damaged != was_skipping {
            self.panels[TOAST].request_repaint();
        }
        // The control bar's pill shows decoder notices and skipped stretches.
        if bar_changed {
            self.panels[BAR].request_repaint();
        }
        self.publish_status();
        self.publish_details();
        self.publish_cast();
    }

    /// What the server's intro, recap and credits markers offer at this
    /// moment; the series' next episode plays once its countdown runs out.
    fn update_skip(&mut self) {
        let automatic = self.settings.skip_intros;
        if let Some(p) = &mut self.playback
            && p.skip_intro(automatic)
        {
            self.ui.toast(tr!("toast-intro-skipped"));
        }
        let next = self.up_next_after_credits();
        let autoplay = self.settings.autoplay;
        let offer = self
            .playback
            .as_mut()
            .and_then(|p| p.skip_offer(next.is_some(), autoplay));
        if let (Some(Offer::UpNext { left: Some(left) }), Some(i)) = (offer, next)
            && left <= 0.0
        {
            self.ui.skip = None;
            self.play_queued(i);
            return;
        }
        // Whole seconds, so the countdown repaints once a second.
        let skip = offer.map(|o| match o {
            Offer::UpNext { left } => {
                let card = next
                    .and_then(|i| self.queue.items.get(i))
                    .map(|r| ui::player::NextUp {
                        title: ui::widgets::display_title(&r.shown_title()),
                        picture: r.entry.as_ref().and_then(|e| e.thumbnail_url.clone()),
                    });
                (
                    Offer::UpNext {
                        left: left.map(f64::ceil),
                    },
                    card,
                )
            }
            skip => (skip, None),
        });
        if skip != self.ui.skip {
            self.ui.skip = skip;
            self.panels[SKIP].request_repaint();
        }
    }

    /// The room's frame of reference for the panels and the video.
    fn anchor(&mut self, input: &FrameInput) -> Mat4 {
        if let Some((pos, rot)) = input.head {
            if self.reanchor || self.anchor.is_none() {
                // Level at start; a recenter faces where you look, and so
                // does the start when the head points, which reaches only
                // what is in front of it.
                let anchor = if self.anchor.is_some() || self.settings.head_points() {
                    anchor_facing(pos, rot)
                } else {
                    anchor_from_head(pos, rot)
                };
                self.anchor = Some(anchor);
                // The surroundings stay in the room from here, level, however
                // the anchor follows the head.
                let ahead = anchor.to_scale_rotation_translation().1 * Vec3::NEG_Z;
                let turn = (-ahead.x).atan2(-ahead.z);
                let turn = if ahead.x.hypot(ahead.z) > 1e-3 {
                    turn
                } else {
                    0.0
                };
                self.surroundings = Some((pos, Quat::from_rotation_y(turn)));
                self.reanchor = false;
            } else if let Some(anchor) = self.anchor
                && self.follows()
            {
                self.anchor = Some(follow(anchor, (pos, rot), input.dt));
            }
        }
        let mut anchor = self.anchor.unwrap_or(Mat4::IDENTITY);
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
            && !self.cinema.showing
            && !self.settings.head_points()
            && self.panel_drag.is_none()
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
    fn picture_anchor(&self, anchor: Mat4, raised: bool) -> Mat4 {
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
    fn screen_lift(&self, anchor: Mat4, p: &Playback, s: &fp_core::view::ViewSettings) -> f32 {
        if p.format.projection == Projection::Flat && !self.cinema.showing {
            let height = s.screen_height + self.floor_lift(anchor, s);
            screen_lift_deg(s.screen_distance, height, s.pitch)
        } else {
            0.0
        }
    }

    /// A flat video on a screen of its own, not in a cinema: the trigger
    /// drags it and Height raises it.
    pub(super) fn screen_movable(&self) -> bool {
        self.playback
            .as_ref()
            .is_some_and(|p| p.format.projection == Projection::Flat)
            && !self.cinema.showing
    }

    /// The player, which the control bar is placed from (see
    /// [`player_frame`]).
    /// It starts turned [`BAR_DOWN_DEG`] down, as if the bar had been moved
    /// there, and the adjust panel placed from it goes along.
    fn player_anchor(&self, anchor: Mat4) -> Mat4 {
        let [yaw, pitch] = self.offsets.bar;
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

    /// The performance overlay while Settings › General turns it on, with new
    /// readings once a second. It paints what it last read, so painting for
    /// any other reason can't change a number.
    fn perf_overlay(&mut self, renderer: &mut Renderer, input: &FrameInput) {
        if !self.settings.perf_overlay {
            self.perf.visible = false;
            self.perf_monitor = None;
            self.perf_readings = None;
            return;
        }
        let sample = self
            .perf_monitor
            .get_or_insert_with(crate::perf::Monitor::start)
            .latest();
        let readings = self.perf_readings.get_or_insert_with(Default::default);
        readings.frame(input.frame_ms, input.display_hz);
        let now = Instant::now();
        if readings.note_due(now) {
            let open = self
                .playback
                .as_ref()
                .map(|p| (p, p.player.stats(), p.player.net()));
            let note = open.as_ref().map(|(p, st, net)| crate::perf::VideoNote {
                serial: st.serial,
                playing: p.player.state() == PlayerState::Playing,
                shown: st.frames_shown,
                stutter: st.frames_dropped + st.stalls,
                net: net.as_ref().map(|n| {
                    (
                        n.bytes.load(std::sync::atomic::Ordering::Relaxed),
                        n.retries.load(std::sync::atomic::Ordering::Relaxed),
                    )
                }),
            });
            if readings.note(now, note) {
                let hardware = self.settings.hardware_decoding;
                self.perf_shown = ui::perf::Overlay {
                    drawn: readings.drawn(),
                    display_hz: input.display_hz,
                    frame_ms: readings.frame_ms(),
                    video: open.as_ref().and_then(|(p, st, net)| {
                        perf_video(p, st, net.is_some(), readings, hardware)
                    }),
                    sample,
                };
                self.perf.request_repaint();
            }
        }
        self.perf.visible = true;
        if !self.perf.needs_paint() {
            return;
        }
        let shown = &self.perf_shown;
        let mut card = None;
        let painted = self.perf.paint(renderer, input.time, |ctx| {
            card = Some(ui::perf::overlay(ctx, shown));
        });
        if let Err(e) = painted {
            log::error!("performance overlay: {e}");
        }
        self.perf.solid = card;
    }

    /// Which panels show: the controls hide on their own while a video
    /// plays.
    fn update_visibility(&mut self) {
        let playing = self.playback.is_some();
        let paused = self
            .playback
            .as_ref()
            .is_none_or(|p| p.player.is_paused() || p.player.state() != PlayerState::Playing);
        if playing
            && self.ui_visible
            && !paused
            && !self.ui.adjust_open
            && !self.ui.tracks_open
            && !self.show_browser
            && self.last_activity.elapsed().as_secs_f32() > self.settings.auto_hide_secs
        {
            self.ui_visible = false;
        }
        // Woken while it opens (Menu, say), the library shows as for any
        // other open.
        let opening_hidden = self.open_hidden && !self.ui_visible && self.ui.opening.is_some();
        let browser = (!playing && !opening_hidden) || (self.ui_visible && self.show_browser);
        self.panels[MAIN].visible = browser;
        // Said where it can be acted on, on the library panel.
        if browser && let Some(notice) = self.update_notice.take() {
            self.ui.toast(notice);
        }
        self.panels[BAR].visible = playing && self.ui_visible && !self.show_browser;
        self.panels[ADJUST].visible = self.panels[BAR].visible && self.ui.adjust_open;
        self.panels[TRACKS].visible = self.panels[BAR].visible && self.ui.tracks_open;
        // The picker opens on its lists, however it was closed.
        if !self.ui.tracks_open {
            self.ui.timing_open = None;
            self.ui.subtitle_style_open = false;
        }
        // The picker can take the bar's whole width.
        self.panels[CLOCK].visible = self.panels[BAR].visible && !self.panels[TRACKS].visible;
        let over_video = playing && !browser;
        let live = self
            .ui
            .toast
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed().as_secs_f32() < VIDEO_TOAST_SECS);
        let slow_open = opening_hidden && self.open_started.elapsed() >= SLOW_OPEN;
        self.panels[TOAST].visible =
            (over_video && (live || self.ui.skipping_damaged)) || slow_open;
        self.panels[SKIP].visible =
            over_video && (self.ui.skip.is_some() || self.ui.cast_ask.is_some());
        // Said and gone: it doesn't come back when the library opens.
        if over_video && !live {
            self.ui.toast = None;
        }
    }

    /// Where each panel goes: the control bar from the player (see
    /// `player_anchor`), the audio and subtitles picker on top of it, and
    /// the adjust panel at its own place beside the bar, upright, going
    /// wherever the bar goes.
    fn place_panels(&mut self, anchor: Mat4, kb_target: Option<usize>) {
        let bar_anchor = self.player_anchor(anchor);
        // The adjust panel holds still while the trigger is held on it: its
        // yaw and pitch sliders move a flat screen, and with it the bar and
        // this panel, away from the pointer. It catches up when let go.
        let held = self.pointer.pressed() == Some(ADJUST);
        let adjust_anchor = match self.adjust_hold.filter(|_| held) {
            Some(hold) => hold,
            None => {
                self.adjust_hold = held.then_some(bar_anchor);
                bar_anchor
            }
        };
        let bar_k = self.nearer_or_further(BAR);
        let [main_up, adjust_up, bar_up, perf_up] = self.offsets.raised;
        // To the right, clear of the control bar's end as it grows with the
        // interface size or comes closer.
        let half_angle = |w: f32, d: f32| (w / 2.0 / d).atan().to_degrees();
        let bar = &self.panels[BAR];
        let beside = -ADJUST_BESIDE_DEG
            - (half_angle(bar.size.x, BAR_DISTANCE * bar_k)
                - half_angle(bar.base_size().x, BAR_DISTANCE));
        let [my, mp] = self.offsets.main;
        let [ay, ap] = self.offsets.adjust;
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
        // Each scroll strip's left edge meets its panel's body, which stops
        // short of the panel's edge by the room for its shadow.
        for (strip, &owner) in self.scroll_strips.iter_mut().zip(&SCROLLED) {
            let owner = &self.panels[owner];
            let metres_per_pt = owner.size.x / owner.points().x;
            let body = owner.size.x / 2.0 - ui::widgets::SHADOW_ROOM.right as f32 * metres_per_pt;
            let x = body + strip.size.x / 2.0;
            strip.pose = owner.pose * Mat4::from_translation(Vec3::new(x, 0.0, 0.0));
        }
        self.panels[TRACKS].pose = above_bar(&self.panels[BAR], &self.panels[TRACKS]);
        self.panels[CLOCK].pose = clock_pose(&self.panels[BAR], &self.panels[CLOCK]);
        self.panels[SKIP].pose = skip_pose(
            &self.panels[BAR],
            self.panels[TRACKS]
                .visible
                .then(|| self.panels[TRACKS].size.y),
            &self.panels[SKIP],
        );
        // Above the picker and Skip, when they show.
        let above = [TRACKS, SKIP]
            .iter()
            .filter(|&&i| self.panels[i].visible)
            .map(|&i| self.panels[i].size.y)
            .reduce(|a, b| a + b);
        self.panels[TOAST].pose = toast_pose(&self.panels[BAR], above, &self.panels[TOAST]);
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
            self.perf.size.x,
        );
        let [py, pp] = self.offsets.perf;
        let perf_k = self.nearer_or_further(PERF);
        let perf_d = PERF_DISTANCE * perf_k;
        let perf_lift = perf_up - straight_down(PERF_DISTANCE);
        self.perf.pose = place_around(anchor, start + py, pp, perf_d, perf_lift * perf_k);

        let (offsets, kb_on_bar) = (self.offsets, kb_target == Some(TRACKS));
        for (i, p) in self.panels.iter_mut().enumerate() {
            p.set_distance_factor(panel_distance_factor(&offsets, i, kb_on_bar));
        }
        for (strip, &owner) in self.scroll_strips.iter_mut().zip(&SCROLLED) {
            strip.set_distance_factor(panel_distance_factor(&offsets, owner, kb_on_bar));
        }
        self.perf.set_distance_factor(self.nearer_or_further(PERF));
    }

    /// How many times its usual distance `panel` is, having been pushed back
    /// or pulled in (1 for one that can't be).
    fn nearer_or_further(&self, panel: usize) -> f32 {
        further_slot(panel).map_or(1.0, |i| 1.0 + self.offsets.further[i])
    }

    /// Pointer rays (or with `head`, the head's, or the mouse's) to panel
    /// events, grips moving panels, and controller / keyboard commands, adding
    /// the haptic pulses to play to `buzz`; returns the panel and point the
    /// head's dot is on.
    fn route_input(
        &mut self,
        input: &FrameInput,
        anchor: Mat4,
        head: Option<(Vec3, Quat)>,
        mouse_frame: crate::input::mouse::MouseFrame,
        km_events: &[crate::input::evdev::KmEvent],
        buzz: &mut Vec<(usize, f32, i64)>,
    ) -> Option<(usize, egui::Pos2)> {
        self.pointer.rays_shown = self.any_ui();
        self.corner_cue = None;
        self.pointer.screen_reach = [None; 2];
        let pressing = self.head_pointer.send_click(&mut pointable(
            &mut self.panels,
            &mut self.perf,
            &mut self.scroll_strips,
        ));
        if let Some(head) = head {
            self.mouse.deactivate();
            let hit = self.pointer.route_head(
                &mut pointable(&mut self.panels, &mut self.perf, &mut self.scroll_strips),
                head,
                !pressing,
            );
            let click_outside = self.km_click.pressed && hit.is_none();
            self.controller(input, hit.is_some(), (click_outside, None), anchor, buzz);
            self.keyboard_and_mouse(input, km_events, Vec::new(), hit.is_some(), 0.0, buzz);
            return hit;
        }
        if mouse_frame.active {
            let default_target = if self.panels[MAIN].visible {
                Some(self.panels[MAIN].pose)
            } else if self.panels[BAR].visible {
                Some(self.panels[BAR].pose)
            } else {
                None
            };
            let ray = self.mouse.ray(anchor, default_target);
            let routed = self.pointer.route_mouse(
                &mut pointable(&mut self.panels, &mut self.perf, &mut self.scroll_strips),
                ray,
                mouse_frame.left_transition,
                mouse_frame.alt_held,
                mouse_frame.wheel_lines,
            );
            self.move_panel_with_mouse(routed.grab, ray.1, anchor);
            let over_ui = routed.over_ui || self.mouse.is_dragging_panel();
            if mouse_frame.busy && over_ui {
                self.last_activity = Instant::now();
            }
            let mut outside_cmds = Vec::new();
            self.mouse.update_outside_drag(
                mouse_frame.left_transition,
                over_ui,
                self.playback.is_some(),
                self.screen_movable(),
                &mut outside_cmds,
            );
            self.controller(input, over_ui, (false, None), anchor, buzz);
            self.keyboard_and_mouse(
                input,
                km_events,
                outside_cmds,
                over_ui,
                mouse_frame.raw_wheel_dy,
                buzz,
            );
            return None;
        }
        let routed = self.pointer.route(
            &mut pointable(&mut self.panels, &mut self.perf, &mut self.scroll_strips),
            &input.hands,
            input.dt,
        );
        self.move_panels(routed.grab, &input.hands, anchor, input.dt, buzz);
        if let Some(hand) = routed.pressed {
            buzz.push((hand, 0.2, 8));
        }
        let grip_outside =
            self.resize_screen(routed.grip_outside, &input.hands, anchor, input.dt, buzz);
        let over_ui = routed.over_ui || self.panel_drag.is_some() || self.screen_resize.is_some();
        let outside = (routed.click_outside, grip_outside);
        self.controller(input, over_ui, outside, anchor, buzz);
        // A gamepad's stick isn't for what a controller put down points at.
        let over_ui = over_ui && self.head_pointer.controllers_used();
        self.keyboard_and_mouse(input, km_events, Vec::new(), over_ui, 0.0, buzz);
        None
    }

    fn move_panel_with_mouse(&mut self, grab: Option<usize>, ray_rot: Quat, anchor: Mat4) {
        let room = anchor.to_scale_rotation_translation().1;
        let rotation = |m: Mat4| m.to_scale_rotation_translation().1;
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
        let frame_of = move |panel: usize| match panel {
            ADJUST => beside_bar,
            BAR => under,
            _ => room,
        };
        let grab = grab.and_then(|panel| {
            let target = match panel {
                KEYBOARD => self
                    .keyboard_target()
                    .map(|t| if t == TRACKS { BAR } else { t })?,
                MAIN | ADJUST | PERF => panel,
                BAR | TRACKS if self.playback.is_some() => BAR,
                _ => return None,
            };
            let start = match target {
                MAIN => self.offsets.main,
                ADJUST => self.offsets.adjust,
                PERF => self.offsets.perf,
                _ => self.offsets.bar,
            };
            Some((target, start))
        });
        let (updated, ended) = self.mouse.update_panel_drag(grab, ray_rot, frame_of);
        if let Some((panel, to)) = updated {
            match panel {
                MAIN => self.offsets.main = to,
                ADJUST => self.offsets.adjust = to,
                PERF => self.offsets.perf = to,
                _ => self.offsets.bar = to,
            }
            self.last_activity = Instant::now();
        } else if ended {
            self.settings.panel_offsets = self.offsets;
        }
    }

    /// Presses what the head's dot is on (`hit`) at a click and, hands-free,
    /// counts its hold there, now that the panel's pass has seen it. A hold
    /// or a press there keeps the controls up, as does the dot moving on them
    /// when nothing counts holds.
    fn hold_head(&mut self, head: Option<(Vec3, Quat)>, hit: Option<(usize, egui::Pos2)>, dt: f32) {
        let panels = &mut pointable(&mut self.panels, &mut self.perf, &mut self.scroll_strips);
        let Some(head) = head else {
            self.head_pointer.reset(panels);
            return;
        };
        let clicked = hit.filter(|_| self.km_click.pressed);
        if let Some(hit) = clicked {
            self.head_pointer.press(panels, head, hit);
        }
        let used = if self.settings.hands_free {
            let secs = self.settings.hands_free_hold_secs;
            self.head_pointer.hold(panels, head, hit, dt, secs) || self.head_pointer.holding()
        } else {
            self.head_pointer.reset(panels);
            self.head_pointer.moved(head) && hit.is_some()
        };
        if clicked.is_some() || used {
            self.last_activity = Instant::now();
        }
    }

    /// Paints the panels that changed (and the keyboard), then carries out
    /// what they asked for.
    fn paint_panels(
        &mut self,
        renderer: &mut Renderer,
        input: &FrameInput,
        kb_target: Option<usize>,
    ) -> Option<ui::player::SeekHover> {
        let mut actions = Vec::new();
        let mut hover = None;
        let picture_shown = self.seek_preview_shown();
        let library = &mut self.panels[MAIN];
        let pictures = self.thumbs.poll(&library.ctx);
        let clip = self.thumbs.clips.poll(&library.ctx, library.visible);
        if pictures || clip {
            library.request_repaint();
        }
        if self.skip_thumbs.poll(&self.panels[SKIP].ctx) {
            self.panels[SKIP].request_repaint();
        }
        // Paint the keyboard first so a pressed key's text reaches its target
        // panel and paints on the same frame.
        self.paint_keyboard(renderer, input.time, kb_target);
        let devices = self.services.haptic_statuses();
        let passthrough_available = input.passthrough_available;
        let mut painted = [false; 9];
        let mut skip_card = None;
        for idx in [MAIN, BAR, ADJUST, TRACKS, TOAST, WAKE, CLOCK, SKIP] {
            if !self.panels[idx].needs_paint() {
                continue;
            }
            painted[idx] = true;
            let App {
                panels,
                ui: state,
                settings,
                services,
                thumbs,
                skip_thumbs,
                playback,
                queue,
                folder_play_all,
                battery,
                ..
            } = self;
            let folder_play_all = folder_play_all.as_ref().and_then(|scan| {
                state
                    .folder_mut()
                    .filter(|b| b.source == scan.source && b.location == scan.location)?;
                scan.state.status()
            });
            let mut view = View {
                state,
                queue,
                folder_play_all,
                settings,
                services,
                thumbs: if idx == SKIP { skip_thumbs } else { thumbs },
                playback: playback.as_mut(),
                actions: &mut actions,
                passthrough_available,
                devices: &devices,
                battery: *battery,
            };
            let r = panels[idx].paint(renderer, input.time, |ctx| match idx {
                MAIN => ui::library::browser(ctx, &mut view),
                BAR => hover = ui::player::control_bar(ctx, &mut view, picture_shown),
                TRACKS if view.state.subtitle_search.is_some() => {
                    ui::subtitle_search::panel(ctx, &mut view);
                }
                TRACKS => ui::player::tracks_panel(ctx, &mut view),
                TOAST => ui::player::toast_panel(ctx, &mut view),
                CLOCK => ui::player::clock_panel(ctx, &mut view),
                WAKE => ui::player::wake_panel(ctx, &mut view),
                SKIP => skip_card = ui::player::skip_panel(ctx, &mut view),
                _ => ui::player::adjust_panel(ctx, &mut view),
            });
            if let Err(e) = r {
                log::error!("painting panel: {e}");
            }
        }
        if painted[SKIP] {
            self.panels[SKIP].solid = skip_card;
        }
        for panel in &mut self.panels {
            if let Some(text) = panel.copied.take() {
                self.clipboard.copy(text);
            }
        }
        // A strip's keys follow its panel's lists, so it paints after it.
        for (strip, &owner) in self.scroll_strips.iter_mut().zip(&SCROLLED) {
            if painted[owner] {
                strip.request_repaint();
            }
            if !strip.needs_paint() {
                continue;
            }
            let lists = hands_free::lists(&self.panels[owner].ctx);
            let mut asked = None;
            let r = strip.paint(renderer, input.time, |ctx| {
                asked = ui::widgets::scroll_strip(ctx, &lists);
            });
            if let Err(e) = r {
                log::error!("painting a scroll strip: {e}");
            }
            if let Some((list, dir)) = asked {
                hands_free::scroll(&self.panels[owner].ctx, list, dir);
                self.panels[owner].request_repaint();
            }
        }
        for a in actions {
            self.apply(a);
        }
        if !self.ui.tracks_open || !self.ui_visible || self.show_browser {
            self.close_subtitle_search();
        }
        self.sync_settings();
        hover
    }

    /// The video frame and how to draw it, and whether the room shows.
    fn video(
        &mut self,
        renderer: &mut Renderer,
        input: &FrameInput,
        anchor: Mat4,
    ) -> (Option<Arc<VideoFrame>>, VideoParams, bool) {
        if let Some(p) = &mut self.playback {
            p.poll_backdrop();
            let was_flat = p.format.projection == Projection::Flat;
            if p.poll_format(&self.services.library) {
                if !was_flat {
                    p.place_flat(self.offsets.main[0]);
                }
                self.ui.invalidate();
            }
        }
        let shown = self
            .playback
            .as_ref()
            .map(|p| p.shown_settings(&self.settings.default_view));
        renderer.set_screen_glow(
            self.settings
                .screen_glow
                .look(shown.as_ref().unwrap_or(&self.settings.default_view)),
        );
        renderer.set_crop_bars(self.settings.crop_bars);
        // The open video's colour, else the one videos start with. It is
        // sRGB; the eyes are cleared in linear light.
        let [r, g, b] = shown
            .unwrap_or(self.settings.default_view)
            .background
            .map(|c| egui::ecolor::linear_from_gamma(c.clamp(0.0, 1.0)));
        let mut video = VideoParams {
            background: [r, g, b, 1.0],
            ..VideoParams::default()
        };
        let mut frame = None;
        let flat_or_none = self
            .playback
            .as_ref()
            .is_none_or(|p| p.format.projection == Projection::Flat);
        // A chroma-keyed or alpha-packed video shows the room where its
        // background was, whatever its projection and whether or not
        // passthrough is on.
        let keyed = shown.is_some_and(|s| s.chroma_key)
            || self
                .playback
                .as_ref()
                .is_some_and(|p| p.format.alpha_pack_scale().is_some());
        let passthrough =
            input.passthrough_available && ((self.settings.passthrough && flat_or_none) || keyed);
        // Round a flat video your room dims as a cinema does while it plays;
        // behind a keyed or masked one it is the scene.
        let dims_room = passthrough && !keyed;
        if passthrough {
            video.background = [0.0; 4];
        }
        // The aurora, chosen for this video or following the global choice,
        // round a flat screen and the menus (never in a cinema or where your
        // room shows: the renderer leaves it out then).
        let environment = match shown.map(|s| s.environment) {
            Some(BackgroundEnvironment::UseGlobal) | None => self.settings.environment(),
            Some(own) => own,
        };
        if environment == BackgroundEnvironment::Aurora && flat_or_none {
            let (centre, turn) = self.surroundings.unwrap_or((Vec3::ZERO, Quat::IDENTITY));
            video.aurora = Some(fp_render::Aurora {
                floor: input.floor,
                centre,
                turn,
                lights: 1.0,
                lights_down: self.settings.house_lights.playing,
            });
        }
        // The floor a flat screen stays above, as the last frame drew it.
        self.floor_shown = video
            .aurora
            .and_then(|a| a.floor)
            .filter(|_| !passthrough && !self.cinema.showing);
        let anchor_rot = anchor.to_scale_rotation_translation().1;
        let player = self.picture_anchor(anchor, false);
        let mut showing = false;
        let lit = self.background_lights;
        let dim_secs = self.settings.house_lights.dim_secs;
        // With no video they hold while the next opens, as while one
        // buffers, else come up as when one stops.
        let between = if self.ui.opening.is_some() {
            PlayerState::Buffering
        } else {
            PlayerState::Ended
        };
        self.background_lights = lights_at(lit, between, false, input.dt, dim_secs);
        if let Some(a) = &mut video.aurora {
            a.lights = self.background_lights;
        }
        if let (Some(p), Some(mut s)) = (&self.playback, shown) {
            frame = p.player.current_frame();
            // They go down as a cinema's do while it plays.
            if video.aurora.is_some() || dims_room {
                self.background_lights =
                    lights_at(lit, p.player.state(), frame.is_some(), input.dt, dim_secs);
            }
            if let Some(a) = &mut video.aurora {
                a.lights = self.background_lights;
            }
            video.format = p.format;
            video.lens_spacing = p.lens_spacing;
            let height = if p.format.projection == Projection::Flat {
                s.screen_height + self.floor_lift(anchor, &s)
            } else {
                0.0
            };
            video.screen_pose = flat_screen_pose(anchor, s.yaw, s.pitch, s.screen_distance, height);
            video.anchor = anchor_rot;
            let mut subtitles = self.picture_anchor(anchor, true);
            // Only the room this video wants stays in memory, and it is read
            // while the video opens, to be ready when it shows.
            renderer.keep_cinema(p.wanted_room(&self.settings));
            if let Some(room) = p.room_to_load(&self.settings, input.passthrough_available) {
                renderer.load_cinema(room);
            }
            // The cinema the sound is heard in, its room-to-world pose and its
            // screen's size.
            let mut sound_room = None;
            if let Some(v) = p.player.info().video_stream() {
                video.rotation = v.rotation;
                video.pixel_aspect = v.pixel_aspect as f32;
                if let Some(room) = p.cinema_room(&self.settings, input.passthrough_available) {
                    showing = true;
                    let seat = if room.distances().is_some() {
                        room.seat_away(p.seat_distance(&self.settings))
                    } else {
                        room.seat(p.cinema_row(&self.settings))
                    };
                    let pose = room.pose(player, seat);
                    let house = self.settings.house_lights;
                    let lights = self.cinema.lights_at(
                        p.player.state(),
                        frame.is_some(),
                        input.dt,
                        house.dim_secs,
                    );
                    let curvature = room.curvature(p.cinema_curvature(&self.settings));
                    let size = p.screen_size(&self.settings);
                    sound_room = Some((room, pose, size));
                    video.cinema = Some(CinemaParams {
                        room,
                        pose,
                        seat,
                        lights,
                        lights_down: house.playing,
                        curvature,
                        size,
                    });
                    video.screen_pose = pose * Mat4::from_translation(room.screen_centre(size));
                    // Below the screen's middle as below a flat screen's, and
                    // never behind the screen.
                    let to = room.screen_centre(size) - seat;
                    let flat = Vec2::new(to.x, to.z).length();
                    subtitles = player * Mat4::from_rotation_x(to.y.atan2(flat));
                    s.subtitle_distance = s.subtitle_distance.min(flat);
                }
            }
            video.settings = s;
            let sound = self.settings.sound.of(&s);
            p.player.set_sound(sound.into());
            if let Some((at, rot)) = input.head {
                let rel = anchor_rot.inverse() * rot;
                p.player.set_head_orientation(rel.to_array());
                let on_walls = sound.cinema_speakers;
                p.player
                    .set_listener(listener(sound_room, on_walls, player, at, rot));
            }
            self.subtitles(renderer, input.time, subtitles, &s);
        } else {
            self.subs.visible = false;
            self.hide_styled(renderer);
        }
        if dims_room {
            video.background[3] = room_shade(self.settings.room_dim, self.background_lights);
        }
        if !showing {
            self.cinema = Cinema::default();
        }
        self.cinema.showing = showing;
        // Once the video plays, so a second read doesn't hold up its start.
        if frame.is_some()
            && let Some(p) = &mut self.playback
        {
            p.search_format(&self.services.opener);
            if p.wants_backdrop(&self.settings.default_view) {
                let duration = p.player.duration();
                p.backdrop.start(self.services.opener.clone(), duration);
            }
        }
        (frame, video, passthrough)
    }

    /// What the compositor draws: panels back to front, then pointers,
    /// as quads in the eyes or (when it can) layers of their own.
    fn compose(&mut self, input: &FrameInput, eye: Vec3) -> (Vec<QuadDraw>, Vec<LayerDraw>) {
        let mut quads = Vec::new();
        // Subtitles fade in like the panels (a panel that never fades in is
        // never drawn).
        self.subs.update_fade(input.dt);
        if self.subs.visible
            && let Some(q) = self.subs.quad()
        {
            if self.subs_split {
                // Each eye sees its half of the panel, as with a 3D video.
                quads.push(QuadDraw {
                    uv: [Vec2::ZERO, Vec2::new(0.5, 1.0)],
                    eye: Some(0),
                    ..q
                });
                quads.push(QuadDraw {
                    uv: [Vec2::new(0.5, 0.0), Vec2::ONE],
                    eye: Some(1),
                    ..q
                });
            } else {
                quads.push(q);
            }
        }
        for p in self
            .panels
            .iter_mut()
            .chain([&mut self.perf])
            .chain(&mut self.scroll_strips)
        {
            p.update_fade(input.dt);
        }
        // Draw the compact preview into the eyes. An XR quad layer would
        // also allocate swapchain images that live past the hover.
        if let Some(preview) = self.seek_preview.as_mut() {
            preview.panel.update_fade(input.dt);
            if preview.panel.visible
                && let Some(q) = preview.panel.quad()
            {
                quads.push(q);
            }
        }
        let strips = (SCROLL_LAYER..).zip(&self.scroll_strips);
        let mut order: Vec<(u64, &Panel)> = self
            .panels
            .iter()
            .enumerate()
            .map(|(i, p)| (i as u64, p))
            .chain([(PERF_LAYER, &self.perf)])
            .chain(strips)
            .filter(|(_, p)| p.shown())
            .collect();
        let distance = |p: &Panel| (p.pose.w_axis.truncate() - eye).length();
        let keys = back_to_front(
            &self.layer_order,
            order.iter().map(|(key, p)| (*key, distance(p))).collect(),
        );
        order.sort_by_key(|(key, _)| keys.iter().position(|k| k == key));
        self.layer_order = keys;
        let mut layers = Vec::new();
        for (key, p) in order {
            match p.id {
                // Fully shown: the compositor draws it. Fading: drawn into
                // the eyes, where opacity works.
                Some(panel) if input.layers && p.fully_shown() => layers.push(LayerDraw::Panel {
                    key,
                    panel,
                    px: p.px,
                    pose: p.pose,
                    size: p.size,
                }),
                _ => quads.extend(p.quad()),
            }
        }
        let any_ui = self.any_ui();
        if input.layers {
            layers.extend(self.pointer.ray_layers(eye, any_ui));
        } else {
            quads.extend(self.pointer.quads(eye, any_ui));
        }
        if let Some((pose, shape, corner, held)) = self.corner_cue {
            quads.extend(corner_bracket(pose, shape, corner, held, eye));
        }
        (quads, layers)
    }

    /// A panel that the rays are drawn for is up. The toast and the
    /// performance overlay don't count: they stay up while you watch.
    fn any_ui(&self) -> bool {
        self.panels
            .iter()
            .enumerate()
            .any(|(i, p)| i != TOAST && p.visible)
    }

    pub(super) fn subtitles(
        &mut self,
        renderer: &mut Renderer,
        time: f64,
        anchor: Mat4,
        s: &fp_core::view::ViewSettings,
    ) {
        if self.sub_shaper.is_none() {
            self.sub_shaper = self.sub_fonts.poll().pop();
        }
        let Some(p) = &self.playback else { return };
        let cues = p.player.subtitles();
        // ASS and SSA on a flat picture are drawn onto it where their file
        // puts them, and the strip shows nothing of them.
        if let Some(header) = p
            .player
            .ass_header()
            .filter(|_| p.format.projection == Projection::Flat)
        {
            let t = p.player.subtitle_time();
            let fonts = p.player.fonts();
            let video = p
                .player
                .info()
                .video_stream()
                .map(|v| styled_video(v, p.format.stereo, fonts));
            self.subs.visible = false;
            self.draw_styled(renderer, header, video, &cues, t, s);
            return;
        }
        self.hide_styled(renderer);
        let Some(p) = &self.playback else { return };
        let pictures = cues.iter().any(|c| !c.bitmaps.is_empty());
        let video = p.player.info().video_stream();
        let pixel_aspect = video.map_or(1.0, |v| v.pixel_aspect as f32);
        let stereo = video
            .filter(|_| pictures)
            .and_then(|v| playback::subtitles::StereoSubs::of(v, &p.format, s));
        self.subs_split = stereo.is_some();
        let colour = s
            .subtitle_colour
            .unwrap_or(fp_core::view::SUBTITLE_COLOUR)
            .map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
        let key: String = cues
            .iter()
            .map(|c| format!("{}|{}|{};", c.start, c.text, c.bitmaps.len()))
            .chain(stereo.map(|s| format!("{s:?}")))
            .chain(std::iter::once(format!("{colour:?}")))
            .collect();
        self.subs.visible = !cues.is_empty();
        let (d, size, y) = subtitle_placement(s);
        self.subs.size = size;
        self.subs.pose = place(anchor, 0.0, d, y, 0.0);
        if key != self.sub_key && self.subs.visible {
            self.sub_key = key;
            let textures = &mut self.sub_textures;
            let shaper = &mut self.sub_shaper;
            if let Err(e) = self.subs.paint(renderer, time, |ctx| {
                ui::player::subtitles(
                    ctx,
                    &cues,
                    textures,
                    shaper.as_mut(),
                    stereo.as_ref(),
                    pixel_aspect,
                    egui::Color32::from_rgb(colour[0], colour[1], colour[2]),
                );
            }) {
                log::error!("subtitles: {e}");
            }
        }
    }
}

impl App {
    /// Draws an ASS track onto the picture at `t` from `cues`, on its own
    /// thread, and lays the newest drawing over it.
    fn draw_styled(
        &mut self,
        renderer: &mut Renderer,
        header: Arc<str>,
        video: Option<StyledVideo>,
        cues: &[fp_media::Cue],
        t: f64,
        s: &fp_core::view::ViewSettings,
    ) {
        let fps = video.as_ref().map_or(0.0, |v| v.fps);
        let seq = self.open_seq;
        let current = self
            .styled_for
            .as_ref()
            .is_some_and(|(q, h)| *q == seq && Arc::ptr_eq(h, &header));
        if !current {
            self.hide_styled(renderer);
            let Some(v) = video else {
                return;
            };
            self.styled_for = Some((seq, header.clone()));
            self.styled = Some(StyledSubtitles::start(
                header, v.fonts, v.picture, v.storage,
            ));
        }
        let Some(styled) = &mut self.styled else {
            return;
        };
        // Once a frame of the video: drawing more often shows nothing new.
        let t = if fps > 0.0 {
            (t * fps).floor() / fps
        } else {
            t
        };
        let Some(drawn) = styled.draw(cues, t, s.subtitle_size, s.subtitle_height) else {
            return;
        };
        let (fw, fh) = styled.frame();
        let overlay = match &drawn {
            Drawn::Unchanged => return,
            Drawn::Nothing => None,
            Drawn::Picture(p) => Some(SubtitleOverlay {
                rgba: &p.rgba,
                width: p.width,
                height: p.height,
                rect: [
                    p.x as f32 / fw as f32,
                    p.y as f32 / fh as f32,
                    (p.x + p.width) as f32 / fw as f32,
                    (p.y + p.height) as f32 / fh as f32,
                ],
            }),
        };
        self.styled_shown = overlay.is_some();
        if let Err(e) = renderer.set_subtitle_overlay(overlay) {
            log::error!("styled subtitles: {e}");
        }
    }

    /// Takes styled subtitles off the picture and forgets their track.
    pub(super) fn hide_styled(&mut self, renderer: &mut Renderer) {
        self.styled = None;
        self.styled_for = None;
        if std::mem::take(&mut self.styled_shown)
            && let Err(e) = renderer.set_subtitle_overlay(None)
        {
            log::error!("styled subtitles: {e}");
        }
    }
}

/// What styled subtitles are drawn for: a video's upright picture as
/// shown and its size as stored, in pixels, its frame rate and the fonts it
/// carries.
struct StyledVideo {
    picture: (u32, u32),
    storage: (u32, u32),
    fps: f64,
    fonts: Arc<Vec<fp_media::ass::Font>>,
}

fn styled_video(
    v: &fp_media::StreamInfo,
    stereo: fp_core::format::StereoLayout,
    fonts: Arc<Vec<fp_media::ass::Font>>,
) -> StyledVideo {
    let (picture, storage) = eye_picture(stereo, (v.width, v.height), v.pixel_aspect, v.rotation);
    StyledVideo {
        picture,
        storage,
        fps: v.fps,
        fonts,
    }
}

/// One eye's upright picture as shown and its size as stored, in pixels,
/// for a frame of `size` in the `stereo` layout: subtitles are drawn for an
/// eye's picture, not for a frame that holds both side by side or one above
/// the other.
fn eye_picture(
    stereo: fp_core::format::StereoLayout,
    size: (u32, u32),
    pixel_aspect: f64,
    rotation: u32,
) -> ((u32, u32), (u32, u32)) {
    let eyes = playback::subtitles::StereoSubs {
        layout: stereo,
        canvas: size,
        swap_eyes: false,
        in_2d: false,
    };
    let ((w, h), (sx, sy)) = eyes.half();
    let wide = (f64::from(w) * f64::from(sx) * pixel_aspect.max(0.01)).round() as u32;
    let tall = (f64::from(h) * f64::from(sy)).round() as u32;
    if rotation % 180 == 90 {
        ((tall, wide), (h, w))
    } else {
        ((wide, tall), (w, h))
    }
}

/// The Escape key, which closes the focused text field's keyboard.
pub(super) fn escape() -> egui::Event {
    key(egui::Key::Escape)
}

/// A key press.
pub(super) fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

/// What a pointer can land on, in the order of its panel indices: the
/// panels up to the toast, which rays pass through as they do the clock, the
/// performance overlay at [`PERF`], then the scroll strips and Skip.
pub(super) fn pointable<'a>(
    panels: &'a mut [Panel; 9],
    perf: &'a mut Panel,
    strips: &'a mut [Panel; 3],
) -> [&'a mut Panel; 11] {
    let [a, b, c, d, e, wake, _toast, _clock, skip] = panels;
    let [s0, s1, s2] = strips;
    [a, b, c, d, e, wake, perf, s0, s1, s2, skip]
}

/// The head (`head`, its position and turn) points within `deg` degrees of
/// the middle of `panel`.
fn looks_near((pos, rot): (Vec3, Quat), panel: &Panel, deg: f32) -> bool {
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

/// The subtitles' depth, size and the height of their middle, in metres.
/// Text sits on the panel's bottom edge, so that edge stays put as the size
/// changes.
fn subtitle_placement(s: &fp_core::view::ViewSettings) -> (f32, Vec2, f32) {
    let d = s.subtitle_distance.clamp(0.5, 20.0);
    let w = 0.9 * d * s.subtitle_size.clamp(0.25, 4.0);
    let size = Vec2::new(w, w * 320.0 / 1600.0);
    let bottom = d * s.subtitle_height.clamp(-80.0, 80.0).to_radians().tan();
    (d, size, bottom + size.y / 2.0)
}

/// Centred above the control bar's body, and above the picker, `above` metres
/// tall, when it is open.
fn toast_pose(bar: &Panel, above: Option<f32>, toast: &Panel) -> Mat4 {
    let room = ui::widgets::SHADOW_ROOM.top as f32 * bar.size.x / bar.points().x;
    let y = bar.size.y / 2.0 - room + above.unwrap_or(0.0) + toast.size.y / 2.0;
    bar.pose * Mat4::from_translation(Vec3::new(0.0, y, 0.0))
}

/// How far a held panel can be pushed back or pulled in, as a share of its
/// usual distance: the library goes from 1 m to 3 m.
const FURTHER: std::ops::RangeInclusive<f32> = -1.0 / 3.0..=1.0;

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

/// How far the library panel, the adjust panel and the control bar sit,
/// before being pushed back or pulled in.
const LIBRARY_DISTANCE: f32 = 1.5;
const ADJUST_DISTANCE: f32 = 1.15;
const BAR_DISTANCE: f32 = 1.05;

/// Where `panel`'s turn and tilt are kept.
fn turn_of(offsets: &mut crate::settings::PanelOffsets, panel: usize) -> &mut [f32; 2] {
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
    offsets: &crate::settings::PanelOffsets,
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
        steady: crate::input::controls::Steady::start(if tilts { h.trigger } else { h.squeeze }),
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
fn panel_distance_factor(
    offsets: &crate::settings::PanelOffsets,
    panel: usize,
    kb_on_bar: bool,
) -> f32 {
    let slot = match panel {
        TRACKS | CLOCK | SKIP | TOAST => further_slot(BAR),
        KEYBOARD if kb_on_bar => further_slot(BAR),
        _ => further_slot(panel),
    };
    slot.map_or(1.0, |i| 1.0 + offsets.further[i])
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

/// Degrees left of forward where the performance overlay starts: just clear of
/// the library panel and the control bar, given their widths and its own.
fn perf_start_yaw(library: f32, bar: f32, perf: f32) -> f32 {
    let half = |width: f32, distance: f32| (width / 2.0 / distance).atan().to_degrees();
    half(library, LIBRARY_DISTANCE).max(half(bar, BAR_DISTANCE)) + 2.0 + half(perf, PERF_DISTANCE)
}

/// The overlay's rows for the open video; none without a picture.
fn perf_video(
    p: &Playback,
    st: &fp_media::Stats,
    on_network: bool,
    readings: &crate::perf::Readings,
    hardware_decoding: bool,
) -> Option<ui::perf::Video> {
    use ui::perf::VideoState;
    let v = p.player.info().video_stream()?;
    let (decoder, _) = ui::player::stream_info_labels(v, st, hardware_decoding);
    let state = match p.player.state() {
        PlayerState::Playing => VideoState::Playing(readings.video_fps()),
        PlayerState::Paused => VideoState::Paused,
        PlayerState::Buffering => VideoState::Buffering,
        PlayerState::Ended | PlayerState::Failed => VideoState::Ended,
    };
    let mb_s = readings.mb_per_s();
    Some(ui::perf::Video {
        state,
        film_fps: v.fps as f32,
        dropped: st.frames_dropped,
        stalls: st.stalls,
        stuttered: readings.stuttered(),
        decoder,
        buffer: (st.read_ahead.0 as f32, st.read_ahead.1 as f32),
        read_to_end: st.read_to_end,
        network: on_network.then(|| ui::perf::Network {
            mb_s,
            idle: (st.read_enough || st.read_to_end) && mb_s.is_none_or(|m| m < 0.05),
            retries: readings.retries(),
            retried: readings.retried(),
        }),
        last_jump: st.last_jump.map(|j| ui::perf::LastJump {
            skip: j.skip,
            picture_s: j.picture.as_secs_f32(),
            first_read_s: j.first_read.map(|d| d.as_secs_f32()),
        }),
    })
}

/// Where the head at `at`, turned `rot`, is among surround sound's
/// speakers: in a cinema's seats, given with its pose and its screen's size,
/// when they stand `on_walls`, or else, as in a cinema without walls, with
/// the speakers around it and the front ones towards the picture, `picture`
/// being its anchor (turned as the picture is).
fn listener(
    cinema: Option<(CinemaRoom, Mat4, u8)>,
    on_walls: bool,
    picture: Mat4,
    at: Vec3,
    rot: Quat,
) -> surround::Listener {
    let turned = |to: Mat4| (to.to_scale_rotation_translation().1.inverse() * rot).to_array();
    if let Some((room, pose, size)) = cinema
        && let Some(walls) = room.walls().filter(|_| on_walls)
    {
        return surround::Listener {
            position: pose.inverse().transform_point3(at).to_array(),
            rotation: turned(pose),
            stage: surround::Stage::Cinema(surround::Cinema {
                screen_centre: room.screen_centre(size).to_array(),
                screen_width: room.screen_width(size),
                side_wall_x: walls.side_x,
                back_wall_z: walls.back_z,
                ceiling_y: walls.ceiling_y,
                front_seat: room.seat(1).to_array(),
                back_seat: room.seat(room.rows()).to_array(),
            }),
        };
    }
    surround::Listener {
        position: [0.0; 3],
        rotation: turned(cinema.map_or(picture, |(_, pose, _)| pose)),
        stage: surround::Stage::Around,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sound_hears_from_the_seat_in_the_cinema() {
        let room = CinemaRoom::Classic;
        if !room.is_available() {
            return;
        }
        let seat = room.seat(3);
        let viewer = Mat4::from_translation(Vec3::new(1.0, 1.6, 2.0));
        let pose = room.pose(viewer, seat);
        // The head where the viewer is, looking at the screen: in the
        // room, at the seat's eyes and turned to face -Z.
        let towards = (pose.transform_point3(room.screen_centre(1)) - Vec3::new(1.0, 1.6, 2.0))
            .with_y(0.0)
            .normalize();
        let rot = Quat::from_rotation_arc(Vec3::NEG_Z, towards);
        let hears = |on_walls| {
            let at = Vec3::new(1.0, 1.6, 2.0);
            listener(Some((room, pose, 1)), on_walls, viewer, at, rot)
        };
        let l = hears(true);
        assert!(Vec3::from_array(l.position).distance(seat) < 1e-3, "{l:?}");
        let ahead = Quat::from_array(l.rotation) * Vec3::NEG_Z;
        let to_screen = (room.screen_centre(1) - seat).with_y(0.0).normalize();
        assert!(ahead.dot(to_screen) > 0.999, "{ahead} {to_screen}");
        // Off the walls, every seat hears the same, still towards the screen.
        let same = hears(false);
        assert_eq!(
            (same.stage, same.position),
            (surround::Stage::Around, [0.0; 3])
        );
        assert_eq!(same.rotation, l.rotation);
    }

    #[test]
    fn the_sound_turns_with_the_picture_outside_the_cinema() {
        // A picture turned 40° left, the head turned 40° left: facing it.
        let turn = Quat::from_rotation_y(40f32.to_radians());
        let l = listener(None, true, Mat4::from_quat(turn), Vec3::ZERO, turn);
        let ahead = Quat::from_array(l.rotation) * Vec3::NEG_Z;
        assert!(ahead.dot(Vec3::NEG_Z) > 0.999, "{ahead}");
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
    fn the_dot_shows_wherever_show_controls_does() {
        let mut wake = growing_panel(WAKE_PX, WAKE_PX[0] as f32 * BAR_M_PER_PX, 1.25);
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
    fn recentering_brings_the_browse_panel_back_in_front_however_it_was_moved() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().expect("library"));
        app.offsets.main = [20.0, 5.0];
        app.offsets.raised[0] = 0.3;
        app.offsets.further[0] = 0.5;
        app.recenter();
        assert_eq!((app.offsets.main, app.offsets.raised[0]), ([0.0; 2], 0.0));
        assert_eq!(app.offsets.further[0], 0.5, "as far away as it was put");
        assert_eq!(app.settings.panel_offsets, app.offsets);
    }

    #[test]
    fn put_back_without_a_video_brings_the_browse_panel_back() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().expect("library"));
        app.offsets.main = [20.0, 5.0];
        app.offsets.further[0] = 0.5;
        app.offsets.raised[0] = 0.3;
        app.settings.panel_offsets = app.offsets;
        assert!(app.playback.is_none());
        app.apply(Action::ResetPlacement);
        assert_eq!(app.offsets, Default::default());
        assert_eq!(app.settings.panel_offsets, Default::default());
    }

    #[test]
    fn the_library_stays_away_while_next_opens_with_the_controls_hidden() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().expect("library"));
        app.ui_visible = false;
        app.open_hidden = true;
        app.ui.opening = Some("Next video".into());
        app.update_visibility();
        assert!(!app.panels[MAIN].visible);
        // Woken meanwhile.
        app.ui_visible = true;
        app.update_visibility();
        assert!(app.panels[MAIN].visible);
        // Failed: the library says why.
        app.ui_visible = false;
        app.ui.opening = None;
        app.update_visibility();
        assert!(app.panels[MAIN].visible);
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
        app.offsets.further[0] = 1.0;
        app.place_panels(Mat4::IDENTITY, None);
        assert!((distance(&app) - 3.0).abs() < 1e-3);
        // Pulled in while held, it stops at 1 m.
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].squeeze = 1.0;
        hands[1].stick = Vec2::new(0.0, -1.0);
        app.panel_drag = Some(panel_drag(
            &app.offsets,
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
        app.offsets.bar = [0.0, BAR_DOWN_DEG];
        assert!(beside(&mut app).abs_diff_eq(lower, 1e-4));
        // The bar moved straight, or turned aside, takes it along.
        app.offsets.raised[2] = 0.1;
        assert!(beside(&mut app).abs_diff_eq(lower, 1e-4));
        app.offsets.bar = [10.0, -5.0];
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
        let up = app.offsets.raised[0];
        let want = crate::input::controls::rise(plane, -7.0, 3.0);
        assert!((up - want).abs() < 1e-3, "{up} {want}");
        assert_eq!(app.offsets.main[1], 0.0, "upright");
        // With the trigger, it tilts from there instead.
        hands[1].trigger = 1.0;
        hold(&mut app, &hands, None);
        hands[1].aim = aimed(13.0);
        hold(&mut app, &hands, None);
        assert!(
            (app.offsets.main[1] - 10.0).abs() < 1e-2,
            "{:?}",
            app.offsets.main
        );
        assert_eq!(app.offsets.raised[0], up, "as high");
        // Let go, it stays.
        hands[1].squeeze = 0.0;
        hold(&mut app, &hands, None);
        assert!(app.panel_drag.is_none());
        assert_eq!(app.settings.panel_offsets, app.offsets);
    }

    #[test]
    fn a_slow_open_with_the_controls_hidden_says_so_where_toasts_show() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().expect("library"));
        app.ui_visible = false;
        app.open_hidden = true;
        app.ui.opening = Some("Next video".into());
        app.open_started = Instant::now();
        app.update_visibility();
        assert!(!app.panels[TOAST].visible, "a quick open shows nothing");
        app.open_started = Instant::now() - SLOW_OPEN;
        app.update_visibility();
        assert!(app.panels[TOAST].visible);
        assert!(!app.panels[MAIN].visible);
        // With the controls up, the library says it instead.
        app.open_hidden = false;
        app.update_visibility();
        assert!(!app.panels[TOAST].visible);
        assert!(app.panels[MAIN].visible);
    }

    #[test]
    fn styled_subtitles_are_drawn_for_one_eyes_picture() {
        use fp_core::format::StereoLayout as S;
        let at = |s, size| eye_picture(s, size, 1.0, 0);
        assert_eq!(at(S::Mono, (1920, 1080)), ((1920, 1080), (1920, 1080)));
        // Full side by side and top-bottom: half the frame each.
        assert_eq!(
            at(S::SideBySide, (3840, 1080)),
            ((1920, 1080), (1920, 1080))
        );
        assert_eq!(at(S::TopBottom, (1920, 2160)), ((1920, 1080), (1920, 1080)));
        // Half: each eye stored squeezed, shown at the frame's shape.
        assert_eq!(
            at(S::HalfSideBySide, (1920, 1080)),
            ((1920, 1080), (960, 1080))
        );
        assert_eq!(
            at(S::HalfTopBottom, (1920, 1080)),
            ((1920, 1080), (1920, 540))
        );
        // Anamorphic and turned.
        assert_eq!(
            eye_picture(S::Mono, (720, 480), 1.5, 0),
            ((1080, 480), (720, 480))
        );
        assert_eq!(
            eye_picture(S::Mono, (1920, 1080), 1.0, 90),
            ((1080, 1920), (1080, 1920))
        );
    }

    #[test]
    fn your_room_dims_as_dark_as_it_looks() {
        assert_eq!(room_shade(0.0, 0.0), 0.0, "untouched at 0%");
        assert_eq!(room_shade(1.0, 0.0), 1.0, "black at 100%");
        assert_eq!(room_shade(1.0, 1.0), 0.0, "back with the lights up");
        assert!((room_shade(0.5, 0.0) - 0.782).abs() < 1e-3);
        assert_eq!(room_shade(0.5, 0.5), room_shade(0.25, 0.0));
    }

    #[test]
    fn house_lights_dim_for_playback_hold_through_buffering_and_rise_on_pause() {
        let mut cinema = Cinema::default();
        let at = |c: &mut Cinema, state, frame, dt| c.lights_at(state, frame, dt, 1.4);
        assert_eq!(at(&mut cinema, PlayerState::Buffering, false, 0.5), 1.0);
        assert_eq!(at(&mut cinema, PlayerState::Playing, false, 0.7), 1.0);
        assert!((at(&mut cinema, PlayerState::Playing, true, 0.7) - 0.5).abs() < 1e-6);
        assert!((at(&mut cinema, PlayerState::Buffering, true, 0.5) - 0.5).abs() < 1e-6);
        assert_eq!(at(&mut cinema, PlayerState::Playing, true, 0.7), 0.0);
        assert!((at(&mut cinema, PlayerState::Paused, true, 0.35) - 0.5).abs() < 1e-6);
        assert_eq!(at(&mut cinema, PlayerState::Ended, true, 1.0), 1.0);
        // Dimming over 8 s takes as long; coming back up doesn't change.
        assert!((cinema.lights_at(PlayerState::Playing, true, 2.0, 8.0) - 0.75).abs() < 1e-6);
        assert!((cinema.lights_at(PlayerState::Paused, true, 0.07, 8.0) - 0.85).abs() < 1e-6);
    }

    #[test]
    fn subtitles_grow_up_from_their_bottom_and_keep_their_angles_at_any_depth() {
        use fp_core::view::ViewSettings;
        let s = ViewSettings::default();
        let bottom = |(d, size, y): (f32, Vec2, f32)| ((y - size.y / 2.0) / d).atan().to_degrees();
        let width = |(d, size, _): (f32, Vec2, f32)| size.x / d;
        let usual = subtitle_placement(&s);
        assert!((bottom(usual) - s.subtitle_height).abs() < 1e-3);

        let big = subtitle_placement(&ViewSettings {
            subtitle_size: 2.0,
            ..s
        });
        assert!((width(big) - 2.0 * width(usual)).abs() < 1e-5);
        assert!((bottom(big) - bottom(usual)).abs() < 1e-3);

        let far = subtitle_placement(&ViewSettings {
            subtitle_distance: 8.0,
            ..s
        });
        assert!((width(far) - width(usual)).abs() < 1e-5);
        assert!((bottom(far) - bottom(usual)).abs() < 1e-3);

        let raised = subtitle_placement(&ViewSettings {
            subtitle_height: 5.0,
            ..s
        });
        assert!((bottom(raised) - 5.0).abs() < 1e-3);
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
    fn the_performance_overlay_starts_in_view_and_clear_of_the_other_panels() {
        let half = |width: f32, distance: f32| (width / 2.0 / distance).atan().to_degrees();
        let library = floating_panel([1600, 1000], 1.8, 1.25);
        for scale in [0.8, 1.0, 1.5] {
            let mut bar = growing_panel(BAR_PX, BAR_PX[0] as f32 * BAR_M_PER_PX, 1.25);
            let mut perf = perf_panel();
            bar.set_scale(scale);
            perf.set_scale(scale);
            let yaw = perf_start_yaw(library.size.x, bar.size.x, perf.size.x);
            let inner = yaw - half(perf.size.x, PERF_DISTANCE);
            assert!(inner > half(library.size.x, 1.5), "{scale}: {inner}");
            assert!(inner > half(bar.size.x, 1.05), "{scale}: {inner}");
            if scale == 1.0 {
                let outer = yaw + half(perf.size.x, PERF_DISTANCE);
                assert!(outer < 55.0, "{outer}° is beyond the edge of the view");
            }
        }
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
