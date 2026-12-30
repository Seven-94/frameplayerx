//! Downloads, a place in Sources and a tile on Home: every network source
//! with how many of its videos are downloaded, a locked one only as locked,
//! with Unlock. A source opens on its downloads and how each is going, a
//! media server's episodes under their show. And the Download button on a
//! video's page, and on a season's.

use super::confirm::Confirm;
use super::delete_file::{CHECK_RETRY, ServerCheck};
use super::theme::{self, Weight};
use super::widgets::{self, Kind, ListArea, Tip};
use super::{Actions, page};
use super::{PinForm, View, icons};
use crate::playback::OpenRequest;
use crate::wording::{display_title, fmt_size};
use egui::{Align, Layout, RichText, Sense, Vec2};
use fp_library::{Download, DownloadCount, DownloadState, MediaId, MediaRecord};
use fp_sources::{Browsing, CatalogItem, SourceConfig};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Starting and stopping downloads.
#[derive(Clone, Debug)]
pub enum DownloadAction {
    /// Asks a video's server whether it may be downloaded.
    Check { source_id: String, location: String },
    /// Downloads videos, in this order, to where Settings › General ›
    /// Download to says: one, or a season, which `title` names.
    Start {
        reqs: Vec<OpenRequest>,
        title: String,
    },
    /// Stops downloads, or deletes finished ones; the videos stay.
    Remove(Vec<MediaId>),
    /// Tries failed downloads again.
    Retry(Vec<MediaId>),
}

/// A source's downloads by their videos' locations.
type ByLocation = Arc<HashMap<String, Download>>;

/// Downloads, wherever they show.
#[derive(Default)]
pub struct State {
    /// Whether videos may be downloaded, by source and location, as their
    /// servers answered.
    pub checks: HashMap<(String, String), ServerCheck>,
    /// Videos whose Download was pressed, until their download is noted.
    pub asked: HashSet<String>,
    /// Cancelling or removing one, or a season's.
    removing: Confirm<Vec<MediaId>>,
    /// How many each source has, as read at a generation of the downloads
    /// with these sources hidden.
    counts: Option<(u64, fp_library::Hidden, HashMap<String, DownloadCount>)>,
    /// A source's downloads, as read at a generation of the downloads.
    of_source: Option<(u64, String, ByLocation)>,
}

impl State {
    /// They are counted and read afresh when next drawn.
    pub fn refresh(&mut self) {
        self.counts = None;
        self.of_source = None;
    }
}

/// The Downloads place: its list of sources, or one source's downloads.
#[derive(Default)]
pub struct DownloadsView {
    /// The source whose downloads show (id and name), else the list.
    pub source: Option<(String, String)>,
    /// The downloads shown, as read at a generation of the downloads.
    rows: Option<(u64, Vec<Group>)>,
}

impl DownloadsView {
    /// Reads the downloads again: their videos changed.
    pub fn reload(&mut self) {
        self.rows = None;
    }
}

/// Downloads listed together.
struct Group {
    /// The show they are episodes of.
    show: Option<String>,
    rows: Vec<Row>,
}

struct Row {
    /// What it is called in its group.
    title: String,
    record: MediaRecord,
    download: Download,
    /// The picture kept with the download, else the video's.
    picture: Option<String>,
    /// How tall it was when last drawn, 0 before.
    height: Cell<f32>,
}

/// Whether a source's videos can be downloaded: those on a network.
pub fn network(c: &SourceConfig) -> bool {
    !c.kind().is_local()
}

/// How many downloads each source not locked has.
pub(super) fn counts(v: &mut View) -> HashMap<String, DownloadCount> {
    let generation = v.services.downloads.generation();
    let hidden = v.services.library.hidden();
    if let Some((g, h, c)) = &v.state.downloads.counts
        && *g == generation
        && *h == hidden
    {
        return c.clone();
    }
    let counts: HashMap<_, _> = v
        .services
        .library
        .download_counts()
        .unwrap_or_default()
        .into_iter()
        .collect();
    v.state.downloads.counts = Some((generation, hidden, counts.clone()));
    counts
}

