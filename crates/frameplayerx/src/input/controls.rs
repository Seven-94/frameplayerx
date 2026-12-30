//! Controller input to commands. What each button and thumbstick axis does
//! comes from [`Bindings`] (remappable in Settings › Frame controller); the
//! defaults:
//!
//! | Input | Right hand | Left hand |
//! |---|---|---|
//! | Thumbstick left / right | Seek back / forward (held, moves along the seek bar until let go) | the same |
//! | Thumbstick up / down | Volume | Tilt the picture |
//! | Thumbstick press | Mute | Reset the picture |
//! | A / D-pad down | Play / pause | Play / pause |
//! | B / D-pad right | Back | Your room on / off |
//! | X / D-pad left | Previous video | Adjust panel |
//! | Y / D-pad up | Next video | Show or hide the controls |
//! | Menu / View | Library | Recenter |
//! | Bumper | Forward 1 minute | Back 1 minute |
//! | Grip + thumbstick | Left / right steps a frame, up / down raises or lowers you, or a flat screen | Left / right turns the picture, up / down zooms |
//! | Grip + X / Y | Previous / next chapter | As without the grip |
//! | Grip + A | Bookmark | As without the grip |
//! | Grip + thumbstick press | Subtitles on / off | As without the grip |
//!
//! With a hand's grip held, a button runs its grip action, or its own when
//! it has none. Fixed: the trigger clicks (on empty space it shows or hides
//! the controls), a grip takes hold of a panel, or of a flat screen while
//! the controls show, and moves it straight round you and up or down, grip
//! and trigger tilt it as it goes (or swing any picture round you), the
//! thumbstick of a hand holding something pushes it away or pulls it in,
//! both grips recenter, and a thumbstick pointed at a list pages it left /
//! right (at a slider, steps it). While the on-screen keyboard shows, two
//! more are ([`crate::input::typing_buttons`]).

use crate::input::bindings::{Axis, AxisAction, Bindings, Button, ButtonAction};
use fp_xr::Hand;
use glam::{Quat, Vec2, Vec3};

/// What the bindings asked for this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    TogglePause,
    Back,
    Menu,
    /// -1 back, +1 forward, by the seek step.
    Seek(i32),
    /// A held thumbstick moves along the seek bar: how far it is pushed,
    /// 0 to 1, back when negative.
    Scrub(f32),
    /// It was let go: play from there.
    ScrubEnd,
    /// -1 the frame before, +1 the next.
    Frame(i32),
    /// -1 back, +1 forward, by a minute.
    Skip(i32),
    /// Picture pitch change (degrees this frame; up positive).
    Pitch(f32),
    /// Picture yaw change (degrees this frame; left positive).
    Yaw(f32),
    /// Zoom change (factor delta this frame).
    Zoom(f32),
    /// Viewer height change (metres this frame; up positive).
    Height(f32),
    /// Volume change (this frame; 1.0 is full).
    Volume(f32),
    ToggleMute,
    Next,
    Previous,
    /// -1 the previous chapter or bookmark, +1 the next.
    Chapter(i32),
    Bookmark,
    /// One star more for the video, and after five none.
    AddStar,
    ToggleSubtitles,
    NextAudio,
    /// The audio and subtitles panel.
    ToggleTracks,
    /// -1 slower, +1 faster.
    StepSpeed(i32),
    ResetImage,
    /// The next preset (see [`crate::settings::Settings::next_preset`]).
    NextPreset,
    DragBegin,
    /// Degrees moved since the drag began (yaw left-positive, pitch up-positive).
    DragTo {
        yaw: f32,
        pitch: f32,
    },
    /// The grip took hold of a flat screen: it moves round you and up or
    /// down, staying upright.
    MoveBegin,
    /// Degrees the pointer turned since the move began (left-positive), and
    /// how high it pointed then and now (degrees, up-positive).
    MoveTo {
        yaw: f32,
        from: f32,
        to: f32,
    },
    /// Ends a drag or a move.
    DragEnd,
    /// The thumbstick of the hand dragging the picture, forward (positive)
    /// or back: push it away or pull it closer (see [`pushed`]).
    Push(f32),
    Recenter,
    ToggleUi,
    ToggleAdjust,
    TogglePassthrough,
    ToggleFollow,
    /// Page the pointed-at list, or step the slider: -1 back, +1 forward.
    Page(i32),
}

/// What the app knows that changes how input is read.
#[derive(Clone, Copy, Debug, Default)]
pub struct Context {
    /// The active hand points at a panel.
    pub over_ui: bool,
    /// The active hand pulled the trigger while pointing at nothing.
    pub click_outside: bool,
    /// The hand that squeezed its grip this frame while pointing at nothing.
    pub grip_outside: Option<usize>,
    /// A video is open.
    pub playing: bool,
    /// The video is on a flat screen of its own, not in a cinema, with the
    /// laser showing: a grip takes hold of it, as of a panel.
    pub movable: bool,
    /// Each hand holds a panel by its grip.
    pub holding: [bool; 2],
    /// Each hand's thumbstick, pushed sideways with its grip held, steps
    /// single frames though these bindings don't say so (see
    /// [`crate::input::hand_buttons`]).
    pub steps_frames: [bool; 2],
    pub dt: f32,
}

/// How far a trigger or grip is pulled to do something, and how little it may
/// be eased to before it stops: less, so a finger resting near the first
/// doesn't start and stop it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pull {
    from: f32,
    until: f32,
}

/// The trigger clicking, on a panel or on empty space.
pub(crate) const CLICK: Pull = Pull {
    from: 0.6,
    until: 0.45,
};
/// The trigger tilting what its grip holds.
pub(crate) const TILT: Pull = Pull {
    from: 0.7,
    until: 0.35,
};
/// The grip taking hold of something.
pub(crate) const GRIP: Pull = Pull {
    from: 0.7,
    until: 0.42,
};

impl Pull {
    pub(crate) fn begins(self, pulled: f32) -> bool {
        pulled > self.from
    }

    pub(crate) fn lasts(self, pulled: f32) -> bool {
        pulled > self.until
    }

    /// Whether it does something now, if it `did` the frame before.
    pub(crate) fn holds(self, did: bool, pulled: f32) -> bool {
        if did {
            self.lasts(pulled)
        } else {
            self.begins(pulled)
        }
    }
}

