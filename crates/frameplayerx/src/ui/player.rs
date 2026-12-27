//! Playback UI: the control bar, the adjustments panel and subtitles.

use super::confirm::Confirm;
use super::theme::Weight;
use super::widgets::{Kind, ListArea, Tip};
use super::{
    Action, Actions, QueueAction, RemoteAction, View, depth, icons, premium, theme, widgets,
};
use crate::playback::skips::Offer;
use crate::playback::subtitles::Pick;
use crate::playback::{MAX_DELAY_MS, Quality, Timing, TrackKind};
use crate::settings::{BASS_MAX, SCREEN_HEIGHT_MAX, SoundSettings};
use crate::wording::{
    display_title, evidence_label, fmt_time, format_label, format_short, layout_name, video_codec,
};
use egui::{Align, Color32, Layout, RichText, Sense, Vec2};
use fp_core::format::{Projection, StereoLayout, VideoFormat};
use fp_core::view::{BackgroundEnvironment, Dialogue, SUBTITLE_COLOUR, TV_GAMMA, ViewSettings};
use fp_media::PlayerState;
use fp_render::CinemaRoom;

/// What the control bar asks of the video playing.
#[derive(Clone, Debug)]
pub enum PlayerAction {
    TogglePause,
    Seek(f64),
    SeekRelative(f64),
    /// Pauses on the next frame, or the one before.
    StepFrame(bool),
    SetSpeed(f64),
    SetVolume(f32),
    /// The video playing starts again when it ends.
    ToggleLoop,
    /// Marks the part of the video that repeats, where it plays now.
    LoopPart(PartMark),
    AddBookmark,
    /// Removes the viewer's bookmark at this index in the playback's markers.
    RemoveBookmark(usize),
    /// Hides Skip intro, Skip credits or Up next until its part is over.
    HideSkip,
    /// Opens the video playing again from where it is, to try the hardware
    /// decoder once more after it failed to start.
    RetryHardwareDecoder,
    /// Ends Steam's browser helpers holding the hardware decoder and reopens
    /// the video.
    FreeDecoder,
    Close,
}

/// What the adjust panel asks of the video playing.
#[derive(Clone, Debug)]
pub enum AdjustAction {
    /// Override the format of the playing video (`None` = detected).
    SetFormat(Option<VideoFormat>),
    /// Gives the playing video these adjustments, to be saved with Save.
    Set(Box<ViewSettings>),
    /// The Passthrough tab changed this video's chroma key: saved at once.
    /// `picked`: its colour, by hand.
    SaveKey {
        picked: bool,
    },
    Save,
    Reset,
    /// Saves the playing video's adjustments as a new preset.
    SavePreset,
    /// Sets this preset's adjustments on the playing video.
    ApplyPreset(usize),
}

/// Which of the video's tracks play.
#[derive(Clone, Debug)]
pub enum TrackAction {
    /// Plays this video stream of the file from where it is, and keeps it as
    /// this video's pick.
    Video(usize),
    /// Plays this audio stream, and keeps it as this video's pick.
    Audio(usize),
    SourceAudio(String),
    /// Shows these subtitles, and keeps them as this video's pick.
    Subtitles(Pick),
    SourceSubtitles(Option<String>),
    /// Moves the playing audio or the subtitles showing by this many
    /// milliseconds (later when positive), or back without a step.
    Timing(TrackKind, Option<i32>),
    /// Plays the file as it is, or transcoded by the server, from where it
    /// is.
    Quality(Quality),
}

/// The adjust panel.
#[derive(Default)]
pub struct Adjust {
    pub open: bool,
    pub tab: usize,
    pub presets: PresetsList,
}

/// The presets to rename or delete, in the adjust panel.
#[derive(Default)]
pub struct PresetsList {
    pub editing: bool,
    /// The one being renamed, with the name as typed.
    renaming: Option<(usize, String)>,
    deleting: Confirm<usize>,
}

/// The audio and subtitles picker above the control bar.
#[derive(Default)]
pub struct Tracks {
    pub open: bool,
    /// It shows this list's timing in its place.
    pub timing: Option<TrackKind>,
    /// It shows the subtitles' size, height, depth and colour in place of
    /// their list.
    pub style: bool,
}

/// The control bar, and what shows over the video beside it.
#[derive(Default)]
pub struct Bar {
    /// Where on the seek bar a drag, or the held thumbstick, is.
    pub scrub: Option<f64>,
    /// The volume before muting there.
    pub unmute_volume: Option<f32>,
    /// Free decoder was pressed and Steam's browser helpers are being ended.
    pub freeing_decoder: bool,
    /// A jump over a damaged stretch of video has held the picture long
    /// enough to notice.
    pub skipping_damaged: bool,
    /// What the server's intro, recap and credits markers offer now, and
    /// the episode Up next would play.
    pub skip: Option<(Offer, Option<NextUp>)>,
    /// A device that wants to cast for the first time.
    pub cast_ask: Option<CastAsk>,
}

/// See [`PlayerAction::LoopPart`].
#[derive(Clone, Copy, Debug)]
pub enum PartMark {
    Start,
    End,
    /// Nothing repeats any more.
    Clear,
}

/// Width of the projection names beside the format list's rows.
const GROUP_WIDTH: f32 = 130.0;

/// The formats the format list offers, a row for each projection, always in
/// the same order: 2D, side by side, top and bottom, then a flat screen's
/// half sizes. `frame_sequential` offers flat frame sequential 3D, which
/// reopens a playing video; fisheye formats are `fisheye` degrees.
pub fn format_groups(
    frame_sequential: bool,
    fisheye: f32,
) -> Vec<(&'static str, Vec<VideoFormat>)> {
    use StereoLayout::*;
    let each = |projection, layouts: &[StereoLayout]| {
        layouts
            .iter()
            .map(|&stereo| VideoFormat::new(projection, stereo))
            .collect::<Vec<_>>()
    };
    let common = [Mono, SideBySide, TopBottom];
    let mut flat = each(Projection::Flat, &common);
    flat.extend(each(Projection::Flat, &[HalfSideBySide, HalfTopBottom]));
    if frame_sequential {
        flat.extend(each(Projection::Flat, &[FrameSequential]));
    }
    vec![
        (tr!("format-group-flat"), flat),
        ("180°", each(Projection::EQUIRECT_180, &common)),
        ("360°", each(Projection::EQUIRECT_360, &common)),
        (
            tr!("format-group-fisheye"),
            each(Projection::fisheye(fisheye), &common),
        ),
        (
            "YouTube 360°",
            each(Projection::Eac { h_fov: 360.0 }, &[Mono, TopBottom]),
        ),
    ]
}

/// A format's button: its layout's short name, the tag VR files carry
/// ("3D SBS"), and for 3D its full name to show on pointing at it.
fn button_label(f: &VideoFormat) -> (&'static str, Option<&'static str>) {
    let short = match f.stereo {
        StereoLayout::Mono => return (tr!("format-2d"), None),
        _ if matches!(f.projection, Projection::Eac { .. }) => tr!("format-3d"),
        StereoLayout::SideBySide => "3D SBS",
        StereoLayout::TopBottom => "3D TB",
        StereoLayout::HalfSideBySide => "3D HSBS",
        StereoLayout::HalfTopBottom => "3D HTB",
        StereoLayout::FrameSequential => "3D FS",
    };
    (short, Some(layout_name(f.stereo)))
}

/// Whether `choice`'s button stands for `current`: any fisheye lens does,
/// and on a sphere half and full packing look the same.
fn shows(choice: &VideoFormat, current: &VideoFormat) -> bool {
    let projection = match (choice.projection, current.projection) {
        (Projection::Fisheye { .. }, Projection::Fisheye { .. }) => true,
        (a, b) => a == b,
    };
    let flat = current.projection == Projection::Flat;
    let full = |stereo| match stereo {
        StereoLayout::HalfSideBySide if !flat => StereoLayout::SideBySide,
        StereoLayout::HalfTopBottom if !flat => StereoLayout::TopBottom,
        stereo => stereo,
    };
    projection && full(choice.stereo) == full(current.stereo)
}

/// `choice` picked in place of `current`: the eye order, a packed mask, the
/// interlaced choice and a fisheye lens stay.
fn picked(choice: VideoFormat, current: &VideoFormat) -> VideoFormat {
    let projection = match (choice.projection, current.projection) {
        (Projection::Fisheye { .. }, Projection::Fisheye { fov }) => Projection::Fisheye { fov },
        (projection, _) => projection,
    };
    VideoFormat {
        projection,
        eyes_swapped: current.eyes_swapped,
        alpha_packed: current.alpha_packed,
        interlaced: current.interlaced,
        ..choice
    }
}

/// Automatic, lit when `automatic` says so (None: no button), beside the
/// format detection gives. True when it is pressed.
pub fn automatic_row(
    ui: &mut egui::Ui,
    automatic: Option<bool>,
    detected: &fp_core::format::DetectedFormat,
) -> bool {
    let mut pressed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(12.0, 8.0);
        if let Some(lit) = automatic {
            pressed = widgets::chip_icon(
                ui,
                Some(icons::MAGIC_WAND),
                tr!("adjust-format-automatic"),
                lit,
            )
            .clicked();
        }
        // Wrapping beside Automatic, not under it.
        ui.add(
            egui::Label::new(
                RichText::new(tr!(
                    "adjust-detected",
                    format = format_label(&detected.format),
                    evidence = evidence_label(detected.evidence)
                ))
                .color(theme::TEXT_2),
            )
            .wrap(),
        );
    });
    pressed
}

/// How wide the format list is with each row on one line.
pub fn format_list_width(ui: &egui::Ui, frame_sequential: bool) -> f32 {
    format_groups(frame_sequential, crate::settings::FISHEYE_START)
        .iter()
        .map(|(_, formats)| row_width(ui, formats))
        .fold(0.0, f32::max)
}

/// The format list: a row of buttons for each projection, with the button
/// for `current` lit. Where there is room, the flat screen's row stands
/// alone and the other four go in pairs. Fisheye starts at `fisheye`
/// degrees. Returns the format picked.
pub fn format_list(
    ui: &mut egui::Ui,
    current: &VideoFormat,
    frame_sequential: bool,
    fisheye: f32,
) -> Option<VideoFormat> {
    const GAP: f32 = 40.0;
    let groups = format_groups(frame_sequential, fisheye);
    let ((flat, flat_formats), rest) = groups.split_first()?;
    let mut chosen = format_row(ui, flat, flat_formats, current);
    let cell = rest
        .iter()
        .map(|(_, formats)| row_width(ui, formats))
        .fold(0.0, f32::max);
    if ui.available_width() >= 2.0 * cell + GAP {
        for pair in rest.chunks(2) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for (group, formats) in pair {
                    ui.allocate_ui_with_layout(
                        Vec2::new(cell, 40.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_min_width(cell);
                            chosen = format_row(ui, group, formats, current).or(chosen);
                        },
                    );
                }
            });
        }
    } else {
        for (group, formats) in rest {
            chosen = format_row(ui, group, formats, current).or(chosen);
        }
    }
    chosen
}

/// How wide a row of the format list is on one line.
fn row_width(ui: &egui::Ui, formats: &[VideoFormat]) -> f32 {
    let buttons: f32 = formats
        .iter()
        .map(|f| widgets::chip_width(ui, button_label(f).0))
        .sum();
    GROUP_WIDTH + buttons + 8.0 * formats.len().saturating_sub(1) as f32 + 8.0
}

/// One projection's row of the format list. Returns the format picked.
fn format_row(
    ui: &mut egui::Ui,
    group: &str,
    formats: &[VideoFormat],
    current: &VideoFormat,
) -> Option<VideoFormat> {
    let mut chosen = None;
    ui.horizontal_top(|ui| {
        // As [`row_width`] measures it, whatever the row sits in.
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        ui.allocate_ui_with_layout(
            Vec2::new(GROUP_WIDTH, 40.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_width(GROUP_WIDTH);
                ui.label(RichText::new(group).color(theme::TEXT_2));
            },
        );
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            for f in formats {
                let (label, full) = button_label(f);
                let mut button = widgets::chip(ui, label, shows(f, current));
                if let Some(full) = full {
                    button = button.tip(full);
                }
                if button.clicked() {
                    chosen = Some(picked(*f, current));
                }
            }
        });
    });
    chosen
}

/// A point being previewed on the timeline, in bar-local coordinates.
pub(crate) struct SeekHover {
    pub time: f64,
    pub x: f32,
    pub label: String,
}

/// The floating transport bar: title and format, the seek bar, and three
/// groups of controls (browse and sound left, transport centred, view
/// right).
pub(crate) fn control_bar(
    ctx: &egui::Context,
    v: &mut View,
    picture_shown: bool,
) -> Option<SeekHover> {
    // The bar floats in its panel: the outer margin leaves room for its
    // shadow on the video.
    widgets::panel_slab(ctx, 28.0);
    let frame = egui::Frame::new()
        .outer_margin(widgets::SHADOW_ROOM)
        .inner_margin(egui::Margin::symmetric(BAR_MARGIN, 18));
    egui::CentralPanel::default()
        .frame(frame)
        .show(ctx, |ui| {
            let pb = v.playback?;
            title_row(
                ui,
                pb,
                v.state,
                v.actions,
                v.settings.hardware_decoding,
                v.settings.subtitle_language(),
            );
            ui.add_space(6.0);
            let hover = seek_row(
                ui,
                pb,
                v.state,
                v.actions,
                &mut v.settings.remaining_time,
                picture_shown,
            );
            ui.add_space(8.0);

            // Controls: three groups on one row, transport always centred.
            let (row, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 72.0), Sense::hover());
            let mut left = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(row)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            widgets::well(&mut left, |ui| {
                browse_and_sound(ui, pb, v.state, v.settings, v.actions);
            });
            transport(ui, row, pb, v.settings, v.queue, v.actions);
            let mut right = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(row)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            widgets::well(&mut right, |ui| {
                view_keys(
                    ui,
                    pb,
                    v.state,
                    v.settings,
                    v.passthrough_available,
                    v.actions,
                );
            });
            hover
        })
        .inner
}

/// The control bar's side margin; the audio and subtitles picker lines up
/// with the end of what is inside it.
pub const BAR_MARGIN: i8 = 28;

/// The format pill opens the adjust panel's Format tab (again closes it).
fn toggle_format_tab(state: &mut super::UiState) {
    let showing = state.adjust.open && state.adjust.tab == 0;
    state.adjust.open = !showing;
    state.adjust.tab = 0;
}

/// Title, status, format, and the audio and subtitles in use.
fn title_row(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    state: &mut super::UiState,
    actions: &mut Actions,
    hardware_decoding: bool,
    language: &str,
) {
    ui.horizontal(|ui| {
        ui.set_height(30.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if format_pill(ui, &format_short(&pb.format))
                .tip(tr!("player-change-format"))
                .clicked()
            {
                toggle_format_tab(state);
            }
            if let Some(video) = pb.player.info().video_stream() {
                let st = pb.player.stats();
                let (badge_text, tooltip) = stream_info_labels(video, &st, hardware_decoding);
                stream_pill(ui, &badge_text, st.hardware).tip(&tooltip);
            }
            if tracks_pill(ui, &tracks_label(pb, language), state.tracks.open)
                .tip(tr!("player-tracks"))
                .clicked()
            {
                state.tracks.open = !state.tracks.open;
            }
            let notice = pb.notice.clone().or_else(|| pb.damage_notice());
            match (pb.player.error(), notice) {
                (Some(e), _) => {
                    warning_pill(ui, tr!("player-error-pill"), theme::ERROR, false).tip(&e);
                }
                (None, Some(n)) if n.free_decoder && state.bar.freeing_decoder => {
                    warning_pill(ui, tr!("decoder-pill-freeing"), theme::WARN, false)
                        .tip(&n.detail);
                }
                (None, Some(n)) if n.free_decoder => {
                    if warning_pill(ui, &n.label, theme::WARN, true)
                        .tip(&n.detail)
                        .clicked()
                    {
                        actions.push(PlayerAction::FreeDecoder);
                    }
                }
                (None, Some(n)) => {
                    if warning_pill(ui, &n.label, theme::WARN, n.retry)
                        .tip(&n.detail)
                        .clicked()
                        && n.retry
                    {
                        actions.push(PlayerAction::RetryHardwareDecoder);
                    }
                }
                (None, None) => {}
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let buffering = pb.player.state() == PlayerState::Buffering;
                let room = ui.available_width() - if buffering { 28.0 } else { 0.0 };
                widgets::title_line(
                    ui,
                    &display_title(&pb.title),
                    theme::font(Weight::SemiBold, 21.0),
                    theme::TEXT,
                    room,
                );
                // Sized to fit the 30-point row: the default spinner
                // (44) grew the row, so every stutter bounced the seek
                // bar and buttons up and down.
                if buffering {
                    ui.add(egui::Spinner::new().size(20.0));
                }
            });
        });
    });
}

