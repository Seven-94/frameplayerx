//! Playlists: the tab listing them, a playlist's own page, and the picker
//! that adds videos to one.

use super::confirm::Confirm;
use super::page::{self, Card};
use super::theme::{self, Weight};
use super::widgets::{self, Kind};
use super::{Action, DeleteAction, QueueAction, View, icons};
use crate::playback::OpenRequest;
use crate::wording::display_title;
use egui::RichText;
use fp_library::{MediaId, MediaRecord, Playlist, PlaylistEntry, PlaylistId};

/// Changes to playlists.
#[derive(Clone, Debug)]
pub enum PlaylistAction {
    /// Adds videos to a playlist, or to a new one named `name`.
    AddVideos {
        playlist: Option<PlaylistId>,
        name: String,
        reqs: Vec<OpenRequest>,
    },
    Rename(PlaylistId, String),
    Delete(PlaylistId),
    /// Takes out the entry at this position.
    RemoveVideo(PlaylistId, usize),
    MoveVideo(PlaylistId, usize, usize),
}

/// The Playlists page, and the picker that adds videos to one.
#[derive(Default)]
pub struct State {
    /// The playlist open on the page.
    pub open: Option<PlaylistId>,
    /// The playlists, and the open one's videos, as last read.
    list: Option<Vec<Playlist>>,
    entries: Option<(PlaylistId, Vec<PlaylistEntry>)>,
    /// A new playlist's name, or the open one's while it is renamed.
    pub name: String,
    renaming: bool,
    deleting: Confirm<PlaylistId>,
    /// Videos being added to a playlist (the picker shows instead of the
    /// screen).
    pub picking: Option<Picking>,
}

impl State {
    /// Back to the list of them.
    pub fn leave(&mut self) {
        self.open = None;
        self.renaming = false;
    }

    /// They are read afresh when next drawn.
    pub fn refresh(&mut self) {
        self.list = None;
        self.entries = None;
    }
}

/// Videos being added to a playlist, and what the picker calls them.
pub struct Picking {
    pub reqs: Vec<OpenRequest>,
    pub title: String,
    /// Opened from a folder row's ⋯: the page is the video's, and offers
    /// Download and Delete file too.
    pub from_row: bool,
    /// What Play does in place of playing the video alone: a folder row's
    /// Play follows the folder's Queue all, as opening the row does.
    pub play: Option<Action>,
}

/// The Playlists tab: your playlists, or the one open.
pub fn page(ui: &mut egui::Ui, v: &mut View) {
    if let Some(id) = v.state.playlists.open {
        playlist(ui, v, id);
        return;
    }
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr!("nav-playlists"))
                .font(theme::font(Weight::Bold, 30.0))
                .color(theme::TEXT),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Clear of a scroll bar along the edge.
            ui.add_space(10.0);
            page::view_toggle(ui, &mut v.settings.list_view);
        });
    });
    ui.add_space(10.0);
    new_playlist(ui, v, &[]);
    ui.add_space(14.0);
    let lists = playlists(v);
    if lists.is_empty() {
        page::empty_state(
            ui,
            icons::PLAYLIST,
            tr!("playlists-none"),
            tr!("playlists-none-desc"),
            |_| {},
        );
        return;
    }
    if let Some(id) = cards(ui, v, "playlists", &lists) {
        v.state.playlists.open = Some(id);
        v.state.playlists.renaming = false;
    }
}

/// The playlists, read again after a change.
fn playlists(v: &mut View) -> Vec<Playlist> {
    v.state
        .playlists
        .list
        .get_or_insert_with(|| v.services.library.playlists().unwrap_or_default())
        .clone()
}

/// The videos of playlist `id`, read again after a change.
fn entries(v: &mut View, id: PlaylistId) -> Vec<PlaylistEntry> {
    if v.state
        .playlists
        .entries
        .as_ref()
        .is_none_or(|(i, _)| *i != id)
    {
        let items = v.services.library.playlist_items(id).unwrap_or_default();
        v.state.playlists.entries = Some((id, items));
    }
    v.state
        .playlists
        .entries
        .as_ref()
        .map(|(_, e)| e.clone())
        .unwrap_or_default()
}

fn requests(entries: &[PlaylistEntry]) -> Vec<OpenRequest> {
    entries
        .iter()
        .map(|e| OpenRequest::of_record(&e.record))
        .collect()
}

/// Plays the open playlist from `video`, as its row does, that one from
/// `start_at` or where it was left.
pub(super) fn play_from(
    v: &mut View,
    video: MediaId,
    start_at: Option<f64>,
) -> Option<QueueAction> {
    let entries = entries(v, v.state.playlists.open?);
    let at = entries.iter().position(|e| e.record.id == video)?;
    let mut reqs = requests(&entries);
    reqs[at].start_at = start_at;
    Some(QueueAction::PlayAll(reqs, at))
}

