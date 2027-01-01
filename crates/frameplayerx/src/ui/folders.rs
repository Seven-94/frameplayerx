//! Folders of a source that only has files and folders (SMB, WebDAV, HTTP,
//! DLNA, local folders): searched within the folder, sorted by name, date or
//! size, played one at a time or queued with the folder's playback options.

use super::sources::Back;
use super::theme::{self, Weight};
use super::widgets::{self, Kind, ListArea, Tip};
use super::{Action, View, icons};
use super::{QueueAction, page};
use crate::playback::OpenRequest;
use crate::wording::{display_title, fmt_date, fmt_size, fmt_time, format_short};
use egui::{Align2, Color32, RichText, Sense, Vec2};
use fp_core::source::{Entry, EntryKind};
use fp_sources::EntrySort;

/// What a page of folders asks for.
#[derive(Clone, Debug)]
pub enum FolderAction {
    /// Lists a folder of a source.
    Browse {
        source: String,
        location: Option<String>,
    },
    /// Lists the current folder and its subfolders before starting playback;
    /// with `from`, plays that video at once and makes what's found Up next
    /// around it.
    PlayAll {
        source: String,
        location: Option<String>,
        sort: EntrySort,
        filter: String,
        from: Option<Box<OpenRequest>>,
    },
    CancelPlayAll,
    PlayFound,
    /// Trusts this key for an SFTP source in place of the one it had.
    TrustKey {
        source: String,
        key: String,
    },
}

/// The key an SFTP server showed in place of the one trusted for it.
pub struct ServerKey {
    /// In OpenSSH form.
    pub key: String,
    pub fingerprint: String,
}

/// State of a folder listing.
#[derive(Default)]
pub struct Browse {
    pub source: String,
    pub location: Option<String>,
    /// Parent locations, for the back button.
    pub stack: Vec<Option<String>>,
    /// The names of the folders entered from the top, one for each of
    /// `stack`: the way here, on the page's header.
    pub names: Vec<String>,
    pub entries: Vec<Entry>,
    pub loading: bool,
    pub error: Option<String>,
    /// Asked about in place of the error, when that is what it is.
    pub new_key: Option<ServerKey>,
    /// What the source had to say about this folder.
    pub notice: Option<String>,
    /// An add-on's folders, in the order it lists them until `sort` says
    /// otherwise.
    pub add_on: bool,
    pub sort: Option<EntrySort>,
    /// `entries` as the add-on listed them.
    pub listed: Vec<Entry>,
    /// Words the names shown must contain.
    pub filter: String,
    /// Play all takes in the videos of every folder below this one.
    pub include_subfolders: bool,
    /// How far down each folder on the way here was scrolled, by location.
    pub scrolled: std::collections::HashMap<Option<String>, f32>,
    /// How far down this folder's list is scrolled.
    pub offset: f32,
    /// This folder's list has been shown since it was opened. Until then
    /// it opens where it was left, for a folder gone back to, else at its
    /// top.
    pub placed: bool,
}

impl Browse {
    /// Shows what an add-on listed.
    pub fn list(&mut self, listed: Vec<Entry>) {
        self.listed = listed;
        self.sort_listed();
    }

    fn sort_listed(&mut self) {
        self.entries.clone_from(&self.listed);
        if let Some(sort) = self.sort {
            fp_sources::sort_entries_by(&mut self.entries, sort);
        }
    }

    /// Into folder `name` at `location`; what lists it.
    pub fn enter(&mut self, name: &str, location: String) -> FolderAction {
        self.scrolled.insert(self.location.clone(), self.offset);
        self.placed = false;
        self.stack.push(self.location.replace(location.clone()));
        self.names.push(name.to_string());
        self.loading = true;
        self.filter.clear();
        FolderAction::Browse {
            source: self.source.clone(),
            location: Some(location),
        }
    }

    /// Up to the parent folder; `None` at the top.
    pub(super) fn up(&mut self) -> Option<Back> {
        let depth = self.stack.len().checked_sub(1)?;
        Some(self.up_to(depth))
    }

    /// Up to the folder `depth` folders below the top (0, the top).
    pub(super) fn up_to(&mut self, depth: usize) -> Back {
        if depth >= self.stack.len() {
            return Back::Done;
        }
        let location = self.stack[depth].clone();
        self.stack.truncate(depth);
        self.names.truncate(depth);
        // Folders below it open at their top when entered again.
        self.scrolled
            .retain(|l, _| *l == location || self.stack.contains(l));
        self.placed = false;
        self.location = location.clone();
        self.loading = true;
        self.filter.clear();
        Back::Parent(Box::new(FolderAction::Browse {
            source: self.source.clone(),
            location,
        }))
    }
}