/// The Show controls key, points.
const WAKE_KEY: Vec2 = Vec2::new(320.0, 80.0);

/// Show controls, where the hidden control bar was: with hands-free
/// navigation there's no trigger to bring it back. The panel round the key is
/// clear, there for the dot to show on while the head brings it to the key.
pub fn wake_panel(ctx: &egui::Context, v: &mut View) {
    let frame = egui::Frame::NONE;
    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        let key = egui::Rect::from_center_size(ui.max_rect().center(), WAKE_KEY);
        let resp = ui.interact(key, ui.id().with("show-controls"), Sense::click());
        // Faint until the dot is on it.
        let on = ui.ctx().animate_bool(resp.id.with("on"), resp.hovered());
        ui.set_opacity(egui::lerp(0.4..=1.0, on));
        let (face, fg) = widgets::key_face(ui, &resp, 24.0, false);
        ui.painter().text(
            face.center(),
            egui::Align2::CENTER_CENTER,
            tr!("player-show-controls"),
            theme::font(Weight::SemiBold, 22.0),
            fg,
        );
        if resp.clicked() {
            v.actions.push(Action::ShowControls);
        }
    });
}

/// A device that wants to cast for the first time.
#[derive(Clone, Debug)]
pub struct CastAsk {
    pub media: fp_remote::CastMedia,
    /// What it wants to play.
    pub title: String,
    /// Its address on the network.
    pub address: String,
    pub since: std::time::Instant,
}

/// Asks whether a new device may cast: on the library panel, or over the
/// video that plays. Returns what it drew.
pub fn cast_ask(
    ctx: &egui::Context,
    v: &mut View,
    corner: egui::Align2,
    offset: Vec2,
) -> Option<egui::Rect> {
    use fp_remote::CastAnswer;
    let ask = v.state.bar.cast_ask.as_ref()?;
    let area = egui::Area::new(egui::Id::new("cast-ask"))
        .order(egui::Order::Foreground)
        .anchor(corner, offset)
        .show(ctx, |ui| {
            card(ui, |ui| {
                ui.set_width(CAST_ASK_WIDTH);
                ui.label(
                    RichText::new(tr!("cast-ask", address = ask.address.as_str()))
                        .font(theme::font(Weight::Medium, 16.0))
                        .color(theme::TEXT_2),
                );
                widgets::title_line(
                    ui,
                    &display_title(&ask.title),
                    theme::font(Weight::SemiBold, 22.0),
                    theme::TEXT,
                    CAST_ASK_WIDTH,
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let allow = widgets::button(
                        ui,
                        Some(icons::CHECK),
                        tr!("cast-ask-allow"),
                        Kind::Primary,
                    );
                    if allow.clicked() {
                        v.actions.push(RemoteAction::AnswerCast(CastAnswer::Allow));
                    }
                    let refuse = widgets::button(ui, None, tr!("cast-ask-refuse"), Kind::Secondary);
                    if refuse.clicked() {
                        v.actions.push(RemoteAction::AnswerCast(CastAnswer::Refuse));
                    }
                });
            });
        });
    Some(area.response.rect)
}

/// The width of its words and buttons, in points.
const CAST_ASK_WIDTH: f32 = 420.0;

/// A card over a video or the library.
fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(theme::SURFACE_3)
        .corner_radius(20)
        .inner_margin(egui::Margin::same(18))
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(150),
        })
        .show(ui, add);
}

/// Skip intro, Skip recap or Skip credits, or the Up next card in the last
/// credits, at the panel's bottom right; a device that asks to cast goes
/// first. Returns what it drew, which alone takes the rays.
pub fn skip_panel(ctx: &egui::Context, v: &mut View) -> Option<egui::Rect> {
    use crate::playback::skips::Offer;
    use fp_core::source::SegmentKind;
    let room = widgets::SHADOW_ROOM;
    let corner = Vec2::new(-f32::from(room.right), -f32::from(room.bottom));
    if v.state.bar.cast_ask.is_some() {
        return cast_ask(ctx, v, egui::Align2::RIGHT_BOTTOM, corner);
    }
    let (offer, next) = v.state.bar.skip.clone()?;
    let area = egui::Area::new(egui::Id::new("skip"))
        .anchor(egui::Align2::RIGHT_BOTTOM, corner)
        .show(ctx, |ui| match offer {
            Offer::Skip { kind, to } => {
                let label = match kind {
                    SegmentKind::Intro => tr!("player-skip-intro"),
                    SegmentKind::Recap => tr!("player-skip-recap"),
                    SegmentKind::Credits => tr!("player-skip-credits"),
                };
                let skip = widgets::button_sized(
                    ui,
                    Some(icons::SKIP_FORWARD),
                    label,
                    Kind::Primary,
                    56.0,
                );
                if skip.clicked() {
                    v.actions.push(PlayerAction::Seek(to));
                }
            }
            Offer::UpNext { left } => {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 16.0;
                        let (pic, _) = ui.allocate_exact_size(UP_NEXT_PICTURE, Sense::hover());
                        let picture = next.as_ref().and_then(|n| n.picture.as_deref());
                        super::page::picture(ui, v.thumbs, picture, pic, 12, icons::FILM_STRIP);
                        ui.vertical(|ui| {
                            ui.set_width(UP_NEXT_WIDTH);
                            let heading = match left {
                                Some(s) => format!(
                                    "{} · {}",
                                    tr!("player-up-next"),
                                    tr!("player-up-next-in", seconds = (s as i64))
                                ),
                                None => tr!("player-up-next").to_string(),
                            };
                            ui.label(
                                RichText::new(heading)
                                    .font(theme::font(Weight::Medium, 16.0))
                                    .color(theme::TEXT_2),
                            );
                            if let Some(n) = &next {
                                widgets::title_line(
                                    ui,
                                    &n.title,
                                    theme::font(Weight::SemiBold, 22.0),
                                    theme::TEXT,
                                    UP_NEXT_WIDTH,
                                );
                            }
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                let play = widgets::button(
                                    ui,
                                    Some(icons::PLAY),
                                    tr!("player-play-now"),
                                    Kind::Primary,
                                );
                                if play.clicked() {
                                    v.actions.push(QueueAction::PlayAfterCredits);
                                }
                                let hide =
                                    widgets::button(ui, None, tr!("player-hide"), Kind::Secondary);
                                if hide.clicked() {
                                    v.actions.push(PlayerAction::HideSkip);
                                }
                            });
                        });
                    });
                });
            }
        });
    Some(area.response.rect)
}

/// The episode the Up next card offers.
#[derive(Clone, Debug, PartialEq)]
pub struct NextUp {
    pub title: String,
    /// The server's picture of it.
    pub picture: Option<String>,
}

/// The width of the Up next card's words and buttons, in points.
const UP_NEXT_WIDTH: f32 = 300.0;
/// The Up next card's picture, beside its words, in points.
const UP_NEXT_PICTURE: Vec2 = Vec2::new(192.0, 108.0);

/// The latest toast, on its own panel over the video.
pub fn toast_panel(ctx: &egui::Context, v: &mut View) {
    show_toast(ctx, v.state);
}

fn show_toast(ctx: &egui::Context, state: &super::UiState) {
    if state.bar.skipping_damaged {
        widgets::status_pill(ctx, egui::Align2::CENTER_CENTER, Vec2::ZERO, |ui| {
            ui.add(egui::Spinner::new().size(20.0));
            ui.label(
                RichText::new(tr!("player-skipping-damaged"))
                    .font(theme::font(Weight::Medium, 18.0))
                    .color(theme::TEXT),
            );
        });
    } else if let Some(title) = &state.opening.title {
        widgets::status_pill(ctx, egui::Align2::CENTER_CENTER, Vec2::ZERO, |ui| {
            ui.add(egui::Spinner::new().size(20.0));
            let title = display_title(title);
            widgets::toast_text(ui, &state.opening.text(&title));
        });
    } else if let Some((text, _)) = &state.toast {
        widgets::status_pill(ctx, egui::Align2::CENTER_CENTER, Vec2::ZERO, |ui| {
            widgets::toast_line(ui, text);
        });
    }
}

/// A warning on the title row: a symbol and a few words, the rest in its tip;
/// `selectable` when selecting it acts on the warning.
fn warning_pill(
    ui: &mut egui::Ui,
    label: &str,
    color: Color32,
    selectable: bool,
) -> egui::Response {
    let painter = ui.painter();
    let icon = painter.layout_no_wrap(icons::WARNING.to_string(), theme::icon(16.0), color);
    let text = painter.layout_no_wrap(
        label.to_string(),
        theme::font(Weight::SemiBold, 14.0),
        color,
    );
    const GAP: f32 = 6.0;
    let width = icon.size().x + GAP + text.size().x;
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(width, text.size().y) + Vec2::new(20.0, 10.0),
        if selectable {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let lit = pill_face(ui, &resp, false);
    // A selectable one brightens under the pointer, as buttons do.
    let shown = if selectable {
        color.lerp_to_gamma(Color32::WHITE, lit * 0.35)
    } else {
        color
    };
    let left = rect.center().x - width / 2.0;
    let top = |height: f32| rect.center().y - height / 2.0;
    let text_at = egui::pos2(left + icon.size().x + GAP, top(text.size().y));
    let icon_at = egui::pos2(left, top(icon.size().y));
    ui.painter()
        .galley_with_override_text_color(icon_at, icon, shown);
    ui.painter()
        .galley_with_override_text_color(text_at, text, shown);
    resp
}

/// Times either side of the seek bar: the position, and the video's length
/// or with `remaining` how much is left, which pressing swaps.
fn seek_row(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    state: &mut super::UiState,
    actions: &mut Actions,
    remaining: &mut bool,
    picture_shown: bool,
) -> Option<SeekHover> {
    let duration = pb.player.duration();
    let position = state.bar.scrub.unwrap_or_else(|| pb.player.position());
    let font = theme::font(Weight::Medium, 16.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let time = |ui: &mut egui::Ui, t: f64, align: Align| {
            ui.allocate_ui_with_layout(
                Vec2::new(68.0, 36.0),
                Layout::left_to_right(Align::Center).with_main_align(align),
                |ui| {
                    ui.label(
                        RichText::new(fmt_time(t))
                            .font(font.clone())
                            .color(theme::TEXT_2),
                    )
                },
            );
        };
        time(ui, position, Align::Min);
        if !(duration.is_finite() && duration > 0.0) {
            let w = ui.available_width();
            return seek_bar(ui, w, state, pb, actions, picture_shown);
        }
        let length = fmt_time(duration);
        let left = format!("\u{2212}{}", fmt_time(duration - position));
        // As wide as the time left at its widest, so neither counting down
        // nor swapping moves the seek bar.
        let pill = (widest_time(ui, &left, &font) + 20.0).max(68.0);
        let w = ui.available_width() - pill - 14.0;
        let hover = seek_bar(ui, w, state, pb, actions, picture_shown);
        let (text, tip) = if *remaining {
            (left, tr!("player-duration-tip", time = length))
        } else {
            let left = fmt_time(duration - position);
            (length, tr!("player-remaining-tip", time = left))
        };
        if time_pill(ui, &text, &font, pill).tip(&tip).clicked() {
            *remaining = !*remaining;
        }
        hover
    })
    .inner
}

/// How wide `text` gets in `font` with any digits in place of its own.
fn widest_time(ui: &egui::Ui, text: &str, font: &egui::FontId) -> f32 {
    ui.fonts(|f| {
        let digit = ('0'..='9')
            .map(|c| f.glyph_width(font, c))
            .fold(0.0, f32::max);
        text.chars()
            .map(|c| {
                if c.is_ascii_digit() {
                    digit
                } else {
                    f.glyph_width(font, c)
                }
            })
            .sum()
    })
}

/// A time on a pill `width` wide that lights when pointed at, like the
/// title row's.
fn time_pill(ui: &mut egui::Ui, text: &str, font: &egui::FontId, width: f32) -> egui::Response {
    let g = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), theme::TEXT_2);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, g.size().y + 10.0), Sense::click());
    let t = pill_face(ui, &resp, false);
    let fg = theme::TEXT_2.lerp_to_gamma(theme::TEXT, t);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
    resp
}

/// Seconds until the video playing ends at its `speed`; none when it
/// doesn't end, looping or of no known length.
fn seconds_to_end(duration: f64, position: f64, speed: f64, looping: bool) -> Option<f64> {
    (!looping && duration.is_finite() && duration > 0.0)
        .then(|| (duration - position).max(0.0) / speed.max(0.01))
}

/// The time of day, while the video has an end when it ends, and the
/// battery: a pill on its own panel above the control bar's left end.
pub fn clock_panel(ctx: &egui::Context, v: &mut View) {
    let Some(pb) = v.playback else {
        return;
    };
    let now = fp_core::time::unix_now();
    let position = v.state.bar.scrub.unwrap_or_else(|| pb.player.position());
    let text = match seconds_to_end(
        pb.player.duration(),
        position,
        pb.player.speed(),
        v.settings.loop_video || pb.repeats_part(),
    ) {
        Some(left) => tr!(
            "player-clock-end",
            now = crate::platform::clock::time_at(now),
            end = crate::platform::clock::time_at(now + left.round() as i64)
        ),
        None => crate::platform::clock::time_at(now),
    };
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("clock"),
    ));
    let g = painter.layout_no_wrap(text, theme::font(Weight::SemiBold, 16.0), theme::TEXT_2);
    let battery = v.battery.map(|b| {
        let (icon, color) = widgets::battery_icon(b);
        (
            painter.layout_no_wrap(icon.to_string(), theme::icon(20.0), color),
            color,
        )
    });
    const GAP: f32 = 10.0;
    let width = g.size().x + battery.as_ref().map_or(0.0, |(b, _)| GAP + b.size().x);
    let screen = ctx.screen_rect();
    let size = Vec2::new(width + 32.0, CLOCK_HEIGHT);
    let rect = egui::Rect::from_min_size(
        egui::pos2(
            screen.left() + widgets::SHADOW_ROOM.left as f32,
            screen.bottom() - CLOCK_GAP - size.y,
        ),
        size,
    );
    widgets::slab(ctx, rect, size.y / 2.0);
    let left = rect.center().x - width / 2.0;
    let text_w = g.size().x;
    painter.galley(
        egui::pos2(left, rect.center().y - g.size().y / 2.0),
        g,
        theme::TEXT_2,
    );
    if let Some((b, color)) = battery {
        let at = egui::pos2(left + text_w + GAP, rect.center().y - b.size().y / 2.0);
        painter.galley(at, b, color);
    }
}

/// The clock's height in points.
pub const CLOCK_HEIGHT: f32 = 38.0;
/// Points between the clock and the control bar: its panel's bottom edge is
/// the bar's top.
pub const CLOCK_GAP: f32 = 8.0;

/// Browse, Up next, Loop video, Autoplay, speed and sound.
fn browse_and_sound(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    state: &mut super::UiState,
    settings: &crate::settings::Settings,
    actions: &mut Actions,
) {
    if widgets::key(ui, icons::SQUARES_FOUR, 52.0, false)
        .tip(tr!("player-browse"))
        .clicked()
    {
        actions.push(Action::ShowBrowser(true));
    }
    if widgets::key(ui, icons::QUEUE, 52.0, false)
        .tip(tr!("player-up-next"))
        .clicked()
    {
        actions.push(QueueAction::Show);
    }
    if widgets::key(ui, icons::REPEAT_ONCE, 52.0, settings.loop_video)
        .tip(tr!("player-loop-video"))
        .clicked()
    {
        actions.push(PlayerAction::ToggleLoop);
    }
    if widgets::key_nested(
        ui,
        icons::ARROW_CLOCKWISE,
        icons::PLAY,
        52.0,
        settings.autoplay,
    )
    .tip(tr!("player-autoplay"))
    .clicked()
    {
        actions.push(QueueAction::ToggleAutoplay);
    }
    let speed = pb.player.speed();
    if widgets::pill_key(ui, &fmt_speed(speed), (speed - 1.0).abs() > 1e-3)
        .tip(tr!("player-speed"))
        .clicked()
    {
        actions.push(PlayerAction::SetSpeed(next_speed(speed)));
    }
    let vol = pb.player.volume();
    let speaker = if vol <= 0.001 {
        icons::SPEAKER_X
    } else if vol < 0.5 {
        icons::SPEAKER_LOW
    } else {
        icons::SPEAKER_HIGH
    };
    let key = widgets::key(ui, speaker, 52.0, false);
    if key.clicked() {
        if vol <= 0.001 {
            actions.push(PlayerAction::SetVolume(
                state.bar.unmute_volume.take().unwrap_or(1.0),
            ));
        } else {
            state.bar.unmute_volume = Some(vol);
            actions.push(PlayerAction::SetVolume(0.0));
        }
    }
    volume_slider(ui, &key, vol, actions);
}

