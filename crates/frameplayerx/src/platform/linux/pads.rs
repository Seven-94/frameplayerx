//! Gamepads, read as the headset reads them.

use crate::input::evdev::{DeviceStatus, Devices, KmEvent};

pub struct Pads(Devices);

impl Default for Pads {
    fn default() -> Self {
        Self(Devices::gamepads())
    }
}

impl Pads {
    pub fn status(&self) -> DeviceStatus {
        self.0.status()
    }

    /// What was pressed or let go since the last call, let go unless
    /// `focused`.
    pub fn poll(&mut self, focused: bool) -> Vec<KmEvent> {
        self.0.poll(focused)
    }
}
