//! VR controllers other than the Frame's: their buttons, listed with a
//! keyboard's and a gamepad's under Settings › Input devices, and what is
//! pressed on them. Pointing, the trigger, moving things by the grip and the
//! thumbstick on menus stay with [`crate::input::controls`].

use crate::input::bindings::{Button, LEFT, RIGHT};
use crate::input::controls::GRIP;
use crate::input::evdev::KmEvent;
use crate::input::gamepad::{STICK_PRESS, STICK_RELEASE, StickPush};
use crate::input::km_bindings::{KeyAction, KeyboardMouseSettings};
use fp_xr::{Controllers, Hand};
use serde::{Deserialize, Serialize};

/// A controller's button by its name on Touch, or a way a thumbstick is
/// pushed. Index and Vive have some of them under other names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandButton {
    A,
    B,
    X,
    Y,
    Menu,
    LeftStick,
    RightStick,
    LeftStickUp,
    LeftStickDown,
    LeftStickLeft,
    LeftStickRight,
    RightStickUp,
    RightStickDown,
    RightStickLeft,
    RightStickRight,
}

/// Where a [`HandButton`] is on a controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Button(Button),
    Push(StickPush),
}

/// The controllers' name as shown.
pub fn name(controllers: Controllers) -> &'static str {
    match controllers {
        Controllers::Frame => "Steam Frame",
        Controllers::Touch => "Touch",
        Controllers::Index => "Index",
        Controllers::Vive => "Vive",
    }
}

impl HandButton {
    pub const ALL: [Self; 15] = [
        Self::A,
        Self::B,
        Self::X,
        Self::Y,
        Self::Menu,
        Self::LeftStick,
        Self::RightStick,
        Self::LeftStickUp,
        Self::LeftStickDown,
        Self::LeftStickLeft,
        Self::LeftStickRight,
        Self::RightStickUp,
        Self::RightStickDown,
        Self::RightStickLeft,
        Self::RightStickRight,
    ];

    fn place(self, controllers: Controllers) -> Option<(usize, Place)> {
        use Place::Push;
        use StickPush::{Sideways, UpDown};
        let button = |hand, b| Some((hand, Place::Button(b)));
        let vive = controllers == Controllers::Vive;
        match self {
            // A wand has one button, over its pad.
            Self::A if vive => button(LEFT, Button::Menu),
            Self::B if vive => button(RIGHT, Button::Menu),
            Self::X | Self::Y if vive => None,
            Self::A => button(RIGHT, Button::South),
            Self::B => button(RIGHT, Button::East),
            Self::X => button(LEFT, Button::South),
            Self::Y => button(LEFT, Button::North),
            Self::Menu if controllers == Controllers::Touch => button(LEFT, Button::Menu),
            Self::Menu => None,
            Self::LeftStick => button(LEFT, Button::StickClick),
            Self::RightStick => button(RIGHT, Button::StickClick),
            Self::LeftStickUp => Some((LEFT, Push(UpDown(1)))),
            Self::LeftStickDown => Some((LEFT, Push(UpDown(-1)))),
            Self::LeftStickLeft => Some((LEFT, Push(Sideways(-1)))),
            Self::LeftStickRight => Some((LEFT, Push(Sideways(1)))),
            Self::RightStickUp => Some((RIGHT, Push(UpDown(1)))),
            Self::RightStickDown => Some((RIGHT, Push(UpDown(-1)))),
            Self::RightStickLeft => Some((RIGHT, Push(Sideways(-1)))),
            Self::RightStickRight => Some((RIGHT, Push(Sideways(1)))),
        }
    }

    /// Whether `controllers` have it.
    pub fn is_on(self, controllers: Controllers) -> bool {
        self.place(controllers).is_some()
    }

    /// The button it is on `controllers`, and its hand.
    pub fn button(self, controllers: Controllers) -> Option<(usize, Button)> {
        match self.place(controllers)? {
            (hand, Place::Button(b)) => Some((hand, b)),
            (_, Place::Push(_)) => None,
        }
    }

    /// Which way a thumbstick this is pushes.
    pub fn stick(self) -> Option<StickPush> {
        match self.place(Controllers::Touch)?.1 {
            Place::Push(way) => Some(way),
            Place::Button(_) => None,
        }
    }

    /// Its hand, for a push of a thumbstick.
    pub fn stick_hand(self) -> Option<usize> {
        self.stick()?;
        self.place(Controllers::Touch).map(|(hand, _)| hand)
    }

