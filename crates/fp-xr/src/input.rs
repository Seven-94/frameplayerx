//! Controller input as actions, bound per interaction profile.
//!
//! Every candidate binding is offered to the runtime on its own and only the
//! accepted ones are suggested together, so a path a runtime does not know
//! costs nothing. The Steam Frame profile comes first; Touch (what SteamVR
//! presents the Frame controllers as without the Frame extension, and most
//! other makers'), Index and Vive controllers, the simple controller and hand
//! interaction are bound the same way.
//! Eye gaze, where the runtime has `XR_EXT_eye_gaze_interaction`, is one
//! more pose action.

use crate::{Result, XrContextExt};
use glam::{Quat, Vec2, Vec3};
use openxr as xr;

/// Whose VR controllers are in use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Controllers {
    #[default]
    Frame,
    /// Meta's, and those SteamVR presents as them: Pico's, PlayStation VR2's
    /// and others with two buttons on each hand.
    Touch,
    Index,
    /// The Vive's wands.
    Vive,
}

/// What SteamVR 2.19 calls a Steam Frame on a PC.
const FRAME_SYSTEM: &str = "SteamVR/OpenXR : cv";

/// Whether the headset is a Steam Frame: as its controllers say, else, before
/// any are held or with hands only, as the system's name does.
pub fn is_a_frame(controllers: Option<Controllers>, system_name: &str) -> bool {
    match controllers {
        Some(c) => c == Controllers::Frame,
        None => system_name == FRAME_SYSTEM,
    }
}

/// State of one hand for this frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hand {
    pub active: bool,
    /// Pointing ray origin and orientation (-Z forward), in the play space.
    pub aim: Option<(Vec3, Quat)>,
    pub trigger: f32,
    pub squeeze: f32,
    pub stick: Vec2,
    /// Thumbstick pressed in.
    pub stick_click: bool,
    /// The four face buttons by position. On the Frame's right controller
    /// south is A, north Y, west X and east B; on the left they are the
    /// D-pad's down, up, left and right. Touch has two per hand: A or X is
    /// south, B east (right) and Y north (left). Index's A and B are in the
    /// same places as Touch's on each hand.
    pub south: bool,
    pub north: bool,
    pub west: bool,
    pub east: bool,
    /// Menu (right) or View (left); Touch's Menu is on the left.
    pub menu: bool,
    /// The bumper above the grip.
    pub shoulder: bool,
    /// Followed by hand tracking rather than a held controller, where the
    /// runtime says which (`XR_EXT_hand_tracking_data_source`).
    pub tracked: bool,
}

#[derive(Clone, Debug, Default)]
pub struct InputState {
    /// Left, right.
    pub hands: [Hand; 2],
    /// Where the eyes look: origin and orientation (-Z forward) in the play
    /// space, while eye tracking is on.
    pub gaze: Option<(Vec3, Quat)>,
    /// Whether the runtime tracked [`InputState::gaze`]'s direction this
    /// frame, rather than estimating it.
    pub gaze_tracked: bool,
    /// The controllers last held, once any were.
    pub controllers: Option<Controllers>,
}

/// An interaction profile the runtime accepted bindings for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundProfile {
    /// OpenXR path, e.g. `/interaction_profiles/khr/simple_controller`.
    pub path: &'static str,
    /// Short name for people, e.g. "Simple controller".
    pub name: &'static str,
    pub bindings: usize,
}

pub(crate) struct Actions {
    pub set: xr::ActionSet,
    aim: xr::Action<xr::Posef>,
    trigger: xr::Action<f32>,
    squeeze: xr::Action<f32>,
    stick: xr::Action<xr::Vector2f>,
    stick_click: xr::Action<bool>,
    south: xr::Action<bool>,
    north: xr::Action<bool>,
    west: xr::Action<bool>,
    east: xr::Action<bool>,
    menu: xr::Action<bool>,
    shoulder: xr::Action<bool>,
    haptic: xr::Action<xr::Haptic>,
    pub hands: [xr::Path; 2],
    aim_spaces: Option<[xr::Space; 2]>,
    sources: Option<crate::hand_source::HandSources>,
    gaze: Option<xr::Action<xr::Posef>>,
    gaze_space: Option<xr::Space>,
    /// Whether eye tracking was on, for logging when that changes.
    gaze_on: std::cell::Cell<Option<bool>>,
    pub bound: Vec<BoundProfile>,
    /// The interaction profiles that say whose controllers are in use.
    known: Vec<(xr::Path, Controllers)>,
    controllers: Option<Controllers>,
    /// Where each hand's touchpad was pressed, while it is.
    pad_presses: std::cell::Cell<[Option<PadPress>; 2]>,
    /// `FRAMEPLAYERX_DEBUG_INPUT=1`: log each hand's input when it changes,
    /// and errors reading action states (normally ignored).
    debug: bool,
    last_logged: std::cell::RefCell<[String; 2]>,
}

