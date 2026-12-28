//! Keyboard, mouse and gamepad on a PC: the first two from the app's window
//! ([`super::window`]), gamepads as the system gives them.

use super::window;
use crate::input::evdev::{DeviceStatus, KmEvent, RawMouseButton};
use crate::input::km_bindings::{KeyCode, Modifiers};
#[cfg(target_os = "linux")]
use crate::platform::linux::pads::Pads;
#[cfg(windows)]
use crate::platform::win::pads::Pads;
use std::time::{Duration, Instant};

/// How long after a key was typed the viewer still counts as at the
/// keyboard, so that the floating one stays away.
const TYPING: Duration = Duration::from_secs(300);

/// Reads them once a frame.
#[derive(Default)]
pub struct Reader {
    /// The window had the keyboard and mouse at the last look.
    on: bool,
    typed: Option<Instant>,
    held_keys: Vec<KeyCode>,
    held_buttons: Vec<RawMouseButton>,
    pads: Pads,
    debug: bool,
}

impl Reader {
    pub fn new() -> Self {
        Self {
            debug: std::env::var_os("FRAMEPLAYERX_DEBUG_INPUT").is_some_and(|v| v != "0"),
            ..Self::default()
        }
    }

    pub fn status(&self) -> DeviceStatus {
        let mut status = self.pads.status();
        status
            .connected
            .insert(0, tr!("window-devices").to_string());
        status.keyboard = self.on && self.typed.is_some_and(|at| at.elapsed() < TYPING);
        status.keys = self.on;
        status
    }

    /// What was done since the last call: nothing unless `focused`, when the
    /// viewer is in the app.
    pub fn poll(&mut self, focused: bool) -> Vec<KmEvent> {
        let (on, events) = window::take(focused);
        let mut out = Vec::new();
        if !on && self.on {
            self.let_go(&mut out);
        }
        self.on = on;
        self.pass_on(events, &mut out);
        out.extend(self.pads.poll(focused));
        if self.debug {
            out.iter().for_each(|event| log::info!("input {event:?}"));
        }
        out
    }

    /// Passes on keys and buttons, and the mouse's motion as one.
    fn pass_on(&mut self, events: Vec<KmEvent>, out: &mut Vec<KmEvent>) {
        let (mut moved, mut turned) = ([0.0; 2], [0.0; 2]);
        for event in events {
            match &event {
                KmEvent::MouseMove { dx, dy } => {
                    moved = [moved[0] + dx, moved[1] + dy];
                    continue;
                }
                KmEvent::MouseWheel { dx, dy } => {
                    turned = [turned[0] + dx, turned[1] + dy];
                    continue;
                }
                KmEvent::Key {
                    code,
                    pressed,
                    text,
                    ..
                } => {
                    if text.is_some() {
                        self.typed = Some(Instant::now());
                    }
                    self.held_keys.retain(|k| k != code);
                    if *pressed {
                        self.held_keys.push(*code);
                    }
                }
                KmEvent::MouseButton {
                    button, pressed, ..
                } => {
                    self.held_buttons.retain(|b| b != button);
                    if *pressed {
                        self.held_buttons.push(*button);
                    }
                }
                KmEvent::Pad(_) | KmEvent::Hand(_) => {}
            }
            out.push(event);
        }
        if let [dx, dy] = moved
            && moved != [0.0; 2]
        {
            out.push(KmEvent::MouseMove { dx, dy });
        }
        if let [dx, dy] = turned
            && turned != [0.0; 2]
        {
            out.push(KmEvent::MouseWheel { dx, dy });
        }
    }

    /// Lets go of what was held when the window lost the keyboard: it isn't
    /// told what is let go elsewhere.
    fn let_go(&mut self, out: &mut Vec<KmEvent>) {
        let (pressed, mods) = (false, Modifiers::NONE);
        for button in self.held_buttons.drain(..) {
            out.push(KmEvent::MouseButton {
                button,
                pressed,
                mods,
            });
        }
        for code in self.held_keys.drain(..) {
            out.push(KmEvent::Key {
                code,
                mods,
                pressed,
                repeat: false,
                text: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::km_bindings::MouseBtn;

    #[test]
    fn what_is_held_is_let_go_when_the_window_loses_the_keyboard() {
        let mut reader = Reader::new();
        let mut out = Vec::new();
        let key = |code, pressed| KmEvent::Key {
            code,
            mods: Modifiers::NONE,
            pressed,
            repeat: false,
            text: None,
        };
        let button = |pressed| KmEvent::MouseButton {
            button: RawMouseButton::Other(MouseBtn::Right),
            pressed,
            mods: Modifiers::NONE,
        };
        let events = vec![
            key(KeyCode::A, true),
            KmEvent::MouseMove { dx: 1.0, dy: 2.0 },
            key(KeyCode::A, false),
            key(KeyCode::Left, true),
            KmEvent::MouseMove { dx: 3.0, dy: -1.0 },
            button(true),
        ];
        reader.pass_on(events, &mut out);
        assert_eq!(
            out,
            [
                key(KeyCode::A, true),
                key(KeyCode::A, false),
                key(KeyCode::Left, true),
                button(true),
                KmEvent::MouseMove { dx: 4.0, dy: 1.0 },
            ]
        );
        out.clear();
        reader.let_go(&mut out);
        assert_eq!(out, [button(false), key(KeyCode::Left, false)]);
        assert!(reader.held_keys.is_empty() && reader.held_buttons.is_empty());
    }
}
