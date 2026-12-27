//! Controller commands that are not pointing at a panel.

use super::*;
use crate::input::controls::{Cmd, Context};
use crate::playback::NextAudio;

impl App {
    /// DeoVR-style controller bindings (see controls.rs).
    pub(super) fn controller(
        &mut self,
        input: &FrameInput,
        over_ui: bool,
        (click_outside, grip_outside): (bool, Option<usize>),
        anchor: Mat4,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) {
        let h = input.hands;
        let playing = self.playback.is_some();
        let anchor_rot = anchor.to_scale_rotation_translation().1;
        let holding = [
            self.panel_drag.as_ref().map(|d| d.hand),
            self.screen_resize.as_ref().map(|r| r.hand),
        ];
        let cmds = self.controls.update(
            &h,
            anchor_rot,
            Context {
                over_ui,
                click_outside,
                grip_outside,
                playing,
                movable: self.screen_movable() && self.pointer.rays_shown,
                holding: [0, 1].map(|i| holding.contains(&Some(i))),
                dt: input.dt,
            },
            &self.settings.controls,
        );
        // Taking hold of the screen buzzes as taking a panel does.
        if let Some(hand) = grip_outside
            && cmds.contains(&Cmd::MoveBegin)
        {
            buzz.push((hand, 0.3, 14));
        }
        self.track_activity(&h, over_ui, !cmds.is_empty());
        for c in cmds {
            self.run_cmd(c, input, buzz);
        }
    }

    /// Physical keyboard, mouse and gamepad shortcuts, remap capture, and
    /// text-field routing.
    pub(super) fn keyboard_and_mouse(
        &mut self,
        input: &FrameInput,
        events: &[crate::input::evdev::KmEvent],
        mut cmds: Vec<crate::input::mouse::KmCmd>,
        over_ui: bool,
        raw_wheel_dy: f32,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) {
        use crate::input::evdev::KmEvent;
        use crate::input::km_bindings::{InputBind, KeyCode, Modifiers};

        let on_km_settings = self.panels[MAIN].visible
            && self.ui.screen == Screen::Settings
            && self.ui.settings_tab == ui::SettingsTab::BluetoothUsb;
        if !on_km_settings {
            self.ui.km_listening = None;
        }

        if let Some(target_action) = self.ui.km_listening {
            self.km_controls.clear();
            if let Some(bind) = events.iter().find_map(KmEvent::pressed) {
                self.ui.km_listening = None;
                // Esc cancels, as a keyboard user expects.
                let cancel = bind == InputBind::key(KeyCode::Escape);
                let moved = (!cancel)
                    .then(|| self.settings.keyboard_mouse.bind(target_action, bind))
                    .flatten();
                if let Some(prev) = moved {
                    self.ui.toast(tr!(
                        "toast-km-rebound",
                        input = bind.label(self.ui.km_status.gamepad.unwrap_or_default()),
                        action = prev.label()
                    ));
                }
                self.panels[MAIN].request_repaint();
                self.last_activity = Instant::now();
            }
            for km_cmd in cmds {
                self.run_km_cmd(km_cmd, input, buzz);
            }
            return;
        }

        if let Some(target) = self.keyboard_target() {
            self.km_controls.clear_keys();
            let mut rest = Vec::new();
            for ev in events {
                match ev {
                    KmEvent::Key {
                        code,
                        mods,
                        pressed,
                        repeat,
                        text,
                    } => {
                        self.last_activity = Instant::now();
                        if *pressed && self.compose_key(target, *code, *mods, text.as_deref()) {
                            continue;
                        }
                        if *pressed && *code == KeyCode::Escape && mods.is_empty() {
                            self.panels[target].push(escape());
                            continue;
                        }
                        if *pressed
                            && *mods == Modifiers::CTRL
                            && self.clipboard_key(target, *code, *repeat)
                        {
                            continue;
                        }
                        if let Some(ekey) = code.to_egui_key() {
                            self.panels[target].push(egui::Event::Key {
                                key: ekey,
                                physical_key: None,
                                pressed: *pressed,
                                repeat: *repeat,
                                modifiers: mods.to_egui(),
                            });
                        }
                        if *pressed && let Some(t) = text {
                            self.panels[target].push(egui::Event::Text(t.clone()));
                        }
                    }
                    other => rest.push(other.clone()),
                }
            }
            let playing = self.playback.is_some();
            cmds.extend(self.km_controls.update(
                &rest,
                &self.settings.keyboard_mouse,
                playing,
                over_ui,
                raw_wheel_dy,
                input.dt,
            ));
            if !cmds.is_empty() {
                self.last_activity = Instant::now();
            }
            for km_cmd in cmds {
                self.run_km_cmd(km_cmd, input, buzz);
            }
            return;
        }

        let playing = self.playback.is_some();
        if !playing && self.panels[MAIN].visible {
            for ev in events {
                if let KmEvent::Key {
                    code,
                    mods,
                    pressed: true,
                    ..
                } = *ev
                    && mods.is_empty()
                {
                    let delta = match code {
                        KeyCode::Up => Some(60.0),
                        KeyCode::Down => Some(-60.0),
                        KeyCode::PageUp => Some(self.panels[MAIN].points().y * 0.8),
                        KeyCode::PageDown => Some(-self.panels[MAIN].points().y * 0.8),
                        _ => None,
                    };
                    if let Some(dy) = delta {
                        self.panels[MAIN].push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0.0, dy),
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                }
            }
        }

        cmds.extend(self.km_controls.update(
            events,
            &self.settings.keyboard_mouse,
            playing,
            over_ui,
            raw_wheel_dy,
            input.dt,
        ));
        if !cmds.is_empty() {
            self.last_activity = Instant::now();
        }
        for km_cmd in cmds {
            self.run_km_cmd(km_cmd, input, buzz);
        }
    }