/// A grid of playlists at `place`; the one clicked.
fn cards(ui: &mut egui::Ui, v: &mut View, place: &str, lists: &[Playlist]) -> Option<PlaylistId> {
    let mut picked = None;
    page::scroll(ui, place, |ui| {
        let list = v.settings.list_view;
        page::tiles(ui, list, lists.len(), page::LANDSCAPE.x, |ui, i| {
            let p = &lists[i];
            let thumb = p.first.as_ref().and_then(MediaRecord::picture);
            let facts = tr!("count-videos", count = p.item_count);
            let c = page::tile(
                ui,
                v.thumbs,
                &Card {
                    thumb: thumb.as_deref(),
                    placeholder: icons::PLAYLIST,
                    tint: theme::ACCENT_HOVER,
                    title: &p.name,
                    facts: &facts,
                    play: false,
                    ..Card::default()
                },
                list,
            );
            if c.open {
                picked = Some(p.id);
            }
        });
    });
    picked
}

/// A name field and the button making a playlist of `reqs` (none: empty).
fn new_playlist(ui: &mut egui::Ui, v: &mut View, reqs: &[OpenRequest]) {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut v.state.playlists.name)
                .margin(egui::Margin::symmetric(12, 9))
                .hint_text(tr!("playlists-new"))
                .font(theme::font(Weight::Regular, 17.0))
                .desired_width(360.0),
        );
        let name = v.state.playlists.name.trim().to_string();
        let label = if reqs.is_empty() {
            tr!("playlists-make")
        } else {
            tr!("playlists-make-and-add")
        };
        if ui
            .add_enabled_ui(!name.is_empty(), |ui| {
                widgets::button_sized(ui, Some(icons::PLUS), label, Kind::Primary, 44.0)
            })
            .inner
            .clicked()
        {
            v.actions.push(PlaylistAction::AddVideos {
                playlist: None,
                name,
                reqs: reqs.to_vec(),
            });
        }
    });
}

/// A playlist's page: its videos in order, played through from the one
/// clicked, with moving, taking out, renaming and deleting.
fn playlist(ui: &mut egui::Ui, v: &mut View, id: PlaylistId) {
    let Some(p) = playlists(v).into_iter().find(|p| p.id == id) else {
        v.state.playlists.open = None;
        return;
    };
    let entries = entries(v, id);
    let reqs = requests(&entries);
    let facts = tr!("count-videos", count = entries.len());
    let back = page::header(ui, &p.name, Some(&facts), |ui| {
        if v.state.playlists.deleting.button(
            ui,
            id,
            tr!("playlists-delete"),
            tr!("playlists-delete-confirm"),
            |ui, label, kind| widgets::button_sized(ui, Some(icons::TRASH), label, kind, 44.0),
        ) {
            v.actions.push(PlaylistAction::Delete(id));
        }
        if widgets::button_sized(
            ui,
            Some(icons::PENCIL_SIMPLE),
            tr!("playlists-rename"),
            Kind::Secondary,
            44.0,
        )
        .clicked()
        {
            v.state.playlists.renaming = true;
            v.state.playlists.name = p.name.clone();
        }
        if !reqs.is_empty()
            && widgets::button_sized(
                ui,
                Some(icons::PLAY),
                tr!("common-play-all"),
                Kind::Primary,
                44.0,
            )
            .clicked()
        {
            v.actions.push(QueueAction::PlayAll(reqs.clone(), 0));
        }
    });
    if back {
        v.state.playlists.open = None;
        v.state.playlists.renaming = false;
        return;
    }
    if v.state.playlists.renaming {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut v.state.playlists.name)
                    .margin(egui::Margin::symmetric(12, 9))
                    .font(theme::font(Weight::Regular, 17.0))
                    .desired_width(360.0),
            );
            let name = v.state.playlists.name.trim().to_string();
            if ui
                .add_enabled_ui(!name.is_empty(), |ui| {
                    widgets::button_sized(
                        ui,
                        Some(icons::CHECK),
                        tr!("common-save"),
                        Kind::Primary,
                        44.0,
                    )
                })
                .inner
                .clicked()
            {
                v.actions.push(PlaylistAction::Rename(id, name));
                v.state.playlists.renaming = false;
                v.state.playlists.name.clear();
            }
            if widgets::button_sized(ui, None, tr!("common-cancel"), Kind::Ghost, 44.0).clicked() {
                v.state.playlists.renaming = false;
                v.state.playlists.name.clear();
            }
        });
        ui.add_space(8.0);
    }
    if entries.is_empty() {
        page::empty_state(
            ui,
            icons::PLAYLIST,
            tr!("playlists-empty"),
            tr!("playlists-empty-desc"),
            |_| {},
        );
        return;
    }
    let n = entries.len();
    page::scroll(ui, ("playlist", id), |ui| {
        ui.add_space(4.0);
        for (i, e) in entries.iter().enumerate() {
            let thumb = e.record.picture();
            let facts = super::library::facts(&e.record, v.settings.default_format);
            let resp = page::list_row(
                ui,
                v.thumbs,
                &page::ListRow {
                    thumb: thumb.as_deref(),
                    title: &display_title(&e.record.title),
                    facts: &facts,
                    current: false,
                    first: i == 0,
                    last: i + 1 == n,
                    more: true,
                },
            );
            // Positions count entries hidden by a lock, so a move lands
            // beside the neighbour shown.
            if resp.open {
                v.actions.push(QueueAction::PlayAll(reqs.clone(), i));
            } else if resp.more {
                v.state.open_details(e.record.id);
            } else if resp.up {
                v.actions.push(PlaylistAction::MoveVideo(
                    id,
                    e.position,
                    entries[i - 1].position,
                ));
            } else if resp.down {
                v.actions.push(PlaylistAction::MoveVideo(
                    id,
                    e.position,
                    entries[i + 1].position,
                ));
            } else if resp.remove {
                v.actions.push(PlaylistAction::RemoveVideo(id, e.position));
            }
            ui.add_space(4.0);
        }
    });
}

