//! Remappable controller bindings, saved in settings.json. Each hand's face
//! buttons, Menu/View, bumper and thumbstick press run a [`ButtonAction`],
//! and another with that hand's grip held; its thumbstick and grip +
//! thumbstick axes run an [`AxisAction`]. Pointing, the trigger, grip +
//! trigger drags, paging/scrolling menus and stepping sliders are fixed.

use serde::{Deserialize, Serialize};

pub const LEFT: usize = 0;
pub const RIGHT: usize = 1;

/// What a button press does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonAction {
    #[default]
    Nothing,
    /// What the trigger does, for as long as the button is held (see
    /// [`crate::input::controls::pull_triggers`]).
    Click,
    PlayPause,
    Back,
    Library,
    PreviousVideo,
    NextVideo,
    PreviousChapter,
    NextChapter,
    SeekBack,
    SeekForward,
    FrameBack,
    FrameForward,
    BackOneMinute,
    ForwardOneMinute,
    SpeedDown,
    SpeedUp,
    Mute,
    Subtitles,
    NextAudio,
    TracksPanel,
    Bookmark,
    AddStar,
    ResetPicture,
    ShowHideControls,
    AdjustPanel,
    Passthrough,
    ScreenFollowsYou,
    Recenter,
    NextPreset,
}

impl ButtonAction {
    pub const ALL: [ButtonAction; 30] = [
        ButtonAction::Click,
        ButtonAction::PlayPause,
        ButtonAction::Back,
        ButtonAction::Library,
        ButtonAction::PreviousVideo,
        ButtonAction::NextVideo,
        ButtonAction::PreviousChapter,
        ButtonAction::NextChapter,
        ButtonAction::SeekBack,
        ButtonAction::SeekForward,
        ButtonAction::FrameBack,
        ButtonAction::FrameForward,
        ButtonAction::BackOneMinute,
        ButtonAction::ForwardOneMinute,
        ButtonAction::SpeedDown,
        ButtonAction::SpeedUp,
        ButtonAction::Mute,
        ButtonAction::Subtitles,
        ButtonAction::NextAudio,
        ButtonAction::TracksPanel,
        ButtonAction::Bookmark,
        ButtonAction::AddStar,
        ButtonAction::ResetPicture,
        ButtonAction::ShowHideControls,
        ButtonAction::AdjustPanel,
        ButtonAction::Passthrough,
        ButtonAction::ScreenFollowsYou,
        ButtonAction::Recenter,
        ButtonAction::NextPreset,
        ButtonAction::Nothing,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ButtonAction::Nothing => tr!("action-nothing"),
            ButtonAction::Click => tr!("action-click"),
            ButtonAction::PlayPause => tr!("action-play-pause"),
            ButtonAction::Back => tr!("action-back"),
            ButtonAction::Library => tr!("action-browse"),
            ButtonAction::PreviousVideo => tr!("action-previous-video"),
            ButtonAction::NextVideo => tr!("action-next-video"),
            ButtonAction::PreviousChapter => tr!("action-previous-chapter"),
            ButtonAction::NextChapter => tr!("action-next-chapter"),
            ButtonAction::SeekBack => tr!("action-seek-back"),
            ButtonAction::SeekForward => tr!("action-seek-forward"),
            ButtonAction::FrameBack => tr!("action-frame-back"),
            ButtonAction::FrameForward => tr!("action-frame-forward"),
            ButtonAction::BackOneMinute => tr!("action-back-minute"),
            ButtonAction::ForwardOneMinute => tr!("action-forward-minute"),
            ButtonAction::SpeedDown => tr!("action-speed-down"),
            ButtonAction::SpeedUp => tr!("action-speed-up"),
            ButtonAction::Mute => tr!("action-mute"),
            ButtonAction::Subtitles => tr!("action-subtitles"),
            ButtonAction::NextAudio => tr!("action-next-audio"),
            ButtonAction::TracksPanel => tr!("action-tracks-panel"),
            ButtonAction::Bookmark => tr!("action-bookmark"),
            ButtonAction::AddStar => tr!("action-add-star"),
            ButtonAction::ResetPicture => tr!("action-reset-picture"),
            ButtonAction::ShowHideControls => tr!("action-show-hide"),
            ButtonAction::AdjustPanel => tr!("action-adjust"),
            ButtonAction::Passthrough => tr!("action-room"),
            ButtonAction::ScreenFollowsYou => tr!("settings-follow"),
            ButtonAction::Recenter => tr!("action-recenter"),
            ButtonAction::NextPreset => tr!("action-next-preset"),
        }
    }

    /// A shorter label, for the controller picture.
    pub fn short_label(self) -> &'static str {
        match self {
            ButtonAction::PlayPause => tr!("action-short-play-pause"),
            ButtonAction::PreviousVideo => tr!("action-short-previous"),
            ButtonAction::NextVideo => tr!("action-short-next"),
            ButtonAction::PreviousChapter => tr!("action-short-previous-chapter"),
            ButtonAction::Subtitles => tr!("action-short-subtitles"),
            ButtonAction::NextAudio => tr!("action-short-next-audio"),
            ButtonAction::TracksPanel => tr!("action-short-tracks-panel"),
            ButtonAction::SpeedDown => tr!("action-short-speed-down"),
            ButtonAction::SpeedUp => tr!("action-short-speed-up"),
            ButtonAction::BackOneMinute => tr!("toast-minus-minute"),
            ButtonAction::ForwardOneMinute => tr!("toast-plus-minute"),
            ButtonAction::ResetPicture => tr!("action-short-reset"),
            ButtonAction::ShowHideControls => tr!("action-short-show-hide"),
            ButtonAction::AdjustPanel => tr!("action-short-adjust"),
            ButtonAction::Passthrough => tr!("action-short-room"),
            ButtonAction::ScreenFollowsYou => tr!("action-short-follow"),
            ButtonAction::NextPreset => tr!("action-short-next-preset"),
            other => other.label(),
        }
    }
}

