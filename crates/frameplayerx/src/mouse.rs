//! 3D mouse pointer and keyboard/mouse shortcut state machine.
//!
//! A Bluetooth mouse gives 2D relative deltas (`dx`, `dy`) rather than a 3D
//! pose, so [`MousePointer`] maintains angular `(yaw, pitch)` coordinates in
//! the active UI anchor frame (so glancing around with your head does not drag
//! the dot off a button, and recentering carries the dot with the panels).
//! Moving or clicking a VR controller yields the pointer back to that hand;
//! leaving both controllers and the mouse alone lets hands-free gaze take over.

use crate::controls::{
    Cmd, HEIGHT_SPEED, PITCH_SPEED, REPEAT_DELAY, REPEAT_EVERY, VOLUME_SPEED, YAW_SPEED, angles,
    wrap,
};
use crate::evdev::{KmEvent, RawMouseButton};
use crate::km_bindings::{
    InputBind, KeyAction, KeyCode, KeyboardMouseSettings, MouseBtn, WheelAction,
};
use fp_xr::Hand;
use glam::{Mat4, Quat, Vec3};

/// Degrees turned per mouse count at `pointer_speed = 1.0`.
const DEG_PER_COUNT: f32 = 0.055;
const MAX_YAW_DEG: f32 = 75.0;
const MIN_PITCH_DEG: f32 = -52.0;
const MAX_PITCH_DEG: f32 = 45.0;
/// Angular motion while left button is held on empty space before a click
/// turns into a picture drag (~6 egui points on the main panel).
const DRAG_START_DEG: f32 = 0.35;
/// Controller ray rotation that reclaims pointer ownership from the mouse.
const CONTROLLER_WAKE_DEG: f32 = 1.5;

/// Commands produced by keyboard shortcuts, remappable mouse buttons and the
/// scroll wheel over video.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KmCmd {
    Control(Cmd),
    ToggleTracks,
    ToggleFollow,
    StepSpeed(i32),
}

/// Per-frame mouse state fed into [`crate::world::Pointer::route_mouse`].
#[derive(Clone, Copy, Debug, Default)]
pub struct MouseFrame {
    pub active: bool,
    /// True on a frame the mouse moved, clicked or scrolled, or while its left
    /// button is held (suppresses hands-free gaze).
    pub busy: bool,
    pub left_transition: Option<bool>,
    pub alt_held: bool,
    pub wheel_lines: egui::Vec2,
    pub raw_wheel_dy: f32,
}

/// Virtual angular cursor driven by relative mouse motion.
#[derive(Default)]
pub struct MousePointer {
    pub active: bool,
    seeded: bool,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    left_down: bool,
    alt_held: bool,
    controller_dirs: [Option<Vec3>; 2],
    /// Empty-space left press: starting cursor angles and whether it has moved
    /// far enough to become a picture drag.
    outside_press: Option<((f32, f32), bool)>,
    /// `Alt + left drag` moving a panel: `(panel, start_angles, start_offset)`.
    panel_drag: Option<(usize, (f32, f32), [f32; 2])>,
}

impl MousePointer {
    /// Deactivates the mouse pointer when a VR controller is moved or pressed,
    /// and accumulates this frame's mouse motion, clicks and wheel ticks.
    pub fn begin_frame(
        &mut self,
        hands: &[Hand; 2],
        events: &[KmEvent],
        pointer_speed: f32,
        natural_scroll: bool,
    ) -> MouseFrame {
        if self.controller_woke(hands) && !self.left_down {
            self.active = false;
            self.outside_press = None;
            self.panel_drag = None;
        }

        let mut moved_or_used = false;
        let mut left_transition = None;
        let mut wheel = egui::Vec2::ZERO;
        let mut raw_wheel_dy = 0.0f32;

        for ev in events {
            match *ev {
                KmEvent::MouseMove { dx, dy } if dx != 0.0 || dy != 0.0 => {
                    moved_or_used = true;
                    let step = DEG_PER_COUNT * pointer_speed;
                    self.yaw_deg = (self.yaw_deg - dx * step).clamp(-MAX_YAW_DEG, MAX_YAW_DEG);
                    self.pitch_deg =
                        (self.pitch_deg - dy * step).clamp(MIN_PITCH_DEG, MAX_PITCH_DEG);
                }
                KmEvent::MouseButton {
                    button: RawMouseButton::Left,
                    pressed,
                    mods,
                } => {
                    moved_or_used = true;
                    if pressed != self.left_down {
                        self.left_down = pressed;
                        self.alt_held = mods.alt;
                        left_transition = Some(pressed);
                    }
                }
                KmEvent::MouseButton { pressed: true, .. } => {
                    moved_or_used = true;
                }
                KmEvent::MouseWheel { dx, dy } if dx != 0.0 || dy != 0.0 => {
                    moved_or_used = true;
                    raw_wheel_dy += dy;
                    let sign = if natural_scroll { -1.0 } else { 1.0 };
                    wheel.x += dx * sign;
                    wheel.y += dy * sign;
                }
                _ => {}
            }
        }

        if moved_or_used {
            self.active = true;
        }

        MouseFrame {
            active: self.active,
            busy: moved_or_used || self.left_down,
            left_transition,
            alt_held: self.alt_held,
            wheel_lines: wheel,
            raw_wheel_dy,
        }
    }