#[derive(Clone, Copy)]
pub enum PlayAllStatus {
    Scanning,
    /// Done, past a subfolder that couldn't be read, with this many videos.
    Partial {
        count: usize,
    },
}

/// Asks whether to trust the key an SFTP server showed in place of the one
/// it had.
pub(super) fn new_key_card(ui: &mut egui::Ui, v: &mut View, source: &str, new: &ServerKey) {
    widgets::card(ui, |ui| {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(16, 14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    super::sources::icon_tile(ui, icons::KEY, 52.0, theme::WARN);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.label(
                            RichText::new(tr!("source-new-key"))
                                .font(theme::font(Weight::SemiBold, 19.0))
                                .color(theme::TEXT),
                        );
                        let text = |text: String, color| {
                            RichText::new(text)
                                .font(theme::font(Weight::Regular, 16.0))
                                .color(color)
                        };
                        ui.label(text(tr!("source-new-key-desc").into(), theme::TEXT_2));
                        let print = tr!("source-new-key-print", key = new.fingerprint.as_str());
                        ui.label(text(print, theme::TEXT_3));
                        ui.add_space(6.0);
                        if widgets::button_sized(
                            ui,
                            Some(icons::CHECK),
                            tr!("source-new-key-trust"),
                            Kind::Secondary,
                            48.0,
                        )
                        .clicked()
                        {
                            v.actions.push(FolderAction::TrustKey {
                                source: source.to_string(),
                                key: new.key.clone(),
                            });
                        }
                    });
                });
            });
    });
}

