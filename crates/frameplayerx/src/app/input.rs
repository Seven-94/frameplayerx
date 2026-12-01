//! Controller commands that are not pointing at a panel.

use super::*;
use crate::controls::{Cmd, Context};

impl App {
    /// DeoVR-style controller bindings (see controls.rs).
    pub(super) fn controller(
        &mut self,
        input: &FrameInput,
        over_ui: bool,
        click_outside: bool,
        anchor: Mat4,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) {
        let h = input.hands;
        let playing = self.playback.is_some();
        let anchor_rot = anchor.to_scale_rotation_translation().1;
        let cmds = self.controls.update(
            &h,
            anchor_rot,
            Context {
                over_ui,
                click_outside,
                playing,
                dt: input.dt,
            },
            &self.settings.controls,
        );
        self.track_activity(&h, over_ui, !cmds.is_empty());
        for c in cmds {
            self.run_cmd(c, input, buzz);
        }
    }

    /// Physical keyboard and mouse shortcuts, remap capture, and text-field
    /// routing.
    pub(super) fn keyboard_and_mouse(
        &mut self,
        input: &FrameInput,
        events: &[crate::evdev::KmEvent],
        mut cmds: Vec<crate::mouse::KmCmd>,
        over_ui: bool,
        raw_wheel_dy: f32,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) {
        use crate::evdev::{KmEvent, RawMouseButton};
        use crate::km_bindings::{InputBind, KeyCode};

        let on_km_settings = self.panels[MAIN].visible
            && self.ui.screen == Screen::Settings
            && self.ui.settings_tab == ui::SettingsTab::BluetoothUsb;
        if !on_km_settings {
            self.ui.km_listening = None;
        }

        if let Some(target_action) = self.ui.km_listening {
            self.km_controls.clear();
            for ev in events {
                let captured = match *ev {
                    KmEvent::Key {
                        code,
                        mods,
                        pressed: true,
                        repeat: false,
                        ..
                    } => Some(InputBind::Key { code, mods }),
                    KmEvent::MouseButton {
                        button: RawMouseButton::Other(button),
                        pressed: true,
                        ..
                    } => Some(InputBind::Mouse { button }),
                    _ => None,
                };
                if let Some(bind) = captured {
                    self.ui.km_listening = None;
                    // Esc cancels, as a keyboard user expects.
                    let cancel = bind == InputBind::key(KeyCode::Escape);
                    let moved = (!cancel)
                        .then(|| self.settings.keyboard_mouse.bind(target_action, bind))
                        .flatten();
                    if let Some(prev) = moved {
                        self.ui.toast(tr!(
                            "toast-km-rebound",
                            input = bind.label(),
                            action = prev.label()
                        ));
                    }
                    self.panels[MAIN].request_repaint();
                    self.last_activity = Instant::now();
                    break;
                }
            }
            for km_cmd in cmds {
                self.run_km_cmd(km_cmd, input, buzz);
            }
            return;
        }

        if let Some(target) = self.keyboard_target() {
            self.km_controls.clear();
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
                        if *pressed && *code == KeyCode::Escape && mods.is_empty() {
                            self.panels[target].push(escape());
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
        cmd: crate::mouse::KmCmd,
        input: &FrameInput,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) {
        match cmd {
            crate::mouse::KmCmd::Control(c) => self.run_cmd(c, input, buzz),
            crate::mouse::KmCmd::ToggleTracks => {
                if self.playback.is_some() {
                    self.ui.tracks_open = !self.ui.tracks_open;
                    if self.ui.tracks_open {
                        self.ui_visible = true;
                        self.show_browser = false;
                    }
                }
            }
            crate::mouse::KmCmd::ToggleFollow => {
                self.apply(Action::ToggleFollow);
            }
            crate::mouse::KmCmd::StepSpeed(dir) => {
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
            Cmd::Skip(dir) => {
                self.apply(Action::SeekRelative(60.0 * dir as f64));
                self.ui.toast(if dir > 0 {
                    tr!("toast-plus-minute")
                } else {
                    tr!("toast-minus-minute")
                });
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
                    // In a cinema, zooming in moves you a row forward: at
                    // once, then again for each ROW_PULL held.
                    if let Some(room) = room {
                        let pull = &mut self.cinema;
                        if input.time - pull.pulled_at > 0.2 {
                            pull.row_pull = frame::ROW_PULL.copysign(d);
                        } else {
                            pull.row_pull += d;
                        }
                        pull.pulled_at = input.time;
                        if pull.row_pull.abs() >= frame::ROW_PULL {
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
                        let width = (p.settings.screen_width * (1.0 + d)).clamp(0.5, 30.0);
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
                if let Some(p) = &mut self.playback {
                    p.settings.height = (p.settings.height + d).clamp(-1.0, 1.0);
                    p.settings_dirty = true;
                    let metres = format!("{:+.2}", p.settings.height);
                    self.ui.toast(tr!("toast-height", metres = metres));
                }
            }
            Cmd::Next => self.step_queue(1),
            Cmd::Previous => self.step_queue(-1),
            Cmd::Chapter(dir) => self.step_chapter(dir),
            Cmd::Bookmark => self.apply(Action::AddBookmark),
            Cmd::ToggleSubtitles => self.toggle_subtitles(),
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
                        p.settings.cinema_row = None;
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
            Cmd::DragEnd => self.drag_start = None,
            Cmd::Recenter => {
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
                    let pointable =
                        frame::pointable(&mut self.panels, &mut self.perf, &mut self.scroll_strips);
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

    /// Subtitles off, or back on (see [`crate::subtitles::toggled`]), as a
    /// pick kept with the video.
    fn toggle_subtitles(&mut self) {
        let Some(p) = &mut self.playback else { return };
        let showing = p.subtitles_showing();
        let language = &self.settings.subtitle_language;
        let info = p.player.info();
        let name = fp_sources::urlutil::last_segment(&p.request.location);
        let Some(pick) = crate::subtitles::toggled(
            showing,
            p.last_subtitles,
            language,
            info,
            &p.subtitle_files,
            &name,
        ) else {
            self.ui.toast(tr!("toast-no-subtitles"));
            return;
        };
        let title = crate::subtitles::rows(language, info, &p.subtitle_files)
            .into_iter()
            .find(|r| r.pick == pick)
            .map(|r| r.title);
        if showing != crate::subtitles::Pick::Off {
            p.last_subtitles = Some(showing);
        }
        self.apply(Action::SelectSubtitles(pick));
        self.ui.toast(match title {
            Some(t) => tr!("toast-subtitles", title = t),
            None => tr!("toast-subtitles-off").to_string(),
        });
    }
}

/// Seconds into a chapter within which Previous chapter goes to the one
/// before it rather than its start.
const CHAPTER_GRACE: f64 = 3.0;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evdev::KmEvent;
    use crate::km_bindings::{InputBind, KeyAction, KeyCode, Modifiers};

    fn test_app() -> App {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let library = Library::open_in_memory().expect("in-memory library");
        App::new(settings, library)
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