    /// Seeds the cursor at `default_target` (the primary visible panel's pose)
    /// the first time the mouse wakes up, so the dot starts right in view.
    pub fn ray(&mut self, frame_anchor: Mat4, default_target: Option<Mat4>) -> (Vec3, Quat) {
        let (_, base_rot, origin) = frame_anchor.to_scale_rotation_translation();
        if !self.seeded {
            if let Some(target) = default_target {
                let center = target.w_axis.truncate();
                let dir = (center - origin).normalize_or_zero();
                if dir.length_squared() > 0.5 {
                    let local = base_rot.inverse() * dir;
                    self.yaw_deg = (-local.x)
                        .atan2(-local.z)
                        .to_degrees()
                        .clamp(-MAX_YAW_DEG, MAX_YAW_DEG);
                    self.pitch_deg = local
                        .y
                        .clamp(-1.0, 1.0)
                        .asin()
                        .to_degrees()
                        .clamp(MIN_PITCH_DEG, MAX_PITCH_DEG);
                }
            }
            self.seeded = true;
        }
        let rot = base_rot
            * Quat::from_rotation_y(self.yaw_deg.to_radians())
            * Quat::from_rotation_x(self.pitch_deg.to_radians());
        (origin, rot)
    }

    pub fn reseed_on_recenter(&mut self) {
        self.seeded = false;
    }

    pub fn deactivate(&mut self) {
        self.active = false;
        self.left_down = false;
        self.outside_press = None;
        self.panel_drag = None;
    }

    pub fn is_dragging_panel(&self) -> bool {
        self.panel_drag.is_some()
    }

    /// Handles empty-space left click (toggle controls) vs left drag (move the
    /// picture).
    pub fn update_outside_drag(
        &mut self,
        left_transition: Option<bool>,
        over_ui: bool,
        playing: bool,
        out: &mut Vec<KmCmd>,
    ) {
        if left_transition == Some(true) && !over_ui && self.panel_drag.is_none() {
            self.outside_press = Some(((self.yaw_deg, self.pitch_deg), false));
        }
        if let Some(((y0, p0), ref mut dragging)) = self.outside_press {
            if self.left_down {
                let dyaw = wrap(self.yaw_deg - y0);
                let dpitch = self.pitch_deg - p0;
                if !*dragging && dyaw.hypot(dpitch) >= DRAG_START_DEG && playing {
                    *dragging = true;
                    out.push(KmCmd::Control(Cmd::DragBegin));
                }
                if *dragging {
                    out.push(KmCmd::Control(Cmd::DragTo {
                        yaw: dyaw,
                        pitch: dpitch,
                    }));
                }
            } else {
                let was_dragging = *dragging;
                self.outside_press = None;
                if was_dragging {
                    out.push(KmCmd::Control(Cmd::DragEnd));
                } else if playing {
                    out.push(KmCmd::Control(Cmd::ToggleUi));
                }
            }
        }
    }

    /// Starts or updates an `Alt + left drag` panel move, returning the updated
    /// `(panel, [yaw, pitch])` offset and whether the drag just ended (so
    /// `settings.panel_offsets` can be saved).
    pub fn update_panel_drag(
        &mut self,
        grab: Option<(usize, [f32; 2])>,
        ray_rot: Quat,
        panel_frame: impl Fn(usize) -> Quat,
    ) -> (Option<(usize, [f32; 2])>, bool) {
        if let Some((panel, start_offset)) = grab {
            self.outside_press = None;
            self.panel_drag = Some((panel, angles(ray_rot, panel_frame(panel)), start_offset));
        }
        let Some((panel, (y0, p0), [oy, op])) = self.panel_drag else {
            return (None, false);
        };
        if self.left_down {
            let (y, p) = angles(ray_rot, panel_frame(panel));
            let yaw = wrap(oy + wrap(y - y0));
            let pitch = (op + p - p0).clamp(-45.0, 45.0);
            (Some((panel, [yaw, pitch])), false)
        } else {
            self.panel_drag = None;
            (None, true)
        }
    }

