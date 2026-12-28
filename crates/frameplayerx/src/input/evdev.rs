//! Keyboard, mouse and gamepad input on Linux via `/dev/input/event*`; on a
//! PC only gamepads, the rest coming from the app's window ([`crate::platform::pc`]).
//!
//! FramePlayerX runs directly against OpenXR without a desktop window, so
//! Bluetooth and USB keyboards, mice, trackpads, media remotes and gamepads are
//! read non-exclusively (`O_NONBLOCK`, never `EVIOCGRAB`) from `evdev`, and only
//! those: the headset's own buttons are on other buses. `inotify` watches
//! `/dev/input` so devices paired or woken mid-video attach at once. While the
//! OpenXR session does not have focus, incoming events are discarded and held
//! keys/buttons are released so SteamVR overlay input never leaks into the
//! player.

// What only Linux has is still built and tested on Windows.
#![cfg_attr(windows, allow(dead_code))]

use crate::input::gamepad::{self, PadChange, PadNames};
use crate::input::hand_buttons::HandChange;
use crate::input::km_bindings::{InputBind, KeyCode, Modifiers, MouseBtn};
#[cfg(target_os = "linux")]
use std::collections::BTreeSet;

/// Mouse buttons reported by `evdev`, including left click.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RawMouseButton {
    Left,
    Other(MouseBtn),
}

/// One normalized keyboard, mouse, gamepad or VR controller event for [`crate::app::App`].
#[derive(Clone, Debug, PartialEq)]
pub enum KmEvent {
    Key {
        code: KeyCode,
        mods: Modifiers,
        pressed: bool,
        repeat: bool,
        text: Option<String>,
    },
    MouseButton {
        button: RawMouseButton,
        pressed: bool,
        mods: Modifiers,
    },
    /// Relative pointer motion in counts (right and down positive, as on a
    /// desk).
    MouseMove {
        dx: f32,
        dy: f32,
    },
    /// Scroll wheel motion in notches (up and right positive).
    MouseWheel {
        dx: f32,
        dy: f32,
    },
    Pad(PadChange),
    /// A VR controller other than the Frame's.
    Hand(HandChange),
}

impl KmEvent {
    /// The key or button this presses, if an action can be given to it.
    pub fn pressed(&self) -> Option<InputBind> {
        match *self {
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
            KmEvent::Pad(change) if change.push > 0.0 && !change.held => {
                Some(InputBind::pad(change.button))
            }
            KmEvent::Hand(change) if change.push > 0.0 && !change.held => Some(change.bind()),
            _ => None,
        }
    }
}

/// Connected devices for Settings › Input devices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceStatus {
    /// Those that can be read, deduplicated.
    pub connected: Vec<String>,
    /// One of them has letter keys, so typing needs no floating keyboard.
    pub keyboard: bool,
    /// One of them has keys, if only a media remote's.
    pub keys: bool,
    /// One of them is a gamepad, with its buttons named so.
    pub gamepad: Option<PadNames>,
    /// Matching devices present in `/sys/class/input` whose `/dev/input/event*`
    /// node returned `EACCES`.
    pub denied: Vec<String>,
}

/// Tests bit `bit` in a Linux `/sys/class/input/event*/device/capabilities/*`
/// hex mask (space-separated `unsigned long` words, most-significant word
/// first).
pub fn sysfs_has_bit(mask: &str, bit: usize) -> bool {
    let word_bits = usize::BITS as usize;
    let word_idx = bit / word_bits;
    let bit_in_word = bit % word_bits;
    let Some(word) = mask.split_whitespace().rev().nth(word_idx) else {
        return false;
    };
    usize::from_str_radix(word, 16)
        .ok()
        .is_some_and(|v| (v >> bit_in_word) & 1 != 0)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub keyboard: bool,
    /// Letter keys: a keyboard that types, not only media keys.
    pub letters: bool,
    pub mouse: bool,
    pub touchpad: bool,
    pub hi_res_wheel: bool,
    pub gamepad: bool,
}

impl Capabilities {
    pub fn relevant(self) -> bool {
        self.keyboard || self.mouse || self.touchpad || self.gamepad
    }
}