#[derive(Clone, Copy)]
enum Kind {
    Aim,
    Trigger,
    Squeeze,
    Stick,
    StickClick,
    South,
    North,
    West,
    East,
    Menu,
    Shoulder,
    Haptic,
}

/// A candidate binding: component path under `/user/hand/<h>/`, action, and a
/// hand mask (1 left, 2 right, 3 both).
type Candidate = (&'static str, Kind, u8);

/// An interaction profile: path, display name, whose controllers it is, and
/// candidate bindings.
type Profile = (
    &'static str,
    &'static str,
    Option<Controllers>,
    &'static [Candidate],
);

const PROFILES: &[Profile] = &[
    (
        // Valve's published Frame profile (ValveSoftware/Unity,
        // SteamFrameControllerProfile.cs); needs
        // XR_VALVE_frame_controller_interaction, enabled in context.rs.
        "/interaction_profiles/valve/frame_controller_valve",
        "Steam Frame",
        Some(Controllers::Frame),
        &[
            ("input/aim/pose", Kind::Aim, 3),
            ("input/trigger/value", Kind::Trigger, 3),
            ("input/squeeze/value", Kind::Squeeze, 3),
            ("input/thumbstick", Kind::Stick, 3),
            ("input/thumbstick/click", Kind::StickClick, 3),
            // The right controller has A/B/X/Y (Y top, X left, B right,
            // A bottom); the left has a D-pad in the same places. Each is its
            // own button: what they do is up to the app.
            ("input/a/click", Kind::South, 2),
            ("input/y/click", Kind::North, 2),
            ("input/x/click", Kind::West, 2),
            ("input/b/click", Kind::East, 2),
            ("input/menu/click", Kind::Menu, 2),
            ("input/dpad_down/click", Kind::South, 1),
            ("input/dpad_up/click", Kind::North, 1),
            ("input/dpad_left/click", Kind::West, 1),
            ("input/dpad_right/click", Kind::East, 1),
            ("input/view/click", Kind::Menu, 1),
            ("input/shoulder/click", Kind::Shoulder, 3),
            ("output/haptic", Kind::Haptic, 3),
        ],
    ),
    (
        "/interaction_profiles/oculus/touch_controller",
        "Touch",
        Some(Controllers::Touch),
        &[
            ("input/aim/pose", Kind::Aim, 3),
            ("input/trigger/value", Kind::Trigger, 3),
            ("input/squeeze/value", Kind::Squeeze, 3),
            ("input/thumbstick", Kind::Stick, 3),
            ("input/thumbstick/click", Kind::StickClick, 3),
            ("input/a/click", Kind::South, 2),
            ("input/b/click", Kind::East, 2),
            ("input/x/click", Kind::South, 1),
            ("input/y/click", Kind::North, 1),
            ("input/menu/click", Kind::Menu, 1),
            ("output/haptic", Kind::Haptic, 3),
        ],
    ),
    (
        "/interaction_profiles/valve/index_controller",
        "Index",
        Some(Controllers::Index),
        &[
            ("input/aim/pose", Kind::Aim, 3),
            ("input/trigger/value", Kind::Trigger, 3),
            // Its value is how far the hand closes round the controller, so
            // holding it is a full grip: only the force is a squeeze.
            ("input/squeeze/force", Kind::Squeeze, 3),
            ("input/thumbstick", Kind::Stick, 3),
            ("input/thumbstick/click", Kind::StickClick, 3),
            ("input/a/click", Kind::South, 3),
            ("input/b/click", Kind::East, 2),
            ("input/b/click", Kind::North, 1),
            ("output/haptic", Kind::Haptic, 3),
        ],
    ),
    (
        "/interaction_profiles/htc/vive_controller",
        "Vive",
        Some(Controllers::Vive),
        &[
            ("input/aim/pose", Kind::Aim, 3),
            ("input/trigger/value", Kind::Trigger, 3),
            ("input/squeeze/click", Kind::Squeeze, 3),
            // Made a thumbstick by `pad_as_stick`.
            ("input/trackpad", Kind::Stick, 3),
            ("input/trackpad/click", Kind::StickClick, 3),
            ("input/menu/click", Kind::Menu, 3),
            ("output/haptic", Kind::Haptic, 3),
        ],
    ),
    (
        "/interaction_profiles/khr/simple_controller",
        "Simple controller",
        None,
        &[
            ("input/aim/pose", Kind::Aim, 3),
            ("input/select/click", Kind::Trigger, 3),
            ("input/menu/click", Kind::Menu, 3),
            ("output/haptic", Kind::Haptic, 3),
        ],
    ),
    (
        "/interaction_profiles/ext/hand_interaction_ext",
        "Hand tracking",
        None,
        &[
            ("input/aim/pose", Kind::Aim, 3),
            ("input/pinch_ext/value", Kind::Trigger, 3),
            ("input/grasp_ext/value", Kind::Squeeze, 3),
        ],
    ),
];

/// The eye gaze profile and its one pose (`XR_EXT_eye_gaze_interaction`).
const GAZE_PROFILE: &str = "/interaction_profiles/ext/eye_gaze_interaction";
const GAZE_POSE: &str = "/user/eyes_ext/input/gaze_ext/pose";

/// How much an Index grip's force counts for: SteamVR takes one as squeezed
/// from 0.2 and let go at 0.1, where the player takes 0.7 and 0.42.
const INDEX_SQUEEZE: f32 = 3.5;

/// Where a touchpad was pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PadPress {
    Edge,
    Middle,
}

