//! Persistent user settings (`~/.config/frameplayerx/settings.json`).
//! Source credentials live separately in `sources.json` (mode 0600).

use crate::platform::audio_outputs::AudioOutput;
use fp_core::unread::{self, Unread};
use fp_core::view::{BackgroundEnvironment, Dialogue, Preset, ViewSettings};
use fp_haptics::HapticsSettings;
use fp_media::audio::{mix, output::Backend};
use fp_remote::config::RemoteConfig;
use fp_render::CinemaRoom;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// A haptic device the user added.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HapticDeviceConfig {
    /// TCode over serial (`/dev/ttyACM0`), `tcp://host:port` or `udp://host:port`.
    Tcode { endpoint: String },
    /// Intiface Central's server.
    Buttplug { url: String },
    /// The Handy, by connection key.
    Handy { key: String },
}

impl HapticDeviceConfig {
    pub fn label(&self) -> String {
        match self {
            HapticDeviceConfig::Tcode { endpoint } => format!("TCode {endpoint}"),
            HapticDeviceConfig::Buttplug { url } => format!("Intiface {url}"),
            HapticDeviceConfig::Handy { key } => {
                let shown: String = key.chars().take(3).collect();
                format!("The Handy ({shown}…)")
            }
        }
    }
}

/// Which subtitles a video starts with (see [`crate::playback::subtitles::choose`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubtitleMode {
    Off,
    /// Forced subtitles alone, for the parts in another language.
    ForeignParts,
    /// Forced subtitles, subtitles in your language when the audio is in
    /// another one, and a subtitle file named like the video.
    #[default]
    Automatic,
    /// Subtitles in your language whenever the video has them.
    Always,
}

/// How a media server's library is sorted: by title from A until another
/// order is picked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerSort {
    pub by: fp_sources::CatalogSort,
    /// Largest first.
    pub descending: bool,
}

/// How videos sound, beyond their volume, until one is given its own on the
/// adjust panel.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundSettings {
    pub clearer_dialogue: Dialogue,
    pub softer_loud_scenes: bool,
    /// Surround comes from speakers that stay in place as the head turns,
    /// else it is mixed down to stereo.
    pub virtual_surround: bool,
    /// In a cinema those speakers stand behind its screen and along its
    /// walls, else around every seat alike.
    pub cinema_speakers: bool,
    /// The level of a surround track's bass channel.
    pub bass: f32,
}

impl Default for SoundSettings {
    fn default() -> Self {
        SoundSettings {
            clearer_dialogue: Dialogue::Off,
            softer_loud_scenes: false,
            virtual_surround: true,
            cinema_speakers: true,
            bass: 1.0,
        }
    }
}

impl SoundSettings {
    /// How a video with `view`'s adjustments sounds: its own settings where
    /// it has them, else these.
    pub fn of(self, view: &ViewSettings) -> SoundSettings {
        SoundSettings {
            clearer_dialogue: view.clearer_dialogue.unwrap_or(self.clearer_dialogue),
            softer_loud_scenes: view.softer_loud_scenes.unwrap_or(self.softer_loud_scenes),
            virtual_surround: view.virtual_surround.unwrap_or(self.virtual_surround),
            cinema_speakers: view.cinema_speakers.unwrap_or(self.cinema_speakers),
            bass: view.bass.unwrap_or(self.bass),
        }
    }
}

impl From<SoundSettings> for mix::Sound {
    fn from(s: SoundSettings) -> Self {
        mix::Sound {
            surround: s.virtual_surround,
            dialogue: match s.clearer_dialogue {
                Dialogue::Off => mix::Dialogue::Off,
                Dialogue::Low => mix::Dialogue::Low,
                Dialogue::High => mix::Dialogue::High,
            },
            even: s.softer_loud_scenes,
            bass: s.bass.clamp(0.0, BASS_MAX),
        }
    }
}

/// The bass channel's highest level.
pub const BASS_MAX: f32 = 2.0;

/// Settings › Interface size: the sizes offered.
pub const UI_SCALES: std::ops::RangeInclusive<f32> = 0.8..=1.5;

/// How far a flat screen can be raised or lowered, metres.
pub const SCREEN_HEIGHT_MAX: f32 = 3.0;
/// How far the viewer can move inside a 180°/360° video, metres: up or down,
/// and towards the front of the picture or back. At both ends at once it
/// still fits in the sphere the renderer draws the video on.
pub const VIEWER_OFFSET: std::ops::RangeInclusive<f32> = -2.0..=2.0;
/// How wide (its longer side) a flat screen can be, metres.
pub const SCREEN_WIDTH: std::ops::RangeInclusive<f32> = 0.5..=30.0;

/// Settings › Image cache: the sizes offered, in MB.
pub const IMAGE_CACHE_SIZES: [u32; 5] = [100, 250, 500, 1000, 2000];

/// The most videos Play all takes from a folder and its subfolders, unless
/// a source sets its own limit.
pub const DEFAULT_PLAY_ALL_LIMIT: usize = 300;

/// The cinema row videos start in: the second, about as large a picture as
/// the floating screen's default.
pub const DEFAULT_CINEMA_ROW: u8 = 2;
/// The same in the Grand: from its front rows the screen is too high to watch
/// for long.
pub const DEFAULT_GRAND_ROW: u8 = 7;
/// Medium, of Small, Medium and Large.
pub const DEFAULT_SCREEN_SIZE: u8 = 2;

/// Settings › Environment's screen glow: the background round a flat
/// screen lit by the colours at the picture's edges. Brightness and spread
/// are each a share of their most.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenGlow {
    pub on: bool,
    pub brightness: f32,
    pub spread: f32,
}

impl Default for ScreenGlow {
    fn default() -> Self {
        ScreenGlow {
            on: false,
            brightness: 0.5,
            spread: 0.5,
        }
    }
}

/// The row of `room` that `view` has of its own.
pub fn row_in(view: &ViewSettings, room: CinemaRoom) -> Option<u8> {
    match room {
        CinemaRoom::Grand => view.grand_row,
        _ => view.cinema_row,
    }
}

pub fn set_row_in(view: &mut ViewSettings, room: CinemaRoom, row: u8) {
    match room {
        CinemaRoom::Grand => view.grand_row = Some(row),
        _ => view.cinema_row = Some(row),
    }
}

/// The row videos start in in `room`.
pub fn default_row(room: CinemaRoom) -> u8 {
    match room {
        CinemaRoom::Grand => DEFAULT_GRAND_ROW,
        _ => DEFAULT_CINEMA_ROW,
    }
}

impl ScreenGlow {
    /// What the renderer draws for a video with `view`'s adjustments: its
    /// own where it has them, else these; nothing while it is off.
    pub fn look(&self, view: &ViewSettings) -> Option<fp_render::ScreenGlow> {
        view.screen_glow
            .unwrap_or(self.on)
            .then(|| fp_render::ScreenGlow {
                brightness: view.glow_brightness.unwrap_or(self.brightness),
                spread: view.glow_spread.unwrap_or(self.spread),
            })
    }
}

/// Settings › Environment's house lights round the aurora and in a
/// cinema: how much of the dimmed light stays on while a video plays (all of
/// it at 1, none at 0, the stars, step lights and exit signs too), how long in
/// seconds they take to go down when it starts ([`HOUSE_LIGHTS_DIM_SECS`]),
/// and whether the film lights the cinemas that can be
/// ([`CinemaRoom::film_light`]) and how strongly ([`FILM_STRENGTH`]).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HouseLights {
    pub playing: f32,
    pub dim_secs: f32,
    pub film: bool,
    pub film_strength: f32,
}

impl Default for HouseLights {
    fn default() -> Self {
        HouseLights {
            playing: 1.0,
            dim_secs: DEFAULT_HOUSE_LIGHTS_DIM_SECS,
            film: true,
            film_strength: 1.0,
        }
    }
}

impl HouseLights {
    /// The lights round a video with `view`'s adjustments: its own settings
    /// where it has them, else these.
    pub fn of(self, view: &ViewSettings) -> HouseLights {
        HouseLights {
            playing: view.lights_playing.unwrap_or(self.playing),
            dim_secs: view.dim_secs.unwrap_or(self.dim_secs),
            film: view.film_light.unwrap_or(self.film),
            film_strength: view.film_strength.unwrap_or(self.film_strength),
        }
    }