/// What a thumbstick axis does. Right and up are the positive directions:
/// forward, louder, tilt up, turn right, zoom out, higher.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AxisAction {
    #[default]
    Nothing,
    Seek,
    Frames,
    Volume,
    Tilt,
    Turn,
    Zoom,
    Height,
}

impl AxisAction {
    pub const ALL: [AxisAction; 8] = [
        AxisAction::Seek,
        AxisAction::Frames,
        AxisAction::Volume,
        AxisAction::Tilt,
        AxisAction::Turn,
        AxisAction::Zoom,
        AxisAction::Height,
        AxisAction::Nothing,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AxisAction::Nothing => tr!("action-nothing"),
            AxisAction::Seek => tr!("action-seek"),
            AxisAction::Frames => tr!("action-frames"),
            AxisAction::Volume => tr!("settings-volume"),
            AxisAction::Tilt => tr!("action-tilt"),
            AxisAction::Turn => tr!("action-turn"),
            AxisAction::Zoom => tr!("adjust-zoom"),
            AxisAction::Height => tr!("action-height"),
        }
    }

    /// A shorter label, for the controller picture.
    pub fn short_label(self) -> &'static str {
        match self {
            AxisAction::Frames => tr!("action-short-frames"),
            AxisAction::Tilt => tr!("action-short-tilt"),
            AxisAction::Turn => tr!("action-short-turn"),
            AxisAction::Height => tr!("settings-height"),
            other => other.label(),
        }
    }
}

/// A remappable button, by position (see `fp_xr::Hand`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    South,
    East,
    West,
    North,
    Menu,
    Shoulder,
    StickClick,
}

impl Button {
    pub const ALL: [Button; 7] = [
        Button::South,
        Button::East,
        Button::West,
        Button::North,
        Button::Menu,
        Button::Shoulder,
        Button::StickClick,
    ];

