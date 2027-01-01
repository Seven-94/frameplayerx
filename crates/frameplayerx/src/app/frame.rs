//! Each frame, from what the headset says to what it is to draw, and which
//! panels show.

use super::*;
use crate::playback::skips::Offer;
use crate::wording::display_title;

/// How long a video opens with the controls hidden before a toast says so;
/// a quicker one shows nothing.
const SLOW_OPEN: Duration = Duration::from_millis(500);
/// How long a toast stays over the video.
const VIDEO_TOAST_SECS: f32 = 3.0;

/// Per-frame input from the XR session (or the preview simulator).
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameInput {
    /// Seconds since start.
    pub time: f64,
    pub dt: f32,
    pub head: Option<(Vec3, Quat)>,
    /// The head pose while it is tracked and the session has input focus:
    /// what hands-free navigation points with.
    pub head_aim: Option<(Vec3, Quat)>,
    pub hands: [Hand; 2],
    /// Which controllers those are, where they needn't be the Frame's.
    pub controllers: Option<Controllers>,
    pub passthrough_available: bool,
    /// The compositor can draw panels and rays as quad layers (OpenXR);
    /// otherwise (the desktop preview) everything is drawn into the eyes.
    pub layers: bool,
    /// Render-thread time of the previous frame, ms, and the display's
    /// refresh rate (OpenXR), for the performance overlay.
    pub frame_ms: Option<f32>,
    pub display_hz: Option<f32>,
    /// The system recentered (the Steam button held) since the last frame.
    pub recentred: bool,
    /// True while the OpenXR session does not have focus (e.g. SteamVR
    /// dashboard open); physical keyboard and mouse events are ignored.
    pub unfocused: bool,
    /// The headset was taken off and is still off.
    pub headset_off: bool,
    /// The floor's height in the play space, metres, where the runtime
    /// knows it.
    pub floor: Option<f32>,
}

/// A panel or pointer ray for the compositor to draw as its own quad layer,
/// so it stays put as the head moves.
#[derive(Clone, Copy, Debug)]
pub enum LayerDraw {
    Panel {
        /// Stable per panel: the layer's swapchain is kept under it.
        key: u64,
        panel: fp_render::PanelId,
        px: [u32; 2],
        pose: Mat4,
        size: Vec2,
    },
    Ray {
        /// The active hand's ray is the brighter one.
        active: bool,
        pose: (Vec3, Quat),
        size: Vec2,
    },
    /// The pointer's dot, facing out of the panel it is on.
    Dot { pose: (Vec3, Quat), size: Vec2 },
}

/// What to draw and do this frame.
pub struct FrameOutput {
    pub frame: Option<Arc<VideoFrame>>,
    /// The ones after it, while the depth of a 2D video is made.
    pub upcoming: Vec<Arc<VideoFrame>>,
    pub video: VideoParams,
    pub quads: Vec<QuadDraw>,
    /// Drawn on top of the eyes' pictures, in order (see [`LayerDraw`]).
    pub layers: Vec<LayerDraw>,
    pub passthrough: bool,
    /// (hand, amplitude, milliseconds)
    pub buzz: Vec<(usize, f32, i64)>,
    pub quit: bool,
    /// With `quit`: start again.
    pub restart: bool,
}