/// How fast a thumbstick tilts or turns the picture, in degrees a second.
pub(crate) const PITCH_SPEED: f32 = 30.0;
pub(crate) const YAW_SPEED: f32 = 45.0;
/// How fast a thumbstick raises or lowers the viewer, metres a second.
pub(crate) const HEIGHT_SPEED: f32 = 0.4;
/// Volume change a second at full stick.
pub(crate) const VOLUME_SPEED: f32 = 0.6;
const STICK: f32 = 0.75;
const STICK_RELEASE: f32 = 0.35;
/// Points a full push scrolls a list by each second.
pub(crate) const SCROLL_SPEED: f32 = 900.0;
/// A thumbstick that seeks skips when let go within this long, and held
/// longer moves along the seek bar.
pub(crate) const SCRUB_DELAY: f32 = 0.4;
/// How long that thumbstick can be in the middle, on its way to the other
/// side, before it counts as let go.
pub(crate) const SCRUB_TURN: f32 = 0.15;
/// Stick deflection before a continuous action (tilt, volume...) starts.
const STICK_HOLD: f32 = 0.5;
const REPEAT_DELAY: f32 = 0.5;
const REPEAT_EVERY: f32 = 0.35;
/// Thumbstick deflection before pushing or pulling what a hand holds, or
/// scrolling what it points at, starts.
pub(crate) const PUSH_DEADZONE: f32 = 0.2;
/// A full push sends what you hold this many times further each second; a
/// full pull brings it as much nearer, the same near or far.
const PUSH_PER_SECOND: f32 = 2.0;

/// What is held repeats as it goes from `from` to `to` seconds held: after
/// [`REPEAT_DELAY`], then every [`REPEAT_EVERY`].
pub(crate) fn repeats(from: f32, to: f32) -> bool {
    let fires = |t: f32| {
        if t < REPEAT_DELAY {
            -1.0
        } else {
            ((t - REPEAT_DELAY) / REPEAT_EVERY).floor()
        }
    };
    fires(to) > fires(from)
}

/// How far a thumbstick at `v` pushes along the seek bar (see
/// [`Cmd::Scrub`]).
pub(crate) fn scrub_push(v: f32) -> f32 {
    ((v.abs() - STICK_RELEASE) / (1.0 - STICK_RELEASE))
        .clamp(0.0, 1.0)
        .copysign(v)
}

/// `distance` after a thumbstick held at `stick` (forward positive) for `dt`
/// seconds pushes it away, or pulls it in.
pub(crate) fn pushed(distance: f32, stick: f32, dt: f32) -> f32 {
    if stick.abs() < PUSH_DEADZONE {
        return distance;
    }
    distance * PUSH_PER_SECOND.powf(stick * dt)
}

/// Metres to raise something `distance` metres away (along its face's
/// normal) so the spot the pointer took, `from` degrees above that normal,
/// follows it to `to` degrees.
pub(crate) fn rise(distance: f32, from: f32, to: f32) -> f32 {
    let tan = |deg: f32| deg.clamp(-80.0, 80.0).to_radians().tan();
    distance * (tan(to) - tan(from))
}

/// How hand shake is eased out of dragging the picture or a panel, as
/// toolkits do for things moved from afar: a One Euro filter (Casiez,
/// Roussel and Vogel, 2012), smoothing hard while the pointer creeps and
/// hardly at all while it sweeps. Its cut-off (Hz) at rest, and how much
/// that rises (Hz) for each degree a second the pointer turns: at 20° a
/// second it is 4 Hz, about 40 ms behind.
const STEADY_HZ: f32 = 1.0;
const STEADY_RISE: f32 = 0.15;
/// The pointer's velocity is eased too (Hz), before its speed sets the
/// cut-off.
const STEADY_SPEED_HZ: f32 = 1.0;
/// A trigger or grip this far below its recent highest is being let go: the
/// jolt of letting go no longer moves what it held. The highest falls this
/// much a second, so a hold that slowly eases off doesn't count.
const LET_GO_DROP: f32 = 0.15;
const PEAK_FALL: f32 = 1.5;

/// See [`STEADY_HZ`]. Where what the ray drags is taken, on top of the ray's
/// own steadying ([`crate::input::stabilize`]).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Steady {
    /// How far the pointer has turned since the drag began (yaw, pitch),
    /// degrees, yaw unwrapped.
    turn: Vec2,
    /// Where what it drags is taken: `turn` eased.
    at: Vec2,
    /// How fast `turn` changes, eased, degrees a second: shake back and
    /// forth averages out of it.
    velocity: Vec2,
    /// The holding trigger's or grip's highest of late (see
    /// [`LET_GO_DROP`]).
    peak: f32,
}

impl Steady {
    /// A drag held by a trigger or grip at `hold`.
    pub(crate) fn start(hold: f32) -> Steady {
        Steady {
            peak: hold,
            ..Default::default()
        }
    }

    /// Where to take what is dragged for the pointer having turned `turn`
    /// (yaw, pitch) since the drag began, with the trigger or grip holding
    /// it at `hold`; none while that is being let go.
    pub(crate) fn step(&mut self, turn: Vec2, hold: f32, dt: f32) -> Option<Vec2> {
        let turn = Vec2::new(self.turn.x + wrap(turn.x - self.turn.x), turn.y);
        self.peak = hold.max(self.peak - PEAK_FALL * dt);
        if hold < self.peak - LET_GO_DROP || dt <= 0.0 {
            self.turn = turn;
            return None;
        }
        let ease = |hz: f32| {
            let r = std::f32::consts::TAU * hz * dt;
            r / (r + 1.0)
        };
        let velocity = (turn - self.turn) / dt;
        self.velocity += ease(STEADY_SPEED_HZ) * (velocity - self.velocity);
        self.at += ease(STEADY_HZ + STEADY_RISE * self.velocity.length()) * (turn - self.at);
        self.turn = turn;
        Some(self.at)
    }
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    hand: usize,
    /// Where the hand pointed when this way of moving began.
    start: (f32, f32),
    /// Swinging the picture round you, tilting a flat screen to face you
    /// (grip and trigger), rather than moving a flat screen straight (the
    /// grip alone).
    tilts: bool,
    /// The grip took hold of a flat screen: let go of the trigger, it moves
    /// straight again.
    held: bool,
    steady: Steady,
}