/// A folder listing of `b` under the way to it, `trail`; what was pressed
/// on the header.
pub fn page(ui: &mut egui::Ui, v: &mut View, trail: &[String], b: &mut Browse) -> Option<page::Go> {
    let words: Vec<String> = b.filter.split_whitespace().map(str::to_lowercase).collect();
    let shown: Vec<Entry> = b
        .entries
        .iter()
        .filter(|e| e.kind != EntryKind::Other)
        .filter(|e| {
            // What an add-on says about an item is on show too.
            let note = e.description.as_deref().filter(|_| b.add_on);
            let said = format!("{} {}", e.name, note.unwrap_or_default()).to_lowercase();
            words.iter().all(|w| said.contains(w.as_str()))
        })
        .cloned()
        .collect();
    let videos: Vec<&Entry> = shown
        .iter()
        .filter(|e| e.kind == EntryKind::Video)
        .collect();
    let has_subfolders = b.entries.iter().any(|e| e.kind == EntryKind::Directory);
    let has_videos = b.entries.iter().any(|e| e.kind == EntryKind::Video);
    let queue_all = v.settings.queue_all(&b.source);
    let (mut refresh, mut play_all) = (false, false);
    let back = page::trail_header(ui, trail, None, |ui| {
        refresh = widgets::icon_button(ui, icons::ARROWS_CLOCKWISE, 44.0, false)
            .tip(tr!("feed-refresh"))
            .clicked();
        if v.folder_play_all.is_none() && !b.loading && b.error.is_none() {
            // Opening a video plays on through the folder with Queue all on,
            // so only a folder with nothing to open needs Play all.
            if has_videos {
                if widgets::chip_icon(ui, Some(icons::QUEUE), tr!("folders-queue-all"), queue_all)
                    .tip(tr!("folders-queue-all-tip"))
                    .clicked()
                {
                    v.settings.set_queue_all(&b.source, !queue_all);
                }
                if queue_all
                    && has_subfolders
                    && !b.add_on
                    && widgets::chip_icon(
                        ui,
                        Some(icons::FOLDERS),
                        tr!("folders-play-all-subfolders"),
                        b.include_subfolders,
                    )
                    .clicked()
                {
                    b.include_subfolders = !b.include_subfolders;
                }
            } else if has_subfolders && !b.add_on {
                play_all = widgets::button_sized(
                    ui,
                    Some(icons::PLAY),
                    tr!("common-play-all"),
                    Kind::Secondary,
                    44.0,
                )
                .clicked();
            }
        }
    });
    let bar = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let filter_changed = page::search_field(ui, &mut b.filter, tr!("folders-search"), 200.0);
        ui.add_space(12.0);
        let sort_changed = if b.add_on {
            add_on_sort(ui, b)
        } else {
            let mut sort = v.settings.browse_sort;
            let changed = page::sort_bar(
                ui,
                &[
                    (EntrySort::Name, tr!("sort-name")),
                    (EntrySort::Newest, tr!("sort-newest")),
                    (EntrySort::Oldest, tr!("sort-oldest")),
                    (EntrySort::Largest, tr!("sort-largest")),
                    (EntrySort::Smallest, tr!("sort-smallest")),
                ],
                &mut sort,
            );
            if changed {
                v.settings.browse_sort = sort;
                fp_sources::sort_entries_by(&mut b.entries, sort);
            }
            changed
        };
        if v.folder_play_all.is_some() && (filter_changed || sort_changed) {
            v.actions.push(FolderAction::CancelPlayAll);
        }
        let by_name = match b.add_on {
            true => b.sort == Some(EntrySort::Name),
            false => v.settings.browse_sort == EntrySort::Name,
        };
        page::count_label(
            ui,
            &counts(&shown),
            page::letters_for(by_name, shown.len(), &mut v.settings.show_letters),
        )
    });
    let letter = bar.inner.then(|| page::letters(ui)).flatten();
    ui.add_space(6.0);
    match &b.new_key {
        Some(k) => new_key_card(ui, v, &b.source, k),
        None => page::status(ui, b.loading, b.error.as_deref()),
    }
    if let Some(status) = v.folder_play_all {
        play_all_status(ui, v, status);
    }
    if let Some(notice) = b.notice.as_ref().filter(|_| !b.loading) {
        ui.label(RichText::new(format!("{}  {notice}", icons::INFO)).color(theme::WARN));
    }
    let mut go: Option<(String, String)> = search_source(ui, v, b);

    let queue = |videos: &[&Entry]| -> Vec<OpenRequest> {
        videos
            .iter()
            .map(|x| OpenRequest {
                location: x.location.clone(),
                source_id: Some(b.source.clone()),
                entry: Some((*x).clone()),
                title: None,
                start_at: None,
                ..Default::default()
            })
            .collect()
    };
    let sort = v.settings.browse_sort;
    let below = |from: Option<OpenRequest>| FolderAction::PlayAll {
        source: b.source.clone(),
        location: b.location.clone(),
        sort,
        filter: b.filter.clone(),
        from: from.map(Box::new),
    };
    // What opening `e` does, worked out only for the row opened.
    let play = |e: &Entry| -> Option<Action> {
        let req = queue(&[e]).pop()?;
        let at = videos
            .iter()
            .position(|x| x.location == e.location)
            .filter(|_| queue_all);
        Some(match at {
            None => QueueAction::Play(req).into(),
            Some(_) if b.include_subfolders && has_subfolders && !b.add_on => {
                below(Some(req)).into()
            }
            Some(at) => QueueAction::PlayAll(queue(&videos), at).into(),
        })
    };
    if play_all {
        v.actions.push(below(None));
    }
    if refresh {
        v.actions.push(FolderAction::Browse {
            source: b.source.clone(),
            location: b.location.clone(),
        });
    }
    // A folder's own place, once its listing is here: the previous one's
    // rows stay on show while it loads.
    let mut area = egui::ScrollArea::vertical()
        .auto_shrink(false)
        .id_salt(("folders", &b.source));
    if !b.placed && !b.loading {
        area = area.vertical_scroll_offset(b.scrolled.get(&b.location).copied().unwrap_or(0.0));
        b.placed = true;
    } else if let Some(letter) = letter {
        let pitch = ROW + ui.spacing().item_spacing.y;
        area = area.vertical_scroll_offset(letter_start(&shown, letter) as f32 * pitch);
    }
    let listed = area.show_list(ui, |ui| {
        if shown.is_empty() && !b.loading && b.error.is_none() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                let text = if words.is_empty() {
                    tr!("folders-empty")
                } else {
                    tr!("folders-no-match")
                };
                ui.label(RichText::new(text).color(theme::TEXT_2));
            });
        }
        for e in &shown {
            let (open, more) = row(ui, v, e, b.add_on);
            if more {
                v.state.playlists.picking = Some(super::Picking {
                    reqs: queue(&[e]),
                    title: e.name.clone(),
                    from_row: true,
                    play: play(e),
                });
            } else if open {
                match e.kind {
                    EntryKind::Directory => go = Some((e.name.clone(), e.location.clone())),
                    _ => v.actions.extend(play(e)),
                }
            }
        }
    });
    if b.placed && !b.loading {
        b.offset = listed.state.offset.y;
    }
    if let Some((name, location)) = go {
        v.actions.push(b.enter(&name, location));
    }
    back
}

