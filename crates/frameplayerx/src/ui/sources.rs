//! Sources: the list of them, and the browser each kind gets.

use super::folders::Browse;
use super::page::{self, Card, Go};
use super::path_picker::{self, PathPicker};
use super::source_form::{SourceForm, add_form, edit, types_page};
use super::source_pin::{Lock, PinForm, lock_of, lock_source, pin_form};
use super::theme::{self, Weight};
use super::widgets::{self, Kind, ListArea, Tip};
use super::{FolderAction, Screen, View, catalog, downloads, feeds, icons, local};
use egui::{Align, Align2, Color32, Layout, RichText, Sense, Vec2};
use fp_sources::{SourceConfig, SourceKind};
use std::collections::{BTreeMap, HashMap, HashSet};

/// What the Sources page asks for.
#[derive(Clone, Debug)]
pub enum SourceAction {
    /// Opens a source at its top, in the browser its kind gets.
    Open(String),
    Add(SourceConfig, Option<usize>),
    /// Saves an edited source (the same id).
    Update(SourceConfig, Option<usize>),
    Remove(String),
    /// Unlock a source with its PIN (the form says when it is wrong).
    Unlock {
        source: String,
        pin: String,
    },
    /// Lock a source with a PIN again.
    Lock(String),
    /// Give a source a PIN, or take it away (`None`).
    SetPin {
        source: String,
        pin: Option<String>,
    },
    /// Scans a library now; `force` makes its thumbnails again.
    Rescan {
        source: String,
        force: bool,
    },
    /// Tries a library's videos that couldn't be read again.
    RetryFailed(String),
    DiscoverDlna,
    /// Saves an add-on's source once it says it can work so.
    CheckAddOn(SourceConfig),
    /// Request a Quick Connect code from a Jellyfin/Emby server.
    QuickConnectInitiate {
        address: String,
        insecure_tls: bool,
    },
    /// Poll for Quick Connect authorization.
    QuickConnectPoll {
        address: String,
        secret: String,
        insecure_tls: bool,
    },
}

/// The Sources page.
#[derive(Default)]
pub struct State {
    /// The source being browsed.
    pub open: Option<SourceView>,
    /// Sources left since the app started, by id (see [`State::keep`]).
    pub left: HashMap<String, SourceView>,
    /// Counts requests to sources, so answers reach the page that asked.
    seq: u64,
    pub form: Option<SourceForm>,
    /// Entering a source's PIN (to unlock it, or to set one).
    pub pin_form: Option<PinForm>,
    /// Sources with a PIN that were unlocked since FramePlayerX started.
    pub unlocked: HashSet<String>,
    pub dlna_found: Vec<fp_sources::DlnaDevice>,
    pub dlna_searching: bool,
    /// Libraries being scanned, with how far each got.
    pub scans: BTreeMap<String, String>,
}

impl State {
    /// A new request number (see [`State::seq`]).
    pub fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// Leaves the source open under Sources, if any, for another or for the
    /// list of them.
    pub fn leave(&mut self) {
        if let Some(sv) = self.open.take() {
            self.keep(sv);
        }
    }

    /// Keeps source page `sv`, being left, for [`State::take_left`] when
    /// it is a kind with filters: a library, a media server or a feed.
    pub fn keep(&mut self, mut sv: SourceView) {
        if !matches!(
            sv.page,
            SourcePage::Library(_) | SourcePage::Catalog(_) | SourcePage::Feed(_)
        ) {
            return;
        }
        sv.up_to(0);
        if let SourcePage::Feed(f) = &mut sv.page {
            f.left();
        }
        self.left.insert(sv.source.clone(), sv);
    }

    /// Source `id` at its top as it was left, if it was since the app
    /// started. What it shows is from then, to be brought up to date.
    pub fn take_left(&mut self, id: &str) -> Option<SourceView> {
        self.left.remove(id)
    }

    /// What is being chosen for the form with its folder browser, if it is
    /// open.
    pub fn picker(&mut self) -> Option<&mut PathPicker> {
        self.form.as_mut()?.picker.as_mut()
    }

    /// One step back in the form: in its folder browser, else to choosing
    /// another type or out of the form. Returns what must list again.
    pub fn back_in_form(&mut self) -> Option<FolderAction> {
        let Some(picker) = self.picker() else {
            self.form = self.form.take().and_then(SourceForm::back);
            return None;
        };
        match picker.back() {
            Back::Done => None,
            Back::Parent(a) => Some(*a),
            Back::Leave => {
                self.form.as_mut()?.picker = None;
                None
            }
        }
    }