/// Seconds the volume slider stays after the ray leaves it and the
/// speaker key: time to cross from one to the other.
const VOLUME_LINGER: f64 = 0.4;

/// The volume slider, over the seek bar above the speaker `key`: shown
/// while the key or the slider is pointed at, or the slider is held. The
/// bar isn't redrawn every frame, so where the slider was decides as much
/// as when it was last pointed at.
fn volume_slider(ui: &egui::Ui, key: &egui::Response, vol: f32, actions: &mut Actions) {
    let ctx = ui.ctx();
    let id = key.id.with("volume");
    let (now, pointer, down) = ctx.input(|i| (i.time, i.pointer.hover_pos(), i.pointer.any_down()));
    let (seen, last, holding) = ctx.data(|d| {
        (
            d.get_temp::<f64>(id),
            d.get_temp::<egui::Rect>(id.with("rect")),
            d.get_temp::<bool>(id.with("held")).unwrap_or(false),
        )
    });
    let over = |r: egui::Rect| pointer.is_some_and(|p| r.expand(10.0).contains(p));
    let lingering = seen.is_some_and(|t| now - t <= VOLUME_LINGER);
    if !(key.hovered() || last.is_some_and(over) || (holding && down) || lingering) {
        // Closed: where it was no longer opens it.
        if last.is_some() {
            ctx.data_mut(|d| d.remove::<egui::Rect>(id.with("rect")));
        }
        return;
    }
    let mut held = false;
    let area = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::CENTER_BOTTOM)
        .fixed_pos(key.rect.center_top() - Vec2::new(0.0, 10.0))
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::SURFACE_3)
                .corner_radius(egui::CornerRadius::same(22))
                .inner_margin(egui::Margin::symmetric(14, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let mut v = vol;
                        let r = widgets::slider(ui, &mut v, 0.0..=1.5, 180.0);
                        if r.changed() {
                            actions.push(PlayerAction::SetVolume(v));
                        }
                        held = r.is_pointer_button_down_on();
                        ui.label(
                            RichText::new(format!("{:.0}%", v * 100.0))
                                .font(theme::font(Weight::SemiBold, 15.0))
                                .color(theme::TEXT_2),
                        );
                    });
                });
        });
    let rect = area.response.rect;
    held |= holding && down;
    ctx.data_mut(|d| {
        d.insert_temp(id.with("rect"), rect);
        d.insert_temp(id.with("held"), held);
        if key.hovered() || over(rect) || held {
            d.insert_temp(id, now);
        }
    });
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(VOLUME_LINGER));
}

/// Previous, rewind, play, forward and next, centred on the row.
fn transport(
    ui: &mut egui::Ui,
    row: egui::Rect,
    pb: &crate::playback::Playback,
    settings: &crate::settings::Settings,
    queue: &crate::playback::queue::Queue,
    actions: &mut Actions,
) {
    let (step, loops) = (settings.seek_step, settings.loop_playlist);
    let can_seek = pb.player.can_seek();
    let skip_key = |ui: &mut egui::Ui, secs: f64, tip: &str| {
        let key = ui
            .add_enabled_ui(can_seek, |ui| skip_button(ui, secs))
            .inner;
        let tip = if can_seek {
            tip
        } else {
            tr!("player-no-skipping")
        };
        key.tip(tip).clicked()
    };
    let paused = pb.player.is_paused() || pb.player.state() == PlayerState::Ended;
    let centre_w = 52.0 + 56.0 + 72.0 + 56.0 + 52.0 + 4.0 * 12.0;
    let centre = egui::Rect::from_center_size(row.center(), Vec2::new(centre_w, row.height()));
    let mut mid = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(centre)
            .layout(Layout::left_to_right(Align::Center)),
    );
    mid.spacing_mut().item_spacing.x = 12.0;
    queue_key(&mut mid, queue, -1, loops, actions);
    if skip_key(&mut mid, -step, tr!("player-rewind")) {
        actions.push(PlayerAction::SeekRelative(-step));
    }
    if play_button(&mut mid, paused)
        .tip(if paused {
            tr!("player-play")
        } else {
            tr!("player-pause")
        })
        .clicked()
    {
        actions.push(PlayerAction::TogglePause);
    }
    if skip_key(&mut mid, step, tr!("player-forward")) {
        actions.push(PlayerAction::SeekRelative(step));
    }
    queue_key(&mut mid, queue, 1, loops, actions);
}

/// The previous (`dir` -1) or next video in Up next, as the controller's
/// X and Y, round the list when it `loops`; dimmed when there is none that
/// way.
fn queue_key(
    ui: &mut egui::Ui,
    queue: &crate::playback::queue::Queue,
    dir: i32,
    loops: bool,
    actions: &mut Actions,
) {
    let to = queue.neighbour(dir, loops).and_then(|i| queue.items.get(i));
    let (icon, name) = if dir < 0 {
        (icons::SKIP_BACK, tr!("player-previous"))
    } else {
        (icons::SKIP_FORWARD, tr!("player-next"))
    };
    let tip = match to {
        Some(req) => {
            let title = display_title(&req.shown_title());
            tr!("player-step-to", step = name, title = title)
        }
        None if queue.items.len() < 2 => tr!("player-no-other-videos").into(),
        None if dir < 0 => tr!("player-first-video").into(),
        None => tr!("player-last-video").into(),
    };
    let key = ui
        .add_enabled_ui(to.is_some(), |ui| widgets::key(ui, icon, 52.0, false))
        .inner;
    if key.tip(&tip).clicked() {
        actions.push(QueueAction::Step(dir));
    }
}

/// Close, hide, room, follow (recenter with hands-free navigation),
/// bookmark and adjust.
fn view_keys(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    state: &mut super::UiState,
    settings: &crate::settings::Settings,
    passthrough_available: bool,
    actions: &mut Actions,
) {
    let passthrough = settings.passthrough;
    if widgets::key(ui, icons::X, 52.0, false)
        .tip(tr!("player-close"))
        .clicked()
    {
        actions.push(PlayerAction::Close);
    }
    if widgets::key(ui, icons::EYE_SLASH, 52.0, false)
        .tip(tr!("player-hide"))
        .clicked()
    {
        actions.push(Action::HideControls);
    }
    // Your room shows around a flat video's screen, or through a
    // side-by-side passthrough video's own mask.
    if passthrough_available {
        if pb.format.projection == Projection::Flat {
            if widgets::key(ui, icons::ARMCHAIR, 52.0, passthrough)
                .tip(tr!("player-room"))
                .clicked()
            {
                actions.push(Action::TogglePassthrough);
            }
        } else if let Some(f) = pb.mask_toggled()
            && widgets::key(ui, icons::ARMCHAIR, 52.0, pb.format.alpha_packed)
                .tip(tr!("player-room-mask"))
                .clicked()
        {
            actions.push(AdjustAction::SetFormat(Some(f)));
        }
    }
    // Pointing with the head, the panels stay put, so the way to bring
    // them in front is a recenter. Otherwise only a flat screen follows:
    // around 180°/360° video you look about.
    if settings.head_points() {
        if widgets::key(ui, icons::FRAME_CORNERS, 52.0, false)
            .tip(tr!("action-recenter"))
            .clicked()
        {
            actions.push(Action::Recenter);
        }
    } else if pb.format.projection == Projection::Flat
        && widgets::key(ui, icons::BED, 52.0, settings.follow)
            .tip(tr!("settings-follow"))
            .clicked()
    {
        actions.push(Action::ToggleFollow);
    }
    if widgets::key(ui, icons::BOOKMARK_SIMPLE, 52.0, false)
        .tip(tr!("player-bookmark"))
        .clicked()
    {
        actions.push(PlayerAction::AddBookmark);
    }
    if widgets::key(ui, icons::SLIDERS_HORIZONTAL, 52.0, state.adjust.open)
        .tip(tr!("player-adjust"))
        .clicked()
    {
        state.adjust.open = !state.adjust.open;
    }
}

const SPEEDS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

/// The next speed in [`SPEEDS`], wrapping round.
fn next_speed(speed: f64) -> f64 {
    SPEEDS
        .iter()
        .copied()
        .find(|s| *s > speed + 1e-3)
        .unwrap_or(SPEEDS[0])
}

fn fmt_speed(speed: f64) -> String {
    let s = format!("{speed:.2}");
    format!("{}×", s.trim_end_matches('0').trim_end_matches('.'))
}

/// A small raised pill naming the video's format.
fn format_pill(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let g = ui.painter().layout_no_wrap(
        text.to_string(),
        theme::font(Weight::SemiBold, 14.0),
        theme::TEXT_2,
    );
    let (rect, resp) = ui.allocate_exact_size(g.size() + Vec2::new(20.0, 10.0), Sense::click());
    let t = pill_face(ui, &resp, false);
    let fg = theme::TEXT_2.lerp_to_gamma(theme::TEXT, t);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
    resp
}

/// The raised body of a pill on the title row, lit while the pointer is
/// on it and blue while what it opens is `open`; returns how lit it is.
fn pill_face(ui: &egui::Ui, resp: &egui::Response, open: bool) -> f32 {
    let t = ui
        .ctx()
        .animate_bool_with_time(resp.id, resp.hovered(), 0.12);
    let s = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("open"), open, 0.12);
    let lit = |a: Color32, b: Color32, on: Color32| a.lerp_to_gamma(b, t).lerp_to_gamma(on, s);
    depth::raised(
        ui.painter(),
        resp.rect,
        8.0,
        depth::Raised {
            top: lit(
                Color32::from_rgb(46, 54, 65),
                Color32::from_rgb(62, 72, 86),
                Color32::from_rgb(31, 76, 114),
            ),
            bottom: lit(
                Color32::from_rgb(33, 40, 49),
                Color32::from_rgb(44, 52, 63),
                Color32::from_rgb(21, 52, 82),
            ),
            light: Color32::from_white_alpha(26),
            lift: 0.3,
            glow: None,
        },
    );
    t
}

/// What the tracks pill says: what plays from each of the picker's
/// sections, in their order, each cut short on its own when long.
fn tracks_label(pb: &crate::playback::Playback, language: &str) -> String {
    let choices = Choices::new(pb, language);
    let parts: Vec<String> = choices
        .sections()
        .into_iter()
        .map(|s| format!("{}  {}", s.icon(), pill_value(&choices.playing(s))))
        .collect();
    format!("{}   {}", parts.join("      "), icons::CARET_UP)
}

/// What the pill names of a section, cut short when long: a long video
/// title or subtitle file name would leave no room for the rest.
fn pill_value(value: &str) -> String {
    const MOST: usize = 16;
    if value.chars().count() <= MOST {
        return value.to_string();
    }
    let start: String = value.chars().take(MOST - 1).collect();
    format!("{}…", start.trim_end())
}

/// Whether `pick` is the subtitles showing.
fn showing(pb: &crate::playback::Playback, pick: Pick) -> bool {
    pb.subtitles_showing() == pick
}

/// The pill naming the audio and subtitles in use, which opens the picker
/// above the bar.
fn tracks_pill(ui: &mut egui::Ui, label: &str, open: bool) -> egui::Response {
    // Its parts are cut short each (`pill_value`): this only guards the
    // title beside it.
    let g = widgets::one_line(
        ui.painter(),
        label.to_string(),
        theme::font(Weight::SemiBold, 14.0),
        theme::TEXT,
        640.0,
    );
    let (rect, resp) = ui.allocate_exact_size(g.size() + Vec2::new(24.0, 10.0), Sense::click());
    pill_face(ui, &resp, open);
    let fg = if open {
        theme::ACCENT_HOVER
    } else {
        theme::TEXT
    };
    ui.painter()
        .galley_with_override_text_color(rect.center() - g.size() / 2.0, g, fg);
    resp
}

/// Short summary label and detailed tooltip for a video stream.
/// `hardware_on` is the hardware decoding setting.
pub(crate) fn stream_info_labels(
    v: &fp_media::StreamInfo,
    st: &fp_media::Stats,
    hardware_on: bool,
) -> (String, String) {
    let codec = video_codec(v);
    let hw = if st.hardware { "HW" } else { "SW" };
    let bits = if v.bit_depth > 8 {
        format!(" {}-bit", v.bit_depth)
    } else {
        String::new()
    };
    let badge_text = format!("{hw} · {codec}{bits}");

    let decoder = decoder_text(v, st, hardware_on);
    let chroma = v.chroma();
    let pixel = if v.pixel_format.is_empty() {
        format!("{}-bit {chroma}", v.bit_depth)
    } else {
        format!("{} ({}-bit {chroma})", v.pixel_format, v.bit_depth)
    };
    let (w, h) = v.shown_size();
    let size = if w < v.width {
        tr!("player-size-per-eye", width = w, height = h)
    } else {
        format!("{w}×{h}")
    };
    let fps = format!("{:.2}", v.fps);
    let tooltip = tr!(
        "player-stream-tip",
        decoder = decoder,
        format = format!("{codec} · {pixel}"),
        size = size,
        fps = fps
    );
    (badge_text, tooltip)
}

/// The decoder playing the video and, for software, why not hardware.
fn decoder_text(v: &fp_media::StreamInfo, st: &fp_media::Stats, hardware_on: bool) -> String {
    if st.hardware {
        tr!(
            "player-decoder-hardware",
            decoder = st.video_decoder.as_str()
        )
    } else {
        let why = crate::playback::software_reason(v, hardware_on, st.hardware_error.as_deref());
        tr!(
            "player-decoder-software",
            decoder = st.video_decoder.as_str(),
            why = why
        )
    }
}

/// A small raised pill naming the video stream format and decoder (HW / SW).
fn stream_pill(ui: &mut egui::Ui, text: &str, hardware: bool) -> egui::Response {
    let text_color = if hardware {
        theme::TEXT_2
    } else {
        theme::WARN.gamma_multiply(0.9)
    };
    let g = ui.painter().layout_no_wrap(
        text.to_string(),
        theme::font(Weight::SemiBold, 14.0),
        text_color,
    );
    let (rect, resp) = ui.allocate_exact_size(g.size() + Vec2::new(20.0, 10.0), Sense::hover());
    let t = pill_face(ui, &resp, false);
    let fg = text_color.lerp_to_gamma(theme::TEXT, t);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
    resp
}

/// The big round play / pause button: a glossy accent dome that glows on
/// the bar.
fn play_button(ui: &mut egui::Ui, paused: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(72.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let t = ui
            .ctx()
            .animate_bool_with_time(resp.id, resp.hovered(), 0.12);
        let down = resp.is_pointer_button_down_on();
        let r = 34.0 + t * 2.0 - if down { 2.0 } else { 0.0 };
        let c = rect.center() + Vec2::new(0.0, if down { 0.5 } else { -t });
        let dome = egui::Rect::from_center_size(c, Vec2::splat(r * 2.0));
        let lit = |a: Color32, b: Color32| a.lerp_to_gamma(b, t);
        depth::raised(
            ui.painter(),
            dome,
            r,
            depth::Raised {
                top: lit(
                    Color32::from_rgb(104, 198, 255),
                    Color32::from_rgb(140, 214, 255),
                ),
                bottom: lit(
                    Color32::from_rgb(14, 106, 190),
                    Color32::from_rgb(22, 128, 222),
                ),
                light: Color32::from_white_alpha(150),
                lift: if down { 0.3 } else { 0.9 },
                glow: Some(theme::ACCENT.gamma_multiply(0.45 + 0.25 * t)),
            },
        );
        if paused {
            widgets::play_mark(ui.painter(), c, 28.0, Color32::WHITE);
        } else {
            widgets::pause_mark(ui.painter(), c, 26.0, Color32::WHITE);
        }
    }
    resp
}

/// Seek back or forward by `secs`: a raised key with a circular arrow and
/// the seconds in it.
fn skip_button(ui: &mut egui::Ui, secs: f64) -> egui::Response {
    let icon = if secs < 0.0 {
        icons::ARROW_COUNTER_CLOCKWISE
    } else {
        icons::ARROW_CLOCKWISE
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let (face, fg) = widgets::key_face(ui, &resp, 56.0, false);
        let c = face.center();
        let p = ui.painter();
        p.text(c, egui::Align2::CENTER_CENTER, icon, theme::icon(32.0), fg);
        p.text(
            c + Vec2::new(0.0, 1.0),
            egui::Align2::CENTER_CENTER,
            format!("{}", secs.abs().round() as i64),
            theme::font(Weight::Bold, 10.0),
            fg,
        );
    }
    resp
}

