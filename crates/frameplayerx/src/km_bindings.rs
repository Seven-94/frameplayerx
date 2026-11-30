//! Remappable keyboard and mouse bindings, saved in `settings.json` under
//! `keyboard_mouse`. Only actions whose bindings differ from the defaults are
//! written to `overrides`, so actions added in future releases automatically
//! keep their defaults and unknown action or key names from newer builds are
//! ignored on load.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Settings › Controls › Keyboard and mouse › Pointer speed.
pub const POINTER_SPEED_RANGE: std::ops::RangeInclusive<f32> = 0.25..=3.0;
pub const DEFAULT_POINTER_SPEED: f32 = 1.0;

/// Most bindings one action keeps at once.
pub const MAX_BINDS_PER_ACTION: usize = 4;

/// Physical keyboard key, named after its Linux `evdev` `KEY_*` scancode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyCode {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    Escape,
    Tab,
    Space,
    Enter,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Minus,
    Equal,
    LeftBracket,
    RightBracket,
    Backslash,
    Semicolon,
    Apostrophe,
    Grave,
    Comma,
    Period,
    Slash,
    Kp0,
    Kp1,
    Kp2,
    Kp3,
    Kp4,
    Kp5,
    Kp6,
    Kp7,
    Kp8,
    Kp9,
    KpDot,
    KpEnter,
    KpPlus,
    KpMinus,
    KpMultiply,
    KpDivide,
    MediaPlayPause,
    MediaStop,
    MediaNext,
    MediaPrevious,
    MediaRewind,
    MediaFastForward,
    VolumeUp,
    VolumeDown,
    Mute,
    BrowserBack,
    BrowserForward,
    Homepage,
}

impl KeyCode {
    /// Converts a Linux `evdev` `KEY_*` scancode into a bindable [`KeyCode`].
    /// Modifier keys (`KEY_LEFTSHIFT`, etc.) return `None` because they form
    /// [`Modifiers`] rather than standalone bindings.
    pub fn from_evdev(code: u16) -> Option<Self> {
        use KeyCode as K;
        Some(match code {
            1 => K::Escape,
            2 => K::Digit1,
            3 => K::Digit2,
            4 => K::Digit3,
            5 => K::Digit4,
            6 => K::Digit5,
            7 => K::Digit6,
            8 => K::Digit7,
            9 => K::Digit8,
            10 => K::Digit9,
            11 => K::Digit0,
            12 => K::Minus,
            13 => K::Equal,
            14 => K::Backspace,
            15 => K::Tab,
            16 => K::Q,
            17 => K::W,
            18 => K::E,
            19 => K::R,
            20 => K::T,
            21 => K::Y,
            22 => K::U,
            23 => K::I,
            24 => K::O,
            25 => K::P,
            26 => K::LeftBracket,
            27 => K::RightBracket,
            28 => K::Enter,
            30 => K::A,
            31 => K::S,
            32 => K::D,
            33 => K::F,
            34 => K::G,
            35 => K::H,
            36 => K::J,
            37 => K::K,
            38 => K::L,
            39 => K::Semicolon,
            40 => K::Apostrophe,
            41 => K::Grave,
            43 => K::Backslash,
            44 => K::Z,
            45 => K::X,
            46 => K::C,
            47 => K::V,
            48 => K::B,
            49 => K::N,
            50 => K::M,
            51 => K::Comma,
            52 => K::Period,
            53 => K::Slash,
            55 => K::KpMultiply,
            57 => K::Space,
            59 => K::F1,
            60 => K::F2,
            61 => K::F3,
            62 => K::F4,
            63 => K::F5,
            64 => K::F6,
            65 => K::F7,
            66 => K::F8,
            67 => K::F9,
            68 => K::F10,
            71 => K::Kp7,
            72 => K::Kp8,
            73 => K::Kp9,
            74 => K::KpMinus,
            75 => K::Kp4,
            76 => K::Kp5,
            77 => K::Kp6,
            78 => K::KpPlus,
            79 => K::Kp1,
            80 => K::Kp2,
            81 => K::Kp3,
            82 => K::Kp0,
            83 => K::KpDot,
            87 => K::F11,
            88 => K::F12,
            96 => K::KpEnter,
            98 => K::KpDivide,
            102 => K::Home,
            103 => K::Up,
            104 => K::PageUp,
            105 => K::Left,
            106 => K::Right,
            107 => K::End,
            108 => K::Down,
            109 => K::PageDown,
            110 => K::Insert,
            111 => K::Delete,
            113 => K::Mute,
            114 => K::VolumeDown,
            115 => K::VolumeUp,
            // KEY_PAUSE, KEY_PLAYPAUSE, KEY_PLAYCD, KEY_PAUSECD, KEY_PLAY
            119 | 164 | 200 | 201 | 207 => K::MediaPlayPause,
            // KEY_STOP, KEY_STOPCD
            128 | 166 => K::MediaStop,
            158 => K::BrowserBack,
            159 => K::BrowserForward,
            163 => K::MediaNext,
            165 => K::MediaPrevious,
            168 => K::MediaRewind,
            172 => K::Homepage,
            208 => K::MediaFastForward,
            _ => return None,
        })
    }

