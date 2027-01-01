//! The application: owns the services, the open video and the panels, and
//! turns controller input into UI events and playback commands each frame.

mod actions;
mod activity;
mod adjust;
mod aiming;
mod cast;
mod catalogs;
mod deleting;
mod diagnostics;
mod downloads;
mod drives;
mod feeds;
mod flat_screen;
mod folder_play_all;
mod folders;
mod frame;
mod haptics;
mod input;
mod keys_and_mouse;
mod library;
mod locks;
mod opening;
mod panels;
mod perf_overlay;
mod placement;
mod player;
mod playlists;
mod plex;
mod profiles;
mod queue;
mod quick_connect;
pub(crate) mod remote;
mod scans;
mod scenery;
mod seek_preview;
mod settings_sync;
mod sources;
mod subtitle_search;
mod subtitles;
mod tasks;
mod tracks;
mod typing;
mod updates;
mod worker;

use activity::Activity;
use aiming::Aiming;
use drives::Drives;
use feeds::Feeds;
use flat_screen::FlatScreen;
use folder_play_all::FolderPlayAll;
pub use frame::{FrameInput, LayerDraw};
use frame::{escape, key};
use input::Gestures;
use keys_and_mouse::KeysAndMouse;
use opening::Opening;
use panels::{ADJUST, BAR, CLOCK, KEYBOARD, MAIN, PERF, Panels, SKIP, TOAST, TRACKS, WAKE};
use perf_overlay::PerfOverlay;
use placement::Placement;
use profiles::Waiting;
pub use profiles::{Handover, ProfileChange, first_app, make_app, next_app};
use scenery::Scenery;
use settings_sync::Applied;
use subtitles::Subtitles;
use tasks::Job;
use typing::Typing;
use updates::Updates;

use crate::jobs::Jobs;
use crate::platform::battery;
use crate::playback::{self, OpenRequest, Opened, Playback};
use crate::services::{Mode, Services};
use crate::settings::{SCREEN_HEIGHT_MAX, SCREEN_WIDTH, Settings, UI_SCALES, VIEWER_OFFSET};
use crate::ui::{self, Action, Browse, Screen, SourcePage, SourceView, UiState, View};
use crate::world::{Panel, Pointer};
use fp_core::format::Projection;
use fp_library::Library;
use fp_media::{PlayerState, VideoFrame};
use fp_render::{QuadDraw, Renderer, VideoParams};
use fp_xr::{Controllers, Hand};
use glam::{Mat4, Quat, Vec2, Vec3};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

pub struct App {
    pub settings: Settings,
    applied: Applied,
    /// The latest Quick Connect pairing code request.
    quick_connect_request: u64,
    services: Services,
    pub ui: UiState,
    thumbs: ui::thumbs::Thumbs,
    /// A toast said what the metadata worker is doing (see `poll_worker`).
    worker_told: bool,
    /// The Up next card's pictures: a panel draws only textures loaded into
    /// its own context.
    skip_thumbs: ui::thumbs::Thumbs,
    panels: Panels,
    seek_preview: Option<seek_preview::SeekPreview>,
    perf: PerfOverlay,
    subs: Subtitles,
    pointer: Pointer,
    aiming: Aiming,
    /// The headset's battery, beside the clocks.
    pub battery: battery::Gauge,
    km: KeysAndMouse,
    typing: Typing,
    pub playback: Option<Playback>,
    opening: Opening,
    /// When Steam's browser helpers were last ended.
    decoder_freed_at: Option<Instant>,
    subtitle_search: subtitle_search::Service,
    cast: cast::Cast,
    /// The headset was off last frame ([`FrameInput::headset_off`]).
    headset_off: bool,
    jobs: Jobs<Job>,
    /// What tells the scan of each share being scanned to give up.
    share_scans: HashMap<String, Arc<AtomicBool>>,
    folder_play_all: Option<FolderPlayAll>,
    placement: Placement,
    screen: FlatScreen,
    scenery: Scenery,
    ui_visible: bool,
    show_browser: bool,
    activity: Activity,
    gestures: Gestures,
    /// Up next: the list the open video came from, for next/previous.
    queue: playback::queue::Queue,
    published: remote::Published,
    updates: Updates,
    /// Another copy was started and quit again, as this one is open: to be
    /// said once it can be read, not behind SteamVR's dashboard.
    already_open: bool,
    drives: Drives,
    feeds: Feeds,
    /// The downloads' generation last shown.
    downloads_seen: u64,
    quit: bool,
    restart: bool,
    /// A profile to open, or "Who's watching?", for the main loop.
    profile_change: Option<ProfileChange>,
    waiting: Waiting,
}