/// The middle of a touchpad, by its radius.
const PAD_MIDDLE: f32 = 0.5;
/// How far a press at the middle's edge pushes the thumbstick it stands for:
/// enough to count, and at the pad's own edge all the way.
const PAD_LEAST_PUSH: f32 = 0.8;

/// A touchpad as a thumbstick: pressed near an edge it is pushed that way,
/// and pressed in the middle it is pressed in. Only touched it does nothing,
/// as a thumb rests there. Which of the two a press is stays until let go.
fn pad_as_stick(press: &mut Option<PadPress>, at: Vec2, pressed: bool) -> (Vec2, bool) {
    if !pressed {
        *press = None;
        return (Vec2::ZERO, false);
    }
    let out = at.length();
    let edge = if out > PAD_MIDDLE {
        PadPress::Edge
    } else {
        PadPress::Middle
    };
    if *press.get_or_insert(edge) == PadPress::Middle {
        return (Vec2::ZERO, true);
    }
    let past = ((out - PAD_MIDDLE) / (1.0 - PAD_MIDDLE)).clamp(0.0, 1.0);
    let push = PAD_LEAST_PUSH + (1.0 - PAD_LEAST_PUSH) * past;
    let way = if at.x.abs() > at.y.abs() {
        Vec2::new(at.x.signum(), 0.0)
    } else {
        Vec2::new(0.0, at.y.signum())
    };
    (way * push, false)
}