/// "3 downloads · 12.4 GB · 1 not finished", or "No downloads".
pub(super) fn summary(c: &DownloadCount) -> String {
    if c.videos == 0 {
        return tr!("downloads-none").to_string();
    }
    let mut s = format!(
        "{} · {}",
        tr!("downloads-count", count = c.videos),
        fmt_size(c.bytes)
    );
    if c.unfinished > 0 {
        s += &format!(" · {}", tr!("downloads-unfinished", count = c.unfinished));
    }
    s
}

/// Every source's downloads added up.
pub(super) fn total(counts: &HashMap<String, DownloadCount>) -> DownloadCount {
    counts
        .values()
        .fold(DownloadCount::default(), |a, c| DownloadCount {
            videos: a.videos + c.videos,
            unfinished: a.unfinished + c.unfinished,
            bytes: a.bytes + c.bytes,
        })
}

fn locked(v: &View, source: &str) -> bool {
    crate::pin::locked(&v.settings.source_pins, &v.state.sources.unlocked, source)
}

/// Where new downloads go, and the room there.
fn destination(v: &View) -> String {
    let root = crate::services::downloads::root_location(v.settings.download_to.as_ref());
    let place = match &v.settings.download_to {
        None => tr!("downloads-to-headset").to_string(),
        Some(c) => tr!("downloads-to-card", card = c.label.as_str()),
    };
    if crate::services::downloads::path_of(&root).is_none() {
        return format!("{place} · {}", tr!("downloads-card-missing"));
    }
    match crate::services::downloads::room_at(&root) {
        Some(free) => format!("{place} · {}", tr!("downloads-free", size = fmt_size(free))),
        None => place,
    }
}

/// The Downloads place under the way to it, `trail`; what was pressed on
/// the header.
pub fn page(
    ui: &mut egui::Ui,
    v: &mut View,
    trail: &[String],
    d: &mut DownloadsView,
) -> Option<page::Go> {
    if let Some((source, _)) = d.source.clone() {
        if locked(v, &source) || v.services.source_config(&source).is_none() {
            d.source = None;
            d.rows = None;
        } else {
            return source_page(ui, v, trail, &source, d);
        }
    }
    let subtitle = destination(v);
    let go = page::trail_header(ui, trail, Some(&subtitle), |_| {});
    let configs: Vec<SourceConfig> = v
        .services
        .source_configs
        .iter()
        .filter(|c| network(c))
        .cloned()
        .collect();
    if configs.is_empty() {
        page::empty_state(
            ui,
            icons::DOWNLOAD_SIMPLE,
            tr!("downloads-no-sources"),
            tr!("downloads-no-sources-desc"),
            |_| {},
        );
        return go;
    }
    let counts = counts(v);
    egui::ScrollArea::vertical()
        .id_salt("downloads")
        .auto_shrink(false)
        .show_list(ui, |ui| {
            widgets::card(ui, |ui| {
                for (i, c) in configs.iter().enumerate() {
                    if i > 0 {
                        let x = ui.max_rect().x_range();
                        ui.painter().hline(
                            (x.min + 84.0)..=(x.max - 16.0),
                            ui.cursor().top(),
                            egui::Stroke::new(1.0_f32, theme::STROKE),
                        );
                    }
                    if source_row(ui, v, c, counts.get(c.id())) {
                        d.source = Some((c.id().to_string(), c.name().to_string()));
                        d.rows = None;
                    }
                }
            });
        });
    go
}