fn seek_bar(
    ui: &mut egui::Ui,
    width: f32,
    state: &mut super::UiState,
    pb: &crate::playback::Playback,
    actions: &mut Actions,
    picture_shown: bool,
) -> Option<SeekHover> {
    let known = pb.player.duration();
    let duration = known.max(0.001);
    // Of no known length, it has nowhere to point at.
    let seeks = pb.player.can_seek() && known > 0.0;
    let sense = if seeks {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 36.0), sense);
    // The held thumbstick is moving along it.
    let by_stick = state.bar.scrub.is_some() && !resp.dragged();
    let active = seeks && (resp.hovered() || resp.dragged() || by_stick);
    let t = ui.ctx().animate_bool_with_time(resp.id, active, 0.12);
    let painter = ui.painter();
    let h = 8.0 + t * 4.0;
    let track = egui::Rect::from_center_size(rect.center(), Vec2::new(rect.width(), h));
    let round = egui::CornerRadius::same((h / 2.0) as u8);
    depth::sunken(painter, track, h / 2.0, widgets::WELL);
    // Haptic heatmap just above the track.
    if let Some(hm) = &pb.heatmap {
        let n = hm.colors.len().max(1) as f32;
        let w = track.width() / n;
        for (i, c) in hm.colors.iter().enumerate() {
            let x = track.left() + i as f32 * w;
            let r = egui::Rect::from_min_max(
                egui::pos2(x, track.top() - 7.0),
                egui::pos2(x + w + 0.5, track.top() - 3.0),
            );
            painter.rect_filled(r, 0.0, Color32::from_rgb(c[0], c[1], c[2]));
        }
    }
    let pos = state.bar.scrub.unwrap_or_else(|| pb.player.position());
    let frac = if known > 0.0 {
        (pos / duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let to_x = |f: f32| track.left() + track.width() * f;
    // Where the pointer settled on the bar, kept while it only trembles
    // there: the time, the preview and a click show and go there. The dot
    // itself stays on the ray. A drag follows the pointer.
    let held_id = resp.id.with("held");
    let held = match resp.hover_pos().filter(|_| seeks && !resp.dragged()) {
        Some(p) => {
            let x = p.x.clamp(track.left(), track.right());
            let held = held_point(ui.data(|d| d.get_temp::<f32>(held_id)), x);
            ui.data_mut(|d| d.insert_temp(held_id, held));
            Some(held)
        }
        None => {
            ui.data_mut(|d| d.remove::<f32>(held_id));
            None
        }
    };
    // Where the pointer would seek to, previewed in a lighter tone.
    if let Some(hx) = held
        && hx > to_x(frac)
    {
        let ahead = egui::Rect::from_min_max(
            egui::pos2(to_x(frac), track.top()),
            egui::pos2(hx, track.bottom()),
        );
        painter.rect_filled(ahead, round, Color32::from_white_alpha(40));
    }
    let done = egui::Rect::from_min_max(track.min, egui::pos2(to_x(frac), track.bottom()));
    widgets::rail_fill(painter, track, done);
    for m in &pb.markers {
        let x = to_x((m.time / duration).clamp(0.0, 1.0) as f32);
        painter.circle_filled(egui::pos2(x, track.center().y), 3.0, theme::WARN);
    }
    // The part that repeats, under the track.
    if let Some((start, end)) = pb.part.range(duration) {
        let x = |t: f64| to_x((t / duration).clamp(0.0, 1.0) as f32);
        let part = egui::Rect::from_min_max(
            egui::pos2(x(start), track.bottom() + 4.0),
            egui::pos2(x(end).max(x(start) + 3.0), track.bottom() + 7.0),
        );
        painter.rect_filled(part, egui::CornerRadius::same(1), theme::ACCENT_HOVER);
    }
    if !seeks {
        if !pb.player.can_seek() {
            resp.tip(tr!("player-no-skipping"));
        }
        return None;
    }
    let knob = egui::pos2(to_x(frac), track.center().y);
    widgets::knob(painter, knob, 8.0 + t * 4.0);

    let to_time = |x: f32| ((x - track.left()) / track.width()).clamp(0.0, 1.0) as f64 * duration;
    let shown = if resp.dragged() {
        resp.interact_pointer_pos().map(|p| p.x)
    } else if by_stick {
        Some(to_x(frac))
    } else {
        held
    };
    let hover = shown.map(|x| {
        let tm = to_time(x);
        let marker = pb.markers.iter().find(|m| {
            ((m.time / duration) as f32 * track.width() - (x - track.left())).abs() < 8.0
        });
        let label = match marker {
            Some(m) => format!("{} · {}", fmt_time(tm), m.name),
            None => fmt_time(tm),
        };
        if !picture_shown {
            // A bubble above the track, on the panel's top layer. A marker's
            // name can be longer than the bar is wide.
            let room = ui.max_rect();
            let g = widgets::one_line(
                ui.painter(),
                label.clone(),
                theme::font(Weight::SemiBold, 15.0),
                theme::BG,
                room.width() - 16.0,
            );
            let size = g.size() + Vec2::new(16.0, 8.0);
            let left = widgets::fit(x - size.x / 2.0, size.x, room.left(), room.right());
            let bubble =
                egui::Rect::from_min_size(egui::pos2(left, track.top() - size.y - 10.0), size);
            let top = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("seek-time"),
            ));
            top.rect_filled(bubble, egui::CornerRadius::same(8), theme::TEXT);
            top.galley(bubble.min + Vec2::new(8.0, 4.0), g, theme::BG);
        }
        SeekHover { time: tm, x, label }
    });
    if resp.dragged()
        && let Some(p) = resp.interact_pointer_pos()
    {
        state.bar.scrub = Some(to_time(p.x));
    }
    // A click seeks to what the bar showed as it was pressed: by the
    // let-go the ray has moved on a little, which along this bar could be
    // minutes.
    let pressed_at = resp.id.with("pressed-at");
    if resp.is_pointer_button_down_on()
        && ui.data(|d| d.get_temp::<f32>(pressed_at)).is_none()
        && let Some(x) = held.or_else(|| ui.input(|i| i.pointer.press_origin()).map(|p| p.x))
    {
        ui.data_mut(|d| d.insert_temp(pressed_at, x));
    }
    if resp.drag_stopped() {
        if let Some(t) = state.bar.scrub.take() {
            actions.push(PlayerAction::Seek(t));
        }
    } else if resp.clicked()
        && let Some(x) = ui
            .data(|d| d.get_temp::<f32>(pressed_at))
            .or(resp.interact_pointer_pos().map(|p| p.x))
    {
        // Snap to a marker when clicking right on it.
        let t = to_time(x);
        let snap = pb
            .markers
            .iter()
            .map(|m| m.time)
            .find(|m| ((m - t) / duration).abs() * (track.width() as f64) < 8.0);
        actions.push(PlayerAction::Seek(snap.unwrap_or(t)));
    }
    if !resp.is_pointer_button_down_on() {
        ui.data_mut(|d| d.remove::<f32>(pressed_at));
    }
    hover
}

/// How far, in points, the pointer may wander along the seek bar and leave
/// what it shows where it settled: a hand held still trembles a few points
/// (a trigger pull tips the ray about 15), a deliberate move goes past it at
/// once.
const SEEK_HOLD: f32 = 12.0;

/// Where the seek bar shows the pointer at `x`, having last shown it at
/// `held`: still there while the pointer stays within [`SEEK_HOLD`] of it.
fn held_point(held: Option<f32>, x: f32) -> f32 {
    held.filter(|h| (h - x).abs() <= SEEK_HOLD).unwrap_or(x)
}

fn tabs() -> [(&'static str, &'static str); 8] {
    [
        (icons::FRAME_CORNERS, tr!("adjust-format")),
        (icons::ARROWS_OUT_CARDINAL, tr!("adjust-position")),
        (icons::CUBE, tr!("adjust-vr")),
        (icons::SUN, tr!("adjust-picture")),
        (icons::SPEAKER_HIGH, tr!("adjust-sound")),
        (icons::EYEGLASSES, tr!("settings-passthrough")),
        (icons::LIST, tr!("adjust-chapters")),
        (icons::VIBRATE, tr!("settings-haptics")),
    ]
}

/// The VR tab in [`tabs`].
const VR_TAB: usize = 2;
/// The Sound tab in [`tabs`].
const SOUND_TAB: usize = 4;
/// The Chapters tab in [`tabs`], the first without adjustments to save.
const CHAPTERS_TAB: usize = 6;
/// The Haptics tab in [`tabs`].
const HAPTICS_TAB: usize = 7;

/// The tabs shown, by their place in [`tabs`]: VR only for a 3D 180°, 360°
/// or fisheye video not shown in 2D, as its depth and eye alignment do
/// nothing for a flat screen and would only pull one picture apart, Sound
/// only for a video that has it, and Haptics only while haptics are on.
fn tabs_shown(format: VideoFormat, in_2d: bool, sound: bool, haptics: bool) -> Vec<usize> {
    let vr = format.stereo.is_stereo() && !in_2d && format.projection != Projection::Flat;
    (0..tabs().len())
        .filter(|&i| match i {
            VR_TAB => vr,
            SOUND_TAB => sound,
            HAPTICS_TAB => haptics,
            _ => true,
        })
        .collect()
}

/// Format, view adjustments, tracks and haptics for the open video.
pub fn adjust_panel(ctx: &egui::Context, v: &mut View) {
    widgets::panel_slab(ctx, 28.0);
    let frame = egui::Frame::new()
        .outer_margin(widgets::SHADOW_ROOM)
        .inner_margin(egui::Margin::same(22));
    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        let Some(pb) = v.playback else {
            return;
        };
        ui.label(
            RichText::new(tr!("player-adjust"))
                .font(theme::font(Weight::Bold, 26.0))
                .color(theme::TEXT),
        );
        ui.add_space(4.0);
        if v.settings.presets.is_empty() {
            v.state.adjust.presets.editing = false;
        }
        presets_row(
            ui,
            v.settings,
            pb,
            &mut v.state.adjust.presets.editing,
            v.actions,
        );
        let all = tabs();
        let shown = tabs_shown(
            pb.format,
            pb.settings.in_2d,
            pb.player.info().audio_streams().next().is_some(),
            v.settings.haptics_enabled,
        );
        if !shown.contains(&v.state.adjust.tab) {
            v.state.adjust.tab = 0;
        }
        let labels: Vec<_> = shown.iter().map(|&i| all[i]).collect();
        // No tab is lit while the presets are listed in place of its page.
        let lit = if v.state.adjust.presets.editing {
            usize::MAX
        } else {
            shown
                .iter()
                .position(|&i| i == v.state.adjust.tab)
                .unwrap_or(0)
        };
        if let Some(i) = widgets::segmented(ui, &labels, lit) {
            v.state.adjust.tab = shown[i];
            v.state.adjust.presets.editing = false;
        }
        ui.add_space(10.0);
        let editing = v.state.adjust.presets.editing;
        // In a cinema its row places you, not the screen's distance and width.
        let in_cinema = v.state.adjust.tab == 1
            && pb
                .cinema_room(v.settings, v.passthrough_available)
                .is_some();
        // The tabs change a copy of the video's adjustments.
        let mut look = pb.settings;
        // Save and reset stay at the bottom while the page scrolls.
        let footer = !editing && v.state.adjust.tab < CHAPTERS_TAB;
        let footer_h = if footer { 64.0 } else { 0.0 };
        let page = ui.available_height() - footer_h;
        egui::ScrollArea::vertical()
            .max_height(page)
            .auto_shrink([false, false])
            .show_list(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                if editing {
                    presets_list(ui, &mut v.settings.presets, v.state);
                    return;
                }
                let mut asked = Actions::default();
                match v.state.adjust.tab {
                    0 => format_tab(ui, pb, &mut look, v.settings, &mut asked),
                    1 => {
                        let flat = pb.format.projection == Projection::Flat;
                        let moved = placement_moved(v.settings, Some(pb));
                        position_tab(
                            ui,
                            &mut look,
                            &v.settings.default_view,
                            flat,
                            moved,
                            in_cinema,
                            &mut asked,
                        );
                        let rooms = pb.rooms_offered(v.settings, v.passthrough_available);
                        ui.add_space(6.0);
                        video_background(ui, &mut look, v.settings, rooms);
                    }
                    VR_TAB => vr_tab(
                        ui,
                        &mut look,
                        Some(&v.settings.default_view),
                        pb.format.can_comfort_focus(),
                    ),
                    3 => {
                        let standard = pb
                            .player
                            .info()
                            .video_stream()
                            .is_some_and(|v| v.transfer == fp_media::info::Transfer::Sdr);
                        picture_tab(ui, &mut look, standard);
                    }
                    SOUND_TAB => {
                        let surround = plays_surround(pb);
                        sound_tab(ui, &mut look, &v.settings.sound, surround);
                    }
                    5 => {
                        // Round a flat video only, and for every one, as the
                        // room is the same.
                        if pb.format.projection == Projection::Flat
                            && v.settings.passthrough
                            && v.passthrough_available
                        {
                            widgets::section_label(ui, tr!("settings-your-room"));
                            widgets::rows(ui, |r| dim_room(r, &mut v.settings.room_dim));
                            ui.add_space(14.0);
                        }
                        widgets::section_label(ui, tr!("settings-passthrough-videos"));
                        ui.label(
                            RichText::new(tr!("adjust-passthrough-desc")).color(theme::TEXT_2),
                        );
                        ui.add_space(6.0);
                        chroma_tab(
                            ui,
                            pb,
                            &mut look,
                            &v.settings.default_view,
                            v.passthrough_available,
                            &mut asked,
                        );
                    }
                    CHAPTERS_TAB => chapters_tab(ui, pb, &mut asked),
                    _ => haptics_tab(ui, pb.script_count, v.settings, v.devices),
                }
                // First, as what else was asked for may save them.
                if look != pb.settings {
                    v.actions.push(AdjustAction::Set(Box::new(look)));
                }
                v.actions.extend(asked);
            });
        if footer {
            let unsaved = pb.settings_dirty || look != pb.settings;
            adjust_footer(ui, pb, unsaved, v.actions);
        }
    });
}

/// The presets, above the tabs since one gives a video everything saved for
/// it; lit while the video has everything of one. New preset saves the
/// video's, and Edit lists them to rename or delete in place of the page.
fn presets_row(
    ui: &mut egui::Ui,
    settings: &crate::settings::Settings,
    pb: &crate::playback::Playback,
    editing: &mut bool,
    actions: &mut Actions,
) {
    let presets = &settings.presets;
    let matching = pb.matching_preset(settings);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        ui.label(RichText::new(tr!("adjust-presets")).color(theme::TEXT_2));
        for (i, preset) in presets.iter().enumerate() {
            if widgets::chip(ui, &preset.name, matching == Some(i)).clicked() {
                actions.push(AdjustAction::ApplyPreset(i));
            }
        }
        if presets.len() < crate::settings::MAX_PRESETS
            && widgets::chip_icon(ui, Some(icons::PLUS), tr!("adjust-preset-new"), false)
                .tip(tr!("adjust-preset-new-tip"))
                .clicked()
        {
            actions.push(AdjustAction::SavePreset);
        }
        if !presets.is_empty()
            && widgets::chip_icon(
                ui,
                Some(icons::PENCIL_SIMPLE),
                tr!("adjust-preset-edit"),
                *editing,
            )
            .clicked()
        {
            *editing = !*editing;
        }
    });
    ui.add_space(8.0);
}

/// The presets to rename or delete, in place of the tab's page while Edit
/// is on; Delete asks again first, as a playlist's does.
fn presets_list(
    ui: &mut egui::Ui,
    presets: &mut Vec<fp_core::view::Preset>,
    state: &mut super::UiState,
) {
    let (mut delete, mut renamed) = (None, false);
    widgets::rows(ui, |r| {
        for (i, preset) in presets.iter_mut().enumerate() {
            let title = preset.name.clone();
            r.row(&title, None, |ui| {
                match &mut state.adjust.presets.renaming {
                    Some((at, typed)) if *at == i => {
                        let name = typed.trim().to_string();
                        let save = ui.add_enabled_ui(!name.is_empty(), |ui| {
                            widgets::button(
                                ui,
                                Some(icons::CHECK),
                                tr!("common-save"),
                                Kind::Primary,
                            )
                        });
                        ui.add(
                            egui::TextEdit::singleline(typed)
                                .margin(egui::Margin::symmetric(12, 9))
                                .font(theme::font(Weight::Regular, 17.0))
                                .desired_width(200.0),
                        );
                        if save.inner.clicked() {
                            preset.name = name;
                            renamed = true;
                        }
                    }
                    _ => {
                        if state.adjust.presets.deleting.button(
                            ui,
                            i,
                            tr!("adjust-preset-delete"),
                            tr!("adjust-preset-delete-confirm"),
                            |ui, label, kind| widgets::button(ui, Some(icons::TRASH), label, kind),
                        ) {
                            delete = Some(i);
                        }
                        if widgets::button(
                            ui,
                            Some(icons::PENCIL_SIMPLE),
                            tr!("adjust-preset-rename"),
                            Kind::Secondary,
                        )
                        .clicked()
                        {
                            state.adjust.presets.renaming = Some((i, preset.name.clone()));
                        }
                    }
                }
            });
        }
    });
    if let Some(i) = delete {
        presets.remove(i);
        state.adjust.presets.renaming = None;
    }
    if renamed {
        state.adjust.presets.renaming = None;
    }
    ui.add_space(6.0);
    if widgets::button(ui, Some(icons::CHECK), tr!("common-done"), Kind::Primary).clicked() {
        state.adjust.presets.editing = false;
        state.adjust.presets.renaming = None;
    }
}