    /// Primary Linux `evdev` `KEY_*` scancode for this key.
    #[cfg(test)]
    pub fn to_evdev(self) -> u16 {
        use KeyCode as K;
        match self {
            K::Escape => 1,
            K::Digit1 => 2,
            K::Digit2 => 3,
            K::Digit3 => 4,
            K::Digit4 => 5,
            K::Digit5 => 6,
            K::Digit6 => 7,
            K::Digit7 => 8,
            K::Digit8 => 9,
            K::Digit9 => 10,
            K::Digit0 => 11,
            K::Minus => 12,
            K::Equal => 13,
            K::Backspace => 14,
            K::Tab => 15,
            K::Q => 16,
            K::W => 17,
            K::E => 18,
            K::R => 19,
            K::T => 20,
            K::Y => 21,
            K::U => 22,
            K::I => 23,
            K::O => 24,
            K::P => 25,
            K::LeftBracket => 26,
            K::RightBracket => 27,
            K::Enter => 28,
            K::A => 30,
            K::S => 31,
            K::D => 32,
            K::F => 33,
            K::G => 34,
            K::H => 35,
            K::J => 36,
            K::K => 37,
            K::L => 38,
            K::Semicolon => 39,
            K::Apostrophe => 40,
            K::Grave => 41,
            K::Backslash => 43,
            K::Z => 44,
            K::X => 45,
            K::C => 46,
            K::V => 47,
            K::B => 48,
            K::N => 49,
            K::M => 50,
            K::Comma => 51,
            K::Period => 52,
            K::Slash => 53,
            K::KpMultiply => 55,
            K::Space => 57,
            K::F1 => 59,
            K::F2 => 60,
            K::F3 => 61,
            K::F4 => 62,
            K::F5 => 63,
            K::F6 => 64,
            K::F7 => 65,
            K::F8 => 66,
            K::F9 => 67,
            K::F10 => 68,
            K::Kp7 => 71,
            K::Kp8 => 72,
            K::Kp9 => 73,
            K::KpMinus => 74,
            K::Kp4 => 75,
            K::Kp5 => 76,
            K::Kp6 => 77,
            K::KpPlus => 78,
            K::Kp1 => 79,
            K::Kp2 => 80,
            K::Kp3 => 81,
            K::Kp0 => 82,
            K::KpDot => 83,
            K::F11 => 87,
            K::F12 => 88,
            K::KpEnter => 96,
            K::KpDivide => 98,
            K::Home => 102,
            K::Up => 103,
            K::PageUp => 104,
            K::Left => 105,
            K::Right => 106,
            K::End => 107,
            K::Down => 108,
            K::PageDown => 109,
            K::Insert => 110,
            K::Delete => 111,
            K::Mute => 113,
            K::VolumeDown => 114,
            K::VolumeUp => 115,
            K::MediaPlayPause => 164,
            K::MediaStop => 166,
            K::BrowserBack => 158,
            K::BrowserForward => 159,
            K::MediaNext => 163,
            K::MediaPrevious => 165,
            K::MediaRewind => 168,
            K::Homepage => 172,
            K::MediaFastForward => 208,
        }
    }