/// A source in the Downloads list: its count, or Locked and Unlock.
/// Whether it was opened.
fn source_row(
    ui: &mut egui::Ui,
    v: &mut View,
    c: &SourceConfig,
    count: Option<&DownloadCount>,
) -> bool {
    let is_locked = locked(v, c.id());
    let desc = if is_locked {
        tr!("sources-locked").to_string()
    } else {
        summary(&count.copied().unwrap_or_default())
    };
    let mut open = false;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                super::sources::icon_tile(
                    ui,
                    super::sources::kind_icon(c.kind()),
                    52.0,
                    theme::ACCENT_HOVER,
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        RichText::new(c.name())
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
                    if is_locked {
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
                                source: c.id().to_string(),
                                name: c.name().to_string(),
                                downloads: true,
                                ..Default::default()
                            });
                        }
                    } else {
                        open = widgets::button_sized(
                            ui,
                            Some(icons::FOLDER_OPEN),
                            tr!("downloads-open"),
                            Kind::Secondary,
                            44.0,
                        )
                        .clicked();
                    }
                });
            });
        });
    open
}

fn load(v: &View, source: &str) -> Vec<Group> {
    let rows = v
        .services
        .library
        .downloads_of(source)
        .unwrap_or_default()
        .into_iter()
        .map(|(record, download)| {
            let kept = download.location_of(crate::services::downloads::PICTURE);
            let picture = crate::services::downloads::path_of(&kept)
                .is_some_and(|p| p.is_file())
                .then_some(kept)
                .or_else(|| record.picture());
            Row {
                title: display_title(&record.title),
                record,
                download,
                picture,
                height: Cell::default(),
            }
        })
        .collect();
    let shows = v
        .services
        .source_config(source)
        .is_some_and(|c| c.kind().browsing() == Browsing::Catalog);
    if shows {
        by_show(rows)
    } else {
        vec![Group { show: None, rows }]
    }
}

/// Puts episodes under their show in the order they are watched, the show
/// last downloaded from first; the other videos, as they come, before them.
fn by_show(rows: Vec<Row>) -> Vec<Group> {
    type Episode = ((Option<u32>, u32), Row);
    let mut others = Vec::new();
    let mut shows: Vec<(String, Vec<Episode>)> = Vec::new();
    for mut row in rows {
        let Some((show, number)) = crate::services::downloads::episode(&row.record) else {
            others.push(row);
            continue;
        };
        // "Show S1:E2 · Title" without the show, which is above it.
        if let Some(rest) = row.record.title.strip_prefix(&show) {
            row.title = display_title(rest);
        }
        match shows.iter_mut().find(|(name, _)| *name == show) {
            Some((_, episodes)) => episodes.push((number, row)),
            None => shows.push((show, vec![(number, row)])),
        }
    }
    let shows = shows.into_iter().map(|(show, mut episodes)| {
        episodes.sort_by_key(|(number, _)| *number);
        Group {
            show: Some(show),
            rows: episodes.into_iter().map(|(_, row)| row).collect(),
        }
    });
    let others = (!others.is_empty()).then_some(Group {
        show: None,
        rows: others,
    });
    others.into_iter().chain(shows).collect()
}

/// One source's downloads, newest first, a media server's episodes under
/// their show.
fn source_page(
    ui: &mut egui::Ui,
    v: &mut View,
    trail: &[String],
    source: &str,
    d: &mut DownloadsView,
) -> Option<page::Go> {
    let generation = v.services.downloads.generation();
    if d.rows.as_ref().is_none_or(|(g, _)| *g != generation) {
        d.rows = Some((generation, load(v, source)));
    }
    let go = page::trail_header(ui, trail, None, |_| {});
    let groups = d
        .rows
        .as_ref()
        .map(|(_, g)| g.as_slice())
        .unwrap_or_default();
    if groups.iter().all(|g| g.rows.is_empty()) {
        page::empty_state(
            ui,
            icons::DOWNLOAD_SIMPLE,
            tr!("downloads-empty"),
            tr!("downloads-empty-desc"),
            |_| {},
        );
        return go;
    }
    egui::ScrollArea::vertical()
        .id_salt(("downloads", source))
        .auto_shrink(false)
        .show_list(ui, |ui| {
            for (i, group) in groups.iter().enumerate() {
                if let Some(show) = &group.show {
                    if i > 0 {
                        ui.add_space(18.0);
                    }
                    page::section_title(ui, show, None);
                }
                for row in &group.rows {
                    // One out of view only takes its room.
                    ui.push_id(row.record.id, |ui| {
                        let room = Vec2::new(ui.available_width(), row.height.get());
                        let rect = egui::Rect::from_min_size(ui.cursor().min, room);
                        if room.y > 0.0 && !ui.is_rect_visible(rect) {
                            ui.allocate_space(room);
                        } else {
                            download_row(ui, v, row);
                            row.height.set(ui.min_rect().height());
                        }
                    });
                    ui.add_space(8.0);
                }
            }
        });
    go
}