    /// The folder listing on screen, if any.
    pub fn folder_mut(&mut self) -> Option<&mut Browse> {
        if self.picker().is_some() {
            return self.picker()?.folder.as_mut();
        }
        self.open.as_mut().and_then(SourceView::folder_mut)
    }

    /// The library page of `source`, if that is what is open.
    pub fn library_page(&mut self, source: &str) -> Option<&mut local::LibraryView> {
        match self.open.as_mut()? {
            SourceView {
                source: s,
                page: SourcePage::Library(l),
                ..
            } if s == source => Some(l),
            _ => None,
        }
    }

    /// The scene feed page of `source`, if that is what is open.
    pub fn feed_page(&mut self, source: &str) -> Option<&mut feeds::FeedView> {
        match self.open.as_mut()? {
            SourceView {
                source: s,
                page: SourcePage::Feed(f),
                ..
            } if s == source => Some(f),
            _ => None,
        }
    }

    /// One step back in the source browser, out of it to the list of
    /// sources from its top. Returns what must list again.
    pub fn back(&mut self) -> Option<FolderAction> {
        let sv = self.open.as_mut()?;
        match sv.back() {
            Back::Done => None,
            Back::Parent(a) => Some(*a),
            Back::Leave => {
                self.leave();
                None
            }
        }
    }
}

/// A source being browsed, in the browser its kind gets.
pub struct SourceView {
    pub source: String,
    pub name: String,
    pub page: SourcePage,
}

pub enum SourcePage {
    /// Files and folders (SMB, NFS, WebDAV, HTTP, DLNA, local folders), and
    /// what an add-on lists.
    Folders(Browse),
    /// The headset's folders and drives.
    Local(local::LocalView),
    /// A library's videos, and its folders.
    Library(local::LibraryView),
    /// A media server's libraries, series and films.
    Catalog(catalog::CatalogView),
    /// A DeoVR feed's or HereSphere API's scenes.
    Feed(feeds::FeedView),
    /// Each network source's downloads.
    Downloads(downloads::DownloadsView),
}

/// What going back in a source browser did.
pub enum Back {
    /// Stepped back inside the browser.
    Done,
    /// Back to a parent folder, which lists again.
    Parent(Box<FolderAction>),
    /// Left the browser.
    Leave,
}

impl SourceView {
    /// The folder listing on screen, if any.
    pub fn folder_mut(&mut self) -> Option<&mut Browse> {
        match &mut self.page {
            SourcePage::Folders(b) => Some(b),
            SourcePage::Local(l) => l.folder.as_mut(),
            SourcePage::Library(l) if l.folders => l.folder.as_mut(),
            SourcePage::Catalog(j) => j.folder_mut(),
            _ => None,
        }
    }

    /// The way from the source's top to where it is: each place's name, the
    /// source's own first.
    pub fn trail(&self) -> Vec<String> {
        let mut trail = vec![self.name.clone()];
        match &self.page {
            SourcePage::Folders(b) => trail.extend(b.names.iter().cloned()),
            SourcePage::Local(l) => {
                if let Some(b) = &l.folder {
                    trail.push(local::root_name(&b.source));
                    trail.extend(b.names.iter().cloned());
                }
            }
            SourcePage::Library(l) => {
                if l.folders {
                    trail.push(tr!("local-folders").to_string());
                    if let Some(b) = &l.folder {
                        trail.extend(b.names.iter().cloned());
                    }
                }
            }
            SourcePage::Catalog(j) => {
                trail.extend(j.pages.iter().skip(1).map(catalog::page_name));
                if let Some(b) = j.folder() {
                    trail.extend(b.names.iter().cloned());
                }
            }
            SourcePage::Feed(f) => trail.extend(f.details_title()),
            SourcePage::Downloads(d) => trail.extend(d.source.as_ref().map(|(_, n)| n.clone())),
        }
        trail
    }

