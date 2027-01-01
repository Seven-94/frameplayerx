//! Choosing one of this device's folders or files for a form's field, in
//! place of typing its path.

use super::folders::{self, Browse, FolderAction};
use super::local::{self, Place};
use super::page::{self, Go};
use super::sources::Back;
use super::theme;
use super::widgets::{self, Kind, ListArea};
use super::{View, icons};
use crate::services::libraries::{self, FolderError};
use egui::RichText;
use fp_core::source::{Entry, EntryKind};
use fp_core::volume;
use fp_sources::{LocalSource, SourceKind};
use std::path::{Path, PathBuf};

/// What is being chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// A library's folder.
    Folder,
    /// An SFTP source's private key.
    KeyFile,
    /// An add-on's zip.
    AddOn,
}

impl Pick {
    /// Leaves out of a folder's listing the files that can't be chosen, but
    /// for a library's videos, which are counted. Reads them: for a job
    /// thread.
    pub fn sift(self, entries: &mut Vec<Entry>) {
        entries.retain(|e| match e.kind {
            EntryKind::Directory => true,
            EntryKind::Video => self == Pick::Folder,
            EntryKind::Other => match self {
                Pick::Folder => false,
                Pick::KeyFile => volume::resolve(&e.location)
                    .is_some_and(|p| fp_sources::sftp::is_key_file(Path::new(&*p))),
                Pick::AddOn => is_zip(&e.name),
            },
        });
    }

    fn label(self) -> &'static str {
        match self {
            Pick::Folder => tr!("sources-folder"),
            Pick::KeyFile => tr!("source-key-file"),
            Pick::AddOn => tr!("source-kind-add-on"),
        }
    }
}

pub(super) fn is_zip(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".zip")
}

/// The page to choose on, over the form.
pub struct PathPicker {
    pub what: Pick,
    /// The folder shown, else the list of places.
    pub folder: Option<Browse>,
}

impl PathPicker {
    /// Opened where `path`, the one chosen so far, is; else at the places.
    /// What lists that folder.
    pub(super) fn open(what: Pick, path: &str) -> (PathPicker, Option<FolderAction>) {
        let path = Path::new(path.trim());
        let folder = match what {
            Pick::Folder => Some(path),
            Pick::KeyFile => path.parent(),
            Pick::AddOn => None,
        };
        let found = folder
            .filter(|p| p.is_absolute() && p.is_dir())
            .and_then(|p| way_to(p, &places()));
        let (folder, list) = found.unzip();
        (PathPicker { what, folder }, list)
    }

    /// Back to place `level` of the page's trail after the form: the places,
    /// then the folders down to the one shown.
    fn up_to(&mut self, level: usize) -> Back {
        match self.folder.as_mut() {
            Some(b) if level > 0 => b.up_to(level - 1),
            _ => {
                self.folder = None;
                Back::Done
            }
        }
    }

    /// One step back: the parent folder, the places, or out.
    pub fn back(&mut self) -> Back {
        match self.folder.as_mut() {
            Some(b) => b.up().unwrap_or_else(|| {
                self.folder = None;
                Back::Done
            }),
            None => Back::Leave,
        }
    }
}

/// Where to choose from: the places of On this device, and on a Linux PC
/// everything else (Windows lists all its drives there).
fn places() -> Vec<Place> {
    let mut places = local::places();
    if fp_core::on_a_pc() && !cfg!(windows) {
        places.push(Place {
            icon: icons::FOLDERS,
            name: tr!("picker-all-folders").into(),
            desc: "/".into(),
            source: crate::services::HOME_SOURCE.into(),
            location: Some("/".into()),
            root: "/".into(),
        });
    }
    places
}

/// Folder `path` as it is reached from the place it is in, and what lists it.
fn way_to(path: &Path, places: &[Place]) -> Option<(Browse, FolderAction)> {
    let stable = |p: &Path| {
        let location = fp_core::local::location(&p.components().collect::<PathBuf>())?;
        Some(volume::stable(&location).into_owned())
    };
    let mut at = stable(path)?;
    let mut below = Vec::new();
    let place = loop {
        if let Some(p) = places
            .iter()
            .find(|p| stable(&p.root).as_ref() == Some(&at))
        {
            break p;
        }
        let up = LocalSource::parent_of(&at)?;
        below.push(std::mem::replace(&mut at, up));
    };
    let (mut b, mut list) = place.open();
    for location in below.into_iter().rev() {
        list = b.enter(&folder_name(&location), location);
    }
    Some((b, list))
}