/// Where a download is: on the headset, or a card, inserted or not.
fn place(d: &Download) -> String {
    let Some(rest) = d.folder.strip_prefix(fp_core::volume::SCHEME) else {
        return tr!("downloads-on-headset").to_string();
    };
    let id = rest.split('/').next().unwrap_or_default();
    match fp_core::volume::mounted()
        .into_iter()
        .find(|m| m.id.as_deref() == Some(id))
    {
        Some(card) => tr!("downloads-on-card", card = card.name()),
        None => tr!("downloads-card-out").to_string(),
    }
}

/// How a download is going: done, under way, waiting or stopped.
fn progress_text(v: &View, d: &Download) -> (String, bool) {
    match d.state {
        DownloadState::Done => (fmt_size(d.bytes()), false),
        DownloadState::Failed => (
            tr!(
                "download-failed",
                error = d.error.as_deref().unwrap_or_default()
            ),
            true,
        ),
        DownloadState::Waiting => {
            let downloads = &v.services.downloads;
            let text = if let Some(p) = downloads.progress().filter(|p| p.media_id == d.media_id) {
                let mut parts = vec![under_way(&p)];
                parts.push(match p.size {
                    Some(size) => tr!(
                        "download-of",
                        done = fmt_size(p.received),
                        size = fmt_size(size)
                    ),
                    None => fmt_size(p.received),
                });
                if p.speed > 0.0 {
                    parts.push(tr!("download-speed", speed = fmt_size(p.speed as u64)));
                }
                parts.join(" · ")
            } else if v.playback.as_ref().is_some_and(|p| p.streams) {
                tr!("download-waits-streaming").to_string()
            } else if let Some(error) = downloads.retrying(d.media_id) {
                tr!("download-retrying", error = error)
            } else {
                tr!("download-waiting").to_string()
            };
            (text, false)
        }
    }
}

/// The size of a download's picture.
const PICTURE: Vec2 = Vec2::new(192.0, 108.0);

fn download_row(ui: &mut egui::Ui, v: &mut View, row: &Row) {
    let d = &row.download;
    let (state, failed) = progress_text(v, d);
    let place = place(d);
    let here = crate::services::downloads::path_of(&d.video_location()).is_some();
    widgets::card(ui, |ui| {
        egui::Frame::new()
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 18.0;
                    let (rect, _) = ui.allocate_exact_size(PICTURE, Sense::hover());
                    page::picture(
                        ui,
                        v.thumbs,
                        row.picture.as_deref(),
                        rect,
                        10,
                        icons::FILM_STRIP,
                    );
                    // The buttons first, from the right, so the text knows its
                    // room.
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let (idle, icon) = if d.state == DownloadState::Done {
                            (tr!("download-remove"), icons::TRASH)
                        } else {
                            (tr!("download-cancel"), icons::X_CIRCLE)
                        };
                        let mut parts = Parts {
                            state: v.state,
                            services: v.services,
                            actions: v.actions,
                        };
                        remove_button(ui, &mut parts, d, idle, icon);
                        if d.state == DownloadState::Failed
                            && widgets::button(
                                ui,
                                Some(icons::ARROW_CLOCKWISE),
                                tr!("download-retry"),
                                Kind::Secondary,
                            )
                            .clicked()
                        {
                            v.actions.push(DownloadAction::Retry(vec![d.media_id]));
                        }
                        if d.state == DownloadState::Done
                            && here
                            && widgets::button(
                                ui,
                                Some(icons::PLAY),
                                tr!("player-play"),
                                Kind::Primary,
                            )
                            .clicked()
                        {
                            v.actions.push(super::library::open_record(&row.record));
                        }
                        ui.add_space(8.0);
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(&row.title)
                                    .font(theme::font(Weight::SemiBold, 19.0))
                                    .color(theme::TEXT),
                            );
                            ui.label(
                                RichText::new(&state)
                                    .font(theme::font(Weight::Regular, 15.0))
                                    .color(if failed { theme::ERROR } else { theme::TEXT_2 }),
                            );
                            ui.label(
                                RichText::new(&place)
                                    .font(theme::font(Weight::Regular, 15.0))
                                    .color(theme::TEXT_3),
                            );
                        });
                    });
                });
            });
    });
}