/// Classifies an `evdev` node from its sysfs name and capability bitmasks.
pub fn classify_device(
    name: &str,
    ev: &str,
    key: &str,
    rel: &str,
    abs: &str,
    props: &str,
) -> Capabilities {
    let lower = name.trim().to_ascii_lowercase();
    // Short ones only as whole words: "mic" is in "Microsoft" and
    // "Ergonomic", "imu" in "simulator".
    let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    let ignored = [
        "power button",
        "sleep button",
        "lid switch",
        "video bus",
        "steamvr",
        "openxr",
        "hdmi",
        "headphone",
        "line out",
        "microphone",
        "accelerometer",
        "gyroscope",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
        || ["mic", "imu"].iter().any(|word| words.contains(word));
    if ignored {
        return Capabilities::default();
    }

    const EV_KEY: usize = 0x01;
    const EV_REL: usize = 0x02;
    const EV_ABS: usize = 0x03;
    const REL_X: usize = 0x00;
    const REL_Y: usize = 0x01;
    const REL_WHEEL_HI_RES: usize = 0x0b;
    const ABS_X: usize = 0x00;
    const ABS_Y: usize = 0x01;
    const BTN_LEFT: usize = 0x110;
    const INPUT_PROP_POINTER: usize = 0x00;

    let has_key = sysfs_has_bit(ev, EV_KEY);
    let alpha_count = (16..=50).filter(|&b| sysfs_has_bit(key, b)).count();
    let media = [113usize, 114, 115, 163, 164, 165, 200, 207]
        .into_iter()
        .any(|b| sysfs_has_bit(key, b));
    let gamepad = has_key
        && gamepad::is_gamepad(
            |b| sysfs_has_bit(key, b),
            |a| sysfs_has_bit(ev, EV_ABS) && sysfs_has_bit(abs, a),
        );
    let letters = has_key && alpha_count >= 10;
    let keyboard = letters || (has_key && media && !gamepad);

    let mouse = sysfs_has_bit(ev, EV_REL)
        && sysfs_has_bit(rel, REL_X)
        && sysfs_has_bit(rel, REL_Y)
        && has_key
        && sysfs_has_bit(key, BTN_LEFT);

    let touchpad = !mouse
        && sysfs_has_bit(ev, EV_ABS)
        && sysfs_has_bit(abs, ABS_X)
        && sysfs_has_bit(abs, ABS_Y)
        && sysfs_has_bit(props, INPUT_PROP_POINTER)
        && has_key
        && sysfs_has_bit(key, BTN_LEFT);

    let hi_res_wheel = sysfs_has_bit(rel, REL_WHEEL_HI_RES);
    Capabilities {
        keyboard,
        letters,
        mouse,
        touchpad,
        hi_res_wheel,
        // A receiver for several devices can claim a gamepad's buttons too.
        gamepad: gamepad && !letters && !mouse && !touchpad,
    }
}

/// Whether a device on the bus `bustype` (hex, as sysfs gives it) is plugged
/// in by USB or paired over Bluetooth. The headset's own buttons sit on other
/// buses, and SteamOS already acts on them.
pub fn external_bus(bustype: &str) -> bool {
    const BUS_USB: u16 = 0x03;
    const BUS_BLUETOOTH: u16 = 0x05;
    matches!(
        u16::from_str_radix(bustype.trim(), 16),
        Ok(BUS_USB | BUS_BLUETOOTH)
    )
}

/// Cleans up multi-interface HID names (e.g. `"Keychron K3 Keyboard"` and
/// `"Keychron K3 Consumer Control"` -> `"Keychron K3"`).
pub fn clean_device_name(raw: &str) -> String {
    let mut s = raw.trim();
    for suffix in [
        " (AVRCP)",
        " Consumer Control",
        " System Control",
        " Wireless Radio Control",
        " Keyboard",
    ] {
        if let Some(stripped) = s.strip_suffix(suffix)
            && !stripped.trim().is_empty()
        {
            s = stripped.trim();
        }
    }
    s.to_string()
}

/// Pure-Rust US QWERTY printable character fallback used when
/// `libxkbcommon.so.0` is unavailable, and in unit tests.
pub fn us_qwerty_text(code: KeyCode, mods: Modifiers, caps_lock: bool) -> Option<String> {
    if mods.ctrl || mods.alt {
        return None;
    }
    use KeyCode as K;
    let letter = match code {
        K::A => Some('a'),
        K::B => Some('b'),
        K::C => Some('c'),
        K::D => Some('d'),
        K::E => Some('e'),
        K::F => Some('f'),
        K::G => Some('g'),
        K::H => Some('h'),
        K::I => Some('i'),
        K::J => Some('j'),
        K::K => Some('k'),
        K::L => Some('l'),
        K::M => Some('m'),
        K::N => Some('n'),
        K::O => Some('o'),
        K::P => Some('p'),
        K::Q => Some('q'),
        K::R => Some('r'),
        K::S => Some('s'),
        K::T => Some('t'),
        K::U => Some('u'),
        K::V => Some('v'),
        K::W => Some('w'),
        K::X => Some('x'),
        K::Y => Some('y'),
        K::Z => Some('z'),
        _ => None,
    };
    if let Some(ch) = letter {
        let upper = mods.shift ^ caps_lock;
        return Some((if upper { ch.to_ascii_uppercase() } else { ch }).to_string());
    }
    let ch = match (code, mods.shift) {
        (K::Space, _) => ' ',
        (K::Digit1, false) | (K::Kp1, _) => '1',
        (K::Digit2, false) | (K::Kp2, _) => '2',
        (K::Digit3, false) | (K::Kp3, _) => '3',
        (K::Digit4, false) | (K::Kp4, _) => '4',
        (K::Digit5, false) | (K::Kp5, _) => '5',
        (K::Digit6, false) | (K::Kp6, _) => '6',
        (K::Digit7, false) | (K::Kp7, _) => '7',
        (K::Digit8, false) | (K::Kp8, _) => '8',
        (K::Digit9, false) | (K::Kp9, _) => '9',
        (K::Digit0, false) | (K::Kp0, _) => '0',
        (K::Digit1, true) => '!',
        (K::Digit2, true) => '@',
        (K::Digit3, true) => '#',
        (K::Digit4, true) => '$',
        (K::Digit5, true) => '%',
        (K::Digit6, true) => '^',
        (K::Digit7, true) => '&',
        (K::Digit8, true) | (K::KpMultiply, _) => '*',
        (K::Digit9, true) => '(',
        (K::Digit0, true) => ')',
        (K::Minus, false) | (K::KpMinus, _) => '-',
        (K::Minus, true) => '_',
        (K::Equal, false) => '=',
        (K::Equal, true) | (K::KpPlus, _) => '+',
        (K::LeftBracket, false) => '[',
        (K::LeftBracket, true) => '{',
        (K::RightBracket, false) => ']',
        (K::RightBracket, true) => '}',
        (K::Backslash, false) => '\\',
        (K::Backslash, true) => '|',
        (K::Semicolon, false) => ';',
        (K::Semicolon, true) => ':',
        (K::Apostrophe, false) => '\'',
        (K::Apostrophe, true) => '"',
        (K::Grave, false) => '`',
        (K::Grave, true) => '~',
        (K::Comma, false) => ',',
        (K::Comma, true) => '<',
        (K::Period, false) | (K::KpDot, _) => '.',
        (K::Period, true) => '>',
        (K::Slash, false) | (K::KpDivide, _) => '/',
        (K::Slash, true) => '?',
        _ => return None,
    };
    Some(ch.to_string())
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::input::gamepad::{Pad, PadInfo, SteamCopies};
    use std::collections::HashMap;
    use std::ffi::{CString, c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    /// How long after a gamepad connects Steam may take to say it has made a
    /// copy of it.
    const STEAM_COPY_WAIT: Duration = Duration::from_secs(1);

    const EV_SYN: u16 = 0x00;
    const SYN_DROPPED: u16 = 3;
    const EV_KEY: u16 = 0x01;
    const EV_REL: u16 = 0x02;
    const EV_ABS: u16 = 0x03;

    const REL_X: u16 = 0x00;
    const REL_Y: u16 = 0x01;
    const REL_HWHEEL: u16 = 0x06;
    const REL_WHEEL: u16 = 0x08;
    const REL_WHEEL_HI_RES: u16 = 0x0b;
    const REL_HWHEEL_HI_RES: u16 = 0x0c;

    const ABS_X: u16 = 0x00;
    const ABS_Y: u16 = 0x01;

    const BTN_LEFT: u16 = 0x110;
    const BTN_RIGHT: u16 = 0x111;
    const BTN_MIDDLE: u16 = 0x112;
    const BTN_SIDE: u16 = 0x113;
    const BTN_EXTRA: u16 = 0x114;
    const BTN_TOUCH: u16 = 0x14a;

    const KEY_LEFTCTRL: u16 = 29;
    const KEY_RIGHTCTRL: u16 = 97;
    const KEY_LEFTSHIFT: u16 = 42;
    const KEY_RIGHTSHIFT: u16 = 54;
    const KEY_LEFTALT: u16 = 56;
    const KEY_RIGHTALT: u16 = 100;
    const KEY_CAPSLOCK: u16 = 58;

    #[repr(C)]
    struct XkbRuleNames {
        rules: *const c_char,
        model: *const c_char,
        layout: *const c_char,
        variant: *const c_char,
        options: *const c_char,
    }

    pub struct XkbTranslator {
        _lib: libloading::Library,
        ctx: *mut c_void,
        keymap: *mut c_void,
        state: *mut c_void,
        context_unref: unsafe extern "C" fn(*mut c_void),
        keymap_unref: unsafe extern "C" fn(*mut c_void),
        state_unref: unsafe extern "C" fn(*mut c_void),
        state_new: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        state_update_key: unsafe extern "C" fn(*mut c_void, u32, u32) -> u32,
        #[cfg(target_arch = "x86_64")]
        state_update_mask: unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32, u32, u32) -> u32,
        state_key_get_utf8: unsafe extern "C" fn(*mut c_void, u32, *mut c_char, usize) -> c_int,
        state_key_get_one_sym: unsafe extern "C" fn(*mut c_void, u32) -> u32,
        compose: Option<Compose>,
    }

    /// The system's compose table for the locale, which turns a sequence
    /// such as a dead key then a letter into one character (´ then e is é).
    /// Freed by [`XkbTranslator`], which holds the library.
    struct Compose {
        table: *mut c_void,
        state: *mut c_void,
        table_unref: unsafe extern "C" fn(*mut c_void),
        state_unref: unsafe extern "C" fn(*mut c_void),
        feed: unsafe extern "C" fn(*mut c_void, u32) -> c_int,
        status: unsafe extern "C" fn(*mut c_void) -> c_int,
        get_utf8: unsafe extern "C" fn(*mut c_void, *mut c_char, usize) -> c_int,
        reset: unsafe extern "C" fn(*mut c_void),
    }

    /// `xkb_compose_status` values.
    const COMPOSE_COMPOSING: c_int = 1;
    const COMPOSE_COMPOSED: c_int = 2;
    const COMPOSE_CANCELLED: c_int = 3;

    impl Drop for XkbTranslator {
        fn drop(&mut self) {
            // SAFETY: pointers came from xkb_*_new in `XkbTranslator::new` and
            // `_lib` outlives them because fields drop in declaration order
            // after `Drop::drop` runs.
            unsafe {
                if let Some(c) = &self.compose {
                    (c.state_unref)(c.state);
                    (c.table_unref)(c.table);
                }
                (self.state_unref)(self.state);
                (self.keymap_unref)(self.keymap);
                (self.context_unref)(self.ctx);
            }
        }
    }

    impl XkbTranslator {
        fn new() -> Option<Self> {
            let (layout, variant) = system_xkb_layout();
            Self::with_layout(&layout, &variant, &compose_locale())
        }

        fn with_layout(layout: &str, variant: &str, locale: &str) -> Option<Self> {
            let c_layout = CString::new(layout).ok();
            let c_variant = CString::new(variant).ok();
            let names = XkbRuleNames {
                rules: std::ptr::null(),
                model: std::ptr::null(),
                layout: c_layout.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                variant: c_variant.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                options: std::ptr::null(),
            };
            Self::with_keymap(locale, |lib, ctx| {
                // SAFETY: a stable C ABI symbol, called with a valid context
                // and names that outlive the call.
                unsafe {
                    let keymap_new: unsafe extern "C" fn(
                        *mut c_void,
                        *const XkbRuleNames,
                        u32,
                    ) -> *mut c_void = *lib.get(b"xkb_keymap_new_from_names\0").ok()?;
                    Some(keymap_new(ctx, &names, 0))
                }
            })
        }

        /// With the layout the desktop uses now, else as [`Self::new`].
        #[cfg(target_arch = "x86_64")]
        pub fn of_the_screen() -> Option<Self> {
            Self::with_keymap(&compose_locale(), |_, ctx| x_servers_keymap(ctx)).or_else(Self::new)
        }

        /// What a key types with the X server's modifiers and layout group
        /// held.
        #[cfg(target_arch = "x86_64")]
        pub fn text(&mut self, evdev_code: u16, mods: u16, group: u16) -> Option<String> {
            // SAFETY: `self.state` is a valid `xkb_state`.
            unsafe {
                (self.state_update_mask)(self.state, mods.into(), 0, 0, 0, 0, group.into());
            }
            self.typed(u32::from(evdev_code) + 8)
        }

        fn with_keymap(
            locale: &str,
            make: impl FnOnce(&libloading::Library, *mut c_void) -> Option<*mut c_void>,
        ) -> Option<Self> {
            // SAFETY: loading the system's shared `libxkbcommon.so.0` and
            // looking up its stable C ABI symbols.
            unsafe {
                let lib = libloading::Library::new("libxkbcommon.so.0").ok()?;
                let context_new: unsafe extern "C" fn(u32) -> *mut c_void =
                    *lib.get(b"xkb_context_new\0").ok()?;
                let context_unref: unsafe extern "C" fn(*mut c_void) =
                    *lib.get(b"xkb_context_unref\0").ok()?;
                let keymap_unref: unsafe extern "C" fn(*mut c_void) =
                    *lib.get(b"xkb_keymap_unref\0").ok()?;
                let state_new: unsafe extern "C" fn(*mut c_void) -> *mut c_void =
                    *lib.get(b"xkb_state_new\0").ok()?;
                let state_unref: unsafe extern "C" fn(*mut c_void) =
                    *lib.get(b"xkb_state_unref\0").ok()?;
                let state_update_key: unsafe extern "C" fn(*mut c_void, u32, u32) -> u32 =
                    *lib.get(b"xkb_state_update_key\0").ok()?;
                #[cfg(target_arch = "x86_64")]
                let state_update_mask = *lib.get(b"xkb_state_update_mask\0").ok()?;
                let state_key_get_utf8: unsafe extern "C" fn(
                    *mut c_void,
                    u32,
                    *mut c_char,
                    usize,
                ) -> c_int = *lib.get(b"xkb_state_key_get_utf8\0").ok()?;
                let state_key_get_one_sym: unsafe extern "C" fn(*mut c_void, u32) -> u32 =
                    *lib.get(b"xkb_state_key_get_one_sym\0").ok()?;

                let ctx = context_new(0);
                if ctx.is_null() {
                    return None;
                }
                let keymap = make(&lib, ctx).unwrap_or(std::ptr::null_mut());
                if keymap.is_null() {
                    context_unref(ctx);
                    return None;
                }
                let state = state_new(keymap);
                if state.is_null() {
                    keymap_unref(keymap);
                    context_unref(ctx);
                    return None;
                }
                let compose = load_compose(&lib, ctx, locale);
                Some(Self {
                    _lib: lib,
                    ctx,
                    keymap,
                    state,
                    context_unref,
                    keymap_unref,
                    state_unref,
                    state_new,
                    state_update_key,
                    #[cfg(target_arch = "x86_64")]
                    state_update_mask,
                    state_key_get_utf8,
                    state_key_get_one_sym,
                    compose,
                })
            }
        }

        fn reset(&mut self) {
            // SAFETY: `self.keymap`, `self.state` and the compose state are
            // valid XKB objects.
            unsafe {
                let fresh = (self.state_new)(self.keymap);
                if !fresh.is_null() {
                    (self.state_unref)(self.state);
                    self.state = fresh;
                }
                if let Some(c) = &self.compose {
                    (c.reset)(c.state);
                }
            }
        }

        fn key_event(
            &mut self,
            evdev_code: u16,
            pressed: bool,
            repeat: bool,
            ctrl: bool,
        ) -> Option<String> {
            let xkb_key = u32::from(evdev_code) + 8;
            let text = (pressed && !ctrl).then(|| self.typed(xkb_key)).flatten();
            if !repeat {
                // SAFETY: `self.state` is a valid `xkb_state`.
                unsafe {
                    (self.state_update_key)(self.state, xkb_key, u32::from(pressed));
                }
            }
            text
        }

        /// What pressing `xkb_key` types: the composed character when it ends
        /// a sequence such as a dead key then a letter, nothing while one is
        /// under way or was cancelled, else the key's own character.
        fn typed(&self, xkb_key: u32) -> Option<String> {
            if let Some(c) = &self.compose {
                // SAFETY: `self.state` and `c.state` are valid XKB objects.
                let status = unsafe {
                    (c.feed)(c.state, (self.state_key_get_one_sym)(self.state, xkb_key));
                    (c.status)(c.state)
                };
                if matches!(
                    status,
                    COMPOSE_COMPOSING | COMPOSE_COMPOSED | COMPOSE_CANCELLED
                ) {
                    let text = (status == COMPOSE_COMPOSED)
                        // SAFETY: `c.state` is valid; `utf8` passes its buffer.
                        .then(|| utf8(|buf, len| unsafe { (c.get_utf8)(c.state, buf, len) }))
                        .flatten();
                    if status != COMPOSE_COMPOSING {
                        // SAFETY: `c.state` is a valid compose state.
                        unsafe { (c.reset)(c.state) };
                    }
                    return text;
                }
            }
            // SAFETY: `self.state` is valid; `utf8` passes its buffer.
            utf8(|buf, len| unsafe { (self.state_key_get_utf8)(self.state, xkb_key, buf, len) })
        }
    }

    /// The X server's keymap for the context `ctx`, null if it gives none.
    #[cfg(target_arch = "x86_64")]
    fn x_servers_keymap(ctx: *mut c_void) -> Option<*mut c_void> {
        type Connection = *mut c_void;
        // SAFETY: stable C ABI symbols of the system's libraries, called with
        // a connection of our own that is closed after the last use.
        unsafe {
            let xcb = libloading::Library::new("libxcb.so.1").ok()?;
            let x11 = libloading::Library::new("libxkbcommon-x11.so.0").ok()?;
            let connect: unsafe extern "C" fn(*const c_char, *mut c_int) -> Connection =
                *xcb.get(b"xcb_connect\0").ok()?;
            let has_error: unsafe extern "C" fn(Connection) -> c_int =
                *xcb.get(b"xcb_connection_has_error\0").ok()?;
            let disconnect: unsafe extern "C" fn(Connection) =
                *xcb.get(b"xcb_disconnect\0").ok()?;
            let set_up: unsafe extern "C" fn(
                Connection,
                u16,
                u16,
                c_int,
                *mut u16,
                *mut u16,
                *mut u8,
                *mut u8,
            ) -> c_int = *x11.get(b"xkb_x11_setup_xkb_extension\0").ok()?;
            let keyboard: unsafe extern "C" fn(Connection) -> i32 =
                *x11.get(b"xkb_x11_get_core_keyboard_device_id\0").ok()?;
            let keymap_new: unsafe extern "C" fn(
                *mut c_void,
                Connection,
                i32,
                c_int,
            ) -> *mut c_void = *x11.get(b"xkb_x11_keymap_new_from_device\0").ok()?;

            let none = std::ptr::null_mut;
            let conn = connect(std::ptr::null(), std::ptr::null_mut());
            let ready = has_error(conn) == 0
                && set_up(
                    conn,
                    1,
                    0,
                    0,
                    none(),
                    none(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) == 1;
            let device = if ready { keyboard(conn) } else { -1 };
            let keymap = (device >= 0).then(|| keymap_new(ctx, conn, device, 0));
            disconnect(conn);
            // The keymap may point into it.
            std::mem::forget(x11);
            keymap
        }
    }

    /// The compose table for `locale`, or US English's, which holds the usual
    /// dead keys, when the system has none for it.
    fn load_compose(lib: &libloading::Library, ctx: *mut c_void, locale: &str) -> Option<Compose> {
        // SAFETY: stable libxkbcommon C ABI symbols, called with the valid
        // context `ctx` and the objects they return.
        unsafe {
            let table_new: unsafe extern "C" fn(*mut c_void, *const c_char, u32) -> *mut c_void =
                *lib.get(b"xkb_compose_table_new_from_locale\0").ok()?;
            let table_unref: unsafe extern "C" fn(*mut c_void) =
                *lib.get(b"xkb_compose_table_unref\0").ok()?;
            let state_new: unsafe extern "C" fn(*mut c_void, u32) -> *mut c_void =
                *lib.get(b"xkb_compose_state_new\0").ok()?;
            let compose = Compose {
                table: std::ptr::null_mut(),
                state: std::ptr::null_mut(),
                table_unref,
                state_unref: *lib.get(b"xkb_compose_state_unref\0").ok()?,
                feed: *lib.get(b"xkb_compose_state_feed\0").ok()?,
                status: *lib.get(b"xkb_compose_state_get_status\0").ok()?,
                get_utf8: *lib.get(b"xkb_compose_state_get_utf8\0").ok()?,
                reset: *lib.get(b"xkb_compose_state_reset\0").ok()?,
            };
            let mut table = std::ptr::null_mut();
            for name in [locale, "en_US.UTF-8"] {
                let Ok(name) = CString::new(name) else {
                    continue;
                };
                table = table_new(ctx, name.as_ptr(), 0);
                if !table.is_null() {
                    break;
                }
            }
            if table.is_null() {
                return None;
            }
            let state = state_new(table, 0);
            if state.is_null() {
                table_unref(table);
                return None;
            }
            Some(Compose {
                table,
                state,
                ..compose
            })
        }
    }

    /// The characters `read` writes into a buffer it is given with its
    /// length, without control characters.
    fn utf8(read: impl FnOnce(*mut c_char, usize) -> c_int) -> Option<String> {
        let mut buf = [0 as c_char; 64];
        let n = usize::try_from(read(buf.as_mut_ptr(), buf.len()))
            .ok()
            .filter(|&n| n > 0 && n < buf.len())?;
        // SAFETY: `read` wrote `n` bytes into `buf`.
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), n) };
        let text: String = std::str::from_utf8(bytes)
            .ok()?
            .chars()
            .filter(|&c| c >= ' ' && c != '\u{7f}')
            .collect();
        (!text.is_empty()).then_some(text)
    }

    /// The locale whose compose table to use: the environment's, or US
    /// English's in place of the plain C locale.
    fn compose_locale() -> String {
        ["LC_ALL", "LC_CTYPE", "LANG"]
            .into_iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty())
            .filter(|v| !matches!(v.as_str(), "C" | "POSIX") && !v.starts_with("C."))
            .unwrap_or_else(|| "en_US.UTF-8".into())
    }

    /// Finds the active XKB layout on SteamOS / Linux (`XKB_DEFAULT_LAYOUT`,
    /// KDE's `~/.config/kxkbrc`, `/etc/vconsole.conf`, `/etc/default/keyboard`).
    fn system_xkb_layout() -> (String, String) {
        if let Ok(l) = std::env::var("XKB_DEFAULT_LAYOUT")
            && !l.trim().is_empty()
        {
            let v = std::env::var("XKB_DEFAULT_VARIANT").unwrap_or_default();
            return (l, v);
        }
        if let Some(home) = std::env::var_os("HOME") {
            let kxkb = Path::new(&home).join(".config/kxkbrc");
            if let Ok(text) = std::fs::read_to_string(kxkb)
                && let Some(layout) = parse_kv(&text, "LayoutList")
            {
                let first = layout.split(',').next().unwrap_or("us").trim().to_string();
                let variant = parse_kv(&text, "VariantList")
                    .and_then(|v| v.split(',').next().map(|s| s.trim().to_string()))
                    .unwrap_or_default();
                if !first.is_empty() {
                    return (first, variant);
                }
            }
        }
        for file in ["/etc/vconsole.conf", "/etc/default/keyboard"] {
            if let Ok(text) = std::fs::read_to_string(file) {
                if let Some(l) = parse_kv(&text, "XKBLAYOUT") {
                    let v = parse_kv(&text, "XKBVARIANT").unwrap_or_default();
                    return (l, v);
                }
                if let Some(km) = parse_kv(&text, "KEYMAP") {
                    let base = km.split(['-', '.']).next().unwrap_or("us");
                    return (base.to_string(), String::new());
                }
            }
        }
        ("us".into(), String::new())
    }

    fn parse_kv(text: &str, key: &str) -> Option<String> {
        text.lines().find_map(|line| {
            let (k, v) = line.trim().split_once('=')?;
            (k.trim() == key)
                .then(|| v.trim().trim_matches('"').trim_matches('\'').to_string())
                .filter(|v| !v.is_empty())
        })
    }

    #[derive(Default)]
    struct MotionAccum {
        move_dx: f32,
        move_dy: f32,
        wheel_dx: f32,
        wheel_dy: f32,
    }

    struct OpenDevice {
        fd: c_int,
        name: String,
        caps: Capabilities,
        held_keys: BTreeSet<u16>,
        held_buttons: BTreeSet<u16>,
        touching: bool,
        last_abs: [Option<i32>; 2],
        abs_scale: [f32; 2],
        pad: Option<Pad>,
        /// Names for a pad that is Steam's copy of another.
        copied_names: Option<PadNames>,
    }

    impl Drop for OpenDevice {
        fn drop(&mut self) {
            // SAFETY: `self.fd` is an open file descriptor owned exclusively by
            // `OpenDevice`.
            unsafe {
                libc::close(self.fd);
            }
        }
    }

    pub struct EvdevReader {
        inotify_fd: c_int,
        devices: HashMap<PathBuf, OpenDevice>,
        denied: BTreeSet<String>,
        rescan_needed: bool,
        /// Look again for what Steam has made copies of.
        rescan_at: Option<Instant>,
        was_focused: bool,
        caps_lock: bool,
        xkb: Option<XkbTranslator>,
        /// Leave keyboards and mice alone.
        only_gamepads: bool,
        debug: bool,
        warned_eacces: bool,
    }

    impl Default for EvdevReader {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for EvdevReader {
        fn drop(&mut self) {
            if self.inotify_fd >= 0 {
                // SAFETY: `inotify_fd` was returned by `inotify_init1`.
                unsafe {
                    libc::close(self.inotify_fd);
                }
            }
        }
    }

    impl EvdevReader {
        pub fn new() -> Self {
            Self::reading(false)
        }

        /// One that reads gamepads only.
        #[cfg(target_arch = "x86_64")]
        pub fn gamepads() -> Self {
            Self::reading(true)
        }

        fn reading(only_gamepads: bool) -> Self {
            // SAFETY: `inotify_init1` with `IN_NONBLOCK | IN_CLOEXEC` has no
            // preconditions; `/dev/input` is a valid NUL-terminated path.
            let inotify_fd = unsafe {
                let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
                if fd >= 0 {
                    let path = c"/dev/input";
                    let mask = libc::IN_CREATE | libc::IN_ATTRIB | libc::IN_DELETE;
                    libc::inotify_add_watch(fd, path.as_ptr(), mask);
                }
                fd
            };
            let debug = std::env::var_os("FRAMEPLAYERX_DEBUG_INPUT").is_some_and(|v| v != "0");
            let mut reader = Self {
                inotify_fd,
                devices: HashMap::new(),
                denied: BTreeSet::new(),
                rescan_needed: true,
                rescan_at: None,
                was_focused: true,
                caps_lock: false,
                xkb: (!only_gamepads).then(XkbTranslator::new).flatten(),
                only_gamepads,
                debug,
                warned_eacces: false,
            };
            reader.scan_devices(&mut Vec::new());
            reader
        }

        pub fn status(&self) -> DeviceStatus {
            let mut connected_set = BTreeSet::new();
            for dev in self.devices.values() {
                connected_set.insert(dev.name.clone());
            }
            let connected: Vec<String> = connected_set.into_iter().collect();
            let denied = if connected.is_empty() {
                self.denied.iter().cloned().collect()
            } else {
                Vec::new()
            };
            DeviceStatus {
                connected,
                keyboard: self.devices.values().any(|d| d.caps.letters),
                keys: self.devices.values().any(|d| d.caps.keyboard),
                gamepad: self
                    .devices
                    .values()
                    .find_map(|d| d.pad.as_ref().map(|p| d.copied_names.unwrap_or(p.names()))),
                denied,
            }
        }

        fn modifiers(&self) -> Modifiers {
            let held = |a: u16, b: u16| {
                self.devices
                    .values()
                    .any(|d| d.held_keys.contains(&a) || d.held_keys.contains(&b))
            };
            Modifiers {
                shift: held(KEY_LEFTSHIFT, KEY_RIGHTSHIFT),
                ctrl: held(KEY_LEFTCTRL, KEY_RIGHTCTRL),
                alt: held(KEY_LEFTALT, KEY_RIGHTALT),
            }
        }

        fn check_inotify(&mut self) {
            if self.inotify_fd < 0 {
                return;
            }
            let mut buf = [0u8; 1024];
            loop {
                // SAFETY: `self.inotify_fd` is non-blocking and `buf` is valid
                // writable stack memory.
                let n = unsafe {
                    libc::read(
                        self.inotify_fd,
                        buf.as_mut_ptr().cast::<c_void>(),
                        buf.len(),
                    )
                };
                if n <= 0 {
                    break;
                }
                self.rescan_needed = true;
                self.rescan_at = Some(Instant::now() + STEAM_COPY_WAIT);
            }
        }

        fn scan_devices(&mut self, out: &mut Vec<KmEvent>) {
            self.rescan_needed = false;
            self.denied.clear();
            let copies = steam_copies();
            let Ok(entries) = std::fs::read_dir("/sys/class/input") else {
                return;
            };
            let mut present = BTreeSet::new();
            for entry in entries.flatten() {
                let fname = entry.file_name();
                let Some(s) = fname.to_str() else { continue };
                if !s.starts_with("event") {
                    continue;
                }
                let dev_path = PathBuf::from("/dev/input").join(&fname);
                if let Some(open) = self.devices.get(&dev_path) {
                    // One Steam has copied since is closed.
                    let read = open
                        .pad
                        .as_ref()
                        .is_none_or(|p| copies.reads(&p.info, &open.name));
                    if read {
                        present.insert(dev_path);
                    }
                    continue;
                }
                let sys_dev = entry.path().join("device");
                let read =
                    |rel: &str| std::fs::read_to_string(sys_dev.join(rel)).unwrap_or_default();
                if !external_bus(&read("id/bustype")) {
                    continue;
                }
                let raw_name = read("name");
                let caps = classify_device(
                    &raw_name,
                    &read("capabilities/ev"),
                    &read("capabilities/key"),
                    &read("capabilities/rel"),
                    &read("capabilities/abs"),
                    &read("properties"),
                );
                if !caps.relevant() || self.only_gamepads && !caps.gamepad {
                    continue;
                }
                let mut pad_info = caps.gamepad.then(|| {
                    let id = |f: &str| u16::from_str_radix(read(f).trim(), 16).unwrap_or(0);
                    let keys = read("capabilities/key");
                    PadInfo {
                        bus: id("id/bustype"),
                        vendor: id("id/vendor"),
                        product: id("id/product"),
                        version: id("id/version"),
                        keys: gamepad::key_codes()
                            .filter(|&c| sysfs_has_bit(&keys, c.into()))
                            .collect(),
                        axes: Default::default(),
                    }
                });
                if let Some(info) = &pad_info
                    && !copies.reads(info, &raw_name)
                {
                    continue;
                }
                let clean = clean_device_name(if raw_name.trim().is_empty() {
                    s
                } else {
                    raw_name.trim()
                });
                let Ok(c_path) = CString::new(dev_path.as_os_str().as_bytes()) else {
                    continue;
                };
                // SAFETY: `c_path` is NUL-terminated; `O_RDONLY | O_NONBLOCK |
                // O_CLOEXEC` opens without grabbing or blocking.
                let fd = unsafe {
                    libc::open(
                        c_path.as_ptr(),
                        libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
                    )
                };
                if fd < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.raw_os_error() == Some(libc::EACCES) {
                        if !self.warned_eacces {
                            log::warn!(
                                "input device {dev_path:?} ({clean}) returned EACCES on open"
                            );
                            self.warned_eacces = true;
                        }
                        self.denied.insert(clean);
                    }
                    continue;
                }
                let abs_scale = if caps.touchpad {
                    [abs_step(fd, ABS_X), abs_step(fd, ABS_Y)]
                } else {
                    [1.0, 1.0]
                };
                if let Some(info) = &mut pad_info {
                    let abs = read("capabilities/abs");
                    info.axes = gamepad::axis_codes()
                        .filter(|&a| sysfs_has_bit(&abs, a.into()))
                        .filter_map(|a| abs_info(fd, a).map(|i| (a, (i.minimum, i.maximum))))
                        .collect();
                    log::info!(
                        "gamepad {clean}: {:04x}:{:04x} version {:04x} bus {:x}",
                        info.vendor,
                        info.product,
                        info.version,
                        info.bus
                    );
                }
                if self.debug {
                    log::info!("evdev attached {clean} ({dev_path:?}): {caps:?}");
                }
                present.insert(dev_path.clone());
                self.devices.insert(
                    dev_path,
                    OpenDevice {
                        fd,
                        name: clean,
                        caps,
                        held_keys: BTreeSet::new(),
                        held_buttons: BTreeSet::new(),
                        touching: false,
                        last_abs: [None, None],
                        abs_scale,
                        copied_names: copies
                            .original(&raw_name)
                            .filter(|_| pad_info.as_ref().is_some_and(PadInfo::is_steam_copy))
                            .map(|(vendor, _)| gamepad::copied_names(vendor)),
                        pad: pad_info.map(Pad::new),
                    },
                );
            }
            let gone: Vec<PathBuf> = self
                .devices
                .keys()
                .filter(|p| !present.contains(*p))
                .cloned()
                .collect();
            for path in gone {
                self.close(&path, out);
            }
        }

        fn close(&mut self, path: &Path, out: &mut Vec<KmEvent>) {
            if let Some(dev) = self.devices.remove(path) {
                if self.debug {
                    let name = &dev.name;
                    log::info!("evdev detached {name} ({path:?})");
                }
                let mods = self.modifiers();
                self.release_device(dev, mods, out);
            }
        }

        pub fn poll(&mut self, focused: bool) -> Vec<KmEvent> {
            self.check_inotify();
            let mut out = Vec::new();
            let due = self.rescan_at.take_if(|at| *at <= Instant::now());
            if self.rescan_needed || due.is_some() {
                self.scan_devices(&mut out);
            }

            if !focused && self.was_focused {
                self.release_all(&mut out);
            }
            self.was_focused = focused;

            let paths: Vec<PathBuf> = self.devices.keys().cloned().collect();
            let mut disconnected = Vec::new();
            let mut motion = MotionAccum::default();

            for path in paths {
                let mut raw_events = Vec::new();
                let mut gone = false;
                if let Some(dev) = self.devices.get(&path) {
                    let mut buf: [libc::input_event; 64] =
                        // SAFETY: `libc::input_event` is a POD C struct of
                        // integers where all-zero is valid.
                        unsafe { std::mem::zeroed() };
                    let elem = size_of::<libc::input_event>();
                    loop {
                        // SAFETY: `dev.fd` is open non-blocking and `buf` holds
                        // `64 * elem` writable bytes.
                        let n = unsafe {
                            libc::read(dev.fd, buf.as_mut_ptr().cast::<c_void>(), buf.len() * elem)
                        };
                        if n < 0 {
                            let e = std::io::Error::last_os_error().raw_os_error();
                            if e != Some(libc::EAGAIN) && e != Some(libc::EINTR) {
                                gone = true;
                            }
                            break;
                        }
                        if n == 0 {
                            gone = true;
                            break;
                        }
                        let count = (n as usize) / elem;
                        raw_events.extend_from_slice(&buf[..count]);
                        if count < buf.len() {
                            break;
                        }
                    }
                }

                if !focused {
                    if gone {
                        disconnected.push(path);
                    }
                    continue;
                }

                for ev in raw_events {
                    self.handle_raw(&path, ev, &mut out, &mut motion);
                }
                if gone {
                    disconnected.push(path);
                }
            }

            for path in disconnected {
                self.close(&path, &mut out);
            }

            if focused {
                if motion.move_dx != 0.0 || motion.move_dy != 0.0 {
                    out.push(KmEvent::MouseMove {
                        dx: motion.move_dx,
                        dy: motion.move_dy,
                    });
                }
                if motion.wheel_dx != 0.0 || motion.wheel_dy != 0.0 {
                    out.push(KmEvent::MouseWheel {
                        dx: motion.wheel_dx,
                        dy: motion.wheel_dy,
                    });
                }
            }
            out
        }

        fn handle_raw(
            &mut self,
            path: &Path,
            ev: libc::input_event,
            out: &mut Vec<KmEvent>,
            motion: &mut MotionAccum,
        ) {
            if let Some(dev) = self.devices.get_mut(path)
                && let Some(pad) = &mut dev.pad
            {
                let changes = match ev.type_ {
                    // Presses follow their first report: a repeat is no news.
                    EV_KEY if ev.value != 2 => pad.key(ev.code, ev.value != 0),
                    EV_ABS => pad.axis(ev.code, ev.value),
                    EV_SYN if ev.code == SYN_DROPPED => catch_up(dev.fd, pad),
                    _ => Vec::new(),
                };
                if self.debug && !changes.is_empty() {
                    log::info!("gamepad {changes:?}");
                }
                out.extend(changes.into_iter().map(KmEvent::Pad));
                return;
            }
            match ev.type_ {
                EV_REL => {
                    let hi_res = self.devices.get(path).is_some_and(|d| d.caps.hi_res_wheel);
                    match ev.code {
                        REL_X => motion.move_dx += ev.value as f32,
                        REL_Y => motion.move_dy += ev.value as f32,
                        REL_WHEEL if !hi_res => motion.wheel_dy += ev.value as f32,
                        REL_WHEEL_HI_RES => motion.wheel_dy += ev.value as f32 / 120.0,
                        REL_HWHEEL if !hi_res => motion.wheel_dx += ev.value as f32,
                        REL_HWHEEL_HI_RES => motion.wheel_dx += ev.value as f32 / 120.0,
                        _ => {}
                    }
                }
                EV_ABS => {
                    let Some(dev) = self.devices.get_mut(path) else {
                        return;
                    };
                    if !dev.caps.touchpad || !dev.touching {
                        return;
                    }
                    let idx = match ev.code {
                        ABS_X => 0,
                        ABS_Y => 1,
                        _ => return,
                    };
                    if let Some(prev) = dev.last_abs[idx].replace(ev.value) {
                        let d = (ev.value - prev) as f32 * dev.abs_scale[idx];
                        if idx == 0 {
                            motion.move_dx += d;
                        } else {
                            motion.move_dy += d;
                        }
                    }
                }
                EV_KEY => {
                    let pressed = ev.value != 0;
                    let repeat = ev.value == 2;
                    if ev.code == BTN_TOUCH {
                        if let Some(dev) = self.devices.get_mut(path) {
                            dev.touching = pressed;
                            if !pressed {
                                dev.last_abs = [None, None];
                            }
                        }
                        return;
                    }
                    if let Some(btn) = map_mouse_button(ev.code) {
                        if repeat {
                            return;
                        }
                        if let Some(dev) = self.devices.get_mut(path) {
                            if pressed {
                                dev.held_buttons.insert(ev.code);
                            } else {
                                dev.held_buttons.remove(&ev.code);
                            }
                        }
                        let mods = self.modifiers();
                        out.push(KmEvent::MouseButton {
                            button: btn,
                            pressed,
                            mods,
                        });
                        return;
                    }
                    if let Some(dev) = self.devices.get_mut(path) {
                        if pressed {
                            dev.held_keys.insert(ev.code);
                        } else {
                            dev.held_keys.remove(&ev.code);
                        }
                    }
                    if ev.code == KEY_CAPSLOCK && pressed && !repeat {
                        self.caps_lock = !self.caps_lock;
                    }
                    let mods = self.modifiers();
                    let xkb_text = self
                        .xkb
                        .as_mut()
                        .and_then(|x| x.key_event(ev.code, pressed, repeat, mods.ctrl));
                    let Some(code) = KeyCode::from_evdev(ev.code) else {
                        return;
                    };
                    let text = if pressed {
                        xkb_text.or_else(|| {
                            self.xkb
                                .is_none()
                                .then(|| us_qwerty_text(code, mods, self.caps_lock))
                                .flatten()
                        })
                    } else {
                        None
                    };
                    if self.debug && !repeat {
                        log::info!("evdev key {code:?} mods={mods:?} pressed={pressed}");
                    }
                    out.push(KmEvent::Key {
                        code,
                        mods,
                        pressed,
                        repeat,
                        text,
                    });
                }
                _ => {}
            }
        }

        fn release_all(&mut self, out: &mut Vec<KmEvent>) {
            let mut released_keys = BTreeSet::new();
            let mut released_buttons = BTreeSet::new();
            for dev in self.devices.values_mut() {
                released_keys.extend(std::mem::take(&mut dev.held_keys));
                released_buttons.extend(std::mem::take(&mut dev.held_buttons));
                dev.touching = false;
                dev.last_abs = [None, None];
                if let Some(pad) = &mut dev.pad {
                    out.extend(pad.release().into_iter().map(KmEvent::Pad));
                }
            }
            if let Some(xkb) = &mut self.xkb {
                xkb.reset();
            }
            for code in released_buttons {
                if let Some(button) = map_mouse_button(code) {
                    out.push(KmEvent::MouseButton {
                        button,
                        pressed: false,
                        mods: Modifiers::NONE,
                    });
                }
            }
            for code in released_keys {
                if let Some(kc) = KeyCode::from_evdev(code) {
                    out.push(KmEvent::Key {
                        code: kc,
                        mods: Modifiers::NONE,
                        pressed: false,
                        repeat: false,
                        text: None,
                    });
                }
            }
        }

        fn release_device(&mut self, mut dev: OpenDevice, mods: Modifiers, out: &mut Vec<KmEvent>) {
            if let Some(pad) = &mut dev.pad {
                out.extend(pad.release().into_iter().map(KmEvent::Pad));
            }
            for code in &dev.held_buttons {
                if let Some(button) = map_mouse_button(*code) {
                    out.push(KmEvent::MouseButton {
                        button,
                        pressed: false,
                        mods,
                    });
                }
            }
            for code in &dev.held_keys {
                if let Some(xkb) = &mut self.xkb {
                    let _ = xkb.key_event(*code, false, false, false);
                }
                if let Some(kc) = KeyCode::from_evdev(*code) {
                    out.push(KmEvent::Key {
                        code: kc,
                        mods,
                        pressed: false,
                        repeat: false,
                        text: None,
                    });
                }
            }
        }
    }

    fn map_mouse_button(code: u16) -> Option<RawMouseButton> {
        Some(match code {
            BTN_LEFT => RawMouseButton::Left,
            BTN_RIGHT => RawMouseButton::Other(MouseBtn::Right),
            BTN_MIDDLE => RawMouseButton::Other(MouseBtn::Middle),
            BTN_SIDE => RawMouseButton::Other(MouseBtn::Back),
            BTN_EXTRA => RawMouseButton::Other(MouseBtn::Forward),
            _ => return None,
        })
    }

    /// Asks for a pad's state after Linux dropped some of its reports, as
    /// when a long frame left them unread: a missed let-go would leave a
    /// button held.
    fn catch_up(fd: c_int, pad: &mut Pad) -> Vec<PadChange> {
        const KEY_BYTES: usize = 96;
        let mut down = [0u8; KEY_BYTES];
        // `_IOR('E', 0x18, char[96])`
        let req = (0x8000_4518u32 | (KEY_BYTES as u32) << 16) as libc::Ioctl;
        // SAFETY: `EVIOCGKEY` writes at most `KEY_BYTES` bytes, the length in
        // `req`, into `down` on an open `evdev` descriptor.
        let read = unsafe { libc::ioctl(fd, req, down.as_mut_ptr()) } >= 0;
        let (keys, axes) = pad.codes();
        let mut out = Vec::new();
        for code in keys.into_iter().filter(|_| read) {
            let pressed = down[usize::from(code / 8)] >> (code % 8) & 1 == 1;
            out.extend(pad.key(code, pressed));
        }
        for axis in axes {
            if let Some(info) = abs_info(fd, axis) {
                out.extend(pad.axis(axis, info.value));
            }
        }
        out
    }

    /// The pads Steam has made an Xbox copy of just now.
    fn steam_copies() -> SteamCopies {
        std::env::var_os("SteamVirtualGamepadInfo")
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map_or_else(SteamCopies::default, |text| SteamCopies::parse(&text))
    }

    #[repr(C)]
    #[derive(Default)]
    struct InputAbsInfo {
        value: i32,
        minimum: i32,
        maximum: i32,
        fuzz: i32,
        flat: i32,
        resolution: i32,
    }

    fn abs_info(fd: c_int, axis: u16) -> Option<InputAbsInfo> {
        // `_IOR('E', 0x40 + axis, struct input_absinfo)` = 0x80184540 + axis
        let req = (0x8018_4540u32 + u32::from(axis)) as libc::Ioctl;
        let mut info = InputAbsInfo::default();
        // SAFETY: `EVIOCGABS` writes at most `sizeof(InputAbsInfo)` bytes into
        // `info` on an open `evdev` descriptor.
        let rc = unsafe { libc::ioctl(fd, req, &mut info) };
        (rc == 0).then_some(info)
    }

    /// Touchpad axis units to mouse-like pixel counts.
    fn abs_step(fd: c_int, axis: u16) -> f32 {
        abs_info(fd, axis)
            .map(|info| (info.maximum - info.minimum) as f32)
            .filter(|&span| span > 10.0)
            .map_or(0.25, |span| 800.0 / span)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// On the German layout the key right of ß is a dead acute. Skipped
        /// where the system has no keyboard library or compose table.
        #[test]
        fn a_dead_key_then_a_letter_types_the_accented_letter() {
            const KEY_EQUAL: u16 = 13;
            const KEY_E: u16 = 18;
            let Some(mut xkb) = XkbTranslator::with_layout("de", "", "en_US.UTF-8") else {
                return;
            };
            if xkb.compose.is_none() {
                return;
            }
            let mut press = |code, shift: bool| {
                if shift {
                    xkb.key_event(KEY_LEFTSHIFT, true, false, false);
                }
                let text = xkb.key_event(code, true, false, false);
                xkb.key_event(code, false, false, false);
                if shift {
                    xkb.key_event(KEY_LEFTSHIFT, false, false, false);
                }
                text
            };
            assert_eq!(press(KEY_EQUAL, false), None, "the dead key waits");
            assert_eq!(press(KEY_E, false).as_deref(), Some("é"));
            assert_eq!(press(KEY_E, false).as_deref(), Some("e"));
            assert_eq!(press(KEY_EQUAL, false), None);
            assert_eq!(press(KEY_E, true).as_deref(), Some("É"));
        }
    }
}