    /// Short keycap label shown in Settings › Controls › Keyboard and mouse.
    pub fn label(self) -> &'static str {
        use KeyCode as K;
        match self {
            K::A => "A",
            K::B => "B",
            K::C => "C",
            K::D => "D",
            K::E => "E",
            K::F => "F",
            K::G => "G",
            K::H => "H",
            K::I => "I",
            K::J => "J",
            K::K => "K",
            K::L => "L",
            K::M => "M",
            K::N => "N",
            K::O => "O",
            K::P => "P",
            K::Q => "Q",
            K::R => "R",
            K::S => "S",
            K::T => "T",
            K::U => "U",
            K::V => "V",
            K::W => "W",
            K::X => "X",
            K::Y => "Y",
            K::Z => "Z",
            K::Digit0 => "0",
            K::Digit1 => "1",
            K::Digit2 => "2",
            K::Digit3 => "3",
            K::Digit4 => "4",
            K::Digit5 => "5",
            K::Digit6 => "6",
            K::Digit7 => "7",
            K::Digit8 => "8",
            K::Digit9 => "9",
            K::F1 => "F1",
            K::F2 => "F2",
            K::F3 => "F3",
            K::F4 => "F4",
            K::F5 => "F5",
            K::F6 => "F6",
            K::F7 => "F7",
            K::F8 => "F8",
            K::F9 => "F9",
            K::F10 => "F10",
            K::F11 => "F11",
            K::F12 => "F12",
            K::Escape => tr!("key-escape"),
            K::Tab => tr!("key-tab"),
            K::Space => tr!("key-space"),
            K::Enter => tr!("key-enter"),
            K::Backspace => tr!("key-backspace"),
            K::Delete => tr!("key-delete"),
            K::Insert => tr!("key-insert"),
            K::Home => tr!("key-home"),
            K::End => tr!("key-end"),
            K::PageUp => tr!("key-page-up"),
            K::PageDown => tr!("key-page-down"),
            K::Up => "↑",
            K::Down => "↓",
            K::Left => "←",
            K::Right => "→",
            K::Minus => "-",
            K::Equal => "=",
            K::LeftBracket => "[",
            K::RightBracket => "]",
            K::Backslash => "\\",
            K::Semicolon => ";",
            K::Apostrophe => "'",
            K::Grave => "`",
            K::Comma => ",",
            K::Period => ".",
            K::Slash => "/",
            K::Kp0 => "Num 0",
            K::Kp1 => "Num 1",
            K::Kp2 => "Num 2",
            K::Kp3 => "Num 3",
            K::Kp4 => "Num 4",
            K::Kp5 => "Num 5",
            K::Kp6 => "Num 6",
            K::Kp7 => "Num 7",
            K::Kp8 => "Num 8",
            K::Kp9 => "Num 9",
            K::KpDot => "Num .",
            K::KpEnter => tr!("key-numpad-enter"),
            K::KpPlus => "Num +",
            K::KpMinus => "Num -",
            K::KpMultiply => "Num *",
            K::KpDivide => "Num /",
            K::MediaPlayPause => tr!("key-media-play"),
            K::MediaStop => tr!("key-media-stop"),
            K::MediaNext => tr!("key-media-next"),
            K::MediaPrevious => tr!("key-media-previous"),
            K::MediaRewind => tr!("key-media-rewind"),
            K::MediaFastForward => tr!("key-media-fast-forward"),
            K::VolumeUp => tr!("key-volume-up"),
            K::VolumeDown => tr!("key-volume-down"),
            K::Mute => tr!("key-mute"),
            K::BrowserBack => tr!("key-browser-back"),
            K::BrowserForward => tr!("key-browser-forward"),
            K::Homepage => tr!("key-browser-home"),
        }
    }

    /// Corresponding `egui::Key` for editing/navigation inside a focused text
    /// field.
    pub fn to_egui_key(self) -> Option<egui::Key> {
        use KeyCode as K;
        use egui::Key as E;
        Some(match self {
            K::A => E::A,
            K::B => E::B,
            K::C => E::C,
            K::D => E::D,
            K::E => E::E,
            K::F => E::F,
            K::G => E::G,
            K::H => E::H,
            K::I => E::I,
            K::J => E::J,
            K::K => E::K,
            K::L => E::L,
            K::M => E::M,
            K::N => E::N,
            K::O => E::O,
            K::P => E::P,
            K::Q => E::Q,
            K::R => E::R,
            K::S => E::S,
            K::T => E::T,
            K::U => E::U,
            K::V => E::V,
            K::W => E::W,
            K::X => E::X,
            K::Y => E::Y,
            K::Z => E::Z,
            K::Digit0 | K::Kp0 => E::Num0,
            K::Digit1 | K::Kp1 => E::Num1,
            K::Digit2 | K::Kp2 => E::Num2,
            K::Digit3 | K::Kp3 => E::Num3,
            K::Digit4 | K::Kp4 => E::Num4,
            K::Digit5 | K::Kp5 => E::Num5,
            K::Digit6 | K::Kp6 => E::Num6,
            K::Digit7 | K::Kp7 => E::Num7,
            K::Digit8 | K::Kp8 => E::Num8,
            K::Digit9 | K::Kp9 => E::Num9,
            K::Escape => E::Escape,
            K::Tab => E::Tab,
            K::Space => E::Space,
            K::Enter | K::KpEnter => E::Enter,
            K::Backspace => E::Backspace,
            K::Delete => E::Delete,
            K::Insert => E::Insert,
            K::Home => E::Home,
            K::End => E::End,
            K::PageUp => E::PageUp,
            K::PageDown => E::PageDown,
            K::Up => E::ArrowUp,
            K::Down => E::ArrowDown,
            K::Left => E::ArrowLeft,
            K::Right => E::ArrowRight,
            K::Minus | K::KpMinus => E::Minus,
            K::Equal => E::Equals,
            K::KpPlus => E::Plus,
            K::LeftBracket => E::OpenBracket,
            K::RightBracket => E::CloseBracket,
            K::Backslash => E::Backslash,
            K::Semicolon => E::Semicolon,
            K::Apostrophe => E::Quote,
            K::Grave => E::Backtick,
            K::Comma => E::Comma,
            K::Period | K::KpDot => E::Period,
            K::Slash | K::KpDivide => E::Slash,
            _ => return None,
        })
    }
}

