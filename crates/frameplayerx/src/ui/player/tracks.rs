//! The panel of video, audio and subtitle tracks.

use super::bar::{pill_face, pill_value};
use super::subtitle_style::{STYLE_ROWS, style_view, subtitle_style_moved};
use super::timing::{TIMING_ROWS, steps_stacked, timing_button, timing_view};
use super::{AdjustAction, TrackAction};
use crate::playback::subtitles::Pick;
use crate::playback::{Quality, Timing, TrackKind};
use crate::ui::theme::Weight;
use crate::ui::widgets::{Kind, ListArea, Tip};
use crate::ui::{Action, Actions, View, icons, theme, widgets};
use egui::{Align, Color32, Layout, Sense, Vec2};

/// What the tracks pill says: what plays from each of the picker's
/// sections, in their order, each cut short on its own when long.
pub(super) fn tracks_label(pb: &crate::playback::Playback, language: &str) -> String {
    let choices = Choices::new(pb, language);
    let parts: Vec<String> = choices
        .sections()
        .into_iter()
        .map(|s| format!("{}  {}", s.icon(), pill_value(&choices.playing(s))))
        .collect();
    format!("{}   {}", parts.join("      "), icons::CARET_UP)
}

/// Whether `pick` is the subtitles showing.
pub(super) fn showing(pb: &crate::playback::Playback, pick: Pick) -> bool {
    pb.subtitles_showing() == pick
}

const TRACK_ROW: f32 = 56.0;
const TRACK_PAD: f32 = 20.0;
const LIST_GAP: f32 = 10.0;
/// A list's header: its name, and its Timing button.
const LIST_HEAD: f32 = 32.0;

/// The subtitle tracks the panel lists, besides Off and Find subtitles:
/// with a server's own tracks, those and the files that aren't its own.
fn subtitle_rows(
    pb: &crate::playback::Playback,
    rows: &[crate::playback::subtitles::Row],
    server_tracks: bool,
) -> usize {
    if !server_tracks {
        return rows.len();
    }
    let files = rows
        .iter()
        .filter(|row| match row.pick {
            Pick::File(i) => pb.subtitle_files.get(i).is_some_and(|f| {
                !pb.source_tracks
                    .iter()
                    .any(|t| t.subtitle && t.location.as_ref() == Some(&f.location))
            }),
            _ => false,
        })
        .count();
    pb.source_tracks.iter().filter(|s| s.subtitle).count() + files
}

/// How tall one of the picker's lists is with `rows` rows: its header, its
/// card's margins and the rows.
fn list_height(rows: f32) -> f32 {
    LIST_HEAD + LIST_GAP + 8.0 + rows * TRACK_ROW
}

/// A list's width in the picker, less when its sections don't fit so wide.
const COLUMN_WIDTH: f32 = 310.0;
/// The picker's width for what shows in place of its lists (the subtitles'
/// style, finding subtitles): two lists'.
pub(crate) const VIEW_WIDTH: f32 = 2.0 * COLUMN_WIDTH + 3.0 * TRACK_PAD;

/// The picker's sections, in the order the tracks pill names them and the
/// picker shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Quality,
    DiscTitle,
    Video,
    Audio,
    Subtitles,
}

impl Section {
    fn icon(self) -> &'static str {
        match self {
            Section::Quality => icons::GAUGE,
            Section::DiscTitle => icons::DISC,
            Section::Video => icons::FILM_STRIP,
            Section::Audio => icons::SPEAKER_HIGH,
            Section::Subtitles => icons::SUBTITLES,
        }
    }
}

/// What the picker offers for the video playing, and so what the tracks
/// pill names.
struct Choices<'a> {
    pb: &'a crate::playback::Playback,
    /// The server's tracks stand for the file's while it transcodes (Plex).
    server_tracks: bool,
    disc_titles: Vec<crate::playback::subtitles::DiscTitleRow>,
    videos: Vec<crate::playback::subtitles::VideoRow>,
    audio: Vec<&'a fp_media::StreamInfo>,
    subtitles: Vec<crate::playback::subtitles::Row>,
}