/// What a listing calls the folder at `location`: a Windows drive has a
/// name of its own.
fn folder_name(location: &str) -> String {
    let Some(path) = volume::resolve(location).map(|p| PathBuf::from(&*p)) else {
        return String::new();
    };
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => volume::mounted()
            .iter()
            .find(|v| v.mount == path)
            .map(volume::Volume::name)
            .unwrap_or_default(),
    }
}

/// The path of the folder shown, as the form shows it. `None` for the list
/// of a PC's drives.
fn path_of(b: &Browse) -> Option<String> {
    let path = match &b.location {
        Some(location) => libraries::display_location(location),
        None => local::places()
            .into_iter()
            .find(|p| p.source == b.source)
            .map(|p| p.root.display().to_string())?,
    };
    fp_core::local::is_path(&path).then_some(path)
}

/// The page over the form. A folder or file chosen goes into its field.
pub(super) fn page(ui: &mut egui::Ui, v: &mut View) {
    let Some(f) = v.state.sources.form.as_mut() else {
        return;
    };
    let title = f.title();
    let Some(mut picker) = f.picker.take() else {
        return;
    };
    let mut trail = vec![title, picker.what.label().to_string()];
    let mut chosen = None;
    let go = match picker.folder.as_mut() {
        None => {
            let go = page::trail_header(ui, &trail, Some(tr!("sources-local-desc")), |_| {});
            if let Some((b, list)) = local::place_list(ui, &places()) {
                picker.folder = Some(b);
                v.actions.push(list);
            }
            go
        }
        Some(b) => {
            trail.push(match b.stack.first().unwrap_or(&b.location) {
                Some(_) => tr!("picker-all-folders").to_string(),
                None => local::root_name(&b.source),
            });
            trail.extend(b.names.iter().cloned());
            folder(ui, v, &trail, picker.what, b, &mut chosen)
        }
    };
    let step = match go {
        None => Back::Done,
        Some(Go::Back) => picker.back(),
        Some(Go::To(0)) => Back::Leave,
        Some(Go::To(place)) => picker.up_to(place - 1),
    };
    let Some(f) = v.state.sources.form.as_mut() else {
        return;
    };
    if let Some(path) = chosen {
        match picker.what {
            Pick::Folder => f.address = path,
            Pick::KeyFile => f.key_file = path,
            Pick::AddOn => {
                if f.add_on.install(&path, f.editing.as_ref()) {
                    f.fill_in(SourceKind::AddOn);
                }
            }
        }
        return;
    }
    match step {
        Back::Leave => return,
        Back::Parent(list) => v.actions.push(*list),
        Back::Done => {}
    }
    f.picker = Some(picker);
}