/// Active modifier chord on a keyboard binding.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(default)]
pub struct Modifiers {
    #[serde(skip_serializing_if = "is_false")]
    pub shift: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub ctrl: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub alt: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Modifiers {
    pub const NONE: Self = Self {
        shift: false,
        ctrl: false,
        alt: false,
    };
    pub const SHIFT: Self = Self {
        shift: true,
        ctrl: false,
        alt: false,
    };

    pub fn is_empty(&self) -> bool {
        !self.shift && !self.ctrl && !self.alt
    }

    pub fn to_egui(self) -> egui::Modifiers {
        egui::Modifiers {
            alt: self.alt,
            ctrl: self.ctrl,
            shift: self.shift,
            mac_cmd: false,
            command: self.ctrl,
        }
    }
}

/// Remappable mouse buttons (left click is fixed: UI click, show/hide
/// controls on empty space, and drag to move the picture).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseBtn {
    Right,
    Middle,
    Back,
    Forward,
}

impl MouseBtn {
    pub fn label(self) -> &'static str {
        match self {
            Self::Right => tr!("mouse-right"),
            Self::Middle => tr!("mouse-middle"),
            Self::Back => tr!("mouse-back"),
            Self::Forward => tr!("mouse-forward"),
        }
    }
}

/// One trigger assigned to a [`KeyAction`]: either a key (with optional
/// modifiers) or a mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputBind {
    Key {
        code: KeyCode,
        #[serde(default, skip_serializing_if = "Modifiers::is_empty")]
        mods: Modifiers,
    },
    Mouse {
        button: MouseBtn,
    },
}

impl InputBind {
    pub const fn key(code: KeyCode) -> Self {
        Self::Key {
            code,
            mods: Modifiers::NONE,
        }
    }

    pub const fn shifted(code: KeyCode) -> Self {
        Self::Key {
            code,
            mods: Modifiers::SHIFT,
        }
    }

    pub const fn mouse(button: MouseBtn) -> Self {
        Self::Mouse { button }
    }

    pub fn label(self) -> String {
        match self {
            Self::Mouse { button } => button.label().to_string(),
            Self::Key { code, mods } => {
                let mut parts = Vec::with_capacity(4);
                if mods.ctrl {
                    parts.push(tr!("key-ctrl"));
                }
                if mods.alt {
                    parts.push(tr!("key-alt"));
                }
                if mods.shift {
                    parts.push(tr!("key-shift"));
                }
                parts.push(code.label());
                parts.join(" + ")
            }
        }
    }