impl<'a> Choices<'a> {
    fn new(pb: &'a crate::playback::Playback, language: &str) -> Choices<'a> {
        let info = pb.tracks();
        Choices {
            pb,
            server_tracks: pb.transcoding.is_some() && !pb.source_tracks.is_empty(),
            disc_titles: crate::playback::subtitles::disc_title_rows(
                pb.player.info(),
                pb.main_title.as_deref(),
            ),
            videos: crate::playback::subtitles::video_rows(pb.player.info()),
            audio: info.audio_streams().collect(),
            subtitles: crate::playback::subtitles::rows(language, info, &pb.subtitle_files),
        }
    }

    fn server_audio(&self) -> impl Iterator<Item = &'a fp_sources::PlaybackTrack> {
        let pb = self.pb;
        pb.source_tracks.iter().filter(|t| !t.subtitle)
    }

    /// The sections with something to do in them: Quality when the server
    /// can transcode the video, Titles for a disc image with several, Video
    /// with more than one video track, Audio when it has sound (whose timing
    /// can move), and Subtitles always (they can be found for any video).
    fn sections(&self) -> Vec<Section> {
        let audio = !self.audio.is_empty() || self.server_audio().next().is_some();
        [
            (Section::Quality, !self.pb.targets.is_empty()),
            (Section::DiscTitle, !self.disc_titles.is_empty()),
            (Section::Video, !self.videos.is_empty()),
            (Section::Audio, audio),
            (Section::Subtitles, true),
        ]
        .into_iter()
        .filter_map(|(s, offered)| offered.then_some(s))
        .collect()
    }

    /// What plays from `section`, as the row picked in its list names it.
    fn playing(&self, section: Section) -> String {
        let pb = self.pb;
        let off = || tr!("tracks-off").to_string();
        match section {
            Section::Quality => match (&pb.transcoding, &pb.request.quality) {
                (Some(t), _) => t.label.clone(),
                (None, Quality::Original) => tr!("tracks-quality-original").into(),
                (None, _) => tr!("tracks-quality-automatic").into(),
            },
            Section::DiscTitle => self
                .disc_titles
                .iter()
                .find(|t| Some(&t.id) == pb.player.info().disc_title.as_ref())
                .map_or_else(off, |t| t.title.clone()),
            Section::Video => self
                .videos
                .iter()
                .find(|v| Some(v.stream) == pb.player.info().video)
                .map_or_else(off, |v| v.title.clone()),
            Section::Audio if self.server_tracks => {
                let picked = pb.request.source_audio.as_deref();
                self.server_audio()
                    .find(|t| picked.map_or(t.selected, |id| id == t.id))
                    .map_or_else(off, |t| t.title.clone())
            }
            Section::Audio => {
                let playing = pb.audio_playing();
                self.audio
                    .iter()
                    .find(|s| playing == Some(s.index))
                    .map_or_else(off, |s| {
                        crate::playback::subtitles::track_name(pb.tracks(), s)
                    })
            }
            Section::Subtitles => {
                let server = pb
                    .request
                    .source_subtitle
                    .as_deref()
                    .filter(|id| {
                        self.server_tracks && pb.active_subtitle_file.is_none() && *id != "0"
                    })
                    .and_then(|id| pb.source_tracks.iter().find(|t| t.subtitle && t.id == id));
                match server {
                    Some(t) => t.title.clone(),
                    None => self
                        .subtitles
                        .iter()
                        .find(|r| showing(pb, r.pick))
                        .map_or_else(off, |r| r.title.clone()),
                }
            }
        }
    }
}