impl Actions {
    /// `eye_gaze`: the instance has `XR_EXT_eye_gaze_interaction`.
    pub fn new(instance: &xr::Instance, eye_gaze: bool) -> Result<Actions> {
        let hands = [
            instance.string_to_path("/user/hand/left").ctx("path")?,
            instance.string_to_path("/user/hand/right").ctx("path")?,
        ];
        let set = instance
            .create_action_set("player", "Player", 0)
            .ctx("action set")?;
        let mk = |n: &str, l: &str| (n.to_string(), l.to_string());
        let (a, al) = mk("aim", "Pointer");
        let aim = set
            .create_action::<xr::Posef>(&a, &al, &hands)
            .ctx("action")?;
        let trigger = set
            .create_action::<f32>("trigger", "Select", &hands)
            .ctx("action")?;
        let squeeze = set
            .create_action::<f32>("squeeze", "Grab", &hands)
            .ctx("action")?;
        let stick = set
            .create_action::<xr::Vector2f>("stick", "Thumbstick", &hands)
            .ctx("action")?;
        let stick_click = set
            .create_action::<bool>("stick_click", "Reset view", &hands)
            .ctx("action")?;
        let button =
            |name: &str, label: &str| set.create_action::<bool>(name, label, &hands).ctx("action");
        let south = button("south", "A / D-pad down")?;
        let north = button("north", "Y / D-pad up")?;
        let west = button("west", "X / D-pad left")?;
        let east = button("east", "B / D-pad right")?;
        let menu = button("menu", "Menu / View")?;
        let shoulder = button("shoulder", "Bumper")?;
        let haptic = set
            .create_action::<xr::Haptic>("haptic", "Vibration", &hands)
            .ctx("action")?;
        let mut actions = Actions {
            set,
            aim,
            trigger,
            squeeze,
            stick,
            stick_click,
            south,
            north,
            west,
            east,
            menu,
            shoulder,
            haptic,
            hands,
            aim_spaces: None,
            sources: None,
            gaze: None,
            gaze_space: None,
            gaze_on: std::cell::Cell::new(None),
            bound: Vec::new(),
            known: Vec::new(),
            controllers: None,
            pad_presses: Default::default(),
            debug: std::env::var_os("FRAMEPLAYERX_DEBUG_INPUT").is_some_and(|v| v != "0"),
            last_logged: Default::default(),
        };
        for &(profile, name, controllers, candidates) in PROFILES {
            let Ok(profile_path) = instance.string_to_path(profile) else {
                continue;
            };
            // Every profile we list has an aim pose; if the runtime rejects
            // it, the runtime does not know the profile at all.
            let Ok(probe) = instance.string_to_path("/user/hand/right/input/aim/pose") else {
                continue;
            };
            if actions
                .suggest(instance, profile_path, &[(probe, Kind::Aim)])
                .is_err()
            {
                continue;
            }
            let mut accepted: Vec<(xr::Path, Kind)> = Vec::new();
            for (component, kind, mask) in candidates.iter() {
                for (i, side) in ["left", "right"].iter().enumerate() {
                    if mask & (1 << i) == 0 {
                        continue;
                    }
                    let Ok(p) = instance.string_to_path(&format!("/user/hand/{side}/{component}"))
                    else {
                        continue;
                    };
                    if actions
                        .suggest(instance, profile_path, &[(p, *kind)])
                        .is_ok()
                    {
                        accepted.push((p, *kind));
                    }
                }
            }
            if accepted.is_empty() {
                continue;
            }
            // De-duplicate: one binding per (path) is enough.
            if actions.suggest(instance, profile_path, &accepted).is_ok() {
                actions.known.extend(controllers.map(|c| (profile_path, c)));
                actions.bound.push(BoundProfile {
                    path: profile,
                    name,
                    bindings: accepted.len(),
                });
            }
        }
        log::info!("input bindings: {:?}", actions.bound);
        if eye_gaze {
            actions.gaze = gaze_action(instance, &actions.set)
                .inspect_err(|e| log::warn!("no eye gaze: {e}"))
                .ok();
        }
        Ok(actions)
    }

    fn suggest(
        &self,
        instance: &xr::Instance,
        profile: xr::Path,
        list: &[(xr::Path, Kind)],
    ) -> std::result::Result<(), xr::sys::Result> {
        let bindings: Vec<xr::Binding> = list
            .iter()
            .map(|(p, k)| match k {
                Kind::Aim => xr::Binding::new(&self.aim, *p),
                Kind::Trigger => xr::Binding::new(&self.trigger, *p),
                Kind::Squeeze => xr::Binding::new(&self.squeeze, *p),
                Kind::Stick => xr::Binding::new(&self.stick, *p),
                Kind::StickClick => xr::Binding::new(&self.stick_click, *p),
                Kind::South => xr::Binding::new(&self.south, *p),
                Kind::North => xr::Binding::new(&self.north, *p),
                Kind::West => xr::Binding::new(&self.west, *p),
                Kind::East => xr::Binding::new(&self.east, *p),
                Kind::Menu => xr::Binding::new(&self.menu, *p),
                Kind::Shoulder => xr::Binding::new(&self.shoulder, *p),
                Kind::Haptic => xr::Binding::new(&self.haptic, *p),
            })
            .collect();
        instance.suggest_interaction_profile_bindings(profile, &bindings)
    }