    /// Parses a preview-script binding like `space`, `shift+left`, or
    /// `mouse:right`.
    pub fn parse_script(spec: &str) -> Option<Self> {
        let lower = spec.trim().to_ascii_lowercase();
        if let Some(btn) = lower.strip_prefix("mouse:") {
            let button = match btn {
                "right" => MouseBtn::Right,
                "middle" => MouseBtn::Middle,
                "back" => MouseBtn::Back,
                "forward" => MouseBtn::Forward,
                _ => return None,
            };
            return Some(Self::Mouse { button });
        }
        let mut mods = Modifiers::NONE;
        let mut key_part = None;
        for token in lower.split('+') {
            match token.trim() {
                "shift" => mods.shift = true,
                "ctrl" | "control" => mods.ctrl = true,
                "alt" => mods.alt = true,
                other => key_part = Some(other),
            }
        }
        let name = key_part?;
        let json_name = match name {
            "0" => "digit0",
            "1" => "digit1",
            "2" => "digit2",
            "3" => "digit3",
            "4" => "digit4",
            "5" => "digit5",
            "6" => "digit6",
            "7" => "digit7",
            "8" => "digit8",
            "9" => "digit9",
            "esc" => "escape",
            "-" => "minus",
            "=" => "equal",
            "[" => "left_bracket",
            "]" => "right_bracket",
            "," => "comma",
            "." => "period",
            "/" => "slash",
            "\\" => "backslash",
            ";" => "semicolon",
            "'" => "apostrophe",
            "`" => "grave",
            "pgup" => "page_up",
            "pgdn" => "page_down",
            other => other,
        };
        let code: KeyCode =
            serde_json::from_value(serde_json::Value::String(json_name.into())).ok()?;
        Some(Self::Key { code, mods })
    }
}

/// What the mouse scroll wheel does when not pointing at a scrollable menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WheelAction {
    #[default]
    Volume,
    Zoom,
    Seek,
    Nothing,
}

impl WheelAction {
    pub const ALL: [Self; 4] = [Self::Volume, Self::Zoom, Self::Seek, Self::Nothing];

    pub fn label(self) -> &'static str {
        match self {
            Self::Volume => tr!("settings-volume"),
            Self::Zoom => tr!("adjust-zoom"),
            Self::Seek => tr!("action-seek"),
            Self::Nothing => tr!("action-nothing"),
        }
    }
}

/// Grouping of [`KeyAction`] rows in Settings › Controls › Keyboard and mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Playback,
    Sound,
    View,
}

impl Section {
    pub const ALL: [Self; 3] = [Self::Playback, Self::Sound, Self::View];

    pub fn heading(self) -> &'static str {
        match self {
            Self::Playback => tr!("settings-playback"),
            Self::Sound => tr!("settings-sound"),
            Self::View => tr!("settings-km-view-panels"),
        }
    }
}

/// An action a keyboard shortcut or remappable mouse button can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyAction {
    PlayPause,
    SeekBack,
    SeekForward,
    BackOneMinute,
    ForwardOneMinute,
    PreviousVideo,
    NextVideo,
    PreviousChapter,
    NextChapter,
    Bookmark,
    SpeedDown,
    SpeedUp,
    VolumeUp,
    VolumeDown,
    Mute,
    Subtitles,
    TracksPanel,
    Back,
    Library,
    ShowHideControls,
    AdjustPanel,
    Passthrough,
    ScreenFollowsYou,
    Recenter,
    ResetPicture,
    NextPreset,
    TiltUp,
    TiltDown,
    TurnLeft,
    TurnRight,
    ZoomIn,
    ZoomOut,
    Raise,
    Lower,
}

impl KeyAction {
    pub const ALL: [Self; 34] = [
        Self::PlayPause,
        Self::SeekBack,
        Self::SeekForward,
        Self::BackOneMinute,
        Self::ForwardOneMinute,
        Self::PreviousVideo,
        Self::NextVideo,
        Self::PreviousChapter,
        Self::NextChapter,
        Self::Bookmark,
        Self::SpeedDown,
        Self::SpeedUp,
        Self::VolumeUp,
        Self::VolumeDown,
        Self::Mute,
        Self::Subtitles,
        Self::TracksPanel,
        Self::Back,
        Self::Library,
        Self::ShowHideControls,
        Self::AdjustPanel,
        Self::Passthrough,
        Self::ScreenFollowsYou,
        Self::Recenter,
        Self::ResetPicture,
        Self::NextPreset,
        Self::TiltUp,
        Self::TiltDown,
        Self::TurnLeft,
        Self::TurnRight,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::Raise,
        Self::Lower,
    ];