    fn run_km_cmd(
        &mut self,
        cmd: crate::input::mouse::KmCmd,
        input: &FrameInput,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) {
        match cmd {
            crate::input::mouse::KmCmd::Control(c) => self.run_cmd(c, input, buzz),
            crate::input::mouse::KmCmd::Scroll(points) => {
                if let Some(i) = self.pointer.hovered() {
                    let pointable = frame::pointable(
                        &mut self.panels,
                        &mut self.perf.panel,
                        &mut self.scroll_strips,
                    );
                    pointable[i].push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, points),
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
        }
    }

    /// Whether the user is doing something (which keeps the controls up).
    fn track_activity(&mut self, h: &[Hand; 2], over_ui: bool, commanded: bool) {
        // Pointing at a panel only counts as activity while the ray moves
        // or a trigger or grip is pulled: a hand resting with its ray on the
        // control bar must not keep it up forever.
        let mut moved = false;
        for (i, hand) in h.iter().enumerate() {
            if let Some((_, rot)) = hand.aim {
                let dir = rot * Vec3::NEG_Z;
                match self.activity_aim[i] {
                    Some(prev) if prev.angle_between(dir) < 4f32.to_radians() => {}
                    _ => {
                        moved |= self.activity_aim[i].is_some();
                        self.activity_aim[i] = Some(dir);
                    }
                }
            }
        }
        let pulling = h.iter().any(|h| h.trigger > 0.3 || h.squeeze > 0.5);
        if (over_ui && (moved || pulling)) || commanded {
            self.last_activity = Instant::now();
        }
    }

    /// Carries out one controller command.
    fn run_cmd(&mut self, c: Cmd, input: &FrameInput, buzz: &mut Vec<(usize, f32, i64)>) {
        let playing = self.playback.is_some();
        match c {
            Cmd::TogglePause => self.apply(Action::TogglePause),
            Cmd::Back => self.back(),
            Cmd::Menu => {
                if playing {
                    self.show_browser = !self.show_browser;
                    self.ui_visible = true;
                } else {
                    self.ui_visible = true;
                }
            }
            Cmd::Seek(dir) => {
                self.apply(Action::SeekRelative(self.settings.seek_step * dir as f64));
                buzz.push((self.pointer.active, 0.15, 10));
            }
            Cmd::Scrub(push) => self.stick_scrub(push, input.dt, buzz),
            Cmd::ScrubEnd => self.end_stick_scrub(),
            Cmd::Frame(dir) => {
                self.apply(Action::StepFrame(dir > 0));
                buzz.push((self.pointer.active, 0.15, 10));
            }
            Cmd::Skip(dir) => {
                self.ui.toast(if dir > 0 {
                    tr!("toast-plus-minute")
                } else {
                    tr!("toast-minus-minute")
                });
                self.apply(Action::SeekRelative(60.0 * dir as f64));
                buzz.push((if dir > 0 { 1 } else { 0 }, 0.2, 14));
            }
            Cmd::Pitch(d) => {
                if let Some(p) = &mut self.playback {
                    p.settings.pitch = (p.settings.pitch + d).clamp(-90.0, 90.0);
                    p.settings_dirty = true;
                }
            }
            Cmd::Yaw(d) => {
                if let Some(p) = &mut self.playback {
                    p.settings.yaw = (p.settings.yaw + d + 180.0).rem_euclid(360.0) - 180.0;
                    p.settings_dirty = true;
                }
            }
            Cmd::Volume(d) => {
                if let Some(p) = &self.playback {
                    let v = (p.player.volume() + d).clamp(0.0, 1.5);
                    self.ui.unmute_volume = None;
                    self.apply(Action::SetVolume(v));
                    let percent = format!("{:.0}", v * 100.0);
                    self.ui.toast(tr!("toast-volume", percent = percent));
                }
            }
            Cmd::ToggleMute => self.toggle_mute(),
            Cmd::TogglePassthrough => {
                if !input.passthrough_available {
                    self.ui.toast(tr!("toast-no-room"));
                } else if let Some(f) = self.playback.as_ref().and_then(Playback::mask_toggled) {
                    self.apply(Action::SetFormat(Some(f)));
                    self.ui.toast(if f.alpha_packed {
                        tr!("toast-room-mask")
                    } else {
                        tr!("toast-room-off")
                    });
                } else {
                    self.apply(Action::TogglePassthrough);
                    let flat_or_none = self
                        .playback
                        .as_ref()
                        .is_none_or(|p| p.format.projection == Projection::Flat);
                    self.ui
                        .toast(match (self.settings.passthrough, flat_or_none) {
                            (false, _) => tr!("toast-room-off"),
                            (true, true) => tr!("toast-room-on"),
                            (true, false) => tr!("toast-room-on-flat"),
                        });
                }
            }
            Cmd::ToggleAdjust => {
                self.ui.adjust_open = !self.ui.adjust_open;
                if self.ui.adjust_open {
                    self.ui_visible = true;
                    self.show_browser = false;
                }
            }
            Cmd::Zoom(d) => {
                if let Some(p) = &mut self.playback {
                    let room = p.cinema_room(&self.settings, input.passthrough_available);
                    // In a cinema, zooming in moves you a row forward, in a
                    // room without rows two metres, and in a room of one
                    // seat makes its screen a size larger: at once, then
                    // again for each ROW_PULL held.
                    if let Some(room) = room {
                        let pull = &mut self.cinema;
                        if input.time - pull.pulled_at > 0.2 {
                            pull.row_pull = frame::ROW_PULL.copysign(d);
                        } else {
                            pull.row_pull += d;
                        }
                        pull.pulled_at = input.time;
                        if pull.row_pull.abs() < frame::ROW_PULL {
                            // Not held long enough for the next step.
                        } else if room.distances().is_some() {
                            pull.row_pull -= frame::ROW_PULL.copysign(pull.row_pull);
                            let now = room.distance(p.seat_distance(&self.settings)).round();
                            let metres = room.distance(Some(now - 2.0_f32.copysign(d)));
                            // At the nearest or farthest there is nowhere to go.
                            if metres != now {
                                p.settings.seat_distance = Some(metres);
                                p.settings_dirty = true;
                                self.ui
                                    .toast(tr!("toast-seat-distance", metres = (metres as u32)));
                            }
                        } else if room.rows() < 2 {
                            pull.row_pull -= frame::ROW_PULL.copysign(pull.row_pull);
                            let sizes = room.sizes();
                            let now = p.screen_size(&self.settings).clamp(1, sizes);
                            let size = if d > 0.0 {
                                (now + 1).min(sizes)
                            } else {
                                now.saturating_sub(1).max(1)
                            };
                            // At the smallest or largest there is nowhere to go.
                            if size != now {
                                p.settings.screen_size = Some(size);
                                p.settings_dirty = true;
                                let name = ui::player::screen_size_name(size, sizes);
                                self.ui.toast(tr!("toast-screen-size", size = name));
                            }
                        } else {
                            pull.row_pull -= frame::ROW_PULL.copysign(pull.row_pull);
                            let rows = room.rows();
                            let now = p.cinema_row(&self.settings).min(rows);
                            let row = if d > 0.0 {
                                now.saturating_sub(1).max(1)
                            } else {
                                (now + 1).min(rows)
                            };
                            // At the front or back row there is nowhere to go.
                            if row != now {
                                p.settings.cinema_row = Some(row);
                                p.settings_dirty = true;
                                self.ui.toast(tr!("toast-row", row = row));
                            }
                        }
                    // A flat screen's size is its width.
                    } else if p.format.projection == Projection::Flat {
                        let width = (p.settings.screen_width * (1.0 + d))
                            .clamp(*SCREEN_WIDTH.start(), *SCREEN_WIDTH.end());
                        p.settings_dirty |= width != p.settings.screen_width;
                        p.settings.screen_width = width;
                    } else {
                        let zoom = (p.settings.zoom + d).clamp(0.5, 2.5);
                        p.settings_dirty |= zoom != p.settings.zoom;
                        p.settings.zoom = zoom;
                    }
                }
            }
            Cmd::Height(d) => {
                let movable = self.screen_movable();
                // From where it shows, held up off the floor or not.
                let lift = self.shown_floor_lift();
                // A cinema's room stays put; a flat screen of its own goes up.
                if let Some(p) = &mut self.playback
                    && (movable || p.format.projection != Projection::Flat)
                {
                    let (height, most, lift) = if movable {
                        (&mut p.settings.screen_height, SCREEN_HEIGHT_MAX, lift)
                    } else {
                        (&mut p.settings.height, 1.0, 0.0)
                    };
                    *height = (*height + lift + d).clamp(-most, most);
                    p.settings_dirty = true;
                    let metres = format!("{:+.2}", *height);
                    self.ui.toast(tr!("toast-height", metres = metres));
                }
            }
            Cmd::Next => self.step_queue(1),
            Cmd::Previous => self.step_queue(-1),
            Cmd::Chapter(dir) => self.step_chapter(dir),
            Cmd::Bookmark => self.apply(Action::AddBookmark),
            Cmd::AddStar => self.add_star(),
            Cmd::ToggleSubtitles => self.toggle_subtitles(),
            Cmd::NextAudio => self.next_audio(),
            Cmd::ToggleTracks => {
                if self.playback.is_some() {
                    self.ui.tracks_open = !self.ui.tracks_open;
                    if self.ui.tracks_open {
                        self.ui_visible = true;
                        self.show_browser = false;
                    }
                }
            }
            Cmd::StepSpeed(dir) => {
                const SPEEDS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
                let Some(p) = &self.playback else { return };
                let now = p.player.speed();
                let next = if dir > 0 {
                    SPEEDS
                        .iter()
                        .copied()
                        .find(|&s| s > now + 1e-3)
                        .unwrap_or(SPEEDS[SPEEDS.len() - 1])
                } else {
                    SPEEDS
                        .iter()
                        .rev()
                        .copied()
                        .find(|&s| s < now - 1e-3)
                        .unwrap_or(SPEEDS[0])
                };
                self.apply(Action::SetSpeed(next));
                let formatted = format!("{next:.2}");
                let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
                self.ui.toast(tr!("toast-speed", speed = trimmed));
            }
            Cmd::ToggleFollow => {
                // The menus have to stay still for a head to point at them.
                if self.settings.head_points() {
                    self.ui.toast(tr!("settings-follow-head"));
                } else {
                    self.apply(Action::ToggleFollow);
                }
            }
            Cmd::ResetImage => {
                if let Some(p) = &mut self.playback {
                    let d = self.settings.default_view;
                    (
                        p.settings.yaw,
                        p.settings.pitch,
                        p.settings.roll,
                        p.settings.zoom,
                        p.settings.height,
                        p.settings.forward,
                    ) = (d.yaw, d.pitch, d.roll, d.zoom, d.height, d.forward);
                    if p.format.projection == Projection::Flat {
                        p.settings.screen_width = d.screen_width;
                        p.settings.screen_distance = d.screen_distance;
                        p.settings.screen_height = d.screen_height;
                        p.settings.cinema_row = None;
                        p.settings.screen_size = None;
                        p.settings.seat_distance = None;
                    }
                    p.settings_dirty = true;
                    self.ui.toast(tr!("toast-view-reset"));
                }
            }
            Cmd::NextPreset => self.next_preset(),
            Cmd::DragBegin => {
                self.drag_start = self
                    .playback
                    .as_ref()
                    .map(|p| (p.settings.yaw, p.settings.pitch));
                buzz.push((self.pointer.active, 0.25, 12));
            }
            Cmd::DragTo { yaw, pitch } => {
                if let (Some(p), Some((y0, p0))) = (&mut self.playback, self.drag_start) {
                    // The picture follows the hand.
                    p.settings.yaw = y0 + yaw;
                    p.settings.pitch = (p0 + pitch).clamp(-90.0, 90.0);
                    // A flat screen's place isn't kept with the video.
                    p.settings_dirty |= p.format.projection != Projection::Flat;
                }
            }
            Cmd::MoveBegin => {
                // From where it shows, held up off the floor or not.
                let lift = self.shown_floor_lift();
                self.move_start = self
                    .playback
                    .as_ref()
                    .map(|p| (p.settings.yaw, p.settings.screen_height + lift));
            }
            Cmd::MoveTo { yaw, from, to } => {
                if let (Some(p), Some((y0, h0))) = (&mut self.playback, self.move_start) {
                    p.settings.yaw = y0 + yaw;
                    let up = crate::input::controls::rise(p.settings.screen_distance, from, to);
                    p.settings.screen_height =
                        (h0 + up).clamp(-SCREEN_HEIGHT_MAX, SCREEN_HEIGHT_MAX);
                    p.settings_dirty = true;
                }
            }
            Cmd::Push(stick) => {
                if (self.drag_start.is_some() || self.move_start.is_some())
                    && self.screen_movable()
                    && let Some(p) = &mut self.playback
                {
                    let d =
                        crate::input::controls::pushed(p.settings.screen_distance, stick, input.dt);
                    p.settings.screen_distance = d.clamp(1.0, 20.0);
                    p.settings_dirty = true;
                }
            }
            Cmd::DragEnd => {
                self.drag_start = None;
                self.move_start = None;
            }
            Cmd::Recenter => {
                // Both grips: the first one in took a corner, and puts it
                // back.
                if let Some(r) = self.screen_resize.take()
                    && let Some(p) = &mut self.playback
                {
                    p.settings.screen_width = r.from;
                }
                self.recenter();
                buzz.push((0, 0.3, 20));
                buzz.push((1, 0.3, 20));
            }
            Cmd::ToggleUi => {
                self.ui_visible = !self.ui_visible;
                if !self.ui_visible {
                    self.show_browser = false;
                }
            }
            Cmd::Page(dir) => {
                if let Some(i) = self.pointer.hovered() {
                    let pointable = frame::pointable(
                        &mut self.panels,
                        &mut self.perf.panel,
                        &mut self.scroll_strips,
                    );
                    let p = &mut *pointable[i];
                    if ui::widgets::over_slider(&p.ctx) {
                        p.push(key(if dir > 0 {
                            egui::Key::ArrowRight
                        } else {
                            egui::Key::ArrowLeft
                        }));
                    } else {
                        let page = p.points().y * 0.8;
                        p.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0.0, -page * dir as f32),
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                }
            }
        }
    }

    /// Back (B by default), as DeoVR's: closes the innermost thing that is
    /// open.
    /// Mutes, or turns the sound back on at the volume before.
    pub(super) fn toggle_mute(&mut self) {
        let Some(p) = &self.playback else {
            return;
        };
        let vol = p.player.volume();
        if vol <= 0.001 {
            let v = self.ui.unmute_volume.take().unwrap_or(1.0);
            self.apply(Action::SetVolume(v));
            self.ui.toast(tr!("toast-sound-on"));
        } else {
            self.ui.unmute_volume = Some(vol);
            self.apply(Action::SetVolume(0.0));
            self.ui.toast(tr!("toast-muted"));
        }
    }

    pub(super) fn back(&mut self) {
        if let Some(i) = self.keyboard_target() {
            self.panels[i].push(escape());
            return;
        }
        let playing = self.playback.is_some();
        if playing && self.ui.tracks_open && self.ui_visible && !self.show_browser {
            if self.ui.subtitle_search.is_some() {
                self.back_from_subtitle_search();
            } else {
                self.ui.tracks_open = false;
            }
        } else if playing && self.ui.adjust_open && self.ui_visible && !self.show_browser {
            self.ui.adjust_open = false;
        } else if (!playing || self.show_browser) && self.ui.details_here().is_some() {
            self.ui.details = None;
        } else if (!playing || self.show_browser) && self.ui.source_form.is_some() {
            self.ui.source_form = None;
        } else if (!playing || self.show_browser) && self.ui.pin_form.is_some() {
            self.ui.pin_form = None;
        } else if (!playing || self.show_browser)
            && self.ui.screen == Screen::Sources
            && self.ui.source.is_some()
        {
            // Up a folder, back a page, or out of the source.
            if let Some(a) = self.ui.source_back() {
                self.apply(a);
            }
        } else if playing && self.show_browser {
            // Library open over the video: back to the video.
            self.show_browser = false;
            self.ui_visible = true;
        } else if playing && self.ui_visible {
            // Player controls: back to the library, video keeps playing.
            self.show_browser = true;
            self.ui.invalidate();
        } else if playing {
            self.ui_visible = true;
        } else if self.ui.screen != Screen::Home {
            self.ui.screen = Screen::Home;
            self.ui.invalidate();
            self.ui.refresh_home();
        }
        self.last_activity = Instant::now();
    }

    /// Next/previous video in the list the current one was opened from;
    /// round to the other end when Up next loops.
    pub(super) fn step_queue(&mut self, dir: i32) {
        if self.queue.items.len() < 2 {
            self.ui.toast(tr!("player-no-other-videos"));
            return;
        }
        match self.queue.neighbour(dir, self.settings.loop_playlist) {
            Some(i) => self.play_queued(i),
            None => self.ui.toast(if dir > 0 {
                tr!("player-last-video")
            } else {
                tr!("player-first-video")
            }),
        }
    }

    /// Plays the video at `i` in Up next, saying where it is in the list.
    pub(super) fn play_queued(&mut self, i: usize) {
        let Some(req) = self.queue.jump(i).cloned() else {
            return;
        };
        let (at, of) = (i + 1, self.queue.items.len());
        self.ui.toast(tr!("toast-queue-position", at = at, of = of));
        self.open_request(req);
    }

    /// The next or previous chapter or bookmark; within a few seconds of
    /// one's start, back goes to the one before, as players do.
    fn step_chapter(&mut self, dir: i32) {
        let Some(p) = &self.playback else { return };
        if p.markers.is_empty() {
            self.ui.toast(tr!("toast-no-chapters"));
            return;
        }
        let now = p.player.position();
        let to = if dir > 0 {
            p.markers.iter().find(|m| m.time > now + 0.5)
        } else {
            p.markers
                .iter()
                .rev()
                .find(|m| m.time < now - CHAPTER_GRACE)
        };
        match to.cloned() {
            Some(m) => {
                self.apply(Action::Seek(m.time));
                self.ui.toast(m.name);
            }
            None if dir < 0 => {
                self.apply(Action::Seek(0.0));
                self.ui.toast(tr!("toast-beginning"));
            }
            None => self.ui.toast(tr!("toast-last-chapter")),
        }
    }

    /// Subtitles off, or back on (see [`crate::playback::subtitles::toggled`]), as a
    /// pick kept with the video.
    fn toggle_subtitles(&mut self) {
        let Some(p) = &mut self.playback else { return };
        let showing = p.subtitles_showing();
        let Some((pick, title)) = p.subtitles_toggled(self.settings.subtitle_language()) else {
            self.ui.toast(tr!("toast-no-subtitles"));
            return;
        };
        if showing != playback::subtitles::Pick::Off {
            p.last_subtitles = Some(showing);
        }
        self.apply(Action::SelectSubtitles(pick));
        self.ui.toast(match title {
            Some(t) => tr!("toast-subtitles", title = t),
            None => tr!("toast-subtitles-off").to_string(),
        });
    }

    /// Moves along the seek bar by a held thumbstick, showing it meanwhile.
    fn stick_scrub(&mut self, push: f32, dt: f32, buzz: &mut Vec<(usize, f32, i64)>) {
        let Some(p) = &self.playback else { return };
        let duration = p.player.duration();
        if !p.player.can_seek() || !(duration.is_finite() && duration > 0.0) {
            return;
        }
        if self.stick_scrub.is_none() {
            self.stick_scrub = Some(StickScrub {
                open: self.opening.seq(),
                controls: self.ui_visible,
                browser: self.show_browser,
            });
            self.ui.scrub = Some(p.player.position());
            buzz.push((self.pointer.active, 0.15, 10));
        } else if self.stick_scrub.as_ref().map(|s| s.open) != Some(self.opening.seq()) {
            // Another video began under it: that one plays on.
            self.ui.scrub = None;
            return;
        }
        let at = self.ui.scrub.unwrap_or_else(|| p.player.position());
        let moved = scrub_speed(push, duration) * dt as f64;
        self.ui.scrub = Some((at + moved).clamp(0.0, duration));
        self.ui_visible = true;
        self.show_browser = false;
        self.panels[BAR].request_repaint();
    }

    /// The thumbstick was let go: plays from there, with what showed before
    /// showing again.
    fn end_stick_scrub(&mut self) {
        let Some(s) = self.stick_scrub.take() else {
            return;
        };
        let at = self.ui.scrub.take();
        if s.open == self.opening.seq() && self.playback.is_some() {
            self.ui_visible = s.controls;
            self.show_browser = s.browser;
            if let Some(at) = at {
                self.apply(Action::Seek(at));
            }
        }
    }

    /// Plays the next audio track, and names it.
    fn next_audio(&mut self) {
        let Some(p) = &self.playback else { return };
        let (action, track) = match p.next_audio() {
            Some(NextAudio::Stream(i, name)) => (Action::SelectAudio(i), name),
            Some(NextAudio::Source(id, name)) => (Action::SelectSourceAudio(id), name),
            None => {
                self.ui.toast(tr!("toast-no-other-audio"));
                return;
            }
        };
        self.ui.toast(tr!("toast-audio", track = track));
        self.apply(action);
    }

    fn add_star(&mut self) {
        let Some(p) = &self.playback else { return };
        let Some(id) = p.record_id else {
            self.ui.toast(tr!("toast-rating-no-source"));
            return;
        };
        let rating = one_star_more(p.rating);
        self.ui.toast(match rating {
            0 => tr!("toast-rating-none").to_string(),
            n => tr!("toast-rating", stars = n),
        });
        self.apply(Action::SetRating(id, rating));
    }
}

/// The stars after `now`: one more, and after five none.
fn one_star_more(now: u8) -> u8 {
    if now < 5 { now + 1 } else { 0 }
}

/// Seconds into a chapter within which Previous chapter goes to the one
/// before it rather than its start.
const CHAPTER_GRACE: f64 = 3.0;

/// Seconds of video a second that a held thumbstick moves by, pushed from 0
/// to 1 (back when negative) in a video `duration` long: from slow enough to
/// find a moment to the whole video in 15 seconds, or 4 minutes a second.
fn scrub_speed(push: f32, duration: f64) -> f64 {
    const SLOWEST: f64 = 2.0;
    let fastest = (duration / 15.0).clamp(10.0, 240.0);
    let push = push as f64;
    if push == 0.0 {
        return 0.0;
    }
    (SLOWEST * (fastest / SLOWEST).powf(push.abs())).copysign(push)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::evdev::KmEvent;
    use crate::input::km_bindings::{InputBind, KeyAction, KeyCode, Modifiers};

    #[test]
    fn stars_go_round_from_none_to_five() {
        let mut given = vec![0];
        for _ in 0..6 {
            given.push(one_star_more(given[given.len() - 1]));
        }
        assert_eq!(given, [0, 1, 2, 3, 4, 5, 0]);
    }

    fn test_app() -> App {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let library = Library::open_in_memory().expect("in-memory library");
        App::new(settings, library)
    }

    /// Focuses a text field on the main panel.
    fn focus_field(app: &mut App, latin: bool) {
        app.panels[MAIN].visible = true;
        let mut typed = String::new();
        for _ in 0..2 {
            let raw = app.panels[MAIN].input(0.0);
            let _ = app.panels[MAIN].ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let r = ui.text_edit_singleline(&mut typed);
                    r.request_focus();
                    if latin {
                        ui::keyboard::latin_field(&r);
                    }
                });
            });
        }
        assert_eq!(app.keyboard_target(), Some(MAIN));
    }

    #[test]
    fn a_real_keyboard_composes_what_the_one_set_does() {
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let mut app = test_app();
        focus_field(&mut app, false);
        let key = |app: &mut App, code, mods, text| app.compose_key(MAIN, code, mods, text);
        let none = Modifiers::NONE;
        assert!(!key(&mut app, KeyCode::N, none, Some("n")), "English");

        app.settings.keyboard = Some("zh-CN".into());
        app.ui.keyboard.preview = true;
        assert!(key(&mut app, KeyCode::N, none, Some("n")));
        assert!(key(&mut app, KeyCode::Enter, none, None));
        // Shortcuts of the field's, its Esc and selecting are left alone.
        assert!(!key(&mut app, KeyCode::V, ctrl, None));
        assert!(!key(&mut app, KeyCode::Escape, none, None));
        assert!(!key(&mut app, KeyCode::Left, Modifiers::SHIFT, None));
        app.ui.keyboard.composing.typed = "ni".into();
        assert!(key(&mut app, KeyCode::Escape, none, None));
        assert!(key(&mut app, KeyCode::Home, none, None));

        assert!(key(&mut app, KeyCode::Space, ctrl, None));
        assert!(!key(&mut app, KeyCode::N, none, Some("n")), "English");
        assert!(key(&mut app, KeyCode::Space, ctrl, None));
        assert!(key(&mut app, KeyCode::N, none, Some("n")));

        // An address or a password starts in English.
        focus_field(&mut app, true);
        assert!(!key(&mut app, KeyCode::N, none, Some("n")));
        assert!(key(&mut app, KeyCode::Space, ctrl, None));
        assert!(key(&mut app, KeyCode::N, none, Some("n")));
    }

    #[test]
    fn typing_into_focused_field_suppresses_shortcuts_and_a_keyboard_hides_the_floating_one() {
        let mut app = test_app();
        app.panels[MAIN].visible = true;
        let mut typed = String::new();

        // Give a TextEdit focus on the main panel.
        let raw = app.panels[MAIN].input(0.0);
        let _ = app.panels[MAIN].ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let r = ui.text_edit_singleline(&mut typed);
                r.request_focus();
            });
        });
        assert_eq!(app.keyboard_target(), Some(MAIN));
        assert!(app.floating_keyboard_wanted());
        app.ui.km_status.keyboard = true;
        assert!(
            !app.floating_keyboard_wanted(),
            "a connected keyboard hides the floating one"
        );
        // Show keyboard, in its place, brings it up anyway.
        app.ui.keyboard_anyway = true;
        assert!(app.floating_keyboard_wanted());
        app.ui.keyboard_anyway = false;
        assert!(!app.settings.follow);

        // Pressing `F` (normally Screen follows you) types "f" instead of
        // flipping `settings.follow`.
        let mut buzz = Vec::new();
        app.keyboard_and_mouse(
            &FrameInput {
                dt: 0.016,
                ..Default::default()
            },
            &[KmEvent::Key {
                code: KeyCode::F,
                mods: Modifiers::NONE,
                pressed: true,
                repeat: false,
                text: Some("f".into()),
            }],
            Vec::new(),
            true,
            0.0,
            &mut buzz,
        );
        assert!(!app.settings.follow, "shortcut must not fire while typing");

        let raw2 = app.panels[MAIN].input(0.016);
        let _ = app.panels[MAIN].ctx.run(raw2, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.text_edit_singleline(&mut typed);
            });
        });
        assert_eq!(typed, "f");

        // Escape blurs the focused field rather than navigating away.
        app.ui.screen = Screen::Settings;
        app.keyboard_and_mouse(
            &FrameInput {
                dt: 0.016,
                ..Default::default()
            },
            &[KmEvent::Key {
                code: KeyCode::Escape,
                mods: Modifiers::NONE,
                pressed: true,
                repeat: false,
                text: None,
            }],
            Vec::new(),
            true,
            0.0,
            &mut buzz,
        );
        assert_eq!(app.ui.screen, Screen::Settings);
    }

    #[test]
    fn ctrl_c_and_v_copy_and_paste_text() {
        let mut app = test_app();
        app.panels[MAIN].visible = true;
        // Runs the field, `also` focusing or selecting in it, and hands what
        // was copied in it to the clipboard, as painting does.
        let mut typed = String::from("https://nas:8096");
        let mut run = |app: &mut App, also: &dyn Fn(&egui::Response)| {
            let raw = app.panels[MAIN].input(0.0);
            let out = app.panels[MAIN].ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    also(&ui.text_edit_singleline(&mut typed));
                });
            });
            for command in out.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    app.clipboard.copy(text);
                }
            }
            typed.clone()
        };
        let press = |app: &mut App, code| {
            let key = KmEvent::Key {
                code,
                mods: Modifiers::CTRL,
                pressed: true,
                repeat: false,
                text: None,
            };
            let input = FrameInput::default();
            app.keyboard_and_mouse(&input, &[key], Vec::new(), true, 0.0, &mut Vec::new());
        };
        run(&mut app, &egui::Response::request_focus);
        press(&mut app, KeyCode::A);
        press(&mut app, KeyCode::X);
        assert_eq!(run(&mut app, &|_| {}), "", "cut");
        let paste = |app: &mut App| {
            press(app, KeyCode::V);
            let asked = Instant::now();
            while app.panels[MAIN].idle() && asked.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(1));
                app.take_pasted();
            }
        };
        for pasted in ["https://nas:8096", "https://nas:8096https://nas:8096"] {
            paste(&mut app);
            assert_eq!(run(&mut app, &|_| {}), pasted);
        }

        // Left before the text came, the field gets none of it.
        app.paste(MAIN);
        run(&mut app, &egui::Response::surrender_focus);
        std::thread::sleep(Duration::from_millis(100));
        app.take_pasted();
        assert!(app.panels[MAIN].idle());
    }

    #[test]
    fn remap_listening_captures_key_and_moves_conflicting_binding() {
        let mut app = test_app();
        app.panels[MAIN].visible = true;
        app.ui.screen = Screen::Settings;
        app.ui.settings_tab = ui::SettingsTab::BluetoothUsb;
        app.ui.km_listening = Some(KeyAction::Mute);

        let mut buzz = Vec::new();
        app.keyboard_and_mouse(
            &FrameInput {
                dt: 0.016,
                ..Default::default()
            },
            &[KmEvent::Key {
                code: KeyCode::Space,
                mods: Modifiers::NONE,
                pressed: true,
                repeat: false,
                text: Some(" ".into()),
            }],
            Vec::new(),
            true,
            0.0,
            &mut buzz,
        );

        assert_eq!(app.ui.km_listening, None);
        assert_eq!(
            app.settings
                .keyboard_mouse
                .action_for(InputBind::key(KeyCode::Space)),
            Some(KeyAction::Mute)
        );
        assert!(app.ui.toast.is_some(), "reassignment shows a toast");
    }

    #[test]
    fn a_held_thumbstick_goes_faster_the_further_it_is_pushed() {
        let film = 2.0 * 3600.0;
        assert_eq!(scrub_speed(0.0, film), 0.0);
        assert!((scrub_speed(1.0, film) - 240.0).abs() < 1e-6);
        assert!((scrub_speed(-1.0, film) + 240.0).abs() < 1e-6);
        assert!((scrub_speed(1.0, 600.0) - 40.0).abs() < 1e-6);
        assert!(scrub_speed(0.2, film) < 6.0, "slow enough for a scene");
        assert!((scrub_speed(1.0, 20.0) - 10.0).abs() < 1e-6);
    }

    #[test]
    fn escape_cancels_waiting_for_a_key() {
        let mut app = test_app();
        app.panels[MAIN].visible = true;
        app.ui.screen = Screen::Settings;
        app.ui.settings_tab = ui::SettingsTab::BluetoothUsb;
        app.ui.km_listening = Some(KeyAction::Mute);
        let before = app.settings.keyboard_mouse.clone();

        let mut buzz = Vec::new();
        app.keyboard_and_mouse(
            &FrameInput {
                dt: 0.016,
                ..Default::default()
            },
            &[KmEvent::Key {
                code: KeyCode::Escape,
                mods: Modifiers::NONE,
                pressed: true,
                repeat: false,
                text: None,
            }],
            Vec::new(),
            true,
            0.0,
            &mut buzz,
        );

        assert_eq!(app.ui.km_listening, None);
        assert_eq!(app.settings.keyboard_mouse, before, "nothing bound");
    }
}
