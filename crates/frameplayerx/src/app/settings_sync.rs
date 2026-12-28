//! Settings changed through the interface: applying them, and saving them.
//! And what else the Settings page asks for.

use super::{ADJUST, App, Job};
use crate::settings::Settings;
use crate::ui::{self, SettingsAction};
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
    pub(super) fn settings_action(&mut self, a: SettingsAction) {
        match a {
            SettingsAction::SetAudioOutput(output) => {
                self.settings.audio_device = "default".into();
                self.settings.audio_output = output;
                if let Some(p) = self.player() {
                    p.set_audio_output(self.settings.audio_backend());
                }
            }
            SettingsAction::ClearImageCache => {
                // Pictures on screen load again from their servers.
                self.thumbs.forget_remote();
                self.skip_thumbs.forget_remote();
                let images = self.services.images.clone();
                // A full cache is thousands of files: not on this thread.
                self.jobs.spawn("clear-images", move || {
                    let mb = images.clear().div_ceil(1 << 20);
                    Job::Toast(tr!("toast-image-cache-cleared", mb = mb))
                });
            }
            SettingsAction::AddHapticDevice(cfg) => {
                if !self.settings.haptic_devices.contains(&cfg) {
                    self.settings.haptic_devices.push(cfg.clone());
                }
                self.connect_device(cfg);
            }
            SettingsAction::RemoveHapticDevice(i) => {
                if i < self.settings.haptic_devices.len() {
                    let cfg = self.settings.haptic_devices.remove(i);
                    self.services.remove_device(&cfg);
                }
            }
            SettingsAction::ReconnectHapticDevices => {
                self.services.remove_devices();
                self.connect_devices();
            }
            SettingsAction::CheckUpdates => self.updates.check(self.settings.update_channel),
            SettingsAction::InstallUpdate => self.updates.install(),
        }
    }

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
            self.name_own_places();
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