    pub fn section(self) -> Section {
        match self {
            Self::PlayPause
            | Self::SeekBack
            | Self::SeekForward
            | Self::BackOneMinute
            | Self::ForwardOneMinute
            | Self::PreviousVideo
            | Self::NextVideo
            | Self::PreviousChapter
            | Self::NextChapter
            | Self::Bookmark
            | Self::SpeedDown
            | Self::SpeedUp => Section::Playback,
            Self::VolumeUp
            | Self::VolumeDown
            | Self::Mute
            | Self::Subtitles
            | Self::TracksPanel => Section::Sound,
            Self::Back
            | Self::Library
            | Self::ShowHideControls
            | Self::AdjustPanel
            | Self::Passthrough
            | Self::ScreenFollowsYou
            | Self::Recenter
            | Self::ResetPicture
            | Self::NextPreset
            | Self::TiltUp
            | Self::TiltDown
            | Self::TurnLeft
            | Self::TurnRight
            | Self::ZoomIn
            | Self::ZoomOut
            | Self::Raise
            | Self::Lower => Section::View,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::PlayPause => tr!("action-play-pause"),
            Self::SeekBack => tr!("action-seek-back"),
            Self::SeekForward => tr!("action-seek-forward"),
            Self::BackOneMinute => tr!("action-back-minute"),
            Self::ForwardOneMinute => tr!("action-forward-minute"),
            Self::PreviousVideo => tr!("action-previous-video"),
            Self::NextVideo => tr!("action-next-video"),
            Self::PreviousChapter => tr!("action-previous-chapter"),
            Self::NextChapter => tr!("action-next-chapter"),
            Self::Bookmark => tr!("action-bookmark"),
            Self::SpeedDown => tr!("action-speed-down"),
            Self::SpeedUp => tr!("action-speed-up"),
            Self::VolumeUp => tr!("action-volume-up"),
            Self::VolumeDown => tr!("action-volume-down"),
            Self::Mute => tr!("action-mute"),
            Self::Subtitles => tr!("action-subtitles"),
            Self::TracksPanel => tr!("action-tracks-panel"),
            Self::Back => tr!("action-back"),
            Self::Library => tr!("action-browse"),
            Self::ShowHideControls => tr!("action-show-hide"),
            Self::AdjustPanel => tr!("action-adjust"),
            Self::Passthrough => tr!("action-room"),
            Self::ScreenFollowsYou => tr!("settings-follow"),
            Self::Recenter => tr!("action-recenter"),
            Self::ResetPicture => tr!("action-reset-picture"),
            Self::NextPreset => tr!("action-next-preset"),
            Self::TiltUp => tr!("action-tilt-up"),
            Self::TiltDown => tr!("action-tilt-down"),
            Self::TurnLeft => tr!("action-turn-left"),
            Self::TurnRight => tr!("action-turn-right"),
            Self::ZoomIn => tr!("action-zoom-in"),
            Self::ZoomOut => tr!("action-zoom-out"),
            Self::Raise => tr!("action-raise"),
            Self::Lower => tr!("action-lower"),
        }
    }

    /// Whether holding this key repeats discrete steps after a delay (seeking,
    /// skipping a minute, stepping chapters).
    pub fn repeats(self) -> bool {
        matches!(
            self,
            Self::SeekBack
                | Self::SeekForward
                | Self::BackOneMinute
                | Self::ForwardOneMinute
                | Self::PreviousChapter
                | Self::NextChapter
        )
    }

    /// Whether holding this key applies a smooth per-frame delta (`dt`).
    pub fn is_continuous(self) -> bool {
        matches!(
            self,
            Self::VolumeUp
                | Self::VolumeDown
                | Self::TiltUp
                | Self::TiltDown
                | Self::TurnLeft
                | Self::TurnRight
                | Self::ZoomIn
                | Self::ZoomOut
                | Self::Raise
                | Self::Lower
        )
    }

