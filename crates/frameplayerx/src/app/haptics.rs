//! Connecting the haptic devices off the frame loop.

use super::{App, Job};
use crate::services::Services;
use crate::settings::HapticDeviceConfig;

impl App {
    /// Connects every configured device, while haptics are turned on.
    pub(super) fn connect_devices(&mut self) {
        for cfg in self.settings.haptic_devices.clone() {
            self.connect_device(cfg);
        }
    }

    pub(super) fn connect_device(&mut self, cfg: HapticDeviceConfig) {
        if !self.settings.haptics_enabled {
            return;
        }
        let generation = self.services.haptics_generation();
        self.jobs.spawn("haptics", move || {
            let r = Services::connect_device(&cfg);
            Job::Device(cfg, generation, r)
        });
    }

    /// Device `cfg` connected, asked for in haptics generation `generation`.
    pub(super) fn device_connected(
        &mut self,
        cfg: HapticDeviceConfig,
        generation: u64,
        r: fp_haptics::Result<Box<dyn fp_haptics::Device>>,
    ) {
        // One connected before haptics were turned off and on again, or
        // that was removed or changed meanwhile, is let go.
        if generation != self.services.haptics_generation()
            || !self.settings.haptic_devices.contains(&cfg)
        {
            log::info!("haptics {}: dropped a late connection", cfg.label());
            return;
        }
        if let Err(e) = &r {
            log::warn!("haptics {}: {e}", cfg.label());
            self.ui
                .toast(format!("{}: {}", cfg.label(), crate::errors::haptics(e)));
        }
        self.services.device_connected(cfg, r);
    }
}