    fn controller_woke(&mut self, hands: &[Hand; 2]) -> bool {
        let mut moved = false;
        for (h, last) in hands.iter().zip(&mut self.controller_dirs) {
            let Some((_, rot)) = h.aim else {
                *last = None;
                continue;
            };
            let dir = rot * Vec3::NEG_Z;
            match *last {
                Some(l) if l.angle_between(dir) < CONTROLLER_WAKE_DEG.to_radians() => {}
                l => {
                    moved |= l.is_some();
                    *last = Some(dir);
                }
            }
        }
        let used = hands.iter().any(|h| {
            h.trigger > 0.15
                || h.squeeze > 0.15
                || h.stick.length_squared() > 0.04
                || h.stick_click
                || h.south
                || h.north
                || h.west
                || h.east
                || h.menu
                || h.shoulder
        });
        moved || used
    }
}

#[derive(Clone, Copy, Debug)]
struct HeldAction {
    trigger: PhysicalTrigger,
    action: KeyAction,
    secs: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PhysicalTrigger {
    Key(KeyCode),
    Mouse(MouseBtn),
}

/// Translates held/pressed keyboard and mouse bindings into [`KmCmd`]s.
#[derive(Default)]
pub struct KmControls {
    held: Vec<HeldAction>,
}

impl KmControls {
    pub fn clear(&mut self) {
        self.held.clear();
    }

    pub fn update(
        &mut self,
        events: &[KmEvent],
        settings: &KeyboardMouseSettings,
        playing: bool,
        over_ui: bool,
        raw_wheel_dy: f32,
        dt: f32,
    ) -> Vec<KmCmd> {
        let mut out = Vec::new();

        for ev in events {
            match *ev {
                KmEvent::Key {
                    code,
                    mods,
                    pressed,
                    repeat,
                    ..
                } => {
                    if !pressed {
                        self.held
                            .retain(|h| h.trigger != PhysicalTrigger::Key(code));
                        continue;
                    }
                    if repeat {
                        continue;
                    }
                    self.press(
                        PhysicalTrigger::Key(code),
                        InputBind::Key { code, mods },
                        settings,
                        playing,
                        &mut out,
                    );
                }
                KmEvent::MouseButton {
                    button: RawMouseButton::Other(btn),
                    pressed,
                    ..
                } => {
                    if !pressed {
                        self.held
                            .retain(|h| h.trigger != PhysicalTrigger::Mouse(btn));
                        continue;
                    }
                    self.press(
                        PhysicalTrigger::Mouse(btn),
                        InputBind::Mouse { button: btn },
                        settings,
                        playing,
                        &mut out,
                    );
                }
                _ => {}
            }
        }

        let dt = dt.max(0.0);
        for item in &mut self.held {
            if item.action.is_continuous() {
                if let Some(cmd) = continuous_cmd(item.action, playing, dt) {
                    out.push(KmCmd::Control(cmd));
                }
                continue;
            }
            if item.action.repeats() {
                let t0 = item.secs;
                let t1 = t0 + dt;
                item.secs = t1;
                let fires = |t: f32| {
                    if t < REPEAT_DELAY {
                        -1.0
                    } else {
                        ((t - REPEAT_DELAY) / REPEAT_EVERY).floor()
                    }
                };
                if fires(t1) > fires(t0)
                    && let Some(cmd) = discrete_cmd(item.action, playing)
                {
                    out.push(cmd);
                }
            }
        }

        if raw_wheel_dy != 0.0 && !over_ui && playing {
            match settings.wheel_action {
                WheelAction::Volume => out.push(KmCmd::Control(Cmd::Volume(raw_wheel_dy * 0.05))),
                WheelAction::Zoom => out.push(KmCmd::Control(Cmd::Zoom(raw_wheel_dy * 0.08))),
                WheelAction::Seek => {
                    let steps = raw_wheel_dy.round() as i32;
                    let dir = if steps != 0 {
                        steps.signum()
                    } else {
                        raw_wheel_dy.signum() as i32
                    };
                    if dir != 0 {
                        out.push(KmCmd::Control(Cmd::Seek(dir)));
                    }
                }
                WheelAction::Nothing => {}
            }
        }

        out
    }