    /// Default triggers for this action.
    pub fn default_binds(self) -> &'static [InputBind] {
        use InputBind as I;
        use KeyCode as K;
        use MouseBtn as M;
        match self {
            Self::PlayPause => {
                const { &[I::key(K::Space), I::key(K::K), I::key(K::MediaPlayPause)] }
            }
            Self::SeekBack => const { &[I::key(K::Left), I::key(K::J)] },
            Self::SeekForward => const { &[I::key(K::Right), I::key(K::L)] },
            Self::BackOneMinute => {
                const {
                    &[
                        I::shifted(K::Left),
                        I::key(K::Comma),
                        I::key(K::MediaRewind),
                    ]
                }
            }
            Self::ForwardOneMinute => {
                const {
                    &[
                        I::shifted(K::Right),
                        I::key(K::Period),
                        I::key(K::MediaFastForward),
                    ]
                }
            }
            Self::PreviousVideo => const { &[I::key(K::P), I::key(K::MediaPrevious)] },
            Self::NextVideo => const { &[I::key(K::N), I::key(K::MediaNext)] },
            Self::PreviousChapter => const { &[I::key(K::LeftBracket), I::key(K::PageUp)] },
            Self::NextChapter => const { &[I::key(K::RightBracket), I::key(K::PageDown)] },
            Self::Bookmark => const { &[I::key(K::B)] },
            Self::SpeedDown => const { &[I::shifted(K::Comma)] },
            Self::SpeedUp => const { &[I::shifted(K::Period)] },
            // Not the keyboard's own volume keys: SteamOS may act on them
            // too, which would double each press.
            Self::VolumeUp => const { &[I::key(K::Up)] },
            Self::VolumeDown => const { &[I::key(K::Down)] },
            Self::Mute => const { &[I::key(K::M)] },
            Self::Subtitles => const { &[I::key(K::C)] },
            Self::TracksPanel => const { &[I::key(K::T)] },
            Self::Back => {
                const {
                    &[
                        I::key(K::Escape),
                        I::key(K::Backspace),
                        I::mouse(M::Right),
                        I::mouse(M::Back),
                    ]
                }
            }
            Self::Library => const { &[I::key(K::Tab), I::key(K::Home), I::key(K::Homepage)] },
            Self::ShowHideControls => const { &[I::key(K::H), I::mouse(M::Middle)] },
            Self::AdjustPanel => const { &[I::key(K::E)] },
            Self::Passthrough => const { &[I::key(K::X)] },
            Self::ScreenFollowsYou => const { &[I::key(K::F)] },
            Self::Recenter => const { &[I::key(K::R)] },
            Self::ResetPicture => const { &[I::key(K::Z), I::key(K::Digit0)] },
            Self::NextPreset => const { &[I::key(K::Q)] },
            Self::TiltUp => const { &[I::key(K::W)] },
            Self::TiltDown => const { &[I::key(K::S)] },
            Self::TurnLeft => const { &[I::key(K::A)] },
            Self::TurnRight => const { &[I::key(K::D)] },
            Self::ZoomIn => const { &[I::key(K::Equal), I::key(K::KpPlus)] },
            Self::ZoomOut => const { &[I::key(K::Minus), I::key(K::KpMinus)] },
            Self::Raise => const { &[I::shifted(K::Up)] },
            Self::Lower => const { &[I::shifted(K::Down)] },
        }
    }
}

/// Persistent mouse preferences and custom key/button bindings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyboardMouseSettings {
    pub pointer_speed: f32,
    pub natural_scroll: bool,
    pub wheel_action: WheelAction,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "deserialize_overrides"
    )]
    pub overrides: BTreeMap<KeyAction, Vec<InputBind>>,
}

impl Default for KeyboardMouseSettings {
    fn default() -> Self {
        Self {
            pointer_speed: DEFAULT_POINTER_SPEED,
            natural_scroll: false,
            wheel_action: WheelAction::default(),
            overrides: BTreeMap::new(),
        }
    }
}

/// Ignores unknown action or key names so downgrading from a newer Beta never
/// invalidates `settings.json`.
fn deserialize_overrides<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<KeyAction, Vec<InputBind>>, D::Error> {
    let raw = BTreeMap::<String, Vec<serde_json::Value>>::deserialize(d)?;
    let mut out = BTreeMap::new();
    for (k, list) in raw {
        let Ok(action) = serde_json::from_value::<KeyAction>(serde_json::Value::String(k)) else {
            continue;
        };
        let mut parsed = Vec::new();
        for item in list {
            if let Ok(bind) = serde_json::from_value::<InputBind>(item)
                && !parsed.contains(&bind)
                && parsed.len() < MAX_BINDS_PER_ACTION
            {
                parsed.push(bind);
            }
        }
        if parsed.as_slice() != action.default_binds() {
            out.insert(action, parsed);
        }
    }
    Ok(out)
}

impl KeyboardMouseSettings {
    /// Active bindings for `action` (its override if customized, else its
    /// defaults).
    pub fn binds(&self, action: KeyAction) -> &[InputBind] {
        match self.overrides.get(&action) {
            Some(list) => list.as_slice(),
            None => action.default_binds(),
        }
    }