    /// Back to place `level` of [`SourceView::trail`], 0 for the source's
    /// top.
    pub fn up_to(&mut self, level: usize) -> Back {
        match &mut self.page {
            SourcePage::Folders(b) => b.up_to(level),
            SourcePage::Local(l) if level == 0 => {
                l.folder = None;
                Back::Done
            }
            SourcePage::Local(l) => l.folder.as_mut().map_or(Back::Done, |b| b.up_to(level - 1)),
            SourcePage::Library(l) if level == 0 => {
                l.folders = false;
                Back::Done
            }
            SourcePage::Library(l) if l.folders => {
                l.folder.as_mut().map_or(Back::Done, |b| b.up_to(level - 1))
            }
            SourcePage::Library(_) => Back::Done,
            // A place inside a folder page's folders, or that page itself.
            SourcePage::Catalog(j) if j.folder().is_some() && level + 1 >= j.pages.len() => {
                let top = j.pages.len() - 1;
                j.folder_mut().map_or(Back::Done, |b| b.up_to(level - top))
            }
            SourcePage::Catalog(j) => {
                j.close_to(level + 1);
                Back::Done
            }
            SourcePage::Feed(f) => {
                f.filters_open = false;
                f.details = None;
                Back::Done
            }
            SourcePage::Downloads(d) => {
                d.source = None;
                Back::Done
            }
        }
    }

    /// One step back: the parent folder, the previous page, or out.
    pub fn back(&mut self) -> Back {
        match &mut self.page {
            SourcePage::Folders(b) => b.up().unwrap_or(Back::Leave),
            SourcePage::Local(l) => match l.folder.as_mut() {
                Some(b) => b.up().unwrap_or_else(|| {
                    l.folder = None;
                    Back::Done
                }),
                None => Back::Leave,
            },
            // Up the folders, then to the videos, then out.
            SourcePage::Library(l) if l.folders => match l.folder.as_mut() {
                Some(b) => b.up().unwrap_or_else(|| {
                    l.folders = false;
                    Back::Done
                }),
                None => {
                    l.folders = false;
                    Back::Done
                }
            },
            SourcePage::Catalog(j) if j.filters_open() => {
                j.show_filters(false);
                Back::Done
            }
            // Up a folder page's folders, then off it.
            SourcePage::Catalog(j) if j.folder().is_some_and(|b| !b.stack.is_empty()) => {
                j.folder_mut().and_then(Browse::up).unwrap_or(Back::Done)
            }
            SourcePage::Catalog(j) if j.pages.len() > 1 => {
                j.close_to(j.pages.len() - 1);
                Back::Done
            }
            SourcePage::Feed(f) if f.filters_open => {
                f.filters_open = false;
                Back::Done
            }
            SourcePage::Feed(f) if f.details.is_some() => {
                f.details = None;
                Back::Done
            }
            SourcePage::Downloads(d) if d.source.is_some() => {
                d.source = None;
                Back::Done
            }
            _ => Back::Leave,
        }
    }
}

pub(super) fn kind_icon(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Local => icons::HARD_DRIVE,
        SourceKind::Library => icons::BOOKS,
        SourceKind::Http => icons::GLOBE,
        SourceKind::WebDav => icons::CLOUD,
        SourceKind::Dlna => icons::BROADCAST,
        SourceKind::DeoVr | SourceKind::HereSphere => icons::VIRTUAL_REALITY,
        SourceKind::MediaBrowser | SourceKind::Plex => icons::MONITOR_PLAY,
        SourceKind::Smb | SourceKind::Nfs => icons::SHARE_NETWORK,
        SourceKind::Sftp => icons::TERMINAL_WINDOW,
        SourceKind::AddOn => icons::PUZZLE_PIECE,
    }
}

/// What the headset itself holds, as the Sources list and Home name it.
pub(super) fn local_name() -> &'static str {
    tr!("sources-local")
}

/// A kind of source, as the lists and the add form name it.
pub(super) fn kind_label(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Local => tr!("source-kind-local"),
        SourceKind::Library => tr!("source-kind-library"),
        SourceKind::Http => "HTTP",
        SourceKind::WebDav => "WebDAV",
        SourceKind::Dlna => "DLNA",
        SourceKind::DeoVr => tr!("source-kind-deovr"),
        SourceKind::HereSphere => tr!("source-kind-heresphere"),
        SourceKind::Smb => tr!("source-kind-smb"),
        SourceKind::Sftp => tr!("source-kind-sftp"),
        SourceKind::Nfs => tr!("source-kind-nfs"),
        SourceKind::MediaBrowser => "Jellyfin/Emby",
        SourceKind::Plex => "Plex",
        SourceKind::AddOn => tr!("source-kind-add-on"),
    }
}