    /// How strongly the film lights a cinema: 0 while that is off.
    pub fn film_light(self) -> f32 {
        if self.film { self.film_strength } else { 0.0 }
    }
}

/// How strong film light can be made, 1 being as each cinema has it.
pub const FILM_STRENGTH: std::ops::RangeInclusive<f32> = 0.1..=fp_render::MOST_FILM_LIGHT;

pub const HOUSE_LIGHTS_DIM_SECS: std::ops::RangeInclusive<f32> = 0.5..=10.0;
pub const DEFAULT_HOUSE_LIGHTS_DIM_SECS: f32 = 1.4;

/// Settings › Frame controller › Hold time, in seconds. Below the least, a glance
/// across the panel would press what it passes.
pub const HANDS_FREE_HOLD_SECS: std::ops::RangeInclusive<f32> = 0.4..=2.0;
pub const DEFAULT_HANDS_FREE_HOLD_SECS: f32 = 0.75;

/// [`Settings::audio_language`] when it is
/// [`Settings::automatic_language`].
pub const AUTOMATIC: &str = "automatic";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Use the V4L2 hardware decoder when available.
    pub hardware_decoding: bool,
    /// The graphics chip last picked on a PC with several, by its PCI
    /// numbers (`1002:150e`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graphics_chip: Option<String>,
    /// Do what Free decoder does when it would show, without a press.
    pub free_decoder: bool,
    /// ALSA device ("default" routes to PipeWire on SteamOS), for a play
    /// without an [`Settings::audio_output`]. It could be typed up to 0.24.
    pub audio_device: String,
    /// The output picked for the sound; none is the one the headset uses.
    pub audio_output: Option<AudioOutput>,
    /// Milliseconds later (earlier when negative) every video's sound plays,
    /// on top of its track's own timing.
    pub audio_delay_ms: i32,
    pub volume: f32,
    pub sound: SoundSettings,
    /// The language videos start their audio in: ISO 639-1 or
    /// [`AUTOMATIC`]; none leaves it to each video.
    pub audio_language: Option<String>,
    pub subtitles: SubtitleMode,
    /// The language subtitles are wanted in (ISO 639-1); none is
    /// [`Settings::automatic_language`]. Left out of the file then, as up to
    /// 0.24 a null there loses every setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_language: Option<String>,
    /// The interface's language, one of [`crate::i18n::LANGUAGES`]; none
    /// follows Steam's.
    pub language: Option<String>,
    /// The on-screen keyboard's language, one of the same; none follows the
    /// interface's.
    pub keyboard: Option<String>,
    /// The time shows on a 24-hour clock (22:05), else a 12-hour one
    /// (10:05 PM).
    pub clock_24_hour: bool,
    /// Defaults for videos without saved adjustments.
    pub default_view: ViewSettings,
    /// Adjustments saved to apply to any video, in the order they were made.
    pub presets: Vec<Preset>,
    /// Show the real world around flat screens and the UI.
    pub passthrough: bool,
    /// How much darker it looks while a flat video plays, 1 being black. It
    /// dims as fast as the house lights go down.
    pub room_dim: f32,
    pub screen_glow: ScreenGlow,
    /// A flat video's black bars are cropped off its screen.
    pub crop_bars: bool,
    pub house_lights: HouseLights,
    /// What is played is kept in Watch history, where it was left with it,
    /// and Home shows Continue watching. Off, nothing is kept, and videos
    /// resume only from their server's resume points.
    pub watch_history: bool,
    /// The media server whose rows open Home while no watch history is
    /// kept.
    pub home_server: Option<String>,
    /// Watch history is paused: nothing played from now is kept, until it is
    /// resumed or the app closes. What it holds stays, and resumes. Never
    /// saved.
    #[serde(skip)]
    pub history_paused: bool,
    /// Resume videos where they were left.
    pub resume: bool,
    /// The format a video starts in when nothing identifies it (no
    /// metadata, file name tag or telling shape).
    pub default_format: fp_core::format::VideoFormat,
    /// The fisheye lens angles offered as presets, in degrees, smallest
    /// first.
    pub fisheye_presets: Vec<f32>,
    /// The angle a video gets when Fisheye is picked for it, and a Fisheye
    /// default format: one of the presets (180° with none).
    pub fisheye_start: f32,
    /// Seconds of inactivity before the playback UI hides.
    pub auto_hide_secs: f32,
    /// Pointing along the seek bar shows the server's picture of that moment.
    pub seek_previews: bool,
    /// Intros the server marks are skipped without a press.
    pub skip_intros: bool,
    /// Point with the head; holding the dot on a control presses it.
    pub hands_free: bool,
    pub hands_free_hold_secs: f32,
    /// Thumbstick seek step in seconds.
    pub seek_step: f64,
    pub remote: RemoteConfig,
    /// Devices that may cast to the headset.
    pub cast_devices: Vec<String>,
    /// Haptic devices and scripts. Off, the app shows nothing about them,
    /// loads no scripts and runs no haptics engine.
    pub haptics_enabled: bool,
    pub haptics: HapticsSettings,
    pub haptic_devices: Vec<HapticDeviceConfig>,
    pub update_channel: fp_updater::Channel,
    pub check_updates: bool,
    /// The newest version run so far: What's New lists what came after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seen_version: Option<String>,
    /// UI text size multiplier, in [`UI_SCALES`].
    pub ui_scale: f32,
    /// Refresh rate, render resolution and foveated rendering.
    pub display: fp_core::display::Display,
    /// Room for server pictures kept on the headset, in MB
    /// ([`crate::services::image_cache`]).
    pub image_cache_mb: u32,
    /// The card new downloads go to; `None` for the headset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_to: Option<fp_sources::CardRef>,
    /// Make thumbnails for videos whose server offers no picture.
    pub make_thumbnails: bool,
    /// A partly watched video shows the frame where it was left off.
    pub resume_frames: bool,
    /// Flat videos and the panels follow the head ([`crate::world::follow`]).
    pub follow: bool,
    /// The video playing starts again when it ends.
    pub loop_video: bool,
    /// Up next plays through, the next video starting when one ends.
    pub autoplay: bool,
    /// Up next starts again from the first video after the last, and X and
    /// Y step round it.
    pub loop_playlist: bool,
    /// The control bar shows how much of the video is left rather than its
    /// length (pressing the time after the seek bar swaps them).
    pub remaining_time: bool,
    /// The performance overlay (Settings › General › Diagnostics).
    pub perf_overlay: bool,
    /// What the controller buttons and thumbsticks do.
    pub controls: crate::input::bindings::Bindings,
    /// Mouse preferences and custom keyboard/mouse bindings.
    pub keyboard_mouse: crate::input::km_bindings::KeyboardMouseSettings,
    /// Where the library and adjust panels were moved to: yaw and pitch in
    /// degrees from their usual places (left and up positive).
    pub panel_offsets: PanelOffsets,
    /// How folders are ordered when browsing a source.
    pub browse_sort: fp_sources::EntrySort,
    /// Pages of picture tiles (libraries, Watch history, feeds, playlists)
    /// show a row per title, with its whole name, instead.
    pub list_view: bool,
    /// Long lists sorted by title show a line of letters to skip to.
    pub show_letters: bool,
    /// Sources locked with a PIN: source id to the PIN's hash (see
    /// [`crate::pin`]). Left out of the file when empty.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub source_pins: std::collections::BTreeMap<String, String>,
    /// Play all's limit on videos from subfolders, by source id, where it
    /// isn't [`DEFAULT_PLAY_ALL_LIMIT`]; `null` turns it off.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) play_all_limits: std::collections::BTreeMap<String, Option<usize>>,
    /// How media servers' libraries are sorted, by source id and then by the
    /// library's id on the server, where it isn't the [`ServerSort`] they
    /// start with.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) server_sorts:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, ServerSort>>,
    /// Sources whose folders have Queue all turned off; it's on for the
    /// others.
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub(crate) queue_all_off: std::collections::BTreeSet<String>,
    /// What the file holds that this version can't read, saved again with it.
    #[serde(skip)]
    pub(crate) unread: Unread,
}