    /// The button's name on the Frame controller of `hand`.
    pub fn label(self, hand: usize) -> &'static str {
        match (self, hand == RIGHT) {
            (Button::South, true) => "A",
            (Button::East, true) => "B",
            (Button::West, true) => "X",
            (Button::North, true) => "Y",
            (Button::Menu, true) => "Menu",
            (Button::South, false) => tr!("button-dpad-down"),
            (Button::East, false) => tr!("button-dpad-right"),
            (Button::West, false) => tr!("button-dpad-left"),
            (Button::North, false) => tr!("button-dpad-up"),
            (Button::Menu, false) => "View",
            (Button::Shoulder, _) => tr!("button-bumper"),
            (Button::StickClick, _) => tr!("button-stick-press"),
        }
    }

    pub fn pressed(self, h: &fp_xr::Hand) -> bool {
        match self {
            Button::South => h.south,
            Button::East => h.east,
            Button::West => h.west,
            Button::North => h.north,
            Button::Menu => h.menu,
            Button::Shoulder => h.shoulder,
            Button::StickClick => h.stick_click,
        }
    }

    /// As if it weren't pressed.
    pub fn let_go(self, h: &mut fp_xr::Hand) {
        *match self {
            Button::South => &mut h.south,
            Button::East => &mut h.east,
            Button::West => &mut h.west,
            Button::North => &mut h.north,
            Button::Menu => &mut h.menu,
            Button::Shoulder => &mut h.shoulder,
            Button::StickClick => &mut h.stick_click,
        } = false;
    }
}

/// A remappable thumbstick axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    StickX,
    StickY,
    GripX,
    GripY,
}

impl Axis {
    pub fn index(self) -> usize {
        self as usize
    }
}

/// One controller's bindings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandBindings {
    pub south: ButtonAction,
    pub east: ButtonAction,
    pub west: ButtonAction,
    pub north: ButtonAction,
    pub menu: ButtonAction,
    pub shoulder: ButtonAction,
    pub stick_click: ButtonAction,
    pub stick_x: AxisAction,
    pub stick_y: AxisAction,
    pub grip_x: AxisAction,
    pub grip_y: AxisAction,
    pub grip: GripButtons,
}

/// What the buttons do pressed with their controller's grip held. Nothing
/// does what the button does alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GripButtons {
    pub south: ButtonAction,
    pub east: ButtonAction,
    pub west: ButtonAction,
    pub north: ButtonAction,
    pub menu: ButtonAction,
    pub shoulder: ButtonAction,
    pub stick_click: ButtonAction,
}

impl GripButtons {
    pub fn button(&self, b: Button) -> ButtonAction {
        match b {
            Button::South => self.south,
            Button::East => self.east,
            Button::West => self.west,
            Button::North => self.north,
            Button::Menu => self.menu,
            Button::Shoulder => self.shoulder,
            Button::StickClick => self.stick_click,
        }
    }

    pub fn button_mut(&mut self, b: Button) -> &mut ButtonAction {
        match b {
            Button::South => &mut self.south,
            Button::East => &mut self.east,
            Button::West => &mut self.west,
            Button::North => &mut self.north,
            Button::Menu => &mut self.menu,
            Button::Shoulder => &mut self.shoulder,
            Button::StickClick => &mut self.stick_click,
        }
    }
}

impl HandBindings {
    /// What `b` does pressed now: its grip action with the grip held, or
    /// its own when it has none.
    pub fn action(&self, b: Button, gripping: bool) -> ButtonAction {
        match self.grip.button(b) {
            a if gripping && a != ButtonAction::Nothing => a,
            _ => self.button(b),
        }
    }

    pub fn button(&self, b: Button) -> ButtonAction {
        match b {
            Button::South => self.south,
            Button::East => self.east,
            Button::West => self.west,
            Button::North => self.north,
            Button::Menu => self.menu,
            Button::Shoulder => self.shoulder,
            Button::StickClick => self.stick_click,
        }
    }