    /// Its name on `controllers`.
    pub fn label(self, controllers: Controllers) -> String {
        let pad = controllers == Controllers::Vive;
        let button = match (controllers, self) {
            (Controllers::Index, Self::X) | (_, Self::A) => "A",
            (Controllers::Index, Self::Y) | (_, Self::B) => "B",
            (_, Self::X) => "X",
            (_, Self::Y) => "Y",
            _ => "Menu",
        };
        match (self.place(controllers), self) {
            (_, Self::LeftStick) if pad => tr!("hand-left-pad-press").to_string(),
            (_, Self::RightStick) if pad => tr!("hand-right-pad-press").to_string(),
            (_, Self::LeftStick) => tr!("hand-left-stick-press").to_string(),
            (_, Self::RightStick) => tr!("hand-right-stick-press").to_string(),
            (Some((hand, Place::Push(way))), _) => {
                let stick = match (pad, hand == RIGHT) {
                    (false, false) => tr!("pad-left-stick"),
                    (false, true) => tr!("pad-right-stick"),
                    (true, false) => tr!("hand-left-pad"),
                    (true, true) => tr!("hand-right-pad"),
                };
                let arrow = match way {
                    StickPush::UpDown(1..) => "↑",
                    StickPush::UpDown(_) => "↓",
                    StickPush::Sideways(1..) => "→",
                    StickPush::Sideways(_) => "←",
                };
                format!("{stick} {arrow}")
            }
            (Some((hand, _)), _) if pad => if hand == RIGHT {
                tr!("hand-right-menu")
            } else {
                tr!("hand-left-menu")
            }
            .to_string(),
            // Touch has each name once.
            (Some((hand, _)), _) if controllers != Controllers::Touch => {
                if hand == RIGHT {
                    tr!("hand-right-button", button = button)
                } else {
                    tr!("hand-left-button", button = button)
                }
            }
            _ => button.to_string(),
        }
    }
}

/// A controller's button pressed, a thumbstick pushed, or either let go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandChange {
    pub button: HandButton,
    /// Its controller's grip was held as it was pressed.
    pub grip: bool,
    /// As [`crate::input::gamepad::PadChange`]'s.
    pub push: f32,
    pub held: bool,
}

/// What is pressed on the controllers.
#[derive(Default)]
pub struct HandButtons {
    down: Vec<HandChange>,
    /// Hands whose grip and thumbstick answered the page asking for a
    /// button: until let go they do nothing else.
    spent: [bool; 2],
}

impl HandButtons {
    /// What changed since the last call.
    pub fn changes(&mut self, hands: &[Hand; 2], controllers: Controllers) -> Vec<KmEvent> {
        let mut out = Vec::new();
        for button in HandButton::ALL {
            let at = self.down.iter().position(|d| d.button == button);
            let push = button.place(controllers).map_or(0.0, |(hand, place)| {
                let h = &hands[hand];
                let (along, across) = match place {
                    Place::Button(b) => return f32::from(b.pressed(h)),
                    Place::Push(StickPush::Sideways(way)) => (h.stick.x * way as f32, h.stick.y),
                    Place::Push(StickPush::UpDown(way)) => (h.stick.y * way as f32, h.stick.x),
                };
                let pushed = match at {
                    Some(_) => along > STICK_RELEASE,
                    None => along > STICK_PRESS && along > across.abs(),
                };
                if pushed { along.min(1.0) } else { 0.0 }
            });
            match at {
                None if push > 0.0 => {
                    let hand = button.place(controllers).map_or(LEFT, |(hand, _)| hand);
                    let change = HandChange {
                        button,
                        grip: GRIP.begins(hands[hand].squeeze),
                        push,
                        held: false,
                    };
                    self.down.push(change);
                    out.push(KmEvent::Hand(change));
                }
                Some(i) if push == 0.0 => {
                    let change = self.down.swap_remove(i);
                    out.push(KmEvent::Hand(HandChange {
                        push: 0.0,
                        held: false,
                        ..change
                    }));
                }
                Some(i) if push != self.down[i].push => {
                    self.down[i].push = push;
                    self.down[i].held = true;
                    out.push(KmEvent::Hand(self.down[i]));
                }
                _ => {}
            }
        }
        out
    }