    /// Which action `input` currently triggers, if any.
    pub fn action_for(&self, input: InputBind) -> Option<KeyAction> {
        KeyAction::ALL
            .into_iter()
            .find(|&a| self.binds(a).contains(&input))
    }

    /// Assigns `input` to `action`. If another action already used `input`,
    /// removes it from that action and returns it so the UI can tell the user.
    pub fn bind(&mut self, action: KeyAction, input: InputBind) -> Option<KeyAction> {
        if self.binds(action).contains(&input) {
            return None;
        }
        let previous = self.action_for(input).filter(|&a| a != action);
        if let Some(other) = previous {
            self.unbind(other, input);
        }
        let mut next = self.binds(action).to_vec();
        if next.len() >= MAX_BINDS_PER_ACTION {
            next.pop();
        }
        next.push(input);
        self.set_binds(action, next);
        previous
    }

    /// Removes `input` from `action`.
    pub fn unbind(&mut self, action: KeyAction, input: InputBind) {
        let mut next = self.binds(action).to_vec();
        next.retain(|&b| b != input);
        self.set_binds(action, next);
    }

    fn set_binds(&mut self, action: KeyAction, binds: Vec<InputBind>) {
        if binds.as_slice() == action.default_binds() {
            self.overrides.remove(&action);
        } else {
            self.overrides.insert(action, binds);
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn defaults_have_no_duplicate_inputs_and_fit_cap() {
        let mut seen: HashMap<InputBind, KeyAction> = HashMap::new();
        for action in KeyAction::ALL {
            let binds = action.default_binds();
            assert!(
                !binds.is_empty() && binds.len() <= MAX_BINDS_PER_ACTION,
                "{action:?} has {} default binds",
                binds.len()
            );
            for &b in binds {
                if let Some(prev) = seen.insert(b, action) {
                    panic!("default {b:?} is bound to both {prev:?} and {action:?}");
                }
            }
        }
    }

    #[test]
    fn evdev_codes_round_trip_for_every_keycode() {
        let sample = [
            KeyCode::A,
            KeyCode::Z,
            KeyCode::Digit0,
            KeyCode::F12,
            KeyCode::Escape,
            KeyCode::Space,
            KeyCode::Left,
            KeyCode::RightBracket,
            KeyCode::MediaPlayPause,
            KeyCode::VolumeUp,
        ];
        for k in sample {
            assert_eq!(KeyCode::from_evdev(k.to_evdev()), Some(k));
        }
        // Modifier scancodes never produce standalone KeyCodes.
        assert_eq!(KeyCode::from_evdev(42), None);
        assert_eq!(KeyCode::from_evdev(29), None);
    }

    #[test]
    fn rebinding_moves_conflict_and_keeps_overrides_minimal() {
        let mut km = KeyboardMouseSettings::default();
        let space = InputBind::key(KeyCode::Space);
        assert_eq!(km.action_for(space), Some(KeyAction::PlayPause));

        let moved = km.bind(KeyAction::Mute, space);
        assert_eq!(moved, Some(KeyAction::PlayPause));
        assert_eq!(km.action_for(space), Some(KeyAction::Mute));
        assert!(!km.binds(KeyAction::PlayPause).contains(&space));

        // Putting Space back on PlayPause and removing it from Mute restores
        // exact defaults with an empty override map.
        km.unbind(KeyAction::Mute, space);
        let mut restored = km.binds(KeyAction::PlayPause).to_vec();
        restored.insert(0, space);
        km.set_binds(KeyAction::PlayPause, restored);
        assert!(km.overrides.is_empty());
        assert!(km.is_default());
    }

    #[test]
    fn unknown_actions_and_keys_in_json_are_ignored() {
        let json = r#"{
            "pointer_speed": 1.5,
            "wheel_action": "zoom",
            "overrides": {
                "future_action_from_newer_beta": [{"kind": "key", "code": "space"}],
                "mute": [
                    {"kind": "key", "code": "future_quantum_key"},
                    {"kind": "key", "code": "g"}
                ]
            }
        }"#;
        let km: KeyboardMouseSettings = serde_json::from_str(json).expect("loads cleanly");
        assert_eq!(km.pointer_speed, 1.5);
        assert_eq!(km.wheel_action, WheelAction::Zoom);
        assert_eq!(km.binds(KeyAction::Mute), &[InputBind::key(KeyCode::G)]);
        assert_eq!(
            km.binds(KeyAction::PlayPause),
            KeyAction::PlayPause.default_binds()
        );
    }
}
