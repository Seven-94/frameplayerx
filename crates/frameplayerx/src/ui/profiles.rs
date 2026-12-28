//! Profiles: "Who's watching?", the button that switches, and Settings ›
//! Profiles, where they are added, changed and deleted.

use super::confirm::Confirm;
use super::theme::{self, Weight};
use super::thumbs::Thumbs;
use super::widgets::{self, Kind, ListArea, Tip};
use super::{View, icons};
use crate::profiles::Profile;
use egui::{Align, Color32, Layout, RichText, Sense, Vec2};
use std::collections::BTreeSet;

/// What the profiles' pages ask for.
#[derive(Clone, Debug)]
pub enum ProfileAction {
    /// Opens profile `index` of [`State::all`] with its PIN, if it
    /// has one.
    Open { index: usize, pin: String },
    /// Closes the open profile for "Who's watching?".
    Switch,
    /// Adds the profile of the form, or saves the changes to one.
    Save(Box<ProfileForm>),
    /// Deletes a profile, by id, with all it has: with its PIN, where that
    /// is asked for ([`crate::profiles::asks_pin`]).
    Delete { id: String, pin: String },
    /// Fetches the pictures of the open profile's media server accounts, to
    /// choose from ([`State::account_pictures`]).
    AccountPictures,
}

/// The profiles, "Who's watching?" and Settings › Profiles.
#[derive(Default)]
pub struct State {
    /// Every profile, and the open one ([`crate::profiles`]).
    pub all: Vec<Profile>,
    pub open: Profile,
    /// "Who's watching?" is all there is: no profile is open.
    pub who: Option<Who>,
    /// Adding or changing one.
    pub form: Option<ProfileForm>,
    /// Deleting one, by id.
    deleting: Confirm<String>,
    /// The pictures of the open profile's media server accounts, as they
    /// came ([`ProfileAction::AccountPictures`]).
    pub account_pictures: Vec<AccountPicture>,
}

impl State {
    /// The profiles this device has.
    pub fn read(who: Option<Who>) -> Self {
        Self {
            all: crate::profiles::list(),
            open: crate::profiles::current(),
            who,
            ..Self::default()
        }
    }
}

/// "Who's watching?": which profile's PIN is being typed.
#[derive(Clone, Debug, Default)]
pub struct Who {
    pub pin_for: Option<usize>,
    pub pin: String,
    /// The last PIN entered was wrong.
    pub wrong: bool,
}

/// Adding a profile, or changing one, in Settings › Profiles.
#[derive(Clone, Debug, Default)]
pub struct ProfileForm {
    /// The profile changed, by its id (`None` for the first); `None` adds
    /// one.
    pub editing: Option<Option<String>>,
    pub name: String,
    pub colour: u8,
    /// The first profile's name, asked for as the first other is added.
    pub first_name: String,
    /// Sources of the open profile the new one starts with, by id.
    pub copy: BTreeSet<String>,
    /// A new PIN, typed twice; empty keeps the one it has.
    pub pin: String,
    pub confirm: String,
    pub remove_pin: bool,
    pub picture: PictureChoice,
    /// Someone else's profile with a PIN: it is asked for before it can be
    /// changed or deleted.
    pub unlock: String,
    /// It is asked for to delete the profile.
    pub deleting: bool,
    pub unlocked: bool,
    pub wrong: bool,
}

impl ProfileForm {
    /// The profile it changes, among `all`.
    pub fn profile<'a>(&self, all: &'a [Profile]) -> Option<&'a Profile> {
        let id = self.editing.as_ref()?;
        all.iter().find(|p| &p.id == id)
    }
}

/// A media server account's picture, fetched to choose from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountPicture {
    pub source: String,
    /// The source's name.
    pub name: String,
    /// Where it was put, made small and square.
    pub path: std::path::PathBuf,
}

/// The picture chosen in the form.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PictureChoice {
    /// The one it has.
    #[default]
    Keep,
    Initial,
    /// One of [`PICTURES`], by name.
    Icon(String),
    /// The account picture of the source with this id.
    Server(String),
}