/// Format tab: the format list, the eye order, and a fisheye's lens with
/// the presets (which it can add to).
fn format_tab(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    s: &mut ViewSettings,
    settings: &mut crate::settings::Settings,
    actions: &mut Actions,
) {
    let fisheye_start = settings.fisheye_start;
    let presets = &mut settings.fisheye_presets;
    let user = pb.evidence == fp_core::format::Evidence::User;
    let blu_ray = pb.player.info().video_stream().is_some_and(|v| v.mvc);
    widgets::section_label(ui, tr!("adjust-format"));
    if automatic_row(ui, (!blu_ray).then_some(!user), &pb.detected) {
        actions.push(AdjustAction::SetFormat(None));
    }
    if blu_ray {
        ui.label(RichText::new(tr!("adjust-format-3d-blu-ray")).color(theme::TEXT_2));
    } else if let Some(f) = format_list(ui, &pb.format, pb.record_id.is_some(), fisheye_start) {
        actions.push(AdjustAction::SetFormat(Some(f)));
    }
    // Interlaced is on while deinterlacing; a change reopens the video,
    // which needs it in the library to remember.
    let interlaced = pb
        .player
        .info()
        .video_stream()
        .filter(|v| pb.record_id.is_some() && !blu_ray && !v.mv_hevc && !v.frame_sequential)
        .map(|v| v.deinterlaced);
    let stereo = pb.format.stereo.is_stereo();
    if stereo || interlaced.is_some() {
        widgets::rows(ui, |r| {
            if stereo {
                r.switch(
                    tr!("adjust-in-2d"),
                    Some(tr!("adjust-in-2d-desc")),
                    &mut s.in_2d,
                );
                r.switch(
                    tr!("adjust-swap-eyes"),
                    Some(tr!("adjust-swap-eyes-desc")),
                    &mut s.swap_eyes,
                );
            }
            if let Some(mut on) = interlaced
                && r.switch(
                    tr!("adjust-interlaced"),
                    Some(tr!("adjust-interlaced-desc")),
                    &mut on,
                )
            {
                actions.push(AdjustAction::SetFormat(Some(VideoFormat {
                    interlaced: Some(on),
                    ..pb.format
                })));
            }
        });
    }
    if let Projection::Fisheye { fov } = pb.format.projection {
        ui.add_space(6.0);
        widgets::section_label(ui, tr!("adjust-fisheye-lens"));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            ui.label(RichText::new(tr!("adjust-lens-presets")).color(theme::TEXT_2));
            for &preset in presets.iter() {
                if widgets::chip(ui, &format!("{preset}°"), fov.round() == preset).clicked() {
                    actions.push(AdjustAction::SetFormat(Some(VideoFormat {
                        projection: Projection::fisheye(preset),
                        ..pb.format
                    })));
                }
            }
            let angle = fov.round();
            if !presets.contains(&angle)
                && presets.len() < crate::settings::MAX_FISHEYE_PRESETS
                && widgets::chip_icon(ui, Some(icons::PLUS), &format!("{angle}°"), false)
                    .tip(tr!("adjust-lens-add-preset"))
                    .clicked()
            {
                crate::settings::add_fisheye_preset(presets, angle);
            }
        });
        widgets::rows(ui, |r| {
            let mut f = fov;
            if r.slider(
                tr!("adjust-field-of-view"),
                Some(tr!("adjust-field-of-view-hint")),
                &mut f,
                120.0..=300.0,
                fov,
                "°",
                0,
            ) {
                actions.push(AdjustAction::SetFormat(Some(VideoFormat {
                    projection: Projection::Fisheye { fov: f.round() },
                    ..pb.format
                })));
            }
            r.slider(
                tr!("adjust-edge-stretch"),
                Some(tr!("adjust-edge-stretch-desc")),
                &mut s.lens_k1,
                -0.5..=0.5,
                0.0,
                "",
                2,
            );
            r.slider(
                tr!("adjust-rim-stretch"),
                Some(tr!("adjust-rim-stretch-desc")),
                &mut s.lens_k2,
                -0.5..=0.5,
                0.0,
                "",
                2,
            );
        });
        ui.add_space(6.0);
        widgets::section_label(ui, tr!("adjust-lens-centre"));
        let images: Vec<[&str; 2]> = match pb.format.stereo {
            StereoLayout::Mono => vec![[tr!("lens-across"), tr!("lens-up")]],
            StereoLayout::SideBySide
            | StereoLayout::HalfSideBySide
            | StereoLayout::FrameSequential => vec![
                [tr!("lens-left-across"), tr!("lens-left-up")],
                [tr!("lens-right-across"), tr!("lens-right-up")],
            ],
            StereoLayout::TopBottom | StereoLayout::HalfTopBottom => vec![
                [tr!("lens-top-across"), tr!("lens-top-up")],
                [tr!("lens-bottom-across"), tr!("lens-bottom-up")],
            ],
        };
        widgets::rows(ui, |r| {
            for (i, titles) in images.iter().enumerate() {
                for (j, title) in titles.iter().enumerate() {
                    // Shown in percent of the image.
                    let mut v = s.lens_centre[i][j] * 100.0;
                    if r.slider(title, None, &mut v, -10.0..=10.0, 0.0, "%", 1) {
                        s.lens_centre[i][j] = v / 100.0;
                    }
                }
            }
        });
        ui.label(RichText::new(tr!("adjust-lens-centre-desc")).color(theme::TEXT_3));
    }
}

/// Whether Put back has anything to put back: a panel moved, or a playing
/// flat screen turned or moved from where it starts.
pub(super) fn placement_moved(
    settings: &crate::settings::Settings,
    pb: Option<&crate::playback::Playback>,
) -> bool {
    let d = &settings.default_view;
    settings.panel_offsets != Default::default()
        || pb.is_some_and(|pb| {
            let s = &pb.settings;
            pb.format.projection == Projection::Flat
                && ((s.yaw, s.pitch) != (0.0, 0.0)
                    || (s.screen_height, s.screen_distance) != (d.screen_height, d.screen_distance))
        })
}

/// The row whose Put back sends a flat screen and the panels back where
/// they start ([`Action::ResetPlacement`]).
pub(super) fn placement_row(r: &mut widgets::Rows, desc: &str, moved: bool, actions: &mut Actions) {
    r.row(tr!("adjust-placement"), Some(desc), |ui| {
        let button = ui.add_enabled_ui(moved, |ui| {
            widgets::button(
                ui,
                Some(icons::ARROW_COUNTER_CLOCKWISE),
                tr!("adjust-put-back"),
                Kind::Secondary,
            )
        });
        if button.inner.clicked() {
            actions.push(Action::ResetPlacement);
        }
    });
}

/// Position tab: where the picture is, and for a flat screen its size (in
/// a cinema, `in_cinema`, its row places you). A slider resets to where
/// videos start, `d` (Settings › Video position), a turn to none.
fn position_tab(
    ui: &mut egui::Ui,
    s: &mut ViewSettings,
    d: &ViewSettings,
    flat: bool,
    moved: bool,
    in_cinema: bool,
    actions: &mut Actions,
) {
    widgets::rows(ui, |r| {
        placement_row(r, tr!("adjust-placement-start-desc"), moved, actions);
    });
    widgets::rows(ui, |r| {
        r.slider(
            tr!("adjust-yaw"),
            None,
            &mut s.yaw,
            -180.0..=180.0,
            0.0,
            "°",
            0,
        );
        r.slider(
            tr!("adjust-pitch"),
            None,
            &mut s.pitch,
            -90.0..=90.0,
            0.0,
            "°",
            0,
        );
        // A flat screen stays level, and its size is its width.
        if !flat {
            r.slider(
                tr!("adjust-roll"),
                None,
                &mut s.roll,
                -45.0..=45.0,
                0.0,
                "°",
                0,
            );
            r.slider(
                tr!("adjust-zoom"),
                None,
                &mut s.zoom,
                0.5..=2.5,
                d.zoom,
                "×",
                2,
            );
        }
        // A flat screen of its own is raised instead, and its distance is
        // how near it is; in a cinema, the row places you.
        if !flat {
            r.slider(
                tr!("settings-height"),
                Some(tr!("adjust-height-desc")),
                &mut s.height,
                -1.0..=1.0,
                d.height,
                " m",
                2,
            );
            r.slider(
                tr!("adjust-forward"),
                Some(tr!("adjust-forward-desc")),
                &mut s.forward,
                -1.0..=1.0,
                d.forward,
                " m",
                2,
            );
        } else if !in_cinema {
            r.slider(
                tr!("settings-height"),
                Some(tr!("adjust-screen-height-desc")),
                &mut s.screen_height,
                -SCREEN_HEIGHT_MAX..=SCREEN_HEIGHT_MAX,
                d.screen_height,
                " m",
                2,
            );
        }
    });
    let hint = match (in_cinema, flat) {
        (true, _) => tr!("adjust-position-hint-cinema"),
        (false, true) => tr!("adjust-position-hint-flat"),
        (false, false) => tr!("adjust-position-hint"),
    };
    ui.label(RichText::new(hint).color(theme::TEXT_3));
    if flat && !in_cinema {
        ui.add_space(6.0);
        widgets::section_label(ui, tr!("adjust-screen"));
        widgets::rows(ui, |r| {
            r.slider(
                tr!("adjust-distance"),
                None,
                &mut s.screen_distance,
                1.0..=20.0,
                d.screen_distance,
                " m",
                1,
            );
            r.slider(
                tr!("adjust-width"),
                Some(tr!("settings-screen-width-desc")),
                &mut s.screen_width,
                crate::settings::SCREEN_WIDTH,
                d.screen_width,
                " m",
                1,
            );
            r.slider(
                tr!("adjust-curvature"),
                None,
                &mut s.screen_curvature,
                0.0..=1.0,
                d.screen_curvature,
                "",
                2,
            );
        });
    }
}

/// Comfort focus, depth and eye alignment for a 3D 180°, 360° or fisheye
/// video.
pub(super) fn vr_tab(
    ui: &mut egui::Ui,
    s: &mut ViewSettings,
    global: Option<&ViewSettings>,
    can_focus: bool,
) {
    widgets::rows(ui, |r| {
        if can_focus {
            let desc = tr!("adjust-comfort-focus-desc");
            r.row(tr!("adjust-comfort-focus"), Some(desc), |ui| {
                let mut on = if s.own_focus() {
                    s.comfort_focus
                } else {
                    global.map_or(s.comfort_focus, |g| g.comfort_focus)
                };
                if let Some(g) = global
                    && s.own_focus()
                    && widgets::icon_button(ui, icons::ARROW_COUNTER_CLOCKWISE, 40.0, false)
                        .tip(tr!("adjust-reset"))
                        .clicked()
                {
                    s.focus_own = Some(false);
                    s.comfort_focus = g.comfort_focus;
                }
                let sw = widgets::switch(ui, &mut on);
                if sw.changed() {
                    s.comfort_focus = on;
                    s.focus_own = Some(global.is_some());
                }
            });
        }
        r.slider(
            tr!("adjust-depth"),
            Some(tr!("adjust-depth-desc")),
            &mut s.ipd_offset,
            -5.0..=5.0,
            0.0,
            "°",
            1,
        );
        r.slider(
            tr!("adjust-vertical-align"),
            None,
            &mut s.vertical_align,
            -3.0..=3.0,
            0.0,
            "°",
            1,
        );
        r.slider(
            tr!("adjust-rotation-align"),
            None,
            &mut s.rotation_align,
            -3.0..=3.0,
            0.0,
            "°",
            1,
        );
    });
}

/// The picture sliders; with `tv`, for a standard video in the player, a
/// button that sets Gamma to a TV's.
pub(super) fn picture_tab(ui: &mut egui::Ui, s: &mut ViewSettings, tv: bool) {
    widgets::rows(ui, |r| {
        r.slider(
            tr!("adjust-exposure"),
            None,
            &mut s.exposure,
            // The darkest HDR films need 5 or so to show in a lit room.
            -2.0..=6.0,
            0.0,
            "",
            2,
        );
        r.slider(
            tr!("adjust-brightness"),
            None,
            &mut s.brightness,
            -0.5..=0.5,
            0.0,
            "",
            2,
        );
        r.slider(
            tr!("adjust-contrast"),
            None,
            &mut s.contrast,
            0.5..=1.5,
            1.0,
            "",
            2,
        );
        r.slider(
            tr!("adjust-saturation"),
            None,
            &mut s.saturation,
            0.0..=2.0,
            1.0,
            "",
            2,
        );
        r.slider(
            tr!("adjust-warmth"),
            None,
            &mut s.warmth,
            -1.0..=1.0,
            0.0,
            "",
            2,
        );
        r.slider(
            tr!("adjust-tint"),
            None,
            &mut s.tint,
            -1.0..=1.0,
            0.0,
            "",
            2,
        );
        let gamma = std::cell::Cell::new(s.gamma);
        let mut tv_gamma = |ui: &mut egui::Ui| {
            // Lit at what the slider shows as the same number too.
            let on = (gamma.get() - TV_GAMMA).abs() < 0.005;
            if widgets::chip(ui, tr!("adjust-gamma-tv"), on)
                .tip(tr!("adjust-gamma-tv-tip"))
                .clicked()
            {
                gamma.set(if on { 1.0 } else { TV_GAMMA });
            }
        };
        let beside: Option<&mut dyn FnMut(&mut egui::Ui)> =
            if tv { Some(&mut tv_gamma) } else { None };
        r.row_beside(tr!("adjust-gamma"), None, beside, |ui| {
            let mut value = gamma.get();
            widgets::slider_control(ui, &mut value, 0.5..=2.0, 1.0, "", 2);
            gamma.set(value);
        });
        s.gamma = gamma.get();
        r.slider(
            tr!("adjust-sharpen"),
            None,
            &mut s.sharpen,
            0.0..=1.0,
            0.0,
            "",
            2,
        );
    });
}

/// Whether the sound playing has more channels than stereo, all of them
/// speakers': what the player gets, as a server's conversion may have mixed
/// it down.
fn plays_surround(pb: &crate::playback::Playback) -> bool {
    pb.player.audio_stream().is_some_and(|at| {
        let mut streams = pb.player.info().audio_streams();
        streams.any(|s| s.index == at && s.channels > 2 && !s.ambisonic)
    })
}

/// How this video sounds: `global`'s settings until one is changed here.
fn sound_tab(ui: &mut egui::Ui, view: &mut ViewSettings, global: &SoundSettings, surround: bool) {
    let before = global.of(view);
    let mut s = before;
    widgets::rows(ui, |r| sound_rows(r, &mut s, global.bass, surround));
    if s.clearer_dialogue != before.clearer_dialogue {
        view.clearer_dialogue = Some(s.clearer_dialogue);
    }
    if s.softer_loud_scenes != before.softer_loud_scenes {
        view.softer_loud_scenes = Some(s.softer_loud_scenes);
    }
    if s.virtual_surround != before.virtual_surround {
        view.virtual_surround = Some(s.virtual_surround);
    }
    if s.cinema_speakers != before.cinema_speakers {
        view.cinema_speakers = Some(s.cinema_speakers);
    }
    if s.bass != before.bass {
        view.bass = Some(s.bass);
    }
}