impl Drag {
    fn begin(hand: usize, start: (f32, f32), tilts: bool, held: bool, h: &Hand) -> Drag {
        Drag {
            hand,
            start,
            tilts,
            held,
            steady: Steady::start(if tilts { h.trigger } else { h.squeeze }),
        }
    }
}

#[derive(Default)]
pub struct Controls {
    prev: [Hand; 2],
    /// Per hand and axis: the direction held (seeking or paging) and for how long.
    held: [[(i32, f32); 4]; 2],
    /// The hand and axis moving along the seek bar, and for how long they
    /// have been in the middle.
    scrub: Option<(usize, Axis, f32)>,
    drag: Option<Drag>,
}

/// Yaw and pitch, degrees, of a controller's pointing direction in the
/// anchor's frame (-Z forward).
pub(crate) fn angles(aim: Quat, anchor: Quat) -> (f32, f32) {
    let d = (anchor.inverse() * aim * Vec3::NEG_Z).normalize_or_zero();
    (
        (-d.x).atan2(-d.z).to_degrees(),
        d.y.clamp(-1.0, 1.0).asin().to_degrees(),
    )
}

pub(crate) fn wrap(deg: f32) -> f32 {
    (deg + 180.0).rem_euclid(360.0) - 180.0
}

fn gripping(h: &Hand) -> bool {
    GRIP.begins(h.squeeze)
}

/// Pulls the trigger of each hand holding a button set to
/// [`ButtonAction::Click`], so the button clicks, drags and tilts as the
/// trigger does.
pub fn pull_triggers(hands: &mut [Hand; 2], bindings: &Bindings) {
    for (i, h) in hands.iter_mut().enumerate() {
        let map = bindings.hand(i);
        let clicks = |b: Button| b.pressed(h) && map.action(b, gripping(h)) == ButtonAction::Click;
        if Button::ALL.into_iter().any(clicks) {
            h.trigger = 1.0;
        }
    }
}

impl Controls {
    /// The hand turning or moving the picture.
    pub fn dragging(&self) -> Option<usize> {
        self.drag.map(|d| d.hand)
    }

    pub fn update(
        &mut self,
        hands: &[Hand; 2],
        anchor: Quat,
        ctx: Context,
        bindings: &Bindings,
    ) -> Vec<Cmd> {
        let mut out = Vec::new();
        let prev = self.prev;

        // With the laser showing, a grip squeezed off the panels takes hold of
        // a flat screen, as of a panel, and moves it straight; with the
        // trigger as well it tilts. Grip, then trigger, on a hand not
        // pointing at a panel swings any picture round you.
        match self.drag {
            Some(mut d) => {
                let h = &hands[d.hand];
                let tilts = TILT.holds(d.tilts, h.trigger);
                let held = if d.held {
                    GRIP.lasts(h.squeeze)
                } else {
                    gripping(h) && tilts
                };
                if !held {
                    self.drag = None;
                    out.push(Cmd::DragEnd);
                } else if let Some((_, rot)) = h.aim {
                    let (yaw, pitch) = angles(rot, anchor);
                    if tilts != d.tilts {
                        // The other way of moving, from where it is now.
                        d = Drag::begin(d.hand, (yaw, pitch), tilts, d.held, h);
                        out.push(Cmd::DragEnd);
                        out.push(if tilts {
                            Cmd::DragBegin
                        } else {
                            Cmd::MoveBegin
                        });
                    }
                    let turn = Vec2::new(wrap(yaw - d.start.0), pitch - d.start.1);
                    let hold = if d.tilts { h.trigger } else { h.squeeze };
                    if let Some(turn) = d.steady.step(turn, hold, ctx.dt) {
                        let yaw = wrap(turn.x);
                        out.push(if d.tilts {
                            Cmd::DragTo { yaw, pitch: turn.y }
                        } else {
                            Cmd::MoveTo {
                                yaw,
                                from: d.start.1,
                                to: d.start.1 + turn.y,
                            }
                        });
                    }
                    self.drag = Some(d);
                }
            }
            None if ctx.playing => {
                let grabbed = ctx
                    .grip_outside
                    .filter(|_| ctx.movable)
                    .and_then(|i| Some((i, hands[i].aim?.1)));
                if let Some((i, rot)) = grabbed {
                    self.drag = Some(Drag::begin(i, angles(rot, anchor), false, true, &hands[i]));
                    out.push(Cmd::MoveBegin);
                } else if !ctx.over_ui {
                    for i in 0..2 {
                        let h = &hands[i];
                        if gripping(h)
                            && TILT.begins(h.trigger)
                            && !TILT.begins(prev[i].trigger)
                            && let Some((_, rot)) = h.aim
                        {
                            self.drag = Some(Drag::begin(i, angles(rot, anchor), true, false, h));
                            out.push(Cmd::DragBegin);
                            break;
                        }
                    }
                }
            }
            None => {}
        }
        let any_grip = hands.iter().any(gripping);

        let playing = ctx.playing;
        for (i, hand) in hands.iter().enumerate() {
            let map = bindings.hand(i);
            for b in Button::ALL {
                if !b.pressed(hand) || b.pressed(&prev[i]) {
                    continue;
                }
                if let Some(cmd) = button_cmd(map.action(b, gripping(hand)), playing) {
                    out.push(cmd);
                }
            }

            let s = hand.stick;
            // Moving along the seek bar, the thumbstick does nothing else
            // until let go, wherever the ray now points.
            if let Some((_, axis, middle)) = self.scrub.filter(|(hand, ..)| *hand == i) {
                self.held[i] = Default::default();
                let v = match axis {
                    Axis::StickX | Axis::GripX => s.x,
                    Axis::StickY | Axis::GripY => s.y,
                };
                let push = scrub_push(v);
                let middle = if push != 0.0 { 0.0 } else { middle + ctx.dt };
                let on = playing && middle < SCRUB_TURN;
                self.scrub = on.then_some((i, axis, middle));
                out.push(if on { Cmd::Scrub(push) } else { Cmd::ScrubEnd });
                continue;
            }
            // A hand holding something pushes it back or pulls it in, and its
            // thumbstick does nothing else meanwhile.
            let dragging = self.drag.is_some_and(|d| d.hand == i);
            if ctx.holding[i] || dragging {
                // Except for frames: the same grip off the panels takes hold
                // of a flat screen.
                let steps = self.held[i][Axis::GripX.index()];
                self.held[i] = Default::default();
                let sideways = dragging && s.x.abs() > s.y.abs();
                if sideways && ctx.steps_frames[i] {
                    continue;
                }
                if sideways && map.axis(Axis::GripX) == AxisAction::Frames {
                    self.held[i][Axis::GripX.index()] = steps;
                    if let Some(dir) = self.step(i, Axis::GripX, s.x, ctx.dt, true) {
                        out.push(Cmd::Frame(dir));
                    }
                } else if dragging && s.y.abs() > PUSH_DEADZONE {
                    out.push(Cmd::Push(s.y));
                }
                continue;
            }
            let grip = gripping(hand);
            if !grip && (!playing || ctx.over_ui) {
                // Menus: left / right pages the list pointed at, or steps the
                // slider, repeating while held (up / down scrolls, through
                // the pointer).
                if let Some(dir) = self.step(i, Axis::StickX, s.x, ctx.dt, true) {
                    out.push(Cmd::Page(dir));
                }
                continue;
            }
            let (ax, ay, other) = if grip {
                (Axis::GripX, Axis::GripY, [Axis::StickX, Axis::StickY])
            } else {
                (Axis::StickX, Axis::StickY, [Axis::GripX, Axis::GripY])
            };
            for a in other {
                self.held[i][a.index()] = (0, 0.0);
            }
            for (axis, v, cross) in [(ax, s.x, s.y), (ay, s.y, s.x)] {
                match map.axis(axis) {
                    AxisAction::Nothing => {}
                    AxisAction::Seek => out.extend(self.seek(i, axis, v, ctx.dt)),
                    AxisAction::Frames => {
                        if let Some(dir) = self.step(i, axis, v, ctx.dt, true) {
                            out.push(Cmd::Frame(dir));
                        }
                    }
                    // Continuous: only along the axis the stick mostly points.
                    action if v.abs() > STICK_HOLD && cross.abs() < v.abs() => {
                        let d = v * ctx.dt;
                        out.push(match action {
                            AxisAction::Volume => Cmd::Volume(d * VOLUME_SPEED),
                            AxisAction::Tilt => Cmd::Pitch(d * PITCH_SPEED),
                            AxisAction::Turn => Cmd::Yaw(-d * YAW_SPEED),
                            AxisAction::Height => Cmd::Height(d * HEIGHT_SPEED),
                            // Down zooms in, as in DeoVR.
                            _ => Cmd::Zoom(-d * 0.8),
                        });
                    }
                    _ => {}
                }
            }
        }

        // Both grips squeezed together recenter: the first one in has taken
        // hold of a flat screen, and puts it back.
        let both = |h: &[Hand; 2]| h.iter().all(|h| h.squeeze > 0.8 && h.trigger < 0.3);
        if both(hands) && !both(&prev) && self.drag.is_none_or(|d| d.held && !d.tilts) {
            if let Some(d) = self.drag.take() {
                out.push(Cmd::MoveTo {
                    yaw: 0.0,
                    from: d.start.1,
                    to: d.start.1,
                });
                out.push(Cmd::DragEnd);
            }
            out.push(Cmd::Recenter);
        }
        if ctx.click_outside && !any_grip && ctx.playing {
            out.push(Cmd::ToggleUi);
        }
        self.prev = *hands;
        out
    }