/// Folder `b` to choose, or to choose a file in; what was pressed on its
/// header. The path chosen goes into `chosen`.
fn folder(
    ui: &mut egui::Ui,
    v: &mut View,
    trail: &[String],
    what: Pick,
    b: &mut Browse,
    chosen: &mut Option<String>,
) -> Option<Go> {
    let path = path_of(b);
    // A folder that holds the cards, or isn't one, can't be a library.
    // What else is wrong with one is said on the form.
    let usable = path.as_deref().filter(|p| {
        let library = || libraries::config_for(String::new(), String::new(), Path::new(p));
        what == Pick::Folder && !matches!(library(), Err(FolderError::HoldsDrives))
    });
    let mut facts: Vec<String> = path.iter().cloned().collect();
    if what == Pick::Folder && !b.loading {
        facts.push(folders::counts(&b.entries));
    }
    facts.retain(|f| !f.is_empty());
    let subtitle = facts.join("  ·  ");
    let go = page::trail_header(ui, trail, Some(&subtitle), |ui| {
        if let Some(path) = usable
            && widgets::button_sized(
                ui,
                Some(icons::CHECK),
                tr!("picker-use-folder"),
                Kind::Primary,
                44.0,
            )
            .clicked()
        {
            *chosen = Some(path.to_string());
        }
    });
    page::status(ui, b.loading, b.error.as_deref());
    let rows: Vec<Entry> = b
        .entries
        .iter()
        .filter(|e| e.kind != EntryKind::Video)
        .cloned()
        .collect();
    let mut enter = None;
    let mut area = egui::ScrollArea::vertical()
        .auto_shrink(false)
        .id_salt("path-picker");
    if !b.placed && !b.loading {
        area = area.vertical_scroll_offset(b.scrolled.get(&b.location).copied().unwrap_or(0.0));
        b.placed = true;
    }
    let listed = area.show_list(ui, |ui| {
        if rows.is_empty() && !b.loading && b.error.is_none() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                let text = match what {
                    Pick::Folder => tr!("picker-no-folders"),
                    Pick::KeyFile => tr!("picker-no-keys"),
                    Pick::AddOn => tr!("picker-no-add-ons"),
                };
                ui.label(RichText::new(text).color(theme::TEXT_2));
            });
        }
        for e in &rows {
            if !folders::row(ui, v, e, false).0 {
                continue;
            }
            if e.kind == EntryKind::Directory {
                enter = Some((e.name.clone(), e.location.clone()));
            } else {
                *chosen = Some(libraries::display_location(&e.location));
            }
        }
    });
    if b.placed && !b.loading {
        b.offset = listed.state.offset.y;
    }
    if let Some((name, location)) = enter {
        v.actions.push(b.enter(&name, location));
    }
    go
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::SourceForm;
    use crate::ui::sources::State;

    /// A place whose folder holds folders, a film, a key, an add-on and a
    /// note.
    fn place(name: &str) -> Place {
        let root =
            std::env::temp_dir().join(format!("fp-path-picker-{name}-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a").join("b")).unwrap();
        std::fs::write(root.join("a").join("film.mkv"), "x").unwrap();
        std::fs::write(root.join("note.txt"), "x").unwrap();
        std::fs::write(root.join("films.ZIP"), "x").unwrap();
        let head = "PuTTY-User-Key-File-3: ssh-ed25519";
        std::fs::write(root.join("mine.ppk"), head).unwrap();
        Place {
            icon: icons::HARD_DRIVE,
            name: String::new(),
            desc: String::new(),
            source: crate::services::HOME_SOURCE.into(),
            location: None,
            root,
        }
    }

    #[test]
    fn a_folder_chosen_before_opens_where_it_is() {
        let place = place("way");
        let deep = place.root.join("a").join("b");
        let places = [place];
        let (b, list) = way_to(&deep, &places).unwrap();
        assert_eq!(b.names, ["a", "b"]);
        assert_eq!(b.stack.len(), 2);
        assert_eq!(b.stack[0], None, "the place itself");
        let FolderAction::Browse { location, .. } = list else {
            panic!("{list:?}");
        };
        assert_eq!(location, b.location);
        assert_eq!(path_of(&b).map(PathBuf::from), Some(deep.clone()));

        let (top, _) = way_to(&places[0].root, &places).unwrap();
        assert!(top.names.is_empty() && top.location.is_none());
        assert!(way_to(places[0].root.parent().unwrap(), &places).is_none());

        // Back up the folders, to the places, to the form, to the types of
        // source, and out.
        let mut s = State::default();
        s.form = Some(SourceForm {
            picker: Some(PathPicker {
                what: Pick::Folder,
                folder: Some(b),
            }),
            ..Default::default()
        });
        assert_eq!(s.folder_mut().map(|b| b.names.len()), Some(2));
        assert!(s.back_in_form().is_some() && s.back_in_form().is_some());
        assert!(s.folder_mut().is_some_and(|b| b.location.is_none()));
        assert!(s.back_in_form().is_none() && s.folder_mut().is_none());
        assert!(s.picker().is_some(), "the places");
        assert!(s.back_in_form().is_none() && s.picker().is_none());
        assert!(s.form.as_ref().is_some_and(|f| !f.choosing));
        assert!(s.back_in_form().is_none() && s.form.as_ref().is_some_and(|f| f.choosing));
        assert!(s.back_in_form().is_none() && s.form.is_none());
        let _ = std::fs::remove_dir_all(&places[0].root);
    }

    #[test]
    fn only_what_can_be_chosen_is_listed() {
        let place = place("sift");
        let source = fp_sources::build(&fp_sources::SourceConfig::Local(fp_sources::LocalConfig {
            id: "here".into(),
            name: String::new(),
            root: place.root.clone(),
        }))
        .unwrap();
        let names = |what: Pick, below: Option<&str>| {
            let mut entries = source.list(below).unwrap();
            what.sift(&mut entries);
            entries.into_iter().map(|e| e.name).collect::<Vec<_>>()
        };
        let a = source.list(None).unwrap()[0].location.clone();
        assert_eq!(names(Pick::Folder, None), ["a"]);
        assert_eq!(names(Pick::KeyFile, None), ["a", "mine.ppk"]);
        assert_eq!(names(Pick::AddOn, None), ["a", "films.ZIP"]);
        assert_eq!(names(Pick::Folder, Some(&a)), ["b", "film.mkv"]);
        assert_eq!(names(Pick::KeyFile, Some(&a)), ["b"]);
        let _ = std::fs::remove_dir_all(&place.root);
    }
}