/// A folder row's ⋯: the video, what can be done with it, and the
/// playlists to add it to. Otherwise adding videos to a playlist: a new one,
/// or one of yours, a single video with Play, Play next and Add to queue too.
pub fn picker(ui: &mut egui::Ui, v: &mut View) {
    let Some(picking) = v.state.playlists.picking.take() else {
        return;
    };
    let one_video = picking.from_row && picking.reqs.len() == 1;
    let back = if one_video {
        let name = &picking.title;
        let stem = match name.rsplit_once('.') {
            Some((stem, _)) if fp_core::source::is_video_name(name) => stem,
            _ => name,
        };
        let source = picking.reqs[0]
            .source_id
            .as_deref()
            .and_then(|id| v.services.opener.source(id))
            .map(|s| s.name().to_string());
        page::header(ui, &display_title(stem), source.as_deref(), |_| {})
    } else {
        let subtitle = match picking.reqs.len() {
            1 => display_title(&picking.title),
            n => format!("{}: {}", picking.title, tr!("count-videos", count = n)),
        };
        page::header(ui, tr!("playlists-picker-title"), Some(&subtitle), |_| {})
    };
    if back {
        return;
    }
    let (from_row, title) = (picking.from_row, picking.title.clone());
    v.state.playlists.picking = Some(picking);
    let reqs = v
        .state
        .playlists
        .picking
        .as_ref()
        .map(|p| p.reqs.clone())
        .unwrap_or_default();
    if let [req] = reqs.as_slice() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            if widgets::button(ui, Some(icons::PLAY), tr!("player-play"), Kind::Primary).clicked() {
                let play = v.state.playlists.picking.take().and_then(|p| p.play);
                v.actions
                    .push(play.unwrap_or_else(|| QueueAction::Play(req.clone()).into()));
            }
            if widgets::button(
                ui,
                Some(icons::SKIP_FORWARD),
                tr!("jf-play-next"),
                Kind::Secondary,
            )
            .clicked()
            {
                v.actions.push(QueueAction::Add {
                    req: req.clone(),
                    next: true,
                });
                v.state.playlists.picking = None;
            }
            if widgets::button(
                ui,
                Some(icons::QUEUE),
                tr!("jf-add-to-queue"),
                Kind::Secondary,
            )
            .clicked()
            {
                v.actions.push(QueueAction::Add {
                    req: req.clone(),
                    next: false,
                });
                v.state.playlists.picking = None;
            }
            // A folder row's video: its file can be downloaded, or deleted.
            if from_row {
                let parts = super::downloads::Parts {
                    state: v.state,
                    services: v.services,
                    actions: v.actions,
                };
                super::downloads::button(ui, parts, req, &title);
            }
            if from_row
                // Its file has the disc's other titles too.
                && req.disc_title.is_none()
                && super::delete_file::can_delete_entry(v, req.source_id.as_deref(), &req.location)
                && super::delete_file::delete_button(ui, v.state, &req.location)
            {
                v.actions.push(DeleteAction::Delete(super::DeleteTarget {
                    title: title.clone(),
                    location: req.location.clone(),
                    source_id: req.source_id.clone(),
                    catalog_item_id: None,
                }));
            }
        });
        ui.add_space(18.0);
    }
    if one_video {
        widgets::section_label(ui, tr!("playlists-picker-title"));
        ui.add_space(6.0);
    }
    new_playlist(ui, v, &reqs);
    ui.add_space(14.0);
    let lists = playlists(v);
    if !lists.is_empty() {
        widgets::section_label(ui, tr!("playlists-or-add-to"));
        ui.add_space(6.0);
        if let Some(id) = cards(ui, v, "playlist-picker", &lists) {
            v.actions.push(PlaylistAction::AddVideos {
                playlist: Some(id),
                name: String::new(),
                reqs,
            });
        }
    }
}
