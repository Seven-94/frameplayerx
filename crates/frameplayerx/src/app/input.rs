//! Controller commands that are not pointing at a panel.

use super::*;
use crate::input::bindings::Bindings;
use crate::input::controls::{Cmd, Context, Controls, GRIP};
use crate::input::evdev::KmEvent;
use crate::input::hand_buttons::{self, HandButtons};
use crate::input::mouse::KmControls;
use crate::playback::NextAudio;
use crate::ui::{AdjustAction, LibraryAction, PlayerAction, TrackAction};

/// What the controllers are in the middle of.
#[derive(Default)]
pub(super) struct Gestures {
    controls: Controls,
    /// On controllers other than the Frame's: what is pressed, what changed
    /// this frame, and what it does.
    buttons: HandButtons,
    changes: Vec<KmEvent>,
    shortcuts: KmControls,
    /// The held thumbstick is moving along the seek bar.
    scrub: Option<Scrub>,
    /// Yaw/pitch when a dome drag began.
    drag_start: Option<(f32, f32)>,
    /// A flat screen's yaw and height when a move began.
    move_start: Option<(f32, f32)>,
}

impl Gestures {
    /// The picture is being turned or moved.
    pub(super) fn moves_picture(&self) -> bool {
        self.drag_start.is_some() || self.move_start.is_some()
    }

    /// See [`Gestures::changes`].
    pub(super) fn changes(&self) -> &[KmEvent] {
        &self.changes
    }

    /// Lets go of what is pressed, as other controllers are in use now.
    pub(super) fn let_go(&mut self) {
        self.buttons = HandButtons::default();
        self.changes.clear();
        self.shortcuts.clear();
    }
}

/// A held thumbstick moving along the seek bar.
struct Scrub {
    /// The video's [`Opening::seq`].
    open: u64,
    /// Whether the controls, and the library over them, showed before.
    controls: bool,
    browser: bool,
}

impl App {
    /// What is pressed on controllers other than the Frame's, which pulls
    /// the trigger where it is set to click.
    pub(super) fn read_hand_buttons(&mut self, hands: &mut [Hand; 2]) {
        let kind = self.ui.controllers;
        let asked = self.ui.km.listening.is_some();
        let g = &mut self.gestures;
        g.changes = g.buttons.changes(hands, kind);
        g.buttons.keep_from_page(hands, asked);
        if !asked {
            let settings = &self.settings.keyboard_mouse;
            g.buttons.pull_triggers(hands, settings, kind);
        }
    }

    /// Does what was pressed on them, and keeps from `h` and `ctx` the
    /// thumbsticks that it used.
    fn run_hand_buttons(
        &mut self,
        h: &mut [Hand; 2],
        ctx: &mut Context,
        input: &FrameInput,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) -> bool {
        let settings = &self.settings.keyboard_mouse;
        let g = &mut self.gestures;
        if self.ui.km.listening.is_some() {
            g.shortcuts.clear();
            return false;
        }
        let menus = [0, 1].map(|i| {
            let over_ui = ctx.over_ui && !GRIP.begins(h[i].squeeze);
            ctx.holding[i] || !ctx.playing || over_ui
        });
        let drags = g.controls.dragging();
        let cmds =
            g.shortcuts
                .update_hands(&g.changes, settings, ctx.playing, menus, drags, ctx.dt);
        for (hand, busy) in h.iter_mut().zip(g.shortcuts.busy_hands()) {
            if busy {
                hand.stick = Vec2::ZERO;
            }
        }
        ctx.steps_frames = [0, 1].map(|i| hand_buttons::grip_steps_frames(settings, i));
        let any = !cmds.is_empty();
        for c in cmds {
            self.run_km_cmd(c, input, buzz);
        }
        any
    }

