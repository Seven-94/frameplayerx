//! A source's PIN: locking and unlocking it, and setting one.

use super::keyboard::latin_field;
use super::theme::{self, Weight};
use super::widgets::{self, Kind, Tip};
use super::{Screen, SourceAction, View, icons};
use egui::RichText;

/// The PIN form of the Sources page.
#[derive(Default)]
pub struct PinForm {
    pub source: String,
    /// The source's name, for the title.
    pub name: String,
    /// Setting a new PIN (entered twice); else unlocking.
    pub set: bool,
    pub pin: String,
    pub confirm: String,
    /// The last PIN entered was wrong.
    pub wrong: bool,
    /// Asked for from Downloads: unlocked, the source's downloads show
    /// rather than the source.
    pub downloads: bool,
}

/// A source's PIN state on the Sources page.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Lock {
    /// No PIN (and the headset itself, which can't have one).
    None,
    Locked,
    Unlocked,
}

pub(super) fn lock_of(v: &View, id: &str) -> Lock {
    match v.settings.source_pins.contains_key(id) {
        false => Lock::None,
        true if v.state.sources.unlocked.contains(id) => Lock::Unlocked,
        true => Lock::Locked,
    }
}

/// Locks a source with a PIN at once; one without a PIN gets the form to
/// choose one.
pub(super) fn lock_source(v: &mut View, id: &str, name: &str) {
    if v.settings.source_pins.contains_key(id) {
        v.actions.push(SourceAction::Lock(id.to_string()));
    } else {
        v.state.screen = Screen::Sources;
        v.state.sources.open = None;
        v.state.sources.pin_form = Some(PinForm {
            source: id.to_string(),
            name: name.to_string(),
            set: true,
            ..Default::default()
        });
    }
}

/// Unlocks a source, or sets, changes or removes its PIN.
pub(super) fn pin_form(ui: &mut egui::Ui, v: &mut View) {
    let has_pin = v
        .state
        .sources
        .pin_form
        .as_ref()
        .is_some_and(|f| v.settings.source_pins.contains_key(&f.source));
    let Some(f) = v.state.sources.pin_form.as_mut() else {
        return;
    };
    let mut close = false;
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        if widgets::icon_button(ui, icons::ARROW_LEFT, 48.0, false)
            .tip(tr!("common-cancel"))
            .clicked()
        {
            close = true;
        }
        let name = f.name.as_str();
        let title = match (f.set, has_pin) {
            (false, _) => tr!("pin-unlock-title", name = name),
            (true, false) => tr!("pin-lock-title", name = name),
            (true, true) => tr!("pin-change-title", name = name),
        };
        ui.label(
            RichText::new(title)
                .font(theme::font(Weight::Bold, 30.0))
                .color(theme::TEXT),
        );
    });
    ui.add_space(8.0);
    let help = if f.set {
        tr!("pin-lock-help")
    } else {
        tr!("pin-enter")
    };
    ui.label(RichText::new(help).color(theme::TEXT_2));
    ui.add_space(12.0);
    let field = |ui: &mut egui::Ui, value: &mut String| {
        let r = ui.add(
            egui::TextEdit::singleline(value)
                .margin(egui::Margin::symmetric(12, 9))
                .password(true)
                .char_limit(*crate::pin::LENGTH.end())
                .font(theme::font(Weight::Regular, 17.0))
                .desired_width(220.0),
        );
        latin_field(&r);
        value.retain(|c| c.is_ascii_digit());
        r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
    };
    let mut submit = false;
    widgets::rows(ui, |r| {
        let label = if f.set && has_pin {
            tr!("pin-new")
        } else {
            tr!("pin-label")
        };
        r.row(label, Some(tr!("pin-digits")), |ui| {
            submit |= field(ui, &mut f.pin);
        });
        if f.set {
            r.row(tr!("pin-again"), None, |ui| {
                submit |= field(ui, &mut f.confirm);
            });
        }
    });
    ui.add_space(12.0);
    let valid = crate::pin::valid(&f.pin);
    let matches = !f.set || f.pin == f.confirm;
    ui.horizontal(|ui| {
        let label = if f.set {
            tr!("pin-save")
        } else {
            tr!("sources-unlock")
        };
        let icon = if f.set { icons::LOCK } else { icons::LOCK_OPEN };
        let ok = valid && matches;
        if ui
            .add_enabled_ui(ok, |ui| {
                widgets::button(ui, Some(icon), label, Kind::Primary)
            })
            .inner
            .clicked()
            || (submit && ok)
        {
            v.actions.push(if f.set {
                SourceAction::SetPin {
                    source: f.source.clone(),
                    pin: Some(f.pin.clone()),
                }
            } else {
                SourceAction::Unlock {
                    source: f.source.clone(),
                    pin: f.pin.clone(),
                }
            });
        }
        if f.wrong {
            ui.label(RichText::new(tr!("pin-wrong")).color(theme::WARN));
        } else if f.set && !matches && f.confirm.len() >= f.pin.len() && !f.confirm.is_empty() {
            ui.label(RichText::new(tr!("pin-mismatch")).color(theme::WARN));
        }
    });
    if !f.pin.is_empty() {
        f.wrong = false;
    }
    if close {
        v.state.sources.pin_form = None;
    }
}

/// The PIN part of the edit form: set one, change it or take it away.
pub(super) fn pin_rows(ui: &mut egui::Ui, v: &mut View, id: &str, name: &str, has_pin: bool) {
    ui.add_space(20.0);
    widgets::section_label(ui, tr!("pin-label"));
    ui.add_space(4.0);
    let desc = if has_pin {
        tr!("pin-section-locked-desc")
    } else {
        tr!("pin-section-desc")
    };
    widgets::rows(ui, |r| {
        r.row(
            if has_pin {
                tr!("sources-locked")
            } else {
                tr!("pin-none")
            },
            Some(desc),
            |ui| {
                let form = |set| PinForm {
                    source: id.to_string(),
                    name: name.to_string(),
                    set,
                    ..Default::default()
                };
                if has_pin {
                    if widgets::button_sized(
                        ui,
                        Some(icons::TRASH),
                        tr!("pin-remove"),
                        Kind::Danger,
                        44.0,
                    )
                    .clicked()
                    {
                        v.actions.push(SourceAction::SetPin {
                            source: id.to_string(),
                            pin: None,
                        });
                    }
                    if widgets::button_sized(ui, None, tr!("pin-change"), Kind::Secondary, 44.0)
                        .clicked()
                    {
                        v.state.sources.pin_form = Some(form(true));
                    }
                } else if widgets::button_sized(
                    ui,
                    Some(icons::LOCK),
                    tr!("pin-set"),
                    Kind::Secondary,
                    44.0,
                )
                .clicked()
                {
                    v.state.sources.pin_form = Some(form(true));
                }
            },
        );
    });
}