impl App {
    pub fn new(settings: Settings, library: Library) -> App {
        App::build(settings, library, Mode::Open, None)
    }

    /// The open profile's app, going on from `handover`.
    pub fn handed(settings: Settings, library: Library, handover: Handover) -> App {
        App::build(settings, library, Mode::Open, Some(handover))
    }

    /// Only the page asking to update FramePlayerX, for a library this
    /// version can't use ([`fp_library::Error::TooNew`]).
    pub fn outdated(settings: Settings, handover: Option<Handover>) -> fp_library::Result<App> {
        Ok(App::build(
            settings,
            Library::open_in_memory()?,
            Mode::Outdated,
            handover,
        ))
    }

    fn build(
        settings: Settings,
        library: Library,
        mode: Mode,
        mut handover: Option<Handover>,
    ) -> App {
        crate::i18n::set_language(&settings.interface_language());
        crate::platform::clock::set_24_hour(settings.clock_24_hour);
        let outdated = mode == Mode::Outdated;
        let remote = handover.as_mut().map(|h| std::mem::take(&mut h.remote));
        let services = Services::new(&settings, library, mode, remote);
        let thumbs = ui::thumbs::Thumbs::new(services.opener.clone(), services.images.clone(), 3);
        let skip_thumbs =
            ui::thumbs::Thumbs::new(services.opener.clone(), services.images.clone(), 1);
        let subtitle_search = subtitle_search::Service::new();
        let placement = Placement::new(settings.panel_offsets);
        let mut app = App {
            applied: Applied::new(settings.clone()),
            quick_connect_request: 0,
            settings,
            services,
            ui: UiState {
                outdated,
                profiles: ui::profiles::State::read((mode == Mode::Who).then(Default::default)),
                ..UiState::default()
            },
            thumbs,
            worker_told: false,
            skip_thumbs,
            panels: Panels::new(),
            seek_preview: None,
            perf: PerfOverlay::new(),
            subs: Subtitles::new(),
            pointer: Pointer::default(),
            aiming: Aiming::default(),
            battery: battery::Gauge::new(),
            km: KeysAndMouse::default(),
            typing: Typing::default(),
            playback: None,
            opening: Opening::new(),
            decoder_freed_at: None,
            subtitle_search,
            cast: cast::Cast::default(),
            headset_off: false,
            jobs: Jobs::new(),
            share_scans: HashMap::new(),
            folder_play_all: None,
            placement,
            screen: FlatScreen::default(),
            scenery: Scenery::default(),
            ui_visible: true,
            show_browser: true,
            activity: Activity::new(),
            gestures: Gestures::default(),
            queue: Default::default(),
            published: remote::Published::new(),
            updates: Updates::default(),
            already_open: false,
            drives: Drives::new(),
            downloads_seen: 0,
            feeds: Feeds::default(),
            quit: false,
            restart: false,
            profile_change: None,
            waiting: Waiting::default(),
        };
        app.apply_ui_scale();
        if let Some(h) = handover {
            app.take_over(h);
        }
        // One under way or done goes on from the profile before.
        let check = app.updates.wants_check();
        let channel = app.settings.update_channel;
        match mode {
            Mode::Who => return app,
            Mode::Outdated => {
                if check {
                    app.updates.check(channel);
                }
                return app;
            }
            Mode::Open => {}
        }
        // What is the headset's is done by the first profile opened.
        static STARTED: AtomicBool = AtomicBool::new(false);
        let first = !STARTED.swap(true, std::sync::atomic::Ordering::Relaxed);
        app.refresh_subtitle_account();
        app.maintain_subtitle_downloads();
        if first {
            app.updates.clear_old();
            app.check_last_run();
        }
        app.scan_libraries(|_| true, false, false);
        app.connect_devices();
        if check && app.settings.check_updates && fp_updater::RELEASE_PUBLIC_KEY.is_some() {
            if first {
                app.updates.check_at_start(channel);
            } else {
                app.updates.check(channel);
            }
        }
        app
    }