/// The pictures FramePlayerX has for profiles: a name, which is saved, and
/// its icon.
pub const PICTURES: [(&str, &str); 24] = [
    ("cat", "\u{E748}"),
    ("dog", "\u{E74A}"),
    ("bird", "\u{E72C}"),
    ("fish", "\u{E728}"),
    ("rabbit", "\u{EAC2}"),
    ("butterfly", "\u{EA6E}"),
    ("horse", "\u{E2B0}"),
    ("paw", "\u{E648}"),
    ("flower", "\u{E75E}"),
    ("tree", "\u{E6DA}"),
    ("sun", "\u{E472}"),
    ("moon", "\u{E330}"),
    ("star", "\u{E46A}"),
    ("planet", "\u{E652}"),
    ("rocket", "\u{E3FC}"),
    ("ghost", "\u{E62A}"),
    ("alien", "\u{E8A6}"),
    ("robot", "\u{E762}"),
    ("crown", "\u{E614}"),
    ("guitar", "\u{EA8A}"),
    ("game", "\u{E26E}"),
    ("popcorn", "\u{EB4E}"),
    ("pizza", "\u{E796}"),
    ("ball", "\u{E716}"),
];

fn picture_icon(name: &str) -> Option<&'static str> {
    PICTURES.iter().find(|(n, _)| *n == name).map(|(_, i)| *i)
}

pub fn colour(p: &Profile) -> Color32 {
    theme::PROFILE[usize::from(p.colour) % theme::PROFILE.len()]
}

/// A profile's picture, `size` across: its own, or one from [`PICTURES`] or
/// its initial on its colour.
pub fn avatar(
    ui: &mut egui::Ui,
    thumbs: &mut Thumbs,
    p: &Profile,
    size: f32,
    sense: Sense,
) -> egui::Response {
    avatar_with(ui, thumbs, p, p.picture_path(), size, sense)
}

/// [`avatar`] with `picture` as the picture of its own.
fn avatar_with(
    ui: &mut egui::Ui,
    thumbs: &mut Thumbs,
    p: &Profile,
    picture: Option<std::path::PathBuf>,
    size: f32,
    sense: Sense,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), sense);
    let hovered = resp.hovered();
    let fill = colour(p);
    let fill = if hovered {
        fill.lerp_to_gamma(Color32::WHITE, 0.15)
    } else {
        fill
    };
    let painter = ui.painter();
    painter.circle_filled(rect.center(), size / 2.0, fill);
    if hovered {
        painter.circle_stroke(
            rect.center(),
            size / 2.0 + 3.0,
            egui::Stroke::new(3.0_f32, theme::TEXT),
        );
    }
    let own = picture.and_then(|path| thumbs.get(&path.to_string_lossy()));
    let initial = p.initial();
    if let Some(tex) = own {
        super::thumbs::paint_cover_rounded(painter, rect, &tex, (size / 2.0).min(255.0) as u8);
    } else if let Some(icon) = p.icon.as_deref().and_then(picture_icon) {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            icon,
            theme::icon(size * 0.56),
            Color32::WHITE,
        );
    } else if initial.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            icons::USER,
            theme::icon(size * 0.5),
            Color32::WHITE,
        );
    } else {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            initial,
            theme::font(Weight::Bold, size * 0.46),
            Color32::WHITE,
        );
    }
    resp
}

/// How big a colour or picture to choose is, and the room between them.
const SWATCH: f32 = 36.0;
const SWATCH_GAP: f32 = 10.0;
/// The share of the form's rows their labels take, the same in all, so the
/// pictures have room.
const FORM_LABEL: f32 = 0.4;

/// The ring round the picture or colour chosen.
fn ring(ui: &egui::Ui, rect: egui::Rect) {
    ui.painter().circle_stroke(
        rect.center(),
        rect.width() / 2.0 + 3.0,
        egui::Stroke::new(3.0_f32, theme::TEXT),
    );
}

/// A profile's name, or what the first is called before it is given one.
pub fn name(p: &Profile) -> &str {
    if p.name.is_empty() {
        tr!("profiles-unnamed")
    } else {
        &p.name
    }
}

/// "Who's watching?": the profiles to open, a PIN asked for where there is
/// one. Nothing of anyone's is open meanwhile.
pub fn who(ui: &mut egui::Ui, v: &mut View) {
    let Some(mut who) = v.state.profiles.who.take() else {
        return;
    };
    egui::ScrollArea::vertical()
        .id_salt("who")
        .auto_shrink([false, false])
        .show_list(ui, |ui| who_page(ui, v, &mut who));
    v.state.profiles.who = Some(who);
}