    /// While a page asks for a button (`asked`), and until let go after it,
    /// a grip and a thumbstick only answer it: they don't move the page.
    pub fn keep_from_page(&mut self, hands: &mut [Hand; 2], asked: bool) {
        for (h, spent) in hands.iter_mut().zip(&mut self.spent) {
            let used = GRIP.lasts(h.squeeze) || h.stick.abs().max_element() > STICK_RELEASE;
            *spent = used && (asked || *spent);
            if *spent {
                h.squeeze = 0.0;
                h.stick = glam::Vec2::ZERO;
            }
        }
    }

    /// Pulls the trigger of each hand holding what is set to click, so it
    /// clicks, drags and tilts as the trigger does.
    pub fn pull_triggers(
        &self,
        hands: &mut [Hand; 2],
        settings: &KeyboardMouseSettings,
        controllers: Controllers,
    ) {
        for d in &self.down {
            if settings.does(d.bind()) == Some(KeyAction::Click)
                && let Some((hand, _)) = d.button.place(controllers)
            {
                hands[hand].trigger = 1.0;
            }
        }
    }
}

impl HandChange {
    pub fn bind(&self) -> crate::input::km_bindings::InputBind {
        crate::input::km_bindings::InputBind::Hand {
            button: self.button,
            grip: self.grip,
        }
    }

    /// The hand whose thumbstick this pushes.
    pub fn stick_hand(&self) -> Option<usize> {
        self.button.stick_hand()
    }
}

/// Whether pushing hand `hand`'s thumbstick sideways with its grip held steps
/// single frames.
pub fn grip_steps_frames(settings: &KeyboardMouseSettings, hand: usize) -> bool {
    let sideways = if hand == RIGHT {
        [HandButton::RightStickLeft, HandButton::RightStickRight]
    } else {
        [HandButton::LeftStickLeft, HandButton::LeftStickRight]
    };
    sideways.into_iter().any(|button| {
        let bind = crate::input::km_bindings::InputBind::Hand { button, grip: true };
        settings.does(bind).is_some_and(steps_frame)
    })
}

