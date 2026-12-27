//! Gamepads through XInput, which has Xbox ones and every one Steam makes one
//! of.

use super::window;
use crate::input::evdev::{DeviceStatus, KmEvent};
use crate::input::gamepad::{self, Pad};
use windows_sys::Win32::UI::Input::XboxController::{XINPUT_STATE, XInputGetState};

#[derive(Default)]
pub struct Pads([Option<Pad>; 4]);

impl Pads {
    pub fn status(&self) -> DeviceStatus {
        let gamepad = self.0.iter().flatten().next().map(Pad::names);
        DeviceStatus {
            connected: gamepad
                .map(|_| tr!("window-gamepad").to_string())
                .into_iter()
                .collect(),
            gamepad,
            ..Default::default()
        }
    }

    /// What was pressed or let go since the last call, let go unless
    /// `focused`.
    pub fn poll(&mut self, focused: bool) -> Vec<KmEvent> {
        let connected = window::pads();
        let mut out = Vec::new();
        for (n, slot) in self.0.iter_mut().enumerate() {
            let mut state = XINPUT_STATE::default();
            // SAFETY: a place for the state.
            let read =
                connected >> n & 1 == 1 && unsafe { XInputGetState(n as u32, &mut state) } == 0;
            let changes = if read && focused {
                let pad = slot.get_or_insert_with(|| Pad::new(gamepad::xinput::info()));
                gamepad::xinput::report(pad, &state.Gamepad)
            } else {
                let released = slot.as_mut().map(Pad::release).unwrap_or_default();
                if !read {
                    *slot = None;
                }
                released
            };
            out.extend(changes.into_iter().map(KmEvent::Pad));
        }
        out
    }
}
