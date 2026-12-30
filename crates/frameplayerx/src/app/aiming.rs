//! What points at the panels, the controllers, the head or a mouse, and
//! where its presses go.

use super::{App, BAR, FrameInput, MAIN};
use crate::input::bindings::LEFT;
use crate::input::controls::pull_triggers;
use crate::input::evdev::KmEvent;
use crate::input::hands_free::{self, HeadPointer};
use crate::input::mouse::{MouseFrame, MousePointer};
use crate::input::stabilize::AimStabilizer;
use fp_xr::Controllers;
use glam::{Mat4, Quat, Vec3};

/// How the hands are steadied, and how the head and the mouse point.
#[derive(Default)]
pub(super) struct Aiming {
    steady: AimStabilizer,
    head: HeadPointer,
    /// The head can point, as the panels last heard: with hands-free
    /// navigation, or Point with your head and something to click with.
    head_ui: bool,
    pub(super) mouse: MousePointer,
}

/// What points this frame, if not the hands.
#[derive(Clone, Copy)]
pub(super) struct Aimed {
    /// The head's ray, while it points.
    pub(super) head: Option<(Vec3, Quat)>,
    pub(super) mouse: MouseFrame,
}

impl Aiming {
    pub(super) fn recentred(&mut self) {
        self.mouse.reseed_on_recenter();
        self.steady.reset();
    }
}

impl App {
    /// Steadies the hands' rays, takes the buttons that type while the
    /// on-screen keyboard shows, and pulls the triggers other buttons stand
    /// for.
    pub(super) fn steady_hands(&mut self, input: &mut FrameInput) {
        let reach = [0, 1].map(|i| self.pointer.reach(i));
        self.aiming.steady.apply(&mut input.hands, reach, input.dt);
        // A tracked hand's grip is how far its fingers curl, as they do to
        // point: it doesn't grab.
        for hand in input.hands.iter_mut().filter(|h| h.tracked) {
            hand.squeeze = 0.0;
        }
        self.delete_with_button(&mut input.hands, input.dt);
        if self.ui.controllers == Controllers::Frame {
            pull_triggers(&mut input.hands, &self.settings.controls);
        } else {
            self.read_hand_buttons(&mut input.hands);
        }
        self.hold_shift(&mut input.hands[LEFT]);
    }

    /// Whether the head or the mouse points, and what a click does there.
    pub(super) fn aim(&mut self, input: &mut FrameInput, km_events: &mut Vec<KmEvent>) -> Aimed {
        let settings = &self.settings.keyboard_mouse;
        let hands_free = self.settings.hands_free;
        let status = &self.ui.km.status;
        let head_ui =
            hands_free || (settings.point_with_head && (status.keys || status.gamepad.is_some()));
        self.km.click = if self.ui.km.listening.is_some() {
            Default::default()
        } else {
            let typing = self.keyboard_target().is_some();
            // The press that brings the dot back from the mouse clicks
            // nothing: what it would land on wasn't being pointed at.
            if head_ui && !hands_free && self.aiming.mouse.give_up_dot(km_events, typing) {
                self.aiming.head.take_over();
                self.km.controls.drop_click();
                Default::default()
            } else {
                self.km.controls.click(km_events, settings, typing)
            }
        };
        self.aiming.mouse.click(self.km.click, km_events);
        let mouse = self.aiming.mouse.begin_frame(
            &input.hands,
            km_events,
            self.settings.keyboard_mouse.pointer_speed,
            self.settings.keyboard_mouse.natural_scroll,
        );
        if head_ui != self.aiming.head_ui {
            self.aiming.head_ui = head_ui;
            for panel in self.panels.iter_mut() {
                hands_free::set_enabled(&panel.ctx, head_ui);
                panel.request_repaint();
            }
        }
        // Hands-free, nothing but time gives the dot back from the mouse.
        let mouse_points = mouse.busy || (mouse.active && !hands_free);
        let head = self.aiming.head.aim(
            input.head_aim.filter(|_| head_ui),
            &input.hands,
            self.pointer.pressed().is_some()
                || self.placement.held_by().is_some()
                || self.aiming.mouse.is_dragging_panel()
                || mouse_points,
            input.dt,
        );
        // A click where a controller's dot is, or with none of the three
        // pointing, is a trigger pulled.
        if self.km.click.held && head.is_none() && !mouse.active {
            input.hands[self.pointer.active].trigger = 1.0;
        }
        Aimed { head, mouse }
    }

