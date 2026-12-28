//! Gamepads read from `/dev/input`: which of a pad's numbered buttons and
//! axes is which, and what is pressed.
//!
//! A pad with a Linux driver of its own names its buttons. Any other only
//! numbers them, each make in its own order, so those are looked up in the
//! community's list (`assets/gamecontrollerdb.txt`).

// What only Linux has is still built and tested on Windows.
#![cfg_attr(windows, allow(dead_code))]

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const PAD_LIST: &str = include_str!("../../assets/gamecontrollerdb.txt");

/// How far a stick is pushed to count as pressed that way, and let go.
pub(crate) const STICK_PRESS: f32 = 0.6;
pub(crate) const STICK_RELEASE: f32 = 0.35;
/// The same for a trigger, or anything else that reports how far it is in.
const PULL_PRESS: f32 = 0.5;
const PULL_RELEASE: f32 = 0.35;
/// The least change in a held stick's push worth telling of.
const PUSH_STEP: f32 = 0.02;

const BTN_JOYSTICK: u16 = 0x120;
const BTN_SOUTH: u16 = 0x130;
const BTN_EAST: u16 = 0x131;
const BTN_C: u16 = 0x132;
const BTN_NORTH: u16 = 0x133;
const BTN_WEST: u16 = 0x134;
const BTN_TL: u16 = 0x136;
const BTN_TR: u16 = 0x137;
const BTN_TL2: u16 = 0x138;
const BTN_TR2: u16 = 0x139;
const BTN_SELECT: u16 = 0x13a;
const BTN_START: u16 = 0x13b;
const BTN_MODE: u16 = 0x13c;
const BTN_THUMBL: u16 = 0x13d;
const BTN_THUMBR: u16 = 0x13e;
const BTN_DPAD_UP: u16 = 0x220;
const BTN_DPAD_DOWN: u16 = 0x221;
const BTN_DPAD_LEFT: u16 = 0x222;
const BTN_DPAD_RIGHT: u16 = 0x223;
const KEY_MAX: u16 = 0x2ff;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_Z: u16 = 0x02;
const ABS_RX: u16 = 0x03;
const ABS_RY: u16 = 0x04;
const ABS_RZ: u16 = 0x05;
const ABS_GAS: u16 = 0x09;
const ABS_BRAKE: u16 = 0x0a;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT3Y: u16 = 0x17;
const ABS_MAX: u16 = 0x3f;

const VENDOR_NINTENDO: u16 = 0x057e;
const VENDOR_SONY: u16 = 0x054c;
const VENDOR_VALVE: u16 = 0x28de;
/// The Xbox pad Steam makes of another, and the Frame's own controllers as
/// Steam lists them.
const PRODUCT_STEAM_COPY: u16 = 0x11ff;
const PRODUCT_FRAME_CONTROLLERS: u16 = 0x11e0;
/// Sony's Linux drivers mark the pads they name the buttons of.
const DRIVER_VERSION_BIT: u16 = 0x8000;

/// A gamepad button by its place on an Xbox pad, or a way a stick is pushed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PadButton {
    South,
    East,
    West,
    North,
    LeftBumper,
    RightBumper,
    LeftTrigger,
    RightTrigger,
    View,
    Menu,
    LeftStick,
    RightStick,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
    LeftStickUp,
    LeftStickDown,
    LeftStickLeft,
    LeftStickRight,
    RightStickUp,
    RightStickDown,
    RightStickLeft,
    RightStickRight,
    /// One the list has no name for, by its number.
    Other(u8),
}

/// Whose names a pad's buttons go by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PadNames {
    #[default]
    Xbox,
    PlayStation,
}

impl PadButton {
    /// Which way a stick this is pushes: right and up are positive.
    pub fn stick(self) -> Option<StickPush> {
        Some(match self {
            Self::LeftStickLeft | Self::RightStickLeft => StickPush::Sideways(-1),
            Self::LeftStickRight | Self::RightStickRight => StickPush::Sideways(1),
            Self::LeftStickDown | Self::RightStickDown => StickPush::UpDown(-1),
            Self::LeftStickUp | Self::RightStickUp => StickPush::UpDown(1),
            _ => return None,
        })
    }