    /// A thumbstick that seeks, on `axis` of hand `i`: let go soon it skips,
    /// held it begins to move along the seek bar.
    fn seek(&mut self, i: usize, axis: Axis, v: f32, dt: f32) -> Option<Cmd> {
        let (was, _) = self.held[i][axis.index()];
        self.step(i, axis, v, dt, false);
        let (dir, secs) = self.held[i][axis.index()];
        if dir != was {
            return (was != 0).then_some(Cmd::Seek(was));
        }
        if dir == 0 || secs < SCRUB_DELAY || self.scrub.is_some() {
            return None;
        }
        self.scrub = Some((i, axis, 0.0));
        Some(Cmd::Scrub(0.0))
    }

    /// Edge-triggered stick direction on `axis` of hand `i`: a push fires
    /// once, and with `repeat` again while held (after a delay).
    fn step(&mut self, i: usize, axis: Axis, v: f32, dt: f32, repeat: bool) -> Option<i32> {
        let held = &mut self.held[i][axis.index()];
        let dir = if v > STICK {
            1
        } else if v < -STICK {
            -1
        } else if v.abs() < STICK_RELEASE {
            0
        } else {
            held.0
        };
        let (was, t) = *held;
        if dir == 0 {
            *held = (0, 0.0);
            return None;
        }
        if dir != was {
            *held = (dir, 0.0);
            return Some(dir);
        }
        let t2 = t + dt;
        *held = (dir, t2);
        (repeat && repeats(t, t2)).then_some(dir)
    }
}

