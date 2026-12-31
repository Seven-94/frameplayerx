//! The source form for an add-on: choosing one, and what it asks for.

use super::fields::{name_field, text_field};
use super::path_picker::Pick;
use super::source_form::{SourceForm, choose, parallel_downloads_row, type_tiles};
use super::theme::{self, Weight};
use super::widgets::{self, Kind, Tip};
use super::{Actions, SourceAction, icons};
use egui::{RichText, Vec2};
use fp_sources::addon::{self, Field, FieldKind, Manifest, Package, Unfinished};
use fp_sources::{AddOnConfig, SourceConfig, SourceKind};
use serde_json::{Map, Value};
use std::path::Path;

#[derive(Default)]
pub struct AddOnForm {
    /// Those in the add-ons folder; read when the form first shows them.
    installed: Option<Vec<Package>>,
    /// The one chosen, by its own id.
    chosen: Option<String>,
    settings: Map<String, Value>,
    /// Whether a click on a video plays its first stream; as the add-on has
    /// it while `None`.
    play_first: Option<bool>,
    /// Why the zip chosen last can't be used.
    refused: Option<String>,
    pub check: Check,
}

/// Asking the add-on whether it can work with these settings.
#[derive(Default, PartialEq)]
pub enum Check {
    #[default]
    Idle,
    /// Request number, so a late answer for another form is dropped.
    Asking(u64),
    Failed(String),
}

impl AddOnForm {
    pub fn of(c: &AddOnConfig) -> AddOnForm {
        AddOnForm {
            chosen: Some(c.add_on.clone()),
            settings: c.settings.clone(),
            play_first: c.play_first,
            ..AddOnForm::default()
        }
    }

    /// Puts the zip at `path` with the other add-ons and chooses it, unless
    /// `editing` a source of another one. Whether it did.
    pub(super) fn install(&mut self, path: &str, editing: Option<&SourceConfig>) -> bool {
        let path = Path::new(path);
        let package = Package::read(path).and_then(|p| match editing {
            Some(SourceConfig::AddOn(c)) if c.add_on != p.manifest.id => Ok(None),
            _ => addon::install(path, &addon::folder()).map(Some),
        });
        match package {
            Ok(Some(p)) => {
                self.installed = None;
                self.choose(&p.manifest);
                return true;
            }
            Ok(None) => self.refused = Some(tr!("add-on-other").into()),
            Err(e) => self.refused = Some(crate::errors::source(&e)),
        }
        false
    }

    /// What the add-on chosen is called.
    pub(super) fn name(&self) -> Option<&str> {
        Some(self.package()?.manifest.name.get(crate::i18n::current()))
    }

    /// Who made the add-on chosen, its version, and where they help with it.
    pub(super) fn made(&self) -> Vec<&str> {
        let Some(p) = self.package() else {
            return Vec::new();
        };
        let mut made = made(&p.manifest);
        made.extend(p.manifest.support.as_deref().filter(|s| !s.is_empty()));
        made
    }

    fn choose(&mut self, m: &Manifest) {
        if self.chosen.as_ref() != Some(&m.id) {
            self.settings.clear();
            self.play_first = None;
        }
        self.settings = m.settled(&self.settings);
        self.chosen = Some(m.id.clone());
        self.refused = None;
        self.check = Check::Idle;
    }

    /// The add-on chosen, if it is there.
    fn package(&self) -> Option<&Package> {
        let id = self.chosen.as_ref()?;
        let installed = self.installed.as_ref()?;
        installed.iter().find(|p| p.manifest.id == *id)
    }

    pub(super) fn load(&mut self) {
        if self.installed.is_some() {
            return;
        }
        let (found, errors) = addon::installed(&addon::folder());
        self.installed = Some(found);
        if let Some(settings) = self.package().map(|p| p.manifest.settled(&self.settings)) {
            self.settings = settings;
        }
        if self.refused.is_none() {
            self.refused = errors.first().map(crate::errors::source);
        }
    }
}

fn made(m: &Manifest) -> Vec<&str> {
    let mut made = vec![m.author.as_str(), m.version.as_str()];
    made.retain(|s| !s.trim().is_empty());
    made
}