    pub fn label(self, names: PadNames) -> String {
        let sony = names == PadNames::PlayStation;
        let pick = |xbox: &'static str, playstation: &'static str| {
            if sony { playstation } else { xbox }.to_string()
        };
        match self {
            Self::South => pick("A", tr!("pad-cross")),
            Self::East => pick("B", tr!("pad-circle")),
            Self::West => pick("X", tr!("pad-square")),
            Self::North => pick("Y", tr!("pad-triangle")),
            Self::LeftBumper => pick("LB", "L1"),
            Self::RightBumper => pick("RB", "R1"),
            Self::LeftTrigger => pick("LT", "L2"),
            Self::RightTrigger => pick("RT", "R2"),
            Self::View => pick("View", "Share / Create"),
            Self::Menu => pick("Menu", "Options"),
            Self::LeftStick => pick("LS", "L3"),
            Self::RightStick => pick("RS", "R3"),
            Self::DpadUp => tr!("button-dpad-up").to_string(),
            Self::DpadDown => tr!("button-dpad-down").to_string(),
            Self::DpadLeft => tr!("button-dpad-left").to_string(),
            Self::DpadRight => tr!("button-dpad-right").to_string(),
            Self::LeftStickUp => format!("{} ↑", tr!("pad-left-stick")),
            Self::LeftStickDown => format!("{} ↓", tr!("pad-left-stick")),
            Self::LeftStickLeft => format!("{} ←", tr!("pad-left-stick")),
            Self::LeftStickRight => format!("{} →", tr!("pad-left-stick")),
            Self::RightStickUp => format!("{} ↑", tr!("pad-right-stick")),
            Self::RightStickDown => format!("{} ↓", tr!("pad-right-stick")),
            Self::RightStickLeft => format!("{} ←", tr!("pad-right-stick")),
            Self::RightStickRight => format!("{} →", tr!("pad-right-stick")),
            Self::Other(n) => {
                let number = u32::from(n) + 1;
                tr!("pad-button", number = number)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StickPush {
    Sideways(i32),
    UpDown(i32),
}

/// A button pressed, a stick pushed, or either let go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PadChange {
    pub button: PadButton,
    /// How far it is pushed: 0 let go, 1 all the way.
    pub push: f32,
    /// It was held already: a stick is now pushed further, or less far.
    pub held: bool,
}

/// A pad as Linux describes it.
#[derive(Clone, Debug, Default)]
pub struct PadInfo {
    pub bus: u16,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
    /// Its button and key codes, in ascending order.
    pub keys: Vec<u16>,
    /// The least and greatest value of each axis it has.
    pub axes: BTreeMap<u16, (i32, i32)>,
}

impl PadInfo {
    /// The Xbox pad Steam makes of another.
    pub fn is_steam_copy(&self) -> bool {
        (self.vendor, self.product) == (VENDOR_VALVE, PRODUCT_STEAM_COPY)
    }

    /// A D-pad that reports three positions an axis, rather than a pressure.
    fn digital_hat(&self, x: u16) -> bool {
        [x, x + 1]
            .iter()
            .all(|a| self.axes.get(a) == Some(&(-1, 1)))
    }

    /// The codes of its buttons and axes in the order SDL, whose numbers the
    /// list uses, counts them.
    fn numbered(&self) -> Numbered {
        let (low, high): (Vec<u16>, Vec<u16>) =
            self.keys.iter().partition(|&&code| code < BTN_JOYSTICK);
        let hats: Vec<u16> = (ABS_HAT0X..=ABS_HAT3Y)
            .step_by(2)
            .filter(|&x| self.digital_hat(x))
            .collect();
        let in_hat = |code: u16| hats.iter().any(|&x| code == x || code == x + 1);
        Numbered {
            buttons: high.into_iter().chain(low).collect(),
            axes: self
                .axes
                .keys()
                .copied()
                .filter(|&a| a < ABS_MAX && !in_hat(a))
                .collect(),
            hats,
        }
    }

    /// Whether its Linux driver gave its buttons their names, rather than
    /// numbering them in the order the pad reports them, which leaves none
    /// out.
    fn named(&self) -> bool {
        self.keys.contains(&BTN_SOUTH) && !self.keys.contains(&BTN_C)
    }
}

struct Numbered {
    buttons: Vec<u16>,
    axes: Vec<u16>,
    hats: Vec<u16>,
}

/// Something on the pad with a value.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Key(u16),
    /// An axis from end to end, turned round or not.
    Axis(u16, bool),
    /// One half of an axis: how far it is past the middle that way.
    Half(u16, i32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Button(PadButton),
    /// Stick (0 left, 1 right) and axis (0 across, 1 down), with the half of
    /// it the source moves, if only one.
    Stick(usize, usize, Option<i32>),
    /// Steam's own button.
    Guide,
}

/// Which source is which button.
#[derive(Clone, Debug, PartialEq)]
struct Mapping {
    names: PadNames,
    links: Vec<(Source, Target)>,
}

impl Mapping {
    fn of(info: &PadInfo) -> Mapping {
        let mut mapping = listed(info, true)
            .or_else(|| info.named().then(|| named(info)))
            .or_else(|| listed(info, false))
            .unwrap_or_else(|| unknown(info));
        // Anything left over can still be given an action.
        let pulls = [PadButton::LeftTrigger, PadButton::RightTrigger].map(|t| {
            mapping
                .links
                .iter()
                .any(|(s, to)| *to == Target::Button(t) && !matches!(s, Source::Key(_)))
        });
        for (n, &code) in info.numbered().buttons.iter().enumerate() {
            let known = mapping.links.iter().any(|(s, _)| *s == Source::Key(code));
            // A trigger that says how far it is in often has a button too.
            let twice =
                (code == BTN_TL2 && pulls[0]) || (code == BTN_TR2 && pulls[1]) || code == BTN_MODE;
            if let (false, false, Ok(n)) = (known, twice, u8::try_from(n)) {
                let other = Target::Button(PadButton::Other(n));
                mapping.links.push((Source::Key(code), other));
            }
        }
        mapping
    }
}

fn hex_word(guid: &str, byte: usize) -> Option<u16> {
    let at = |i: usize| u16::from_str_radix(guid.get(i * 2..i * 2 + 2)?, 16).ok();
    Some(at(byte)? | at(byte + 1)? << 8)
}

/// The list's mapping for this very version of the pad, or without `exact`
/// for any version Linux only numbers the buttons of.
fn listed(info: &PadInfo, exact: bool) -> Option<Mapping> {
    if info.vendor == 0 {
        return None;
    }
    let numbered = info.numbered();
    PAD_LIST
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once(','))
        .filter(|(guid, _)| {
            let version = hex_word(guid, 12);
            hex_word(guid, 0) == Some(info.bus)
                && hex_word(guid, 4) == Some(info.vendor)
                && hex_word(guid, 8) == Some(info.product)
                && if exact {
                    version == Some(info.version)
                } else {
                    version.is_some_and(|v| v & DRIVER_VERSION_BIT == 0)
                }
        })
        .find_map(|(_, entry)| parse_entry(entry, &numbered, info))
}

/// A list entry after its id: the pad's name, then `button:source` pairs.
/// None if it speaks of anything this pad hasn't got.
fn parse_entry(entry: &str, numbered: &Numbered, info: &PadInfo) -> Option<Mapping> {
    let (name, fields) = entry.split_once(',')?;
    let mut links = Vec::new();
    for (to, from) in fields.split(',').filter_map(|f| f.split_once(':')) {
        if to == "platform" {
            continue;
        }
        let source = parse_source(from, numbered)?;
        let target = match parse_target(to) {
            Some(t) => t,
            // Paddles, a touchpad's press and the like go by their number.
            None => match source {
                Source::Key(code) => {
                    let n = numbered.buttons.iter().position(|&c| c == code)?;
                    Target::Button(PadButton::Other(u8::try_from(n).ok()?))
                }
                _ => continue,
            },
        };
        links.push((source, target));
    }
    let lower = name.to_ascii_lowercase();
    let sony = [
        "ps1",
        "ps2",
        "ps3",
        "ps4",
        "ps5",
        "psx",
        "playstation",
        "dualshock",
        "dualsense",
    ];
    let names = if info.vendor == VENDOR_SONY || sony.iter().any(|w| lower.contains(w)) {
        PadNames::PlayStation
    } else {
        PadNames::Xbox
    };
    Some(Mapping { names, links })
}

/// `b3` a button, `a2` an axis (`a2~` turned round, `+a2` and `-a2` halves),
/// `h0.4` a D-pad's direction: 1 up, 2 right, 4 down, 8 left.
fn parse_source(from: &str, numbered: &Numbered) -> Option<Source> {
    let (half, rest) = match from.as_bytes().first()? {
        b'+' => (Some(1), &from[1..]),
        b'-' => (Some(-1), &from[1..]),
        _ => (None, from),
    };
    let (rest, turned) = match rest.strip_suffix('~') {
        Some(r) => (r, true),
        None => (rest, false),
    };
    let number = |text: &str| text.parse::<usize>().ok();
    match rest.split_at_checked(1)? {
        ("b", n) => Some(Source::Key(*numbered.buttons.get(number(n)?)?)),
        ("a", n) => {
            let code = *numbered.axes.get(number(n)?)?;
            Some(match half {
                Some(side) => Source::Half(code, if turned { -side } else { side }),
                None => Source::Axis(code, turned),
            })
        }
        ("h", n) => {
            let (hat, way) = n.split_once('.')?;
            let x = *numbered.hats.get(number(hat)?)?;
            Some(match way {
                "1" => Source::Half(x + 1, -1),
                "2" => Source::Half(x, 1),
                "4" => Source::Half(x + 1, 1),
                "8" => Source::Half(x, -1),
                _ => return None,
            })
        }
        _ => None,
    }
}

fn parse_target(to: &str) -> Option<Target> {
    use PadButton as B;
    let (half, name) = match to.as_bytes().first()? {
        b'+' => (Some(1), &to[1..]),
        b'-' => (Some(-1), &to[1..]),
        _ => (None, to),
    };
    Some(match name {
        "a" => Target::Button(B::South),
        "b" => Target::Button(B::East),
        "x" => Target::Button(B::West),
        "y" => Target::Button(B::North),
        "leftshoulder" => Target::Button(B::LeftBumper),
        "rightshoulder" => Target::Button(B::RightBumper),
        "lefttrigger" => Target::Button(B::LeftTrigger),
        "righttrigger" => Target::Button(B::RightTrigger),
        "back" => Target::Button(B::View),
        "start" => Target::Button(B::Menu),
        "leftstick" => Target::Button(B::LeftStick),
        "rightstick" => Target::Button(B::RightStick),
        "dpup" => Target::Button(B::DpadUp),
        "dpdown" => Target::Button(B::DpadDown),
        "dpleft" => Target::Button(B::DpadLeft),
        "dpright" => Target::Button(B::DpadRight),
        "leftx" => Target::Stick(0, 0, half),
        "lefty" => Target::Stick(0, 1, half),
        "rightx" => Target::Stick(1, 0, half),
        "righty" => Target::Stick(1, 1, half),
        "guide" => Target::Guide,
        _ => return None,
    })
}

/// A pad whose Linux driver names its buttons.
fn named(info: &PadInfo) -> Mapping {
    use PadButton as B;
    // Sony's and Nintendo's drivers go by where a button is, the Xbox one by
    // the letter on it: its X is called north and its Y west.
    let by_place = matches!(info.vendor, VENDOR_SONY | VENDOR_NINTENDO)
        || info.version & DRIVER_VERSION_BIT != 0;
    let (north, west) = if by_place {
        (BTN_NORTH, BTN_WEST)
    } else {
        (BTN_WEST, BTN_NORTH)
    };
    let mut links: Vec<(Source, Target)> = [
        (BTN_SOUTH, B::South),
        (BTN_EAST, B::East),
        (west, B::West),
        (north, B::North),
        (BTN_TL, B::LeftBumper),
        (BTN_TR, B::RightBumper),
        (BTN_SELECT, B::View),
        (BTN_START, B::Menu),
        (BTN_THUMBL, B::LeftStick),
        (BTN_THUMBR, B::RightStick),
        (BTN_DPAD_UP, B::DpadUp),
        (BTN_DPAD_DOWN, B::DpadDown),
        (BTN_DPAD_LEFT, B::DpadLeft),
        (BTN_DPAD_RIGHT, B::DpadRight),
    ]
    .into_iter()
    .filter(|(code, _)| info.keys.contains(code))
    .map(|(code, b)| (Source::Key(code), Target::Button(b)))
    .collect();
    links.extend(left_stick_and_hat(info));

    let has = |axis: u16| info.axes.contains_key(&axis);
    let (across, down, pulls) = if has(ABS_RX) && has(ABS_RY) {
        (ABS_RX, ABS_RY, [ABS_Z, ABS_RZ])
    } else {
        (ABS_Z, ABS_RZ, [ABS_BRAKE, ABS_GAS])
    };
    if has(across) && has(down) {
        links.push((Source::Axis(across, false), Target::Stick(1, 0, None)));
        links.push((Source::Axis(down, false), Target::Stick(1, 1, None)));
    }
    for (axis, code, trigger) in [
        (pulls[0], BTN_TL2, B::LeftTrigger),
        (pulls[1], BTN_TR2, B::RightTrigger),
    ] {
        if has(axis) {
            links.push((Source::Axis(axis, false), Target::Button(trigger)));
        } else if info.keys.contains(&code) {
            links.push((Source::Key(code), Target::Button(trigger)));
        }
    }
    Mapping {
        names: if info.vendor == VENDOR_SONY {
            PadNames::PlayStation
        } else {
            PadNames::Xbox
        },
        links,
    }
}

/// One nothing is known of: its left stick and D-pad are where every pad has
/// them, and its buttons go by their numbers.
fn unknown(info: &PadInfo) -> Mapping {
    Mapping {
        names: PadNames::Xbox,
        links: left_stick_and_hat(info),
    }
}

fn left_stick_and_hat(info: &PadInfo) -> Vec<(Source, Target)> {
    let mut links = Vec::new();
    if info.axes.contains_key(&ABS_X) && info.axes.contains_key(&ABS_Y) {
        links.push((Source::Axis(ABS_X, false), Target::Stick(0, 0, None)));
        links.push((Source::Axis(ABS_Y, false), Target::Stick(0, 1, None)));
    }
    if info.digital_hat(ABS_HAT0X) {
        for (axis, side, button) in [
            (ABS_HAT0X, -1, PadButton::DpadLeft),
            (ABS_HAT0X, 1, PadButton::DpadRight),
            (ABS_HAT0X + 1, -1, PadButton::DpadUp),
            (ABS_HAT0X + 1, 1, PadButton::DpadDown),
        ] {
            links.push((Source::Half(axis, side), Target::Button(button)));
        }
    }
    links
}

/// An open pad: what its last reports add up to.
pub struct Pad {
    pub info: PadInfo,
    mapping: Mapping,
    /// The last value of each button and axis reported; none until it is, as
    /// Linux gives a stick not yet moved as pushed to a corner.
    keys: BTreeMap<u16, bool>,
    axes: BTreeMap<u16, i32>,
    held: BTreeMap<PadButton, f32>,
}

impl Pad {
    pub fn new(info: PadInfo) -> Pad {
        Pad {
            mapping: Mapping::of(&info),
            info,
            keys: BTreeMap::new(),
            axes: BTreeMap::new(),
            held: BTreeMap::new(),
        }
    }

    pub fn names(&self) -> PadNames {
        self.mapping.names
    }

    /// Takes a button's report; gives what that pressed or let go.
    pub fn key(&mut self, code: u16, pressed: bool) -> Vec<PadChange> {
        self.keys.insert(code, pressed);
        self.changes()
    }

    pub fn axis(&mut self, code: u16, value: i32) -> Vec<PadChange> {
        self.axes.insert(code, value);
        self.changes()
    }

    /// Lets go of everything, and forgets what was reported.
    pub fn release(&mut self) -> Vec<PadChange> {
        self.keys.clear();
        self.axes.clear();
        self.changes()
    }

    /// An axis's place between its ends, -1 to 1.
    fn place(&self, code: u16) -> Option<f32> {
        let value = *self.axes.get(&code)?;
        let &(min, max) = self.info.axes.get(&code)?;
        let span = (max - min).max(1) as f32;
        Some(((value - min) as f32 / span * 2.0 - 1.0).clamp(-1.0, 1.0))
    }

    /// How far in or over a source is, 0 to 1.
    fn pull(&self, source: Source) -> f32 {
        match source {
            Source::Key(code) => f32::from(u8::from(self.keys.get(&code) == Some(&true))),
            Source::Axis(code, turned) => self.place(code).map_or(0.0, |p| {
                let p = if turned { -p } else { p };
                (p + 1.0) / 2.0
            }),
            Source::Half(code, side) => self
                .place(code)
                .map_or(0.0, |p| (p * side as f32).clamp(0.0, 1.0)),
        }
    }

    fn changes(&mut self) -> Vec<PadChange> {
        let mut now: BTreeMap<PadButton, f32> = BTreeMap::new();
        let mut sticks = [[0.0f32; 2]; 2];
        for &(source, target) in &self.mapping.links {
            match target {
                Target::Guide => {}
                Target::Button(button) => {
                    let needed = if self.held.contains_key(&button) {
                        PULL_RELEASE
                    } else {
                        PULL_PRESS
                    };
                    if self.pull(source) > needed {
                        now.insert(button, 1.0);
                    }
                }
                Target::Stick(stick, axis, half) => {
                    sticks[stick][axis] += match (half, source) {
                        (Some(side), _) => self.pull(source) * side as f32,
                        (None, Source::Axis(code, turned)) => {
                            let p = self.place(code).unwrap_or(0.0);
                            if turned { -p } else { p }
                        }
                        (None, _) => 0.0,
                    };
                }
            }
        }
        for (stick, at) in sticks.into_iter().enumerate() {
            if let Some((button, push)) = self.pushed(stick, at) {
                now.insert(button, push);
            }
        }

        let mut out: Vec<PadChange> = self
            .held
            .keys()
            .filter(|b| !now.contains_key(b))
            .map(|&button| PadChange {
                button,
                push: 0.0,
                held: true,
            })
            .collect();
        for (&button, &push) in &now {
            let was = self.held.get(&button);
            if was.is_none_or(|was| (was - push).abs() >= PUSH_STEP) {
                out.push(PadChange {
                    button,
                    push,
                    held: was.is_some(),
                });
            }
        }
        for change in &out {
            if change.push > 0.0 {
                self.held.insert(change.button, change.push);
            } else {
                self.held.remove(&change.button);
            }
        }
        out
    }

    /// The one way a stick counts as pushed: the way it was, until it nears
    /// the middle, else the way it mostly points.
    fn pushed(&self, stick: usize, [across, down]: [f32; 2]) -> Option<(PadButton, f32)> {
        use PadButton as B;
        let ways = [
            [
                B::LeftStickLeft,
                B::LeftStickRight,
                B::LeftStickUp,
                B::LeftStickDown,
            ],
            [
                B::RightStickLeft,
                B::RightStickRight,
                B::RightStickUp,
                B::RightStickDown,
            ],
        ][stick];
        let pushes = [-across, across, -down, down];
        let mut ways = ways.into_iter().zip(pushes);
        let kept = ways
            .clone()
            .find(|(b, push)| self.held.contains_key(b) && *push > STICK_RELEASE);
        kept.or_else(|| {
            let furthest = pushes.into_iter().fold(0.0, f32::max);
            ways.find(|&(_, push)| push == furthest && push > STICK_PRESS)
        })
        .map(|(b, push)| (b, push.min(1.0)))
    }

    /// The button and axis codes to ask after when reports were lost.
    pub fn codes(&self) -> (Vec<u16>, Vec<u16>) {
        (
            self.keys.keys().copied().collect(),
            self.axes.keys().copied().collect(),
        )
    }
}

/// Pads as Windows reports them, all of them as Xbox ones.
#[cfg(windows)]
pub mod xinput {
    use super::*;
    use windows_sys::Win32::UI::Input::XboxController::{
        XINPUT_GAMEPAD, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK,
        XINPUT_GAMEPAD_BUTTON_FLAGS, XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT,
        XINPUT_GAMEPAD_DPAD_RIGHT, XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_LEFT_SHOULDER,
        XINPUT_GAMEPAD_LEFT_THUMB, XINPUT_GAMEPAD_RIGHT_SHOULDER, XINPUT_GAMEPAD_RIGHT_THUMB,
        XINPUT_GAMEPAD_START, XINPUT_GAMEPAD_X, XINPUT_GAMEPAD_Y,
    };

    /// The buttons by the codes Linux's Xbox driver gives them, ascending.
    const BUTTONS: [(u16, XINPUT_GAMEPAD_BUTTON_FLAGS); 14] = [
        (BTN_SOUTH, XINPUT_GAMEPAD_A),
        (BTN_EAST, XINPUT_GAMEPAD_B),
        (BTN_NORTH, XINPUT_GAMEPAD_X),
        (BTN_WEST, XINPUT_GAMEPAD_Y),
        (BTN_TL, XINPUT_GAMEPAD_LEFT_SHOULDER),
        (BTN_TR, XINPUT_GAMEPAD_RIGHT_SHOULDER),
        (BTN_SELECT, XINPUT_GAMEPAD_BACK),
        (BTN_START, XINPUT_GAMEPAD_START),
        (BTN_THUMBL, XINPUT_GAMEPAD_LEFT_THUMB),
        (BTN_THUMBR, XINPUT_GAMEPAD_RIGHT_THUMB),
        (BTN_DPAD_UP, XINPUT_GAMEPAD_DPAD_UP),
        (BTN_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_DOWN),
        (BTN_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_LEFT),
        (BTN_DPAD_RIGHT, XINPUT_GAMEPAD_DPAD_RIGHT),
    ];

    pub fn info() -> PadInfo {
        let stick = (-32768, 32768);
        let trigger = (0, 255);
        PadInfo {
            keys: BUTTONS.iter().map(|b| b.0).collect(),
            axes: BTreeMap::from([
                (ABS_X, stick),
                (ABS_Y, stick),
                (ABS_Z, trigger),
                (ABS_RX, stick),
                (ABS_RY, stick),
                (ABS_RZ, trigger),
            ]),
            ..Default::default()
        }
    }

    /// Takes the pad's whole state; gives what it pressed or let go.
    pub fn report(pad: &mut Pad, state: &XINPUT_GAMEPAD) -> Vec<PadChange> {
        pad.keys = BUTTONS
            .iter()
            .map(|&(code, flag)| (code, state.wButtons & flag != 0))
            .collect();
        // Up is positive here, and negative on Linux.
        pad.axes = BTreeMap::from([
            (ABS_X, state.sThumbLX.into()),
            (ABS_Y, -i32::from(state.sThumbLY)),
            (ABS_Z, state.bLeftTrigger.into()),
            (ABS_RX, state.sThumbRX.into()),
            (ABS_RY, -i32::from(state.sThumbRY)),
            (ABS_RZ, state.bRightTrigger.into()),
        ]);
        pad.changes()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn an_xbox_pad_gives_its_buttons_sticks_and_triggers() {
            let mut pad = Pad::new(info());
            let pushed = |changes: Vec<PadChange>| -> Vec<(PadButton, f32)> {
                changes.into_iter().map(|c| (c.button, c.push)).collect()
            };
            let rest = XINPUT_GAMEPAD::default();
            assert_eq!(pushed(report(&mut pad, &rest)), []);
            for (flag, button) in [
                (XINPUT_GAMEPAD_A, PadButton::South),
                (XINPUT_GAMEPAD_B, PadButton::East),
                (XINPUT_GAMEPAD_X, PadButton::West),
                (XINPUT_GAMEPAD_Y, PadButton::North),
                (XINPUT_GAMEPAD_BACK, PadButton::View),
                (XINPUT_GAMEPAD_START, PadButton::Menu),
                (XINPUT_GAMEPAD_LEFT_THUMB, PadButton::LeftStick),
                (XINPUT_GAMEPAD_DPAD_UP, PadButton::DpadUp),
                (XINPUT_GAMEPAD_DPAD_RIGHT, PadButton::DpadRight),
            ] {
                let mut state = rest;
                state.wButtons = flag;
                assert_eq!(pushed(report(&mut pad, &state)), [(button, 1.0)]);
                assert_eq!(pushed(report(&mut pad, &rest)), [(button, 0.0)]);
            }
            let mut state = rest;
            (state.sThumbLY, state.bRightTrigger) = (i16::MAX, 255);
            let both = pushed(report(&mut pad, &state));
            assert_eq!(both.len(), 2, "{both:?}");
            assert_eq!(both[0], (PadButton::RightTrigger, 1.0));
            assert_eq!(both[1].0, PadButton::LeftStickUp);
            assert!(both[1].1 > 0.99);
            // A stick at rest is never quite in the middle.
            (state.sThumbLX, state.sThumbLY, state.bRightTrigger) = (3000, -2500, 0);
            let both = pushed(report(&mut pad, &state));
            assert!(both.iter().all(|b| b.1 == 0.0), "{both:?}");
        }
    }
}

/// Whether a device with these buttons and axes is a gamepad or joystick.
pub fn is_gamepad(has_key: impl Fn(usize) -> bool, has_axis: impl Fn(usize) -> bool) -> bool {
    has_key(BTN_SOUTH.into())
        || ((BTN_JOYSTICK..BTN_SOUTH).any(|b| has_key(b.into()))
            && has_axis(ABS_X.into())
            && has_axis(ABS_Y.into()))
}

/// Every button and key code there is.
pub fn key_codes() -> std::ops::RangeInclusive<u16> {
    0..=KEY_MAX
}

pub fn axis_codes() -> std::ops::RangeInclusive<u16> {
    0..=ABS_MAX
}

/// The pads Steam has made an Xbox copy of, by the copy's number, from the
/// file Steam names in `SteamVirtualGamepadInfo`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SteamCopies(BTreeMap<u32, (u16, u16)>);

impl SteamCopies {
    pub fn parse(text: &str) -> SteamCopies {
        let hex = |v: &str| u16::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok();
        let mut slots: BTreeMap<u32, (u16, u16)> = BTreeMap::new();
        let mut slot = None;
        for line in text.lines().map(str::trim) {
            if let Some(n) = line
                .strip_prefix("[slot ")
                .and_then(|l| l.strip_suffix(']'))
            {
                slot = n.trim().parse().ok();
            } else if let (Some(n), Some((key, value))) = (slot, line.split_once('=')) {
                match key.trim() {
                    "VID" => slots.entry(n).or_default().0 = hex(value).unwrap_or(0),
                    "PID" => slots.entry(n).or_default().1 = hex(value).unwrap_or(0),
                    _ => {}
                }
            }
        }
        // The Frame's own controllers are read through SteamVR.
        slots.retain(|_, ids| *ids != (VENDOR_VALVE, PRODUCT_FRAME_CONTROLLERS) && ids.0 != 0);
        SteamCopies(slots)
    }

    /// The pad to read of a pad and its copy, which both report every press:
    /// the copy, which has the buttons as set up in Steam.
    pub fn reads(&self, info: &PadInfo, name: &str) -> bool {
        if info.is_steam_copy() {
            self.original(name).is_some()
        } else {
            !self
                .0
                .values()
                .any(|ids| *ids == (info.vendor, info.product))
        }
    }

    /// The maker and model a copy named `... pad 1` was made of.
    pub fn original(&self, name: &str) -> Option<(u16, u16)> {
        let n = name.trim().rsplit(' ').next()?.parse().ok()?;
        self.0.get(&n).copied()
    }
}

/// The names to show for a copy Steam made of the pad with this maker.
pub fn copied_names(vendor: u16) -> PadNames {
    if vendor == VENDOR_SONY {
        PadNames::PlayStation
    } else {
        PadNames::Xbox
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PadButton as B;

    impl PartialEq<(PadButton, f32)> for PadChange {
        fn eq(&self, &(button, push): &(PadButton, f32)) -> bool {
            (self.button, self.push) == (button, push)
        }
    }

    const STICK: (i32, i32) = (-32768, 32767);
    const BYTE: (i32, i32) = (0, 255);
    const HAT: (i32, i32) = (-1, 1);

    fn pad(ids: [u16; 4], keys: Vec<u16>, axes: &[(u16, (i32, i32))]) -> Pad {
        let [bus, vendor, product, version] = ids;
        Pad::new(PadInfo {
            bus,
            vendor,
            product,
            version,
            keys,
            axes: axes.iter().copied().collect(),
        })
    }

    fn xbox_keys() -> Vec<u16> {
        vec![
            0x130, 0x131, 0x133, 0x134, 0x136, 0x137, 0x13a, 0x13b, 0x13c, 0x13d, 0x13e,
        ]
    }

    /// The pad Steam makes, and a wired Xbox one.
    fn xbox(vendor: u16, product: u16) -> Pad {
        pad(
            [3, vendor, product, 1],
            xbox_keys(),
            &[
                (0, STICK),
                (1, STICK),
                (2, BYTE),
                (3, STICK),
                (4, STICK),
                (5, BYTE),
                (16, HAT),
                (17, HAT),
            ],
        )
    }

    /// The first button `code` presses, letting go of it again.
    fn tap(p: &mut Pad, code: u16) -> Option<PadButton> {
        let down = p.key(code, true);
        let up = p.key(code, false);
        assert_eq!(down.len(), up.len(), "{code:#x} lets go of what it presses");
        down.first().map(|d| d.button)
    }

    #[test]
    fn every_entry_in_the_list_is_understood() {
        let everything = Numbered {
            buttons: (0..256).collect(),
            axes: (0..32).collect(),
            hats: vec![ABS_HAT0X, ABS_HAT0X + 2, ABS_HAT0X + 4, ABS_HAT0X + 6],
        };
        let mut entries = 0;
        for line in PAD_LIST.lines().filter(|l| !l.starts_with('#')) {
            let (guid, entry) = line.split_once(',').expect("an id, then a mapping");
            assert_eq!(guid.len(), 32, "{line}");
            assert!(line.contains("platform:Linux"), "{line}");
            assert!(
                parse_entry(entry, &everything, &PadInfo::default()).is_some(),
                "{line}"
            );
            entries += 1;
        }
        assert!(entries > 700, "{entries}");
    }

    #[test]
    fn an_xbox_pads_buttons_go_by_their_letters() {
        for (vendor, product) in [(0x28de, 0x11ff), (0x045e, 0x028e), (0x1234, 0x5678)] {
            let mut p = xbox(vendor, product);
            for (code, button) in [
                (0x130, B::South),
                (0x131, B::East),
                (0x133, B::West),
                (0x134, B::North),
                (0x136, B::LeftBumper),
                (0x137, B::RightBumper),
                (0x13a, B::View),
                (0x13b, B::Menu),
                (0x13d, B::LeftStick),
                (0x13e, B::RightStick),
            ] {
                assert_eq!(tap(&mut p, code), Some(button), "{vendor:#x} {code:#x}");
            }
            assert_eq!(tap(&mut p, BTN_MODE), None, "Steam's own button");
            assert_eq!(p.names(), PadNames::Xbox);
        }
    }

    /// Under Sony's driver a DualSense names its buttons by place; without it
    /// the same pad numbers them from square.
    #[test]
    fn a_dualsense_is_known_with_and_without_its_driver() {
        let axes = [
            (0, BYTE),
            (1, BYTE),
            (2, BYTE),
            (3, BYTE),
            (4, BYTE),
            (5, BYTE),
            (16, HAT),
            (17, HAT),
        ];
        let driver = vec![
            0x130, 0x131, 0x133, 0x134, 0x136, 0x137, 0x138, 0x139, 0x13a, 0x13b, 0x13c, 0x13d,
            0x13e,
        ];
        // The second is a version the list hasn't got.
        for version in [0x8111, 0x8999] {
            let mut p = pad([3, 0x054c, 0x0ce6, version], driver.clone(), &axes);
            assert_eq!(p.names(), PadNames::PlayStation);
            assert_eq!(tap(&mut p, 0x130), Some(B::South), "cross");
            assert_eq!(tap(&mut p, 0x133), Some(B::North), "triangle");
            assert_eq!(tap(&mut p, 0x134), Some(B::West), "square");
            assert_eq!(tap(&mut p, 0x138), None, "L2 is read as an axis");
            assert_eq!(p.axis(2, 255), [(B::LeftTrigger, 1.0)]);
            assert_eq!(p.axis(2, 0), [(B::LeftTrigger, 0.0)]);
        }
        let mut p = pad(
            [3, 0x054c, 0x0ce6, 0x0111],
            (0x130..=0x13e).collect(),
            &axes,
        );
        assert_eq!(tap(&mut p, 0x130), Some(B::West), "square");
        assert_eq!(tap(&mut p, 0x131), Some(B::South), "cross");
        assert_eq!(tap(&mut p, 0x133), Some(B::North), "triangle");
        assert_eq!(p.axis(3, 255), [(B::LeftTrigger, 1.0)]);
    }

    #[test]
    fn a_logitech_pad_numbered_its_own_way_is_looked_up() {
        let axes = [
            (0, BYTE),
            (1, BYTE),
            (2, BYTE),
            (5, BYTE),
            (16, HAT),
            (17, HAT),
        ];
        // The second is a version the list hasn't got.
        for version in [0x0110, 0x0333] {
            let mut p = pad(
                [3, 0x046d, 0xc216, version],
                (0x120..=0x12b).collect(),
                &axes,
            );
            assert_eq!(tap(&mut p, 0x120), Some(B::West));
            assert_eq!(tap(&mut p, 0x121), Some(B::South));
            assert_eq!(tap(&mut p, 0x122), Some(B::East));
            assert_eq!(tap(&mut p, 0x127), Some(B::RightTrigger));
            assert_eq!(p.axis(2, 255), [(B::RightStickRight, 1.0)]);
            assert_eq!(p.axis(17, -1), [(B::DpadUp, 1.0)]);
        }
    }

    #[test]
    fn an_unknown_pads_buttons_go_by_their_numbers() {
        let mut p = pad(
            [3, 0x1234, 0x5678, 1],
            (0x120..=0x12b).collect(),
            &[(0, BYTE), (1, BYTE), (16, HAT), (17, HAT)],
        );
        assert_eq!(tap(&mut p, 0x120), Some(B::Other(0)));
        assert_eq!(tap(&mut p, 0x12b), Some(B::Other(11)));
        assert_eq!(p.axis(16, 1), [(B::DpadRight, 1.0)]);
        assert_eq!(p.axis(0, 0), [(B::LeftStickLeft, 1.0)]);
    }

    #[test]
    fn a_stick_points_one_way_until_it_nears_the_middle() {
        let mut p = xbox(0x045e, 0x028e);
        assert!(p.axis(0, 12000).is_empty(), "not far enough");
        let right = |change: &[PadChange], push: f32, held| {
            matches!(change, [c] if c.button == B::LeftStickRight
                && (c.push - push).abs() < 0.01 && c.held == held)
        };
        assert!(right(&p.axis(0, 26000), 0.79, false));
        assert!(p.axis(1, -32768).is_empty(), "still right, not up");
        assert!(p.axis(0, 26100).is_empty(), "too little to tell of");
        assert!(right(&p.axis(0, 32767), 1.0, true));
        // Let go sideways it goes over to the way it points now.
        assert_eq!(
            p.axis(0, 0),
            [(B::LeftStickRight, 0.0), (B::LeftStickUp, 1.0)]
        );
        assert_eq!(p.axis(1, 0), [(B::LeftStickUp, 0.0)]);
    }

    #[test]
    fn letting_go_of_everything_releases_what_was_held_once() {
        let mut p = xbox(0x045e, 0x028e);
        p.key(0x130, true);
        p.axis(4, 32767);
        assert_eq!(p.release(), [(B::South, 0.0), (B::RightStickDown, 0.0)]);
        assert!(p.key(0x130, false).is_empty());
    }

    #[test]
    fn of_a_pad_and_steams_copy_only_the_copy_is_read() {
        // As found on the headset with no pad but the Frame's controllers.
        let frame_only = "[slot 0]\nname=Steam Frame Controllers\nVID=0x28de\nPID=0x11e0\n\
                          handle=0x0000000000eafaea\ntype=unknown\n";
        let copied = format!("{frame_only}\n[slot 1]\nname=DualSense\nVID=0x054c\nPID=0x0ce6\n");
        let copy = xbox(0x28de, 0x11ff).info;
        let dualsense = PadInfo {
            vendor: 0x054c,
            product: 0x0ce6,
            ..Default::default()
        };
        let (zero, one) = ("Microsoft X-Box 360 pad 0", "Microsoft X-Box 360 pad 1");

        for text in ["", frame_only] {
            let none = SteamCopies::parse(text);
            assert!(none.reads(&dualsense, "DualSense"));
            assert!(!none.reads(&copy, zero), "the Frame's own controllers");
        }
        let one_copy = SteamCopies::parse(&copied);
        assert!(!one_copy.reads(&dualsense, "DualSense"));
        assert!(one_copy.reads(&copy, one));
        assert!(!one_copy.reads(&copy, zero));
        assert_eq!(one_copy.original(one), Some((0x054c, 0x0ce6)));
        assert!(one_copy.reads(&xbox(0x045e, 0x028e).info, "Xbox"));
    }

    #[test]
    fn keyboards_and_mice_are_not_gamepads() {
        let has = |list: &'static [usize]| move |b: usize| list.contains(&b);
        assert!(is_gamepad(has(&[0x130]), has(&[])));
        assert!(is_gamepad(has(&[0x120, 0x121]), has(&[0, 1])));
        assert!(!is_gamepad(has(&[0x120]), has(&[])));
        assert!(!is_gamepad(has(&[30, 0x110]), has(&[0, 1])));
    }
}
