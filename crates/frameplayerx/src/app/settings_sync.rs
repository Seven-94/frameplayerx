//! Settings changed through the interface: applying them, and saving them.

use super::{ADJUST, App};
use crate::settings::Settings;
use crate::ui;
use std::time::{Duration, Instant};

/// How often settings that couldn't be saved are tried again.
const RETRY: Duration = Duration::from_secs(10);

/// The settings last applied.
pub(super) struct Applied {
    settings: Settings,
    /// When saving them last failed; it is tried again.
    unsaved: Option<Instant>,
}

impl Applied {
    pub(super) fn new(settings: Settings) -> Self {
        Self {
            settings,
            unsaved: None,
        }
    }
}

impl App {
    /// Saves and applies settings edited through the UI.
    pub(super) fn sync_settings(&mut self) {
        if self.settings == self.applied.settings {
            if self.applied.unsaved.is_some_and(|t| t.elapsed() > RETRY) {
                self.save_settings();
            }
            return;
        }
        if self.settings.remote != self.applied.settings.remote {
            self.services.apply_remote(&self.settings);
        }
        if self.settings.haptics_enabled != self.applied.settings.haptics_enabled
            || self.settings.haptics != self.applied.settings.haptics
        {
            self.services.set_haptics(&self.settings);
            if self.settings.haptics_enabled && !self.applied.settings.haptics_enabled {
                self.connect_devices();
            }
        }
        if self.settings.ui_scale != self.applied.settings.ui_scale {
            self.apply_ui_scale();
        }
        if self.settings.clock_24_hour != self.applied.settings.clock_24_hour {
            crate::platform::clock::set_24_hour(self.settings.clock_24_hour);
        }
        if self.settings.language != self.applied.settings.language {
            crate::i18n::set_language(&self.settings.interface_language());
            self.services.set_remote_language();
            // Chinese or Japanese forms of the characters they share.
            for p in self.panels.iter_mut() {
                ui::theme::set_fonts(&p.ctx);
            }
        }
        if self.settings.keyboard != self.applied.settings.keyboard {
            self.ui.keyboard.english = false;
            self.typing.keyboard_changed();
        }
        if self.settings.audio_delay_ms != self.applied.settings.audio_delay_ms
            && let Some(p) = &mut self.playback
        {
            p.audio_delay_ms = self.settings.audio_delay_ms;
            p.apply_timing();
        }
        if self.settings.image_cache_mb != self.applied.settings.image_cache_mb {
            self.services.images.set_limit(self.settings.image_cache_mb);
        }
        if (self.settings.make_thumbnails, self.settings.resume_frames)
            != (
                self.applied.settings.make_thumbnails,
                self.applied.settings.resume_frames,
            )
        {
            self.services.set_worker_options(&self.settings);
        }
        if self.settings.default_view.comfort_focus
            != self.applied.settings.default_view.comfort_focus
        {
            self.panels[ADJUST].request_repaint();
        }
        self.applied.settings = self.settings.clone();
        self.save_settings();
    }

    /// Writes the settings. A failure is shown once and tried again every
    /// [`RETRY`] until it works.
    fn save_settings(&mut self) {
        // "Who's watching?" is nobody's: what changes there lasts until a
        // profile opens.
        if self.ui.profiles.who.is_some() {
            return;
        }
        match self.settings.save_open() {
            Ok(()) => self.applied.unsaved = None,
            Err(e) => {
                if self.applied.unsaved.is_none() {
                    log::warn!("saving settings: {e}");
                    self.ui
                        .toast(tr!("error-save-settings", error = e.to_string()));
                }
                self.applied.unsaved = Some(Instant::now());
            }
        }
    }
}
