//! 3D mouse pointer and keyboard/mouse/gamepad shortcut state machine, which
//! runs the buttons of VR controllers other than the Frame's too.
//!
//! A Bluetooth mouse gives 2D relative deltas (`dx`, `dy`) rather than a 3D
//! pose, so [`MousePointer`] maintains angular `(yaw, pitch)` coordinates in
//! the active UI anchor frame (so glancing around with your head does not drag
//! the dot off a button, and recentering carries the dot with the panels).
//! Moving or clicking a VR controller yields the pointer back to that hand;
//! leaving both controllers and the mouse alone lets hands-free gaze take over,
//! and with Point with your head on, pressing a key or a gamepad button does.

use crate::input::controls::{
    Cmd, HEIGHT_SPEED, PITCH_SPEED, SCROLL_SPEED, SCRUB_DELAY, SCRUB_TURN, VOLUME_SPEED, YAW_SPEED,
    angles, repeats, scrub_push, wrap,
};
use crate::input::evdev::{KmEvent, RawMouseButton};
use crate::input::gamepad::{PadButton, StickPush};
use crate::input::hand_buttons::{HandButton, HandChange, steps_frame};
use crate::input::km_bindings::{
    InputBind, KeyAction, KeyCode, KeyboardMouseSettings, Modifiers, MouseBtn, WheelAction,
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

/// Commands produced by keyboard shortcuts, remappable mouse buttons, the
/// scroll wheel over video and gamepads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KmCmd {
    Control(Cmd),
    /// Scrolls what the dot is on by this many points, up when positive.
    Scroll(f32),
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
    /// Something set to click holds the left button down.
    clicking: bool,
    alt_held: bool,
    controller_dirs: [Option<Vec3>; 2],
    /// Empty-space left press: starting cursor angles and whether it has moved
    /// far enough to become a picture drag, and if so whether that drag moves
    /// a flat screen (or swings the picture, with Alt).
    outside_press: Option<((f32, f32), Option<bool>)>,
    /// `Alt + left drag` moving a panel: `(panel, start_angles, start_offset)`.
    panel_drag: Option<(usize, (f32, f32), [f32; 2])>,
}

impl MousePointer {
    /// At the mouse's dot, what is set to click does as the left button.
    pub fn click(&mut self, click: Click, events: &mut Vec<KmEvent>) {
        let left = |pressed| KmEvent::MouseButton {
            button: RawMouseButton::Left,
            pressed,
            mods: Modifiers::NONE,
        };
        if click.pressed && self.active {
            self.clicking = true;
            events.push(left(true));
        }
        if click.released && std::mem::take(&mut self.clicking) {
            events.push(left(false));
        }
    }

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