/// The picker over the control bar: a list for each of its sections side by
/// side, in the order the tracks pill names them, each scrolling when long;
/// a row plays its track at once. Its body is as tall as the longest list
/// needs and stands on the panel's bottom edge, under the pill; a click on
/// the rest of the panel closes it.
pub fn tracks_panel(ctx: &egui::Context, v: &mut View) {
    let Some(pb) = v.playback else {
        return;
    };
    let choices = Choices::new(pb, v.settings.subtitle_language());
    let sections = choices.sections();
    let server_tracks = choices.server_tracks;
    let can_time = |kind| matches!(pb.timing(kind), Timing::Kept(_) | Timing::Download);
    if v.state.tracks.timing.is_some_and(|kind| !can_time(kind)) {
        v.state.tracks.timing = None;
    }
    let timing_open = v.state.tracks.timing;
    let style_open = v.state.tracks.style;
    let global = v.settings.default_view;
    let mut style = pb.settings;
    let before_style = style;
    let full = ctx.screen_rect() - widgets::SHADOW_ROOM;
    let n = sections.len() as f32;
    let room = full.width() - TRACK_PAD * (n + 1.0);
    // The subtitles keep a whole list's width, which their style needs; the
    // other lists share what is left.
    let subtitles_w = room.min(COLUMN_WIDTH);
    let other_w = ((room - subtitles_w) / (n - 1.0).max(1.0)).min(COLUMN_WIDTH);
    let width_of = |section| {
        if section == Section::Subtitles {
            subtitles_w
        } else {
            other_w
        }
    };
    let stacked = timing_open.is_some_and(|kind| {
        let section = match kind {
            TrackKind::Audio => Section::Audio,
            TrackKind::Subtitles => Section::Subtitles,
        };
        steps_stacked(ctx, kind, width_of(section))
    });
    let timing_rows = |kind| {
        if timing_open == Some(kind) {
            TIMING_ROWS + usize::from(stacked)
        } else {
            0
        }
    };
    let rows = sections
        .iter()
        .map(|section| match section {
            Section::Quality => 2 + pb.targets.len(),
            Section::DiscTitle => choices.disc_titles.len(),
            Section::Video => choices.videos.len(),
            Section::Audio => {
                let tracks = if server_tracks {
                    choices.server_audio().count()
                } else {
                    choices.audio.len()
                };
                tracks.max(timing_rows(TrackKind::Audio))
            }
            Section::Subtitles => (subtitle_rows(pb, &choices.subtitles, server_tracks)
                + 2
                + usize::from(pb.active_managed_subtitle().is_some()))
            .max(timing_rows(TrackKind::Subtitles))
            .max(if style_open { STYLE_ROWS } else { 0 }),
        })
        .max()
        .unwrap_or(1);
    let width = sections.iter().map(|&s| width_of(s)).sum::<f32>() + (n + 1.0) * TRACK_PAD;
    let body = picker_body(
        ctx,
        width,
        list_height(rows as f32),
        &mut v.state.tracks.open,
    );
    let style_moved = subtitle_style_moved(&pb.settings, &v.settings.default_view);
    let mut style_pressed = false;
    // Narrower than a list's own width, the subtitles' header has no room for
    // its title and both buttons' names: they show their icons, and say what
    // they are in a tip.
    let compact = subtitles_w < COLUMN_WIDTH;
    let actions = &mut *v.actions;
    let mut pressed = None;
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ctx, |ui| {
            let inner = body.shrink(TRACK_PAD);
            let mut x = inner.left();
            for &section in &sections {
                let w = width_of(section);
                let rect = egui::Rect::from_min_size(
                    egui::pos2(x, inner.top()),
                    Vec2::new(w, inner.height()),
                );
                x += w + TRACK_PAD;
                match section {
                    Section::Quality => quality_list(ui, rect, pb, actions),
                    Section::DiscTitle => {
                        let compact = other_w < COLUMN_WIDTH;
                        disc_title_list(ui, rect, &choices.disc_titles, pb, compact, actions);
                    }
                    Section::Video => video_list(ui, rect, &choices.videos, pb, actions),
                    Section::Audio => {
                        if audio_list(ui, rect, &choices, timing_open, stacked, actions) {
                            pressed = Some(TrackKind::Audio);
                        }
                    }
                    Section::Subtitles => {
                        let title = choices.playing(Section::Subtitles);
                        // The style scrolls apart from the list.
                        let scroll = if style_open {
                            format!("{} style", pb.title)
                        } else {
                            pb.title.clone()
                        };
                        if track_list(
                            ui,
                            rect,
                            tr!("settings-subtitles"),
                            &scroll,
                            |ui| {
                                let timing = timing_button(
                                    ui,
                                    pb,
                                    TrackKind::Subtitles,
                                    timing_open,
                                    compact,
                                );
                                let label = if compact { "" } else { tr!("tracks-style") };
                                style_pressed =
                                    pill(ui, icons::PALETTE, label, style_moved, style_open)
                                        .tip(tr!("tracks-style-tip"))
                                        .clicked();
                                timing
                            },
                            |ui, fresh| {
                                if style_open {
                                    style_view(ui, &mut style, &global);
                                    return;
                                }
                                if timing_open == Some(TrackKind::Subtitles) {
                                    timing_view(
                                        ui,
                                        pb,
                                        TrackKind::Subtitles,
                                        &title,
                                        stacked,
                                        actions,
                                    );
                                    return;
                                }
                                subtitle_rows_list(ui, pb, &choices, fresh, actions);
                            },
                        ) {
                            pressed = Some(TrackKind::Subtitles);
                        }
                    }
                }
            }
        });
    // The subtitles' style and timing take turns in place of their list.
    if let Some(kind) = pressed {
        v.state.tracks.timing = (timing_open != Some(kind)).then_some(kind);
        if v.state.tracks.timing == Some(TrackKind::Subtitles) {
            v.state.tracks.style = false;
        }
    }
    if style_pressed {
        v.state.tracks.style = !style_open;
        if !style_open && v.state.tracks.timing == Some(TrackKind::Subtitles) {
            v.state.tracks.timing = None;
        }
    }
    if style != before_style && v.playback.is_some() {
        v.actions.push(AdjustAction::Set(Box::new(style)));
    }
}