/// The add-ons there are, among the types of source to add, and choosing the
/// zip of another.
pub(super) fn offered(ui: &mut egui::Ui, f: &mut SourceForm, actions: &mut Actions) {
    f.add_on.load();
    let language = crate::i18n::current();
    let there: Vec<Manifest> = f
        .add_on
        .installed
        .iter()
        .flatten()
        .map(|p| p.manifest.clone())
        .collect();
    let about: Vec<String> = there.iter().map(|m| made(m).join("  ·  ")).collect();
    let mut tiles: Vec<_> = there
        .iter()
        .zip(&about)
        .map(|(m, about)| {
            let name = m.name.get(language);
            (icons::PUZZLE_PIECE, name, about.as_str())
        })
        .collect();
    tiles.push((
        icons::PLUS,
        tr!("add-on-from-zip"),
        tr!("add-on-from-zip-desc"),
    ));
    if let Some(i) = type_tiles(ui, tr!("source-group-add-ons"), &tiles) {
        match there.get(i) {
            Some(m) => {
                f.add_on.choose(m);
                f.fill_in(SourceKind::AddOn);
            }
            None => choose(f, Pick::AddOn, actions),
        }
    }
    if let Some(why) = &f.add_on.refused {
        ui.label(RichText::new(why).color(theme::WARN));
        ui.add_space(12.0);
    }
}

/// The form; a source to save as it is, unchecked. Save has the add-on check
/// it first.
pub(super) fn form(
    ui: &mut egui::Ui,
    f: &mut SourceForm,
    id: String,
    actions: &mut Actions,
) -> Option<SourceConfig> {
    let asking = matches!(f.add_on.check, Check::Asking(_));
    let mut save = None;
    let manifest = f.add_on.package().map(|p| p.manifest.clone());
    ui.add_enabled_ui(!asking, |ui| {
        widgets::rows(ui, |r| {
            if let Some(m) = &manifest {
                settings_rows(r, f, m);
            }
            if f.editing.is_some() {
                update_row(r, f, actions);
            }
        });
    });
    ui.add_space(12.0);
    let manifest = manifest?;
    let built = build(f, id);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let button = |ui: &mut egui::Ui, on| {
            ui.add_enabled_ui(on, |ui| {
                widgets::button(ui, Some(icons::CHECK), tr!("common-save"), Kind::Primary)
            })
            .inner
        };
        let pressed = button(ui, built.is_ok() && !asking).clicked();
        if let (Ok(cfg), Check::Failed(_)) = (&built, &f.add_on.check)
            && widgets::button(ui, None, tr!("add-on-save-anyway"), Kind::Secondary).clicked()
        {
            save = Some(cfg.clone());
        }
        let status = match (&built, &f.add_on.check) {
            (Err(e), _) => Some((e.clone(), theme::WARN)),
            (Ok(_), Check::Asking(_)) => {
                ui.spinner();
                Some((tr!("add-on-checking").to_string(), theme::TEXT_2))
            }
            (Ok(_), Check::Failed(e)) => {
                Some((format!("{}  {e}", icons::WARNING_CIRCLE), theme::ERROR))
            }
            (Ok(_), Check::Idle) => None,
        };
        beside_save(ui, status, &manifest);
        if let (true, Ok(cfg)) = (pressed, built) {
            actions.push(SourceAction::CheckAddOn(cfg));
        }
    });
    ui.add_space(8.0);
    ui.label(small(tr!("source-passwords-note"), theme::TEXT_3));
    save
}

fn small(text: &str, color: egui::Color32) -> RichText {
    RichText::new(text)
        .font(theme::font(Weight::Regular, 15.0))
        .color(color)
}

/// The source's name, what the add-on asks for, and how it plays.
fn settings_rows(r: &mut widgets::Rows, f: &mut SourceForm, m: &Manifest) {
    let language = crate::i18n::current();
    r.row(tr!("source-name"), None, |ui| {
        name_field(ui, &mut f.name, m.name.get(language));
    });
    for field in &m.settings {
        if let Some(value) = f.add_on.settings.get_mut(&field.id) {
            field_rows(r, field, value, language);
        }
    }
    if m.kind == addon::Kind::Media && m.versions {
        let mut on = f.add_on.play_first.unwrap_or(m.play_first);
        let desc = tr!("add-on-play-first-desc");
        if r.switch(tr!("add-on-play-first"), Some(desc), &mut on) {
            f.add_on.play_first = Some(on);
        }
    }
    parallel_downloads_row(r, f);
}