/// How far the control bar, the Adjust panel beside it and the performance
/// overlay sit lower than they first did, degrees. The bar starts turned down
/// round you, from 17° to 31° below a flat screen's middle (or where you
/// face, during a 180°/360° video), as if moved there, its top edge clearing
/// a default screen's bottom edge, 23° down; the Adjust panel, placed from
/// the bar, goes along. The overlay goes straight down, upright (see
/// [`straight_down`]). Their offsets are from there.
pub const BAR_DOWN_DEG: f32 = 14.0;
/// How far the performance overlay sits: far enough to be beside the
/// picture rather than fill the view, and just nearer than the library
/// panel, so it shows over that.
pub const PERF_DISTANCE: f32 = 1.45;
/// How far right of the control bar's middle the Adjust panel starts,
/// degrees.
pub const ADJUST_BESIDE_DEG: f32 = 52.0;

/// Metres something `distance` metres away goes straight down to sit
/// [`BAR_DOWN_DEG`] lower.
pub fn straight_down(distance: f32) -> f32 {
    distance * BAR_DOWN_DEG.to_radians().tan()
}

/// An Adjust panel moved to `[yaw, pitch]` beside a control bar that wasn't:
/// the same place, now that the bar it is placed from starts
/// [`BAR_DOWN_DEG`] lower.
fn beside_lower_bar([yaw, pitch]: [f32; 2]) -> [f32; 2] {
    use glam::{Quat, Vec3};
    let beside = -ADJUST_BESIDE_DEG;
    let at = Quat::from_rotation_x(BAR_DOWN_DEG.to_radians())
        * Quat::from_rotation_y((beside + yaw).to_radians())
        * Quat::from_rotation_x(pitch.to_radians())
        * Vec3::NEG_Z;
    [
        (-at.x).atan2(-at.z).to_degrees() - beside,
        at.y.clamp(-1.0, 1.0).asin().to_degrees(),
    ]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelOffsets {
    pub main: [f32; 2],
    /// The adjust panel, from beside the control bar.
    pub adjust: [f32; 2],
    /// The control bar, from below a flat screen (or in front of you
    /// during a 180°/360° video).
    pub bar: [f32; 2],
    /// The performance overlay, from where it starts.
    pub perf: [f32; 2],
    /// How much further each panel is than where it starts, as a share of
    /// that distance (closer when negative): the library, the adjust panel,
    /// the control bar and the overlay, in that order.
    pub further: [f32; 4],
    /// How far each panel was moved straight up (down when negative),
    /// metres at its usual distance, in the same order: it keeps the angle
    /// pushed back or pulled in.
    pub raised: [f32; 4],
}

/// The fisheye presets to start with: a plain 180° lens, the Canon RF 5.2 mm,
/// the MKX200 and the MKX220.
pub const FISHEYE_PRESETS: [f32; 4] = [180.0, 190.0, 200.0, 220.0];
/// As many fisheye presets as fit on one line.
pub const MAX_FISHEYE_PRESETS: usize = 8;
/// The angle Fisheye starts at to begin with, a plain fisheye lens's.
pub const FISHEYE_START: f32 = 180.0;

/// Adds `angle`, in whole degrees, to `presets`, kept in order, unless it is
/// there or they are full.
pub fn add_fisheye_preset(presets: &mut Vec<f32>, angle: f32) {
    let angle = angle.round();
    if presets.len() < MAX_FISHEYE_PRESETS && !presets.contains(&angle) {
        presets.push(angle);
        presets.sort_by(f32::total_cmp);
    }
}

impl Settings {
    /// Takes the fisheye preset at `index` out. If Fisheye started at it,
    /// it starts at the preset nearest 180° instead (the smaller of two as
    /// near), or 180° with none left.
    pub fn remove_fisheye_preset(&mut self, index: usize) {
        if index < self.fisheye_presets.len()
            && self.fisheye_presets.remove(index) == self.fisheye_start
        {
            let off = |angle: &f32| (angle - FISHEYE_START).abs();
            self.fisheye_start = self
                .fisheye_presets
                .iter()
                .copied()
                .min_by(|a, b| off(a).total_cmp(&off(b)))
                .unwrap_or(FISHEYE_START);
        }
    }

    /// The fisheye presets and where Fisheye starts, as they began.
    pub fn reset_fisheye_presets(&mut self) {
        self.fisheye_presets = FISHEYE_PRESETS.to_vec();
        self.fisheye_start = FISHEYE_START;
    }

    /// Whether the fisheye presets or where Fisheye starts were changed.
    pub fn fisheye_presets_changed(&self) -> bool {
        self.fisheye_presets != FISHEYE_PRESETS || self.fisheye_start != FISHEYE_START
    }

    /// Saves `view` and the `format` picked (none on Automatic) as a preset
    /// named "Preset" and the first number no preset has; its name, or none
    /// when presets are full.
    pub fn add_preset(
        &mut self,
        view: ViewSettings,
        format: Option<fp_core::format::VideoFormat>,
    ) -> Option<String> {
        if self.presets.len() >= MAX_PRESETS {
            return None;
        }
        let name = (1..)
            .map(|n| tr!("preset-name", n = n))
            .find(|name| self.presets.iter().all(|p| p.name != *name))?;
        self.presets.push(Preset {
            name: name.clone(),
            format,
            view,
        });
        Some(name)
    }

    /// The preset after the one at `current` (the first a video matches),
    /// or the first.
    pub fn next_preset(&self, current: Option<usize>) -> Option<usize> {
        let next = current.map_or(0, |i| (i + 1) % self.presets.len().max(1));
        (next < self.presets.len()).then_some(next)
    }
}

/// How many presets there can be: one row at the top of the adjust panel.
pub const MAX_PRESETS: usize = 8;

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hardware_decoding: true,
            graphics_chip: None,
            free_decoder: false,
            audio_device: "default".into(),
            audio_output: None,
            audio_delay_ms: 0,
            volume: 1.0,
            sound: SoundSettings::default(),
            audio_language: None,
            subtitles: SubtitleMode::default(),
            subtitle_language: None,
            language: None,
            keyboard: None,
            clock_24_hour: false,
            default_view: ViewSettings::default(),
            presets: Vec::new(),
            passthrough: false,
            room_dim: 0.0,
            screen_glow: ScreenGlow::default(),
            crop_bars: false,
            house_lights: HouseLights::default(),
            watch_history: true,
            home_server: None,
            history_paused: false,
            resume: true,
            default_format: fp_core::format::VideoFormat::FALLBACK,
            fisheye_presets: FISHEYE_PRESETS.to_vec(),
            fisheye_start: FISHEYE_START,
            auto_hide_secs: 4.0,
            seek_previews: true,
            skip_intros: false,
            hands_free: false,
            hands_free_hold_secs: DEFAULT_HANDS_FREE_HOLD_SECS,
            seek_step: 10.0,
            remote: RemoteConfig::default(),
            cast_devices: Vec::new(),
            haptics_enabled: false,
            haptics: HapticsSettings::default(),
            haptic_devices: Vec::new(),
            // A beta build keeps getting betas until the user picks Stable.
            update_channel: if env!("CARGO_PKG_VERSION").contains('-') {
                fp_updater::Channel::Beta
            } else {
                fp_updater::Channel::Stable
            },
            check_updates: true,
            seen_version: None,
            ui_scale: 1.0,
            display: Default::default(),
            image_cache_mb: 500,
            download_to: None,
            make_thumbnails: true,
            resume_frames: true,
            follow: false,
            loop_video: false,
            autoplay: false,
            loop_playlist: false,
            remaining_time: false,
            perf_overlay: false,
            controls: crate::input::bindings::Bindings::default(),
            keyboard_mouse: crate::input::km_bindings::KeyboardMouseSettings::default(),
            panel_offsets: PanelOffsets::default(),
            browse_sort: fp_sources::EntrySort::default(),
            list_view: false,
            show_letters: false,
            source_pins: Default::default(),
            play_all_limits: Default::default(),
            server_sorts: Default::default(),
            queue_all_off: Default::default(),
            unread: Default::default(),
        }
    }
}