    fn press(
        &mut self,
        trigger: PhysicalTrigger,
        bind: InputBind,
        settings: &KeyboardMouseSettings,
        playing: bool,
        out: &mut Vec<KmCmd>,
    ) {
        self.held.retain(|h| h.trigger != trigger);
        let Some(action) = settings.action_for(bind) else {
            return;
        };
        if action.is_continuous() {
            self.held.push(HeldAction {
                trigger,
                action,
                secs: 0.0,
            });
            return;
        }
        if let Some(cmd) = discrete_cmd(action, playing) {
            out.push(cmd);
        }
        if action.repeats() {
            self.held.push(HeldAction {
                trigger,
                action,
                secs: 0.0,
            });
        }
    }
}

fn discrete_cmd(action: KeyAction, playing: bool) -> Option<KmCmd> {
    use KeyAction as A;
    Some(match action {
        A::Back => KmCmd::Control(Cmd::Back),
        A::Library => KmCmd::Control(Cmd::Menu),
        A::Passthrough => KmCmd::Control(Cmd::TogglePassthrough),
        A::ScreenFollowsYou => KmCmd::ToggleFollow,
        A::Recenter => KmCmd::Control(Cmd::Recenter),
        _ if !playing => return None,
        A::PlayPause => KmCmd::Control(Cmd::TogglePause),
        A::SeekBack => KmCmd::Control(Cmd::Seek(-1)),
        A::SeekForward => KmCmd::Control(Cmd::Seek(1)),
        A::BackOneMinute => KmCmd::Control(Cmd::Skip(-1)),
        A::ForwardOneMinute => KmCmd::Control(Cmd::Skip(1)),
        A::PreviousVideo => KmCmd::Control(Cmd::Previous),
        A::NextVideo => KmCmd::Control(Cmd::Next),
        A::PreviousChapter => KmCmd::Control(Cmd::Chapter(-1)),
        A::NextChapter => KmCmd::Control(Cmd::Chapter(1)),
        A::Bookmark => KmCmd::Control(Cmd::Bookmark),
        A::SpeedDown => KmCmd::StepSpeed(-1),
        A::SpeedUp => KmCmd::StepSpeed(1),
        A::Mute => KmCmd::Control(Cmd::ToggleMute),
        A::Subtitles => KmCmd::Control(Cmd::ToggleSubtitles),
        A::TracksPanel => KmCmd::ToggleTracks,
        A::ShowHideControls => KmCmd::Control(Cmd::ToggleUi),
        A::AdjustPanel => KmCmd::Control(Cmd::ToggleAdjust),
        A::ResetPicture => KmCmd::Control(Cmd::ResetImage),
        A::NextPreset => KmCmd::Control(Cmd::NextPreset),
        _ => return None,
    })
}

fn continuous_cmd(action: KeyAction, playing: bool, dt: f32) -> Option<Cmd> {
    if !playing || dt <= 0.0 {
        return None;
    }
    use KeyAction as A;
    Some(match action {
        A::VolumeUp => Cmd::Volume(VOLUME_SPEED * dt),
        A::VolumeDown => Cmd::Volume(-VOLUME_SPEED * dt),
        A::TiltUp => Cmd::Pitch(PITCH_SPEED * dt),
        A::TiltDown => Cmd::Pitch(-PITCH_SPEED * dt),
        A::TurnLeft => Cmd::Yaw(YAW_SPEED * dt),
        A::TurnRight => Cmd::Yaw(-YAW_SPEED * dt),
        // Positive Zoom widens a flat screen or zooms in on a VR dome.
        A::ZoomIn => Cmd::Zoom(0.8 * dt),
        A::ZoomOut => Cmd::Zoom(-0.8 * dt),
        A::Raise => Cmd::Height(HEIGHT_SPEED * dt),
        A::Lower => Cmd::Height(-HEIGHT_SPEED * dt),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::km_bindings::Modifiers;

    #[test]
    fn mouse_activates_on_move_and_yields_to_controller() {
        let mut mp = MousePointer::default();
        let mut hands = [Hand::default(), Hand::default()];
        hands[1].aim = Some((Vec3::ZERO, Quat::IDENTITY));

        let f = mp.begin_frame(
            &hands,
            &[KmEvent::MouseMove {
                dx: 20.0,
                dy: -10.0,
            }],
            1.0,
            false,
        );
        assert!(f.active);
        assert!(f.busy);
        assert!(mp.yaw_deg < 0.0, "rightward dx turns ray right (-yaw)");
        assert!(mp.pitch_deg > 0.0, "upward -dy turns ray up (+pitch)");

        // Turning the controller ray past 1.5° reclaims pointer ownership.
        hands[1].aim = Some((Vec3::ZERO, Quat::from_rotation_y(5f32.to_radians())));
        let f2 = mp.begin_frame(&hands, &[], 1.0, false);
        assert!(!f2.active);
    }

    #[test]
    fn empty_space_click_toggles_ui_while_drag_pans_picture() {
        let mut mp = MousePointer::default();
        let hands = [Hand::default(), Hand::default()];
        let mut cmds = Vec::new();

        // Stationary left click on empty space -> ToggleUi on release.
        let f1 = mp.begin_frame(
            &hands,
            &[KmEvent::MouseButton {
                button: RawMouseButton::Left,
                pressed: true,
                mods: Modifiers::NONE,
            }],
            1.0,
            false,
        );
        mp.update_outside_drag(f1.left_transition, false, true, &mut cmds);
        assert!(cmds.is_empty());

        let f2 = mp.begin_frame(
            &hands,
            &[KmEvent::MouseButton {
                button: RawMouseButton::Left,
                pressed: false,
                mods: Modifiers::NONE,
            }],
            1.0,
            false,
        );
        mp.update_outside_drag(f2.left_transition, false, true, &mut cmds);
        assert_eq!(cmds, vec![KmCmd::Control(Cmd::ToggleUi)]);

        // Left press + drag -> DragBegin, DragTo, DragEnd (no ToggleUi).
        cmds.clear();
        let f3 = mp.begin_frame(
            &hands,
            &[KmEvent::MouseButton {
                button: RawMouseButton::Left,
                pressed: true,
                mods: Modifiers::NONE,
            }],
            1.0,
            false,
        );
        mp.update_outside_drag(f3.left_transition, false, true, &mut cmds);
        let f4 = mp.begin_frame(
            &hands,
            &[KmEvent::MouseMove { dx: 40.0, dy: 0.0 }],
            1.0,
            false,
        );
        mp.update_outside_drag(f4.left_transition, false, true, &mut cmds);
        assert!(matches!(
            cmds.as_slice(),
            [
                KmCmd::Control(Cmd::DragBegin),
                KmCmd::Control(Cmd::DragTo { .. })
            ]
        ));

        cmds.clear();
        let f5 = mp.begin_frame(
            &hands,
            &[KmEvent::MouseButton {
                button: RawMouseButton::Left,
                pressed: false,
                mods: Modifiers::NONE,
            }],
            1.0,
            false,
        );
        mp.update_outside_drag(f5.left_transition, false, true, &mut cmds);
        assert_eq!(cmds, vec![KmCmd::Control(Cmd::DragEnd)]);
    }

    #[test]
    fn shortcuts_fire_repeat_and_release_cleanly_even_when_shift_lifts_first() {
        let mut kc = KmControls::default();
        let settings = KeyboardMouseSettings::default();

        // Shift + Left -> Skip(-1), and repeats after REPEAT_DELAY.
        let out = kc.update(
            &[KmEvent::Key {
                code: KeyCode::Left,
                mods: Modifiers::SHIFT,
                pressed: true,
                repeat: false,
                text: None,
            }],
            &settings,
            true,
            false,
            0.0,
            0.016,
        );
        assert_eq!(out, vec![KmCmd::Control(Cmd::Skip(-1))]);
        assert!(kc.update(&[], &settings, true, false, 0.0, 0.3).is_empty());
        assert_eq!(
            kc.update(&[], &settings, true, false, 0.0, 0.25),
            vec![KmCmd::Control(Cmd::Skip(-1))]
        );

        // Releasing Left WITHOUT Shift (because Shift was released first) still
        // stops the held action.
        let _ = kc.update(
            &[KmEvent::Key {
                code: KeyCode::Left,
                mods: Modifiers::NONE,
                pressed: false,
                repeat: false,
                text: None,
            }],
            &settings,
            true,
            false,
            0.0,
            0.5,
        );
        assert!(kc.update(&[], &settings, true, false, 0.0, 1.0).is_empty());
    }
}