/// The Audio list in `rect`, or the playing track's timing in its place;
/// returns whether Timing was pressed.
fn audio_list(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    choices: &Choices,
    timing_open: Option<TrackKind>,
    stacked: bool,
    actions: &mut Actions,
) -> bool {
    let pb = choices.pb;
    let info = pb.tracks();
    track_list(
        ui,
        rect,
        tr!("tracks-audio"),
        &pb.title,
        |ui| timing_button(ui, pb, TrackKind::Audio, timing_open, false),
        |ui, fresh| {
            if timing_open == Some(TrackKind::Audio) {
                let title = choices.playing(Section::Audio);
                timing_view(ui, pb, TrackKind::Audio, &title, stacked, actions);
                return;
            }
            if choices.server_tracks {
                for s in choices.server_audio() {
                    let on = pb
                        .request
                        .source_audio
                        .as_deref()
                        .map_or(s.selected, |id| id == s.id);
                    let row = track_row(ui, &s.title, &s.codec, on);
                    if on && fresh {
                        row.scroll_to_me(Some(Align::Center));
                    }
                    if row.clicked() && !on {
                        actions.push(TrackAction::SourceAudio(s.id.clone()));
                    }
                }
                return;
            }
            let playing = pb.audio_playing();
            for s in &choices.audio {
                let (title, detail) = crate::playback::subtitles::audio_label(info, s);
                let on = playing == Some(s.index);
                let row = track_row(ui, &title, &detail, on);
                if on && fresh {
                    row.scroll_to_me(Some(Align::Center));
                }
                if row.clicked() && !on {
                    actions.push(TrackAction::Audio(s.index));
                }
            }
        },
    )
}