impl App {
    pub fn frame(&mut self, renderer: &mut Renderer, mut input: FrameInput) -> FrameOutput {
        self.update();
        self.watch_headset(input.headset_off);
        self.screen.shape = renderer.screen_shape();
        if self.already_open && !input.unfocused {
            self.already_open = false;
            self.ui.long_toast(tr!("toast-already-open"));
            self.panels[MAIN].request_repaint();
        }
        if input.recentred {
            self.recenter();
            self.aiming.recentred();
        }
        if let Some(controllers) = input.controllers
            && controllers != self.ui.controllers
        {
            self.ui.controllers = controllers;
            self.gestures.let_go();
            self.ui.controller.open = None;
            self.ui.km.listening = None;
            self.panels[MAIN].request_repaint();
        }
        self.steady_hands(&mut input);
        let mut km_events = self.read_devices(input.unfocused);
        let aimed = self.aim(&mut input, &mut km_events);
        let head = aimed.head;
        let anchor = self.anchor(&input);
        let eye = input.head.map(|h| h.0).unwrap_or(anchor.w_axis.truncate());
        self.update_visibility();
        let kb_target = self.keyboard_target();
        if kb_target.is_none() {
            self.ui.keyboard.anyway = false;
        }
        // With a keyboard connected, Show keyboard stands in its place.
        self.panels[KEYBOARD].visible = kb_target.is_some();
        self.place_panels(anchor, kb_target);
        self.panels[WAKE].visible = self.settings.hands_free
            && self.playback.is_some()
            && !self.ui_visible
            && head.is_some_and(|h| {
                panels::looks_near(h, &self.panels[WAKE], panels::WAKE_REVEAL_DEG)
            });
        self.panels.show_strips(head.is_some());
        let mut buzz = Vec::new();
        let head_hit = self.route_input(&input, anchor, aimed, &km_events, &mut buzz);
        self.panels[KEYBOARD].visible = self.keyboard_target().is_some();
        // Where the compositor draws the rays, it draws the hands' dot too.
        let dot_apart = input.layers && self.pointer.rays_shown && self.pointer.hands_point();
        for p in self.panels.pointable() {
            p.set_dot_apart(dot_apart);
        }
        let opening = self.opening.seq();
        let hover = self.paint_panels(renderer, &input, kb_target);
        self.paint_seek_preview(
            renderer,
            &input,
            hover.filter(|_| opening == self.opening.seq()),
        );
        self.hold_head(head, head_hit, input.dt);
        self.perf.update(
            &mut self.panels.perf,
            self.playback.as_ref(),
            &self.settings,
            renderer,
            &input,
        );
        let (frame, video, passthrough) = self.video(renderer, &input, anchor);
        let upcoming = match &self.playback {
            Some(p) if frame.is_some() && renderer.makes_depth() => p.player.upcoming(),
            _ => Vec::new(),
        };
        let (quads, layers) = self.compose(&input, eye);
        FrameOutput {
            frame,
            upcoming,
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
        if self.battery.poll() {
            self.panels[MAIN].request_repaint();
            self.panels[CLOCK].request_repaint();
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
            .set_worker_busy(self.playback.is_some() || self.ui.opening.title.is_some());
        self.sync_locks();
        self.check_drives();
        self.remote_events();
        let was_skipping = self.ui.bar.skipping_damaged;
        let mut bar_changed = false;
        if let Some(p) = &mut self.playback {
            p.save_progress(&self.services.library, false);
            p.sync_watch();
            p.save_key(&self.services.library, false);
            let noticed = p.watch_decoding(self.settings.hardware_decoding);
            let (skipping, finished) = p.poll_damage_skip();
            self.ui.bar.skipping_damaged = skipping;
            bar_changed = finished || noticed;
        } else {
            self.ui.bar.skipping_damaged = false;
        }
        self.free_decoder_unasked();
        if self.ui.bar.skipping_damaged != was_skipping {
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
            self.ui.bar.skip = None;
            self.play_queued(i);
            return;
        }
        // Whole seconds, so the countdown repaints once a second.
        let skip = offer.map(|o| match o {
            Offer::UpNext { left } => {
                let card = next
                    .and_then(|i| self.queue.items.get(i))
                    .map(|r| ui::player::NextUp {
                        title: display_title(&r.shown_title()),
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
        if skip != self.ui.bar.skip {
            self.ui.bar.skip = skip;
            self.panels[SKIP].request_repaint();
        }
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
            && !self.ui.adjust.open
            && !self.ui.tracks.open
            && !self.show_browser
            && self.activity.idle_for().as_secs_f32() > self.settings.auto_hide_secs
        {
            self.ui_visible = false;
        }
        // Woken while it opens (Menu, say), the library shows as for any
        // other open.
        let opening_hidden =
            self.opening.hidden && !self.ui_visible && self.ui.opening.title.is_some();
        let browser = (!playing && !opening_hidden) || (self.ui_visible && self.show_browser);
        self.panels[MAIN].visible = browser;
        // Said where it can be acted on, on the library panel.
        if browser && let Some(notice) = self.updates.take_notice() {
            self.ui.toast(notice);
        }
        self.panels[BAR].visible = playing && self.ui_visible && !self.show_browser;
        self.panels[ADJUST].visible = self.panels[BAR].visible && self.ui.adjust.open;
        self.panels[TRACKS].visible = self.panels[BAR].visible && self.ui.tracks.open;
        // The picker opens on its lists, however it was closed.
        if !self.ui.tracks.open {
            self.ui.tracks.timing = None;
            self.ui.tracks.style = false;
        }
        // The picker can take the bar's whole width.
        self.panels[CLOCK].visible = self.panels[BAR].visible && !self.panels[TRACKS].visible;
        let over_video = playing && !browser;
        let live = self
            .ui
            .toast
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed().as_secs_f32() < VIDEO_TOAST_SECS);
        let slow_open = opening_hidden && self.opening.asked.elapsed() >= SLOW_OPEN;
        self.panels[TOAST].visible =
            (over_video && (live || self.ui.bar.skipping_damaged)) || slow_open;
        self.panels[SKIP].visible =
            over_video && (self.ui.bar.skip.is_some() || self.ui.bar.cast_ask.is_some());
        // Said and gone: it doesn't come back when the library opens.
        if over_video && !live {
            self.ui.toast = None;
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
        let mut actions = ui::Actions::default();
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
                updates,
                ..
            } = self;
            let folder_play_all = folder_play_all
                .as_ref()
                .filter(|scan| state.sources.folder_mut().is_some_and(|b| scan.is_of(b)))
                .and_then(FolderPlayAll::status);
            let mut view = View {
                state,
                queue,
                folder_play_all,
                settings,
                services,
                thumbs: if idx == SKIP { skip_thumbs } else { thumbs },
                playback: playback.as_ref(),
                actions: &mut actions,
                passthrough_available,
                devices: &devices,
                battery: battery.shows,
                update: &updates.status,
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
        let mut copied = false;
        for panel in self.panels.iter_mut() {
            if let Some(text) = panel.copied.take() {
                self.typing.copy(text);
                copied = true;
            }
        }
        if self.typing.take_copying() {
            self.ui.toast(if copied {
                tr!("keyboard-copied")
            } else {
                tr!("keyboard-nothing-copied")
            });
        }
        self.panels.paint_strips(renderer, input.time, painted);
        for a in actions {
            self.apply(a);
        }
        if !self.ui.tracks.open || !self.ui_visible || self.show_browser {
            self.close_subtitle_search();
        }
        self.sync_settings();
        hover
    }

    /// What the compositor draws: panels back to front, then pointers,
    /// as quads in the eyes or (when it can) layers of their own.
    fn compose(&mut self, input: &FrameInput, eye: Vec3) -> (Vec<QuadDraw>, Vec<LayerDraw>) {
        let mut quads = Vec::new();
        quads.extend(self.subs.quads(input.dt));
        for p in self.panels.every() {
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
        let mut layers = Vec::new();
        for (key, p) in self.panels.back_to_front(eye) {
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
        let any_ui = self.panels.any_ui();
        if input.layers {
            layers.extend(self.pointer.ray_layers(eye, any_ui));
        } else {
            quads.extend(self.pointer.quads(eye, any_ui));
        }
        quads.extend(self.screen.bracket(eye).into_iter().flatten());
        (quads, layers)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_library_stays_away_while_next_opens_with_the_controls_hidden() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().expect("library"));
        app.ui_visible = false;
        app.opening.hidden = true;
        app.ui.opening.title = Some("Next video".into());
        app.update_visibility();
        assert!(!app.panels[MAIN].visible);
        // Woken meanwhile.
        app.ui_visible = true;
        app.update_visibility();
        assert!(app.panels[MAIN].visible);
        // Failed: the library says why.
        app.ui_visible = false;
        app.ui.opening.title = None;
        app.update_visibility();
        assert!(app.panels[MAIN].visible);
    }

    #[test]
    fn a_slow_open_with_the_controls_hidden_says_so_where_toasts_show() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().expect("library"));
        app.ui_visible = false;
        app.opening.hidden = true;
        app.ui.opening.title = Some("Next video".into());
        app.opening.asked = Instant::now();
        app.update_visibility();
        assert!(!app.panels[TOAST].visible, "a quick open shows nothing");
        app.opening.asked = Instant::now() - SLOW_OPEN;
        app.update_visibility();
        assert!(app.panels[TOAST].visible);
        assert!(!app.panels[MAIN].visible);
        // With the controls up, the library says it instead.
        app.opening.hidden = false;
        app.update_visibility();
        assert!(!app.panels[TOAST].visible);
        assert!(app.panels[MAIN].visible);
    }
}