    /// Gives up the dot to the head at the press of a key or a gamepad
    /// button, unless it is dragging or the key only types.
    pub fn give_up_dot(&mut self, events: &[KmEvent], typing: bool) -> bool {
        let pressed = events.iter().any(|ev| match ev.pressed() {
            Some(InputBind::Key { .. }) => !typing,
            Some(InputBind::Pad { .. }) => true,
            _ => false,
        });
        let gives_up = self.active && !self.left_down && pressed;
        if gives_up {
            self.deactivate();
        }
        gives_up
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

    /// Handles empty-space left click (toggle controls) vs left drag: on a
    /// flat screen `movable` that moves it, as the trigger does; with Alt, or
    /// on a 180°/360° picture, it swings the picture round you.
    pub fn update_outside_drag(
        &mut self,
        left_transition: Option<bool>,
        over_ui: bool,
        playing: bool,
        movable: bool,
        out: &mut Vec<KmCmd>,
    ) {
        if left_transition == Some(true) && !over_ui && self.panel_drag.is_none() {
            self.outside_press = Some(((self.yaw_deg, self.pitch_deg), None));
        }
        if let Some(((y0, p0), ref mut drag)) = self.outside_press {
            if self.left_down {
                let dyaw = wrap(self.yaw_deg - y0);
                let dpitch = self.pitch_deg - p0;
                if drag.is_none() && dyaw.hypot(dpitch) >= DRAG_START_DEG && playing {
                    let moves = movable && !self.alt_held;
                    *drag = Some(moves);
                    out.push(KmCmd::Control(if moves {
                        Cmd::MoveBegin
                    } else {
                        Cmd::DragBegin
                    }));
                }
                match *drag {
                    Some(true) => out.push(KmCmd::Control(Cmd::MoveTo {
                        yaw: dyaw,
                        from: p0,
                        to: self.pitch_deg,
                    })),
                    Some(false) => out.push(KmCmd::Control(Cmd::DragTo {
                        yaw: dyaw,
                        pitch: dpitch,
                    })),
                    None => {}
                }
            } else {
                let dragged = drag.is_some();
                self.outside_press = None;
                if dragged {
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
    does: Does,
    /// How far a stick is pushed; 1 for anything else.
    push: f32,
    secs: f32,
}

/// What something held goes on doing.
#[derive(Clone, Copy, Debug)]
enum Does {
    Run(KeyAction),
    /// A stick pushed on a menu, as a controller's thumbstick pointed at it.
    Page(i32),
    Scroll(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PhysicalTrigger {
    Key(KeyCode),
    Mouse(MouseBtn),
    Pad(PadButton),
    Hand(HandButton),
}

impl PhysicalTrigger {
    /// The way a stick this is pushes.
    fn stick(self) -> Option<StickPush> {
        match self {
            Self::Pad(button) => button.stick(),
            Self::Hand(button) => button.stick(),
            Self::Key(_) | Self::Mouse(_) => None,
        }
    }

    /// The gamepad or VR controller button an event is of, and how far it is
    /// pushed.
    fn pushed_by(ev: &KmEvent) -> Option<(Self, f32)> {
        match *ev {
            KmEvent::Pad(change) => Some((Self::Pad(change.button), change.push)),
            KmEvent::Hand(change) => Some((Self::Hand(change.button), change.push)),
            _ => None,
        }
    }

    fn of(bind: InputBind) -> Self {
        match bind {
            InputBind::Key { code, .. } => Self::Key(code),
            InputBind::Mouse { button } => Self::Mouse(button),
            InputBind::Pad { button } => Self::Pad(button),
            InputBind::Hand { button, .. } => Self::Hand(button),
        }
    }

    fn let_go_by(ev: &KmEvent) -> Option<Self> {
        match *ev {
            KmEvent::Key {
                code,
                pressed: false,
                ..
            } => Some(Self::Key(code)),
            KmEvent::MouseButton {
                button: RawMouseButton::Other(button),
                pressed: false,
                ..
            } => Some(Self::Mouse(button)),
            _ => Self::pushed_by(ev)
                .filter(|&(_, push)| push == 0.0)
                .map(|(trigger, _)| trigger),
        }
    }
}

/// A stick that seeks, as the Frame controllers' do: let go soon it skips,
/// held it moves along the seek bar.
#[derive(Clone, Copy, Debug)]
struct StickSeek {
    stick: PhysicalTrigger,
    /// -1 back, 1 forward.
    dir: i32,
    /// None in the middle, on its way to the other side.
    push: f32,
    scrubbing: bool,
    /// Held for, or once moving along the bar, in the middle for.
    secs: f32,
}

/// What whatever is set to click did this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Click {
    pub pressed: bool,
    pub released: bool,
    pub held: bool,
}

/// Translates held/pressed keyboard, mouse and gamepad bindings into
/// [`KmCmd`]s.
#[derive(Default)]
pub struct KmControls {
    held: Vec<HeldAction>,
    seek: Option<StickSeek>,
    clicking: Option<PhysicalTrigger>,
}

impl KmControls {
    pub fn clear(&mut self) {
        self.held.clear();
        self.seek = None;
        self.clicking = None;
    }

    /// Forgets the keys held: a text field gets them, let-go included.
    pub fn clear_keys(&mut self) {
        self.held
            .retain(|h| !matches!(h.trigger, PhysicalTrigger::Key(_)));
    }

    /// Forgets a click under way, let-go included.
    pub fn drop_click(&mut self) {
        self.clicking = None;
    }

    /// Follows what is set to click, one press at a time. While `typing`, a
    /// key types instead.
    pub fn click(
        &mut self,
        events: &[KmEvent],
        settings: &KeyboardMouseSettings,
        typing: bool,
    ) -> Click {
        let mut click = Click::default();
        for ev in events {
            if self.clicking.is_some() && self.clicking == PhysicalTrigger::let_go_by(ev) {
                self.clicking = None;
                click.released = true;
            } else if let Some(bind) = ev.pressed()
                && self.clicking.is_none()
                && !(typing && matches!(bind, InputBind::Key { .. }))
                && settings.action_for(bind) == Some(KeyAction::Click)
            {
                self.clicking = Some(PhysicalTrigger::of(bind));
                click.pressed = true;
            }
        }
        click.held = click.pressed || self.clicking.is_some();
        click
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
            if let Some(trigger) = PhysicalTrigger::let_go_by(ev) {
                self.held.retain(|h| h.trigger != trigger);
                self.let_go_seek(trigger, &mut out);
            } else if let Some(bind) = ev.pressed() {
                let action = settings.does(bind);
                match PhysicalTrigger::pushed_by(ev) {
                    Some((stick, push))
                        if self.push_stick(stick, push, action, playing, over_ui, &mut out) => {}
                    _ => self.press(bind, action, playing, &mut out),
                }
            } else if let Some((trigger, push)) = PhysicalTrigger::pushed_by(ev) {
                for h in &mut self.held {
                    if h.trigger == trigger {
                        h.push = push;
                    }
                }
                if let Some(seek) = self.seek.as_mut().filter(|s| s.stick == trigger) {
                    seek.push = push;
                }
            }
        }

        let dt = dt.max(0.0);
        self.go_on_seeking(playing, dt, &mut out);
        for item in &mut self.held {
            let from = item.secs;
            item.secs += dt;
            let again = repeats(from, item.secs);
            let cmd = match item.does {
                Does::Run(action) if action.is_continuous() => {
                    continuous_cmd(action, playing, dt * item.push).map(KmCmd::Control)
                }
                Does::Run(action) if again => discrete_cmd(action, playing),
                Does::Page(dir) if again => Some(KmCmd::Control(Cmd::Page(dir))),
                Does::Scroll(dir) => {
                    let points = dir as f32 * item.push * SCROLL_SPEED * dt;
                    Some(KmCmd::Scroll(points))
                }
                _ => None,
            };
            out.extend(cmd);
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
        bind: InputBind,
        action: Option<KeyAction>,
        playing: bool,
        out: &mut Vec<KmCmd>,
    ) {
        let trigger = PhysicalTrigger::of(bind);
        self.held.retain(|h| h.trigger != trigger);
        let Some(action) = action else {
            return;
        };
        if !action.is_continuous() {
            out.extend(discrete_cmd(action, playing));
        }
        if action.is_continuous() || action.repeats() {
            self.hold(trigger, Does::Run(action), 1.0);
        }
    }

    fn hold(&mut self, trigger: PhysicalTrigger, does: Does, push: f32) {
        self.held.push(HeldAction {
            trigger,
            does,
            push,
            secs: 0.0,
        });
    }

    /// A stick does as a controller's: on a menu it pages and scrolls,
    /// whatever it is set to, and set to seek it moves along the seek bar.
    /// False if `stick` is none, or does as a button would.
    fn push_stick(
        &mut self,
        stick: PhysicalTrigger,
        push: f32,
        action: Option<KeyAction>,
        playing: bool,
        over_ui: bool,
        out: &mut Vec<KmCmd>,
    ) -> bool {
        let Some(way) = stick.stick() else {
            return false;
        };
        let seek = match action {
            Some(KeyAction::SeekBack) => Some(-1),
            Some(KeyAction::SeekForward) => Some(1),
            _ => None,
        };
        match (&mut self.seek, seek) {
            // The other way along the seek bar, wherever the dot now is.
            (Some(s), Some(dir)) if s.scrubbing && s.push == 0.0 => {
                (s.stick, s.dir, s.push, s.secs) = (stick, dir, push, 0.0);
            }
            (Some(_), Some(_)) => {}
            _ if !playing || over_ui => match way {
                StickPush::Sideways(dir) => {
                    out.push(KmCmd::Control(Cmd::Page(dir)));
                    self.hold(stick, Does::Page(dir), push);
                }
                StickPush::UpDown(dir) => self.hold(stick, Does::Scroll(dir), push),
            },
            (None, Some(dir)) => {
                self.seek = Some(StickSeek {
                    stick,
                    dir,
                    push,
                    scrubbing: false,
                    secs: 0.0,
                });
            }
            _ => match action.filter(|a| a.is_continuous()) {
                Some(action) => self.hold(stick, Does::Run(action), push),
                None => return false,
            },
        }
        true
    }

    /// Forgets what a VR controller's thumbstick was doing, let-go included,
    /// but for moving along the seek bar: that goes on wherever it points.
    /// With `frames` it may go on stepping frames.
    fn drop_hand_stick(&mut self, hand: usize, frames: bool) {
        let its = |t: PhysicalTrigger| matches!(t, PhysicalTrigger::Hand(b) if b.stick_hand() == Some(hand));
        self.held.retain(|h| {
            let steps = matches!(h.does, Does::Run(action) if steps_frame(action));
            !its(h.trigger) || (frames && steps)
        });
        self.seek = self.seek.filter(|s| s.scrubbing || !its(s.stick));
    }

    /// Runs VR controllers' `changes`. `menus` are the hands whose
    /// thumbsticks are for menus or for what they hold, and `drags` the one
    /// that moves the picture, whose thumbstick may only step frames.
    pub fn update_hands(
        &mut self,
        changes: &[KmEvent],
        settings: &KeyboardMouseSettings,
        playing: bool,
        menus: [bool; 2],
        drags: Option<usize>,
        dt: f32,
    ) -> Vec<KmCmd> {
        for hand in [0, 1] {
            if menus[hand] || drags == Some(hand) {
                self.drop_hand_stick(hand, !menus[hand]);
            }
        }
        let scrubbing = self.scrubbing_hand();
        let runs = |c: &HandChange| {
            let Some(hand) = c.stick_hand().filter(|_| c.push > 0.0 && !c.held) else {
                return true;
            };
            let frames = settings.does(c.bind()).is_some_and(steps_frame);
            scrubbing == Some(hand) || !(menus[hand] || (drags == Some(hand) && !frames))
        };
        let changes: Vec<KmEvent> = changes
            .iter()
            .filter(|ev| !matches!(ev, KmEvent::Hand(c) if !runs(c)))
            .cloned()
            .collect();
        self.update(&changes, settings, playing, false, 0.0, dt)
    }

    /// The hand whose thumbstick moves along the seek bar.
    fn scrubbing_hand(&self) -> Option<usize> {
        match self.seek.filter(|s| s.scrubbing)?.stick {
            PhysicalTrigger::Hand(button) => button.stick_hand(),
            _ => None,
        }
    }

    /// The hands whose thumbsticks do something here, so nothing on a menu.
    pub fn busy_hands(&self) -> [bool; 2] {
        let mut busy = [false; 2];
        let held = self.held.iter().map(|h| h.trigger);
        for trigger in held.chain(self.seek.map(|s| s.stick)) {
            if let PhysicalTrigger::Hand(button) = trigger
                && let Some(hand) = button.stick_hand()
            {
                busy[hand] = true;
            }
        }
        busy
    }

    fn let_go_seek(&mut self, stick: PhysicalTrigger, out: &mut Vec<KmCmd>) {
        let Some(s) = self.seek.as_mut().filter(|s| s.stick == stick) else {
            return;
        };
        if s.scrubbing {
            (s.push, s.secs) = (0.0, 0.0);
        } else {
            out.push(KmCmd::Control(Cmd::Seek(s.dir)));
            self.seek = None;
        }
    }

    fn go_on_seeking(&mut self, playing: bool, dt: f32, out: &mut Vec<KmCmd>) {
        let Some(s) = &mut self.seek else { return };
        s.secs += dt;
        let ended = !playing || (s.push == 0.0 && s.secs >= SCRUB_TURN);
        if s.scrubbing {
            out.push(KmCmd::Control(if ended {
                Cmd::ScrubEnd
            } else {
                Cmd::Scrub(scrub_push(s.push * s.dir as f32))
            }));
        } else if s.secs >= SCRUB_DELAY && playing {
            (s.scrubbing, s.secs) = (true, 0.0);
            out.push(KmCmd::Control(Cmd::Scrub(0.0)));
        }
        if ended {
            self.seek = None;
        }
    }
}

fn discrete_cmd(action: KeyAction, playing: bool) -> Option<KmCmd> {
    use KeyAction as A;
    Some(match action {
        A::Back => KmCmd::Control(Cmd::Back),
        A::Library => KmCmd::Control(Cmd::Menu),
        A::Passthrough => KmCmd::Control(Cmd::TogglePassthrough),
        A::ScreenFollowsYou => KmCmd::Control(Cmd::ToggleFollow),
        A::Recenter => KmCmd::Control(Cmd::Recenter),
        _ if !playing => return None,
        A::PlayPause => KmCmd::Control(Cmd::TogglePause),
        A::SeekBack => KmCmd::Control(Cmd::Seek(-1)),
        A::SeekForward => KmCmd::Control(Cmd::Seek(1)),
        A::FrameBack => KmCmd::Control(Cmd::Frame(-1)),
        A::FrameForward => KmCmd::Control(Cmd::Frame(1)),
        A::BackOneMinute => KmCmd::Control(Cmd::Skip(-1)),
        A::ForwardOneMinute => KmCmd::Control(Cmd::Skip(1)),
        A::PreviousVideo => KmCmd::Control(Cmd::Previous),
        A::NextVideo => KmCmd::Control(Cmd::Next),
        A::PreviousChapter => KmCmd::Control(Cmd::Chapter(-1)),
        A::NextChapter => KmCmd::Control(Cmd::Chapter(1)),
        A::Bookmark => KmCmd::Control(Cmd::Bookmark),
        A::AddStar => KmCmd::Control(Cmd::AddStar),
        A::SpeedDown => KmCmd::Control(Cmd::StepSpeed(-1)),
        A::SpeedUp => KmCmd::Control(Cmd::StepSpeed(1)),
        A::Mute => KmCmd::Control(Cmd::ToggleMute),
        A::Subtitles => KmCmd::Control(Cmd::ToggleSubtitles),
        A::NextAudio => KmCmd::Control(Cmd::NextAudio),
        A::TracksPanel => KmCmd::Control(Cmd::ToggleTracks),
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
    use crate::input::gamepad::PadChange;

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
        mp.update_outside_drag(f1.left_transition, false, true, false, &mut cmds);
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
        mp.update_outside_drag(f2.left_transition, false, true, false, &mut cmds);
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
        mp.update_outside_drag(f3.left_transition, false, true, false, &mut cmds);
        let f4 = mp.begin_frame(
            &hands,
            &[KmEvent::MouseMove { dx: 40.0, dy: 0.0 }],
            1.0,
            false,
        );
        mp.update_outside_drag(f4.left_transition, false, true, false, &mut cmds);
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
        mp.update_outside_drag(f5.left_transition, false, true, false, &mut cmds);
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

    /// Frames of 0.1 s with a gamepad and the default settings.
    #[derive(Default)]
    struct WithPad {
        kc: KmControls,
        settings: KeyboardMouseSettings,
        over_ui: bool,
        browsing: bool,
    }

    impl WithPad {
        fn frame(&mut self, events: &[KmEvent]) -> Vec<KmCmd> {
            let playing = !self.browsing;
            self.kc
                .update(events, &self.settings, playing, self.over_ui, 0.0, 0.1)
        }

        fn frames(&mut self, n: usize) -> Vec<KmCmd> {
            (0..n).flat_map(|_| self.frame(&[])).collect()
        }

        fn push(&mut self, button: PadButton, push: f32) -> Vec<KmCmd> {
            let held = push == 0.0;
            self.frame(&[pad(button, push, held)])
        }
    }

    fn pad(button: PadButton, push: f32, held: bool) -> KmEvent {
        KmEvent::Pad(PadChange { button, push, held })
    }

    fn control(cmd: Cmd) -> Vec<KmCmd> {
        vec![KmCmd::Control(cmd)]
    }

    #[test]
    fn a_stick_seeks_as_the_controllers_do() {
        use PadButton as B;
        let mut p = WithPad::default();
        assert!(p.push(B::RightStickRight, 0.9).is_empty());
        assert_eq!(p.push(B::RightStickRight, 0.0), control(Cmd::Seek(1)));
        assert!(p.frames(10).is_empty(), "let go soon it only skips");

        p.push(B::RightStickRight, 1.0);
        p.frames(3);
        assert_eq!(p.frames(1), control(Cmd::Scrub(1.0)));
        // The controls it brings up are no menu to it, and it can turn back.
        p.over_ui = true;
        assert_eq!(p.push(B::RightStickRight, 0.0), control(Cmd::Scrub(0.0)));
        assert_eq!(p.push(B::RightStickLeft, 1.0), control(Cmd::Scrub(-1.0)));
        assert_eq!(p.push(B::RightStickLeft, 0.0), control(Cmd::Scrub(-0.0)));
        assert_eq!(p.frames(1), control(Cmd::ScrubEnd));
        assert!(p.frames(5).is_empty());
    }

    #[test]
    fn a_stick_pages_and_scrolls_a_menu() {
        use PadButton as B;
        let mut p = WithPad::default();
        for (browsing, over_ui) in [(true, false), (false, true)] {
            (p.browsing, p.over_ui) = (browsing, over_ui);
            assert_eq!(p.push(B::LeftStickRight, 1.0), control(Cmd::Page(1)));
            assert_eq!(p.frames(5), control(Cmd::Page(1)), "held, it repeats");
            assert!(p.push(B::LeftStickRight, 0.0).is_empty());

            let scrolled = p.push(B::RightStickDown, 0.7);
            let by = -0.7 * SCROLL_SPEED * 0.1;
            assert!(matches!(scrolled[..], [KmCmd::Scroll(y)] if (y - by).abs() < 0.01));
            assert!(p.push(B::RightStickDown, 0.0).is_empty());
        }
    }

    #[test]
    fn a_stick_changes_the_volume_as_fast_as_it_is_pushed() {
        let up = |push: f32| {
            let mut p = WithPad::default();
            match p.push(PadButton::RightStickUp, push)[..] {
                [KmCmd::Control(Cmd::Volume(v))] => v,
                ref other => panic!("{other:?}"),
            }
        };
        assert!((up(1.0) - VOLUME_SPEED * 0.1).abs() < 1e-4);
        assert!((up(0.7) - 0.7 * VOLUME_SPEED * 0.1).abs() < 1e-4);
    }

    #[test]
    fn either_trigger_clicks_one_press_at_a_time() {
        use PadButton as B;
        let settings = KeyboardMouseSettings::default();
        let mut kc = KmControls::default();
        let mut click = |events: &[KmEvent]| {
            let c = kc.click(events, &settings, false);
            (c.pressed, c.held, c.released)
        };
        assert_eq!(click(&[pad(B::South, 1.0, false)]), (false, false, false));
        assert_eq!(
            click(&[pad(B::RightTrigger, 1.0, false)]),
            (true, true, false)
        );
        assert_eq!(
            click(&[pad(B::LeftTrigger, 1.0, false)]),
            (false, true, false)
        );
        assert_eq!(
            click(&[pad(B::LeftTrigger, 0.0, true)]),
            (false, true, false)
        );
        assert_eq!(
            click(&[pad(B::RightTrigger, 0.0, true)]),
            (false, false, true)
        );
    }

    #[test]
    fn a_key_or_gamepad_button_takes_the_dot_from_a_mouse_left_alone() {
        let trigger = [pad(PadButton::RightTrigger, 1.0, false)];
        let space = [KmEvent::Key {
            code: KeyCode::Space,
            mods: Modifiers::NONE,
            pressed: true,
            repeat: false,
            text: None,
        }];
        let side_button = [KmEvent::MouseButton {
            button: RawMouseButton::Other(MouseBtn::Back),
            pressed: true,
            mods: Modifiers::NONE,
        }];
        let mut mouse = MousePointer::default();
        assert!(!mouse.give_up_dot(&trigger, false), "it didn't have it");
        for (events, typing, gives_up) in [
            (&trigger, false, true),
            (&trigger, true, true),
            (&space, false, true),
            (&space, true, false),
            (&side_button, false, false),
        ] {
            mouse.active = true;
            assert_eq!(mouse.give_up_dot(events, typing), gives_up, "{events:?}");
            assert_eq!(mouse.active, !gives_up);
        }
        mouse.left_down = true;
        assert!(!mouse.give_up_dot(&trigger, false), "mid-drag");
    }

    #[test]
    fn a_click_is_the_left_button_only_where_the_mouse_points() {
        let press = Click {
            pressed: true,
            held: true,
            released: false,
        };
        let release = Click {
            released: true,
            ..Default::default()
        };
        let mut mouse = MousePointer::default();
        let mut events = Vec::new();
        mouse.click(press, &mut events);
        mouse.click(release, &mut events);
        assert!(events.is_empty());

        mouse.active = true;
        mouse.click(press, &mut events);
        mouse.active = false;
        mouse.click(release, &mut events);
        let left = |ev: &KmEvent| match ev {
            KmEvent::MouseButton { pressed, .. } => *pressed,
            other => panic!("{other:?}"),
        };
        assert_eq!(events.iter().map(left).collect::<Vec<_>>(), [true, false]);
    }
}