fn who_page(ui: &mut egui::Ui, v: &mut View, who: &mut Who) {
    let mut asked = false;
    ui.add_space(70.0);
    ui.vertical_centered(|ui| {
        ui.label(
            RichText::new(tr!("profiles-who"))
                .font(theme::font(Weight::Bold, 40.0))
                .color(theme::TEXT),
        );
    });
    ui.add_space(48.0);
    const TILE: f32 = 150.0;
    const GAP: f32 = 36.0;
    let n = v.state.profiles.all.len();
    let per_row = ((ui.available_width() + GAP) / (TILE + GAP))
        .floor()
        .max(1.0) as usize;
    for row in v
        .state
        .profiles
        .all
        .clone()
        .iter()
        .enumerate()
        .collect::<Vec<_>>()
        .chunks(per_row)
    {
        let width = row.len() as f32 * (TILE + GAP) - GAP;
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
            ui.spacing_mut().item_spacing.x = GAP;
            for &(i, p) in row {
                ui.allocate_ui_with_layout(
                    Vec2::new(TILE, TILE + 70.0),
                    Layout::top_down(Align::Center),
                    |ui| {
                        let picked = who.pin_for == Some(i);
                        let clicked =
                            avatar(ui, v.thumbs, p, TILE - 20.0, Sense::click()).clicked();
                        ui.add_space(10.0);
                        let label = if p.pin.is_some() {
                            format!("{}  {}", name(p), icons::LOCK)
                        } else {
                            name(p).to_string()
                        };
                        let text = ui.add(
                            egui::Label::new(
                                RichText::new(label)
                                    .font(theme::font(Weight::SemiBold, 22.0))
                                    .color(if picked { theme::ACCENT } else { theme::TEXT }),
                            )
                            .truncate()
                            .sense(Sense::click()),
                        );
                        if clicked || text.clicked() {
                            if p.pin.is_some() {
                                asked = true;
                                who.pin_for = Some(i);
                                who.pin.clear();
                                who.wrong = false;
                            } else {
                                v.actions.push(ProfileAction::Open {
                                    index: i,
                                    pin: String::new(),
                                });
                            }
                        }
                    },
                );
            }
        });
        ui.add_space(12.0);
    }
    if let Some(i) = who.pin_for.filter(|&i| i < n) {
        ui.add_space(24.0);
        let p = v.state.profiles.all[i].clone();
        let entry = ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(tr!("profiles-enter-pin", name = name(&p)))
                    .font(theme::font(Weight::SemiBold, 20.0))
                    .color(theme::TEXT_2),
            );
            ui.add_space(12.0);
            // The field, Open and Cancel side by side.
            let width = 220.0 + 140.0 + 90.0 + 24.0;
            ui.allocate_ui_with_layout(
                Vec2::new(width, 48.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let entered = pin_field(ui, &mut who.pin);
                    let ok = crate::pin::valid(&who.pin);
                    let open = ui
                        .add_enabled_ui(ok, |ui| {
                            widgets::button(
                                ui,
                                Some(icons::LOCK_OPEN),
                                tr!("profiles-open"),
                                Kind::Primary,
                            )
                        })
                        .inner
                        .clicked();
                    if (open || (entered && ok)) && ok {
                        v.actions.push(ProfileAction::Open {
                            index: i,
                            pin: who.pin.clone(),
                        });
                    }
                    if widgets::button(ui, None, tr!("common-cancel"), Kind::Ghost).clicked() {
                        who.pin_for = None;
                        who.pin.clear();
                    }
                },
            );
            // Its line is there before a wrong PIN too, to be scrolled to
            // with the rest.
            ui.add_space(8.0);
            let wrong = if who.wrong { tr!("pin-wrong") } else { " " };
            ui.label(RichText::new(wrong).color(theme::WARN));
        });
        // Under two rows of profiles, or at a large interface size, it is
        // below the panel's edge.
        ui.add_space(24.0);
        if asked {
            entry.response.scroll_to_me(Some(Align::BOTTOM));
        }
        if !who.pin.is_empty() {
            who.wrong = false;
        }
    }
}