/// A page title with an optional line under it and actions on the right.
fn page_header(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: Option<&str>,
    actions: impl FnOnce(&mut egui::Ui),
) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                RichText::new(title)
                    .font(theme::font(Weight::Bold, 30.0))
                    .color(theme::TEXT),
            );
            if let Some(s) = subtitle {
                ui.label(RichText::new(s).color(theme::TEXT_2));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), actions);
    });
    ui.add_space(14.0);
}

/// A rounded square holding an icon, the leading mark of a list row.
pub(super) fn icon_tile(ui: &mut egui::Ui, icon: &str, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(12), theme::SURFACE_3);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(size * 0.5),
        color,
    );
}

/// One row of the Sources list.
struct Row {
    id: String,
    name: String,
    desc: String,
    /// What Home's tile says under the name.
    facts: String,
    icon: &'static str,
    /// The headset itself: no PIN, can't be removed.
    builtin: bool,
    lock: Lock,
}

/// The headset first, then its downloads, then the sources the user added.
fn rows(v: &mut View) -> Vec<Row> {
    let local = Row {
        id: crate::services::LOCAL_HUB.into(),
        name: local_name().into(),
        desc: tr!("sources-local-desc").into(),
        facts: tr!("sources-local-facts").into(),
        icon: icons::HARD_DRIVES,
        builtin: true,
        lock: Lock::None,
    };
    // Counted from the sources not locked only, so it gives none away.
    let total = downloads::total(&downloads::counts(v));
    let downloads = Row {
        id: crate::services::DOWNLOADS_HUB.into(),
        name: tr!("downloads").into(),
        desc: if total.videos == 0 {
            tr!("downloads-desc").into()
        } else {
            downloads::summary(&total)
        },
        facts: if total.videos == 0 {
            tr!("downloads-none").into()
        } else {
            tr!("downloads-count", count = total.videos)
        },
        icon: icons::DOWNLOAD_SIMPLE,
        builtin: true,
        lock: Lock::None,
    };
    let v = &*v;
    [local, downloads]
        .into_iter()
        .chain(v.services.source_configs.iter().map(|c| {
            let lock = lock_of(v, c.id());
            let kind = match c {
                SourceConfig::Library(l) if !crate::services::libraries::present(l) => {
                    tr!("sources-library-not-inserted")
                }
                _ => kind_label(c.kind()),
            };
            // The list's line and Home's; a locked source's address can say
            // what is in it, so it shows neither.
            let (desc, facts) = match lock {
                Lock::Locked => (
                    format!("{kind} · {}", tr!("sources-locked")),
                    tr!("sources-locked").to_string(),
                ),
                Lock::Unlocked => (
                    format!("{kind} · {} · {}", c.address(), tr!("sources-unlocked")),
                    format!("{kind} · {}", tr!("sources-unlocked")),
                ),
                Lock::None => (format!("{kind} · {}", c.address()), kind.to_string()),
            };
            Row {
                id: c.id().to_string(),
                name: c.name().to_string(),
                desc,
                facts,
                icon: kind_icon(c.kind()),
                builtin: false,
                lock,
            }
        }))
        .collect()
}

pub fn sources(ui: &mut egui::Ui, v: &mut View) {
    if v.state.sources.pin_form.is_some() {
        pin_form(ui, v);
        return;
    }
    if v.state.sources.picker().is_some() {
        path_picker::page(ui, v);
        return;
    }
    if let Some(f) = &v.state.sources.form {
        let page = if f.choosing { types_page } else { add_form };
        // Editing adds the PIN rows: taller than the panel. Each form
        // scrolls on its own, so none opens where another was left.
        egui::ScrollArea::vertical()
            .id_salt(("source-form", f.title()))
            .auto_shrink(false)
            .show_list(ui, |ui| page(ui, v));
        return;
    }
    if v.state.sources.open.is_some() {
        browse(ui, v);
        return;
    }
    let desc = if v.settings.watch_history {
        tr!("sources-desc")
    } else {
        tr!("sources-desc-no-history")
    };
    page_header(ui, tr!("nav-sources"), Some(desc), |ui| {
        if widgets::button(ui, Some(icons::PLUS), tr!("sources-add"), Kind::Primary).clicked() {
            v.state.sources.form = Some(SourceForm::adding());
        }
    });
    egui::ScrollArea::vertical()
        .id_salt("sources")
        .show_list(ui, |ui| {
            widgets::section_label(ui, tr!("sources-heading"));
            ui.add_space(4.0);
            widgets::card(ui, |ui| {
                for (i, row) in rows(v).into_iter().enumerate() {
                    if i > 0 {
                        let x = ui.max_rect().x_range();
                        ui.painter().hline(
                            (x.min + 84.0)..=(x.max - 16.0),
                            ui.cursor().top(),
                            egui::Stroke::new(1.0_f32, theme::STROKE),
                        );
                    }
                    list_row(ui, v, row);
                }
            });
        });
}

