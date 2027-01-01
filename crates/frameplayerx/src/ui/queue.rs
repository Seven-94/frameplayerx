//! Up next (the queue, opened from the control bar), and the buttons that
//! queue a video or add it to a playlist wherever one is shown.

use super::page;
use super::widgets::{self, Kind};
use super::{Action, Picking, View, icons};
use crate::playback::OpenRequest;
use crate::wording::{display_title, fmt_time, format_short};
use fp_core::format::VideoFormat;
use fp_library::Library;
use fp_xr::Controllers;

/// Playing videos, and Up next.
#[derive(Clone, Debug)]
pub enum QueueAction {
    /// Plays this video alone.
    Play(OpenRequest),
    /// Makes the list Up next and plays it from `.1` (Play all, a playlist).
    PlayAll(Vec<OpenRequest>, usize),
    /// Queues a video right after the one playing (`next`) or at the end.
    Add {
        req: OpenRequest,
        next: bool,
    },
    /// Plays the one at this place in Up next.
    Jump(usize),
    /// The same from its details: from `.1`, or where it was left.
    JumpFrom(usize, Option<f64>),
    /// Opens the details of the one at this place in Up next.
    Details(usize),
    /// Plays the previous (-1) or next (1) video in Up next.
    Step(i32),
    Remove(usize),
    Move(usize, usize),
    /// Shuffles Up next, keeping the current video first.
    Shuffle,
    /// Keeps only the video playing in Up next.
    Clear,
    /// Up next plays through.
    ToggleAutoplay,
    /// Up next starts again from the first video after the last.
    ToggleLoop,
    /// Shows Up next in the browse panel over the video.
    Show,
    /// Plays what Up next offers in the last credits.
    PlayAfterCredits,
    /// Asks feeds for the details of these scenes (source and URL).
    Describe(Vec<(String, String)>),
}

/// A video in Up next as the page shows it.
pub struct Row {
    pub title: String,
    pub facts: String,
    pub thumb: Option<String>,
    /// A feed's scene without a picture (its source and URL): the server is
    /// asked for its details when the row first shows, as its listing has
    /// none.
    pub ask: Option<(String, String)>,
}

/// Play next, Add to queue and Add to playlist for `req`.
pub fn buttons(ui: &mut egui::Ui, v: &mut View, req: &OpenRequest) {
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
    }
    if widgets::button(
        ui,
        Some(icons::PLAYLIST),
        tr!("jf-add-to-playlist"),
        Kind::Secondary,
    )
    .clicked()
    {
        v.state.playlists.picking = Some(Picking {
            reqs: vec![req.clone()],
            title: req.shown_title(),
            from_row: false,
            play: None,
        });
    }
}

/// How a queued video shows: as the library has it, else as its source
/// listed it.
pub fn row(library: &Library, default_format: VideoFormat, req: &OpenRequest) -> Row {
    let e = req.entry.as_ref();
    let listed = e.and_then(|e| e.thumbnail_url.clone());
    let location = fp_core::volume::stable(&req.location);
    if let Ok(Some(r)) = library.get_by_location(&req.library_location(&location)) {
        return Row {
            title: display_title(&r.title),
            facts: super::library::facts(&r, default_format),
            thumb: r.picture().or(listed),
            ask: None,
        };
    }
    let mut facts = Vec::new();
    if let Some(d) = e.and_then(|e| e.duration) {
        facts.push(fmt_time(d));
    }
    if let Some(f) = e.and_then(|e| e.format) {
        facts.push(format_short(&f));
    }
    Row {
        title: display_title(&req.shown_title()),
        facts: facts.join("  ·  "),
        thumb: listed,
        ask: None,
    }
}

/// The scene `req` is of a feed that lists scenes without their pictures.
fn scene_of(v: &View, req: &OpenRequest) -> Option<(String, String)> {
    let source = req.source_id.as_ref()?;
    let kind = v.services.source_config(source)?.kind();
    (kind.lists_bare_scenes()).then(|| (source.clone(), req.location.clone()))
}