/// What the Download button needs of the view: few enough fields that a
/// page can lend them while it holds the rest.
pub(super) struct Parts<'a> {
    pub state: &'a mut super::UiState,
    pub services: &'a crate::services::Services,
    pub actions: &'a mut Actions,
}

/// Whether the video at `location` of `source_id` may be downloaded,
/// asking its server once in the background when only it can tell.
fn allowed(p: &mut Parts, source_id: &str, location: &str) -> bool {
    if p.services.opener.source(source_id).is_none() {
        return false;
    }
    if let Some(allowed) = p.services.opener.download_allowed_in(source_id, location) {
        return allowed;
    }
    let key = (source_id.to_string(), location.to_string());
    match p.state.downloads.checks.get(&key) {
        Some(ServerCheck::Answered(allowed)) => *allowed,
        Some(ServerCheck::Asking) => false,
        Some(ServerCheck::Failed(at)) if at.elapsed() < CHECK_RETRY => false,
        _ => {
            p.state.downloads.checks.insert(key, ServerCheck::Asking);
            p.actions.push(DownloadAction::Check {
                source_id: source_id.to_string(),
                location: location.to_string(),
            });
            false
        }
    }
}

/// "Downloading 42 %", or "Downloading…" when the size isn't known.
fn under_way(p: &crate::services::downloads::Progress) -> String {
    match p.fraction() {
        Some(f) => {
            let percent = (f * 100.0).floor() as u32;
            tr!("download-progress", percent = percent)
        }
        None => tr!("download-under-way").to_string(),
    }
}

/// A video's Download button; once pressed, how its download is going,
/// with Cancel download or Remove download, which ask again, or Retry.
pub(super) fn button(ui: &mut egui::Ui, mut p: Parts, req: &OpenRequest, title: &str) {
    let library = &p.services.library;
    // Its library row has the location its source keeps for it.
    let stable = req
        .source_id
        .as_deref()
        .and_then(|s| p.services.opener.source(s))
        .and_then(|s| s.canonical_location(&req.location));
    let record = [Some(req.location.clone()), stable]
        .into_iter()
        .flatten()
        .find_map(|l| library.get_by_location(&l).ok().flatten());
    let download = record
        .as_ref()
        .and_then(|r| library.download(r.id).ok().flatten());
    let Some(d) = download else {
        if p.state.downloads.asked.contains(&req.location) {
            ui.add_enabled_ui(false, |ui| {
                widgets::button(
                    ui,
                    Some(icons::DOWNLOAD_SIMPLE),
                    tr!("download-starting"),
                    Kind::Secondary,
                )
            });
            return;
        }
        let source = req
            .source_id
            .clone()
            .or_else(|| fp_sources::location_owner(&req.location))
            .or_else(|| record.as_ref().map(|r| r.source_id.clone()));
        let Some(source) = source.filter(|s| !s.is_empty()) else {
            return;
        };
        if allowed(&mut p, &source, &req.location)
            && widgets::button(
                ui,
                Some(icons::DOWNLOAD_SIMPLE),
                tr!("download"),
                Kind::Secondary,
            )
            .tip(tr!("download-tip"))
            .clicked()
        {
            p.state.downloads.asked.insert(req.location.clone());
            p.actions.push(DownloadAction::Start {
                reqs: vec![OpenRequest {
                    source_id: Some(source),
                    ..req.clone()
                }],
                title: title.to_string(),
            });
        }
        return;
    };
    match d.state {
        DownloadState::Failed => {
            if widgets::button(
                ui,
                Some(icons::ARROW_CLOCKWISE),
                tr!("download-retry-video"),
                Kind::Secondary,
            )
            .tip(&tr!(
                "download-failed",
                error = d.error.as_deref().unwrap_or_default()
            ))
            .clicked()
            {
                p.actions.push(DownloadAction::Retry(vec![d.media_id]));
            }
        }
        DownloadState::Waiting => {
            let label = match p.services.downloads.progress() {
                Some(progress) if progress.media_id == d.media_id => under_way(&progress),
                _ => tr!("download-waiting").to_string(),
            };
            remove_button(ui, &mut p, &d, &label, icons::DOWNLOAD_SIMPLE);
        }
        DownloadState::Done => {
            remove_button(ui, &mut p, &d, tr!("download-remove"), icons::TRASH);
        }
    }
}