/// The sorts an add-on's folders have; whether another was picked.
fn add_on_sort(ui: &mut egui::Ui, b: &mut Browse) -> bool {
    let changed = page::sort_bar(
        ui,
        &[
            (None, tr!("sort-as-listed")),
            (Some(EntrySort::Name), tr!("sort-name")),
            (Some(EntrySort::Newest), tr!("sort-newest")),
            (Some(EntrySort::Largest), tr!("sort-largest")),
        ],
        &mut b.sort,
    );
    if changed {
        b.sort_listed();
    }
    changed
}

/// Offers to look for what was typed in all of an add-on's source, where it
/// can; the name and location of the results, once pressed.
fn search_source(ui: &mut egui::Ui, v: &View, b: &Browse) -> Option<(String, String)> {
    let text = Some(b.filter.trim()).filter(|t| b.add_on && !t.is_empty())?;
    let source = v.services.opener.source(&b.source)?;
    let results = source.search_location(text)?;
    let label = tr!("folders-search-all", source = source.name(), text = text);
    let pressed = widgets::button_sized(
        ui,
        Some(icons::MAGNIFYING_GLASS),
        &label,
        Kind::Secondary,
        44.0,
    )
    .clicked();
    let entered = ui.input(|i| i.key_pressed(egui::Key::Enter));
    (pressed || entered).then(|| (tr!("folders-found", text = text), results))
}

fn play_all_status(ui: &mut egui::Ui, v: &mut View, status: PlayAllStatus) {
    ui.horizontal(|ui| {
        let dismiss = match status {
            PlayAllStatus::Scanning => {
                ui.spinner();
                ui.label(RichText::new(tr!("folders-play-all-scanning")).color(theme::TEXT_2));
                tr!("common-cancel")
            }
            PlayAllStatus::Partial { count } => {
                ui.label(RichText::new(tr!("folders-play-all-unavailable")).color(theme::TEXT_2));
                if count > 0 {
                    let label = tr!("folders-play-all-found", count = count);
                    if widgets::button_sized(ui, Some(icons::PLAY), &label, Kind::Secondary, 40.0)
                        .clicked()
                    {
                        v.actions.push(FolderAction::PlayFound);
                    }
                    tr!("common-cancel")
                } else {
                    ui.label(RichText::new(tr!("toast-nothing-to-play")).color(theme::TEXT_2));
                    tr!("library-dismiss")
                }
            }
        };
        if widgets::button_sized(ui, None, dismiss, Kind::Ghost, 40.0).clicked() {
            v.actions.push(FolderAction::CancelPlayAll);
        }
    });
}

/// Where `letter` starts in a listing sorted by name: among its folders or
/// its videos, whichever it has more of.
fn letter_start(shown: &[Entry], letter: char) -> usize {
    let folders = shown
        .iter()
        .take_while(|e| e.kind == EntryKind::Directory)
        .count();
    let (above, part) = if folders * 2 >= shown.len() {
        (0, &shown[..folders])
    } else {
        (folders, &shown[folders..])
    };
    above + fp_core::letters::start(part.iter().map(|e| &e.name), letter, false)
}

/// "3 folders · 12 videos".
pub(super) fn counts(shown: &[Entry]) -> String {
    let count = |k| shown.iter().filter(|e| e.kind == k).count();
    let (folders, videos) = (count(EntryKind::Directory), count(EntryKind::Video));
    let mut parts = Vec::new();
    if folders > 0 {
        parts.push(tr!("count-folders", count = folders));
    }
    if videos > 0 {
        parts.push(tr!("count-videos", count = videos));
    }
    parts.join("  ·  ")
}