/// A PIN's field, digits only; true when Enter was pressed in it.
fn pin_field(ui: &mut egui::Ui, value: &mut String) -> bool {
    let r = ui.add(
        egui::TextEdit::singleline(value)
            .margin(egui::Margin::symmetric(12, 9))
            .password(true)
            .char_limit(*crate::pin::LENGTH.end())
            .font(theme::font(Weight::Regular, 17.0))
            .desired_width(220.0),
    );
    super::keyboard::latin_field(&r);
    value.retain(|c| c.is_ascii_digit());
    r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

/// The open profile's picture in the navigation, while there are others: it
/// switches to another while nothing plays. False when there is none.
pub fn nav_button(ui: &mut egui::Ui, v: &mut View) -> bool {
    if v.state.profiles.all.len() < 2 || v.state.profiles.who.is_some() {
        return false;
    }
    let p = v.state.profiles.open.clone();
    if v.playback.is_some() {
        avatar(ui, v.thumbs, &p, 36.0, Sense::hover());
    } else if avatar(ui, v.thumbs, &p, 36.0, Sense::click())
        .tip(tr!("profiles-switch"))
        .clicked()
    {
        v.actions.push(ProfileAction::Switch);
    }
    true
}

/// Settings › Profiles.
pub fn settings_page(ui: &mut egui::Ui, v: &mut View) {
    if v.state.profiles.form.is_some() {
        form(ui, v);
        return;
    }
    ui.label(
        RichText::new(tr!("profiles-desc"))
            .font(theme::font(Weight::Regular, 16.0))
            .color(theme::TEXT_2),
    );
    ui.add_space(6.0);
    let profiles = v.state.profiles.all.clone();
    widgets::rows(ui, |r| {
        for p in &profiles {
            let open = p.id == v.state.profiles.open.id;
            let desc = match (open, p.pin.is_some()) {
                (true, true) => {
                    format!("{} · {}", tr!("profiles-open-now"), tr!("profiles-has-pin"))
                }
                (true, false) => tr!("profiles-open-now").to_string(),
                (false, true) => tr!("profiles-has-pin").to_string(),
                (false, false) => String::new(),
            };
            r.content(|ui| {
                let size = Vec2::new(ui.available_width(), 52.0);
                ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    avatar(ui, v.thumbs, p, 44.0, Sense::hover());
                    let title = RichText::new(name(p))
                        .font(theme::font(Weight::Medium, 18.0))
                        .color(theme::TEXT);
                    if desc.is_empty() {
                        ui.label(title);
                    } else {
                        ui.vertical(|ui| {
                            // Down from the top by as much as the two lines
                            // leave of the row, as the layout centres no
                            // column.
                            ui.add_space(4.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            ui.label(title);
                            ui.label(
                                RichText::new(desc.as_str())
                                    .font(theme::font(Weight::Regular, 15.0))
                                    .color(theme::TEXT_2),
                            );
                        });
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let deletable = !p.is_first() && !open;
                        if deletable {
                            let id = p.id.clone().unwrap_or_default();
                            let label = tr!("profiles-delete");
                            let draw = |ui: &mut egui::Ui, label: &str, kind| {
                                widgets::button_sized(ui, Some(icons::TRASH), label, kind, 44.0)
                                    .tip(tr!("profiles-delete-desc"))
                            };
                            if crate::profiles::asks_pin(&v.state.profiles.open, p) {
                                // Its PIN is what confirms it.
                                if draw(ui, label, Kind::Secondary).clicked() {
                                    v.state.profiles.form = Some(ProfileForm {
                                        editing: Some(p.id.clone()),
                                        deleting: true,
                                        ..ProfileForm::default()
                                    });
                                }
                            } else if v.state.profiles.deleting.button(
                                ui,
                                id.clone(),
                                label,
                                tr!("profiles-delete-confirm"),
                                draw,
                            ) {
                                v.actions.push(ProfileAction::Delete {
                                    id,
                                    pin: String::new(),
                                });
                            }
                        }
                        let changeable = crate::profiles::may_change(&v.state.profiles.open, p);
                        if changeable
                            && widgets::button_sized(
                                ui,
                                Some(icons::PENCIL_SIMPLE),
                                tr!("profiles-edit"),
                                Kind::Secondary,
                                44.0,
                            )
                            .clicked()
                        {
                            let unlocked = !crate::profiles::asks_pin(&v.state.profiles.open, p);
                            if p.id == v.state.profiles.open.id {
                                v.actions.push(ProfileAction::AccountPictures);
                            }
                            v.state.profiles.form = Some(ProfileForm {
                                editing: Some(p.id.clone()),
                                name: p.name.clone(),
                                colour: p.colour,
                                unlocked,
                                ..ProfileForm::default()
                            });
                        }
                    });
                });
            });
        }
    });
    ui.add_space(10.0);
    if widgets::button(ui, Some(icons::PLUS), tr!("profiles-add"), Kind::Primary).clicked() {
        let used: BTreeSet<u8> = profiles.iter().map(|p| p.colour).collect();
        let colour = (0..crate::profiles::COLOURS)
            .find(|c| !used.contains(c))
            .unwrap_or(profiles.len() as u8 % crate::profiles::COLOURS);
        v.state.profiles.form = Some(ProfileForm {
            colour,
            unlocked: true,
            ..ProfileForm::default()
        });
    }
}