/// `idle`, which pressed once asks to remove the download, and pressed
/// again does.
fn remove_button(ui: &mut egui::Ui, p: &mut Parts, d: &Download, idle: &str, icon: &str) {
    let confirm = if d.state == DownloadState::Done {
        tr!("download-remove-confirm")
    } else {
        tr!("download-cancel-confirm")
    };
    let draw = |ui: &mut egui::Ui, label: &str, kind| widgets::button(ui, Some(icon), label, kind);
    let ids = vec![d.media_id];
    let removing = &mut p.state.downloads.removing;
    if removing.button(ui, ids.clone(), idle, confirm, draw) {
        p.actions.push(DownloadAction::Remove(ids));
    }
}

/// Source `source_id`'s downloads by location, read once for each change.
fn of_source(p: &mut Parts, source_id: &str) -> ByLocation {
    let generation = p.services.downloads.generation();
    if let Some((g, s, downloads)) = &p.state.downloads.of_source
        && *g == generation
        && s == source_id
    {
        return downloads.clone();
    }
    let downloads: ByLocation = Arc::new(
        p.services
            .library
            .downloads_of(source_id)
            .unwrap_or_default()
            .into_iter()
            .map(|(record, download)| (record.location, download))
            .collect(),
    );
    p.state.downloads.of_source = Some((generation, source_id.to_string(), downloads.clone()));
    downloads
}

/// How a season's downloads stand.
#[derive(Debug, PartialEq)]
enum Season {
    /// Some episodes aren't downloaded.
    Missing,
    /// All are, but for these; the first is number `at` of them all.
    UnderWay {
        left: Vec<MediaId>,
        at: usize,
    },
    /// These stopped, and none is under way.
    Failed(Vec<MediaId>),
    Done(Vec<MediaId>),
}

impl Season {
    fn of(missing: bool, downloads: &[&Download]) -> Season {
        let ids = |state: Option<DownloadState>| -> Vec<MediaId> {
            downloads
                .iter()
                .filter(|d| state.is_none_or(|s| d.state == s))
                .map(|d| d.media_id)
                .collect()
        };
        let waiting = ids(Some(DownloadState::Waiting));
        let failed = ids(Some(DownloadState::Failed));
        if missing {
            Season::Missing
        } else if !waiting.is_empty() {
            Season::UnderWay {
                at: downloads.len() - waiting.len() + 1,
                left: waiting.into_iter().chain(failed).collect(),
            }
        } else if !failed.is_empty() {
            Season::Failed(failed)
        } else {
            Season::Done(ids(None))
        }
    }
}