/// The rows on how a video sounds, Bass going back to `bass_default`.
/// Without `surround`, those that change only that say so, greyed out.
pub(super) fn sound_rows(
    r: &mut widgets::Rows,
    s: &mut SoundSettings,
    bass_default: f32,
    surround: bool,
) {
    r.row(
        tr!("settings-clearer-dialogue"),
        Some(tr!("settings-clearer-dialogue-desc")),
        |ui| {
            // Laid out right to left.
            for d in Dialogue::ALL.into_iter().rev() {
                let label = match d {
                    Dialogue::Off => tr!("dialogue-off"),
                    Dialogue::Low => tr!("dialogue-low"),
                    Dialogue::High => tr!("dialogue-high"),
                };
                if widgets::chip(ui, label, s.clearer_dialogue == d).clicked() {
                    s.clearer_dialogue = d;
                }
            }
        },
    );
    r.switch(
        tr!("settings-softer-loud"),
        Some(tr!("settings-softer-loud-desc")),
        &mut s.softer_loud_scenes,
    );
    let desc = |text| {
        Some(if surround {
            text
        } else {
            tr!("adjust-sound-surround-only")
        })
    };
    r.row(
        tr!("settings-virtual-surround"),
        desc(tr!("settings-virtual-surround-desc")),
        |ui| {
            ui.add_enabled_ui(surround, |ui| widgets::switch(ui, &mut s.virtual_surround));
        },
    );
    r.row(
        tr!("settings-cinema-speakers"),
        desc(tr!("settings-cinema-speakers-desc")),
        |ui| {
            ui.add_enabled_ui(surround && s.virtual_surround, |ui| {
                widgets::switch(ui, &mut s.cinema_speakers)
            });
        },
    );
    r.row(
        tr!("settings-bass"),
        desc(tr!("settings-bass-desc")),
        |ui| {
            ui.add_enabled_ui(surround, |ui| {
                widgets::slider_control(ui, &mut s.bass, 0.0..=BASS_MAX, bass_default, "", 2)
            });
        },
    );
}

/// Save and reset, below the page.
fn adjust_footer(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    unsaved: bool,
    actions: &mut Actions,
) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let label = if pb.record_id.is_some() {
            tr!("adjust-save")
        } else {
            tr!("adjust-keep")
        };
        if ui
            .add_enabled_ui(unsaved, |ui| {
                widgets::button(ui, Some(icons::CHECK), label, Kind::Primary)
            })
            .inner
            .clicked()
        {
            actions.push(AdjustAction::Save);
        }
        if widgets::button(
            ui,
            Some(icons::ARROW_COUNTER_CLOCKWISE),
            tr!("adjust-reset"),
            Kind::Secondary,
        )
        .clicked()
        {
            actions.push(AdjustAction::Reset);
        }
    });
}

/// The furthest Edge trim goes, in the video's pixels: past what a line of
/// background round a person takes, fingers and hair go.
const KEY_TRIM_MAX: f32 = 10.0;

/// Chroma key colours offered as one tap.
fn key_colors() -> [(&'static str, [f32; 3]); 3] {
    [
        (tr!("key-green-screen"), [0.0, 1.0, 0.0]),
        (tr!("key-blue-screen"), [0.08, 0.04, 1.0]),
        (tr!("key-magenta"), [1.0, 0.0, 1.0]),
    ]
}

/// Passthrough tab: the video's own packed mask (`_alpha` videos) or a
/// chroma key, so the room shows where the video's background was. The key
/// follows Settings > Passthrough until it is changed here for this video,
/// its colour the one found in the video until one is picked.
fn chroma_tab(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    s: &mut ViewSettings,
    global: &ViewSettings,
    passthrough_available: bool,
    actions: &mut Actions,
) {
    let found = pb.found_colour();
    let format = pb.format;
    widgets::rows(ui, |r| {
        let mut packed = format.alpha_packed;
        let desc = if packed && format.alpha_pack_scale().is_none() {
            tr!("adjust-mask-needs-sbs")
        } else {
            tr!("adjust-mask-desc")
        };
        if r.switch(tr!("adjust-mask"), Some(desc), &mut packed) {
            actions.push(AdjustAction::SetFormat(Some(VideoFormat {
                alpha_packed: packed,
                ..format
            })));
        }
        if format.alpha_pack_scale().is_some()
            && r.switch(
                tr!("adjust-mask-second"),
                Some(tr!("adjust-mask-second-desc")),
                &mut s.mask_second,
            )
        {
            actions.push(AdjustAction::SaveKey { picked: false });
        }
        let mut own = s.own_key();
        if r.switch(
            tr!("adjust-own-key"),
            Some(if own {
                tr!("adjust-own-key-on")
            } else {
                tr!("adjust-own-key-off")
            }),
            &mut own,
        ) {
            if own {
                s.set_key(&ViewSettings {
                    key_color: found.unwrap_or(global.key_color),
                    ..*global
                });
            }
            s.key_own = Some(own);
            actions.push(AdjustAction::SaveKey { picked: false });
        }
    });
    let mut shown = s.with_global_key(global);
    if let Some(c) = found {
        shown.key_color = c;
    }
    let colour = shown.key_color;
    let masked = format.alpha_pack_scale().is_some();
    if chroma_controls(
        ui,
        &mut shown,
        passthrough_available,
        found.is_some(),
        masked,
    ) {
        s.set_key(&shown);
        s.key_own = Some(true);
        actions.push(AdjustAction::SaveKey {
            picked: shown.key_color != colour,
        });
    }
}

/// "Remove the background" and its colour and fine-tune controls, for one
/// video or the global default; `found` when its colour is the one found
/// in the video, `masked` when a video's own mask may be cutting it out, which
/// Edge trim is for too. True when anything changed.
pub(super) fn chroma_controls(
    ui: &mut egui::Ui,
    s: &mut ViewSettings,
    passthrough_available: bool,
    found: bool,
    masked: bool,
) -> bool {
    let before = s.key();
    let d = ViewSettings::default();
    widgets::rows(ui, |r| {
        r.switch(
            tr!("adjust-chroma"),
            Some(if passthrough_available {
                tr!("adjust-chroma-desc")
            } else {
                tr!("adjust-chroma-desc-dark")
            }),
            &mut s.chroma_key,
        );
    });
    if s.chroma_key {
        premium::label(ui, tr!("adjust-chroma-colour-heading"));
        colour_picker(
            ui,
            &key_colors(),
            &mut s.key_color,
            d.key_color,
            found.then_some(tr!("adjust-chroma-found")),
        );
    }
    if s.chroma_key || masked {
        premium::label(ui, tr!("adjust-fine-tune"));
        widgets::rows(ui, |r| {
            if s.chroma_key {
                r.slider(
                    tr!("adjust-similarity"),
                    Some(tr!("adjust-similarity-desc")),
                    &mut s.key_similarity,
                    0.0..=1.0,
                    d.key_similarity,
                    "",
                    2,
                );
                r.slider(
                    tr!("adjust-edge-softness"),
                    None,
                    &mut s.key_smoothness,
                    0.0..=0.5,
                    d.key_smoothness,
                    "",
                    2,
                );
                r.slider(
                    tr!("adjust-spill"),
                    Some(tr!("adjust-spill-desc")),
                    &mut s.key_spill,
                    0.0..=1.0,
                    d.key_spill,
                    "",
                    2,
                );
            }
            r.slider(
                tr!("adjust-edge-trim"),
                Some(tr!("adjust-edge-trim-desc")),
                &mut s.key_trim,
                0.0..=KEY_TRIM_MAX,
                d.key_trim,
                " px",
                1,
            );
        });
    }
    s.key() != before
}

/// Background colours offered as one tap.
fn backgrounds() -> [(&'static str, [f32; 3]); 4] {
    [
        (tr!("background-black"), [0.0, 0.0, 0.0]),
        (tr!("background-dark-grey"), fp_core::view::BACKGROUND),
        (tr!("background-grey"), [0.25, 0.25, 0.25]),
        (tr!("background-navy"), [0.04, 0.06, 0.16]),
    ]
}

/// The background chips: the rooms built into this player, and for a
/// single video, following Settings › Video position.
fn environment_picker(
    ui: &mut egui::Ui,
    selected: BackgroundEnvironment,
    per_video: bool,
) -> Option<BackgroundEnvironment> {
    use BackgroundEnvironment::*;
    let choices = [
        (UseGlobal, tr!("background-use-global"), per_video),
        (Aurora, tr!("background-aurora"), true),
        (Colour, tr!("background-colour"), true),
        (
            Classic,
            tr!("background-classic"),
            CinemaRoom::Classic.is_available(),
        ),
        (
            Luxe,
            tr!("background-luxe"),
            CinemaRoom::Luxe.is_available(),
        ),
        (Den, tr!("background-den"), CinemaRoom::Den.is_available()),
        (
            Park,
            tr!("background-park"),
            CinemaRoom::Park.is_available(),
        ),
    ];
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        for (environment, label, offered) in choices {
            if offered && widgets::chip(ui, label, selected == environment).clicked() {
                picked = Some(environment);
            }
        }
    });
    picked
}

/// The background videos start with: the aurora, a colour, or a cinema room
/// when this build has one.
pub(super) fn global_background(ui: &mut egui::Ui, settings: &mut crate::settings::Settings) {
    if let Some(environment) = environment_picker(ui, settings.environment(), false) {
        settings.set_environment(environment);
    }
    if settings.environment() == BackgroundEnvironment::Aurora {
        ui.label(RichText::new(tr!("background-aurora-desc")).color(theme::TEXT_3));
        ui.add_space(6.0);
        screen_glow(ui, &mut settings.screen_glow);
        // A colour is still round the videos that aren't flat.
        ui.add_space(6.0);
        background_controls(
            ui,
            &mut settings.default_view.background,
            tr!("settings-background-others-desc"),
        );
    } else if let Some(room) = crate::playback::room_for(settings.environment()) {
        ui.label(RichText::new(tr!("background-room-desc")).color(theme::TEXT_3));
        let seat = Seat {
            row: settings.cinema_row(),
            row_default: crate::settings::DEFAULT_CINEMA_ROW,
            curvature: settings.cinema_curvature(),
            curvature_default: 0.0,
            size: settings.screen_size(),
            distance: settings.seat_distance(),
            distance_default: None,
        };
        let pick = seat_sliders(ui, room, seat);
        if let Some(row) = pick.row {
            settings.set_cinema_row(row);
        }
        if let Some(curvature) = pick.curvature {
            settings.set_cinema_curvature(curvature);
        }
        if let Some(size) = pick.size {
            settings.set_screen_size(size);
        }
        if let Some(metres) = pick.distance {
            settings.set_seat_distance(metres);
        }
        // The colour is still round the menus and the videos that aren't flat.
        ui.add_space(6.0);
        background_controls(
            ui,
            &mut settings.default_view.background,
            tr!("settings-background-menus-desc"),
        );
    } else {
        background_controls(
            ui,
            &mut settings.default_view.background,
            tr!("settings-background-desc"),
        );
        ui.add_space(6.0);
        screen_glow(ui, &mut settings.screen_glow);
    }
}

/// The glow round a flat screen on a colour background for every video that
/// follows Settings › Video position.
fn screen_glow(ui: &mut egui::Ui, glow: &mut crate::settings::ScreenGlow) {
    let mut view = ViewSettings::default();
    let d = crate::settings::ScreenGlow::default();
    glow_rows(ui, &mut view, glow, &d, false);
    *glow = crate::settings::ScreenGlow {
        on: view.screen_glow.unwrap_or(glow.on),
        brightness: view.glow_brightness.unwrap_or(glow.brightness),
        spread: view.glow_spread.unwrap_or(glow.spread),
    };
}

/// Screen glow's switch and, while it is on, its brightness and spread in
/// percent of their most: `view`'s own values, else `shown`'s, which the
/// sliders reset to `defaults`. With `own`, a button beside the switch puts
/// the video back on Settings' glow.
fn glow_rows(
    ui: &mut egui::Ui,
    view: &mut ViewSettings,
    shown: &crate::settings::ScreenGlow,
    defaults: &crate::settings::ScreenGlow,
    own: bool,
) {
    let mut on = view.screen_glow.unwrap_or(shown.on);
    widgets::rows(ui, |r| {
        r.row(
            tr!("settings-screen-glow"),
            Some(tr!("settings-screen-glow-desc")),
            |ui| {
                let set = view.screen_glow.is_some()
                    || view.glow_brightness.is_some()
                    || view.glow_spread.is_some();
                if own
                    && set
                    && widgets::icon_button(ui, icons::ARROW_COUNTER_CLOCKWISE, 40.0, false)
                        .tip(tr!("adjust-reset"))
                        .clicked()
                {
                    (view.screen_glow, view.glow_brightness, view.glow_spread) = (None, None, None);
                    on = shown.on;
                }
                if widgets::switch(ui, &mut on).changed() {
                    view.screen_glow = Some(on);
                }
            },
        );
        if on {
            for (title, value, current, default) in [
                (
                    tr!("settings-glow-brightness"),
                    &mut view.glow_brightness,
                    shown.brightness,
                    defaults.brightness,
                ),
                (
                    tr!("settings-glow-spread"),
                    &mut view.glow_spread,
                    shown.spread,
                    defaults.spread,
                ),
            ] {
                let mut percent = value.unwrap_or(current) * 100.0;
                if r.slider(
                    title,
                    None,
                    &mut percent,
                    10.0..=100.0,
                    default * 100.0,
                    "%",
                    0,
                ) {
                    *value = Some(percent / 100.0);
                }
            }
        }
    });
}

/// How much darker your room gets round a flat video while it plays.
pub(super) fn dim_room(r: &mut widgets::Rows, dim: &mut f32) {
    let mut percent = *dim * 100.0;
    if r.slider(
        tr!("settings-dim-room"),
        Some(tr!("settings-dim-room-desc")),
        &mut percent,
        0.0..=100.0,
        0.0,
        "%",
        0,
    ) {
        *dim = percent / 100.0;
    }
}

/// How much of the aurora's or a cinema's light stays on while a video
/// plays, and how long it takes to go down, for every video in either.
pub(super) fn house_lights(ui: &mut egui::Ui, lights: &mut crate::settings::HouseLights) {
    use crate::settings::{DEFAULT_HOUSE_LIGHTS_DIM_SECS, HOUSE_LIGHTS_DIM_SECS};
    let mut percent = lights.playing * 100.0;
    widgets::rows(ui, |r| {
        if r.slider(
            tr!("settings-lights-playing"),
            Some(tr!("settings-lights-playing-desc")),
            &mut percent,
            0.0..=100.0,
            100.0,
            "%",
            0,
        ) {
            lights.playing = percent / 100.0;
        }
        r.slider(
            tr!("settings-dimming-time"),
            Some(tr!("settings-dimming-time-desc")),
            &mut lights.dim_secs,
            HOUSE_LIGHTS_DIM_SECS,
            DEFAULT_HOUSE_LIGHTS_DIM_SECS,
            " s",
            1,
        );
    });
}

/// Where a cinema seats you: its row and how much its screen curves, and in
/// a room whose screen comes in sizes the size, now and when reset.
struct Seat {
    row: u8,
    row_default: u8,
    curvature: f32,
    curvature_default: f32,
    size: u8,
    /// Metres from the screen, `None` where the room has you.
    distance: Option<f32>,
    distance_default: Option<f32>,
}

/// What was changed of a [`Seat`].
#[derive(Default)]
struct SeatPick {
    row: Option<u8>,
    curvature: Option<f32>,
    size: Option<u8>,
    distance: Option<f32>,
}

/// A screen size's name: Small, Medium or Large of three.
pub(crate) fn screen_size_name(size: u8, sizes: u8) -> &'static str {
    match (size, sizes) {
        (1, _) => tr!("screen-size-small"),
        (s, n) if s >= n => tr!("screen-size-large"),
        _ => tr!("screen-size-medium"),
    }
}

/// The row of `room` to sit in or how far from its screen, how large that is
/// and how much it curves: what the room offers of those.
fn seat_sliders(ui: &mut egui::Ui, room: CinemaRoom, seat: Seat) -> SeatPick {
    let rows = room.rows();
    let sizes = room.sizes();
    let mut row = f32::from(seat.row.clamp(1, rows));
    let mut curvature = seat.curvature;
    let desc = tr!("adjust-row-desc", rows = rows);
    let mut pick = SeatPick::default();
    let mut distance = room.distance(seat.distance);
    // A room with one seat, a flat screen and one screen size has nothing
    // to pick.
    if rows < 2 && !room.curves() && sizes < 2 && room.distances().is_none() {
        return pick;
    }
    widgets::rows(ui, |r| {
        if sizes > 1 {
            r.row(
                tr!("adjust-screen-size"),
                Some(tr!("adjust-screen-size-desc")),
                |ui| {
                    // Laid out from the right: the largest first.
                    let now = seat.size.clamp(1, sizes);
                    for size in (1..=sizes).rev() {
                        let name = screen_size_name(size, sizes);
                        if widgets::chip(ui, name, size == now).clicked() {
                            pick.size = Some(size);
                        }
                    }
                },
            );
        }
        if rows > 1
            && r.slider(
                tr!("adjust-row"),
                Some(&desc),
                &mut row,
                1.0..=f32::from(rows),
                f32::from(seat.row_default.clamp(1, rows)),
                "",
                0,
            )
        {
            pick.row = Some(row.round() as u8);
        }
        if let Some(all) = room.distances()
            && r.slider(
                tr!("adjust-distance"),
                Some(tr!("adjust-seat-distance-desc")),
                &mut distance,
                all,
                room.distance(seat.distance_default),
                " m",
                0,
            )
        {
            pick.distance = Some(distance.round());
        }
        if room.curves()
            && r.slider(
                tr!("adjust-curvature"),
                Some(tr!("adjust-cinema-curvature-desc")),
                &mut curvature,
                0.0..=1.0,
                seat.curvature_default,
                "",
                2,
            )
        {
            pick.curvature = Some(curvature);
        }
    });
    pick
}

