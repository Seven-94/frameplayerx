//! Playback UI: the control bar, the adjustments panel and subtitles.

mod adjust;
mod background;
mod bar;
mod format;
mod picture;
mod prompts;
mod seek;
mod subtitle_style;
mod subtitles;
mod timing;
mod tracks;

pub(crate) use adjust::{adjust_panel, placement_moved, placement_row, sound_rows, vr_tab};
pub(crate) use background::{dim_room, global_background, house_lights, screen_size_name};
pub(crate) use bar::{BAR_MARGIN, control_bar, stream_info_labels};
pub(crate) use format::{automatic_row, format_list, format_list_width};
pub(crate) use picture::{chroma_controls, picture_tab};
pub(crate) use prompts::{
    CLOCK_GAP, CLOCK_HEIGHT, CastAsk, NextUp, cast_ask, clock_panel, skip_panel, toast_panel,
    wake_panel,
};
pub(crate) use seek::SeekHover;
pub(crate) use subtitle_style::subtitle_colour_choice;
pub(crate) use subtitles::subtitles;
pub(crate) use tracks::{VIEW_WIDTH, picker_area, track_row, tracks_panel};

use super::confirm::Confirm;
use crate::playback::skips::Offer;
use crate::playback::subtitles::Pick;
use crate::playback::{Quality, TrackKind};
use fp_core::format::VideoFormat;
use fp_core::view::ViewSettings;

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
    /// Plays this title of the disc image, from where it was left.
    DiscTitle(String),
    /// Makes the title playing the disc's main one.
    MainTitle,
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