/// A season's Download button, for `episodes` of `title`: it downloads
/// those that aren't yet, then says how they are going, with Cancel
/// download or Remove downloads, which ask again, or Retry.
pub(super) fn season_button(
    ui: &mut egui::Ui,
    mut p: Parts,
    source_id: &str,
    episodes: &[CatalogItem],
    title: &str,
) {
    let downloaded = of_source(&mut p, source_id);
    let source = p.services.opener.source(source_id);
    let mut downloads = Vec::new();
    let mut missing = Vec::new();
    for e in episodes.iter().filter(|e| e.kind.playable()) {
        let download = downloaded.get(&e.location).or_else(|| {
            let stable = source.as_ref()?.canonical_location(&e.location)?;
            downloaded.get(&stable)
        });
        match download {
            Some(d) => downloads.push(d),
            None => missing.push(e),
        }
    }
    // An episode the server knows of but has no file for, or refuses.
    let opener = &p.services.opener;
    missing.retain(|e| opener.download_allowed_in(source_id, &e.location) != Some(false));
    if missing.is_empty() && downloads.is_empty() {
        return;
    }
    let button = |ui: &mut egui::Ui, icon: &str, label: &str, kind| {
        widgets::button_sized(ui, Some(icon), label, kind, 44.0)
    };
    match Season::of(!missing.is_empty(), &downloads) {
        Season::Missing => {
            let asked = &p.state.downloads.asked;
            if missing.iter().any(|e| asked.contains(&e.location)) {
                ui.add_enabled_ui(false, |ui| {
                    button(
                        ui,
                        icons::DOWNLOAD_SIMPLE,
                        tr!("download-starting"),
                        Kind::Secondary,
                    )
                });
            } else if allowed(&mut p, source_id, &missing[0].location)
                && button(
                    ui,
                    icons::DOWNLOAD_SIMPLE,
                    tr!("download-season"),
                    Kind::Secondary,
                )
                .clicked()
            {
                let asked = missing.iter().map(|e| e.location.clone());
                p.state.downloads.asked.extend(asked);
                p.actions.push(DownloadAction::Start {
                    reqs: missing
                        .iter()
                        .map(|e| OpenRequest::of_item(source_id, e, false))
                        .collect(),
                    title: title.to_string(),
                });
            }
        }
        Season::UnderWay { left, at } => {
            let service = &p.services.downloads;
            let its_turn = match service.progress() {
                Some(now) => left.contains(&now.media_id),
                None => !service.streaming() && service.retrying(left[0]).is_none(),
            };
            let label = if its_turn {
                tr!(
                    "download-season-progress",
                    episode = at,
                    count = downloads.len()
                )
            } else {
                tr!("download-waiting").to_string()
            };
            let confirm = tr!("download-cancel-confirm");
            let draw = |ui: &mut egui::Ui, label: &str, kind| {
                button(ui, icons::DOWNLOAD_SIMPLE, label, kind)
            };
            let removing = &mut p.state.downloads.removing;
            if removing.button(ui, left.clone(), &label, confirm, draw) {
                p.actions.push(DownloadAction::Remove(left));
            }
        }
        Season::Failed(ids) => {
            let error = downloads.iter().find_map(|d| d.error.as_deref());
            let label = tr!("download-retry-video");
            if button(ui, icons::ARROW_CLOCKWISE, label, Kind::Secondary)
                .tip(&tr!("download-failed", error = error.unwrap_or_default()))
                .clicked()
            {
                p.actions.push(DownloadAction::Retry(ids));
            }
        }
        Season::Done(ids) => {
            let idle = tr!("download-season-remove");
            let confirm = tr!("download-season-remove-confirm");
            let draw = |ui: &mut egui::Ui, label: &str, kind| button(ui, icons::TRASH, label, kind);
            let removing = &mut p.state.downloads.removing;
            if removing.button(ui, ids.clone(), idle, confirm, draw) {
                p.actions.push(DownloadAction::Remove(ids));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server's videos, downloaded in this order, newest first.
    fn rows(titles: &[&str]) -> Vec<Row> {
        let library = fp_library::Library::open_in_memory().unwrap();
        titles
            .iter()
            .enumerate()
            .map(|(i, title)| {
                let video = fp_library::MediaUpsert {
                    title: (*title).into(),
                    ..fp_library::MediaUpsert::new(format!("mb:jf#item={i}"), "jf")
                };
                let id = library.upsert(&video).unwrap().id;
                let record = library.get(id).unwrap().unwrap();
                let folder = format!("/dl/{i}");
                Row {
                    title: display_title(&record.title),
                    download: library.add_download(id, &folder, "", None).unwrap(),
                    record,
                    picture: None,
                    height: Cell::default(),
                }
            })
            .collect()
    }

    #[test]
    fn episodes_go_under_their_show_in_the_order_they_are_watched() {
        let groups = by_show(rows(&[
            "Show S2:E1 · Back",
            "A Film",
            "Mr. Other S1:E2 · Second",
            "Show S1:E10 · Ten",
            "Show S1:E2 · Two",
            "Mr. Other S1:E1 · First",
            "Another Film",
        ]));
        let listed: Vec<(Option<&str>, Vec<&str>)> = groups
            .iter()
            .map(|g| {
                let titles = g.rows.iter().map(|r| r.title.as_str()).collect();
                (g.show.as_deref(), titles)
            })
            .collect();
        assert_eq!(
            listed,
            [
                (None, vec!["A Film", "Another Film"]),
                (
                    Some("Show"),
                    vec!["S1:E2 · Two", "S1:E10 · Ten", "S2:E1 · Back"]
                ),
                (Some("Mr. Other"), vec!["S1:E1 · First", "S1:E2 · Second"]),
            ]
        );
        assert!(by_show(Vec::new()).is_empty());
    }

    #[test]
    fn a_seasons_button_offers_what_is_left_to_do() {
        use DownloadState::{Done, Failed, Waiting};
        let season = |missing: bool, states: &[DownloadState]| {
            let titles = vec!["Show S1:E1 · One"; states.len()];
            let mut downloads: Vec<Download> =
                rows(&titles).into_iter().map(|r| r.download).collect();
            for (i, (d, state)) in downloads.iter_mut().zip(states).enumerate() {
                d.media_id = MediaId(i as i64);
                d.state = *state;
            }
            Season::of(missing, &downloads.iter().collect::<Vec<_>>())
        };
        let ids = |ids: &[i64]| ids.iter().map(|i| MediaId(*i)).collect::<Vec<_>>();
        assert_eq!(season(true, &[]), Season::Missing);
        assert_eq!(season(true, &[Done, Waiting]), Season::Missing);
        assert_eq!(
            season(false, &[Done, Failed, Waiting, Waiting]),
            Season::UnderWay {
                left: ids(&[2, 3, 1]),
                at: 3
            },
            "cancelling leaves the one that is done"
        );
        assert_eq!(season(false, &[Done, Failed]), Season::Failed(ids(&[1])));
        assert_eq!(season(false, &[Done, Done]), Season::Done(ids(&[0, 1])));
    }

    #[test]
    fn a_summary_counts_videos_size_and_those_under_way() {
        assert_eq!(summary(&DownloadCount::default()), "No downloads");
        let c = DownloadCount {
            videos: 3,
            unfinished: 1,
            bytes: 12_400_000_000,
        };
        assert_eq!(summary(&c), "3 downloads · 12.4 GB · 1 not finished");
        let one = DownloadCount {
            videos: 1,
            unfinished: 0,
            bytes: 2_000_000,
        };
        assert_eq!(summary(&one), "1 download · 2 MB");
        let counts = HashMap::from([("a".to_string(), c), ("b".to_string(), one)]);
        assert_eq!(
            total(&counts),
            DownloadCount {
                videos: 4,
                unfinished: 1,
                bytes: 12_402_000_000
            }
        );
    }
}