#[cfg(all(target_os = "linux", not(target_arch = "x86_64")))]
pub use linux::EvdevReader;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use {
    crate::platform::linux::EvdevReader,
    linux::{EvdevReader as Devices, XkbTranslator},
};

#[cfg(windows)]
pub use crate::platform::pc::input::Reader as EvdevReader;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sysfs_bitmask_parses_multi_word_hex() {
        // Word 0 (rightmost) has bit 1 (EV_KEY) and bit 2 (EV_REL) -> 0x6.
        assert!(sysfs_has_bit("6", 1));
        assert!(sysfs_has_bit("6", 2));
        assert!(!sysfs_has_bit("6", 3));

        // BTN_LEFT = 0x110 = 272 -> word 4, bit 16 on 64-bit targets.
        if usize::BITS == 64 {
            let mask = "10000 0 0 0 0";
            assert!(sysfs_has_bit(mask, 0x110));
            assert!(!sysfs_has_bit(mask, 0x111));
        }
    }

    #[test]
    fn classifies_keyboards_mice_and_ignores_power_buttons() {
        // Full keyboard: EV_KEY (0x2) and bits 16..50 set in word 0.
        let kb = classify_device(
            "Keychron K3 Keyboard",
            "120013",
            "7ffffffff0000",
            "0",
            "0",
            "0",
        );
        assert!(kb.keyboard);
        assert!(!kb.mouse);

        // Power button has EV_KEY with only KEY_POWER (116) -> rejected.
        let pwr = classify_device("Power Button", "3", "10000000000000 0", "0", "0", "0");
        assert!(!pwr.relevant());

        // A microphone is skipped by its name, a Microsoft or Ergonomic
        // keyboard isn't.
        for (name, keyboard) in [
            ("Microsoft Designer Compact Keyboard", true),
            ("Logitech Ergonomic K860", true),
            ("USB Mic", false),
            ("Blue Yeti Microphone", false),
        ] {
            let c = classify_device(name, "120013", "7ffffffff0000", "0", "0", "0");
            assert_eq!(c.keyboard, keyboard, "{name}");
        }

        if usize::BITS == 64 {
            // Mouse: EV_KEY | EV_REL (0x7), BTN_LEFT (bit 272), REL_X | REL_Y |
            // REL_WHEEL_HI_RES (0x803).
            let mouse = classify_device("MX Anywhere 3S", "7", "10000 0 0 0 0", "803", "0", "0");
            assert!(mouse.mouse);
            assert!(mouse.hi_res_wheel);
        }
    }

    #[test]
    fn cleans_hid_interface_suffixes() {
        assert_eq!(clean_device_name("Keychron K3 Keyboard"), "Keychron K3");
        assert_eq!(
            clean_device_name("Keychron K3 Consumer Control"),
            "Keychron K3"
        );
        assert_eq!(clean_device_name("Keyboard"), "Keyboard");
        assert_eq!(
            clean_device_name("Vinod's Pixel Buds Pro 2 (AVRCP)"),
            "Vinod's Pixel Buds Pro 2"
        );
    }

    /// The bus types a Steam Frame reports: its power and volume buttons
    /// (none, host), its light sensor (I2C) and paired earbuds (Bluetooth).
    #[test]
    fn only_usb_and_bluetooth_devices_are_read() {
        assert!(external_bus("0003\n"));
        assert!(external_bus("0005\n"));
        for headset in ["0000", "0019", "0018", "0006", ""] {
            assert!(!external_bus(headset), "{headset}");
        }
    }

    #[test]
    fn us_qwerty_handles_shift_caps_and_suppresses_ctrl() {
        assert_eq!(
            us_qwerty_text(KeyCode::A, Modifiers::NONE, false).as_deref(),
            Some("a")
        );
        assert_eq!(
            us_qwerty_text(KeyCode::A, Modifiers::SHIFT, false).as_deref(),
            Some("A")
        );
        assert_eq!(
            us_qwerty_text(KeyCode::A, Modifiers::SHIFT, true).as_deref(),
            Some("a")
        );
        assert_eq!(
            us_qwerty_text(KeyCode::Semicolon, Modifiers::SHIFT, false).as_deref(),
            Some(":")
        );
        assert_eq!(
            us_qwerty_text(KeyCode::Slash, Modifiers::NONE, false).as_deref(),
            Some("/")
        );
        assert_eq!(
            us_qwerty_text(
                KeyCode::A,
                Modifiers {
                    ctrl: true,
                    ..Modifiers::NONE
                },
                false
            ),
            None
        );
    }
}