/// A video's background: with `rooms`, a cinema room can be chosen too.
fn video_background(
    ui: &mut egui::Ui,
    view: &mut ViewSettings,
    settings: &crate::settings::Settings,
    rooms: bool,
) {
    use BackgroundEnvironment::*;
    widgets::section_label(ui, tr!("settings-background"));
    if rooms && let Some(environment) = environment_picker(ui, view.environment, true) {
        // Its own colour starts from the one it was following.
        if environment == Colour && view.environment == UseGlobal {
            view.background = settings.default_view.background;
        }
        view.environment = environment;
    }
    let environment = match view.environment {
        UseGlobal => settings.environment(),
        own => own,
    };
    if environment == Aurora && rooms {
        return;
    }
    if let Some(room) = crate::playback::room_for(environment).filter(|_| rooms) {
        let seat = Seat {
            row: view.cinema_row.unwrap_or_else(|| settings.cinema_row()),
            row_default: settings.cinema_row(),
            curvature: view
                .cinema_curvature
                .unwrap_or_else(|| settings.cinema_curvature()),
            curvature_default: settings.cinema_curvature(),
            size: view.screen_size.unwrap_or_else(|| settings.screen_size()),
            distance: view.seat_distance.or_else(|| settings.seat_distance()),
            distance_default: settings.seat_distance(),
        };
        let pick = seat_sliders(ui, room, seat);
        view.cinema_row = pick.row.or(view.cinema_row);
        view.cinema_curvature = pick.curvature.or(view.cinema_curvature);
        view.screen_size = pick.size.or(view.screen_size);
        view.seat_distance = pick.distance.or(view.seat_distance);
        return;
    }
    // While it follows the global colour that one shows, and changing it
    // gives the video its own.
    let following = view.environment == UseGlobal;
    let mut colour = if following {
        settings.default_view.background
    } else {
        view.background
    };
    let before = colour;
    background_controls(ui, &mut colour, tr!("settings-background-desc"));
    if colour != before {
        view.background = colour;
        if following {
            view.environment = Colour;
        }
    }
    ui.add_space(6.0);
    glow_rows(ui, view, &settings.screen_glow, &settings.screen_glow, true);
}

fn background_controls(ui: &mut egui::Ui, c: &mut [f32; 3], desc: &str) {
    ui.label(
        RichText::new(desc)
            .font(theme::font(Weight::Regular, 15.0))
            .color(theme::TEXT_3),
    );
    colour_picker(ui, &backgrounds(), c, fp_core::view::BACKGROUND, None);
}

/// A colour, sRGB 0..1: `choices` as one-tap swatches, then a preview with
/// `desc` beside it and red, green and blue sliders that reset to `default`.
fn colour_picker(
    ui: &mut egui::Ui,
    choices: &[(&str, [f32; 3])],
    c: &mut [f32; 3],
    default: [f32; 3],
    desc: Option<&str>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        for &(label, choice) in choices {
            let on = c.iter().zip(choice).all(|(a, b)| (a - b).abs() < 0.02);
            if premium::swatch(ui, label, choice, on).clicked() {
                *c = choice;
            }
        }
    });
    widgets::rows(ui, |r| {
        r.row(tr!("adjust-chroma-colour"), desc, |ui| {
            colour_sample(ui, *c, Vec2::new(64.0, 32.0));
        });
        for (i, label) in [tr!("adjust-red"), tr!("adjust-green"), tr!("adjust-blue")]
            .into_iter()
            .enumerate()
        {
            r.slider(label, None, &mut c[i], 0.0..=1.0, default[i], "", 2);
        }
    });
}

/// The row that marks a part of the video to repeat.
fn loop_part_row(r: &mut widgets::Rows, pb: &crate::playback::Playback, actions: &mut Actions) {
    let part = pb.part.range(pb.player.duration());
    let desc = match part {
        Some((start, end)) => tr!(
            "adjust-loop-part-range",
            start = fmt_time(start),
            end = fmt_time(end)
        ),
        None => tr!("adjust-loop-part-desc").to_string(),
    };
    r.row(tr!("adjust-loop-part"), Some(&desc), |ui| {
        // Laid out right to left.
        for (label, mark) in [
            (tr!("adjust-loop-part-end"), PartMark::End),
            (tr!("adjust-loop-part-start"), PartMark::Start),
        ] {
            if widgets::button_sized(ui, None, label, Kind::Secondary, 44.0).clicked() {
                actions.push(PlayerAction::LoopPart(mark));
            }
        }
        if part.is_some()
            && widgets::icon_button(ui, icons::X, 40.0, false)
                .tip(tr!("adjust-loop-part-stop"))
                .clicked()
        {
            actions.push(PlayerAction::LoopPart(PartMark::Clear));
        }
    });
}

/// The row that goes through the video a frame at a time.
fn frames_row(r: &mut widgets::Rows, actions: &mut Actions) {
    r.row(
        tr!("action-frames"),
        Some(tr!("adjust-frames-desc")),
        |ui| {
            // Laid out right to left.
            for (icon, tip, forward) in [
                (icons::CARET_RIGHT, tr!("action-frame-forward"), true),
                (icons::CARET_LEFT, tr!("action-frame-back"), false),
            ] {
                if widgets::icon_button(ui, icon, 44.0, false)
                    .tip(tip)
                    .clicked()
                {
                    actions.push(PlayerAction::StepFrame(forward));
                }
            }
        },
    );
}

/// Chapters tab: single frames, a part of the video to repeat, its chapters
/// and bookmarks to go to, and how playback is going.
fn chapters_tab(ui: &mut egui::Ui, pb: &crate::playback::Playback, actions: &mut Actions) {
    if pb.player.can_seek() {
        widgets::rows(ui, |r| {
            frames_row(r, actions);
            loop_part_row(r, pb, actions);
        });
        ui.add_space(6.0);
    }
    if pb.markers.is_empty() {
        ui.label(RichText::new(tr!("adjust-no-chapters")).color(theme::TEXT_2));
    } else {
        widgets::section_label(ui, tr!("adjust-chapters-heading"));
        widgets::rows(ui, |r| {
            for (i, m) in pb.markers.iter().enumerate() {
                r.row(&m.name, Some(fmt_time(m.time).as_str()), |ui| {
                    // Laid out right to left: Go stays where it was.
                    if widgets::icon_button(ui, icons::PLAY, 40.0, false)
                        .tip(tr!("adjust-chapter-go"))
                        .clicked()
                    {
                        actions.push(PlayerAction::Seek(m.time));
                    }
                    if m.bookmark.is_some()
                        && widgets::icon_button(ui, icons::TRASH, 40.0, false)
                            .tip(tr!("adjust-bookmark-remove"))
                            .clicked()
                    {
                        actions.push(PlayerAction::RemoveBookmark(i));
                    }
                });
            }
        });
    }
    let st = pb.player.stats();
    ui.label(
        RichText::new({
            let decoder = if st.hardware {
                tr!("adjust-stats-hardware", decoder = st.video_decoder.as_str())
            } else {
                st.video_decoder.clone()
            };
            let frames = st.frames_shown + st.frames_dropped;
            tr!(
                "adjust-stats",
                decoder = decoder,
                dropped = st.frames_dropped,
                frames = frames,
                stalls = st.stalls,
                audio = st.audio_decoder.as_str(),
                sink = st.audio_sink.as_str()
            )
        })
        .font(theme::font(Weight::Regular, 14.0))
        .color(theme::TEXT_3),
    );
}

const TRACK_ROW: f32 = 56.0;
const TRACK_PAD: f32 = 20.0;
const LIST_GAP: f32 = 10.0;
/// A list's header: its name, and its Timing button.
const LIST_HEAD: f32 = 32.0;
/// Rows of a list that its timing, shown in its place, needs: one more
/// when its step keys take two rows.
const TIMING_ROWS: usize = 3;
/// Between a list's edge and its timing: the card's margin and the
/// timing's own.
const TIMING_INSET: f32 = 4.0 + 14.0;
const STEP_GAP: f32 = 8.0;
/// Room each side of a step key's label.
const STEP_TEXT_PAD: f32 = 8.0;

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
pub(super) const VIEW_WIDTH: f32 = 2.0 * COLUMN_WIDTH + 3.0 * TRACK_PAD;

/// The picker's sections, in the order the tracks pill names them and the
/// picker shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Quality,
    Video,
    Audio,
    Subtitles,
}

impl Section {
    fn icon(self) -> &'static str {
        match self {
            Section::Quality => icons::GAUGE,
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
    /// can transcode the video, Video with more than one video track, Audio
    /// when it has sound (whose timing can move), and Subtitles always (they
    /// can be found for any video).
    fn sections(&self) -> Vec<Section> {
        let audio = !self.audio.is_empty() || self.server_audio().next().is_some();
        [
            (Section::Quality, !self.pb.targets.is_empty()),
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
            super::subtitle_search::SubtitleSearchAction::Open,
        ));
    }
    if pb.active_managed_subtitle().is_some()
        && widgets::button(ui, None, tr!("subtitle-remove"), Kind::Ghost).clicked()
    {
        actions.push(Action::SubtitleSearch(
            super::subtitle_search::SubtitleSearchAction::Remove,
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
pub(super) fn picker_area(ctx: &egui::Context, width: f32) -> egui::Rect {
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

/// Whether the video playing shows its subtitles otherwise than Settings ›
/// Sound and subtitles would.
fn subtitle_style_moved(s: &ViewSettings, global: &ViewSettings) -> bool {
    (s.subtitle_size, s.subtitle_height, s.subtitle_distance)
        != (
            global.subtitle_size,
            global.subtitle_height,
            global.subtitle_distance,
        )
        || s.subtitle_colour
            .is_some_and(|c| c != global.subtitle_colour.unwrap_or(SUBTITLE_COLOUR))
}

/// Rows the subtitles' style needs in place of their list.
const STYLE_ROWS: usize = 6;

/// The subtitles' size, height, depth and colour for the video playing, `s`,
/// in place of their list: kept with it by Save for this video, as its other
/// adjustments are. Each goes back to Settings' value (`global`'s) with its
/// reset.
fn style_view(ui: &mut egui::Ui, s: &mut ViewSettings, global: &ViewSettings) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(14, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            widgets::column_slider(
                ui,
                tr!("settings-subtitle-size"),
                &mut s.subtitle_size,
                0.5..=2.0,
                global.subtitle_size,
                "×",
                2,
            );
            widgets::column_slider(
                ui,
                tr!("settings-subtitle-height"),
                &mut s.subtitle_height,
                -40.0..=40.0,
                global.subtitle_height,
                "°",
                0,
            );
            widgets::column_slider(
                ui,
                tr!("settings-subtitle-depth"),
                &mut s.subtitle_distance,
                0.8..=10.0,
                global.subtitle_distance,
                " m",
                1,
            );
            let follow = global.subtitle_colour.unwrap_or(SUBTITLE_COLOUR);
            let shown = s.subtitle_colour.unwrap_or(follow);
            let mut c = shown;
            subtitle_colour_choice(ui, &mut c, follow, true);
            // Picked the same as Settings', it follows Settings again.
            if c != shown {
                s.subtitle_colour = (c != follow).then_some(c);
            }
        });
}

/// The colours offered for text subtitles, one press each.
fn subtitle_colours() -> [(&'static str, [f32; 3]); 4] {
    [
        (tr!("colour-white"), SUBTITLE_COLOUR),
        (tr!("colour-yellow"), [1.0, 1.0, 0.0]),
        (tr!("colour-green"), [0.0, 1.0, 0.0]),
        (tr!("colour-cyan"), [0.0, 1.0, 1.0]),
    ]
}

/// Text subtitles' colour `c`: the offered colours, then red, green and
/// blue sliders that reset to `default`, stacked for a narrow column or as
/// rows; styled and picture subtitles keep their own, as its note says.
pub(super) fn subtitle_colour_choice(
    ui: &mut egui::Ui,
    c: &mut [f32; 3],
    default: [f32; 3],
    narrow: bool,
) {
    if !narrow {
        colour_picker(
            ui,
            &subtitle_colours(),
            c,
            default,
            Some(tr!("subtitle-colour-desc")),
        );
        return;
    }
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr!("adjust-chroma-colour"))
                .font(theme::font(Weight::Medium, 16.0))
                .color(theme::TEXT),
        );
        // Room is short beside Size, Height and Depth: what the colour
        // applies to is in a tip.
        ui.label(
            RichText::new(icons::INFO)
                .font(theme::icon(18.0))
                .color(theme::TEXT_3),
        )
        .tip(tr!("subtitle-colour-desc"));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            colour_sample(ui, *c, Vec2::new(40.0, 22.0));
        });
    });
    // One row of dots spread across the column, each named in a tip.
    const DOT: f32 = 44.0;
    let colours = subtitle_colours();
    ui.horizontal(|ui| {
        let n = colours.len() as f32;
        ui.spacing_mut().item_spacing.x = ((ui.available_width() - n * DOT) / (n - 1.0)).max(4.0);
        for (label, choice) in colours {
            let on = c.iter().zip(choice).all(|(a, b)| (a - b).abs() < 0.02);
            if premium::colour_dot(ui, choice, on, DOT)
                .tip(label)
                .clicked()
            {
                *c = choice;
            }
        }
    });
    ui.add_space(4.0);
    for (i, label) in [tr!("adjust-red"), tr!("adjust-green"), tr!("adjust-blue")]
        .into_iter()
        .enumerate()
    {
        widgets::column_slider(ui, label, &mut c[i], 0.0..=1.0, default[i], "", 2);
    }
}

/// A patch of colour `c`, edged: a dark colour would vanish into the card
/// without one.
fn colour_sample(ui: &mut egui::Ui, c: [f32; 3], size: Vec2) {
    let [cr, cg, cb] = c.map(|x| (x.clamp(0.0, 1.0) * 255.0) as u8);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    let radius = egui::CornerRadius::same(8);
    p.rect_filled(rect, radius, Color32::from_rgb(cr, cg, cb));
    p.rect_stroke(
        rect,
        radius,
        (1.0, Color32::from_white_alpha(60)),
        egui::StrokeKind::Inside,
    );
}

/// The Timing button over a list: how far its track is moved, or why it
/// can't be. Returns whether it was pressed.
fn timing_button(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    kind: TrackKind,
    open: Option<TrackKind>,
    compact: bool,
) -> bool {
    let why = match (pb.timing(kind), kind) {
        (Timing::Kept(_) | Timing::Download, _) => None,
        (Timing::InPicture, _) => Some(tr!("tracks-timing-in-picture")),
        (Timing::Nothing, TrackKind::Audio) => Some(tr!("tracks-no-audio")),
        (Timing::Nothing, TrackKind::Subtitles) => Some(tr!("tracks-timing-off")),
    };
    let delay = pb.delay_ms(kind);
    let label = match (delay, compact) {
        (0, true) => String::new(),
        (0, false) => tr!("tracks-timing").to_string(),
        _ => timing_text(delay),
    };
    let resp = ui
        .add_enabled_ui(why.is_none(), |ui| {
            pill(ui, icons::CLOCK, &label, delay != 0, open == Some(kind))
        })
        .inner;
    match why {
        Some(why) => {
            resp.tip(why);
            false
        }
        None if label.is_empty() => resp.tip(tr!("tracks-timing")).clicked(),
        None => resp.clicked(),
    }
}