impl Settings {
    /// What surrounds flat videos that follow Settings › Environment.
    pub fn environment(&self) -> BackgroundEnvironment {
        match self.default_view.environment {
            BackgroundEnvironment::UseGlobal => BackgroundEnvironment::Aurora,
            environment => environment,
        }
    }

    pub fn set_environment(&mut self, environment: BackgroundEnvironment) {
        self.default_view.environment = environment;
    }

    /// The row of `room` for videos that follow Settings › Environment.
    pub fn cinema_row(&self, room: CinemaRoom) -> u8 {
        row_in(&self.default_view, room).unwrap_or(default_row(room))
    }

    pub fn set_cinema_row(&mut self, room: CinemaRoom, row: u8) {
        set_row_in(&mut self.default_view, room, row);
    }

    /// The den's screen size for videos that follow Settings ›
    /// Environment, 1 being the smallest.
    pub fn screen_size(&self) -> u8 {
        self.default_view.screen_size.unwrap_or(DEFAULT_SCREEN_SIZE)
    }

    pub fn set_screen_size(&mut self, size: u8) {
        self.default_view.screen_size = Some(size);
    }

    /// How far from the park's screen videos that follow Settings › Video
    /// position are watched, metres; `None` where the room has you.
    pub fn seat_distance(&self) -> Option<f32> {
        self.default_view.seat_distance
    }

    pub fn set_seat_distance(&mut self, metres: f32) {
        self.default_view.seat_distance = Some(metres);
    }

    /// The cinema screen's curve for videos that follow Settings › Video
    /// position.
    pub fn cinema_curvature(&self) -> f32 {
        self.default_view.cinema_curvature.unwrap_or(0.0)
    }

    pub fn set_cinema_curvature(&mut self, curvature: f32) {
        self.default_view.cinema_curvature = Some(curvature);
    }

    /// The most videos Play all takes from `source`'s subfolders, `None`
    /// for no limit.
    pub fn play_all_limit(&self, source: &str) -> Option<usize> {
        match self.play_all_limits.get(source) {
            None | Some(Some(0)) => Some(DEFAULT_PLAY_ALL_LIMIT),
            Some(limit) => *limit,
        }
    }

    pub fn set_play_all_limit(&mut self, source: &str, limit: Option<usize>) {
        if matches!(limit, Some(0 | DEFAULT_PLAY_ALL_LIMIT)) {
            self.clear_play_all_limit(source);
        } else {
            self.play_all_limits.insert(source.to_owned(), limit);
        }
    }

    /// Removes the override for a deleted source or a restored default.
    pub fn clear_play_all_limit(&mut self, source: &str) {
        self.play_all_limits.remove(source);
    }

    /// How `library` of media server `source` is sorted.
    pub fn server_sort(&self, source: &str, library: &str) -> ServerSort {
        self.server_sorts
            .get(source)
            .and_then(|libraries| libraries.get(library))
            .copied()
            .unwrap_or_default()
    }

    pub fn set_server_sort(&mut self, source: &str, library: &str, sort: ServerSort) {
        let libraries = self.server_sorts.entry(source.to_owned()).or_default();
        if sort == ServerSort::default() {
            libraries.remove(library);
        } else {
            libraries.insert(library.to_owned(), sort);
        }
        if libraries.is_empty() {
            self.server_sorts.remove(source);
        }
    }

    /// Forgets how a deleted source's libraries were sorted.
    pub fn clear_server_sorts(&mut self, source: &str) {
        self.server_sorts.remove(source);
    }

    /// Whether opening a video in one of `source`'s folders makes the
    /// folder's videos Up next (the folder page's Queue all).
    pub fn queue_all(&self, source: &str) -> bool {
        !self.queue_all_off.contains(source)
    }

    pub fn set_queue_all(&mut self, source: &str, on: bool) {
        if on {
            self.queue_all_off.remove(source);
        } else {
            self.queue_all_off.insert(source.to_owned());
        }
    }

    /// What `source` starts with when it is added, here or as a copy in a
    /// new profile.
    pub fn new_source(&mut self, source: &fp_sources::SourceConfig) {
        // Its folders can hold one video many times over, to choose from.
        if source.kind() == fp_sources::SourceKind::AddOn {
            self.set_queue_all(source.id(), false);
        }
    }

    /// Adjustments for a video that has none saved: the defaults, following
    /// the global chroma key, comfort focus, background, cinema seat, room
    /// screen size, screen glow, dimming, film light, subtitle colour and
    /// sound.
    pub fn new_video_view(&self) -> ViewSettings {
        ViewSettings {
            key_own: Some(false),
            focus_own: Some(false),
            environment: BackgroundEnvironment::UseGlobal,
            cinema_row: None,
            grand_row: None,
            cinema_curvature: None,
            screen_size: None,
            seat_distance: None,
            subtitle_colour: None,
            screen_glow: None,
            glow_brightness: None,
            glow_spread: None,
            lights_playing: None,
            dim_secs: None,
            film_light: None,
            film_strength: None,
            clearer_dialogue: None,
            softer_loud_scenes: None,
            virtual_surround: None,
            cinema_speakers: None,
            bass: None,
            ..self.default_view
        }
    }

    /// `view` with a value of its own wherever it follows Settings, the one
    /// it has now: how a preset keeps a video's look and sound, whatever is
    /// changed in Settings later. The chroma key and comfort focus go on
    /// following, as a video that has its own says so.
    pub fn settled(&self, view: &ViewSettings) -> ViewSettings {
        let view = view.with_global_key(&self.default_view);
        let (environment, background) = match view.environment {
            BackgroundEnvironment::UseGlobal => (self.environment(), self.default_view.background),
            own => (own, view.background),
        };
        let start = crate::playback::room_for(environment)
            .filter(|room| room.distances().is_some())
            .map(|room| room.distance(None));
        let row = |room| Some(row_in(&view, room).unwrap_or(self.cinema_row(room)));
        let glow = &self.screen_glow;
        let lights = self.house_lights.of(&view);
        let sound = self.sound.of(&view);
        let colour = view.subtitle_colour.or(self.default_view.subtitle_colour);
        ViewSettings {
            environment,
            background,
            cinema_row: row(CinemaRoom::Classic),
            grand_row: row(CinemaRoom::Grand),
            cinema_curvature: Some(view.cinema_curvature.unwrap_or(self.cinema_curvature())),
            screen_size: Some(view.screen_size.unwrap_or(self.screen_size())),
            seat_distance: view.seat_distance.or(self.seat_distance()).or(start),
            subtitle_colour: Some(colour.unwrap_or(fp_core::view::SUBTITLE_COLOUR)),
            screen_glow: Some(view.screen_glow.unwrap_or(glow.on)),
            glow_brightness: Some(view.glow_brightness.unwrap_or(glow.brightness)),
            glow_spread: Some(view.glow_spread.unwrap_or(glow.spread)),
            lights_playing: Some(lights.playing),
            dim_secs: Some(lights.dim_secs),
            film_light: Some(lights.film),
            film_strength: Some(lights.film_strength),
            clearer_dialogue: Some(sound.clearer_dialogue),
            softer_loud_scenes: Some(sound.softer_loud_scenes),
            virtual_surround: Some(sound.virtual_surround),
            cinema_speakers: Some(sound.cinema_speakers),
            bass: Some(sound.bass),
            ..view
        }
    }

    /// The preset a video showing `current` has everything of, its picked
    /// format being `picked`. One given to it comes before one that only
    /// looks the same, so that going to the next preset gets past both.
    pub fn matching_preset(
        &self,
        current: &ViewSettings,
        picked: Option<fp_core::format::VideoFormat>,
        flat: bool,
    ) -> Option<usize> {
        let matching = |shown: &dyn Fn(&ViewSettings) -> ViewSettings| {
            self.presets
                .iter()
                .position(|p| p.matches(current, picked, flat, shown))
        };
        matching(&|view| *view).or_else(|| matching(&|view| self.settled(view)))
    }

    /// The open profile's settings.
    pub fn path() -> PathBuf {
        fp_core::dirs::own_config_dir().join("settings.json")
    }