/// The Subtitles list's rows: Find subtitles, Remove for a download in use,
/// Off, then the server's tracks while it transcodes, and the subtitle files
/// and streams.
fn subtitle_rows_list(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    choices: &Choices,
    fresh: bool,
    actions: &mut Actions,
) {
    let server_tracks = choices.server_tracks;
    if track_row(ui, tr!("subtitle-find"), "", false).clicked() {
        actions.push(Action::SubtitleSearch(
            crate::ui::subtitle_search::SubtitleSearchAction::Open,
        ));
    }
    if pb.active_managed_subtitle().is_some()
        && widgets::button(ui, None, tr!("subtitle-remove"), Kind::Ghost).clicked()
    {
        actions.push(Action::SubtitleSearch(
            crate::ui::subtitle_search::SubtitleSearchAction::Remove,
        ));
    }
    if server_tracks {
        let server_off = pb
            .request
            .source_subtitle
            .as_deref()
            .is_none_or(|id| id == "0");
        let off = pb.active_subtitle_file.is_none() && server_off;
        if track_row(ui, tr!("tracks-off"), "", off).clicked() && !off {
            // Only a file is on, which goes off here: asking
            // the server would start its stream again.
            actions.push(if server_off {
                TrackAction::Subtitles(Pick::Off)
            } else {
                TrackAction::SourceSubtitles(None)
            });
        }
        for s in pb.source_tracks.iter().filter(|s| s.subtitle) {
            let on = pb.request.source_subtitle.as_deref() == Some(s.id.as_str());
            let row = track_row(ui, &s.title, &s.codec, on);
            if on && fresh {
                row.scroll_to_me(Some(Align::Center));
            }
            if row.clicked() && !on {
                actions.push(TrackAction::SourceSubtitles(Some(s.id.clone())));
            }
        }
    }
    let mut pick = |ui: &mut egui::Ui, title: &str, detail: &str, pick: Pick| {
        let on = showing(pb, pick);
        let row = track_row(ui, title, detail, on);
        if on && fresh {
            row.scroll_to_me(Some(Align::Center));
        }
        if row.clicked() && !on {
            actions.push(TrackAction::Subtitles(pick));
        }
    };
    if !server_tracks {
        pick(ui, tr!("tracks-off"), "", Pick::Off);
    }
    for row in &choices.subtitles {
        let file = match row.pick {
            Pick::File(i) => pb.subtitle_files.get(i),
            _ => None,
        };
        // The server's own files are among its tracks above.
        if server_tracks
            && file.is_none_or(|f| {
                pb.source_tracks
                    .iter()
                    .any(|t| t.subtitle && t.location.as_ref() == Some(&f.location))
            })
        {
            continue;
        }
        if file.is_some_and(|f| pb.subtitle_needs_review(&f.location)) {
            let detail = format!("{} · {}", tr!("subtitle-review"), row.detail);
            pick(ui, &row.title, &detail, row.pick);
        } else {
            pick(ui, &row.title, &row.detail, row.pick);
        }
    }
}

/// Where the picker panel has room for something `width` wide: at its
/// right, under the control bar's pills, standing on its bottom edge. The
/// clock over the bar's left end makes way while the picker shows.
pub(crate) fn picker_area(ctx: &egui::Context, width: f32) -> egui::Rect {
    let full = ctx.screen_rect() - widgets::SHADOW_ROOM;
    full.with_min_x((full.right() - width).max(full.left()))
}

/// The picker's body, `width` wide with room for lists `height` tall, in its
/// [`picker_area`]; a click on the rest of the panel closes the picker.
fn picker_body(ctx: &egui::Context, width: f32, height: f32, open: &mut bool) -> egui::Rect {
    let area = picker_area(ctx, width);
    let tall = 2.0 * TRACK_PAD + height;
    let body = egui::Rect::from_min_max(
        egui::pos2(area.left(), (area.bottom() - tall).max(area.top())),
        area.max,
    );
    widgets::slab(ctx, body, 24.0);
    if ctx.input(|i| {
        i.pointer.any_click() && i.pointer.interact_pos().is_some_and(|p| !body.contains(p))
    }) {
        *open = false;
    }
    body
}

/// A button over one of the picker's lists, lit while what it opens shows
/// or its track is `moved` from where it starts.
pub(super) fn pill(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    moved: bool,
    open: bool,
) -> egui::Response {
    let text = if label.is_empty() {
        icon.to_string()
    } else {
        format!("{icon} {label}")
    };
    let g = widgets::one_line(
        ui.painter(),
        text,
        theme::font(Weight::SemiBold, 14.0),
        theme::TEXT,
        320.0,
    );
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(g.size().x + 24.0, LIST_HEAD), Sense::click());
    if ui.is_rect_visible(rect) {
        pill_face(ui, &resp, open);
        let fg = if open || moved {
            theme::ACCENT_HOVER
        } else {
            theme::TEXT_2
        };
        ui.painter()
            .galley_with_override_text_color(rect.center() - g.size() / 2.0, g, fg);
    }
    resp
}

