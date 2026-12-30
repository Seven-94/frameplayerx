//! Settings › Input devices: connected device status, mouse sensitivity and
//! scroll wheel behaviour, and remappable keyboard, mouse and gamepad
//! shortcuts, with the buttons of VR controllers other than the Frame's.

use super::theme::{self, Weight};
use super::widgets::{self, Kind};
use super::{View, icons};
use crate::input::hand_buttons;
use crate::input::km_bindings::{
    DEFAULT_POINTER_SPEED, InputBind, KeyAction, KeyboardMouseSettings, MAX_BINDS_PER_ACTION,
    POINTER_SPEED_RANGE, Section, WheelAction,
};
use egui::{RichText, Vec2};
use fp_xr::Controllers;

/// Settings › Input devices.
#[derive(Default)]
pub struct State {
    /// The action waiting for a key or button.
    pub listening: Option<KeyAction>,
    /// Connected keyboards, mice and gamepads as last polled.
    pub status: crate::input::evdev::DeviceStatus,
}

pub fn input_devices(ui: &mut egui::Ui, v: &mut View) {
    heading(ui, tr!("settings-km-devices"));
    // The Frame's own controllers have their own page.
    let hands = Some(v.state.controllers).filter(|&c| c != Controllers::Frame);
    let names = v.state.button_names();
    let status = &v.state.km.status;
    let mut connected = status.connected.clone();
    connected.extend(hands.map(|c| {
        let name = hand_buttons::name(c);
        tr!("hand-controllers", name = name)
    }));
    let status_line = if status.connected.is_empty() && !status.denied.is_empty() {
        let devices = status.denied.join(", ");
        (
            tr!("settings-km-permission", devices = devices),
            theme::WARN,
        )
    } else if !connected.is_empty() {
        let devices = connected.join(", ");
        (
            tr!("settings-km-connected", devices = devices),
            theme::TEXT_2,
        )
    } else {
        (tr!("settings-km-none").to_string(), theme::TEXT_3)
    };
    ui.label(
        RichText::new(status_line.0)
            .font(theme::font(Weight::Regular, 15.0))
            .color(status_line.1),
    );

    let gamepad = status.gamepad;
    let hands_free = v.settings.hands_free;
    let km = &mut v.settings.keyboard_mouse;
    heading(ui, tr!("settings-km-keys"));
    widgets::rows(ui, |r| {
        let desc = if hands_free {
            tr!("settings-km-head-hands-free")
        } else {
            tr!("settings-km-head-desc")
        };
        r.row(tr!("settings-km-head"), Some(desc), |ui| {
            ui.add_enabled_ui(!hands_free, |ui| {
                widgets::switch(ui, &mut km.point_with_head);
            });
        });
    });

    heading(ui, tr!("settings-km-mouse"));
    widgets::rows(ui, |r| {
        r.slider(
            tr!("settings-km-pointer-speed"),
            Some(tr!("settings-km-pointer-speed-desc")),
            &mut km.pointer_speed,
            POINTER_SPEED_RANGE,
            DEFAULT_POINTER_SPEED,
            "×",
            2,
        );
        r.row_with(
            tr!("settings-km-wheel-video"),
            Some(tr!("settings-km-wheel-video-desc")),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                    for choice in WheelAction::ALL {
                        if widgets::chip(ui, choice.label(), km.wheel_action == choice).clicked() {
                            km.wheel_action = choice;
                        }
                    }
                });
            },
            |_| {},
        );
        r.switch(
            tr!("settings-km-natural-scroll"),
            Some(tr!("settings-km-natural-scroll-desc")),
            &mut km.natural_scroll,
        );
    });

    heading(ui, tr!("settings-controls-fixed"));
    widgets::rows(ui, |r| {
        if let Some(controllers) = hands {
            super::settings::fixed_controls(r, controllers);
        }
        for (k, d) in [
            (tr!("settings-km-left-click"), tr!("settings-trigger-desc")),
            (
                tr!("settings-km-left-drag"),
                tr!("settings-km-left-drag-desc"),
            ),
            (
                tr!("settings-km-alt-drag"),
                tr!("settings-km-alt-drag-desc"),
            ),
        ] {
            r.info(k, d);
        }
        if gamepad.is_some() && hands.is_none() {
            r.info(
                tr!("settings-pointing-menu"),
                tr!("settings-pointing-menu-desc"),
            );
            r.info(
                tr!("settings-pointing-slider"),
                tr!("settings-pointing-slider-desc"),
            );
        }
    });

    for section in Section::ALL {
        heading(ui, section.heading());
        widgets::rows(ui, |r| {
            for action in KeyAction::ALL
                .into_iter()
                .filter(|a| a.section() == section)
            {
                let listening = v.state.km.listening == Some(action);
                let pads = gamepad.map_or(&[][..], |_| km.pads(action));
                let on_hands = hands.map_or(&[][..], |_| km.hands(action));
                let mut binds = [km.binds(action), pads, on_hands].concat();
                // One of its defaults can be another action's, or a button
                // these controllers don't have.
                binds.retain(|&b| {
                    let there = !matches!(b, InputBind::Hand { button, .. }
                        if !button.is_on(names.controllers));
                    there && km.action_for(b) == Some(action)
                });
                let room = km.binds(action).len() < MAX_BINDS_PER_ACTION
                    || (gamepad.is_some() && pads.len() < MAX_BINDS_PER_ACTION)
                    || (hands.is_some() && on_hands.len() < MAX_BINDS_PER_ACTION);
                let mut to_remove = None;
                let mut toggle_listen = false;
                r.row_with(
                    action.label(),
                    None,
                    |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                            if binds.is_empty() && !listening {
                                ui.label(
                                    RichText::new(tr!("settings-km-unbound"))
                                        .font(theme::font(Weight::Regular, 15.0))
                                        .color(theme::TEXT_3),
                                );
                            }
                            for bind in &binds {
                                let name = bind.label(names);
                                // A keyboard, a gamepad and a VR controller
                                // each have an A.
                                let of = match bind {
                                    InputBind::Pad { .. } => {
                                        format!("{} ", icons::GAME_CONTROLLER)
                                    }
                                    InputBind::Hand { .. } => {
                                        format!("{} ", icons::VIRTUAL_REALITY)
                                    }
                                    _ => String::new(),
                                };
                                let label = format!("{of}{name}  {}", icons::X);
                                if widgets::chip(ui, &label, false).clicked() {
                                    to_remove = Some(*bind);
                                }
                            }
                            if listening {
                                let prompt = RichText::new(tr!("settings-km-press-any"))
                                    .font(theme::font(Weight::Medium, 15.0))
                                    .color(theme::ACCENT_HOVER);
                                // On a line of its own rather than broken
                                // after the last chip.
                                ui.add(egui::Label::new(prompt).extend());
                            }
                        });
                    },
                    |ui| {
                        if listening {
                            if widgets::button_sized(
                                ui,
                                Some(icons::X),
                                tr!("common-cancel"),
                                Kind::Primary,
                                40.0,
                            )
                            .clicked()
                            {
                                toggle_listen = true;
                            }
                        } else if room
                            && widgets::button_sized(
                                ui,
                                Some(icons::PLUS),
                                tr!("common-add"),
                                Kind::Secondary,
                                40.0,
                            )
                            .clicked()
                        {
                            toggle_listen = true;
                        }
                    },
                );
                if let Some(bind) = to_remove {
                    km.unbind(action, bind);
                    if listening {
                        v.state.km.listening = None;
                    }
                }
                if toggle_listen {
                    v.state.km.listening = if listening { None } else { Some(action) };
                }
            }
        });
    }

    ui.add_space(6.0);
    ui.add_enabled_ui(!km.is_default(), |ui| {
        if widgets::button(
            ui,
            Some(icons::ARROW_COUNTER_CLOCKWISE),
            tr!("settings-reset-controls"),
            Kind::Secondary,
        )
        .clicked()
        {
            *km = KeyboardMouseSettings::default();
            v.state.km.listening = None;
        }
    });
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(12.0);
    widgets::section_label(ui, text);
}