/// A newer zip of the add-on, or the one that is gone.
fn update_row(r: &mut widgets::Rows, f: &mut SourceForm, actions: &mut Actions) {
    let browse = r.row(
        tr!("add-on-update"),
        Some(tr!("add-on-update-desc")),
        |ui| {
            let icon = Some(icons::FOLDER_OPEN);
            widgets::button_sized(ui, icon, tr!("sources-browse"), Kind::Secondary, 44.0).clicked()
        },
    );
    let missing = f.editing.as_ref().filter(|_| f.add_on.package().is_none());
    if let Some(why) = f.add_on.refused.clone().or_else(|| {
        let name = missing?.name().to_string();
        Some(crate::errors::source(&fp_sources::Error::AddOnMissing(
            name,
        )))
    }) {
        r.content(|ui| ui.label(RichText::new(why).color(theme::WARN)));
    }
    if browse {
        choose(f, Pick::AddOn, actions);
    }
}

/// Beside Save: what there is to say about saving, where the add-on goes,
/// and that nobody checked it.
fn beside_save(ui: &mut egui::Ui, status: Option<(String, egui::Color32)>, m: &Manifest) {
    let (here, away): (Vec<_>, Vec<_>) = m.sites.iter().partition(|s| s.is_this_device());
    let names = |sites: Vec<&addon::Site>| {
        let names: Vec<String> = sites.iter().map(ToString::to_string).collect();
        names.join(", ")
    };
    let mut lines = Vec::new();
    if !away.is_empty() {
        let sites = names(away);
        let line = tr!("add-on-contacts", sites = sites.as_str());
        lines.push((line, theme::TEXT_2));
    }
    if !here.is_empty() {
        let sites = names(here);
        let line = tr!("add-on-needs-program", address = sites.as_str());
        lines.push((line, theme::WARN));
    }
    lines.push((tr!("add-on-unchecked").to_string(), theme::TEXT_3));
    // One text, so that it is centred on the button.
    let mut text = egui::text::LayoutJob::default();
    let status = status.map(|s| (s, 18.0));
    let lines = lines.into_iter().map(|l| (l, 15.0));
    for ((line, color), size) in status.into_iter().chain(lines) {
        let end = if text.is_empty() { "" } else { "\n" };
        let format = egui::TextFormat::simple(theme::font(Weight::Regular, size), color);
        text.append(&format!("{end}{line}"), 0.0, format);
    }
    ui.label(text);
}

fn field_rows(r: &mut widgets::Rows, field: &Field, value: &mut Value, language: &str) {
    let label = field.label.get(language);
    let help = field.help.as_ref().map(|h| h.get(language));
    match value {
        Value::Bool(on) => {
            r.switch(label, help, on);
        }
        Value::Array(values) => many_rows(r, field, (label, help), values, language),
        Value::String(chosen) if field.kind == FieldKind::Choice => {
            r.row(label, help, |_| {});
            r.content(|ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                    for o in &field.options {
                        if widgets::chip(ui, o.label.get(language), o.value == *chosen).clicked() {
                            chosen.clone_from(&o.value);
                        }
                    }
                });
            });
        }
        Value::String(text) => r.row(label, help, |ui| typed(ui, field, text, language)),
        _ => {}
    }
}

fn typed(ui: &mut egui::Ui, field: &Field, text: &mut String, language: &str) {
    let hint = field.hint.as_ref().map_or("", |h| h.get(language));
    match field.kind {
        FieldKind::Text => name_field(ui, text, hint),
        kind => text_field(ui, text, hint, kind == FieldKind::Password),
    }
}

/// A field that takes several values: one to a row, in the order they count.
fn many_rows(
    r: &mut widgets::Rows,
    field: &Field,
    (label, help): (&str, Option<&str>),
    values: &mut Vec<Value>,
    language: &str,
) {
    r.row(label, help, |ui| {
        if widgets::button_sized(
            ui,
            Some(icons::PLUS),
            tr!("add-on-add-another"),
            Kind::Secondary,
            44.0,
        )
        .clicked()
        {
            values.push(Value::String(String::new()));
        }
    });
    let (mut up, mut gone) = (None, None);
    let several = values.len() > 1;
    for (i, value) in values.iter_mut().enumerate() {
        let Value::String(text) = value else {
            continue;
        };
        r.content(|ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                typed(ui, field, text, language);
                if several
                    && widgets::icon_button(ui, icons::TRASH, 44.0, false)
                        .tip(tr!("settings-device-remove"))
                        .clicked()
                {
                    gone = Some(i);
                }
                if i > 0
                    && widgets::icon_button(ui, icons::CARET_UP, 44.0, false)
                        .tip(tr!("add-on-move-up"))
                        .clicked()
                {
                    up = Some(i);
                }
            });
        });
    }
    if let Some(i) = up {
        values.swap(i - 1, i);
    } else if let Some(i) = gone {
        values.remove(i);
    }
}