/// A button over one of the picker's lists, lit while what it opens shows
/// or its track is `moved` from where it starts.
fn pill(ui: &mut egui::Ui, icon: &str, label: &str, moved: bool, open: bool) -> egui::Response {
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

/// The small and large step for `kind`, in milliseconds: sound out of step
/// with lips shows sooner than subtitles out of step.
fn timing_steps(kind: TrackKind) -> (i32, i32) {
    match kind {
        TrackKind::Audio => (50, 500),
        TrackKind::Subtitles => (100, 1000),
    }
}

/// Whether `kind`'s four step keys don't fit their labels in one row of a
/// list `width` wide, so they take two.
fn steps_stacked(ctx: &egui::Context, kind: TrackKind, width: f32) -> bool {
    let (small, large) = timing_steps(kind);
    let widest = [-large, -small, small, large]
        .into_iter()
        .map(|step| {
            ctx.fonts(|f| {
                f.layout_no_wrap(step_text(step), step_font(), Color32::WHITE)
                    .size()
                    .x
            })
        })
        .fold(0.0, f32::max);
    let key = (width - 2.0 * TIMING_INSET - 3.0 * STEP_GAP) / 4.0;
    key < widest + 2.0 * STEP_TEXT_PAD
}

/// The playing track's timing in place of its list: its name, how far it
/// is moved, Reset, and a small and a large step each way, in one row or,
/// `stacked`, the earlier pair beside the later.
fn timing_view(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    kind: TrackKind,
    title: &str,
    stacked: bool,
    actions: &mut Actions,
) {
    let (small, large) = timing_steps(kind);
    let delay = pb.delay_ms(kind);
    let earliest = pb.earliest_delay_ms(kind);
    let text = |s: &str, weight, size, color| {
        RichText::new(s)
            .font(theme::font(weight, size))
            .color(color)
    };
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            ui.horizontal(|ui| {
                let reset = widgets::button_width(ui, None, tr!("adjust-reset"))
                    + ui.spacing().item_spacing.x;
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let width = ui.available_width() - reset;
                    let font = theme::font(Weight::Regular, 14.0);
                    widgets::title_line(ui, title, font, theme::TEXT_2, width);
                    let color = if delay == 0 {
                        theme::TEXT_3
                    } else {
                        theme::ACCENT_HOVER
                    };
                    ui.label(text(&timing_text(delay), Weight::SemiBold, 22.0, color));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled_ui(delay != 0, |ui| {
                            widgets::button(ui, None, tr!("adjust-reset"), Kind::Ghost)
                        })
                        .inner
                        .clicked()
                    {
                        actions.push(TrackAction::Timing(kind, None));
                    }
                });
            });
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(STEP_GAP, 6.0);
                let mut key = |ui: &mut egui::Ui, width: f32, step: i32| {
                    let enabled = if step < 0 {
                        delay > earliest
                    } else {
                        delay < MAX_DELAY_MS
                    };
                    if ui
                        .add_enabled_ui(enabled, |ui| step_key(ui, width, &step_text(step)))
                        .inner
                        .clicked()
                    {
                        actions.push(TrackAction::Timing(kind, Some(step)));
                    }
                };
                let side = |s| text(s, Weight::Regular, 13.0, theme::TEXT_3);
                let earlier = tr!("tracks-timing-earlier-side");
                let later = tr!("tracks-timing-later-side");
                if stacked {
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - STEP_GAP) / 2.0;
                        for (steps, label, align) in [
                            ([-large, -small], earlier, Align::Min),
                            ([large, small], later, Align::Max),
                        ] {
                            ui.vertical(|ui| {
                                ui.set_width(w);
                                for step in steps {
                                    key(ui, w, step);
                                }
                                ui.with_layout(Layout::top_down(align), |ui| {
                                    ui.label(side(label));
                                });
                            });
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 3.0 * STEP_GAP) / 4.0;
                        for step in [-large, -small, small, large] {
                            key(ui, w, step);
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(side(earlier));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(side(later));
                        });
                    });
                }
            });
        });
}

fn step_font() -> egui::FontId {
    theme::font(Weight::SemiBold, 15.0)
}

fn step_key(ui: &mut egui::Ui, width: f32, label: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 44.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let (face, fg) = widgets::key_face(ui, &resp, 12.0, false);
        ui.painter().text(
            face.center(),
            egui::Align2::CENTER_CENTER,
            label,
            step_font(),
            fg,
        );
    }
    resp
}

/// "0.3 s later", "1.25 s earlier", or "0 s".
fn timing_text(delay_ms: i32) -> String {
    let seconds = seconds(delay_ms.unsigned_abs());
    match delay_ms.signum() {
        1 => tr!("tracks-timing-later", seconds = seconds),
        -1 => tr!("tracks-timing-earlier", seconds = seconds),
        _ => tr!("tracks-timing-none").to_string(),
    }
}

fn step_text(step_ms: i32) -> String {
    let seconds = seconds(step_ms.unsigned_abs());
    if step_ms < 0 {
        tr!("tracks-timing-step-earlier", seconds = seconds)
    } else {
        tr!("tracks-timing-step-later", seconds = seconds)
    }
}

/// Milliseconds as seconds without trailing zeros: 0.05, 1.5, 2.
fn seconds(ms: u32) -> String {
    let s = format!("{}.{:03}", ms / 1000, ms % 1000);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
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
pub(super) fn track_row(ui: &mut egui::Ui, title: &str, detail: &str, on: bool) -> egui::Response {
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

fn haptics_tab(
    ui: &mut egui::Ui,
    scripts: usize,
    settings: &mut crate::settings::Settings,
    devices: &[fp_haptics::DeviceStatus],
) {
    ui.label(
        RichText::new(if scripts == 0 {
            tr!("haptics-no-script").to_string()
        } else {
            tr!("haptics-scripts-loaded", count = scripts)
        })
        .color(theme::TEXT_2),
    );
    let mut offset = settings.haptics.offset_ms as f32;
    let l0 = settings
        .haptics
        .axes
        .entry(fp_haptics::Axis::L0)
        .or_default();
    let (mut lo, mut hi) = (l0.min * 100.0, l0.max * 100.0);
    let (mut a, mut b, mut o) = (false, false, false);
    let mut invert = l0.invert;
    widgets::rows(ui, |r| {
        o = r.slider(
            tr!("settings-timing-offset"),
            None,
            &mut offset,
            -500.0..=500.0,
            0.0,
            " ms",
            0,
        );
        a = r.slider(
            tr!("haptics-stroke-bottom"),
            None,
            &mut lo,
            0.0..=100.0,
            0.0,
            "%",
            0,
        );
        b = r.slider(
            tr!("haptics-stroke-top"),
            None,
            &mut hi,
            0.0..=100.0,
            100.0,
            "%",
            0,
        );
        r.switch(tr!("haptics-invert"), None, &mut invert);
    });
    let l0 = settings
        .haptics
        .axes
        .entry(fp_haptics::Axis::L0)
        .or_default();
    l0.invert = invert;
    if a || b {
        l0.min = (lo / 100.0).min(hi / 100.0 - 0.05).max(0.0);
        l0.max = (hi / 100.0).max(l0.min + 0.05).min(1.0);
    }
    if o {
        settings.haptics.offset_ms = offset.round() as i64;
    }
    widgets::section_label(ui, tr!("settings-devices"));
    if devices.is_empty() {
        ui.label(RichText::new(tr!("haptics-none-connected")).color(theme::TEXT_3));
    } else {
        widgets::rows(ui, |r| {
            for d in devices {
                let desc = if d.connected {
                    tr!("haptics-connected").to_string()
                } else {
                    d.last_error
                        .clone()
                        .unwrap_or_else(|| tr!("settings-device-not-connected").into())
                };
                r.row(&d.name, Some(desc.as_str()), |ui| {
                    let c = if d.connected { theme::OK } else { theme::ERROR };
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 5.0, c);
                });
            }
        });
    }
}

/// Subtitle cues, drawn large on a dark plate on a transparent panel, text
/// in `colour`. Text is set by `shaper` once the fonts have loaded, by egui
/// (Latin, Greek and Cyrillic only) before. With `stereo`, the cues are a
/// 3D video's pictures (see [`stereo_pictures`]). Pictures are widened by
/// the video's `pixel_aspect`, as the video is.
pub fn subtitles(
    ctx: &egui::Context,
    cues: &[fp_media::subtitle::Cue],
    textures: &mut Vec<egui::TextureHandle>,
    shaper: Option<&mut super::subtitle_text::SubtitleText>,
    stereo: Option<&crate::playback::subtitles::StereoSubs>,
    pixel_aspect: f32,
    colour: Color32,
) {
    if let Some(s) = stereo {
        stereo_pictures(ctx, cues, textures, s);
        return;
    }
    let frame = egui::Frame::new().fill(Color32::TRANSPARENT);
    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        let text: Vec<&str> = cues
            .iter()
            .map(|c| c.text.as_str())
            .filter(|t| !t.trim().is_empty())
            .collect();
        textures.clear();
        for c in cues {
            for (i, b) in c.bitmaps.iter().enumerate() {
                if b.width == 0 || b.height == 0 || b.rgba.len() < (b.width * b.height * 4) as usize
                {
                    continue;
                }
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [b.width as usize, b.height as usize],
                    &b.rgba,
                );
                textures.push(ctx.load_texture(
                    format!("sub{i}"),
                    img,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
        ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
            for t in textures.iter() {
                let size = t.size_vec2() * Vec2::new(pixel_aspect, 1.0);
                let scale = (ui.available_width() / size.x).min(1.0);
                ui.image((t.id(), size * scale));
            }
            if text.is_empty() {
                return;
            }
            let joined = text.join("\n");
            let (size, width) = (54.0, ui.available_width() - 40.0);
            let pad = Vec2::new(18.0, 8.0);
            if let Some(shaper) = shaper {
                let ppp = ctx.pixels_per_point();
                let img = shaper.render(&joined, size * ppp, width * ppp);
                if img.size[0] == 0 {
                    return;
                }
                let lines = Vec2::new(img.size[0] as f32, img.size[1] as f32) / ppp;
                let tex = ctx.load_texture("sub-text", img, egui::TextureOptions::LINEAR);
                let (rect, _) = ui.allocate_exact_size(lines + pad * 2.0, Sense::hover());
                ui.painter()
                    .rect_filled(rect, 12.0, Color32::from_black_alpha(150));
                // The text is drawn white, so this tints it.
                ui.painter().image(
                    tex.id(),
                    egui::Rect::from_center_size(rect.center(), lines),
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    colour,
                );
                textures.push(tex);
                return;
            }
            let font = egui::FontId::proportional(size);
            let galley = ui.painter().layout(joined, font, colour, width);
            let (rect, _) = ui.allocate_exact_size(galley.size() + pad * 2.0, Sense::hover());
            ui.painter()
                .rect_filled(rect, 12.0, Color32::from_black_alpha(150));
            ui.painter().galley(rect.min + pad, galley, colour);
        });
    });
}

/// A 3D video's picture subtitles: each eye's parts on its half of the
/// panel, squeezed to half width as in a side-by-side frame, since each eye
/// is shown its half stretched across the panel. They keep their places in
/// the frame, so the two copies keep the depth they were made with.
fn stereo_pictures(
    ctx: &egui::Context,
    cues: &[fp_media::subtitle::Cue],
    textures: &mut Vec<egui::TextureHandle>,
    s: &crate::playback::subtitles::StereoSubs,
) {
    let frame = egui::Frame::new().fill(Color32::TRANSPARENT);
    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        textures.clear();
        let panel = ui.max_rect();
        let ((half_width, _), (sx, sy)) = s.half();
        // A point per pixel of the eye's picture as shown, as 2D pictures
        // get, with the frame centred on the panel.
        let g = 1.0;
        let left = (panel.width() - half_width as f32 * sx * g) / 2.0;
        let parts: Vec<_> = (0..2)
            .flat_map(|eye| {
                cues.iter()
                    .flat_map(|c| &c.bitmaps)
                    .filter_map(move |b| s.part(b, eye).map(|p| (eye, p)))
            })
            .collect();
        // The lowest picture rests on the panel's bottom edge.
        let Some(lowest) = parts
            .iter()
            .map(|(_, p)| (p.y + p.height as i32) as f32 * sy * g)
            .reduce(f32::max)
        else {
            return;
        };
        for (i, (eye, p)) in parts.iter().enumerate() {
            let img = egui::ColorImage::from_rgba_unmultiplied(
                [p.width as usize, p.height as usize],
                &p.rgba,
            );
            let tex = ctx.load_texture(format!("sub{i}"), img, egui::TextureOptions::LINEAR);
            let min = egui::pos2(
                panel.left() + (*eye as f32 * panel.width() + left + p.x as f32 * sx * g) / 2.0,
                panel.bottom() - lowest + p.y as f32 * sy * g,
            );
            let size = Vec2::new(p.width as f32 * sx * g / 2.0, p.height as f32 * sy * g);
            ui.painter().image(
                tex.id(),
                egui::Rect::from_min_size(min, size),
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            textures.push(tex);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vr_tab_shows_only_for_3d_vr_videos() {
        use fp_core::format::Projection as P;
        let shown = |p, s| tabs_shown(VideoFormat::new(p, s), false, true, false).contains(&VR_TAB);
        assert!(shown(P::EQUIRECT_180, StereoLayout::SideBySide));
        assert!(shown(P::EQUIRECT_360, StereoLayout::TopBottom));
        assert!(!shown(P::EQUIRECT_360, StereoLayout::Mono), "one picture");
        assert!(!shown(P::Flat, StereoLayout::SideBySide), "a flat screen");
        assert!(!shown(P::Flat, StereoLayout::Mono));
        let vr180 = VideoFormat::new(P::EQUIRECT_180, StereoLayout::SideBySide);
        assert!(
            !tabs_shown(vr180, true, true, false).contains(&VR_TAB),
            "in 2D"
        );
    }

    #[test]
    fn the_pill_cuts_each_long_name_short() {
        assert_eq!(pill_value("Black and white"), "Black and white");
        assert_eq!(pill_value("Angle 1: The whole stage"), "Angle 1: The wh…");
        assert_eq!(pill_value("Film in two and a half"), "Film in two and…");
    }

    #[test]
    fn hidden_tabs_keep_the_others_places() {
        let flat = VideoFormat::new(Projection::Flat, StereoLayout::Mono);
        let shown = |sound, haptics| tabs_shown(flat, false, sound, haptics);
        assert_eq!(shown(true, false), [0, 1, 3, SOUND_TAB, 5, CHAPTERS_TAB]);
        assert_eq!(shown(false, true), [0, 1, 3, 5, CHAPTERS_TAB, HAPTICS_TAB]);
    }

    #[test]
    fn the_end_time_follows_the_speed_and_not_a_looping_video() {
        assert_eq!(seconds_to_end(6000.0, 1200.0, 1.0, false), Some(4800.0));
        assert_eq!(seconds_to_end(6000.0, 1200.0, 1.5, false), Some(3200.0));
        assert_eq!(seconds_to_end(6000.0, 1200.0, 2.0, false), Some(2400.0));
        // Scrubbed past the end, or ended.
        assert_eq!(seconds_to_end(6000.0, 6010.0, 1.0, false), Some(0.0));
        assert_eq!(seconds_to_end(6000.0, 1200.0, 1.0, true), None);
        assert_eq!(seconds_to_end(0.0, 0.0, 1.0, false), None);
        assert_eq!(seconds_to_end(f64::NAN, 0.0, 1.0, false), None);
    }

    #[test]
    fn the_seek_bar_holds_where_a_trembling_pointer_settled_and_follows_a_move() {
        let mut held = None;
        let mut shown = Vec::new();
        // Settles at 400, trembles there, then moves on deliberately.
        for x in [400.0, 404.0, 396.0, 409.0, 391.0, 430.0, 433.0, 460.0] {
            let at = held_point(held, x);
            held = Some(at);
            shown.push(at);
        }
        assert_eq!(
            shown,
            [400.0, 400.0, 400.0, 400.0, 400.0, 430.0, 430.0, 460.0]
        );
    }

    fn collect_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
        match shape {
            egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::epaint::Shape::Vec(v) => {
                for s in v {
                    collect_texts(s, out);
                }
            }
            _ => {}
        }
    }

    fn rendered_toast_texts(state: &super::super::UiState) -> Vec<String> {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };
        // Anchored `Area`s need a first sizing pass before emitting text shapes.
        let _ = ctx.run(input(), |ctx| show_toast(ctx, state));
        let out = ctx.run(input(), |ctx| show_toast(ctx, state));
        let mut texts = Vec::new();
        for cs in &out.shapes {
            collect_texts(&cs.shape, &mut texts);
        }
        texts
    }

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

    #[test]
    fn the_skipping_damaged_message_shows_only_while_jumping() {
        let mut state = super::super::UiState::default();
        assert!(rendered_toast_texts(&state).is_empty());

        state.bar.skipping_damaged = true;
        state.toast("Old toast");
        let while_jumping = rendered_toast_texts(&state);
        assert!(
            while_jumping
                .iter()
                .any(|t| t == tr!("player-skipping-damaged")),
            "expected live skipping message, got {while_jumping:?}"
        );

        // Done, it says nothing more: the control bar's notice counts it.
        state.bar.skipping_damaged = false;
        let after = rendered_toast_texts(&state);
        assert!(
            !after.iter().any(|t| t == tr!("player-skipping-damaged")),
            "got {after:?}"
        );
    }
}