/// Adding or changing a profile.
fn form(ui: &mut egui::Ui, v: &mut View) {
    let Some(mut f) = v.state.profiles.form.take() else {
        return;
    };
    let editing = f.profile(&v.state.profiles.all).cloned();
    let mut close = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        if widgets::icon_button(ui, icons::ARROW_LEFT, 48.0, false)
            .tip(tr!("common-cancel"))
            .clicked()
        {
            close = true;
        }
        let title = match &editing {
            Some(p) if f.deleting => tr!("profiles-delete-title", name = name(p)),
            Some(p) => tr!("profiles-edit-title", name = name(p)),
            None => tr!("profiles-add").to_string(),
        };
        ui.label(
            RichText::new(title)
                .font(theme::font(Weight::Bold, 26.0))
                .color(theme::TEXT),
        );
    });
    ui.add_space(8.0);
    if !f.unlocked {
        let p = editing.clone().unwrap_or_default();
        let (ask, icon, label, kind) = if f.deleting {
            (
                tr!("profiles-unlock-to-delete", name = name(&p)),
                icons::TRASH,
                tr!("profiles-delete"),
                Kind::Danger,
            )
        } else {
            (
                tr!("profiles-unlock-to-edit", name = name(&p)),
                icons::LOCK_OPEN,
                tr!("sources-unlock"),
                Kind::Primary,
            )
        };
        ui.label(RichText::new(ask).color(theme::TEXT_2));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let entered = pin_field(ui, &mut f.unlock);
            let ok = crate::pin::valid(&f.unlock);
            let pressed = ui
                .add_enabled_ui(ok, |ui| widgets::button(ui, Some(icon), label, kind))
                .inner
                .clicked();
            if ok && (pressed || entered) {
                if f.deleting {
                    v.actions.push(ProfileAction::Delete {
                        id: p.id.clone().unwrap_or_default(),
                        pin: f.unlock.clone(),
                    });
                } else if p
                    .pin
                    .as_deref()
                    .is_some_and(|h| crate::pin::verify(h, &f.unlock))
                {
                    f.unlocked = true;
                } else {
                    f.wrong = true;
                    f.unlock.clear();
                }
            }
        });
        if f.wrong {
            ui.label(RichText::new(tr!("pin-wrong")).color(theme::WARN));
        }
        if !f.unlock.is_empty() {
            f.wrong = false;
        }
        if !close {
            v.state.profiles.form = Some(f);
        }
        return;
    }
    let first_unnamed = editing.is_none()
        && v.state.profiles.open.is_first()
        && v.state
            .profiles
            .all
            .first()
            .is_some_and(|p| p.name.is_empty());
    let has_pin = editing.as_ref().is_some_and(|p| p.pin.is_some());
    widgets::rows_split(ui, FORM_LABEL, |r| {
        if first_unnamed {
            r.row(
                tr!("profiles-your-name"),
                Some(tr!("profiles-your-name-desc")),
                |ui| super::fields::name_field(ui, &mut f.first_name, ""),
            );
        }
        r.row(tr!("profiles-name"), None, |ui| {
            super::fields::name_field(ui, &mut f.name, "");
        });
        // As it will look: the picture chosen, in each colour.
        let mut shown = editing.clone().unwrap_or_default();
        shown.name.clone_from(&f.name);
        match &f.picture {
            PictureChoice::Keep => {}
            PictureChoice::Initial | PictureChoice::Server(_) => {
                shown.icon = None;
                shown.picture = None;
            }
            PictureChoice::Icon(i) => {
                shown.icon = Some(i.clone());
                shown.picture = None;
            }
        }
        r.row(tr!("profiles-colour"), None, |ui| {
            ui.spacing_mut().item_spacing.x = SWATCH_GAP;
            // Right to left: the first colour shows first.
            for c in (0..crate::profiles::COLOURS).rev() {
                let mut p = shown.clone();
                p.colour = c;
                let resp = avatar(ui, v.thumbs, &p, SWATCH, Sense::click());
                if c == f.colour {
                    ring(ui, resp.rect);
                }
                if resp.clicked() {
                    f.colour = c;
                }
            }
        });
        let own = editing
            .as_ref()
            .is_some_and(|p| p.id == v.state.profiles.open.id);
        // The pictures of the open profile's accounts, as they came.
        let accounts = if own {
            v.state.profiles.account_pictures.clone()
        } else {
            Vec::new()
        };
        let fetched = |source: &str| accounts.iter().any(|a| a.source == source);
        let kept = shown.picture.clone();
        let kept_path = editing.as_ref().and_then(Profile::picture_path);
        let current = match &f.picture {
            PictureChoice::Keep => match &kept {
                Some(k) if fetched(&k.source) => PictureChoice::Server(k.source.clone()),
                Some(_) => PictureChoice::Keep,
                None => shown
                    .icon
                    .clone()
                    .map_or(PictureChoice::Initial, PictureChoice::Icon),
            },
            other => other.clone(),
        };
        let mut base = shown.clone();
        base.colour = f.colour;
        base.picture = None;
        base.icon = None;
        // The initial, the accounts' pictures, then the set: each with how
        // it looks, a picture of its own and a tip.
        let mut choices = vec![(PictureChoice::Initial, base.clone(), None, None)];
        // Its own picture, from an account that didn't answer now.
        if let Some(k) = kept.as_ref().filter(|k| !fetched(&k.source)) {
            let tip = v
                .services
                .source_config(&k.source)
                .map(|c| tr!("profiles-picture-from", name = c.name()));
            choices.push((PictureChoice::Keep, base.clone(), kept_path.clone(), tip));
        }
        for a in &accounts {
            let tip = tr!("profiles-picture-from", name = a.name.as_str());
            let choice = PictureChoice::Server(a.source.clone());
            choices.push((choice, base.clone(), Some(a.path.clone()), Some(tip)));
        }
        for (name, _) in PICTURES {
            let mut p = base.clone();
            p.icon = Some(name.to_string());
            choices.push((PictureChoice::Icon(name.to_string()), p, None, None));
        }
        // The pictures take the control side in lines of even length,
        // right-aligned as the colours are, a column under each.
        r.content(|ui| {
            let w = ui.available_width();
            let label = widgets::text_column(w, Some(FORM_LABEL));
            let room = w - label - widgets::CONTROL_GAP;
            let most = (((room + SWATCH_GAP) / (SWATCH + SWATCH_GAP)).floor() as usize).max(1);
            let rows = choices.len().div_ceil(most);
            let across = choices.len().div_ceil(rows);
            let height = rows as f32 * (SWATCH + SWATCH_GAP) - SWATCH_GAP;
            let width = across as f32 * (SWATCH + SWATCH_GAP) - SWATCH_GAP;
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(label, height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.label(
                            RichText::new(tr!("profiles-picture"))
                                .font(theme::font(Weight::Medium, 18.0))
                                .color(theme::TEXT),
                        );
                        if own {
                            ui.label(
                                RichText::new(tr!("profiles-picture-desc"))
                                    .font(theme::font(Weight::Regular, 15.0))
                                    .color(theme::TEXT_2),
                            );
                        }
                    },
                );
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(width, height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.spacing_mut().item_spacing = Vec2::splat(SWATCH_GAP);
                            for row in choices.chunks(across) {
                                // As tall as the pictures, not a control's least.
                                let line = Vec2::new(width, SWATCH);
                                ui.allocate_ui_with_layout(
                                    line,
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        for (choice, p, picture, tip) in row {
                                            let resp = avatar_with(
                                                ui,
                                                v.thumbs,
                                                p,
                                                picture.clone(),
                                                SWATCH,
                                                Sense::click(),
                                            );
                                            let resp = match tip {
                                                Some(t) => resp.tip(t),
                                                None => resp,
                                            };
                                            if *choice == current {
                                                ring(ui, resp.rect);
                                            }
                                            if resp.clicked() {
                                                f.picture = choice.clone();
                                            }
                                        }
                                    },
                                );
                            }
                        },
                    );
                });
            });
        });
        if has_pin {
            r.switch(tr!("profiles-pin-remove"), None, &mut f.remove_pin);
        }
        if !f.remove_pin {
            let label = if has_pin {
                tr!("pin-new")
            } else {
                tr!("pin-label")
            };
            r.row(label, Some(tr!("profiles-pin-desc")), |ui| {
                pin_field(ui, &mut f.pin);
            });
            if !f.pin.is_empty() {
                r.row(tr!("pin-again"), None, |ui| {
                    pin_field(ui, &mut f.confirm);
                });
            }
        }
    });
    for value in [&mut f.name, &mut f.first_name] {
        if value.chars().count() > crate::profiles::NAME_MAX {
            *value = value.chars().take(crate::profiles::NAME_MAX).collect();
        }
    }
    if editing.is_none() {
        copy_sources(ui, v, &mut f);
    }
    ui.add_space(12.0);
    let pin_ok =
        f.remove_pin || f.pin.is_empty() || (crate::pin::valid(&f.pin) && f.pin == f.confirm);
    let named = !f.name.trim().is_empty() && (!first_unnamed || !f.first_name.trim().is_empty());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let label = if editing.is_some() {
            tr!("common-save")
        } else {
            tr!("profiles-add")
        };
        if ui
            .add_enabled_ui(named && pin_ok, |ui| {
                widgets::button(ui, Some(icons::CHECK), label, Kind::Primary)
            })
            .inner
            .clicked()
        {
            v.actions.push(ProfileAction::Save(Box::new(f.clone())));
            close = true;
        }
        if widgets::button(ui, None, tr!("common-cancel"), Kind::Ghost).clicked() {
            close = true;
        }
        if !f.pin.is_empty()
            && !f.confirm.is_empty()
            && f.confirm.len() >= f.pin.len()
            && f.pin != f.confirm
        {
            ui.label(RichText::new(tr!("pin-mismatch")).color(theme::WARN));
        }
    });
    if !close {
        v.state.profiles.form = Some(f);
    }
}

/// The open profile's sources a new one can start with.
fn copy_sources(ui: &mut egui::Ui, v: &mut View, f: &mut ProfileForm) {
    let sources: Vec<_> = v
        .services
        .source_configs
        .iter()
        .filter(|c| {
            crate::profiles::copyable(c)
                && !crate::pin::locked(&v.settings.source_pins, &v.state.sources.unlocked, c.id())
        })
        .map(|c| {
            (
                c.id().to_string(),
                c.name().to_string(),
                crate::profiles::copy_signs_in(c),
            )
        })
        .collect();
    if sources.is_empty() {
        return;
    }
    super::settings::heading(ui, tr!("profiles-copy"));
    ui.label(
        RichText::new(tr!("profiles-copy-desc"))
            .font(theme::font(Weight::Regular, 15.0))
            .color(theme::TEXT_3),
    );
    ui.add_space(4.0);
    widgets::rows(ui, |r| {
        for (id, name, signs_in) in &sources {
            let mut on = f.copy.contains(id);
            let desc = (*signs_in).then(|| tr!("profiles-copy-signs-in"));
            if r.switch(name, desc, &mut on) {
                if on {
                    f.copy.insert(id.clone());
                } else {
                    f.copy.remove(id);
                }
            }
        }
    });
}