    /// DeoVR-style controller bindings (see controls.rs).
    pub(super) fn controller(
        &mut self,
        input: &FrameInput,
        over_ui: bool,
        (click_outside, grip_outside): (bool, Option<usize>),
        anchor: Mat4,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) {
        let mut h = input.hands;
        let playing = self.playback.is_some();
        let anchor_rot = anchor.to_scale_rotation_translation().1;
        let holding = [self.placement.held_by(), self.screen.held_by()];
        let mut ctx = Context {
            over_ui,
            click_outside,
            grip_outside,
            playing,
            movable: self.screen_movable() && self.pointer.rays_shown,
            holding: [0, 1].map(|i| holding.contains(&Some(i))),
            steps_frames: [false; 2],
            dt: input.dt,
        };
        let frame = self.ui.controllers == Controllers::Frame;
        let pressed = !frame && self.run_hand_buttons(&mut h, &mut ctx, input, buzz);
        // Those buttons are listed elsewhere: only what is fixed is left.
        let none = Bindings::none();
        let bindings = if frame {
            &self.settings.controls
        } else {
            &none
        };
        let cmds = self.gestures.controls.update(&h, anchor_rot, ctx, bindings);
        // Taking hold of the screen buzzes as taking a panel does.
        if let Some(hand) = grip_outside
            && cmds.contains(&Cmd::MoveBegin)
        {
            buzz.push((hand, 0.3, 14));
        }
        self.activity
            .track(&input.hands, over_ui, pressed || !cmds.is_empty());
        for c in cmds {
            self.run_cmd(c, input, buzz);
        }
    }