/// The button over the Titles list that makes the one playing the disc's main
/// title. Returns whether it was pressed.
fn main_title_button(ui: &mut egui::Ui, pb: &crate::playback::Playback, compact: bool) -> bool {
    // Without a row there is nothing to keep it with.
    if pb.record_id.is_none() {
        return false;
    }
    let is_main = pb.main_title == pb.player.info().disc_title;
    let label = if compact {
        ""
    } else {
        tr!("tracks-main-title")
    };
    let tip = if is_main {
        tr!("tracks-main-title-is")
    } else {
        tr!("tracks-main-title-tip")
    };
    ui.add_enabled_ui(!is_main, |ui| pill(ui, icons::DISC, label, false, false))
        .inner
        .tip(tip)
        .clicked()
}

/// The Titles list: the titles of the disc image. Picking one plays it from
/// where it was left.
fn disc_title_list(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    titles: &[crate::playback::subtitles::DiscTitleRow],
    pb: &crate::playback::Playback,
    compact: bool,
    actions: &mut Actions,
) {
    let playing = pb.player.info().disc_title.as_ref();
    let make_main = track_list(
        ui,
        rect,
        tr!("tracks-disc-titles"),
        &pb.title,
        |ui| main_title_button(ui, pb, compact),
        |ui, fresh| {
            for t in titles {
                let on = playing == Some(&t.id);
                let row = track_row(ui, &t.title, &t.detail, on);
                if on && fresh {
                    row.scroll_to_me(Some(Align::Center));
                }
                if row.clicked() && !on {
                    actions.push(TrackAction::DiscTitle(t.id.clone()));
                }
            }
        },
    );
    if make_main {
        actions.push(TrackAction::MainTitle);
    }
}

/// The Video list: the file's video tracks. Picking one plays it from where
/// the video is.
fn video_list(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    videos: &[crate::playback::subtitles::VideoRow],
    pb: &crate::playback::Playback,
    actions: &mut Actions,
) {
    let playing = pb.player.info().video;
    track_list(
        ui,
        rect,
        tr!("tracks-video"),
        &pb.title,
        |_| false,
        |ui, fresh| {
            for v in videos {
                let on = playing == Some(v.stream);
                let row = track_row(ui, &v.title, &v.detail, on);
                if on && fresh {
                    row.scroll_to_me(Some(Align::Center));
                }
                if row.clicked() && !on {
                    actions.push(TrackAction::Video(v.stream));
                }
            }
        },
    );
}

/// The Quality list: Automatic, Original, then the heights the server can
/// transcode to, each at the data rates it offers. Picking one plays it from
/// where the video is.
fn quality_list(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    pb: &crate::playback::Playback,
    actions: &mut Actions,
) {
    let asked = &pb.request.quality;
    track_list(
        ui,
        rect,
        tr!("tracks-quality"),
        &pb.title,
        |_| false,
        |ui, fresh| {
            let mut row = |ui: &mut egui::Ui, title: &str, detail: &str, quality: Quality| {
                let on = *asked == quality;
                let r = track_row(ui, title, detail, on);
                if on && fresh {
                    r.scroll_to_me(Some(Align::Center));
                }
                if r.clicked() && !on {
                    actions.push(TrackAction::Quality(quality));
                }
            };
            let automatic = match (&pb.transcoding, asked) {
                (Some(t), Quality::Automatic) => {
                    tr!("tracks-quality-playing", quality = t.label.as_str())
                }
                _ => tr!("tracks-quality-file").to_string(),
            };
            row(
                ui,
                tr!("tracks-quality-automatic"),
                &automatic,
                Quality::Automatic,
            );
            row(ui, tr!("tracks-quality-original"), "", Quality::Original);
            for t in &pb.targets {
                let detail = match t.bitrate {
                    _ if !t.seekable => tr!("tracks-quality-no-seek").into(),
                    None => tr!("tracks-quality-transcode").into(),
                    Some(bits) => {
                        let mbit = bits as f64 / 1e6;
                        let rate = if mbit < 2.0 { mbit } else { mbit.round() };
                        tr!("tracks-quality-rate", rate = rate.to_string())
                    }
                };
                row(ui, &t.label, &detail, Quality::Transcode(t.id.clone()));
            }
        },
    );
}