    /// Settings › Interface size, on every panel.
    fn apply_ui_scale(&mut self) {
        let scale = self
            .settings
            .ui_scale
            .clamp(*UI_SCALES.start(), *UI_SCALES.end());
        for p in self.panels.every() {
            p.set_scale(scale);
        }
        if let Some(preview) = self.seek_preview.as_mut() {
            preview.panel.set_scale(scale);
        }
    }

    pub fn set_about(&mut self, about: Vec<(String, String)>) {
        self.ui.settings_page.about = about;
    }

    /// One line about the open video and the UI, for the preview harness.
    pub fn status_line(&self) -> String {
        let ui = format!(
            "ui_visible={} browser={} adjust={} tracks={}",
            self.ui_visible, self.show_browser, self.ui.adjust.open, self.ui.tracks.open
        );
        match &self.playback {
            Some(p) => format!(
                "{} playing={} state={:?} pos={:.1}/{:.1} vol={:.2} zoom={:.2} yaw={:.1} pitch={:.1} \
                 queue={}/{} paused={} {ui}",
                p.title,
                p.transcoding.as_ref().map_or("file", |t| t.label.as_str()),
                p.player.state(),
                p.player.position(),
                p.player.duration(),
                p.player.volume(),
                p.settings.zoom,
                p.settings.yaw,
                p.settings.pitch,
                self.queue.pos + 1,
                self.queue.items.len(),
                p.player.is_paused()
            ),
            None => format!("no video, screen={:?} {ui}", self.ui.screen),
        }
    }

    /// Repaints every panel next frame (the preview changed the UI state).
    pub fn repaint_all(&mut self) {
        self.panels.request_repaint();
    }

    /// The renderer's image of a visible panel, for preview screenshots.
    pub fn panel_id(&self, name: &str) -> Option<fp_render::PanelId> {
        let p = match name {
            "subs" => &self.subs.panel,
            "seek-preview" => &self.seek_preview.as_ref()?.panel,
            _ => self.panels.named(name)?,
        };
        p.visible.then_some(p.id).flatten()
    }

    /// World position of a fractional point on a visible panel.
    pub fn panel_point(&self, name: &str, x: f32, y: f32) -> Option<Vec3> {
        let p = self.panels.named(name).filter(|p| p.visible)?;
        let pts = p.points();
        Some(p.world_point(egui::pos2(x * pts.x, y * pts.y)))
    }

    /// Another copy was started, and quit as this one is open.
    pub fn another_copy_started(&mut self) {
        self.already_open = true;
    }

    pub fn shutdown(mut self) {
        self.finish();
        Self::wait(self.services);
    }

    /// Shuts down for another profile's app. What has to be waited for, a
    /// server or a read that doesn't answer, is on a thread of its own, as
    /// the frames go on.
    pub fn leave(mut self) {
        self.finish();
        let services = self.services;
        let spawned = std::thread::Builder::new()
            .name("fp-leave".into())
            .spawn(move || Self::wait(services));
        if let Err(e) = spawned {
            log::warn!("the profile before closed on the frame loop: {e}");
        }
    }

    /// Ends and saves all that needs the open profile's folders.
    fn finish(&mut self) {
        self.cancel_folder_play_all();
        self.close_subtitle_search();
        // Cut short the thumbnail being made, so stopping the worker
        // doesn't wait for it.
        self.services.set_worker_busy(true);
        if let Some(p) = self.playback.take() {
            p.close(&self.services.library);
        }
        self.sync_settings();
        if let Some(r) = self.services.remote.take() {
            r.stop();
        }
        self.services.stop_background();
    }

    fn wait(mut services: Services) {
        services.watch.flush(Duration::from_secs(3));
        if let Some(w) = services.worker.take() {
            w.stop();
        }
    }
}