/// The command for a pressed button, if it does anything now.
fn button_cmd(action: ButtonAction, playing: bool) -> Option<Cmd> {
    use ButtonAction as B;
    let cmd = match action {
        B::Nothing | B::Click => return None,
        B::Back => Cmd::Back,
        B::Library => Cmd::Menu,
        B::Passthrough => Cmd::TogglePassthrough,
        B::ScreenFollowsYou => Cmd::ToggleFollow,
        B::Recenter => Cmd::Recenter,
        _ if !playing => return None,
        B::PlayPause => Cmd::TogglePause,
        B::PreviousVideo => Cmd::Previous,
        B::NextVideo => Cmd::Next,
        B::SeekBack => Cmd::Seek(-1),
        B::SeekForward => Cmd::Seek(1),
        B::FrameBack => Cmd::Frame(-1),
        B::FrameForward => Cmd::Frame(1),
        B::BackOneMinute => Cmd::Skip(-1),
        B::ForwardOneMinute => Cmd::Skip(1),
        B::SpeedDown => Cmd::StepSpeed(-1),
        B::SpeedUp => Cmd::StepSpeed(1),
        B::Mute => Cmd::ToggleMute,
        B::ResetPicture => Cmd::ResetImage,
        B::ShowHideControls => Cmd::ToggleUi,
        B::AdjustPanel => Cmd::ToggleAdjust,
        B::PreviousChapter => Cmd::Chapter(-1),
        B::NextChapter => Cmd::Chapter(1),
        B::Bookmark => Cmd::Bookmark,
        B::AddStar => Cmd::AddStar,
        B::Subtitles => Cmd::ToggleSubtitles,
        B::NextAudio => Cmd::NextAudio,
        B::TracksPanel => Cmd::ToggleTracks,
        B::NextPreset => Cmd::NextPreset,
    };
    Some(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::bindings::{LEFT, RIGHT};
    use glam::Vec2;

    fn ctx(playing: bool) -> Context {
        Context {
            playing,
            dt: 0.1,
            ..Default::default()
        }
    }

    fn hands() -> [Hand; 2] {
        let mut h = [Hand::default(), Hand::default()];
        for x in &mut h {
            x.active = true;
            x.aim = Some((Vec3::ZERO, Quat::IDENTITY));
        }
        h
    }

    fn run(c: &mut Controls, h: &[Hand; 2], cx: Context) -> Vec<Cmd> {
        c.update(h, Quat::IDENTITY, cx, &Bindings::default())
    }

    /// Presses and releases one button, returning what the press did.
    fn press(hand: usize, set: fn(&mut Hand, bool), playing: bool) -> Vec<Cmd> {
        let mut c = Controls::default();
        let mut h = hands();
        set(&mut h[hand], true);
        let out = run(&mut c, &h, ctx(playing));
        assert_eq!(run(&mut c, &h, ctx(playing)), vec![], "edge only");
        set(&mut h[hand], false);
        run(&mut c, &h, ctx(playing));
        out
    }

    #[test]
    fn every_button_has_one_job() {
        type Set = fn(&mut Hand, bool);
        let cases: [(usize, Set, Cmd); 14] = [
            (RIGHT, |h, v| h.south = v, Cmd::TogglePause),
            (LEFT, |h, v| h.south = v, Cmd::TogglePause),
            (RIGHT, |h, v| h.east = v, Cmd::Back),
            (RIGHT, |h, v| h.west = v, Cmd::Previous),
            (RIGHT, |h, v| h.north = v, Cmd::Next),
            (RIGHT, |h, v| h.menu = v, Cmd::Menu),
            (RIGHT, |h, v| h.shoulder = v, Cmd::Skip(1)),
            (RIGHT, |h, v| h.stick_click = v, Cmd::ToggleMute),
            (LEFT, |h, v| h.north = v, Cmd::ToggleUi),
            (LEFT, |h, v| h.west = v, Cmd::ToggleAdjust),
            (LEFT, |h, v| h.east = v, Cmd::TogglePassthrough),
            (LEFT, |h, v| h.menu = v, Cmd::Recenter),
            (LEFT, |h, v| h.shoulder = v, Cmd::Skip(-1)),
            (LEFT, |h, v| h.stick_click = v, Cmd::ResetImage),
        ];
        for (hand, set, want) in cases {
            assert_eq!(press(hand, set, true), vec![want], "{want:?}");
        }
        // In the library only navigation works.
        assert_eq!(press(RIGHT, |h, v| h.east = v, false), vec![Cmd::Back]);
        assert_eq!(press(RIGHT, |h, v| h.menu = v, false), vec![Cmd::Menu]);
        assert_eq!(press(RIGHT, |h, v| h.south = v, false), vec![]);
        assert_eq!(press(LEFT, |h, v| h.shoulder = v, false), vec![]);
        assert_eq!(
            press(LEFT, |h, v| h.east = v, false),
            vec![Cmd::TogglePassthrough],
            "passthrough works in the library too"
        );
    }

    #[test]
    fn a_button_set_to_click_is_the_trigger() {
        let mut b = Bindings::default();
        let triggers = |h: &[Hand; 2], b: &Bindings| {
            let mut h = *h;
            pull_triggers(&mut h, b);
            h.map(|h| h.trigger)
        };
        let mut h = hands();
        h[RIGHT].shoulder = true;
        assert_eq!(triggers(&h, &b), [0.0, 0.0], "a minute forward at first");

        b.right.shoulder = ButtonAction::Click;
        assert_eq!(triggers(&h, &b), [0.0, 1.0], "its own hand's alone");
        assert_eq!(
            Controls::default().update(&h, Quat::IDENTITY, ctx(true), &b),
            vec![],
            "and nothing else"
        );
        h[RIGHT].squeeze = 1.0;
        assert_eq!(triggers(&h, &b), [0.0, 1.0], "tilting with the grip held");
        b.right.grip.shoulder = ButtonAction::Bookmark;
        assert_eq!(triggers(&h, &b), [0.0, 0.0], "its grip action instead");
        h[RIGHT].shoulder = false;
        h[RIGHT].trigger = 0.4;
        assert_eq!(triggers(&h, &b), [0.0, 0.4], "the trigger still works");
    }

    #[test]
    fn a_button_can_do_what_a_key_can() {
        let mut b = Bindings::default();
        for (action, want, always) in [
            (ButtonAction::SpeedDown, Cmd::StepSpeed(-1), false),
            (ButtonAction::SpeedUp, Cmd::StepSpeed(1), false),
            (ButtonAction::TracksPanel, Cmd::ToggleTracks, false),
            (ButtonAction::ScreenFollowsYou, Cmd::ToggleFollow, true),
        ] {
            b.right.north = action;
            let json = serde_json::to_string(&b).unwrap();
            assert_eq!(serde_json::from_str::<Bindings>(&json).unwrap(), b);
            assert_eq!(button_cmd(b.right.north, true), Some(want));
            assert_eq!(button_cmd(action, false), always.then_some(want));
        }
    }

    #[test]
    fn a_held_grip_gives_a_button_its_grip_action() {
        type Set = fn(&mut Hand, bool);
        let cases: [(Set, Cmd); 5] = [
            (|h, v| (h.squeeze, h.north) = (1.0, v), Cmd::Chapter(1)),
            (|h, v| (h.squeeze, h.west) = (1.0, v), Cmd::Chapter(-1)),
            (|h, v| (h.squeeze, h.south) = (1.0, v), Cmd::Bookmark),
            (
                |h, v| (h.squeeze, h.stick_click) = (1.0, v),
                Cmd::ToggleSubtitles,
            ),
            // None of its own: what it does alone.
            (|h, v| (h.squeeze, h.east) = (1.0, v), Cmd::Back),
        ];
        for (set, want) in cases {
            assert_eq!(press(RIGHT, set, true), vec![want], "{want:?}");
        }
        assert_eq!(
            press(LEFT, |h, v| (h.squeeze, h.west) = (1.0, v), true),
            vec![Cmd::NextPreset],
            "the left grip makes the adjust panel's button the next preset"
        );
        // The other hand's grip doesn't count.
        let mut c = Controls::default();
        let mut h = hands();
        h[LEFT].squeeze = 1.0;
        h[RIGHT].north = true;
        assert_eq!(run(&mut c, &h, ctx(true)), vec![Cmd::Next]);
    }

    #[test]
    fn either_stick_seeks_when_tapped_and_moves_along_the_bar_when_held() {
        let over = Context {
            over_ui: true,
            ..ctx(true)
        };
        for hand in [LEFT, RIGHT] {
            let mut c = Controls::default();
            let mut h = hands();
            let mut at = |c: &mut Controls, x: f32, cx: Context, frames: usize| {
                h[hand].stick = Vec2::new(x, 0.0);
                (0..frames).flat_map(|_| run(c, &h, cx)).collect::<Vec<_>>()
            };
            // Tapped, 0.3 s at 10 Hz: it skips as it is let go.
            assert_eq!(at(&mut c, 0.9, ctx(true), 3), vec![]);
            assert_eq!(at(&mut c, 0.0, ctx(true), 1), vec![Cmd::Seek(1)]);
            assert_eq!(at(&mut c, 0.0, ctx(true), 5), vec![]);
            // Held: along the bar, faster the further it is pushed, even
            // with the ray now on the controls.
            assert_eq!(at(&mut c, 1.0, ctx(true), 5), vec![Cmd::Scrub(0.0)]);
            assert_eq!(at(&mut c, 1.0, over, 1), vec![Cmd::Scrub(1.0)]);
            let half = at(&mut c, 0.5, ctx(true), 1);
            assert!(
                matches!(half[..], [Cmd::Scrub(v)] if v > 0.1 && v < 0.5),
                "{half:?}"
            );
            // Through the middle to the other side, then let go.
            assert_eq!(at(&mut c, 0.0, ctx(true), 1), vec![Cmd::Scrub(0.0)]);
            assert_eq!(at(&mut c, -1.0, ctx(true), 1), vec![Cmd::Scrub(-1.0)]);
            assert_eq!(
                at(&mut c, 0.0, ctx(true), 4),
                vec![Cmd::Scrub(0.0), Cmd::ScrubEnd]
            );
            assert_eq!(at(&mut c, -0.9, over, 1), vec![Cmd::Page(-1)]);
        }
        // The video closed under it.
        let mut c = Controls::default();
        let mut h = hands();
        h[RIGHT].stick = Vec2::new(1.0, 0.0);
        for _ in 0..6 {
            run(&mut c, &h, ctx(true));
        }
        assert_eq!(run(&mut c, &h, ctx(false)), vec![Cmd::ScrubEnd]);
    }

    #[test]
    fn right_grip_and_stick_step_frames() {
        let mut c = Controls::default();
        let mut h = hands();
        h[RIGHT].squeeze = 1.0;
        h[RIGHT].stick = Vec2::new(-0.9, 0.0);
        assert_eq!(run(&mut c, &h, ctx(true)), vec![Cmd::Frame(-1)]);
        // On a panel too: with the grip held, it doesn't page.
        let over = Context {
            over_ui: true,
            ..ctx(true)
        };
        let held: Vec<_> = (0..14).flat_map(|_| run(&mut c, &h, over)).collect();
        assert_eq!(held, vec![Cmd::Frame(-1); 3]);

        // The same grip has taken hold of a flat screen.
        let mut c = Controls::default();
        let mut h = hands();
        h[RIGHT].squeeze = 1.0;
        let flat = Context {
            movable: true,
            ..ctx(true)
        };
        let grip = Context {
            grip_outside: Some(RIGHT),
            ..flat
        };
        assert_eq!(run(&mut c, &h, grip), vec![Cmd::MoveBegin]);
        h[RIGHT].stick = Vec2::new(0.9, 0.3);
        let mut out: Vec<_> = (0..6).flat_map(|_| run(&mut c, &h, flat)).collect();
        out.retain(|c| !matches!(c, Cmd::MoveTo { .. }));
        assert_eq!(out, vec![Cmd::Frame(1); 2], "one push, one repeat");
    }

    #[test]
    fn right_stick_up_is_volume_left_is_tilt() {
        let mut c = Controls::default();
        let mut h = hands();
        h[RIGHT].stick = Vec2::new(0.0, 1.0);
        let up = run(&mut c, &h, ctx(true));
        assert!(matches!(up[..], [Cmd::Volume(d)] if d > 0.0), "{up:?}");
        h[RIGHT].stick = Vec2::ZERO;
        h[LEFT].stick = Vec2::new(0.0, -1.0);
        let down = run(&mut c, &h, ctx(true));
        assert!(matches!(down[..], [Cmd::Pitch(d)] if d < 0.0), "{down:?}");
        // Pointing at a menu, up/down scrolls it instead (through the pointer).
        let over = Context {
            over_ui: true,
            ..ctx(true)
        };
        assert_eq!(run(&mut c, &h, over), vec![]);
    }

    #[test]
    fn left_grip_and_stick_turn_and_zoom() {
        let mut c = Controls::default();
        let mut h = hands();
        h[LEFT].squeeze = 1.0;
        h[LEFT].stick = Vec2::new(0.9, 0.0);
        let turn = run(&mut c, &h, ctx(true));
        assert!(
            matches!(turn[..], [Cmd::Yaw(d)] if d < 0.0),
            "right turns it right: {turn:?}"
        );
        h[LEFT].stick = Vec2::new(0.0, -1.0);
        let z = run(&mut c, &h, ctx(true));
        assert!(
            matches!(z[..], [Cmd::Zoom(d)] if d > 0.0),
            "down zooms in: {z:?}"
        );
        // The right grip + stick: up raises you.
        let mut h = hands();
        h[RIGHT].squeeze = 1.0;
        h[RIGHT].stick = Vec2::new(0.0, 0.9);
        let up = run(&mut Controls::default(), &h, ctx(true));
        assert!(matches!(up[..], [Cmd::Height(d)] if d > 0.0), "{up:?}");
    }

    #[test]
    fn remapped_buttons_and_axes_follow_the_bindings() {
        let mut b = Bindings::default();
        b.right.south = ButtonAction::NextVideo;
        b.left.stick_x = AxisAction::Turn;
        b.right.stick_y = AxisAction::Nothing;
        let mut c = Controls::default();
        let mut h = hands();
        h[RIGHT].south = true;
        assert_eq!(c.update(&h, Quat::IDENTITY, ctx(true), &b), vec![Cmd::Next]);
        let mut h = hands();
        h[LEFT].stick = Vec2::new(-0.9, 0.0);
        h[RIGHT].stick = Vec2::new(0.0, 0.9);
        let out = c.update(&h, Quat::IDENTITY, ctx(true), &b);
        assert!(
            matches!(out[..], [Cmd::Yaw(d)] if d > 0.0),
            "left turns left: {out:?}"
        );
        // Pointed at a menu, the stick pages whatever it is bound to.
        let over = Context {
            over_ui: true,
            ..ctx(true)
        };
        let mut c = Controls::default();
        assert_eq!(c.update(&h, Quat::IDENTITY, over, &b), vec![Cmd::Page(-1)]);
    }

    #[test]
    fn grip_trigger_drags_the_dome() {
        let mut c = Controls::default();
        let mut h = hands();
        h[1].squeeze = 1.0;
        assert_eq!(run(&mut c, &h, ctx(true)), vec![]);
        h[1].trigger = 1.0;
        let click = Context {
            click_outside: true,
            ..ctx(true)
        };
        assert_eq!(
            run(&mut c, &h, click),
            vec![Cmd::DragBegin],
            "no UI toggle while gripping"
        );
        // Point 20 degrees to the right and 10 up: steadied, it gets there.
        h[1].aim = aim(-20.0, 10.0);
        let mut last = Vec::new();
        for _ in 0..20 {
            last = run(&mut c, &h, ctx(true));
        }
        match last[..] {
            [Cmd::DragTo { yaw, pitch }] => {
                assert!(
                    (yaw + 20.0).abs() < 0.01 && (pitch - 10.0).abs() < 0.01,
                    "{yaw} {pitch}"
                );
            }
            ref o => panic!("{o:?}"),
        }
        h[1].trigger = 0.0;
        assert_eq!(run(&mut c, &h, ctx(true)), vec![Cmd::DragEnd]);
    }

    #[test]
    fn both_grips_recenter_and_empty_clicks_toggle() {
        let mut c = Controls::default();
        let mut h = hands();
        h[0].squeeze = 1.0;
        h[1].squeeze = 1.0;
        assert_eq!(run(&mut c, &h, ctx(false)), vec![Cmd::Recenter]);
        let mut h = hands();
        h[1].trigger = 1.0;
        let click = Context {
            click_outside: true,
            ..ctx(true)
        };
        assert_eq!(run(&mut c, &h, click), vec![Cmd::ToggleUi]);
    }

    /// Aimed `yaw` degrees left and `pitch` up.
    fn aim(yaw: f32, pitch: f32) -> Option<(Vec3, Quat)> {
        let q = Quat::from_euler(
            glam::EulerRot::YXZ,
            yaw.to_radians(),
            pitch.to_radians(),
            0.0,
        );
        Some((Vec3::ZERO, q))
    }

    #[test]
    fn the_grip_moves_a_flat_screen_straight_and_with_the_trigger_tilts_it() {
        let flat = Context {
            movable: true,
            ..ctx(true)
        };
        let grip = Context {
            grip_outside: Some(RIGHT),
            ..flat
        };
        // The trigger alone clicks at once, as on any picture.
        let mut c = Controls::default();
        let mut h = hands();
        h[RIGHT].trigger = 1.0;
        let pressed = Context {
            click_outside: true,
            ..flat
        };
        assert_eq!(run(&mut c, &h, pressed), vec![Cmd::ToggleUi]);

        // The grip takes hold, and moved up and round, the screen settles
        // under the pointer.
        let mut c = Controls::default();
        let mut h = hands();
        h[RIGHT].aim = aim(0.0, 10.0);
        h[RIGHT].squeeze = 1.0;
        assert_eq!(run(&mut c, &h, grip), vec![Cmd::MoveBegin]);
        h[RIGHT].aim = aim(-1.0, 15.0);
        let mut last = Vec::new();
        for _ in 0..20 {
            last = run(&mut c, &h, flat);
        }
        match last[..] {
            [Cmd::MoveTo { yaw, from, to }] => assert!(
                (yaw + 1.0).abs() < 0.01 && (from - 10.0).abs() < 0.01 && (to - 15.0).abs() < 0.01,
                "{yaw} {from} {to}"
            ),
            ref o => panic!("{o:?}"),
        }
        // The trigger as well tilts it from where it is; let go, it moves
        // straight again.
        h[RIGHT].trigger = 1.0;
        let out = run(&mut c, &h, flat);
        assert!(
            matches!(out[..], [Cmd::DragEnd, Cmd::DragBegin, Cmd::DragTo { .. }]),
            "{out:?}"
        );
        h[RIGHT].trigger = 0.0;
        let out = run(&mut c, &h, flat);
        assert!(
            matches!(out[..], [Cmd::DragEnd, Cmd::MoveBegin, Cmd::MoveTo { .. }]),
            "{out:?}"
        );
        h[RIGHT].squeeze = 0.0;
        assert_eq!(run(&mut c, &h, flat), vec![Cmd::DragEnd]);

        // With the controls hidden there is no laser, and a grip takes
        // nothing.
        let mut c = Controls::default();
        let mut h = hands();
        h[RIGHT].squeeze = 1.0;
        let hidden = Context {
            movable: false,
            ..grip
        };
        assert_eq!(run(&mut c, &h, hidden), vec![]);

        // Both grips squeezed together recenter, and the screen the first
        // took is put back.
        let mut c = Controls::default();
        let mut h = hands();
        h[RIGHT].squeeze = 1.0;
        run(&mut c, &h, grip);
        h[RIGHT].aim = aim(3.0, 3.0);
        h[LEFT].squeeze = 1.0;
        let out = run(&mut c, &h, flat);
        let back = Cmd::MoveTo {
            yaw: 0.0,
            from: 0.0,
            to: 0.0,
        };
        assert!(
            out.ends_with(&[back, Cmd::DragEnd, Cmd::Recenter]),
            "{out:?}"
        );
    }

    /// Where a swing took the picture this frame (yaw), if it did.
    fn swung(out: &[Cmd]) -> Option<f32> {
        out.iter().find_map(|c| match c {
            Cmd::DragTo { yaw, .. } => Some(*yaw),
            _ => None,
        })
    }

    #[test]
    fn a_drag_is_steadied_and_let_go_without_a_jolt() {
        let swing = Context {
            dt: 1.0 / 90.0,
            ..ctx(true)
        };
        let begin = |h: &mut [Hand; 2]| {
            let mut c = Controls::default();
            h[RIGHT].squeeze = 1.0;
            h[RIGHT].trigger = 1.0;
            assert_eq!(run(&mut c, h, swing), vec![Cmd::DragBegin]);
            c
        };
        let mut h = hands();
        let follow = |c: &mut Controls, h: &[Hand; 2]| swung(&run(c, h, swing));

        // Half a degree of shake either way each frame hardly shows.
        let mut c = begin(&mut h);
        let mut worst = 0f32;
        for i in 0..90 {
            h[RIGHT].aim = aim(if i % 2 == 0 { 0.5 } else { -0.5 }, 0.0);
            let yaw = follow(&mut c, &h).expect("follows");
            if i >= 45 {
                worst = worst.max(yaw.abs());
            }
        }
        assert!(worst < 0.1, "{worst}");

        // A sweep of 30° a second is followed about a degree behind, and
        // settles under the pointer when it stops.
        let mut h = hands();
        let mut c = begin(&mut h);
        let mut yaw = 0.0;
        for i in 1..=90 {
            h[RIGHT].aim = aim(i as f32 / 3.0, 0.0);
            yaw = follow(&mut c, &h).expect("follows");
        }
        assert!(yaw < 30.0 && yaw > 28.5, "{yaw}");
        for _ in 0..45 {
            yaw = follow(&mut c, &h).expect("follows");
        }
        assert!((yaw - 30.0).abs() < 0.05, "{yaw}");

        // Swung round behind you, it goes the short way, not back round.
        let mut h = hands();
        let mut c = begin(&mut h);
        let mut last = 0.0;
        for i in 1..=100 {
            h[RIGHT].aim = aim(-2.0 * i as f32, 0.0);
            let yaw = follow(&mut c, &h).expect("follows");
            assert!(wrap(yaw - last).abs() < 20.0, "{last} then {yaw}");
            last = yaw;
        }
        for _ in 0..90 {
            last = follow(&mut c, &h).expect("follows");
        }
        assert!((last - 160.0).abs() < 0.05, "{last}");

        // Let go, the trigger's fall jolts the pointer: the picture stays.
        let mut h = hands();
        let mut c = begin(&mut h);
        for _ in 0..45 {
            follow(&mut c, &h);
        }
        h[RIGHT].trigger = 0.8;
        h[RIGHT].aim = aim(1.0, -1.0);
        assert_eq!(follow(&mut c, &h), None);
        h[RIGHT].trigger = 0.5;
        h[RIGHT].aim = aim(1.5, -1.5);
        assert_eq!(follow(&mut c, &h), None);
        h[RIGHT].trigger = 0.2;
        assert_eq!(run(&mut c, &h, swing), vec![Cmd::DragEnd]);

        // Easing off the trigger slowly isn't letting go.
        let mut h = hands();
        let mut c = begin(&mut h);
        for i in 0..90 {
            h[RIGHT].trigger = 1.0 - 0.3 * i as f32 / 90.0;
            h[RIGHT].aim = aim(i as f32 / 9.0, 0.0);
            assert!(follow(&mut c, &h).is_some(), "frame {i}");
        }
    }

    #[test]
    fn a_held_screen_or_panel_takes_its_hands_thumbstick() {
        let flat = Context {
            movable: true,
            ..ctx(true)
        };
        let mut c = Controls::default();
        let mut h = hands();
        h[RIGHT].squeeze = 1.0;
        let grip = Context {
            grip_outside: Some(RIGHT),
            ..flat
        };
        assert_eq!(run(&mut c, &h, grip), vec![Cmd::MoveBegin]);
        // Forward pushes it, and doesn't raise you, change the volume or
        // seek.
        h[RIGHT].stick = Vec2::new(0.3, 0.9);
        let out = run(&mut c, &h, flat);
        assert!(out.contains(&Cmd::Push(0.9)), "{out:?}");
        assert!(
            !out.iter()
                .any(|c| matches!(c, Cmd::Height(_) | Cmd::Volume(_) | Cmd::Seek(_))),
            "{out:?}"
        );
        // The other hand's thumbstick works as ever.
        h[LEFT].stick = Vec2::new(0.0, 1.0);
        let out = run(&mut c, &h, flat);
        assert!(out.iter().any(|c| matches!(c, Cmd::Pitch(_))), "{out:?}");

        // Holding a panel with the right grip: up no longer raises you; the
        // app pushes the panel itself.
        let mut h = hands();
        h[RIGHT].squeeze = 1.0;
        h[RIGHT].stick = Vec2::new(0.0, 0.9);
        let holding = Context {
            holding: [false, true],
            ..ctx(true)
        };
        assert_eq!(run(&mut Controls::default(), &h, holding), vec![]);
    }

    #[test]
    fn a_moved_screen_keeps_the_spot_taken_under_the_pointer() {
        // 4 m away, the pointer from level to 45° up: 4 m higher.
        assert!((rise(4.0, 0.0, 45.0) - 4.0).abs() < 1e-4);
        assert_eq!(rise(4.0, 10.0, 10.0), 0.0);
        assert!(rise(4.0, 5.0, -5.0) < 0.0);
        // Pointing straight up doesn't send it off for ever.
        assert!(rise(4.0, 0.0, 90.0).is_finite());
    }

    #[test]
    fn a_full_push_doubles_the_distance_a_second() {
        assert_eq!(pushed(4.0, 0.1, 1.0), 4.0, "a resting thumbstick");
        assert!((pushed(4.0, 1.0, 1.0) - 8.0).abs() < 1e-4);
        assert!((pushed(4.0, -1.0, 0.5) - 4.0 / 2f32.sqrt()).abs() < 1e-4);
    }
}