/// The source as the form has it.
pub(super) fn build(f: &SourceForm, id: String) -> Result<SourceConfig, String> {
    let manifest = match f.add_on.package() {
        Some(p) => &p.manifest,
        None => return Err(String::new()),
    };
    let language = crate::i18n::current();
    match manifest.unfinished(&f.add_on.settings) {
        Some(Unfinished::Missing(field)) => {
            return Err(tr!("add-on-required", field = field.label.get(language)));
        }
        Some(Unfinished::NoAddress(_)) => return Err(tr!("source-error-http").into()),
        None => {}
    }
    let name = match f.name.trim() {
        "" => manifest.name.get(language),
        name => name,
    };
    Ok(SourceConfig::AddOn(AddOnConfig {
        id,
        name: name.to_string(),
        add_on: manifest.id.clone(),
        settings: f.add_on.settings.clone(),
        play_first: f.add_on.play_first,
        parallel_downloads: f.parallel_downloads,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The form with an add-on that takes an account and addresses chosen,
    /// read from a folder of `test`'s own.
    fn form(test: &str) -> SourceForm {
        let name = format!("fp-add-on-form-{test}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let manifest = json!({
            "format": 1, "id": "org.example.films", "name": "Films",
            "settings": [
                {"id": "user", "type": "text", "label": "User name", "required": true},
                {"id": "servers", "type": "address", "label": "Servers", "many": true},
                {"id": "best", "type": "switch", "label": "Best", "default": true},
            ],
        });
        std::fs::write(folder.join("addon.json"), manifest.to_string()).unwrap();
        std::fs::write(folder.join("source.js"), "").unwrap();
        let package = Package::read(&folder).unwrap();
        let _ = std::fs::remove_dir_all(&folder);
        let mut f = SourceForm::default();
        f.add_on.choose(&package.manifest);
        f.add_on.installed = Some(vec![package]);
        f
    }

    #[test]
    fn going_back_drops_an_answer_still_to_come() {
        let mut f = form("back");
        f.fill_in(SourceKind::AddOn);
        f.add_on.check = Check::Asking(1);
        let f = f.back().expect("the types of source");
        assert!(f.choosing && f.add_on.check == Check::Idle);
        assert!(f.back().is_none());
    }

    #[test]
    fn saves_what_the_add_on_asked_for() {
        let mut f = form("saves");
        assert!(build(&f, "1".into()).unwrap_err().contains("User name"));
        f.add_on.settings["user"] = "me".into();
        f.add_on.settings["servers"] = json!(["films.example", "not an address"]);
        assert!(build(&f, "1".into()).is_err());
        // A row left empty doesn't keep it from being saved.
        f.add_on.settings["servers"] = json!(["films.example", ""]);
        let Ok(SourceConfig::AddOn(c)) = build(&f, "1".into()) else {
            panic!("not built");
        };
        assert_eq!((c.id.as_str(), c.name.as_str()), ("1", "Films"));
        assert_eq!(c.add_on, "org.example.films");
        assert_eq!(c.settings["user"], "me");
        assert_eq!(c.settings["best"], true);
        assert_eq!(c.play_first, None);
        f.add_on.play_first = Some(true);
        f.name = " My films ".into();
        let named = build(&f, "1".into()).unwrap();
        assert_eq!(named.name(), "My films");
        let SourceConfig::AddOn(c) = named else {
            panic!("not built");
        };
        assert_eq!(c.play_first, Some(true));

        let mut again = SourceForm {
            name: c.name.clone(),
            add_on: AddOnForm::of(&c),
            ..SourceForm::default()
        };
        assert!(build(&again, "1".into()).is_err(), "its add-on is gone");
        again.add_on.installed = f.add_on.installed;
        assert_eq!(build(&again, "1".into()), Ok(SourceConfig::AddOn(c)));
    }
}