/// The Up next page; Back returns to the video.
pub fn page(ui: &mut egui::Ui, v: &mut View) {
    let q = v.queue;
    if v.state
        .up_next
        .as_ref()
        .is_none_or(|(ver, _)| *ver != q.version)
    {
        let rows = q
            .items
            .iter()
            .map(|r| {
                let mut row = row(&v.services.library, v.settings.default_format, r);
                if row.thumb.is_none() {
                    row.ask = scene_of(v, r);
                }
                row
            })
            .collect();
        v.state.up_next = Some((q.version, rows));
    }
    let n = q.items.len();
    let loops = v.settings.loop_playlist;
    let at = q.pos + 1;
    let subtitle = match (n, v.settings.autoplay, loops) {
        (0, ..) => tr!("queue-empty").to_string(),
        (_, true, false) => tr!("queue-plays-through", at = at, of = n),
        (_, true, true) => tr!("queue-plays-round", at = at, of = n),
        // Theirs have no X and Y.
        _ if matches!(v.state.controllers, Controllers::Index | Controllers::Vive) => {
            tr!("toast-queue-position", at = at, of = n)
        }
        (_, false, false) => tr!("queue-steps", at = at, of = n),
        (_, false, true) => tr!("queue-steps-round", at = at, of = n),
    };
    let back = page::header(ui, tr!("player-up-next"), Some(&subtitle), |ui| {
        let kind = if loops {
            Kind::Primary
        } else {
            Kind::Secondary
        };
        if n > 0
            && widgets::button_sized(ui, Some(icons::REPEAT), tr!("queue-loop"), kind, 44.0)
                .clicked()
        {
            v.actions.push(QueueAction::ToggleLoop);
        }
        if n > 1
            && widgets::button_sized(
                ui,
                Some(icons::SHUFFLE),
                tr!("sort-shuffle"),
                Kind::Secondary,
                44.0,
            )
            .clicked()
        {
            v.actions.push(QueueAction::Shuffle);
        }
        if n > 1
            && widgets::button_sized(
                ui,
                Some(icons::TRASH),
                tr!("common-clear"),
                Kind::Secondary,
                44.0,
            )
            .clicked()
        {
            v.actions.push(QueueAction::Clear);
        }
        if n > 0
            && widgets::button_sized(
                ui,
                Some(icons::PLAYLIST),
                tr!("queue-save-as-playlist"),
                Kind::Secondary,
                44.0,
            )
            .clicked()
        {
            v.state.playlists.picking = Some(Picking {
                reqs: q.items.clone(),
                title: tr!("player-up-next").into(),
                from_row: false,
                play: None,
            });
        }
    });
    if back {
        if v.playback.is_some() {
            v.actions.push(Action::ShowBrowser(false));
        } else {
            v.state.screen = super::Screen::Home;
            v.state.home.refresh();
        }
    }
    let Some((_, mut rows)) = v.state.up_next.take() else {
        return;
    };
    let mut ask = Vec::new();
    page::scroll(ui, "up-next", |ui| {
        ui.add_space(4.0);
        for (i, r) in rows.iter_mut().enumerate() {
            let facts = if i == q.pos && v.playback.is_some() {
                format!("{}  ·  {}", tr!("queue-now-playing"), r.facts)
            } else {
                r.facts.clone()
            };
            let resp = page::list_row(
                ui,
                v.thumbs,
                &page::ListRow {
                    thumb: r.thumb.as_deref(),
                    title: &r.title,
                    facts: &facts,
                    current: i == q.pos,
                    first: i == 0,
                    last: i + 1 == n,
                    // Nothing is kept of a cast video.
                    more: !q.items[i].cast,
                },
            );
            if resp.on_screen {
                ask.extend(r.ask.take());
            }
            if resp.open {
                v.actions.push(QueueAction::Jump(i));
            } else if resp.more {
                v.actions.push(QueueAction::Details(i));
            } else if resp.up {
                v.actions.push(QueueAction::Move(i, i - 1));
            } else if resp.down {
                v.actions.push(QueueAction::Move(i, i + 1));
            } else if resp.remove {
                v.actions.push(QueueAction::Remove(i));
            }
            ui.add_space(4.0);
        }
    });
    if !ask.is_empty() {
        v.actions.push(QueueAction::Describe(ask));
    }
    v.state.up_next = Some((q.version, rows));
}