    /// Carries out one controller command.
    pub(super) fn run_cmd(
        &mut self,
        c: Cmd,
        input: &FrameInput,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) {
        let playing = self.playback.is_some();
        match c {
            Cmd::TogglePause => self.apply(PlayerAction::TogglePause),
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
                self.apply(PlayerAction::SeekRelative(
                    self.settings.seek_step * dir as f64,
                ));
                buzz.push((self.pointer.active, 0.15, 10));
            }
            Cmd::Scrub(push) => self.stick_scrub(push, input.dt, buzz),
            Cmd::ScrubEnd => self.end_stick_scrub(),
            Cmd::Frame(dir) => {
                self.apply(PlayerAction::StepFrame(dir > 0));
                buzz.push((self.pointer.active, 0.15, 10));
            }
            Cmd::Skip(dir) => {
                self.apply(PlayerAction::SeekRelative(60.0 * dir as f64));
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
                    self.ui.bar.unmute_volume = None;
                    self.apply(PlayerAction::SetVolume(v));
                    let percent = format!("{:.0}", v * 100.0);
                    self.ui.toast(tr!("toast-volume", percent = percent));
                }
            }
            Cmd::ToggleMute => self.toggle_mute(),
            Cmd::TogglePassthrough => {
                if !input.passthrough_available {
                    self.ui.toast(tr!("toast-no-room"));
                } else if let Some(f) = self.playback.as_ref().and_then(Playback::mask_toggled) {
                    self.apply(AdjustAction::SetFormat(Some(f)));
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
                self.ui.adjust.open = !self.ui.adjust.open;
                if self.ui.adjust.open {
                    self.ui_visible = true;
                    self.show_browser = false;
                }
            }
            Cmd::Zoom(d) => self.zoom(d, input),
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
                        (&mut p.settings.height, *VIEWER_OFFSET.end(), 0.0)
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
            Cmd::Bookmark => self.apply(PlayerAction::AddBookmark),
            Cmd::AddStar => self.add_star(),
            Cmd::ToggleSubtitles => self.toggle_subtitles(),
            Cmd::NextAudio => self.next_audio(),
            Cmd::ToggleTracks => {
                if self.playback.is_some() {
                    self.ui.tracks.open = !self.ui.tracks.open;
                    if self.ui.tracks.open {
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
                self.apply(PlayerAction::SetSpeed(next));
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
                        p.settings.grand_row = None;
                        p.settings.screen_size = None;
                        p.settings.seat_distance = None;
                    }
                    p.settings_dirty = true;
                    self.ui.toast(tr!("toast-view-reset"));
                }
            }
            Cmd::NextPreset => self.next_preset(),
            Cmd::DragBegin => {
                self.gestures.drag_start = self
                    .playback
                    .as_ref()
                    .map(|p| (p.settings.yaw, p.settings.pitch));
                buzz.push((self.pointer.active, 0.25, 12));
            }
            Cmd::DragTo { yaw, pitch } => {
                if let (Some(p), Some((y0, p0))) = (&mut self.playback, self.gestures.drag_start) {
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
                self.gestures.move_start = self
                    .playback
                    .as_ref()
                    .map(|p| (p.settings.yaw, p.settings.screen_height + lift));
            }
            Cmd::MoveTo { yaw, from, to } => {
                if let (Some(p), Some((y0, h0))) = (&mut self.playback, self.gestures.move_start) {
                    p.settings.yaw = y0 + yaw;
                    let up = crate::input::controls::rise(p.settings.screen_distance, from, to);
                    p.settings.screen_height =
                        (h0 + up).clamp(-SCREEN_HEIGHT_MAX, SCREEN_HEIGHT_MAX);
                    p.settings_dirty = true;
                }
            }
            Cmd::Push(stick) => {
                if self.gestures.moves_picture()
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
                self.gestures.drag_start = None;
                self.gestures.move_start = None;
            }
            Cmd::Recenter => {
                // Both grips: the first one in took a corner, and puts it
                // back.
                if let Some(width) = self.screen.let_go()
                    && let Some(p) = &mut self.playback
                {
                    p.settings.screen_width = width;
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
                    let pointable = self.panels.pointable();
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

    /// Makes a flat screen wider and a 180°/360° picture larger. In a cinema,
    /// zooming in moves you a row forward, in a room without rows two metres,
    /// and in a room of one seat makes its screen a size larger.
    fn zoom(&mut self, d: f32, input: &FrameInput) {
        let Some(p) = &mut self.playback else { return };
        let Some(room) = p.cinema_room(&self.settings, input.passthrough_available) else {
            // A flat screen's size is its width.
            let (size, to) = if p.format.projection == Projection::Flat {
                let width = p.settings.screen_width * (1.0 + d);
                (
                    &mut p.settings.screen_width,
                    width.clamp(*SCREEN_WIDTH.start(), *SCREEN_WIDTH.end()),
                )
            } else {
                let zoom = (p.settings.zoom + d).clamp(0.5, 2.5);
                (&mut p.settings.zoom, zoom)
            };
            p.settings_dirty |= *size != to;
            *size = to;
            return;
        };
        if !self.scenery.cinema.pull(d, input.time) {
            return;
        }
        // At the nearest or farthest, the smallest or largest, or the front
        // or back row there is nowhere to go.
        let toast = if room.distances().is_some() {
            let now = room.distance(p.seat_distance(&self.settings)).round();
            let metres = room.distance(Some(now - 2.0_f32.copysign(d)));
            if metres == now {
                return;
            }
            p.settings.seat_distance = Some(metres);
            tr!("toast-seat-distance", metres = (metres as u32))
        } else if room.rows() < 2 {
            let sizes = room.sizes();
            let now = p.screen_size(&self.settings).clamp(1, sizes);
            let size = if d > 0.0 {
                (now + 1).min(sizes)
            } else {
                now.saturating_sub(1).max(1)
            };
            if size == now {
                return;
            }
            p.settings.screen_size = Some(size);
            let name = ui::player::screen_size_name(size, sizes);
            tr!("toast-screen-size", size = name)
        } else {
            let rows = room.rows();
            let now = p.cinema_row(&self.settings, room).min(rows);
            let row = if d > 0.0 {
                now.saturating_sub(1).max(1)
            } else {
                (now + 1).min(rows)
            };
            if row == now {
                return;
            }
            crate::settings::set_row_in(&mut p.settings, room, row);
            tr!("toast-row", row = row)
        };
        p.settings_dirty = true;
        self.ui.toast(toast);
    }

    /// Mutes, or turns the sound back on at the volume before.
    pub(super) fn toggle_mute(&mut self) {
        let Some(p) = &self.playback else {
            return;
        };
        let vol = p.player.volume();
        if vol <= 0.001 {
            let v = self.ui.bar.unmute_volume.take().unwrap_or(1.0);
            self.apply(PlayerAction::SetVolume(v));
            self.ui.toast(tr!("toast-sound-on"));
        } else {
            self.ui.bar.unmute_volume = Some(vol);
            self.apply(PlayerAction::SetVolume(0.0));
            self.ui.toast(tr!("toast-muted"));
        }
    }

    /// Back (B by default), as DeoVR's: closes the innermost thing that is
    /// open.
    pub(super) fn back(&mut self) {
        if let Some(i) = self.keyboard_target() {
            self.panels[i].push(escape());
            return;
        }
        let playing = self.playback.is_some();
        if playing && self.ui.tracks.open && self.ui_visible && !self.show_browser {
            if self.ui.subtitle_search.is_some() {
                self.back_from_subtitle_search();
            } else {
                self.ui.tracks.open = false;
            }
        } else if playing && self.ui.adjust.open && self.ui_visible && !self.show_browser {
            self.ui.adjust.open = false;
        } else if (!playing || self.show_browser) && self.ui.details_here().is_some() {
            self.ui.details.open = None;
        } else if (!playing || self.show_browser) && self.ui.sources.form.is_some() {
            // Up a folder, while choosing one for the form, or out of it.
            if let Some(a) = self.ui.sources.back_in_form() {
                self.apply(a);
            }
        } else if (!playing || self.show_browser) && self.ui.sources.pin_form.is_some() {
            self.ui.sources.pin_form = None;
        } else if (!playing || self.show_browser)
            && self.ui.screen == Screen::Sources
            && self.ui.sources.open.is_some()
        {
            // Up a folder, back a page, or out of the source.
            if let Some(a) = self.ui.sources.back() {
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
            self.ui.home.refresh();
        }
        self.activity.note();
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
                self.apply(PlayerAction::Seek(m.time));
                self.ui.toast(m.name);
            }
            None if dir < 0 => {
                self.apply(PlayerAction::Seek(0.0));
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
        self.apply(TrackAction::Subtitles(pick));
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
        if self.gestures.scrub.is_none() {
            self.gestures.scrub = Some(Scrub {
                open: self.opening.seq(),
                controls: self.ui_visible,
                browser: self.show_browser,
            });
            self.ui.bar.scrub = Some(p.player.position());
            buzz.push((self.pointer.active, 0.15, 10));
        } else if self.gestures.scrub.as_ref().map(|s| s.open) != Some(self.opening.seq()) {
            // Another video began under it: that one plays on.
            self.ui.bar.scrub = None;
            return;
        }
        let at = self.ui.bar.scrub.unwrap_or_else(|| p.player.position());
        let moved = scrub_speed(push, duration) * dt as f64;
        self.ui.bar.scrub = Some((at + moved).clamp(0.0, duration));
        self.ui_visible = true;
        self.show_browser = false;
        self.panels[BAR].request_repaint();
    }

    /// The thumbstick was let go: plays from there, with what showed before
    /// showing again.
    fn end_stick_scrub(&mut self) {
        let Some(s) = self.gestures.scrub.take() else {
            return;
        };
        let at = self.ui.bar.scrub.take();
        if s.open == self.opening.seq() && self.playback.is_some() {
            self.ui_visible = s.controls;
            self.show_browser = s.browser;
            if let Some(at) = at {
                self.apply(PlayerAction::Seek(at));
            }
        }
    }

    /// Plays the next audio track, and names it.
    fn next_audio(&mut self) {
        let Some(p) = &self.playback else { return };
        let (action, track) = match p.next_audio() {
            Some(NextAudio::Stream(i, name)) => (TrackAction::Audio(i), name),
            Some(NextAudio::Source(id, name)) => (TrackAction::SourceAudio(id), name),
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
        self.apply(LibraryAction::SetRating(id, rating));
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

    #[test]
    fn stars_go_round_from_none_to_five() {
        let mut given = vec![0];
        for _ in 0..6 {
            given.push(one_star_more(given[given.len() - 1]));
        }
        assert_eq!(given, [0, 1, 2, 3, 4, 5, 0]);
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
}
