//! Settings › Controls › Keyboard and mouse: connected device status, mouse
//! sensitivity and scroll wheel behaviour, and remappable keyboard/mouse
//! shortcuts.

use super::theme::{self, Weight};
use super::widgets::{self, Kind};
use super::{View, icons};
use crate::km_bindings::{
    DEFAULT_POINTER_SPEED, KeyAction, KeyboardMouseSettings, MAX_BINDS_PER_ACTION,
    POINTER_SPEED_RANGE, Section, WheelAction,
};
use egui::{RichText, Vec2};

pub fn keyboard_mouse(ui: &mut egui::Ui, v: &mut View) {
    heading(ui, tr!("settings-km-devices"));
    let status = &v.state.km_status;
    let status_line = if !status.connected.is_empty() {
        let devices = status.connected.join(", ");
        (
            tr!("settings-km-connected", devices = devices),
            theme::TEXT_2,
        )
    } else if !status.denied.is_empty() {
        let devices = status.denied.join(", ");
        (
            tr!("settings-km-permission", devices = devices),
            theme::WARN,
        )
    } else {
        (tr!("settings-km-none").to_string(), theme::TEXT_3)
    };
    ui.label(
        RichText::new(status_line.0)
            .font(theme::font(Weight::Regular, 15.0))
            .color(status_line.1),
    );

    let km = &mut v.settings.keyboard_mouse;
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
        for (k, d) in [
            (tr!("settings-km-left-click"), tr!("settings-trigger-desc")),
            (
                tr!("settings-km-left-drag"),
                tr!("settings-grip-trigger-desc"),
            ),
            (
                tr!("settings-km-alt-drag"),
                tr!("settings-km-alt-drag-desc"),
            ),
        ] {
            r.row(k, None, |ui| {
                ui.label(RichText::new(d).color(theme::TEXT_2));
            });
        }
    });

    for section in Section::ALL {
        heading(ui, section.heading());
        widgets::rows(ui, |r| {
            for action in KeyAction::ALL
                .into_iter()
                .filter(|a| a.section() == section)
            {
                let listening = v.state.km_listening == Some(action);
                let binds = km.binds(action).to_vec();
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
                                let label = format!("{}  {}", bind.label(), icons::X);
                                if widgets::chip(ui, &label, false).clicked() {
                                    to_remove = Some(*bind);
                                }
                            }
                            if listening {
                                ui.label(
                                    RichText::new(tr!("settings-km-press-input"))
                                        .font(theme::font(Weight::Medium, 15.0))
                                        .color(theme::ACCENT_HOVER),
                                );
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
                        } else if binds.len() < MAX_BINDS_PER_ACTION
                            && widgets::button_sized(
                                ui,
                                Some(icons::PLUS),
                                tr!("settings-km-bind"),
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
                        v.state.km_listening = None;
                    }
                }
                if toggle_listen {
                    v.state.km_listening = if listening { None } else { Some(action) };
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
            v.state.km_listening = None;
        }
    });
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(12.0);
    widgets::section_label(ui, text);
}