/// On a video's picture, as on a card: how far it was watched, and a check
/// once watched.
fn watch_marks(painter: &egui::Painter, pic: egui::Rect, e: &Entry) {
    if let Some(p) = e.progress.filter(|p| *p > 0.005) {
        let bar = egui::Rect::from_min_max(
            egui::pos2(pic.left() + 8.0, pic.bottom() - 8.0),
            egui::pos2(pic.right() - 8.0, pic.bottom() - 4.0),
        );
        painter.rect_filled(
            bar,
            egui::CornerRadius::same(2),
            Color32::from_black_alpha(140),
        );
        let mut done = bar;
        done.set_width(bar.width() * p.min(1.0));
        painter.rect_filled(done, egui::CornerRadius::same(2), theme::ACCENT);
    }
    if e.played {
        let center = pic.right_top() + Vec2::new(-16.0, 16.0);
        painter.circle_filled(center, 11.0, Color32::from_black_alpha(170));
        painter.text(
            center,
            Align2::CENTER_CENTER,
            icons::CHECK_CIRCLE,
            theme::icon_fill(19.0),
            theme::ACCENT_HOVER,
        );
    }
}

/// Paints picture `key` in `tile`, a poster whole; whether it is there yet.
fn add_on_picture(painter: &egui::Painter, tile: egui::Rect, v: &mut View, key: &str) -> bool {
    let Some(tex) = v.thumbs.get(key) else {
        return false;
    };
    let [w, h] = tex.size().map(|n| n.max(1) as f32);
    if h <= w {
        super::thumbs::paint_cover_rounded(painter, tile, &tex, 10);
        return true;
    }
    painter.rect_filled(tile, egui::CornerRadius::same(10), theme::SURFACE_2);
    let size = Vec2::new(tile.height() * w / h, tile.height());
    let poster = egui::Rect::from_center_size(tile.center(), size);
    super::thumbs::paint_cover_rounded(painter, poster, &tex, 4);
    true
}

/// Height of a folder's or video's row.
const ROW: f32 = 88.0;