    /// Pointer rays (or the head's, or the mouse's, as `aimed`) to panel
    /// events, grips moving panels, and controller / keyboard commands, adding
    /// the haptic pulses to play to `buzz`; returns the panel and point the
    /// head's dot is on.
    pub(super) fn route_input(
        &mut self,
        input: &FrameInput,
        anchor: Mat4,
        aimed: Aimed,
        km_events: &[KmEvent],
        buzz: &mut Vec<(usize, f32, i64)>,
    ) -> Option<(usize, egui::Pos2)> {
        self.pointer.rays_shown = self.panels.any_ui();
        self.screen.hide_bracket();
        self.pointer.screen_reach = [None; 2];
        let pressing = self.aiming.head.send_click(&mut self.panels.pointable());
        if let Some(head) = aimed.head {
            self.aiming.mouse.deactivate();
            let hit = self
                .pointer
                .route_head(&mut self.panels.pointable(), head, !pressing);
            let click_outside = self.km.click.pressed && hit.is_none();
            self.controller(input, hit.is_some(), (click_outside, None), anchor, buzz);
            self.keyboard_and_mouse(input, km_events, Vec::new(), hit.is_some(), 0.0, buzz);
            return hit;
        }
        let mouse = aimed.mouse;
        if mouse.active {
            let default_target = if self.panels[MAIN].visible {
                Some(self.panels[MAIN].pose)
            } else if self.panels[BAR].visible {
                Some(self.panels[BAR].pose)
            } else {
                None
            };
            let ray = self.aiming.mouse.ray(anchor, default_target);
            let routed = self.pointer.route_mouse(
                &mut self.panels.pointable(),
                ray,
                mouse.left_transition,
                mouse.alt_held,
                mouse.wheel_lines,
            );
            self.move_panel_with_mouse(routed.grab, ray.1, anchor);
            let over_ui = routed.over_ui || self.aiming.mouse.is_dragging_panel();
            if mouse.busy && over_ui {
                self.activity.note();
            }
            let mut outside_cmds = Vec::new();
            self.aiming.mouse.update_outside_drag(
                mouse.left_transition,
                over_ui,
                self.playback.is_some(),
                self.screen_movable(),
                &mut outside_cmds,
            );
            self.controller(input, over_ui, (false, None), anchor, buzz);
            self.keyboard_and_mouse(
                input,
                km_events,
                outside_cmds,
                over_ui,
                mouse.raw_wheel_dy,
                buzz,
            );
            return None;
        }
        let routed = self
            .pointer
            .route(&mut self.panels.pointable(), &input.hands, input.dt);
        self.move_panels(routed.grab, &input.hands, anchor, input.dt, buzz);
        if let Some(hand) = routed.pressed {
            buzz.push((hand, 0.2, 8));
        }
        let grip_outside =
            self.resize_screen(routed.grip_outside, &input.hands, anchor, input.dt, buzz);
        let over_ui =
            routed.over_ui || self.placement.held_by().is_some() || self.screen.held_by().is_some();
        let outside = (routed.click_outside, grip_outside);
        self.controller(input, over_ui, outside, anchor, buzz);
        // A gamepad's stick isn't for what a controller put down points at.
        let over_ui = over_ui && self.aiming.head.controllers_used();
        self.keyboard_and_mouse(input, km_events, Vec::new(), over_ui, 0.0, buzz);
        None
    }

    /// Presses what the head's dot is on (`hit`) at a click and, hands-free,
    /// counts its hold there, now that the panel's pass has seen it. A hold
    /// or a press there keeps the controls up, as does the dot moving on them
    /// when nothing counts holds.
    pub(super) fn hold_head(
        &mut self,
        head: Option<(Vec3, Quat)>,
        hit: Option<(usize, egui::Pos2)>,
        dt: f32,
    ) {
        let panels = &mut self.panels.pointable();
        let Some(head) = head else {
            self.aiming.head.reset(panels);
            return;
        };
        let clicked = hit.filter(|_| self.km.click.pressed);
        if let Some(hit) = clicked {
            self.aiming.head.press(panels, head, hit);
        }
        let used = if self.settings.hands_free {
            let secs = self.settings.hands_free_hold_secs;
            self.aiming.head.hold(panels, head, hit, dt, secs) || self.aiming.head.holding()
        } else {
            self.aiming.head.reset(panels);
            self.aiming.head.moved(head) && hit.is_some()
        };
        if clicked.is_some() || used {
            self.activity.note();
        }
    }
}