fn list_row(ui: &mut egui::Ui, v: &mut View, row: Row) {
    let Row {
        id,
        name,
        desc,
        icon,
        builtin,
        lock,
        ..
    } = row;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                icon_tile(ui, icon, 52.0, theme::ACCENT_HOVER);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        RichText::new(&name)
                            .font(theme::font(Weight::SemiBold, 19.0))
                            .color(theme::TEXT),
                    );
                    ui.label(
                        RichText::new(&desc)
                            .font(theme::font(Weight::Regular, 15.0))
                            .color(theme::TEXT_2),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if lock == Lock::Locked {
                        if widgets::button_sized(
                            ui,
                            Some(icons::LOCK),
                            tr!("sources-unlock"),
                            Kind::Secondary,
                            44.0,
                        )
                        .clicked()
                        {
                            v.state.sources.pin_form = Some(PinForm {
                                source: id.clone(),
                                name: name.clone(),
                                ..Default::default()
                            });
                        }
                        return;
                    }
                    if !builtin {
                        if widgets::icon_button(ui, icons::PENCIL_SIMPLE, 44.0, false)
                            .tip(tr!("sources-edit"))
                            .clicked()
                        {
                            edit(v, &id);
                        }
                        let tip = if lock == Lock::Unlocked {
                            tr!("sources-lock")
                        } else {
                            tr!("sources-lock-pin")
                        };
                        if widgets::icon_button(ui, icons::LOCK_OPEN, 44.0, false)
                            .tip(tip)
                            .clicked()
                        {
                            lock_source(v, &id, &name);
                        }
                    }
                    if widgets::button_sized(
                        ui,
                        Some(icons::FOLDER_OPEN),
                        tr!("sources-browse"),
                        Kind::Secondary,
                        44.0,
                    )
                    .clicked()
                    {
                        v.actions.push(SourceAction::Open(id.clone()));
                    }
                });
            });
        });
}

/// The source being browsed, in the browser its kind gets.
fn browse(ui: &mut egui::Ui, v: &mut View) {
    let Some(mut sv) = v.state.sources.open.take() else {
        return;
    };
    // The list of sources first, then the source's own places.
    let mut trail = vec![tr!("nav-sources").to_string()];
    trail.extend(sv.trail());
    let go = match &mut sv.page {
        SourcePage::Folders(b) => super::folders::page(ui, v, &trail, b),
        SourcePage::Local(l) => local::page(ui, v, &trail, l),
        SourcePage::Library(l) => local::library_page(ui, v, &sv.source, &trail, l),
        SourcePage::Catalog(j) => catalog::page(ui, v, &sv.source, &trail, j),
        SourcePage::Feed(f) => feeds::page(ui, v, &sv.source, &trail, f),
        SourcePage::Downloads(d) => downloads::page(ui, v, &trail, d),
    };
    let step = match go {
        None => Back::Done,
        Some(Go::Back) => sv.back(),
        Some(Go::To(0)) => Back::Leave,
        Some(Go::To(place)) => sv.up_to(place - 1),
    };
    match step {
        Back::Done => {}
        Back::Parent(a) => v.actions.push(*a),
        Back::Leave => return v.state.sources.keep(sv),
    }
    // Something on the page may have opened another source meanwhile.
    if v.state.sources.open.is_none() {
        v.state.sources.open = Some(sv);
    }
}