/// One of the picker's lists in `rect`, under its label, with `head` on the
/// header's right (returning whether it was pressed, which this returns
/// too). The first time it shows for `video`, `add` is told to scroll to the
/// row in use.
fn track_list(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    label: &str,
    video: &str,
    head: impl FnOnce(&mut egui::Ui) -> bool,
    add: impl FnOnce(&mut egui::Ui, bool),
) -> bool {
    let mut ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    ui.spacing_mut().item_spacing.y = LIST_GAP;
    let pressed = ui
        .allocate_ui_with_layout(
            Vec2::new(ui.available_width(), LIST_HEAD),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_height(LIST_HEAD);
                widgets::section_label(ui, label);
                ui.with_layout(Layout::right_to_left(Align::Center), head)
                    .inner
            },
        )
        .inner;
    widgets::card(&mut ui, |ui| {
        let salt = (label, video);
        // `id_salt` files the area's state under the salt made an `Id`.
        let id = ui.make_persistent_id(egui::Id::new(salt));
        let fresh = egui::scroll_area::State::load(ui.ctx(), id).is_none();
        egui::ScrollArea::vertical()
            .id_salt(salt)
            .auto_shrink([false, true])
            .show_list(ui, |ui| add(ui, fresh));
    });
    pressed
}

/// A row of the picker: the whole row picks its track, and a check marks
/// the one in use. A title or detail cut short shows whole in a tip.
pub(crate) fn track_row(ui: &mut egui::Ui, title: &str, detail: &str, on: bool) -> egui::Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, TRACK_ROW), Sense::click());
    let mut cut = false;
    if ui.is_rect_visible(rect) {
        let t = ui
            .ctx()
            .animate_bool_with_time(resp.id, resp.hovered(), 0.12);
        let p = ui.painter();
        let face = rect.shrink(2.0);
        if on {
            p.rect_filled(
                face,
                egui::CornerRadius::same(10),
                theme::ACCENT.gamma_multiply(0.16),
            );
        }
        if t > 0.0 {
            p.rect_filled(
                face,
                egui::CornerRadius::same(10),
                Color32::from_white_alpha((t * 14.0) as u8),
            );
        }
        let text_w = w - 16.0 - 52.0;
        let line =
            |text: &str, font, color| widgets::one_line(p, text.to_string(), font, color, text_w);
        let title_g = line(title, theme::font(Weight::Medium, 17.0), theme::TEXT);
        let detail_g = (!detail.is_empty())
            .then(|| line(detail, theme::font(Weight::Regular, 14.0), theme::TEXT_2));
        cut = title_g.elided || detail_g.as_ref().is_some_and(|g| g.elided);
        let (title_h, detail_h) = (
            title_g.size().y,
            detail_g.as_ref().map_or(0.0, |g| 2.0 + g.size().y),
        );
        let x = rect.left() + 16.0;
        let y = rect.center().y - (title_h + detail_h) / 2.0;
        p.galley(egui::pos2(x, y), title_g, theme::TEXT);
        if let Some(g) = detail_g {
            p.galley(egui::pos2(x, y + title_h + 2.0), g, theme::TEXT_2);
        }
        if on {
            p.text(
                egui::pos2(rect.right() - 26.0, rect.center().y),
                egui::Align2::CENTER_CENTER,
                icons::CHECK,
                theme::icon(22.0),
                theme::ACCENT_HOVER,
            );
        }
    }
    match (cut, detail.is_empty()) {
        (false, _) => resp,
        (true, true) => resp.tip(title),
        (true, false) => resp.tip(&format!("{title}\n{detail}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_track_list_scrolls_to_the_track_in_use_only_when_first_shown() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut fresh = Vec::new();
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let rect = ui.max_rect();
                    track_list(
                        ui,
                        rect,
                        "Subtitles",
                        "Video",
                        |_| false,
                        |_, first| {
                            fresh.push(first);
                        },
                    );
                });
            });
        }
        assert_eq!(fresh, [true, false, false]);
    }
}