    pub fn attach<G>(&mut self, session: &xr::Session<G>) -> Result<()> {
        session
            .attach_action_sets(&[&self.set])
            .ctx("xrAttachSessionActionSets")?;
        let mk = |h| {
            self.aim
                .create_space(session, h, xr::Posef::IDENTITY)
                .ctx("aim space")
        };
        self.aim_spaces = Some([mk(self.hands[0])?, mk(self.hands[1])?]);
        self.sources = crate::hand_source::HandSources::new(session);
        log::info!(
            "tracked hands told from controllers: {}",
            if self.sources.is_some() { "yes" } else { "no" }
        );
        if let Some(gaze) = &self.gaze {
            self.gaze_space = gaze
                .create_space(session, xr::Path::NULL, xr::Posef::IDENTITY)
                .inspect_err(|e| log::warn!("no eye gaze space: {e}"))
                .ok();
        }
        Ok(())
    }

    /// Finds whose controllers are held, once the runtime says that changed.
    /// Put down, or with hands tracked in their place, they stay the last
    /// ones.
    pub fn find_controllers<G>(&mut self, session: &xr::Session<G>) {
        let [left, right] = self.hands;
        let held = [right, left].into_iter().find_map(|h| {
            let profile = session.current_interaction_profile(h).ok()?;
            self.known.iter().find(|(p, _)| *p == profile)
        });
        let held = held.map(|&(_, c)| c);
        if held.is_some() && held != self.controllers {
            log::info!("controllers: {held:?}");
            self.controllers = held;
        }
    }

    pub fn read<G>(
        &self,
        session: &xr::Session<G>,
        base: &xr::Space,
        time: xr::Time,
    ) -> InputState {
        let mut out = InputState {
            controllers: self.controllers,
            ..InputState::default()
        };
        if session
            .sync_actions(&[xr::ActiveActionSet::new(&self.set)])
            .is_err()
        {
            return out;
        }
        let tracked = self
            .sources
            .as_ref()
            .map_or([false; 2], |s| s.tracked(base, time));
        for (i, h) in self.hands.iter().enumerate() {
            let hand = &mut out.hands[i];
            hand.tracked = tracked[i];
            let mut trigger_note = String::new();
            match self.trigger.state(session, *h) {
                Ok(s) => {
                    hand.trigger = s.current_state;
                    hand.active |= s.is_active;
                    if !s.is_active {
                        trigger_note = " trigger-inactive".into();
                    }
                }
                Err(e) => trigger_note = format!(" trigger-error={e}"),
            }
            if let Ok(s) = self.squeeze.state(session, *h) {
                hand.squeeze = s.current_state;
            }
            if let Ok(s) = self.stick.state(session, *h) {
                hand.stick = Vec2::new(s.current_state.x, s.current_state.y);
            }
            let down = |a: &xr::Action<bool>| a.state(session, *h).is_ok_and(|s| s.current_state);
            hand.stick_click = down(&self.stick_click);
            match self.controllers {
                Some(Controllers::Index) => {
                    hand.squeeze = (hand.squeeze * INDEX_SQUEEZE).min(1.0);
                }
                Some(Controllers::Vive) => {
                    let mut presses = self.pad_presses.get();
                    (hand.stick, hand.stick_click) =
                        pad_as_stick(&mut presses[i], hand.stick, hand.stick_click);
                    self.pad_presses.set(presses);
                }
                _ => {}
            }
            hand.south = down(&self.south);
            hand.north = down(&self.north);
            hand.west = down(&self.west);
            hand.east = down(&self.east);
            hand.menu = down(&self.menu);
            hand.shoulder = down(&self.shoulder);
            if let Some(spaces) = &self.aim_spaces
                && let Ok(loc) = spaces[i].locate(base, time)
            {
                let ok = loc.location_flags.contains(
                    xr::SpaceLocationFlags::POSITION_VALID
                        | xr::SpaceLocationFlags::ORIENTATION_VALID,
                );
                if ok {
                    hand.aim = Some(crate::pose(loc.pose));
                    hand.active = true;
                }
            }
            if self.debug {
                let line = format!(
                    "trigger {:.1} squeeze {:.1} stick {:.1},{:.1} click {} s/n/w/e {}{}{}{} menu {} shoulder {} aim {}{}",
                    hand.trigger,
                    hand.squeeze,
                    hand.stick.x,
                    hand.stick.y,
                    hand.stick_click,
                    hand.south as u8,
                    hand.north as u8,
                    hand.west as u8,
                    hand.east as u8,
                    hand.menu,
                    hand.shoulder,
                    hand.aim.is_some(),
                    trigger_note
                );
                let mut last = self.last_logged.borrow_mut();
                if last[i] != line {
                    log::info!("input {}: {line}", ["left", "right"][i]);
                    last[i] = line;
                }
            }
        }
        if let Some((gaze, tracked)) = self.read_gaze(session, base, time) {
            out.gaze = Some(gaze);
            out.gaze_tracked = tracked;
        }
        out
    }