/// Home's sources: each opens its browser, the last adds one. In a row
/// that scrolls sideways, or with `grid`, when nothing is above them, in
/// rows filling the page. Locked sources stay out until unlocked under
/// Sources.
pub fn source_row(ui: &mut egui::Ui, v: &mut View, grid: bool) {
    let rows: Vec<Row> = rows(v)
        .into_iter()
        .filter(|r| r.lock != Lock::Locked)
        .collect();
    let add = |ui: &mut egui::Ui, i: usize| {
        let Some(row) = rows.get(i) else {
            let c = page::card(
                ui,
                v.thumbs,
                &Card {
                    placeholder: icons::PLUS,
                    tint: theme::ACCENT_HOVER,
                    title: tr!("sources-add-a-source"),
                    facts: tr!("sources-add-a-source-facts"),
                    play: false,
                    ..Card::default()
                },
            );
            if c.open {
                v.state.screen = Screen::Sources;
                v.state.sources.open = None;
                v.state.sources.form = Some(SourceForm::adding());
            }
            return;
        };
        // A padlock to lock it: always there with a PIN set, on pointing
        // otherwise (it then asks for one).
        let tip = if row.lock == Lock::Unlocked {
            tr!("sources-lock")
        } else {
            tr!("sources-lock-pin")
        };
        let lockable = (!row.builtin).then_some((icons::LOCK_OPEN, tip));
        let c = page::card(
            ui,
            v.thumbs,
            &Card {
                placeholder: row.icon,
                tint: theme::ACCENT_HOVER,
                title: &row.name,
                facts: &row.facts,
                play: false,
                action: lockable,
                action_always: row.lock == Lock::Unlocked,
                ..Card::default()
            },
        );
        if c.action {
            lock_source(v, &row.id, &row.name);
        } else if c.open {
            v.actions.push(SourceAction::Open(row.id.clone()));
        }
    };
    let n = rows.len() + 1;
    if grid {
        page::section_title(ui, tr!("nav-sources"), None);
        page::grid(ui, n, page::LANDSCAPE.x, add);
    } else {
        page::carousel(ui, tr!("nav-sources"), None, n, add);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_climbs_folders_then_leaves_the_source() {
        let mut s = State {
            open: Some(SourceView {
                source: "nas".into(),
                name: "NAS".into(),
                page: SourcePage::Folders(Browse {
                    source: "nas".into(),
                    location: Some("smb://nas/v/a".into()),
                    stack: vec![None, Some("smb://nas/v".into())],
                    names: vec!["v".into(), "a".into()],
                    filter: "beach".into(),
                    ..Default::default()
                }),
            }),
            ..Default::default()
        };
        match s.back() {
            Some(FolderAction::Browse { source, location }) => {
                assert_eq!(source, "nas");
                assert_eq!(location.as_deref(), Some("smb://nas/v"));
            }
            other => panic!("{other:?}"),
        }
        assert!(
            s.folder_mut()
                .is_some_and(|b| b.filter.is_empty() && b.loading)
        );
        assert!(matches!(
            s.back(),
            Some(FolderAction::Browse { location: None, .. })
        ));
        assert!(s.back().is_none());
        assert!(s.open.is_none());
    }

    #[test]
    fn back_closes_inner_pages_first() {
        let mut s = State::default();
        let local = local::LocalView {
            folder: Some(Browse {
                source: crate::services::HOME_SOURCE.into(),
                ..Default::default()
            }),
        };
        s.open = Some(SourceView {
            source: crate::services::LOCAL_HUB.into(),
            name: "On this device".into(),
            page: SourcePage::Local(local),
        });
        // The folder closes, back to the headset's page...
        assert!(s.back().is_none());
        assert!(s.open.is_some() && s.folder_mut().is_none());
        // ...then the page itself.
        assert!(s.back().is_none());
        assert!(s.open.is_none());

        // A library's folders: up to its top, then its videos, then out.
        let mut lib = local::LibraryView::new("movies");
        lib.folders = true;
        lib.folder = Some(Browse {
            source: "movies".into(),
            location: Some("/v/Movies/Old".into()),
            stack: vec![None],
            ..Default::default()
        });
        s.open = Some(SourceView {
            source: "movies".into(),
            name: "Movies".into(),
            page: SourcePage::Library(lib),
        });
        assert!(matches!(
            s.back(),
            Some(FolderAction::Browse { location: None, .. })
        ));
        assert!(s.back().is_none());
        assert!(s.open.is_some() && s.folder_mut().is_none(), "its videos");
        assert!(s.back().is_none());
        assert!(s.open.is_none());

        let mut j = catalog::CatalogView::new(1);
        j.pages.push(catalog::Page {
            seq: 2,
            request_seq: None,
            loading: false,
            error: None,
            body: catalog::Body::Item {
                item: Box::default(),
                extras: Vec::new(),
                streams: catalog::Asked::Never,
            },
        });
        s.open = Some(SourceView {
            source: "jf".into(),
            name: "Jellyfin".into(),
            page: SourcePage::Catalog(j),
        });
        assert!(s.back().is_none());
        assert!(matches!(
            s.open.as_ref().map(|v| &v.page),
            Some(SourcePage::Catalog(j)) if j.pages.len() == 1
        ));
    }

    #[test]
    fn the_trail_names_each_folder_and_goes_back_to_any_of_them() {
        let mut b = Browse {
            source: "nas".into(),
            ..Default::default()
        };
        b.enter("Films", "smb://nas/v/Films".into());
        b.enter("2026", "smb://nas/v/Films/2026".into());
        assert_eq!(b.stack, [None, Some("smb://nas/v/Films".into())]);
        let mut sv = SourceView {
            source: "nas".into(),
            name: "NAS".into(),
            page: SourcePage::Folders(b),
        };
        assert_eq!(sv.trail(), ["NAS", "Films", "2026"]);
        // Where it is already: nothing to list.
        assert!(matches!(sv.up_to(2), Back::Done));
        match sv.up_to(0) {
            Back::Parent(a) => assert!(matches!(*a, FolderAction::Browse { location: None, .. })),
            _ => panic!("the top lists again"),
        }
        assert_eq!(sv.trail(), ["NAS"]);
        assert!(sv.folder_mut().is_some_and(|b| b.stack.is_empty()));

        let mut j = catalog::CatalogView::new(1);
        for seq in [2, 3] {
            j.pages.push(catalog::Page {
                seq,
                request_seq: None,
                loading: false,
                error: None,
                body: catalog::Body::Item {
                    item: Box::default(),
                    extras: Vec::new(),
                    streams: catalog::Asked::Never,
                },
            });
        }
        let mut sv = SourceView {
            source: "jf".into(),
            name: "Jellyfin".into(),
            page: SourcePage::Catalog(j),
        };
        assert_eq!(sv.trail().len(), 3);
        assert!(matches!(sv.up_to(0), Back::Done));
        assert_eq!(sv.trail(), ["Jellyfin"], "the server's home");
    }

    #[test]
    fn a_servers_folders_library_is_browsed_as_folders_and_left_by_back() {
        let folders = |stack_to: &[(&str, &str)]| {
            let mut b = Browse {
                source: "jf".into(),
                location: Some("view".into()),
                ..Default::default()
            };
            for (name, location) in stack_to {
                b.enter(name, (*location).into());
            }
            let mut j = catalog::CatalogView::new(1);
            j.pages.push(catalog::Page {
                seq: 2,
                request_seq: None,
                loading: false,
                error: None,
                body: catalog::Body::Folders {
                    name: "Folders".into(),
                    browse: Box::new(b),
                },
            });
            SourceView {
                source: "jf".into(),
                name: "Jellyfin".into(),
                page: SourcePage::Catalog(j),
            }
        };
        let mut sv = folders(&[("Movies", "movies"), ("Alien", "alien")]);
        assert_eq!(sv.trail(), ["Jellyfin", "Folders", "Movies", "Alien"]);
        assert!(sv.folder_mut().is_some(), "its listings come to it");
        match sv.back() {
            Back::Parent(a) => assert!(matches!(
                *a,
                FolderAction::Browse { location: Some(ref l), .. } if l == "movies"
            )),
            _ => panic!("back goes up a folder"),
        }
        match sv.up_to(1) {
            Back::Parent(a) => assert!(matches!(
                *a,
                FolderAction::Browse { location: Some(ref l), .. } if l == "view"
            )),
            _ => panic!("the trail goes to the library's top"),
        }
        assert_eq!(sv.trail(), ["Jellyfin", "Folders"]);
        assert!(matches!(sv.back(), Back::Done), "off the page");
        assert_eq!(sv.trail(), ["Jellyfin"], "to the server's home");

        let mut sv = folders(&[("Movies", "movies")]);
        assert!(matches!(sv.up_to(0), Back::Done));
        assert_eq!(sv.trail(), ["Jellyfin"]);
    }
}
