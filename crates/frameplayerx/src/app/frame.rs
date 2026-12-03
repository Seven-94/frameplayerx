//! Each frame: where the panels go, painting them, and what the compositor
//! draws.

use super::*;
use crate::skips::Offer;
use crate::styled_subtitles::StyledSubtitles;
use fp_media::ass::Drawn;
use fp_render::CinemaParams;
use fp_render::SubtitleOverlay;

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
    /// The house lights `dt` seconds on: going down over `dim_secs` while a
    /// video plays, up when it stops, held while it buffers.
    fn lights_at(&mut self, state: PlayerState, has_frame: bool, dt: f32, dim_secs: f32) -> f32 {
        let dt = dt.max(0.0);
        match state {
            PlayerState::Playing if has_frame => {
                self.lights = (self.lights - dt / dim_secs).max(0.0);
            }
            PlayerState::Playing | PlayerState::Buffering => {}
            PlayerState::Paused | PlayerState::Ended | PlayerState::Failed => {
                self.lights = (self.lights + dt / 0.7).min(1.0);
            }
        }
        self.lights
    }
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
            && (p.settings.yaw, p.settings.pitch) != (0.0, 0.0)
        {
            // Its place isn't kept with the video, so nothing is left to save.
            p.settings.yaw = 0.0;
            p.settings.pitch = 0.0;
        }
    }

    /// The visible panel with a text field in focus.
    pub(super) fn keyboard_target(&self) -> Option<usize> {
        [MAIN, ADJUST, TRACKS]
            .into_iter()
            .find(|&i| self.panels[i].visible && self.panels[i].wants_keyboard())
    }

    /// The floating keyboard shows under a text field being typed in, unless
    /// a keyboard with letter keys is connected to type with.
    pub(super) fn floating_keyboard_wanted(&self) -> bool {
        self.keyboard_target().is_some() && !self.ui.km_status.keyboard
    }

    /// Squeezing a grip on the library panel, the control bar, the adjust
    /// panel or the performance overlay moves it round the viewer with that
    /// hand; where it is let go is saved: the bar's relative to a flat screen,
    /// the adjust panel's relative to the bar, so each goes along when what it
    /// is placed from moves. Squeezing one on the keyboard moves the panel it
    /// types into, and the keyboard with it; on the audio and subtitles
    /// picker, the bar it sits on. The picture itself is dragged with grip
    /// and trigger (see `controls`).
    pub(super) fn move_panels(
        &mut self,
        grab: Option<(usize, usize)>,
        hands: &[Hand; 2],
        anchor: Mat4,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) {
        use crate::controls::{GRIP, angles, wrap};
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
            rotation(self.picture_anchor(anchor))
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
            let start = match panel {
                MAIN => self.offsets.main,
                ADJUST => self.offsets.adjust,
                PERF => self.offsets.perf,
                _ => self.offsets.bar,
            };
            self.panel_drag = Some(PanelDrag {
                panel,
                hand,
                start: angles(rot, frame_of(panel)),
                from: start,
            });
            buzz.push((hand, 0.3, 14));
        }
        let Some(PanelDrag {
            panel,
            hand,
            start: (y0, p0),
            from: [oy, op],
        }) = self.panel_drag
        else {
            return;
        };
        let h = &hands[hand];
        if h.squeeze > GRIP * 0.6 {
            if let Some((_, rot)) = h.aim {
                let (y, p) = angles(rot, frame_of(panel));
                let yaw = wrap(oy + wrap(y - y0));
                let to = [yaw, (op + p - p0).clamp(-45.0, 45.0)];
                match panel {
                    MAIN => self.offsets.main = to,
                    ADJUST => self.offsets.adjust = to,
                    PERF => self.offsets.perf = to,
                    _ => self.offsets.bar = to,
                }
                self.last_activity = Instant::now();
            }
        } else {
            self.panel_drag = None;
            self.settings.panel_offsets = self.offsets;
        }
    }

    pub fn frame(&mut self, renderer: &mut Renderer, input: FrameInput) -> FrameOutput {
        self.update();
        if input.recentred {
            self.recenter();
            self.mouse.reseed_on_recenter();
        }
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
        let mouse_frame = self.mouse.begin_frame(
            &input.hands,
            &km_events,
            self.settings.keyboard_mouse.pointer_speed,
            self.settings.keyboard_mouse.natural_scroll,
        );
        if self.settings.hands_free != self.hands_free_ui {
            self.hands_free_ui = self.settings.hands_free;
            for panel in &mut self.panels {
                hands_free::set_enabled(&panel.ctx, self.hands_free_ui);
                panel.request_repaint();
            }
        }
        let head = self.head_pointer.aim(
            input.head_aim.filter(|_| self.hands_free_ui),
            &input.hands,
            self.pointer.pressed().is_some()
                || self.panel_drag.is_some()
                || self.mouse.is_dragging_panel()
                || mouse_frame.busy,
            input.dt,
        );
        let anchor = self.anchor(&input);
        let eye = input.head.map(|h| h.0).unwrap_or(anchor.w_axis.truncate());
        self.update_visibility();
        let kb_target = self.keyboard_target();
        self.panels[KEYBOARD].visible = self.floating_keyboard_wanted();
        self.place_panels(anchor, kb_target);
        self.panels[WAKE].visible = self.playback.is_some()
            && !self.ui_visible
            && head.is_some_and(|h| looks_near(h, &self.panels[WAKE], WAKE_REVEAL_DEG));
        for (strip, &owner) in self.scroll_strips.iter_mut().zip(&SCROLLED) {
            let owner = &self.panels[owner];
            strip.visible =
                head.is_some() && owner.visible && !hands_free::lists(&owner.ctx).is_empty();
        }
        let mut buzz = Vec::new();
        let head_hit = self.route_input(&input, anchor, head, mouse_frame, &km_events, &mut buzz);
        self.panels[KEYBOARD].visible = self.floating_keyboard_wanted();
        // Faint until the dot is on it.
        self.panels[WAKE].opacity = if head_hit.is_some_and(|(i, _)| i == WAKE) {
            1.0
        } else {
            0.4
        };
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

    /// Background work, remote commands and saving the open video's state.
    fn update(&mut self) {
        self.poll_jobs();
        // Up next plays on with Autoplay; Loop video keeps to the one
        // playing.
        if self
            .playback
            .as_ref()
            .is_some_and(|p| p.player.state() == PlayerState::Ended)
        {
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
        let mut jumped = false;
        if let Some(p) = &mut self.playback {
            p.save_progress(&self.services.library, false);
            p.sync_watch();
            p.save_key(&self.services.library, false);
            p.watch_decoding(self.settings.hardware_decoding);
            let (skipping, finished) = p.poll_damage_skip();
            self.ui.skipping_damaged = skipping;
            jumped = finished;
        } else {
            self.ui.skipping_damaged = false;
        }
        if self.ui.skipping_damaged != was_skipping {
            self.panels[TOAST].request_repaint();
        }
        // The control bar's pill counts what was skipped.
        if jumped {
            self.panels[BAR].request_repaint();
        }
        self.publish_status();
        self.publish_details();
    }

    /// What the server's intro, recap and credits markers offer at this
    /// moment; the series' next episode plays once its countdown runs out.
    fn update_skip(&mut self) {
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
                // does the start with hands-free navigation, which reaches
                // only what is in front of the head.
                self.anchor = Some(if self.anchor.is_some() || self.settings.hands_free {
                    anchor_facing(pos, rot)
                } else {
                    anchor_from_head(pos, rot)
                });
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
            && !self.settings.hands_free
            && self.panel_drag.is_none()
            && self
                .playback
                .as_ref()
                .is_none_or(|p| p.format.projection == Projection::Flat)
    }

    /// The picture: what its yaw and pitch turn (by dragging it, or the
    /// Position sliders). A flat screen and the subtitles are placed from
    /// it; a 180°/360° picture turns the same way. A flat screen starts
    /// upright, straight ahead at eye height.
    fn picture_anchor(&self, anchor: Mat4) -> Mat4 {
        match &self.playback {
            Some(p) => {
                let s = p.shown_settings(&self.settings.default_view);
                turned_with_picture(anchor, s.yaw, s.pitch)
            }
            None => anchor,
        }
    }

    /// The player, which the control bar is placed from (see
    /// [`player_frame`]).
    fn player_anchor(&self, anchor: Mat4) -> Mat4 {
        self.player_turned(anchor, self.offsets.bar)
    }

    /// [`player_frame`] for the playing video, then turned `bar`.
    fn player_turned(&self, anchor: Mat4, bar: [f32; 2]) -> Mat4 {
        match &self.playback {
            Some(p) => {
                let s = p.shown_settings(&self.settings.default_view);
                let flat = p.format.projection == Projection::Flat;
                player_frame(anchor, flat, [s.yaw, s.pitch], bar)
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
        let browser = !playing || (self.ui_visible && self.show_browser);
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
        }
        self.panels[CLOCK].visible = self.panels[BAR].visible;
        let over_video = playing && !browser;
        let live = self
            .ui
            .toast
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed().as_secs_f32() < VIDEO_TOAST_SECS);
        self.panels[TOAST].visible = over_video && (live || self.ui.skipping_damaged);
        self.panels[SKIP].visible = over_video && self.ui.skip.is_some();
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
        // To the right, clear of the control bar's end as it grows with the
        // interface size.
        let half_angle = |w: f32| (w / 2.0 / 1.05).atan().to_degrees();
        let bar = &self.panels[BAR];
        let beside = -52.0 - (half_angle(bar.size.x) - half_angle(bar.base_size().x));
        let [my, mp] = self.offsets.main;
        let [ay, ap] = self.offsets.adjust;
        self.panels[MAIN].pose = place_below(anchor, my, mp, 1.5, BELOW_DEG);
        self.panels[BAR].pose = place(bar_anchor, 0.0, 1.05, -0.32, 22.0);
        // Above the picture, clear of what you watch: a default screen's top
        // edge is about 23° up.
        self.panels[WAKE].pose =
            place_around(self.player_turned(anchor, [0.0; 2]), 0.0, 30.0, 1.05, 0.0);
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
        self.panels[ADJUST].pose = place_around(adjust_anchor, beside + ay, ap, 1.15, 0.0);
        // The keyboard sits below the panel it types into, turned with it, so
        // it is where that panel was moved to.
        let (kb_from, [ky, kp]) = match kb_target {
            Some(ADJUST) => (adjust_anchor, [beside + ay, ap]),
            Some(_) => (anchor, [my, mp - BELOW_DEG]),
            None => (anchor, [0.0, 0.0]),
        };
        let kb_anchor = place_around(kb_from, ky, kp, 0.0, 0.0);
        self.panels[KEYBOARD].pose = if kb_target == Some(TRACKS) {
            let bar = &self.panels[BAR];
            bar.pose
                * Mat4::from_translation(Vec3::new(
                    0.0,
                    -(bar.size.y + self.panels[KEYBOARD].size.y) / 2.0,
                    0.03,
                ))
        } else {
            place(kb_anchor, 0.0, 0.95, -0.55, 35.0)
        };
        // From the same point as the library panel, so it stays in the room or
        // follows along with the menus.
        let start = perf_start_yaw(
            self.panels[MAIN].size.x,
            self.panels[BAR].size.x,
            self.perf.size.x,
        );
        let [py, pp] = self.offsets.perf;
        self.perf.pose = place_around(anchor, start + py, pp, PERF_DISTANCE, 0.0);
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
        mouse_frame: crate::mouse::MouseFrame,
        km_events: &[crate::evdev::KmEvent],
        buzz: &mut Vec<(usize, f32, i64)>,
    ) -> Option<(usize, egui::Pos2)> {
        self.pointer.rays_shown = self.any_ui();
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
            self.controller(input, hit.is_some(), false, anchor, buzz);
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
                &mut outside_cmds,
            );
            self.controller(input, over_ui, false, anchor, buzz);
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
        self.move_panels(routed.grab, &input.hands, anchor, buzz);
        if let Some(hand) = routed.pressed {
            buzz.push((hand, 0.2, 8));
        }
        let over_ui = routed.over_ui || self.panel_drag.is_some();
        self.controller(input, over_ui, routed.click_outside, anchor, buzz);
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
            rotation(self.picture_anchor(anchor))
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

    /// Counts the head's hold on what its dot is on (`hit`), now that the
    /// panel's pass has seen it there. A hold or a press there keeps the
    /// controls up, as a controller's ray moving on them does.
    fn hold_head(&mut self, head: Option<(Vec3, Quat)>, hit: Option<(usize, egui::Pos2)>, dt: f32) {
        let panels = &mut pointable(&mut self.panels, &mut self.perf, &mut self.scroll_strips);
        let Some(head) = head else {
            self.head_pointer.reset(panels);
            return;
        };
        let secs = self.settings.hands_free_hold_secs;
        let pressed = self.head_pointer.hold(panels, head, hit, dt, secs);
        if pressed || self.head_pointer.holding() {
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
        if self.thumbs.poll(&self.panels[MAIN].ctx) {
            self.panels[MAIN].request_repaint();
        }
        if self.skip_thumbs.poll(&self.panels[SKIP].ctx) {
            self.panels[SKIP].request_repaint();
        }
        // Paint the keyboard first so a pressed key's text reaches its target
        // panel and paints on the same frame.
        if let Some(target) = kb_target {
            let mut events = Vec::new();
            let mut close = false;
            let shift = &mut self.ui.keyboard_shift;
            let symbols = &mut self.ui.keyboard_symbols;
            if self.panels[KEYBOARD].needs_paint() {
                let r = self.panels[KEYBOARD].paint(renderer, input.time, |ctx| {
                    let (e, c) = ui::keyboard::keyboard(ctx, shift, symbols);
                    events = e;
                    close = c;
                });
                if let Err(e) = r {
                    log::error!("painting the keyboard: {e}");
                }
            }
            for e in events {
                self.panels[target].push(e);
            }
            if close {
                self.panels[target].push(escape());
            }
        }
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
        if passthrough {
            video.background = [0.0; 4];
        }
        let anchor_rot = anchor.to_scale_rotation_translation().1;
        let player = self.picture_anchor(anchor);
        let mut showing = false;
        if let (Some(p), Some(mut s)) = (&self.playback, shown) {
            frame = p.player.current_frame();
            video.format = p.format;
            video.screen_pose = place(player, 0.0, s.screen_distance, 0.0, 0.0);
            video.anchor = anchor_rot;
            let mut subtitles = player;
            // Only the room this video wants stays in memory, and it is read
            // while the video opens, to be ready when it shows.
            renderer.keep_cinema(p.wanted_room(&self.settings));
            if let Some(room) = p.room_to_load(&self.settings, input.passthrough_available) {
                renderer.load_cinema(room);
            }
            if let Some(v) = p.player.info().video_stream() {
                video.rotation = v.rotation;
                video.pixel_aspect = v.pixel_aspect as f32;
                if let Some(room) = p.cinema_room(&self.settings, input.passthrough_available) {
                    showing = true;
                    let seat = room.seat(p.cinema_row(&self.settings));
                    let pose = room.pose(player, seat);
                    let house = self.settings.house_lights;
                    let lights = self.cinema.lights_at(
                        p.player.state(),
                        frame.is_some(),
                        input.dt,
                        house.dim_secs,
                    );
                    let curvature = room.curvature(p.cinema_curvature(&self.settings));
                    video.cinema = Some(CinemaParams {
                        room,
                        pose,
                        lights,
                        lights_down: house.playing,
                        curvature,
                    });
                    video.screen_pose = pose * Mat4::from_translation(room.screen_centre());
                    // Below the screen's middle as below a flat screen's, and
                    // never behind the screen.
                    let to = room.screen_centre() - seat;
                    let flat = Vec2::new(to.x, to.z).length();
                    subtitles = player * Mat4::from_rotation_x(to.y.atan2(flat));
                    s.subtitle_distance = s.subtitle_distance.min(flat);
                }
            }
            video.settings = s;
            if let Some((_, rot)) = input.head {
                let rel = anchor_rot.inverse() * rot;
                p.player.set_head_orientation(rel.to_array());
            }
            self.subtitles(renderer, input.time, subtitles, &s);
        } else {
            self.subs.visible = false;
            self.hide_styled(renderer);
        }
        if !showing {
            self.cinema = Cinema::default();
        }
        self.cinema.showing = showing;
        // Once the video plays, so the second read doesn't hold up its start.
        if frame.is_some()
            && let Some(p) = &mut self.playback
            && p.wants_backdrop(&self.settings.default_view)
        {
            let duration = p.player.duration();
            p.backdrop.start(self.services.opener.clone(), duration);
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
        order.sort_by(|(_, a), (_, b)| distance(b).total_cmp(&distance(a)));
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
            .and_then(|v| crate::subtitles::StereoSubs::of(v, &p.format, s.swap_eyes));
        self.subs_split = stereo.is_some();
        let key: String = cues
            .iter()
            .map(|c| format!("{}|{}|{};", c.start, c.text, c.bitmaps.len()))
            .chain(stereo.map(|s| format!("{s:?}")))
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
    let eyes = crate::subtitles::StereoSubs {
        layout: stereo,
        canvas: size,
        swap_eyes: false,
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

/// Degrees left of forward where the performance overlay starts: just clear of
/// the library panel and the control bar, given their widths and its own.
fn perf_start_yaw(library: f32, bar: f32, perf: f32) -> f32 {
    let half = |width: f32, distance: f32| (width / 2.0 / distance).atan().to_degrees();
    half(library, 1.5).max(half(bar, 1.05)) + 2.0 + half(perf, PERF_DISTANCE)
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

#[cfg(test)]
mod tests {
    use super::*;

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