    /// The gaze pose at `time`, while eye tracking is on, and whether its
    /// direction was tracked.
    fn read_gaze<G>(
        &self,
        session: &xr::Session<G>,
        base: &xr::Space,
        time: xr::Time,
    ) -> Option<((Vec3, Quat), bool)> {
        let (gaze, space) = (self.gaze.as_ref()?, self.gaze_space.as_ref()?);
        let on = gaze.is_active(session, xr::Path::NULL).unwrap_or(false);
        if self.gaze_on.replace(Some(on)) != Some(on) {
            log::info!("eye tracking {}", if on { "on" } else { "off" });
        }
        let loc = space.locate(base, time).ok().filter(|_| on)?;
        // Runtimes may only estimate where the gaze starts; its direction
        // is what counts.
        let flags = loc.location_flags;
        flags
            .contains(xr::SpaceLocationFlags::ORIENTATION_VALID)
            .then(|| {
                let tracked = flags.contains(xr::SpaceLocationFlags::ORIENTATION_TRACKED);
                (crate::pose(loc.pose), tracked)
            })
    }

    /// Short vibration for UI feedback.
    pub fn buzz<G>(&self, session: &xr::Session<G>, hand: usize, amplitude: f32, millis: i64) {
        let event = xr::HapticVibration::new()
            .amplitude(amplitude.clamp(0.0, 1.0))
            .frequency(xr::FREQUENCY_UNSPECIFIED)
            .duration(xr::Duration::from_nanos(millis * 1_000_000));
        let _ = self
            .haptic
            .apply_feedback(session, self.hands[hand.min(1)], &event);
    }
}

/// The eye gaze pose action in `set`, bound to the eye gaze profile.
fn gaze_action(instance: &xr::Instance, set: &xr::ActionSet) -> Result<xr::Action<xr::Posef>> {
    let action = set
        .create_action::<xr::Posef>("gaze", "Eye gaze", &[])
        .ctx("gaze action")?;
    let profile = instance.string_to_path(GAZE_PROFILE).ctx("path")?;
    let pose = instance.string_to_path(GAZE_POSE).ctx("path")?;
    instance
        .suggest_interaction_profile_bindings(profile, &[xr::Binding::new(&action, pose)])
        .ctx("eye gaze binding")?;
    Ok(action)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_headset_is_a_frame_by_its_controllers_else_by_its_name() {
        let other = "SteamVR/OpenXR : lighthouse";
        assert!(is_a_frame(None, FRAME_SYSTEM));
        assert!(
            !is_a_frame(None, other),
            "before the controllers wake, or with hands only"
        );
        assert!(is_a_frame(Some(Controllers::Frame), other));
        assert!(!is_a_frame(Some(Controllers::Index), FRAME_SYSTEM));
    }

    #[test]
    fn a_touchpad_is_a_thumbstick_only_while_pressed() {
        let mut press = None;
        let mut pad = |x, y, pressed| pad_as_stick(&mut press, Vec2::new(x, y), pressed);
        assert_eq!(pad(0.9, 0.0, false), (Vec2::ZERO, false), "a resting thumb");
        assert_eq!(pad(0.1, -0.2, true), (Vec2::ZERO, true), "its middle");
        assert_eq!(
            pad(0.9, 0.0, true),
            (Vec2::ZERO, true),
            "a thumb slipping to the edge still presses it in"
        );
        assert_eq!(pad(0.9, 0.0, false), (Vec2::ZERO, false));
        assert_eq!(pad(1.0, 0.1, true), (Vec2::X, false));
        let (up, pressed_in) = pad(0.1, 0.55, true);
        assert!(!pressed_in && up.x == 0.0 && up.y > 0.75, "{up}");
    }
}