    pub fn button_mut(&mut self, b: Button) -> &mut ButtonAction {
        match b {
            Button::South => &mut self.south,
            Button::East => &mut self.east,
            Button::West => &mut self.west,
            Button::North => &mut self.north,
            Button::Menu => &mut self.menu,
            Button::Shoulder => &mut self.shoulder,
            Button::StickClick => &mut self.stick_click,
        }
    }

    pub fn axis(&self, a: Axis) -> AxisAction {
        match a {
            Axis::StickX => self.stick_x,
            Axis::StickY => self.stick_y,
            Axis::GripX => self.grip_x,
            Axis::GripY => self.grip_y,
        }
    }

    pub fn axis_mut(&mut self, a: Axis) -> &mut AxisAction {
        match a {
            Axis::StickX => &mut self.stick_x,
            Axis::StickY => &mut self.stick_y,
            Axis::GripX => &mut self.grip_x,
            Axis::GripY => &mut self.grip_y,
        }
    }
}

/// Both controllers. The default: the right hand runs playback, the left
/// the picture, with play/pause and seeking under either thumb; the right
/// grip makes X/Y chapters, A a bookmark, the thumbstick press subtitles and
/// its left / right single frames, and the left grip makes D-pad left (the
/// adjust panel) the next preset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bindings {
    pub left: HandBindings,
    pub right: HandBindings,
}

impl Serialize for Bindings {
    /// A version from before frames could be stepped drops every setting
    /// over an action it can't read, so the default that steps them is saved
    /// as the Nothing it replaced. `steps_frames` tells it from a Nothing
    /// that was chosen.
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut right = self.right.clone();
        let steps_frames = right.grip_x == AxisAction::Frames;
        if steps_frames {
            right.grip_x = AxisAction::Nothing;
        }
        let mut b = s.serialize_struct("Bindings", 3)?;
        b.serialize_field("left", &self.left)?;
        b.serialize_field("right", &right)?;
        b.serialize_field("steps_frames", &steps_frames)?;
        b.end()
    }
}

impl<'de> Deserialize<'de> for Bindings {
    /// What is saved over the defaults: a binding missing from the file
    /// (one added in a later version) comes with its default, the ones
    /// there stay as they were set.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let saved = serde_json::Value::deserialize(d)?;
        let defaults = Bindings::default();
        let hand = |name: &str, default: &HandBindings| {
            let mut v = serde_json::to_value(default).map_err(D::Error::custom)?;
            if let Some(s) = saved.get(name) {
                overlay(&mut v, s.clone());
            }
            serde_json::from_value(v).map_err(D::Error::custom)
        };
        let mut b = Bindings {
            left: hand("left", &defaults.left)?,
            right: hand("right", &defaults.right)?,
        };
        // Not there in a file from before frames could be stepped.
        let chosen = saved.get("steps_frames") == Some(&serde_json::Value::Bool(false));
        if b.right.grip_x == AxisAction::Nothing && !chosen {
            b.right.grip_x = AxisAction::Frames;
        }
        Ok(b)
    }
}