    /// The first profile's settings, which hold the headset's
    /// ([`Settings::take_headset`]).
    pub fn headset_path() -> PathBuf {
        fp_core::dirs::config_dir().join("settings.json")
    }

    /// The open profile's sources.
    pub fn sources_path() -> PathBuf {
        fp_core::dirs::own_config_dir().join("sources.json")
    }

    /// The open profile's settings, with the headset's from the first
    /// profile's file.
    pub fn load_open() -> Settings {
        let mut s = Settings::load(&Settings::path());
        if fp_core::dirs::profile().is_some() {
            s.take_headset(&Settings::load(&Settings::headset_path()));
        }
        s
    }

    /// Saves the open profile's settings, and the headset's into the first
    /// profile's file.
    pub fn save_open(&self) -> std::io::Result<()> {
        self.save(&Settings::path())?;
        if fp_core::dirs::profile().is_some() {
            self.save_headset(&Settings::headset_path())?;
        }
        Ok(())
    }

    /// Puts the headset's settings in the file at `path`, leaving the rest
    /// as it is. A file that can't be read is left alone.
    fn save_headset(&self, path: &Path) -> std::io::Result<()> {
        let readable = match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str::<serde_json::Value>(&text).is_ok(),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        };
        let mut first = Settings::load(path);
        if !readable || first.headset() == self.headset() {
            return Ok(());
        }
        first.take_headset(self);
        first.save(path)
    }

    /// Takes the settings of the headset rather than of a person, the same
    /// in every profile: updates, decoding, the display, where the sound
    /// goes, the picture cache, the phone remote and casting.
    pub fn take_headset(&mut self, from: &Settings) {
        self.hardware_decoding = from.hardware_decoding;
        self.graphics_chip = from.graphics_chip.clone();
        self.free_decoder = from.free_decoder;
        self.audio_device = from.audio_device.clone();
        self.audio_output = from.audio_output.clone();
        self.audio_delay_ms = from.audio_delay_ms;
        self.remote = from.remote.clone();
        self.cast_devices = from.cast_devices.clone();
        self.update_channel = from.update_channel;
        self.check_updates = from.check_updates;
        self.display = from.display;
        self.image_cache_mb = from.image_cache_mb;
    }

    fn headset(&self) -> Settings {
        let mut s = Settings::default();
        s.take_headset(self);
        s
    }

    /// The language the interface is shown in: the one picked, else
    /// [`crate::i18n::automatic`].
    pub fn interface_language(&self) -> String {
        self.language
            .clone()
            .unwrap_or_else(|| crate::i18n::automatic().to_string())
    }

    /// The on-screen keyboard's language: the one picked, else the
    /// interface's.
    pub fn keyboard_language(&self) -> String {
        self.keyboard
            .clone()
            .unwrap_or_else(|| self.interface_language())
    }

    /// What Automatic is for subtitles and audio (ISO 639-1): the
    /// interface's language when one is picked, else Steam's, which can be
    /// one the interface doesn't come in.
    pub fn automatic_language(&self) -> &'static str {
        self.language
            .as_deref()
            .or(crate::i18n::system_language())
            .and_then(fp_core::language::from_locale)
            .unwrap_or("en")
    }

    /// The language subtitles are wanted in (ISO 639-1).
    pub fn subtitle_language(&self) -> &str {
        self.subtitle_language
            .as_deref()
            .unwrap_or_else(|| self.automatic_language())
    }

    /// The language videos start their audio in (ISO 639-1), if any.
    pub fn audio_language(&self) -> Option<&str> {
        match self.audio_language.as_deref() {
            Some(AUTOMATIC) => Some(self.automatic_language()),
            picked => picked,
        }
    }

    /// Where the sound plays.
    pub fn audio_backend(&self) -> Backend {
        // Short, as sound that stays in place follows the head this much
        // later. The headset adds about 37 ms of its own.
        let latency_ms = 40;
        match &self.audio_output {
            Some(output) => Backend::Output {
                name: output.name.clone(),
                latency_ms,
            },
            None => Backend::Alsa {
                device: self.audio_device.clone(),
                latency_ms,
            },
        }
    }

    /// The head may point, by either setting. Panels that trail it couldn't
    /// be pointed at.
    pub fn head_points(&self) -> bool {
        self.hands_free || self.keyboard_mouse.point_with_head
    }

    /// Loads settings, falling back to defaults (and logging why) when the
    /// file is missing or isn't JSON. A setting this version can't read, as
    /// a newer one may have saved, is alone in falling back, and stays in
    /// the file.
    pub fn load(path: &Path) -> Settings {
        match std::fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str(&text).map(|saved| {
                let read = unread::read::<Settings>(&saved);
                (saved, read.unwrap_or_default())
            }) {
                Ok((saved, (mut s, kept))) => {
                    s.display = s.display.offered();
                    s.hands_free_hold_secs = s
                        .hands_free_hold_secs
                        .clamp(*HANDS_FREE_HOLD_SECS.start(), *HANDS_FREE_HOLD_SECS.end());
                    s.keyboard_mouse.pointer_speed = s.keyboard_mouse.pointer_speed.clamp(
                        *crate::input::km_bindings::POINTER_SPEED_RANGE.start(),
                        *crate::input::km_bindings::POINTER_SPEED_RANGE.end(),
                    );
                    s.room_dim = s.room_dim.clamp(0.0, 1.0);
                    s.house_lights.playing = s.house_lights.playing.clamp(0.0, 1.0);
                    s.house_lights.dim_secs = s
                        .house_lights
                        .dim_secs
                        .clamp(*HOUSE_LIGHTS_DIM_SECS.start(), *HOUSE_LIGHTS_DIM_SECS.end());
                    s.house_lights.film_strength = s
                        .house_lights
                        .film_strength
                        .clamp(*FILM_STRENGTH.start(), *FILM_STRENGTH.end());
                    // Saved before the global chroma key existed: its key
                    // was never chosen, so take the current default.
                    if s.default_view.key_own.is_none() {
                        s.default_view.set_key(&ViewSettings::default());
                        s.default_view.key_own = Some(false);
                    }
                    let saved_without = |at: &str, field: &str| saved[at].get(field).is_none();
                    // Saved on a PC before Automatic: the start value becomes it,
                    // and one that was chosen stays.
                    if fp_core::on_a_pc() && saved_without("display", "auto_resolution") {
                        let start = fp_core::display::Display::default().eye_resolution;
                        s.display.auto_resolution = s.display.eye_resolution == start;
                    }
                    // Saved before height existed: the right grip's up / down
                    // was free then, so it gets the new default.
                    if saved_without("default_view", "height")
                        && s.controls.right.grip_y == crate::input::bindings::AxisAction::Nothing
                    {
                        s.controls.right.grip_y = crate::input::bindings::AxisAction::Height;
                    }
                    // Saved before the control bar, the Adjust panel and the
                    // overlay started lower (and panels could be raised): one
                    // that was moved stays where it was put; one never moved
                    // takes the new place.
                    if saved_without("panel_offsets", "raised") {
                        let o = &mut s.panel_offsets;
                        let moved = |turn: [f32; 2]| turn != [0.0; 2];
                        if moved(o.bar) {
                            // The adjust panel rides on it, and stays put
                            // with it.
                            o.bar[1] += BAR_DOWN_DEG;
                        } else if moved(o.adjust) {
                            o.adjust = beside_lower_bar(o.adjust);
                        }
                        if moved(o.perf) {
                            o.raised[3] += straight_down(PERF_DISTANCE);
                        }
                    }
                    s.unread = Unread::new(&saved, &kept, &s);
                    if !s.unread.is_empty() {
                        log::info!(
                            "settings {}: kept as they are, unread: {}",
                            path.display(),
                            s.unread.names().join(", ")
                        );
                    }
                    s
                }
                Err(e) => {
                    log::warn!("settings {}: {e}; using defaults", path.display());
                    Settings::default()
                }
            },
            Err(_) => Settings::default(),
        }
    }

    /// Writes atomically (temp file + rename).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = if self.unread.is_empty() {
            serde_json::to_string_pretty(self)
        } else {
            serde_json::to_value(self).and_then(|mut v| {
                self.unread.put_back(&mut v);
                serde_json::to_string_pretty(&v)
            })
        }
        .map_err(std::io::Error::other)?;
        fp_core::files::write_atomic(path, json.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_headset_settings_go_to_the_first_profile() {
        let dir = std::env::temp_dir().join(format!("fpx-headset-{}", std::process::id()));
        let first = dir.join("settings.json");
        let mine = Settings {
            volume: 0.4,
            hardware_decoding: false,
            image_cache_mb: 77,
            ..Settings::default()
        };
        // None yet: one is made, with the headset's settings only.
        mine.save_headset(&first).unwrap();
        let saved = Settings::load(&first);
        assert_eq!((saved.hardware_decoding, saved.image_cache_mb), (false, 77));
        assert_eq!(
            saved.volume,
            Settings::default().volume,
            "a person's stays theirs"
        );
        let theirs = Settings {
            volume: 0.9,
            ..saved
        };
        theirs.save(&first).unwrap();
        let mine = Settings {
            image_cache_mb: 99,
            ..mine
        };
        mine.save_headset(&first).unwrap();
        let saved = Settings::load(&first);
        assert_eq!((saved.volume, saved.image_cache_mb), (0.9, 99));
        // One that can't be read isn't written over.
        std::fs::write(&first, "{ not json").unwrap();
        mine.save_headset(&first).unwrap();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "{ not json");
        let mut other = Settings::default();
        other.take_headset(&mine);
        assert_eq!(other.headset(), mine.headset());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_resolution_saved_on_a_pc_before_automatic_stays_only_if_chosen() {
        let dir = std::env::temp_dir().join(format!("fpx-resolution-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        let load = |display: &str| {
            std::fs::write(&file, format!(r#"{{"display": {display}}}"#)).unwrap();
            Settings::load(&file).display
        };
        let on_a_pc = fp_core::on_a_pc();
        assert_eq!(load(r#"{"eye_resolution": 3744}"#).auto_resolution, on_a_pc);
        let chosen = load(r#"{"eye_resolution": 3072}"#);
        assert_eq!(
            (chosen.eye_resolution, chosen.auto_resolution),
            (3072, false)
        );
        // Picked since, that number stays too.
        let picked = r#"{"eye_resolution": 3744, "auto_resolution": false}"#;
        assert!(!load(picked).auto_resolution);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sound_settings_reach_the_player() {
        let plain = mix::Sound::from(SoundSettings::default());
        assert_eq!(plain, mix::Sound::default());
        let saved = r#"{"sound": {"clearer_dialogue": "high", "bass": 9.0}}"#;
        let s: Settings = serde_json::from_str(saved).unwrap();
        let heard = mix::Sound {
            dialogue: mix::Dialogue::High,
            bass: BASS_MAX,
            ..plain
        };
        assert_eq!(mix::Sound::from(s.sound), heard);
    }

    #[test]
    fn a_video_keeps_its_own_sound_and_follows_the_rest() {
        let global = SoundSettings {
            clearer_dialogue: Dialogue::High,
            softer_loud_scenes: true,
            ..SoundSettings::default()
        };
        assert_eq!(global.of(&Settings::default().new_video_view()), global);
        // Saved with a video, and with one before it had any sound.
        let own = r#"{"clearer_dialogue": "off", "bass": 1.5}"#;
        let own: ViewSettings = serde_json::from_str(own).unwrap();
        let heard = SoundSettings {
            clearer_dialogue: Dialogue::Off,
            bass: 1.5,
            ..global
        };
        assert_eq!(global.of(&own), heard);
        let old: ViewSettings = serde_json::from_str(r#"{"zoom": 1.2}"#).unwrap();
        assert_eq!(global.of(&old), global);
    }

    #[test]
    fn subtitles_and_audio_follow_the_apps_language_until_one_is_picked() {
        let mut s = Settings {
            language: Some("zh-TW".into()),
            ..Settings::default()
        };
        assert_eq!(s.subtitle_language(), "zh");
        assert_eq!(s.audio_language(), None, "left to each video");
        s.audio_language = Some(AUTOMATIC.into());
        assert_eq!(s.audio_language(), Some("zh"));
        s.language = Some("de".into());
        assert_eq!(
            (s.subtitle_language(), s.audio_language()),
            ("de", Some("de"))
        );
        // Up to 0.24 a null here would lose every setting.
        let json = serde_json::to_value(&s).unwrap();
        assert!(json.get("subtitle_language").is_none());
        assert_eq!(serde_json::from_value::<Settings>(json).unwrap(), s);

        // As 0.24 saves it, picked or not: it stays.
        let saved = r#"{"language": "de", "subtitle_language": "en", "audio_language": "ja"}"#;
        let s: Settings = serde_json::from_str(saved).unwrap();
        assert_eq!(
            (s.subtitle_language(), s.audio_language()),
            ("en", Some("ja"))
        );
    }

    #[test]
    fn a_newer_versions_settings_survive_an_older_one() {
        use crate::input::bindings::AxisAction;
        let dir = std::env::temp_dir().join(format!("fp-newer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut mine = Settings {
            volume: 0.25,
            seek_step: 30.0,
            ..Settings::default()
        };
        mine.controls.left.stick_x = AxisAction::Nothing;
        mine.save(&path).unwrap();
        let read = |path: &Path| -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        let mut newer = read(&path);
        newer["subtitles"] = "karaoke".into();
        newer["controls"]["right"]["grip_y"] = "juggle".into();
        newer["scent"] = serde_json::json!({"on": true});
        std::fs::write(&path, newer.to_string()).unwrap();

        let mut s = Settings::load(&path);
        assert_eq!((s.volume, s.seek_step), (0.25, 30.0));
        assert_eq!(s.controls.left.stick_x, AxisAction::Nothing);
        assert_eq!(s.subtitles, SubtitleMode::default());
        s.volume = 0.5;
        s.save(&path).unwrap();
        let after = read(&path);
        assert_eq!(after["volume"], 0.5);
        for at in ["/subtitles", "/controls/right/grip_y", "/scent"] {
            assert_eq!(after.pointer(at), newer.pointer(at), "{at}");
        }

        s.subtitles = SubtitleMode::Always;
        s.save(&path).unwrap();
        assert_eq!(read(&path)["subtitles"], "always", "chosen here since");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stepping_frames_and_a_chosen_nothing_survive_every_start() {
        use crate::input::bindings::AxisAction;

        let dir = std::env::temp_dir().join(format!("fp-frames-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        for (saved, on_the_grip) in [
            // Before frames could be stepped.
            (r#"{"grip_x": "nothing"}}"#, AxisAction::Frames),
            // 0.25.0-beta.4, which put the old default back as it saved.
            (
                r#"{"grip_x": "nothing"}, "steps_frames": true}"#,
                AxisAction::Frames,
            ),
            (
                r#"{"grip_x": "nothing"}, "steps_frames": false}"#,
                AxisAction::Nothing,
            ),
            (r#"{"grip_x": "zoom"}}"#, AxisAction::Zoom),
        ] {
            let saved = format!(r#"{{"controls": {{"right": {saved}}}"#);
            std::fs::write(&path, &saved).unwrap();
            for start in 1..=3 {
                let s = Settings::load(&path);
                assert_eq!(
                    s.controls.right.grip_x, on_the_grip,
                    "start {start}: {saved}"
                );
                s.save(&path).unwrap();
                let json = std::fs::read_to_string(&path).unwrap();
                assert!(!json.contains("\"frames\""), "{json}");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn presets_get_free_names_and_next_goes_round() {
        let mut s = Settings::default();
        let view = |zoom| ViewSettings {
            zoom,
            ..ViewSettings::default()
        };
        assert_eq!(s.next_preset(None), None);
        let first = s.add_preset(view(1.2), None).unwrap();
        let second = s.add_preset(view(1.5), None).unwrap();
        assert_ne!(first, second);
        s.presets.remove(0);
        assert_eq!(
            s.add_preset(view(2.0), None),
            Some(first),
            "a freed name is reused"
        );
        // Next: after the one matching, round to the first, the first when
        // none matches.
        assert_eq!(s.next_preset(Some(0)), Some(1));
        assert_eq!(s.next_preset(Some(1)), Some(0));
        assert_eq!(s.next_preset(None), Some(0));
        while s.add_preset(view(1.0), None).is_some() {}
        assert_eq!(s.presets.len(), MAX_PRESETS);
    }

    #[test]
    fn play_all_limits_default_and_round_trip_per_source() {
        let mut settings: Settings = serde_json::from_str(r#"{"volume": 0.25}"#).unwrap();
        assert_eq!(settings.volume, 0.25);
        assert_eq!(settings.play_all_limit("webdav"), Some(300));
        let saved = serde_json::to_value(&settings).unwrap();
        assert!(saved.get("play_all_limits").is_none());

        settings.set_play_all_limit("webdav", Some(128));
        settings.set_play_all_limit("smb", None);
        let saved = serde_json::to_value(&settings).unwrap();
        assert_eq!(saved["play_all_limits"]["webdav"], 128);
        assert!(saved["play_all_limits"].get("smb").unwrap().is_null());
        let mut restored: Settings = serde_json::from_value(saved).unwrap();
        assert_eq!(restored.play_all_limit("webdav"), Some(128));
        assert_eq!(restored.play_all_limit("smb"), None);
        assert_eq!(restored.play_all_limit("unknown"), Some(300));

        restored.set_play_all_limit("webdav", Some(DEFAULT_PLAY_ALL_LIMIT));
        restored.clear_play_all_limit("smb");
        assert!(restored.play_all_limits.is_empty());
    }

    #[test]
    fn a_server_librarys_order_is_kept_per_library() {
        use fp_sources::CatalogSort;
        let mut settings = Settings::default();
        assert_eq!(settings.server_sort("plex", "1"), ServerSort::default());
        let saved = serde_json::to_value(&settings).unwrap();
        assert!(saved.get("server_sorts").is_none());

        let watched = ServerSort {
            by: CatalogSort::LastWatched,
            descending: true,
        };
        let from_z = ServerSort {
            by: CatalogSort::Name,
            descending: true,
        };
        settings.set_server_sort("plex", "1", watched);
        settings.set_server_sort("plex", "2", from_z);
        settings.set_server_sort("emby", "1", from_z);
        let mut s: Settings =
            serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
        assert_eq!(s.server_sort("plex", "1"), watched);
        assert_eq!(s.server_sort("plex", "2"), from_z);
        assert_eq!(s.server_sort("plex", "3"), ServerSort::default());

        s.clear_server_sorts("plex");
        assert_eq!(s.server_sort("plex", "1"), ServerSort::default());
        assert_eq!(s.server_sort("emby", "1"), from_z);
        s.set_server_sort("emby", "1", ServerSort::default());
        assert!(s.server_sorts.is_empty());
    }

    #[test]
    fn queue_all_is_on_until_turned_off_for_a_source() {
        let mut settings = Settings::default();
        assert!(settings.queue_all("smb"));
        let saved = serde_json::to_value(&settings).unwrap();
        assert!(saved.get("queue_all_off").is_none());

        settings.set_queue_all("smb", false);
        let restored: Settings =
            serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
        assert!(!restored.queue_all("smb"));
        assert!(restored.queue_all("webdav"));

        settings.set_queue_all("smb", true);
        assert!(settings.queue_all_off.is_empty());
    }

    #[test]
    fn a_zero_play_all_limit_falls_back_to_the_default() {
        let settings: Settings =
            serde_json::from_str(r#"{"play_all_limits": {"webdav": 0}}"#).unwrap();
        assert_eq!(settings.play_all_limit("webdav"), Some(300));
    }

    #[test]
    fn a_hold_time_too_short_to_use_loads_as_the_shortest() {
        let dir = std::env::temp_dir().join(format!("fp-hold-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"hands_free": true, "hands_free_hold_secs": 0}"#).unwrap();
        let s = Settings::load(&path);
        assert!(s.hands_free);
        assert_eq!(s.hands_free_hold_secs, *HANDS_FREE_HOLD_SECS.start());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn moved_controls_stay_put_when_they_start_lower() {
        let dir = std::env::temp_dir().join(format!("fp-bar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let load = |json: &str| {
            std::fs::write(&path, json).unwrap();
            Settings::load(&path).panel_offsets
        };
        // Moved 16° down under the old place: 2° down from the new one, and
        // an adjust panel moved beside it, riding on it, stays put with it.
        let o = load(r#"{"panel_offsets": {"bar": [-0.8, -16.0], "adjust": [3.0, 1.0]}}"#);
        assert_eq!(
            (o.bar, o.adjust, o.raised),
            ([-0.8, -2.0], [3.0, 1.0], [0.0; 4])
        );
        // An Adjust panel moved beside a bar that wasn't is seen from the
        // lower bar now, from where it is; a moved overlay goes back up as far
        // as the overlay went down.
        let o = load(r#"{"panel_offsets": {"adjust": [3.0, 1.0], "perf": [0.0, -4.0]}}"#);
        assert_eq!((o.bar, o.perf), ([0.0; 2], [0.0, -4.0]));
        assert_eq!(o.raised, [0.0, 0.0, 0.0, straight_down(PERF_DISTANCE)]);
        let seen = |down: f32, [yaw, pitch]: [f32; 2]| {
            use glam::{Quat, Vec3};
            Quat::from_rotation_x(-down.to_radians())
                * Quat::from_rotation_y((yaw - ADJUST_BESIDE_DEG).to_radians())
                * Quat::from_rotation_x(pitch.to_radians())
                * Vec3::NEG_Z
        };
        let (was, now) = (seen(0.0, [3.0, 1.0]), seen(BAR_DOWN_DEG, o.adjust));
        assert!(was.abs_diff_eq(now, 1e-5), "{was} {now}");
        // Never moved: the new places.
        let o = load(r#"{"panel_offsets": {"bar": [0.0, 0.0]}}"#);
        assert_eq!(o, PanelOffsets::default());
        assert_eq!(load("{}"), PanelOffsets::default());
        // Saved since: as they are.
        let since = r#"{"panel_offsets": {"bar": [0.0, -5.0], "perf": [0.0, -4.0], "raised": [0, 0, 0, 0]}}"#;
        let o = load(since);
        assert_eq!(
            (o.bar, o.perf, o.raised),
            ([0.0, -5.0], [0.0, -4.0], [0.0; 4])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn house_lights_load_within_their_sliders() {
        let dir = std::env::temp_dir().join(format!("fp-lights-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{"room_dim": 2, "house_lights": {"playing": 2, "dim_secs": 0, "film_strength": 9}}"#,
        )
        .unwrap();
        let s = Settings::load(&path);
        assert_eq!(s.room_dim, 1.0);
        assert_eq!(s.house_lights.playing, 1.0);
        assert_eq!(s.house_lights.dim_secs, *HOUSE_LIGHTS_DIM_SECS.start());
        assert_eq!(s.house_lights.film_strength, *FILM_STRENGTH.end());
        // Saved before they existed: as the room was lit then.
        std::fs::write(&path, "{}").unwrap();
        let s = Settings::load(&path);
        assert_eq!(
            (s.house_lights.playing, s.house_lights.dim_secs),
            (1.0, 1.4)
        );
        assert_eq!(s.house_lights.film_light(), 1.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_paused_history_starts_again_with_the_app() {
        let s = Settings {
            history_paused: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&s).unwrap();
        assert!(!json.contains("history_paused"), "never saved");
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert!(!loaded.history_paused);
    }

    #[test]
    fn sound_plays_through_the_output_picked_or_the_device_typed_before() {
        let alsa = |device: &str| Backend::Alsa {
            device: device.into(),
            latency_ms: 40,
        };
        assert_eq!(Settings::default().audio_backend(), alsa("default"));
        // From when the device was typed.
        let mut s: Settings = serde_json::from_str(r#"{"audio_device": "hw:1"}"#).unwrap();
        assert_eq!(s.audio_backend(), alsa("hw:1"));
        s.audio_output = Some(AudioOutput {
            name: "usb".into(),
            description: "Headphones".into(),
        });
        let s: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        let usb = Backend::Output {
            name: "usb".into(),
            latency_ms: 40,
        };
        assert_eq!(s.audio_backend(), usb);
    }

    #[test]
    fn round_trip_and_partial_files() {
        let dir = std::env::temp_dir().join(format!("fp-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut s = Settings {
            volume: 0.5,
            ..Default::default()
        };
        s.haptic_devices.push(HapticDeviceConfig::Tcode {
            endpoint: "tcp://10.0.0.2:8000".into(),
        });
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        // Source PINs are only written once one is set.
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("source_pins")
        );
        s.source_pins.insert("nas".into(), crate::pin::hash("2468"));
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        std::fs::write(&path, r#"{"volume": 0.25}"#).unwrap();
        let p = Settings::load(&path);
        assert_eq!(p.volume, 0.25);
        assert_eq!(p.seek_step, 10.0);
        assert!(!p.haptics_enabled, "haptics stay off until turned on");
        assert!(!p.head_points(), "and pointing with the head");
        assert_eq!(p.environment(), BackgroundEnvironment::Aurora);
        // One chosen stays chosen.
        std::fs::write(&path, r#"{"default_view": {"environment": "colour"}}"#).unwrap();
        assert_eq!(
            Settings::load(&path).environment(),
            BackgroundEnvironment::Colour
        );
        let mut cinema = Settings::default();
        assert_eq!(cinema.cinema_row(CinemaRoom::Luxe), DEFAULT_CINEMA_ROW);
        assert_eq!(cinema.cinema_row(CinemaRoom::Grand), DEFAULT_GRAND_ROW);
        cinema.set_environment(BackgroundEnvironment::Classic);
        cinema.set_cinema_row(CinemaRoom::Classic, 5);
        cinema.set_cinema_row(CinemaRoom::Grand, 9);
        cinema.set_cinema_curvature(0.5);
        cinema.set_screen_size(3);
        cinema.set_seat_distance(4.0);
        cinema.save(&path).unwrap();
        let cinema = Settings::load(&path);
        assert_eq!(cinema.environment(), BackgroundEnvironment::Classic);
        assert_eq!(cinema.cinema_row(CinemaRoom::Luxe), 5, "one for both");
        assert_eq!(cinema.cinema_row(CinemaRoom::Grand), 9, "and its own");
        assert_eq!(cinema.cinema_curvature(), 0.5);
        let view = cinema.new_video_view();
        assert_eq!(view.environment, BackgroundEnvironment::UseGlobal);
        assert_eq!(view.cinema_row, None, "a new video follows the global row");
        assert_eq!(view.grand_row, None);
        assert_eq!(view.cinema_curvature, None, "and the global curve");
        assert_eq!(view.screen_size, None, "and the global screen size");
        assert_eq!(view.seat_distance, None, "and the global seat distance");
        let yellow = Settings {
            default_view: ViewSettings {
                subtitle_colour: Some([1.0, 1.0, 0.0]),
                ..ViewSettings::default()
            },
            ..Settings::default()
        };
        assert_eq!(
            yellow.new_video_view().subtitle_colour,
            None,
            "and the subtitle colour"
        );
        assert_eq!(p.default_format, fp_core::format::VideoFormat::FALLBACK);
        assert_eq!(p.fisheye_presets, FISHEYE_PRESETS);
        assert_eq!(p.fisheye_start, FISHEYE_START);
        // Saved before the global chroma key: the old green default goes.
        std::fs::write(
            &path,
            r#"{"default_view": {"zoom": 1.5, "key_color": [0.0, 1.0, 0.0]}}"#,
        )
        .unwrap();
        let p = Settings::load(&path);
        assert_eq!(p.default_view.zoom, 1.5);
        assert_eq!(p.default_view.key_color, ViewSettings::default().key_color);
        assert_eq!(p.default_view.key_own, Some(false));
        // Saved before height: the right grip's free up / down gets it; one
        // set to nothing since stays so.
        let old =
            r#"{"default_view": {"zoom": 1.0}, "controls": {"right": {"grip_y": "nothing"}}}"#;
        std::fs::write(&path, old).unwrap();
        let height = crate::input::bindings::AxisAction::Height;
        assert_eq!(Settings::load(&path).controls.right.grip_y, height);
        let mut s = Settings::default();
        s.controls.right.grip_y = crate::input::bindings::AxisAction::Nothing;
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        std::fs::write(&path, "garbage").unwrap();
        assert_eq!(Settings::load(&path).volume, 1.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_preset_keeps_what_its_video_followed_settings_for() {
        use BackgroundEnvironment::{Aurora, Classic};
        let mut s = Settings {
            default_view: ViewSettings {
                environment: Classic,
                cinema_row: Some(4),
                ..Default::default()
            },
            ..Settings::default()
        };
        s.screen_glow.on = false;
        // The video follows Settings in everything but its brightness.
        let video = ViewSettings {
            brightness: 0.2,
            ..Default::default()
        };
        let name = s.add_preset(s.settled(&video), None);
        assert!(name.is_some());
        assert_eq!(
            s.matching_preset(&video, None, true),
            Some(0),
            "the video it was saved from has all of it"
        );

        s.default_view.environment = Aurora;
        s.default_view.cinema_row = Some(1);
        s.screen_glow.on = true;
        s.house_lights.playing = 0.0;
        s.house_lights.film = false;
        assert_eq!(s.matching_preset(&video, None, true), None);
        let other = s.presets[0].view_for(&ViewSettings::default(), true);
        assert_eq!((other.environment, other.cinema_row), (Classic, Some(4)));
        assert_eq!((other.screen_glow, other.brightness), (Some(false), 0.2));
        let lights = s.house_lights.of(&other);
        assert_eq!((lights.playing, lights.film_light()), (1.0, 1.0));
        assert_eq!(s.matching_preset(&other, None, true), Some(0));
        let seen = s.settled(&other);
        assert_eq!(s.settled(&seen), seen, "nothing left to follow");
    }

    #[test]
    fn the_next_preset_gets_past_two_that_look_the_same() {
        let mut s = Settings::default();
        let follows = ViewSettings::default();
        let own = s.settled(&follows);
        assert_ne!(follows, own);
        for view in [follows, own] {
            s.add_preset(view, None);
        }
        for i in [0, 1] {
            let view = s.presets[i].view;
            assert_eq!(s.matching_preset(&view, None, true), Some(i));
        }
    }

    #[test]
    fn fisheye_presets_stay_in_order_without_repeats() {
        let mut presets = FISHEYE_PRESETS.to_vec();
        add_fisheye_preset(&mut presets, 129.6);
        add_fisheye_preset(&mut presets, 190.2);
        assert_eq!(presets, [130.0, 180.0, 190.0, 200.0, 220.0]);
        for angle in [140.0, 150.0, 160.0, 170.0, 250.0] {
            add_fisheye_preset(&mut presets, angle);
        }
        assert_eq!(presets.len(), MAX_FISHEYE_PRESETS);
        assert!(!presets.contains(&250.0), "full: {presets:?}");
    }

    #[test]
    fn removing_the_preset_fisheye_starts_at_moves_it_nearest_180() {
        let mut s = Settings {
            fisheye_start: 200.0,
            ..Settings::default()
        };
        s.remove_fisheye_preset(1); // 190°: not where it starts
        assert_eq!((s.fisheye_start, s.fisheye_presets.len()), (200.0, 3));
        s.remove_fisheye_preset(1); // 200°
        assert_eq!(s.fisheye_start, 180.0);
        s.remove_fisheye_preset(0); // 180°, leaving 220°
        assert_eq!(s.fisheye_start, 220.0);
        s.remove_fisheye_preset(0);
        assert_eq!(s.fisheye_start, FISHEYE_START, "none left");
        assert!(s.fisheye_presets_changed());
        s.reset_fisheye_presets();
        assert!(!s.fisheye_presets_changed());

        // Two as near: the smaller.
        s.fisheye_presets = vec![170.0, 180.0, 190.0];
        s.remove_fisheye_preset(1);
        assert_eq!(s.fisheye_start, 170.0);
    }
}