pub fn steps_frame(action: KeyAction) -> bool {
    matches!(action, KeyAction::FrameBack | KeyAction::FrameForward)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::controls::Cmd;
    use crate::input::km_bindings::InputBind;
    use crate::input::mouse::{KmCmd, KmControls};
    use glam::Vec2;

    fn pressed(events: &[KmEvent]) -> Vec<InputBind> {
        events.iter().filter_map(KmEvent::pressed).collect()
    }

    #[test]
    fn a_vive_menu_button_is_one_button() {
        let mut buttons = HandButtons::default();
        let mut hands = [Hand::default(); 2];
        hands[RIGHT].menu = true;
        let events = buttons.changes(&hands, Controllers::Vive);
        let km = KeyboardMouseSettings::default();
        let does: Vec<_> = pressed(&events).into_iter().map(|b| km.does(b)).collect();
        assert_eq!(does, [Some(KeyAction::Back)]);
        assert!(buttons.changes(&hands, Controllers::Vive).is_empty());
    }

    #[test]
    fn every_kind_presses_and_names_each_of_its_buttons_apart() {
        for kind in [Controllers::Touch, Controllers::Index, Controllers::Vive] {
            let mut names = std::collections::BTreeSet::new();
            let mut on = 0;
            for button in HandButton::ALL.into_iter().filter(|b| b.is_on(kind)) {
                on += 1;
                names.insert(button.label(kind));
            }
            assert_eq!(names.len(), on, "{kind:?}: {names:?}");
        }
        assert_eq!(HandButton::A.label(Controllers::Touch), "A");
        assert_eq!(HandButton::X.label(Controllers::Index), "Left A");
        assert_eq!(HandButton::B.label(Controllers::Vive), "Right menu");
        assert_eq!(
            HandButton::RightStickUp.label(Controllers::Vive),
            "Right pad ↑"
        );
    }

    #[test]
    fn a_grip_belongs_to_the_buttons_own_controller() {
        let km = KeyboardMouseSettings::default();
        let mut hands = [Hand::default(); 2];
        hands[LEFT].squeeze = 1.0;
        hands[LEFT].south = true;
        hands[RIGHT].south = true;
        let events = HandButtons::default().changes(&hands, Controllers::Touch);
        let does: Vec<_> = pressed(&events).into_iter().map(|b| km.does(b)).collect();
        // A alone, X with its grip.
        let want = [KeyAction::PlayPause, KeyAction::PreviousChapter].map(Some);
        assert_eq!(does, want);
    }

    #[test]
    fn a_thumbstick_is_pushed_one_way_until_let_go() {
        let mut buttons = HandButtons::default();
        let mut hands = [Hand::default(); 2];
        let mut push = |x, y| {
            hands[RIGHT].stick = Vec2::new(x, y);
            buttons.changes(&hands, Controllers::Index)
        };
        assert!(push(0.5, 0.1).is_empty(), "not far enough");
        let right = InputBind::Hand {
            button: HandButton::RightStickRight,
            grip: false,
        };
        assert_eq!(pressed(&push(0.9, 0.7)), [right]);
        assert!(pressed(&push(1.0, 0.0)).is_empty(), "held further");
        let let_go = push(0.1, 0.0);
        assert!(matches!(let_go[..], [KmEvent::Hand(c)] if c.push == 0.0));
    }

    /// Index controllers and what their buttons do, a tenth of a second a
    /// frame.
    #[derive(Default)]
    struct Held {
        buttons: HandButtons,
        does: KmControls,
        hands: [Hand; 2],
        menus: [bool; 2],
        drags: Option<usize>,
    }

    impl Held {
        fn frame(&mut self) -> Vec<Cmd> {
            let km = KeyboardMouseSettings::default();
            let changes = self.buttons.changes(&self.hands, Controllers::Index);
            let (menus, drags) = (self.menus, self.drags);
            let cmds = self
                .does
                .update_hands(&changes, &km, true, menus, drags, 0.1);
            let control = |c| match c {
                KmCmd::Control(c) => c,
                KmCmd::Scroll(_) => panic!("the pointer scrolls"),
            };
            cmds.into_iter().map(control).collect()
        }

        /// Pushes the right thumbstick.
        fn push(&mut self, x: f32, y: f32) -> Vec<Cmd> {
            self.hands[RIGHT].stick = Vec2::new(x, y);
            self.frame()
        }
    }

    #[test]
    fn a_thumbstick_on_a_menu_is_the_menus() {
        let mut held = Held {
            menus: [false, true],
            ..Held::default()
        };
        assert!(held.push(1.0, 0.0).is_empty());
        assert_eq!(held.does.busy_hands(), [false; 2]);
        held.push(0.0, 0.0);

        // Pointed at one while it changes the volume, it stops.
        held.menus = [false; 2];
        assert!(matches!(held.push(0.0, 1.0)[..], [Cmd::Volume(_)]));
        assert_eq!(held.does.busy_hands(), [false, true]);
        held.menus = [true, false];
        assert!(!held.frame().is_empty(), "the other hand's menu");
        held.menus = [false, true];
        assert!(held.frame().is_empty());
        held.push(0.0, 0.0);

        // Along the seek bar it goes on over the controls that brings up.
        held.menus = [false; 2];
        held.push(1.0, 0.0);
        while held.frame().is_empty() {}
        held.menus = [false, true];
        assert_eq!(held.frame(), [Cmd::Scrub(1.0)]);
        held.push(0.0, 0.0);
        held.frame();
        assert_eq!(held.does.busy_hands(), [false; 2]);
    }

    #[test]
    fn a_hand_moving_the_picture_only_steps_frames_with_its_thumbstick() {
        let mut held = Held {
            drags: Some(RIGHT),
            ..Held::default()
        };
        held.hands[RIGHT].squeeze = 1.0;
        assert_eq!(held.push(1.0, 0.0), [Cmd::Frame(1)]);
        assert_eq!(held.does.busy_hands(), [false, true]);
        held.push(0.0, 0.0);
        assert!(held.push(0.0, 1.0).is_empty(), "left to push it away");
        assert_eq!(held.does.busy_hands(), [false; 2]);

        let km = KeyboardMouseSettings::default();
        assert!(grip_steps_frames(&km, RIGHT));
        assert!(!grip_steps_frames(&km, LEFT));
    }

    #[test]
    fn a_grip_that_answered_the_page_moves_nothing_until_let_go() {
        let mut buttons = HandButtons::default();
        let squeeze = |buttons: &mut HandButtons, squeeze, asked| {
            let mut hands = [Hand::default(); 2];
            hands[RIGHT].squeeze = squeeze;
            buttons.keep_from_page(&mut hands, asked);
            hands[RIGHT].squeeze
        };
        assert_eq!(squeeze(&mut buttons, 1.0, true), 0.0);
        assert_eq!(squeeze(&mut buttons, 1.0, false), 0.0, "still held");
        assert_eq!(squeeze(&mut buttons, 0.0, false), 0.0);
        assert_eq!(squeeze(&mut buttons, 1.0, false), 1.0, "squeezed again");
    }
}