/// `saved` over `base`: objects key by key, anything else replaced.
fn overlay(base: &mut serde_json::Value, saved: serde_json::Value) {
    match (base, saved) {
        (serde_json::Value::Object(b), serde_json::Value::Object(s)) => {
            for (k, v) in s {
                match b.get_mut(&k) {
                    Some(slot) => overlay(slot, v),
                    None => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (b, s) => *b = s,
    }
}

impl Default for Bindings {
    fn default() -> Self {
        use AxisAction as X;
        use ButtonAction as B;
        Bindings {
            left: HandBindings {
                south: B::PlayPause,
                east: B::Passthrough,
                west: B::AdjustPanel,
                north: B::ShowHideControls,
                menu: B::Recenter,
                shoulder: B::BackOneMinute,
                stick_click: B::ResetPicture,
                stick_x: X::Seek,
                stick_y: X::Tilt,
                grip_x: X::Turn,
                grip_y: X::Zoom,
                grip: GripButtons {
                    west: B::NextPreset,
                    ..GripButtons::default()
                },
            },
            right: HandBindings {
                south: B::PlayPause,
                east: B::Back,
                west: B::PreviousVideo,
                north: B::NextVideo,
                menu: B::Library,
                shoulder: B::ForwardOneMinute,
                stick_click: B::Mute,
                stick_x: X::Seek,
                stick_y: X::Volume,
                grip_x: X::Frames,
                grip_y: X::Height,
                grip: GripButtons {
                    south: B::Bookmark,
                    west: B::PreviousChapter,
                    north: B::NextChapter,
                    stick_click: B::Subtitles,
                    ..GripButtons::default()
                },
            },
        }
    }
}

impl Bindings {
    /// Every button and thumbstick does nothing.
    pub fn none() -> Self {
        Self {
            left: HandBindings::default(),
            right: HandBindings::default(),
        }
    }

    pub fn hand(&self, i: usize) -> &HandBindings {
        if i == LEFT { &self.left } else { &self.right }
    }

    pub fn hand_mut(&mut self, i: usize) -> &mut HandBindings {
        if i == LEFT {
            &mut self.left
        } else {
            &mut self.right
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_and_partial_bindings_read_back() {
        let b = Bindings::default();
        let json = serde_json::to_string(&b).unwrap();
        assert!(json.contains("\"south\":\"play_pause\""), "{json}");
        assert_eq!(serde_json::from_str::<Bindings>(&json).unwrap(), b);
        // A file from before a binding (or a hand) existed: what it has
        // stays, what it lacks comes with its default.
        let partial: Bindings =
            serde_json::from_str(r#"{"right":{"south":"next_video","grip":{"north":"nothing"}}}"#)
                .unwrap();
        assert_eq!(partial.right.south, ButtonAction::NextVideo);
        assert_eq!(partial.right.east, ButtonAction::Back);
        let grip = &partial.right.grip;
        assert_eq!(grip.north, ButtonAction::Nothing, "set to Same as press");
        assert_eq!(grip.west, ButtonAction::PreviousChapter);
        assert_eq!(partial.left, Bindings::default().left);
        assert!(json.contains("\"grip\":{"), "{json}");
    }

    #[test]
    fn stepping_frames_takes_the_grip_direction_that_was_free() {
        // Saved before frames could be stepped.
        let before = r#"{"right":{"grip_x":"nothing"}}"#;
        let b: Bindings = serde_json::from_str(before).unwrap();
        assert_eq!(b.right.grip_x, AxisAction::Frames);
        let before = r#"{"right":{"grip_x":"zoom"}}"#;
        let b: Bindings = serde_json::from_str(before).unwrap();
        assert_eq!(b.right.grip_x, AxisAction::Zoom);
        // Set to Nothing since, it stays.
        let mut b = Bindings::default();
        b.right.grip_x = AxisAction::Nothing;
        let json = serde_json::to_string(&b).unwrap();
        assert_eq!(serde_json::from_str::<Bindings>(&json).unwrap(), b);
        // An older version can read what is saved.
        let json = serde_json::to_string(&Bindings::default()).unwrap();
        assert!(!json.contains("\"frames\""), "{json}");
    }

    #[test]
    fn every_action_and_input_has_a_label() {
        for a in ButtonAction::ALL {
            assert!(!a.label().is_empty());
        }
        for a in AxisAction::ALL {
            assert!(!a.label().is_empty());
        }
        for b in Button::ALL {
            assert_ne!(b.label(LEFT), "");
            assert_ne!(b.label(RIGHT), "");
        }
        assert_eq!(Button::South.label(RIGHT), "A");
        assert_eq!(Button::South.label(LEFT), "D-pad down");
    }
}