/// One folder or video, or a file to choose: whether it was clicked, and
/// whether a video's "…" was (Play next, Add to queue, Add to playlist). Those
/// of an add-on also have what it says about them, and its folders a picture.
pub(super) fn row(ui: &mut egui::Ui, v: &mut View, e: &Entry, add_on: bool) -> (bool, bool) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::click());
    if !ui.is_rect_visible(rect) {
        return (false, false);
    }
    let t = ui
        .ctx()
        .animate_bool_with_time(resp.id, resp.hovered(), 0.12);
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        egui::CornerRadius::same(14),
        theme::SURFACE.gamma_multiply(t),
    );
    let thumb = egui::Rect::from_min_size(rect.min + Vec2::new(10.0, 8.0), Vec2::new(128.0, 72.0));
    let icon_tile = |icon, font, color| {
        painter.rect_filled(thumb, egui::CornerRadius::same(10), theme::SURFACE_2);
        painter.text(thumb.center(), Align2::CENTER_CENTER, icon, font, color);
    };
    let picture = e.thumbnail_url.as_deref().filter(|_| add_on);
    match e.kind {
        _ if picture.is_some_and(|p| add_on_picture(&painter, thumb, v, p)) => {
            watch_marks(&painter, thumb, e);
        }
        EntryKind::Directory => {
            icon_tile(icons::FOLDER_SIMPLE, theme::icon_fill(34.0), theme::WARN);
        }
        EntryKind::Other => {
            let icon = match super::path_picker::is_zip(&e.name) {
                true => icons::PUZZLE_PIECE,
                false => icons::KEY,
            };
            icon_tile(icon, theme::icon(28.0), theme::TEXT_2);
        }
        _ => {
            match e.thumbnail_url.as_deref().and_then(|u| v.thumbs.get(u)) {
                Some(tex) => super::thumbs::paint_cover_rounded(&painter, thumb, &tex, 10),
                None => icon_tile(icons::FILM_STRIP, theme::icon(28.0), theme::TEXT_3),
            }
            watch_marks(&painter, thumb, e);
        }
    }
    let title = if e.kind == EntryKind::Video {
        display_title(&e.name)
    } else {
        e.name.clone()
    };
    // Up to the "…" of a video, or a folder's caret.
    let end = if e.kind == EntryKind::Video {
        112.0
    } else {
        48.0
    };
    let room = (rect.right() - end) - (thumb.right() + 18.0);
    let line = |y: f32, text: String, font, color| {
        let g = widgets::one_line(&painter, text, font, color, room);
        let at = thumb.right_center() + Vec2::new(18.0, y - g.size().y / 2.0);
        painter.galley(at, g, color);
    };
    line(
        -12.0,
        title,
        theme::font(Weight::SemiBold, 18.0),
        theme::TEXT,
    );
    let mut facts = Vec::new();
    let note = e.description.as_ref().filter(|_| add_on);
    if e.kind == EntryKind::Directory && note.is_none() {
        facts.push(tr!("sources-folder").to_string());
    }
    if let Some(f) = e.format {
        facts.push(format_short(&f));
    }
    if let Some(d) = e.duration {
        facts.push(fmt_time(d));
    }
    if let Some(s) = e.size.filter(|_| e.kind == EntryKind::Video) {
        facts.push(fmt_size(s));
    }
    if let Some(t) = e.modified {
        facts.push(fmt_date(t));
    }
    if !e.scripts.is_empty() && v.settings.haptics_enabled {
        facts.push("haptics".into());
    }
    facts.extend(note.cloned());
    line(
        13.0,
        facts.join("  ·  "),
        theme::font(Weight::Regular, 15.0),
        theme::TEXT_2,
    );
    painter.text(
        rect.right_center() - Vec2::new(24.0, 0.0),
        Align2::CENTER_CENTER,
        match e.kind {
            EntryKind::Directory => icons::CARET_RIGHT,
            EntryKind::Video => icons::PLAY,
            EntryKind::Other => icons::CHECK,
        },
        theme::icon(22.0),
        theme::TEXT_3.lerp_to_gamma(Color32::WHITE, t),
    );
    let mut more = false;
    if e.kind == EntryKind::Video {
        let r = egui::Rect::from_center_size(
            rect.right_center() - Vec2::new(80.0, 0.0),
            Vec2::splat(48.0),
        );
        let m = ui.interact(r, resp.id.with("more"), Sense::click());
        let h = ui.ctx().animate_bool_with_time(m.id, m.hovered(), 0.12);
        ui.painter().circle_filled(
            r.center(),
            24.0,
            Color32::from_white_alpha((h * 20.0) as u8),
        );
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            icons::DOTS_THREE,
            theme::icon(24.0),
            theme::TEXT_2.lerp_to_gamma(Color32::WHITE, h.max(t * 0.6)),
        );
        let tip = if v.services.opener.delete_allowed_in(None, &e.location) == Some(true) {
            tr!("folders-more-tip-delete")
        } else {
            tr!("folders-more-tip")
        };
        more = m.tip(tip).clicked();
    }
    (resp.clicked() && !more, more)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_add_ons_folder_keeps_its_order_until_another_is_picked() {
        let names =
            |b: &Browse| -> Vec<String> { b.entries.iter().map(|e| e.name.clone()).collect() };
        let listed = ["Popular", "New", "By genre"].map(|n| fp_sources::dir_entry(n, n, None));
        let mut b = Browse {
            add_on: true,
            ..Browse::default()
        };
        b.list(listed.to_vec());
        assert_eq!(names(&b), ["Popular", "New", "By genre"]);
        b.sort = Some(EntrySort::Name);
        b.sort_listed();
        assert_eq!(names(&b), ["By genre", "New", "Popular"]);
        // The next folder is sorted so too, and the first one's order isn't lost.
        b.list(listed[..2].to_vec());
        assert_eq!(names(&b), ["New", "Popular"]);
        b.sort = None;
        b.sort_listed();
        assert_eq!(names(&b), ["Popular", "New"]);
    }

    #[test]
    fn a_letter_goes_among_whichever_there_is_more_of() {
        let listing = |folders: &[&str], videos: &[&str]| -> Vec<Entry> {
            let folders = folders.iter().map(|n| fp_sources::dir_entry(*n, *n, None));
            let videos = videos.iter();
            folders
                .chain(videos.map(|n| fp_sources::file_entry(*n, *n, None, None)))
                .collect()
        };
        let films = listing(
            &["Extras", "Zoo"],
            &["Alps.mkv", "Beach.mkv", "beach 2.mkv"],
        );
        assert_eq!(letter_start(&films, 'B'), 3);
        assert_eq!(letter_start(&films, '#'), 2);
        let folders = listing(&["Alps", "Beach", "Lake"], &["Trailer.mkv"]);
        assert_eq!(letter_start(&folders, 'B'), 1);
        assert_eq!(letter_start(&folders, 'T'), 3);
    }
}
