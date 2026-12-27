//! The media currently open: player, format, adjustments, scripts,
//! subtitles and markers, plus progress bookkeeping in the library.

use crate::wording::fmt_time;
pub mod audio_track;
pub mod file_tracks;
#[cfg(test)]
mod hls_tests;
pub mod loop_part;
pub mod queue;
pub mod shuffle;
pub mod skips;
pub mod styled_subtitles;
pub mod subtitles;
pub mod trickplay;
pub mod watch;

use crate::services::{OpenError, Opener};
use crate::settings::Settings;
use file_tracks::FileTracks;
use fp_core::PlaybackStatus;
use fp_core::format::{self, ContainerHints, DetectedFormat, Evidence, VideoFormat};
use fp_core::source::{Entry, EntryKind, ServerView, SubtitleFile};
use fp_core::sync::lock;
use fp_core::time::now_ms;
use fp_core::view::{BackgroundEnvironment, ViewSettings};
use fp_haptics::{Axis, Heatmap, Script};
use fp_library::{Library, MediaId, SessionId, TimedTrack};
use fp_media::thumb::{Crop, Grabber};
use fp_media::{Player, PlayerConfig, PlayerState, StreamInfo};
use fp_sources::sidecar::subtitle_file;
use fp_sources::urlutil::last_segment;
use fp_sources::{Source, TranscodeTarget};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use subtitles::Pick;
use watch::{Reports, Watch};

#[derive(Clone, Debug, Default)]
pub struct OpenRequest {
    pub location: String,
    pub source_id: Option<String>,
    /// The browse entry, when opened from a source (carries feed metadata).
    pub entry: Option<Entry>,
    /// The library record's title, when opened from the library.
    pub title: Option<String>,
    /// Start here instead of the saved resume position.
    pub start_at: Option<f64>,
    /// The file as it is, or transcoded by the server.
    pub quality: Quality,
    /// What to ask the server to transcode the file to
    /// ([`TranscodeTarget::id`]): what [`Quality::Transcode`] names, or
    /// what Automatic fell back to.
    pub transcode: Option<String>,
    /// Stable original server track IDs, rather than transcoded stream indexes.
    pub source_audio: Option<String>,
    /// "0" explicitly disables server subtitles.
    pub source_subtitle: Option<String>,
    /// The tracks picked for it, read only when the library has no row that
    /// keeps them.
    pub picked: fp_library::PickedTracks,
    /// Keep the current pause state while changing quality or server tracks.
    pub paused: bool,
    /// Another device cast it: nothing of it is kept, and nothing kept of
    /// the same address is used.
    pub cast: bool,
    /// Set once nobody waits for it to open any more. Only for cast videos:
    /// anything else is tried again another way when it doesn't open.
    pub stop: Arc<AtomicBool>,
}

/// How far a track can be moved either way, in milliseconds.
pub const MAX_DELAY_MS: i32 = 10_000;

/// Seconds short of the player's read-ahead that subtitles inside the video
/// may be moved earlier, so each is decoded before it is due.
const EMBEDDED_LEAD_MARGIN: f64 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    Audio,
    Subtitles,
}

/// What moving the playing audio or the subtitles showing moves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Timing {
    /// A track whose timing is kept with the video.
    Kept(TimedTrack),
    /// A downloaded subtitle, which keeps its own.
    Download,
    /// Subtitles the server draws into the picture.
    InPicture,
    /// No audio, or no subtitles showing.
    Nothing,
}

/// Whether the file plays as it is or the server transcodes it, as the
/// Quality list in the audio and subtitles picker offers them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    /// The file; when it can't play here, the server transcodes it to the
    /// tallest height it offers, at the data rate that suits it.
    #[default]
    Automatic,
    /// The file, whatever happens.
    Original,
    /// The server transcodes it to this [`TranscodeTarget::id`].
    Transcode(String),
}

impl OpenRequest {
    /// Opens the video of a library row.
    pub fn of_record(r: &fp_library::MediaRecord) -> OpenRequest {
        OpenRequest {
            location: r.location.clone(),
            source_id: (!r.source_id.is_empty()
                && !fp_core::local::is_path(&r.location)
                && !r.location.starts_with(fp_core::volume::SCHEME))
            .then(|| r.source_id.clone()),
            entry: None,
            title: Some(r.title.clone()),
            start_at: None,
            ..Default::default()
        }
    }

    /// Opens a media server's `item`, from where the server has it watched to
    /// unless `from_start`.
    pub fn of_item(source: &str, item: &fp_sources::CatalogItem, from_start: bool) -> OpenRequest {
        OpenRequest {
            location: item.location.clone(),
            source_id: Some(source.to_string()),
            entry: Some(item.to_entry()),
            title: None,
            start_at: if from_start {
                Some(0.0)
            } else {
                (item.position > 1.0).then_some(item.position)
            },
            ..Default::default()
        }
    }

    /// Opens a feed's `scene`.
    pub fn of_scene(
        source: &str,
        scene: &fp_sources::FeedScene,
        start_at: Option<f64>,
    ) -> OpenRequest {
        OpenRequest {
            location: scene.url.clone(),
            source_id: Some(source.to_string()),
            entry: Some(scene.to_entry()),
            title: None,
            start_at,
            ..Default::default()
        }
    }

    /// The source its video is opened through, each time.
    pub(crate) fn opened_through(&self) -> Option<String> {
        match self.cast {
            true => Some(crate::services::WEB.into()),
            false => self.source_id.clone(),
        }
    }

    /// A persistent resource can only be opened through its embedded owner.
    pub(crate) fn bound_source_id(&self) -> Result<Option<String>, String> {
        if !fp_sources::is_source_location(&self.location) {
            return Ok(self.source_id.clone());
        }
        let owner = fp_sources::location_owner(&self.location).ok_or(tr!("open-no-source"))?;
        if self.source_id.as_deref().is_some_and(|id| id != owner) {
            return Err(tr!("open-no-source").into());
        }
        Ok(Some(owner))
    }

    /// What to call the video while it opens: the entry's or the record's
    /// title, else its file name.
    pub fn shown_title(&self) -> String {
        self.entry
            .as_ref()
            .map(|e| e.name.clone())
            .or_else(|| self.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| title_from_name(&last_segment(&self.location)))
    }
}

pub struct Playback {
    pub player: Player,
    pub request: OpenRequest,
    pub title: String,
    pub record_id: Option<MediaId>,
    /// Its stars, 0 for none: its server's where that takes new ones, else
    /// the library's.
    pub rating: u8,
    session: Option<SessionId>,
    pub format: VideoFormat,
    pub evidence: Evidence,
    /// Format the file would have without the user's override.
    pub detected: DetectedFormat,
    pub settings: ViewSettings,
    /// Adjustments differ from what is saved for this video.
    pub settings_dirty: bool,
    /// What is saved for this video (the Passthrough tab saves its part
    /// at once, the rest only with Save).
    saved_settings: ViewSettings,
    /// The chroma key changed and is not saved yet (see [`Self::save_key`]),
    /// and when it was last saved: slider drags save twice a second.
    key_pending: bool,
    key_saved_at: Instant,
    pub backdrop: BackdropSearch,
    /// Looks for the format in the picture, for a video little but its shape
    /// identifies. None once it has, and for another video track than the
    /// file's own, as the library keeps only that one's format.
    format_search: Option<SecondReader<DetectedFormat>>,
    /// No colour is known for this video's chroma key, so it starts with the
    /// one found in it: neither it nor its server had one when opened, and
    /// none was picked since.
    colour_open: bool,
    /// How far apart the lenses that filmed it were, metres, if its server
    /// says.
    pub lens_spacing: Option<f32>,
    pub heatmap: Option<Heatmap>,
    pub markers: Vec<Marker>,
    pub(crate) trickplay: Option<trickplay::Preview>,
    pub subtitle_files: Vec<SubtitleFile>,
    pub active_subtitle_file: Option<usize>,
    pub managed_subtitles: Vec<fp_library::UserSubtitle>,
    pub subtitle_signature: fp_library::OriginalSubtitleSignature,
    /// The subtitles Subtitles on / off last turned off, to turn back on.
    pub last_subtitles: Option<Pick>,
    /// [`Settings::audio_delay_ms`], put on the player with its track's own.
    pub audio_delay_ms: i32,
    /// The video track, audio and subtitles picked for this video in the
    /// player (see [`Self::save_tracks`]).
    pub picked: fp_library::PickedTracks,
    pub script_count: usize,
    last_save: Instant,
    pub notice: Option<Notice>,
    /// This open already tried freeing the hardware decoder: don't offer it
    /// a second time if decoding still went to software.
    pub after_free_decoder: bool,
    /// Free decoder showed, and was weighed up once for freeing it
    /// automatically (see [`Self::take_free_offer`]).
    free_offer_taken: bool,
    /// Last decoding check: when, and the player's stall and frame counts.
    decode_check: (Instant, u64, u64, u64),
    /// Damaged stretches jumped over so far, and the seconds of video they
    /// held in all, for the notice.
    damaged_jumps: u64,
    damaged_skipped: f64,
    /// When the jump over a damaged stretch now under way began.
    skipping_since: Option<Instant>,
    /// Tells the server the video came from how watching it goes.
    watch: Option<Watch>,
    /// A download's: the session its server is being asked for.
    pending_watch: Option<PendingWatch>,
    reports: Reports,
    /// It plays from its download.
    pub downloaded: bool,
    /// Read over a network, as a transcode always is.
    pub streams: bool,
    /// Nothing but the player should read it: see [`ByteSource::one_reader`].
    ///
    /// [`ByteSource::one_reader`]: fp_core::ByteSource::one_reader
    pub one_reader: bool,
    /// What the server can transcode the video to, tallest first.
    pub targets: Vec<TranscodeTarget>,
    /// What the server is transcoding it to; `None` for the file as it is.
    pub transcoding: Option<TranscodeTarget>,
    pub source_tracks: Vec<fp_sources::PlaybackTrack>,
    /// The file's own tracks, while Jellyfin or Emby transcodes it.
    pub file_tracks: Option<FileTracks>,
    /// Skip intro, Skip credits and Up next as it plays.
    pub skips: skips::Skips,
    pub part: loop_part::LoopPart,
}

/// What a video keeps when it opens again as it plays, for another quality,
/// track or decoder, though none of it is saved with it.
pub struct Kept {
    part: loop_part::LoopPart,
    skips: skips::Skips,
    speed: f64,
    /// Where a flat screen was moved to; none for a 180°/360° picture, whose
    /// turn is one of its adjustments.
    place: Option<[f32; 2]>,
    /// Adjustments that aren't saved, with [`Playback::colour_open`].
    unsaved: Option<(ViewSettings, bool)>,
    last_subtitles: Option<fp_library::PickedSubtitles>,
}

/// What [`Playback::next_audio`] found, and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NextAudio {
    Stream(usize, String),
    /// One the server puts in the stream it transcodes, by its id.
    Source(String, String),
}

/// The one after the one that is `on`, the first after the last. None with
/// fewer than two.
fn after<T>(items: &[T], on: impl Fn(&T) -> bool) -> Option<&T> {
    let next = items.iter().position(on).map_or(0, |i| i + 1);
    items
        .get(next % items.len().max(1))
        .filter(|_| items.len() > 1)
}

/// The size, each way, the backdrop's picture is scaled to fit: plenty of
/// samples to tell a backdrop, cheap to decode into.
const BACKDROP_PICTURE: u32 = 160;

/// Where the search for a video's backdrop colour has got to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Backdrop {
    /// Not started yet, or its picture is being decoded.
    Looking,
    /// Its colour at full strength ([`fp_render::backdrop::pure`]).
    Found([f32; 3]),
    /// The middle of the video shows none.
    NotFound,
}

/// A second reader of the file playback opened (for a transcode, the
/// original), which answers one question about the video's pictures on a
/// thread of its own.
struct SecondReader<T> {
    source_id: Option<String>,
    location: String,
    /// The video stream to look in; None is the file's own choice.
    video: Option<usize>,
    answer: Option<mpsc::Receiver<Option<T>>>,
    /// Stops its reads when the video closes.
    stop: Arc<AtomicBool>,
}

impl<T: Send + 'static> SecondReader<T> {
    fn new(source_id: Option<String>, location: String, video: Option<usize>) -> SecondReader<T> {
        SecondReader {
            source_id,
            location,
            video,
            answer: None,
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Starts looking for `what` with `find`, given the file open and its
    /// length. `duration` stands in when the file doesn't say how long it
    /// is.
    fn start(
        &mut self,
        opener: Arc<Opener>,
        duration: f64,
        what: &'static str,
        find: fn(&mut Grabber, f64) -> fp_media::Result<Option<T>>,
    ) {
        let (tx, rx) = mpsc::channel();
        let (source_id, location, video, stop) = (
            self.source_id.clone(),
            self.location.clone(),
            self.video,
            self.stop.clone(),
        );
        // Without a thread its sender is gone, which answers None.
        self.answer = Some(rx);
        let spawned = std::thread::Builder::new()
            .name(what.into())
            .spawn(move || {
                crate::services::prober::background();
                let began = Instant::now();
                let look = || -> Result<Option<T>, String> {
                    let src = opener.open_in(source_id.as_deref(), &location)?;
                    let mut grabber = Grabber::open(src, &last_segment(&location), stop)
                        .map_err(|e| e.to_string())?;
                    grabber.pick_video(video);
                    let length = Some(grabber.info().duration)
                        .filter(|d| *d > 0.0)
                        .unwrap_or(duration);
                    find(&mut grabber, length).map_err(|e| e.to_string())
                };
                let found = look().unwrap_or_else(|e| {
                    log::warn!("looking for the {what} of {location}: {e}");
                    None
                });
                log::info!(
                    "{what} search: {:.2} s, {}",
                    began.elapsed().as_secs_f64(),
                    if found.is_some() { "found" } else { "none" }
                );
                let _ = tx.send(found);
            });
        if let Err(e) = spawned {
            log::warn!("looking for the {what}: {e}");
        }
    }

    fn started(&self) -> bool {
        self.answer.is_some()
    }

    /// What it found, once, when it has finished.
    fn poll(&mut self) -> Option<Option<T>> {
        let found = match self.answer.as_ref()?.try_recv() {
            Ok(found) => found,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        self.answer = None;
        Some(found)
    }
}

impl<T> Drop for SecondReader<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// The search for a video's backdrop colour, the colour its chroma key
/// starts with: the keyframe in the middle of the video, so a studio's
/// intro doesn't decide it.
pub struct BackdropSearch {
    reader: SecondReader<[f32; 3]>,
    pub state: Backdrop,
}

impl BackdropSearch {
    pub fn new(
        source_id: Option<String>,
        location: String,
        video: Option<usize>,
    ) -> BackdropSearch {
        BackdropSearch {
            reader: SecondReader::new(source_id, location, video),
            state: Backdrop::Looking,
        }
    }

    /// Starts the search, once.
    pub fn start(&mut self, opener: Arc<Opener>, duration: f64) {
        if !self.reader.started() && self.state == Backdrop::Looking {
            self.reader
                .start(opener, duration, "backdrop", middle_backdrop);
        }
    }

    /// Takes the search's answer once it has one.
    pub fn poll(&mut self) {
        self.state = match self.reader.poll() {
            None => return,
            Some(Some(c)) => {
                let pure = fp_render::backdrop::pure(c);
                log::info!("the video's backdrop is sRGB {c:.2?}, keyed as {pure:.2?}");
                Backdrop::Found(pure)
            }
            Some(None) => Backdrop::NotFound,
        };
    }
}

/// The backdrop in the keyframe at the middle of a video `length` seconds
/// long.
fn middle_backdrop(grabber: &mut Grabber, length: f64) -> fp_media::Result<Option<[f32; 3]>> {
    // A still or a moment's clip has no middle to seek to.
    let middle = if length > 1.0 { length / 2.0 } else { 0.0 };
    let picture = grabber.grab(middle, BACKDROP_PICTURE, BACKDROP_PICTURE, Crop::Full)?;
    Ok(fp_render::backdrop::find(&picture.pixels))
}

/// The result of opening on a background thread.
pub struct Opened {
    pub playback: Playback,
    pub scripts: Vec<(Axis, Script)>,
    /// Where the video was before its file was renamed, moved or replaced
    /// ([`crate::services::follow`]).
    pub were: Vec<String>,
}

fn title_from_name(name: &str) -> String {
    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name);
    stem.replace(['_', '.'], " ").trim().to_string()
}

/// The format a source declared for a video: on the browse entry, or, when
/// opened from the library or home (no entry), as saved in its record. A
/// DeoVR scene's `_LR_ALPHA.json` name alone makes a flat screen of a
/// fisheye passthrough video: mask in the corners, no height or forward.
fn declared_format(
    entry: Option<&Entry>,
    record: Option<&fp_library::MediaRecord>,
) -> Option<VideoFormat> {
    entry.and_then(|e| e.format).or_else(|| {
        record
            .filter(|r| r.detected.evidence == Evidence::Metadata)
            .map(|r| r.detected.format)
    })
}

/// What is saved with a video: not where a flat screen was moved to, as it
/// opens where the browse panel is. A 180°/360° picture keeps its turn.
fn kept_with_video(mut s: ViewSettings, format: VideoFormat) -> ViewSettings {
    if format.projection == format::Projection::Flat {
        s.yaw = 0.0;
        s.pitch = 0.0;
    }
    s
}

/// The adjustments a video with none saved starts with: `view`, and the
/// chroma key its server asks for (`told`), unless it has its own mask.
/// True when the key's colour is still to be found in the picture.
fn starting_view(mut view: ViewSettings, told: &ServerView) -> (ViewSettings, bool) {
    if !told.chroma_key || told.masked {
        return (view, false);
    }
    view.chroma_key = true;
    view.key_own = Some(true);
    if let Some(c) = told.key_color {
        view.key_color = fp_render::backdrop::pure(c);
    }
    (view, told.key_color.is_none())
}

/// Opens media; blocking (network probing), so run it on a job thread. A
/// video whose file is gone opens from where that is now, if it is found.
pub fn open(
    req: OpenRequest,
    opener: &Opener,
    library: &Library,
    settings: &Settings,
    reports: &Reports,
) -> Result<Opened, String> {
    let asked = req.clone();
    open_request(req, None, opener, library, settings, reports)
        .or_else(|e| {
            let Some((was, entry)) = e
                .gone
                .then(|| crate::services::follow::find(opener, library, &asked))
                .flatten()
            else {
                return Err(e);
            };
            log::info!("gone from where it was: opening {}", entry.location);
            let now = OpenRequest {
                location: entry.location.clone(),
                entry: Some(entry),
                // The other file's tracks.
                source_audio: None,
                source_subtitle: None,
                ..asked
            };
            open_request(now, Some(was), opener, library, settings, reports)
        })
        .map_err(|e| e.message)
}

/// Opens `req` where it says. `was`: the video asked for, whose file is gone
/// and which `req` was found to be.
fn open_request(
    mut req: OpenRequest,
    was: Option<MediaId>,
    opener: &Opener,
    library: &Library,
    settings: &Settings,
    reports: &Reports,
) -> Result<Opened, OpenError> {
    req.source_id = req.bound_source_id()?;
    let legacy_record = (!req.cast && !fp_sources::is_source_location(&req.location))
        .then(|| library.get_by_location(&req.location).ok().flatten())
        .flatten()
        .filter(|record| req.source_id.as_deref() == Some(record.source_id.as_str()));
    let name = last_segment(&req.location);
    let source = req.source_id.as_deref().and_then(|id| opener.source(id));
    // A video downloaded plays from its file at once: its server, which may
    // be out of reach, is asked nothing first.
    let download = downloaded(library, source.as_deref(), &req.location);
    if let Some((location, _)) = &download {
        log::info!("{location}: playing its download");
    }
    // Feeds may need a details call to get the stream URL and metadata.
    let entry = match (&req.entry, &source) {
        _ if download.is_some() => download.as_ref().map(|(location, _)| {
            let title = req.title.clone().unwrap_or_else(|| name.clone());
            let mut e = req
                .entry
                .clone()
                .unwrap_or_else(|| Entry::new(title, location.clone(), EntryKind::Video));
            e.location = location.clone();
            e
        }),
        (Some(e), Some(src)) if fp_sources::is_source_location(&e.location) => {
            Some(src.details(e).map_err(|e| OpenError::from(&e))?)
        }
        (Some(e), Some(src)) => Some(src.details(e).unwrap_or_else(|_| e.clone())),
        // From the library or home: a server's details still carry the
        // video's subtitle files and chapters. Its address only names the
        // server, so it goes by the title the library has until then.
        (None, Some(src))
            if fp_sources::is_source_location(&req.location)
                || src.canonical_location(&req.location).is_some()
                || src.as_catalog().is_some() =>
        {
            let title = req.title.clone().unwrap_or_else(|| name.clone());
            let e = Entry::new(title, req.location.clone(), EntryKind::Video);
            let details = src.details(&e);
            if fp_sources::is_source_location(&req.location) {
                Some(details.map_err(|e| OpenError::from(&e))?)
            } else {
                details.ok()
            }
        }
        (e, _) => e.clone(),
    };
    if let Some(entry) = &entry
        && fp_sources::is_source_location(&entry.location)
    {
        let owner = fp_sources::location_owner(&entry.location).ok_or(tr!("open-no-source"))?;
        if req.source_id.as_deref() != Some(owner.as_str()) {
            return Err(tr!("open-no-source").into());
        }
    }
    let location = entry
        .as_ref()
        .map_or_else(|| req.location.clone(), |e| e.location.clone());
    // What messages call it: a Plex location names no file.
    let label = if name.is_empty() {
        entry
            .as_ref()
            .map_or_else(|| req.shown_title(), |e| e.name.clone())
    } else {
        name.clone()
    };

    // Library record: existing, or created for remote entries (and deleted
    // again if the video doesn't open, so nothing invisible is left behind).
    // A colliding legacy record is kept during migration rather than losing
    // its user data. Opening that history row must retain its own record ID.
    let mut record = legacy_record.or_else(|| {
        (!req.cast)
            .then(|| library.get_by_location(&location).ok().flatten())
            .flatten()
    });
    let mut created = None;
    if let (Some(e), Some(sid)) = (&entry, &req.source_id) {
        match &record {
            None => {
                if library.upsert_entry(sid, e).is_ok() {
                    record = library.get_by_location(&location).ok().flatten();
                    created = record.as_ref().map(|r| r.id);
                }
            }
            // What its own source says now, as titles are kept current; a
            // video another source has (a library's) is left to it. A
            // download's server wasn't asked.
            Some(r) if &r.source_id == sid && download.is_none() => {
                if let Ok(u) = fp_library::MediaUpsert::from_entry(sid, e)
                    && let Err(err) = library.update_details(
                        r.id,
                        &fp_library::SourceDetails {
                            title: Some(u.title.as_str()).filter(|t| !t.is_empty()),
                            description: u.description.as_deref(),
                            thumbnail_url: u.thumbnail_url.as_deref(),
                            tags: u.tags.as_deref(),
                        },
                    )
                {
                    log::warn!("updating the details of {location}: {err}");
                }
                record = library.get(r.id).ok().flatten();
            }
            Some(_) => {}
        }
    }
    let were = match &record {
        Some(r) if download.is_none() => {
            crate::services::follow::take_over(opener, library, r, entry.as_ref(), was)
        }
        _ => Vec::new(),
    };
    if !were.is_empty() {
        created = None;
        record = record.and_then(|r| library.get(r.id).ok().flatten());
    }
    let failed = |e: OpenError| {
        if let Some(id) = created
            && let Err(err) = library.remove_media(id)
        {
            log::warn!("forgetting {location}: {err}");
        }
        e
    };

    // Watched offline last time, the headset's resume point is the newer.
    let played_offline = record
        .as_ref()
        .is_some_and(|r| library.played_offline(r.id).unwrap_or(false));
    let start_at = req
        .start_at
        .or_else(|| {
            resume_point(
                // To the server, one that takes over from another is new.
                entry
                    .as_ref()
                    .and_then(|e| e.resume)
                    .filter(|at| !played_offline && (were.is_empty() || *at > 0.0)),
                record.as_ref().map(|r| r.resume_position),
                settings,
            )
        })
        .unwrap_or(0.0);
    // The previous video's decoder must be released first (see
    // App::open_request); a close stuck on the network is not waited out.
    if !wait_closed(CLOSE_WAIT) {
        log::warn!("previous video still closing; opening anyway");
    }
    let (script_locs, mut subs) = match &download {
        Some((_, d)) => (
            d.script_locations()
                .into_iter()
                .filter(|_| settings.haptics_enabled)
                .collect(),
            d.subtitle_files(),
        ),
        None => sidecars(
            &location,
            &name,
            entry.as_ref(),
            record.as_ref(),
            source.clone(),
            settings.haptics_enabled,
        ),
    };
    let picked = record
        .as_ref()
        .map_or_else(|| req.picked.clone(), |r| r.tracks.clone());
    let managed_subtitles = record.as_ref().map_or_else(Vec::new, |r| {
        library.user_subtitles(r.id).unwrap_or_else(|err| {
            log::warn!("reading subtitle downloads: {err}");
            Vec::new()
        })
    });
    let mut original = subtitle_signature(
        &location,
        entry
            .as_ref()
            .and_then(|e| e.size)
            .or_else(|| record.as_ref().and_then(|r| r.size)),
        entry
            .as_ref()
            .and_then(|e| e.modified)
            .or_else(|| record.as_ref().and_then(|r| r.mtime)),
    );
    if managed_subtitles.iter().any(|s| {
        s.original_signature
            .as_ref()
            .is_some_and(|s| s.moviehash.is_some())
    }) && let Some(file) = local_subtitle_original(&location)
        && let Ok(Some(hash)) = fp_sources::media_identity::movie_hash(
            &file,
            Instant::now() + Duration::from_secs(1),
            || false,
        )
    {
        original.moviehash = Some(hash.hash);
    }
    let mut eligible: Vec<usize> = (0..subs.len()).collect();
    for attachment in &managed_subtitles {
        let file = attachment.as_file();
        let present = opener.open(&file.location).is_ok();
        let changed = attachment
            .original_signature
            .as_ref()
            .is_some_and(|signature| signature.differs_from(&original));
        if present && !changed {
            eligible.push(subs.len());
        }
        subs.push(file);
    }
    let starting_files: Vec<_> = eligible.iter().map(|&i| subs[i].clone()).collect();
    let source_tracks = source
        .as_ref()
        .filter(|s| s.kind() == fp_sources::SourceKind::Plex && download.is_none())
        .map(|src| {
            let video = entry
                .clone()
                .unwrap_or_else(|| Entry::new(name.clone(), location.clone(), EntryKind::Video));
            src.playback_tracks(&video).unwrap_or_default()
        })
        .unwrap_or_default();
    // What was picked for this video, as the server's track IDs: a transcode
    // has only the tracks the server puts in it.
    if !source_tracks.is_empty() {
        use_saved_source_tracks(&mut req, &picked, &source_tracks);
    }
    // The video stream the file plays when none is picked.
    let own_video = std::cell::Cell::new(None);
    // `asked`: the subtitles its server was asked to put in a transcode.
    let open_player = |src: Arc<dyn fp_core::ByteSource>,
                       config: PlayerConfig,
                       asked: Option<Pick>| {
        let direct = config.timeline.is_none();
        let server_tracks = !direct && !source_tracks.is_empty();
        let mut pick = Pick::Off;
        Player::open(src, &name, config, |info| {
            own_video.set(info.video);
            if let Some(asked) = asked {
                pick = asked;
                let own = info.subtitle_streams().next().map(|s| s.index);
                return fp_media::Tracks {
                    video: None,
                    audio: None,
                    subtitle: own.filter(|_| pick.stream().is_some()),
                };
            }
            let audio = if server_tracks {
                None
            } else {
                let asked = req
                    .source_audio
                    .as_ref()
                    .and_then(|id| source_tracks.iter().find(|t| !t.subtitle && t.id == *id))
                    .and_then(|t| t.index);
                audio_track::starting(asked.or(picked.audio), settings.audio_language(), info)
            };
            pick = subtitles::starting(
                picked.subtitles.as_ref(),
                audio,
                settings.subtitles,
                settings.subtitle_language(),
                info,
                &starting_files,
                &name,
            );
            if let Pick::File(i) = pick {
                pick = Pick::File(eligible[i]);
            }
            // A local file picked for this video beats the server subtitle a
            // request carries over.
            let explicit_local = match (pick, &picked.subtitles) {
                (Pick::File(i), Some(fp_library::PickedSubtitles::File(location))) => {
                    let file = &subs[i].location;
                    file == location
                        && !source_tracks
                            .iter()
                            .any(|t| t.subtitle && t.location.as_ref() == Some(file))
                }
                _ => false,
            };
            if !explicit_local && let Some(id) = req.source_subtitle.as_deref() {
                let track = source_tracks.iter().find(|t| t.subtitle && t.id == id);
                pick = track
                    .and_then(|t| {
                        t.location
                            .as_ref()
                            .and_then(|location| subs.iter().position(|s| &s.location == location))
                            .map(Pick::File)
                            .or_else(|| t.index.map(Pick::Stream))
                    })
                    .unwrap_or(Pick::Off);
            }
            if server_tracks && !explicit_local {
                pick = Pick::Off;
            }
            fp_media::Tracks {
                video: picked.video.filter(|_| direct),
                audio,
                subtitle: pick.stream(),
            }
        })
        .map(|p| (p, pick))
    };
    let mut source_session = source
        .as_ref()
        .filter(|_| download.is_none())
        .and_then(|src| {
            let video = entry
                .clone()
                .unwrap_or_else(|| Entry::new(name.clone(), location.clone(), EntryKind::Video));
            src.watch_session(&video)
        });
    if source
        .as_ref()
        .is_some_and(|s| s.kind() == fp_sources::SourceKind::Plex)
        && let Some(session) = source_session.as_mut()
    {
        session.audio_stream = req.source_audio.clone();
        session.subtitle_stream = Some(req.source_subtitle.clone().unwrap_or_else(|| "0".into()));
    }
    let targets = source
        .as_ref()
        .filter(|_| download.is_none())
        .map(|src| {
            let video = entry
                .clone()
                .unwrap_or_else(|| Entry::new(name.clone(), location.clone(), EntryKind::Video));
            src.transcode_targets(&video)
        })
        .unwrap_or_default();
    let duration = entry
        .as_ref()
        .and_then(|e| e.duration)
        .or_else(|| record.as_ref().and_then(|r| r.duration))
        .unwrap_or(0.0);
    // From where it was asked to start when the server can start it there
    // (and so seek), else from the beginning.
    let file_tracks = std::cell::RefCell::new(None);
    let transcoded = |t: &TranscodeTarget| {
        let fail = |e: String| OpenError::from(format!("{label} ({}): {e}", t.label));
        let src = source.clone().ok_or_else(|| fail("no server".into()))?;
        let mut session = source_session.clone();
        let mut asked = None;
        // Plex would save them for its other apps too, so there only picked
        // tracks are asked for.
        if src.kind() == fp_sources::SourceKind::MediaBrowser
            && let Some(session) = &mut session
        {
            let video = entry
                .clone()
                .unwrap_or_else(|| Entry::new(name.clone(), location.clone(), EntryKind::Video));
            let tracks = src.playback_tracks(&video).unwrap_or_else(|e| {
                log::warn!("{label}: the file's tracks: {e}");
                Vec::new()
            });
            let mut tracks = FileTracks::new(&name, &tracks);
            asked =
                tracks.as_mut().map(
                    |t| match t.ask(session, &picked, settings, &starting_files) {
                        Pick::File(i) => Pick::File(eligible[i]),
                        pick => pick,
                    },
                );
            file_tracks.replace(tracks);
        }
        let first = if t.seekable { start_at } else { 0.0 };
        let mut restart = restart_at(src.clone(), &location, t, session.clone());
        let mut stream = restart(first);
        // The video goes before subtitles its server can't put in.
        if let Err(e) = &stream
            && let Some(session) = session.as_mut().filter(|s| s.subtitle_stream.is_some())
            && let Some(tracks) = file_tracks.borrow_mut().as_mut()
        {
            log::warn!("{label}: {e}; asking for it without subtitles");
            session.subtitle_stream = None;
            tracks.subtitles = None;
            asked = Some(Pick::Off);
            restart = restart_at(src, &location, t, Some(session.clone()));
            stream = restart(first);
        }
        let stream = stream.map_err(fail)?;
        let config = PlayerConfig {
            timeline: Some(fp_media::Timeline {
                start: first,
                duration,
                restart: t.seekable.then_some(restart),
            }),
            ..player_config(settings, 0.0, record.as_ref())
        };
        open_player(stream, config, asked).map_err(|e| fail(crate::errors::media(&e)))
    };
    let asked = req
        .transcode
        .as_ref()
        .and_then(|id| targets.iter().find(|t| &t.id == id))
        .cloned();
    let automatic = targets
        .iter()
        .find(|t| t.automatic)
        .filter(|_| req.quality == Quality::Automatic)
        .cloned();
    let mut notice = None;
    // Read over a network: downloads wait while it plays.
    let mut streams = true;
    let mut one_reader = false;
    let (player, pick, transcoding) = match asked {
        Some(t) => {
            let (p, pick) = transcoded(&t).map_err(failed)?;
            (p, pick, Some(t))
        }
        None => {
            let src = match (&source, &source_session) {
                (Some(src), Some(session)) => match src.open_playback(&location, session) {
                    Ok(bytes) => Ok(Ok(bytes)),
                    Err(e) => match &automatic {
                        Some(t)
                            if src.kind() == fp_sources::SourceKind::Plex
                                && matches!(e, fp_sources::Error::Unsupported(_)) =>
                        {
                            log::info!("{label}: {e}; asking Plex to transcode");
                            Ok(Err(t.clone()))
                        }
                        _ => Err(OpenError::from(&e)),
                    },
                },
                _ => match &download {
                    Some((_, d)) => opener.open_video(None, &d.video_location()),
                    None => opener.open_video(req.opened_through().as_deref(), &location),
                }
                .map(Ok),
            }
            .map_err(failed)?;
            streams = src.as_ref().map_or(true, |s| s.remote());
            one_reader = src.as_ref().is_ok_and(|s| s.one_reader());
            let config = PlayerConfig {
                quit: req.cast.then(|| req.stop.clone()),
                ..player_config(settings, start_at, record.as_ref())
            };
            let mut instead = |t: TranscodeTarget| {
                transcoded(&t).map(|(p, pick)| {
                    notice = Some(Notice::new(
                        tr!("notice-pill-transcoding"),
                        tr!("transcode-cannot-play", quality = t.label.as_str()),
                    ));
                    (p, pick, Some(t))
                })
            };
            match src {
                Ok(src) => match (open_player(src, config, None), automatic) {
                    (Ok((p, pick)), _) => (p, pick, None),
                    (Err(e), Some(t)) if e.cannot_play_here() => {
                        log::warn!("{label}: {e}; the server transcodes it to {}", t.label);
                        instead(t).map_err(failed)?
                    }
                    (Err(e), _) => {
                        let e = crate::errors::media(&e);
                        // This is logged, and reports know only the
                        // library's names to hide.
                        let e = if req.cast {
                            e.to_string()
                        } else {
                            format!("{label}: {e}")
                        };
                        return Err(failed(e.into()));
                    }
                },
                Err(t) => instead(t).map_err(failed)?,
            }
        }
    };
    // Only for this open: the request is cloned for later ones (a Loop
    // restart, Up next), which start playing.
    if std::mem::take(&mut req.paused) {
        player.pause();
    }
    let info = player.info().clone();
    let other_video = info.video != own_video.get();
    let st = player.stats();
    if settings.hardware_decoding {
        warn_if_software(if req.cast { "cast" } else { &label }, &info, &st);
        if notice.is_none()
            && !st.hardware
            && st.hardware_holders.browser_blocks
            && let Some(v) = info.video_stream()
        {
            notice = Some(slow_decode_notice(
                v,
                true,
                st.hardware_error.as_deref(),
                &st.hardware_holders,
            ));
        }
    }
    let (resolved, detected) = detect_format(
        &name,
        &info,
        entry.as_ref(),
        record.as_ref(),
        other_video,
        settings,
    );
    // A server's video is recorded with only a guess at its format until
    // it is probed; what the opened file says shows in the history at once.
    // A transcode says less than the file (servers drop its VR metadata),
    // and the library's pictures are of the file's own video track.
    if let Some(r) = &record
        && transcoding.is_none()
        && !other_video
        && detected.evidence != Evidence::Default
        && let Err(e) = library.set_detected(r.id, detected)
    {
        log::warn!("saving the format of {location}: {e}");
    }
    // Probing waits while a video plays, so one opened for the first time
    // from a folder has no length until it closes: the file just opened has
    // one. A transcode's is the server's guess, kept as it is.
    if let Some(r) = &record
        && r.duration.is_none()
        && transcoding.is_none()
        && info.duration > 0.0
        && let Err(e) = library.note_duration(r.id, info.duration)
    {
        log::warn!("saving the length of {location}: {e}");
    }

    let script_source = req
        .source_id
        .clone()
        .or_else(|| record.as_ref().map(|r| r.source_id.clone()))
        .filter(|id| !id.is_empty());
    let scripts = load_scripts(opener, script_source.as_deref(), &script_locs);
    let duration_ms = (info.duration * 1000.0) as i64;
    let heatmap = scripts
        .iter()
        .find(|(a, _)| *a == Axis::L0)
        .filter(|_| duration_ms > 0)
        .map(|(_, s)| fp_haptics::heatmap_range(s, 0, duration_ms, 240));
    let active_subtitle_file = match pick {
        Pick::File(i) => read_subtitle_file(opener, &subs[i]).ok().map(|file| {
            player.set_external_subtitles(file);
            i
        }),
        _ => None,
    };

    let told = entry.as_ref().map(|e| e.view).unwrap_or_default();
    let (settings_v, find_colour) = record
        .as_ref()
        .and_then(|r| r.view_settings)
        .map(|saved| (saved, false))
        .unwrap_or_else(|| starting_view(settings.new_video_view(), &told));
    let title = record
        .as_ref()
        .map(|r| r.title.clone())
        .filter(|t| !t.is_empty())
        // What the app that casts calls it, rather than what's in the file.
        .or_else(|| entry.as_ref().filter(|_| req.cast).map(|e| e.name.clone()))
        .or_else(|| info.title.clone())
        .or_else(|| entry.as_ref().map(|e| e.name.clone()))
        .unwrap_or_else(|| title_from_name(&name));
    let markers = markers(&info, entry.as_ref(), record.as_ref(), library);
    let record_id = record.as_ref().map(|r| r.id);
    let rating = entry
        .as_ref()
        .and_then(|e| e.rating)
        .or(record.as_ref().map(|r| r.rating))
        .unwrap_or(0);
    // Without a session nothing of this play is kept: no history, no
    // resume point.
    let session = record_id
        .filter(|_| settings.watch_history && !settings.history_paused)
        .and_then(|id| library.start_playback(id).ok());
    // The server's are of the file's own video track.
    let trickplay = source
        .as_ref()
        .zip(entry.as_ref())
        .filter(|_| !other_video)
        .and_then(|(source, video)| trickplay::Preview::new(source.clone(), video));
    let video = entry
        .clone()
        .unwrap_or_else(|| Entry::new(title.clone(), location.clone(), EntryKind::Video));
    // A download's server hears once it answers, if it does.
    let (watch, pending_watch) = match (source, &download) {
        (Some(src), Some(_)) => (None, Some(PendingWatch::ask(src, video))),
        (Some(src), None) => (
            match source_session {
                Some(session) => Some(Watch::start_session(reports, src, session, start_at)),
                None => Watch::start(reports, src, &video, start_at),
            },
            None,
        ),
        (None, _) => (None, None),
    };
    // A stream only sent as it plays can't be read a second time; a transcode's
    // file can.
    let reread = transcoding.is_some() || (player.can_seek() && !one_reader);
    let mut backdrop = BackdropSearch::new(
        req.opened_through(),
        location.clone(),
        info.video.filter(|_| other_video),
    );
    if !reread {
        backdrop.state = Backdrop::NotFound;
    }
    let film = detected.format.projection == format::Projection::Flat;
    let untold = detected.evidence > Evidence::Picture || (film && info.hints.may_be_vr180(&name));
    let format_search = (untold && info.video.is_some() && !other_video && reread)
        .then(|| SecondReader::new(req.opened_through(), location.clone(), None));
    let playback = Playback {
        player,
        request: OpenRequest {
            // A legacy row retained after a migration collision keeps
            // its own user state across quality changes and reopens.
            location: record.as_ref().map_or(location, |r| r.location.clone()),
            entry,
            transcode: transcoding.as_ref().map(|t| t.id.clone()),
            ..req
        },
        title,
        record_id,
        rating,
        session,
        format: resolved.format,
        evidence: resolved.evidence,
        detected,
        settings: settings_v,
        saved_settings: settings_v,
        key_pending: false,
        key_saved_at: Instant::now(),
        backdrop,
        format_search,
        colour_open: find_colour || !settings_v.own_key(),
        lens_spacing: told.lens_spacing,
        settings_dirty: false,
        heatmap,
        markers,
        trickplay,
        subtitle_files: subs,
        active_subtitle_file,
        managed_subtitles,
        subtitle_signature: original,
        last_subtitles: None,
        audio_delay_ms: settings.audio_delay_ms,
        picked,
        script_count: scripts.len(),
        last_save: Instant::now(),
        notice,
        after_free_decoder: false,
        free_offer_taken: false,
        decode_check: (Instant::now(), 0, 0, 0),
        damaged_jumps: 0,
        damaged_skipped: 0.0,
        skipping_since: None,
        watch,
        pending_watch,
        reports: reports.clone(),
        downloaded: download.is_some(),
        streams,
        one_reader,
        targets,
        transcoding,
        source_tracks,
        file_tracks: file_tracks.into_inner(),
        skips: Default::default(),
        part: Default::default(),
    };
    playback.apply_timing();
    Ok(Opened {
        playback,
        scripts,
        were,
    })
}

/// The finished download of the video at `location`, under the location
/// its library row has, while its file is there to read.
fn downloaded(
    library: &Library,
    source: Option<&dyn Source>,
    location: &str,
) -> Option<(String, fp_library::Download)> {
    let canonical = source.and_then(|s| s.canonical_location(location));
    [Some(location.to_string()), canonical]
        .into_iter()
        .flatten()
        .find_map(|l| {
            let d = library.finished_download(&l).ok().flatten()?;
            let path = crate::services::downloads::path_of(&d.video_location())?;
            path.is_file().then_some((l, d))
        })
}

/// Asks a download's server, off the frame loop, for the watch session it
/// keeps for the video; it may never answer.
pub(crate) struct PendingWatch {
    source: Arc<dyn Source>,
    answer: mpsc::Receiver<fp_sources::WatchSession>,
}

impl PendingWatch {
    fn ask(source: Arc<dyn Source>, video: Entry) -> PendingWatch {
        let (tx, rx) = mpsc::channel();
        let asked = source.clone();
        let spawned = std::thread::Builder::new()
            .name("fp-watch-ask".into())
            .spawn(move || {
                if let Some(session) = asked.watch_session(&video) {
                    let _ = tx.send(session);
                }
            });
        if let Err(e) = spawned {
            log::warn!("no watch sync for the download: {e}");
        }
        PendingWatch { source, answer: rx }
    }
}

/// Asks `source` to transcode `location` to `t` from a time (seconds).
/// Where a video starts when its request doesn't say: its server's resume
/// point, which knows where it was left on any device, else the library's
/// (`local`), which knows only this headset and is kept only with the watch
/// history on. Neither with resuming off, or within a second of the start.
fn resume_point(server: Option<f64>, local: Option<f64>, settings: &Settings) -> Option<f64> {
    server
        .or(local.filter(|_| settings.watch_history))
        .filter(|p| settings.resume && *p > 1.0)
}

fn restart_at(
    source: Arc<dyn Source>,
    location: &str,
    t: &TranscodeTarget,
    session: Option<fp_sources::WatchSession>,
) -> fp_media::Restart {
    let (location, id) = (location.to_string(), t.id.clone());
    Arc::new(move |at| {
        match &session {
            Some(session) => source.open_transcode_session(&location, &id, at, session),
            None => source.open_transcode(&location, &id, at),
        }
        .map_err(|e| e.to_string())
    })
}

/// The player's settings for a video, with the sound saved in its `record`,
/// and frame sequential and interlaced or not as the viewer last said there,
/// else by its labels and headers.
fn player_config(
    settings: &Settings,
    start_at: f64,
    record: Option<&fp_library::MediaRecord>,
) -> PlayerConfig {
    let user_format = record.and_then(|r| r.user_format);
    let view = record.and_then(|r| r.view_settings).unwrap_or_default();
    PlayerConfig {
        hw_decode: if settings.hardware_decoding {
            fp_media::HwDecode::Auto
        } else {
            fp_media::HwDecode::Off
        },
        audio: settings.audio_backend(),
        start_at,
        volume: settings.volume,
        frame_sequential: user_format.map(|f| f.stereo == format::StereoLayout::FrameSequential),
        deinterlace: user_format.and_then(|f| f.interlaced),
        sound: settings.sound.of(&view).into(),
        ..Default::default()
    }
}

/// Puts what was picked for a video on its request. The saved pick goes first:
/// the request can be an old copy, kept in Up next before the pick was made.
fn use_saved_source_tracks(
    req: &mut OpenRequest,
    picked: &fp_library::PickedTracks,
    tracks: &[fp_sources::PlaybackTrack],
) {
    let (audio, subtitle) = saved_source_tracks(picked, tracks);
    req.source_audio = audio.or(req.source_audio.take());
    req.source_subtitle = subtitle.or(req.source_subtitle.take());
}

/// What was picked for a video, as its server's track IDs: audio, then
/// subtitles ("0" for off).
fn saved_source_tracks(
    picked: &fp_library::PickedTracks,
    tracks: &[fp_sources::PlaybackTrack],
) -> (Option<String>, Option<String>) {
    use fp_library::PickedSubtitles;
    let audio = picked
        .audio
        .and_then(|i| tracks.iter().find(|t| !t.subtitle && t.index == Some(i)))
        .map(|t| t.id.clone());
    let subtitles = tracks.iter().filter(|t| t.subtitle);
    let subtitle = match &picked.subtitles {
        None => None,
        Some(PickedSubtitles::Off) => Some("0".to_string()),
        Some(PickedSubtitles::Stream(i)) => subtitles
            .clone()
            .find(|t| t.index == Some(*i))
            .map(|t| t.id.clone()),
        Some(PickedSubtitles::File(file)) => subtitles
            .clone()
            .find(|t| t.location.as_ref() == Some(file))
            .map(|t| t.id.clone())
            .or_else(|| Some("0".into())),
    };
    (audio, subtitle)
}

/// How to keep a server's subtitle track picked while transcoding (`None` is
/// off), the way a pick in the player is kept.
pub(crate) fn picked_source_subtitles(
    id: Option<&str>,
    tracks: &[fp_sources::PlaybackTrack],
) -> Option<fp_library::PickedSubtitles> {
    use fp_library::PickedSubtitles;
    let Some(id) = id else {
        return Some(PickedSubtitles::Off);
    };
    let track = tracks.iter().find(|t| t.subtitle && t.id == id)?;
    track
        .location
        .clone()
        .map(PickedSubtitles::File)
        .or_else(|| track.index.map(PickedSubtitles::Stream))
}

/// Logs why a video the hardware could decode is decoded in software.
fn warn_if_software(name: &str, info: &fp_media::MediaInfo, st: &fp_media::Stats) {
    if !st.hardware && info.video_stream().is_some_and(has_hardware_decoder) {
        log::warn!(
            "{name}: no hardware decoder ({}), decoding with {}; {}",
            st.hardware_error.as_deref().unwrap_or("not tried"),
            st.video_decoder,
            hardware_holders()
        );
    }
}

/// The format to play the video in, and the one detected without the
/// user's override: user override > container metadata > declared by the
/// source > file name > the picture, as seen before > aspect ratio > the
/// default chosen in Settings. What was seen is of the file's own video
/// track, not of `other_video`.
fn detect_format(
    name: &str,
    info: &fp_media::MediaInfo,
    entry: Option<&Entry>,
    record: Option<&fp_library::MediaRecord>,
    other_video: bool,
    settings: &Settings,
) -> (DetectedFormat, DetectedFormat) {
    let (w, h) = info
        .video_stream()
        .map(StreamInfo::display_size)
        .unwrap_or((0, 0));
    let user = record.and_then(|r| r.user_format);
    let declared = declared_format(entry, record);
    let told = entry.map(|e| e.view).unwrap_or_default();
    let mut masked = told.masked;
    let mut hints = if info.hints.projection.is_some() || info.hints.stereo.is_some() {
        declared.map_or(info.hints, |f| info.hints.with_projection_of(&f))
    } else if let Some(f) = declared {
        masked |= f.alpha_packed;
        ContainerHints {
            projection: Some(f.projection),
            stereo: Some(f.stereo),
            eyes_swapped: f.eyes_swapped,
        }
    } else {
        info.hints
    };
    // The server was told of eyes the file has the wrong way round.
    hints.eyes_swapped |= told.eyes_swapped && hints.stereo.is_some_and(|s| s.is_stereo());
    let seen = record
        .map(|r| r.detected)
        .filter(|d| d.evidence == Evidence::Picture && !other_video);
    let unidentified = |mut d: DetectedFormat| {
        if let Some(seen) = seen.filter(|s| s.evidence < d.evidence) {
            return seen;
        }
        if d.evidence == Evidence::Default {
            d.format = settings.default_format;
        }
        d.format.alpha_packed |= masked && d.evidence != Evidence::User;
        d
    };
    let resolved = unidentified(format::resolve(user, hints, name, w, h));
    let detected = unidentified(format::resolve(None, hints, name, w, h));
    log::info!(
        "format {}{} ({}), {w}x{h}",
        resolved.format.label(),
        if resolved.format.alpha_packed {
            " with mask"
        } else {
            ""
        },
        resolved.evidence.label()
    );
    (resolved, detected)
}

/// Haptic script locations (with `with_scripts`) and subtitle files for the
/// video `name`: from its library record, its entry, then the source's
/// sidecar files (or the video's folder on the headset or a card, when opened
/// without a source); scripts of a local file not otherwise found are also
/// looked for in the Interactive folder.
fn sidecars(
    location: &str,
    name: &str,
    entry: Option<&Entry>,
    record: Option<&fp_library::MediaRecord>,
    source: Option<Arc<dyn Source>>,
    with_scripts: bool,
) -> (Vec<String>, Vec<SubtitleFile>) {
    let mut scripts: Vec<String> = record.map(|r| r.scripts.clone()).unwrap_or_default();
    let mut subs = Vec::new();
    let mut folder_checked = false;
    if let Some(e) = entry {
        scripts.extend(e.scripts.iter().cloned());
        match source.and_then(|src| src.sidecars(e).ok()) {
            Some(side) => {
                folder_checked = true;
                scripts.extend(side.scripts.into_iter().map(|s| s.location));
                subs.extend(side.subtitles);
            }
            None => subs.extend(fp_sources::Sidecars::from_entry(e).subtitles),
        }
    }
    if !folder_checked
        && local_video_path(location).is_some()
        && let Ok(side) = fp_sources::LocalSource::sidecars_at(location)
    {
        scripts.extend(side.scripts.into_iter().map(|s| s.location));
        subs.extend(side.subtitles);
    }
    // The record knows only where its files are; their names tell the rest.
    if let Some(r) = record {
        subs.extend(r.subtitles.iter().map(|l| subtitle_file(l, name)));
    }
    if !with_scripts {
        scripts.clear();
    } else if scripts.is_empty()
        && let Some(path) = local_video_path(location)
    {
        let dirs = vec![fp_core::dirs::interactive_dir()];
        scripts = fp_haptics::funscript::find_scripts(&path, &dirs)
            .into_iter()
            .map(|(_, p)| p.display().to_string())
            .collect();
    }
    let mut seen_scripts = std::collections::HashSet::new();
    scripts.retain(|s| seen_scripts.insert(s.clone()));
    let mut seen = std::collections::HashSet::new();
    subs.retain(|s| seen.insert(s.location.clone()));
    (scripts, subs)
}

fn load_scripts(
    opener: &Opener,
    source_id: Option<&str>,
    locations: &[String],
) -> Vec<(Axis, Script)> {
    let mut scripts = Vec::new();
    for loc in locations {
        match opener.fetch_in(source_id, loc, 64 << 20).and_then(|bytes| {
            fp_haptics::funscript::parse_script_file(&last_segment(loc), &bytes)
                .map_err(|e| e.to_string())
        }) {
            Ok(mut s) => scripts.append(&mut s),
            Err(e) => log::warn!("script {loc}: {e}"),
        }
    }
    scripts
}

fn local_video_path(location: &str) -> Option<std::path::PathBuf> {
    let local = fp_core::volume::resolve(location);
    let path = local.as_deref().unwrap_or(location);
    let path = std::path::Path::new(path.strip_prefix("file://").unwrap_or(path));
    path.is_absolute().then(|| path.to_path_buf())
}

pub(crate) fn local_subtitle_original(location: &str) -> Option<fp_core::source::FileSource> {
    let path = local_video_path(location)?;
    std::fs::metadata(&path)
        .ok()?
        .is_file()
        .then(|| fp_core::source::FileSource::open(&path).ok())
        .flatten()
}

/// Metadata available without opening the video remotely. The media ID also
/// identifies the selected version of a server item.
fn subtitle_signature(
    location: &str,
    size: Option<u64>,
    mtime: Option<i64>,
) -> fp_library::OriginalSubtitleSignature {
    let metadata = local_video_path(location).and_then(|path| std::fs::metadata(path).ok());
    let metadata = metadata.filter(std::fs::Metadata::is_file);
    let local_mtime = metadata
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|m| i64::try_from(m.as_secs()).ok());
    fp_library::OriginalSubtitleSignature {
        size: metadata.as_ref().map(std::fs::Metadata::len).or(size),
        mtime: local_mtime.or(mtime),
        ..Default::default()
    }
}

/// A subtitle file's cues. Blocks while a server answers, so not on the
/// frame loop.
pub fn read_subtitle_file(
    opener: &Opener,
    file: &SubtitleFile,
) -> Result<fp_media::subtitle::Subtitles, String> {
    let read = opener.open(&file.location).and_then(|s| {
        fp_media::subtitle::load_file(s, &last_segment(&file.location), file.language.as_deref())
            .map_err(|e| e.to_string())
    });
    if let Err(e) = &read {
        log::warn!("subtitles {}: {e}", file.location);
    }
    read
}

/// A place on the video's timeline: a chapter, a marker its source gives,
/// or the viewer's bookmark.
#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    pub time: f64,
    pub name: String,
    /// For the viewer's bookmark, which they can remove: the library's rows
    /// it shows, more than one where the same bookmark was added again
    /// before that was prevented, none for a video not in the library.
    pub bookmark: Option<Vec<fp_library::MarkerId>>,
}

impl Marker {
    fn chapter(time: f64, name: String) -> Marker {
        Marker {
            time,
            name,
            bookmark: None,
        }
    }
}

/// How near the viewer's bookmark makes another one there a repeat, seconds.
const BOOKMARK_GAP: f64 = 1.0;

/// Chapters, the source's markers and the user's bookmarks, in time order.
fn markers(
    info: &fp_media::MediaInfo,
    entry: Option<&Entry>,
    record: Option<&fp_library::MediaRecord>,
    library: &Library,
) -> Vec<Marker> {
    let mut markers: Vec<Marker> = info
        .chapters
        .iter()
        .map(|c| Marker::chapter(c.start, c.title.clone()))
        .collect();
    if let Some(e) = entry {
        markers.extend(
            e.markers
                .iter()
                .map(|(t, n)| Marker::chapter(*t, n.clone())),
        );
    }
    if let Some(r) = record
        && let Ok(m) = library.markers(r.id)
    {
        markers.extend(m.into_iter().map(|m| Marker {
            time: m.time,
            bookmark: (!m.from_source).then(|| vec![m.id]),
            name: m.name,
        }));
    }
    collapse(&mut markers);
    markers
}

/// Sorts `markers` by time and shows each place once: the same name at
/// the same moment, a bookmark's rows together.
fn collapse(markers: &mut Vec<Marker>) {
    markers.sort_by(|a, b| a.time.total_cmp(&b.time));
    markers.dedup_by(|a, b| {
        let same = (a.time - b.time).abs() < 0.5
            && a.name == b.name
            && a.bookmark.is_some() == b.bookmark.is_some();
        if same && let (Some(rows), Some(kept)) = (a.bookmark.as_mut(), b.bookmark.as_mut()) {
            kept.append(rows);
        }
        same
    });
}

/// Removes the viewer's bookmark at `index` in `markers` and its rows.
fn remove_bookmark(
    markers: &mut Vec<Marker>,
    index: usize,
    library: &Library,
) -> fp_library::Result<()> {
    let Some(Some(rows)) = markers.get(index).map(|m| &m.bookmark) else {
        return Ok(());
    };
    for row in rows {
        library.remove_marker(*row)?;
    }
    markers.remove(index);
    Ok(())
}

/// Whether the viewer has a bookmark within [`BOOKMARK_GAP`] of `time`.
fn bookmarked_near(markers: &[Marker], time: f64) -> bool {
    markers
        .iter()
        .any(|m| m.bookmark.is_some() && (m.time - time).abs() < BOOKMARK_GAP)
}

/// The cinema room `environment` names, if this build has it.
pub fn room_for(environment: BackgroundEnvironment) -> Option<fp_render::CinemaRoom> {
    let room = match environment {
        BackgroundEnvironment::Classic => fp_render::CinemaRoom::Classic,
        BackgroundEnvironment::Luxe => fp_render::CinemaRoom::Luxe,
        BackgroundEnvironment::Den => fp_render::CinemaRoom::Den,
        BackgroundEnvironment::Park => fp_render::CinemaRoom::Park,
        BackgroundEnvironment::Colour
        | BackgroundEnvironment::Aurora
        | BackgroundEnvironment::UseGlobal => return None,
    };
    room.is_available().then_some(room)
}

/// What the server marks in the video.
fn segments(request: &OpenRequest) -> &[fp_core::source::Segment] {
    request.entry.as_ref().map_or(&[], |e| &e.segments)
}

impl Playback {
    pub fn active_managed_subtitle(&self) -> Option<&fp_library::UserSubtitle> {
        let file = self.subtitle_files.get(self.active_subtitle_file?)?;
        self.managed_subtitles
            .iter()
            .find(|s| s.location() == file.location)
    }

    pub fn subtitle_needs_review(&self, location: &str) -> bool {
        self.managed_subtitles.iter().any(|s| {
            s.location() == location
                && s.original_signature
                    .as_ref()
                    .is_some_and(|known| known.differs_from(&self.subtitle_signature))
        })
    }

    /// The subtitles showing: a file, an embedded stream, or none. Those its
    /// server draws into the picture are the file's own too.
    pub fn subtitles_showing(&self) -> Pick {
        if self.active_subtitle_file.is_none()
            && let Some(pick) = self.server_subtitles().and_then(|t| self.server_pick(t))
        {
            return pick;
        }
        match (self.active_subtitle_file, self.player.subtitle_stream()) {
            (Some(i), _) => Pick::File(i),
            (None, Some(s)) => {
                let file = self.file_tracks.as_ref();
                Pick::Stream(file.map_or(Some(s), |t| t.subtitles).unwrap_or(s))
            }
            (None, None) => Pick::Off,
        }
    }

    /// The audio and subtitles to choose from: what plays has them, or the
    /// file does that Jellyfin or Emby transcodes.
    pub fn tracks(&self) -> &fp_media::MediaInfo {
        self.file_tracks
            .as_ref()
            .map_or_else(|| self.player.info(), |t| &t.info)
    }

    /// The one of [`Self::tracks`] that is heard.
    pub fn audio_playing(&self) -> Option<usize> {
        match &self.file_tracks {
            Some(t) => t.audio,
            None => self.player.audio_stream(),
        }
    }

    /// Whether the picker lists the server's own tracks, which it puts in
    /// the stream it transcodes.
    pub fn server_tracks(&self) -> bool {
        self.transcoding.is_some() && !self.source_tracks.is_empty()
    }

    /// Whether the server's audio track `t` is the one it transcodes.
    pub fn hears(&self, t: &fp_sources::PlaybackTrack) -> bool {
        let picked = self.request.source_audio.as_deref();
        picked.map_or(t.selected, |id| id == t.id)
    }

    /// The server's own subtitles showing, drawn into the picture.
    pub fn server_subtitles(&self) -> Option<&fp_sources::PlaybackTrack> {
        let id = self.request.source_subtitle.as_deref();
        let id = id.filter(|_| self.server_tracks())?;
        self.source_tracks.iter().find(|t| t.subtitle && t.id == id)
    }

    /// The server's own track that is `pick`, one of the file's.
    pub fn server_track(&self, pick: Pick) -> Option<&fp_sources::PlaybackTrack> {
        let mut tracks = self.source_tracks.iter().filter(|t| t.subtitle);
        tracks.find(|t| match pick {
            Pick::Stream(i) => t.index == Some(i),
            Pick::File(i) => {
                let file = self.subtitle_files.get(i);
                file.is_some_and(|f| t.location.as_ref() == Some(&f.location))
            }
            Pick::Off => false,
        })
    }

    /// Which of the file's subtitles the server's track `t` is.
    pub fn server_pick(&self, t: &fp_sources::PlaybackTrack) -> Option<Pick> {
        let mut files = self.subtitle_files.iter();
        files
            .position(|f| t.location.as_ref() == Some(&f.location))
            .map(Pick::File)
            .or(t.index.map(Pick::Stream))
    }

    /// What Subtitles on / off switches to ([`subtitles::toggled`]) and its
    /// name, none for off.
    pub fn subtitles_toggled(&self, language: &str) -> Option<(Pick, Option<String>)> {
        if self.server_subtitles_active() {
            return Some((Pick::Off, None));
        }
        let name = last_segment(&self.request.location);
        let server = self.server_info(&name);
        let info = server.as_ref().unwrap_or_else(|| self.tracks());
        let pick = subtitles::toggled(
            self.subtitles_showing(),
            self.last_subtitles,
            language,
            info,
            &self.subtitle_files,
            &name,
        )?;
        let title = match self.server_track(pick).filter(|_| server.is_some()) {
            Some(t) => Some(t.title.clone()),
            None => subtitles::rows(language, info, &self.subtitle_files)
                .into_iter()
                .find(|r| r.pick == pick)
                .map(|r| r.title),
        };
        Some((pick, title))
    }

    /// The file's own streams by what its server says of them, while it
    /// transcodes with its own tracks.
    fn server_info(&self, name: &str) -> Option<fp_media::MediaInfo> {
        self.server_tracks()
            .then(|| FileTracks::new(name, &self.source_tracks))?
            .map(|t| t.info)
    }

    /// The audio track after the one playing, in the picker's order and
    /// round to its first; None with no other.
    pub fn next_audio(&self) -> Option<NextAudio> {
        if self.server_tracks() {
            let tracks: Vec<_> = self.source_tracks.iter().filter(|t| !t.subtitle).collect();
            let next = after(&tracks, |t| self.hears(t))?;
            return Some(NextAudio::Source(next.id.clone(), next.title.clone()));
        }
        let info = self.tracks();
        let tracks: Vec<_> = info.audio_streams().collect();
        let playing = self.audio_playing();
        let next = after(&tracks, |s| playing == Some(s.index))?;
        let (title, detail) = subtitles::audio_label(info, next);
        Some(NextAudio::Stream(next.index, format!("{title} · {detail}")))
    }

    /// Whether one of the server's own subtitles is showing, drawn into the
    /// picture.
    pub fn server_subtitles_active(&self) -> bool {
        self.server_tracks()
            && self
                .request
                .source_subtitle
                .as_deref()
                .is_some_and(|id| id != "0")
    }

    /// Its server hears how watching it goes, and keeps where it got.
    pub fn reports_watching(&self) -> bool {
        self.watch.is_some() || self.pending_watch.is_some()
    }

    /// The watch history keeps this play and where it got.
    pub fn kept_in_history(&self) -> bool {
        self.session.is_some()
    }

    pub fn timing(&self, kind: TrackKind) -> Timing {
        let kept = |track: Option<TimedTrack>| track.map_or(Timing::Nothing, Timing::Kept);
        match kind {
            TrackKind::Audio if self.server_tracks() => kept(
                self.source_tracks
                    .iter()
                    .find(|t| !t.subtitle && self.hears(t))
                    .and_then(|t| t.index)
                    .map(TimedTrack::Audio),
            ),
            TrackKind::Audio => kept(self.audio_playing().map(TimedTrack::Audio)),
            TrackKind::Subtitles if self.server_subtitles_active() => Timing::InPicture,
            TrackKind::Subtitles if self.active_managed_subtitle().is_some() => Timing::Download,
            TrackKind::Subtitles => kept(match self.subtitles_showing() {
                Pick::File(i) => self
                    .subtitle_files
                    .get(i)
                    .map(|f| TimedTrack::SubtitleFile(f.location.clone())),
                Pick::Stream(i) => Some(TimedTrack::SubtitleStream(i)),
                Pick::Off => None,
            }),
        }
    }

    /// Milliseconds the playing audio or the subtitles showing are moved:
    /// later, or earlier when negative.
    pub fn delay_ms(&self, kind: TrackKind) -> i32 {
        match self.timing(kind) {
            Timing::Kept(track) => self.picked.delay_ms(&track),
            Timing::Download => self.active_managed_subtitle().map_or(0, |s| s.delay_ms),
            Timing::InPicture | Timing::Nothing => 0,
        }
    }

    /// How far earlier, in milliseconds (negative), the playing track can
    /// be moved: subtitles inside the video only as far as it is read ahead.
    pub fn earliest_delay_ms(&self, kind: TrackKind) -> i32 {
        match self.timing(kind) {
            Timing::Kept(TimedTrack::SubtitleStream(_)) => {
                let lead = self.player.embedded_subtitle_lead() - EMBEDDED_LEAD_MARGIN;
                -(((lead * 10.0).floor() as i32) * 100).clamp(0, MAX_DELAY_MS)
            }
            _ => -MAX_DELAY_MS,
        }
    }

    /// Puts the playing tracks' timing on the player.
    pub fn apply_timing(&self) {
        self.player
            .set_audio_delay(self.delay_ms(TrackKind::Audio) + self.audio_delay_ms);
        let subtitles = self
            .delay_ms(TrackKind::Subtitles)
            .max(self.earliest_delay_ms(TrackKind::Subtitles));
        self.player.set_subtitle_delay(subtitles);
    }

    pub fn status(&self) -> PlaybackStatus {
        let p = &self.player;
        PlaybackStatus {
            location: self.request.location.clone(),
            title: self.title.clone(),
            duration: p.duration(),
            position: p.position(),
            speed: p.speed(),
            playing: matches!(p.state(), PlayerState::Playing),
            sampled_at_ms: now_ms(),
        }
    }

    /// Returns `(held, jumped)`: whether a jump over a damaged stretch has
    /// held the picture for [`SKIPPING_SHOWN_AFTER`] or more, so the viewer
    /// is told, and whether a jump finished since the last poll, which
    /// [`Self::damage_notice`] then counts.
    pub fn poll_damage_skip(&mut self) -> (bool, bool) {
        let skipping_now = self.player.is_skipping_damaged();
        let (jumps, skipped) = self.player.damaged();
        let (skipping, done) = damage_skip_step(&mut self.damaged_jumps, skipping_now, jumps);
        if done {
            self.damaged_skipped += skipped;
        }
        let held = held_long(&mut self.skipping_since, skipping, Instant::now());
        (held, done)
    }

    /// The control bar's notice once a damaged stretch was jumped over: one
    /// pill however many there are, rather than a message for each.
    pub fn damage_notice(&self) -> Option<Notice> {
        damage_notice(self.damaged_jumps, self.damaged_skipped)
    }

    /// The cinema room chosen for this flat video, if this build has it.
    pub fn wanted_room(&self, settings: &Settings) -> Option<fp_render::CinemaRoom> {
        use BackgroundEnvironment::*;
        let environment = match self.settings.environment {
            UseGlobal => settings.environment(),
            choice => choice,
        };
        room_for(environment).filter(|_| self.format.projection == format::Projection::Flat)
    }

    /// The cinema row this video sits in, its own or the global one.
    pub fn cinema_row(&self, settings: &Settings) -> u8 {
        self.settings
            .cinema_row
            .unwrap_or_else(|| settings.cinema_row())
    }

    /// The size of the room's screen for this video, its own or the global
    /// one.
    pub fn screen_size(&self, settings: &Settings) -> u8 {
        self.settings
            .screen_size
            .unwrap_or_else(|| settings.screen_size())
    }

    /// How far from the screen this video is watched in a room without rows,
    /// its own distance or the global one; `None` where the room has you.
    pub fn seat_distance(&self, settings: &Settings) -> Option<f32> {
        self.settings
            .seat_distance
            .or_else(|| settings.seat_distance())
    }

    /// How much the cinema's screen curves for this video, its own or the
    /// global curve.
    pub fn cinema_curvature(&self, settings: &Settings) -> f32 {
        self.settings
            .cinema_curvature
            .unwrap_or_else(|| settings.cinema_curvature())
    }

    /// Whether a cinema room can be round this video: not while passthrough
    /// shows your room, or for a video whose own background is see-through.
    fn room_allowed(&self, settings: &Settings, passthrough_available: bool) -> bool {
        !(settings.passthrough && passthrough_available)
            && !self.shown_settings(&settings.default_view).chroma_key
            && self.format.alpha_pack_scale().is_none()
    }

    /// The room to have ready for this video: the one chosen, while it can
    /// show.
    pub fn room_to_load(
        &self,
        settings: &Settings,
        passthrough_available: bool,
    ) -> Option<fp_render::CinemaRoom> {
        self.wanted_room(settings)
            .filter(|_| self.room_allowed(settings, passthrough_available))
    }

    /// The cinema room round this video, when it shows.
    pub fn cinema_room(
        &self,
        settings: &Settings,
        passthrough_available: bool,
    ) -> Option<fp_render::CinemaRoom> {
        self.room_to_load(settings, passthrough_available)
            .filter(|_| self.player.info().video_stream().is_some())
    }

    /// Whether Adjust can offer this video a cinema room: a flat video's
    /// picture, where a room can show.
    pub fn rooms_offered(&self, settings: &Settings, passthrough_available: bool) -> bool {
        fp_render::CinemaRoom::any_available()
            && self.format.projection == format::Projection::Flat
            && self.player.info().video_stream().is_some()
            && self.room_allowed(settings, passthrough_available)
    }

    /// What is shown now: [`Self::settings`] with the global chroma
    /// key unless this video has its own, the global background while it
    /// follows that, and the backdrop's colour once found, until a colour is
    /// picked for this video.
    pub fn shown_settings(&self, global: &ViewSettings) -> ViewSettings {
        let mut s = self.settings.with_global_key(global);
        if s.environment == BackgroundEnvironment::UseGlobal {
            s.background = global.background;
        }
        s.subtitle_colour = s.subtitle_colour.or(global.subtitle_colour);
        if let Some(c) = self.found_colour() {
            s.key_color = c;
        }
        s
    }

    /// The colour found for this video's chroma key, while none is picked.
    pub fn found_colour(&self) -> Option<[f32; 3]> {
        match self.backdrop.state {
            Backdrop::Found(c) if self.colour_open => Some(c),
            _ => None,
        }
    }

    /// A colour was picked for this video: the one found no longer applies.
    pub fn colour_picked(&mut self) {
        self.colour_open = false;
    }

    /// Whether the backdrop is to be searched for: the chroma key is on, no
    /// colour is picked for this video, and its own mask isn't in use, its
    /// red corners being no backdrop.
    pub fn wants_backdrop(&self, global: &ViewSettings) -> bool {
        let s = self.settings.with_global_key(global);
        self.colour_open && s.chroma_key && self.format.alpha_pack_scale().is_none()
    }

    /// Takes the search's answer once it has one. A video with its own
    /// chroma key, turned on in this session with no colour picked, keeps
    /// the colour found, saved as the Passthrough tab saves it.
    pub fn poll_backdrop(&mut self) {
        let before = self.backdrop.state;
        self.backdrop.poll();
        if before == Backdrop::Looking
            && let Some(c) = self.found_colour()
            && self.settings.own_key()
        {
            self.settings.key_color = c;
            self.key_changed();
        }
    }

    /// Looks at the picture for the format, once, when little but its shape
    /// says what the video is. It waits until the video has read ahead, so
    /// as not to take a slow connection from it.
    pub fn search_format(&mut self, opener: &Arc<Opener>) {
        if self.evidence != Evidence::User
            && let Some(reader) = &mut self.format_search
            && !reader.started()
        {
            let st = self.player.stats();
            if !st.read_enough && !st.read_to_end {
                return;
            }
            let duration = self.player.duration();
            let find = crate::services::prober::format_by_picture;
            reader.start(opener.clone(), duration, "format", find);
        }
    }

    /// Takes the search's answer once it has one, and keeps it with the
    /// video. True when the video now plays in another format.
    pub fn poll_format(&mut self, library: &Library) -> bool {
        let Some(found) = self.format_search.as_mut().and_then(SecondReader::poll) else {
            return false;
        };
        self.format_search = None;
        let Some(found) = found else {
            return false;
        };
        log::info!("the picture shows {}", found.format.label());
        self.detected = found;
        if let Some(id) = self.record_id
            && let Err(e) = library.set_detected(id, self.detected)
        {
            log::warn!("saving the format: {e}");
        }
        // Picked by hand meanwhile: that stays.
        if self.evidence == Evidence::User {
            return false;
        }
        self.evidence = found.evidence;
        std::mem::replace(&mut self.format, found.format) != found.format
    }

    /// Saves progress every few seconds and at the end.
    pub fn save_progress(&mut self, library: &Library, force: bool) {
        if !force && self.last_save.elapsed().as_secs_f64() < 5.0 {
            return;
        }
        self.last_save = Instant::now();
        let finished = self.player.state() == PlayerState::Ended;
        if let Some(s) = self.session
            && let Err(e) = library.update_playback(s, self.player.position(), finished)
        {
            log::warn!("saving progress: {e}");
        }
    }

    /// Every frame: tells the video's server how watching goes.
    pub fn sync_watch(&mut self) {
        if let Some(pending) = &self.pending_watch {
            match pending.answer.try_recv() {
                Ok(session) => {
                    let source = pending.source.clone();
                    self.pending_watch = None;
                    self.watch = Some(Watch::start_session(
                        &self.reports,
                        source,
                        session,
                        self.player.position(),
                    ));
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => self.pending_watch = None,
            }
        }
        if let Some(w) = &mut self.watch {
            let p = &self.player;
            let state = p.state();
            w.update(
                p.position(),
                p.is_paused() || state == PlayerState::Ended,
                p.speed(),
                state != PlayerState::Buffering,
            );
        }
    }

    /// Every few seconds: when software decoding falls behind, says why in
    /// the control bar (the picture stutters with no other explanation).
    /// When Steam's browser holds the decoder and ending its helper makes
    /// room, Free decoder shows right away. `hardware_on` is the hardware
    /// decoding setting; returns true when a notice was just put up.
    pub fn watch_decoding(&mut self, hardware_on: bool) -> bool {
        if hardware_on && !self.after_free_decoder && self.notice.is_none() {
            let st = self.player.stats();
            if !st.hardware
                && st.hardware_holders.browser_blocks
                && let Some(v) = self.player.info().video_stream()
            {
                self.notice = Some(slow_decode_notice(
                    v,
                    true,
                    st.hardware_error.as_deref(),
                    &st.hardware_holders,
                ));
                return true;
            }
        }
        if self.decode_check.0.elapsed().as_secs_f64() < DECODE_CHECK_SECS {
            return false;
        }
        let st = self.player.stats();
        let (_, stalls, dropped, shown) = self.decode_check;
        self.decode_check = (
            Instant::now(),
            st.stalls,
            st.frames_dropped,
            st.frames_shown,
        );
        if st.hardware || self.notice.is_some() || self.player.is_paused() {
            return false;
        }
        if !falling_behind(
            st.stalls - stalls,
            st.frames_dropped - dropped,
            st.frames_shown - shown,
        ) {
            return false;
        }
        let Some(v) = self.player.info().video_stream() else {
            return false;
        };
        let mut holders = st.hardware_holders.clone();
        if self.after_free_decoder {
            holders.browser_blocks = false;
        }
        let notice = slow_decode_notice(v, hardware_on, st.hardware_error.as_deref(), &holders);
        log::info!(
            "software decoding ({}, {} {}x{} {}) behind: {} stalls, {} of {} frames dropped; \
             hardware: {}; {}",
            st.video_decoder,
            v.codec,
            v.width,
            v.height,
            if v.pixel_format.is_empty() {
                "pixel format unknown"
            } else {
                &v.pixel_format
            },
            st.stalls - stalls,
            st.frames_dropped - dropped,
            st.frames_shown - shown + st.frames_dropped - dropped,
            match (&st.hardware_error, hardware_on) {
                (Some(e), _) => e.as_str(),
                (None, false) => "off in Settings",
                (None, true) => "not tried",
            },
            hardware_holders()
        );
        self.notice = Some(notice);
        true
    }

    /// Whether Free decoder shows, the first time this is asked while it does.
    pub fn take_free_offer(&mut self) -> bool {
        let offered = self.notice.as_ref().is_some_and(|n| n.free_decoder);
        offered && !std::mem::replace(&mut self.free_offer_taken, true)
    }

    /// Stops offering Free decoder on this open (freeing failed, or the
    /// reopen after it still fell back to software), showing the plain busy
    /// notice instead.
    pub fn suppress_free_decoder(&mut self, hardware_on: bool) {
        self.after_free_decoder = true;
        let st = self.player.stats();
        if st.hardware {
            return;
        }
        if self.notice.as_ref().is_none_or(|n| n.free_decoder)
            && let Some(v) = self.player.info().video_stream()
        {
            let mut holders = st.hardware_holders;
            holders.browser_blocks = false;
            self.notice = Some(slow_decode_notice(
                v,
                hardware_on,
                st.hardware_error.as_deref(),
                &holders,
            ));
        }
    }

    pub fn set_format(&mut self, library: &Library, format: Option<VideoFormat>) {
        self.format = format.unwrap_or(self.detected.format);
        self.evidence = if format.is_some() {
            Evidence::User
        } else {
            self.detected.evidence
        };
        if let Some(id) = self.record_id
            && let Err(e) = library.set_user_format(id, format)
        {
            log::warn!("saving format: {e}");
        }
    }

    /// The offer at this moment: Skip intro, Skip credits, or Up next in
    /// the last credits when `next` (another video follows), counting down
    /// with `autoplay`.
    pub fn skip_offer(&mut self, next: bool, autoplay: bool) -> Option<skips::Offer> {
        let (t, duration) = (self.player.position(), self.player.duration());
        let segments = segments(&self.request);
        if segments.is_empty() || duration <= 0.0 {
            return None;
        }
        self.skips.offer(segments, t, duration, next, autoplay)
    }

    /// With `automatic`, goes past the intro the video got to; whether it
    /// did. Called without it too, to know how far the video has been.
    pub fn skip_intro(&mut self, automatic: bool) -> bool {
        // Counted as got to, the end would make the intro one gone back to
        // when the video is played again.
        if self.player.state() == PlayerState::Ended {
            return false;
        }
        let (t, duration) = (self.player.position(), self.player.duration());
        let to = self
            .skips
            .past_intro(segments(&self.request), t, duration)
            .filter(|_| {
                automatic
                    && self.player.can_seek()
                    && matches!(
                        self.player.state(),
                        PlayerState::Playing | PlayerState::Buffering
                    )
            });
        if let Some(to) = to {
            self.player.seek(to, true);
        }
        to.is_some()
    }

    /// Goes back to the start of the part that repeats once its end is
    /// reached.
    pub fn repeat_part(&mut self) {
        let state = self.player.state();
        if matches!(state, PlayerState::Paused | PlayerState::Failed) {
            return;
        }
        let (t, seeks) = (self.player.position(), self.player.seeks());
        if let Some(start) = self.part.again(t, seeks, state == PlayerState::Ended) {
            self.player.seek(start, true);
            self.player.play();
        }
    }

    /// Whether a part of it repeats now, so it doesn't get to its end.
    pub fn repeats_part(&self) -> bool {
        self.part.repeats(self.player.seeks())
    }

    /// Puts a flat screen the way the browse panel is turned, `yaw`
    /// degrees (left positive), as it opens: upright, at eye height.
    pub fn place_flat(&mut self, yaw: f32) {
        if self.format.projection == format::Projection::Flat {
            for s in [&mut self.settings, &mut self.saved_settings] {
                [s.yaw, s.pitch] = [yaw, 0.0];
            }
        }
    }

    /// What opens it again from where it is.
    pub fn request_from_here(&self) -> OpenRequest {
        OpenRequest {
            start_at: Some(self.player.position()),
            paused: self.player.is_paused(),
            ..self.request.clone()
        }
    }

    /// What it keeps when it opens again: see [`Self::keep`].
    pub fn kept(&self) -> Kept {
        let flat = self.format.projection == format::Projection::Flat;
        let s = &self.settings;
        Kept {
            part: self.part.reopened(),
            skips: self.skips.clone(),
            speed: self.player.speed(),
            place: flat.then_some([s.yaw, s.pitch]),
            unsaved: self.settings_dirty.then(|| {
                let own = kept_with_video(*s, self.format);
                (own, self.colour_open)
            }),
            last_subtitles: self
                .last_subtitles
                .and_then(|pick| subtitles::saved(pick, &self.subtitle_files)),
        }
    }

    /// Goes on as the viewer had it before it opened again.
    pub fn keep(&mut self, kept: Kept) {
        (self.part, self.skips) = (kept.part, kept.skips);
        self.player.set_speed(kept.speed);
        let place = [self.settings.yaw, self.settings.pitch];
        if let Some((settings, colour_open)) = kept.unsaved {
            self.settings = settings;
            self.colour_open = colour_open;
            self.settings_dirty = true;
        }
        // Another video track can be flat where this one was not.
        if self.format.projection == format::Projection::Flat {
            let [yaw, pitch] = kept.place.unwrap_or(place);
            for s in [&mut self.settings, &mut self.saved_settings] {
                [s.yaw, s.pitch] = [yaw, pitch];
            }
        }
        let name = last_segment(&self.request.location);
        let server = self.server_info(&name);
        let info = server.as_ref().unwrap_or_else(|| self.tracks());
        self.last_subtitles = kept
            .last_subtitles
            .and_then(|s| subtitles::restored(&s, info, &self.subtitle_files));
    }

    /// This video's format with its see-through mask turned on or off, when
    /// it is a side-by-side VR video and so could carry one. There is no
    /// screen to show the room around, so this is what the Room button does.
    pub fn mask_toggled(&self) -> Option<VideoFormat> {
        let f = self.format;
        (f.projection != format::Projection::Flat && f.stereo.is_side_by_side()).then_some(
            VideoFormat {
                alpha_packed: !f.alpha_packed,
                ..f
            },
        )
    }

    /// Saves the adjustments with the video: true when saved, false when the
    /// video isn't in the library (its notice says so). A failure keeps them
    /// unsaved, to save again.
    pub fn save_settings(&mut self, library: &Library) -> fp_library::Result<bool> {
        let Some(id) = self.record_id else {
            self.notice = Some(Notice::new(
                tr!("notice-pill-not-saved"),
                tr!("notice-not-in-library"),
            ));
            return Ok(false);
        };
        library
            .set_view_settings(id, Some(&kept_with_video(self.settings, self.format)))
            .inspect_err(|e| log::warn!("saving adjustments: {e}"))?;
        self.settings_dirty = false;
        self.saved_settings = self.settings;
        Ok(true)
    }

    /// Saves the tracks picked in the player, which the video opens with
    /// next time; what wasn't picked keeps following the settings.
    pub fn save_tracks(&self, library: &Library) {
        let Some(id) = self.record_id else { return };
        if let Err(e) = library.set_tracks(id, &self.picked) {
            log::warn!(
                "saving the tracks picked for {}: {e}",
                self.request.location
            );
        }
    }

    /// Saves this video's chroma key and mask (the Passthrough tab) without
    /// the other, unsaved adjustments: the tab promises it is kept with the
    /// video, and toggling it every time was the result of waiting for Save.
    pub fn save_key(&mut self, library: &Library, force: bool) {
        if !self.key_pending || (!force && self.key_saved_at.elapsed().as_secs_f64() < 0.5) {
            return;
        }
        self.key_pending = false;
        self.key_saved_at = Instant::now();
        let Some(id) = self.record_id else {
            return;
        };
        let mut saved = self.saved_settings;
        saved.set_key(&self.settings);
        saved.key_own = self.settings.key_own;
        saved.mask_second = self.settings.mask_second;
        match library.set_view_settings(id, Some(&kept_with_video(saved, self.format))) {
            Ok(()) => {
                self.saved_settings = saved;
                self.settings_dirty = self.settings != saved;
            }
            Err(e) => log::warn!("saving the background removal: {e}"),
        }
    }

    /// The Passthrough tab changed the chroma key; [`Self::save_key`] saves it.
    pub fn key_changed(&mut self) {
        self.key_pending = true;
    }

    /// The format picked for this video: none on Automatic.
    pub fn picked_format(&self) -> Option<VideoFormat> {
        (self.evidence == Evidence::User).then_some(self.format)
    }

    /// What a preset keeps of this video: its adjustments as they are saved
    /// with it, those that follow `settings` as they are now, and the format
    /// picked.
    pub fn preset_parts(&self, settings: &Settings) -> (ViewSettings, Option<VideoFormat>) {
        (
            settings.settled(&kept_with_video(self.settings, self.format)),
            self.picked_format(),
        )
    }

    /// The preset of `settings` this video has everything of.
    pub fn matching_preset(&self, settings: &Settings) -> Option<usize> {
        let flat = self.format.projection == format::Projection::Flat;
        settings.matching_preset(&self.settings, self.picked_format(), flat)
    }

    /// Bookmarks where the video is; false, adding none, when the viewer
    /// has one there already.
    pub fn add_bookmark(&mut self, library: &Library) -> fp_library::Result<bool> {
        let t = self.player.position();
        if bookmarked_near(&self.markers, t) {
            return Ok(false);
        }
        let name = tr!("bookmark-name", time = fmt_time(t));
        let rows = match self.record_id {
            Some(id) => vec![library.add_marker(id, t, &name)?],
            None => Vec::new(),
        };
        self.markers.push(Marker {
            time: t,
            name,
            bookmark: Some(rows),
        });
        collapse(&mut self.markers);
        Ok(true)
    }

    /// Removes the viewer's bookmark at `index` in [`Self::markers`], with
    /// every row of it the library holds. Chapters stay.
    pub fn remove_bookmark(&mut self, index: usize, library: &Library) -> fp_library::Result<()> {
        remove_bookmark(&mut self.markers, index, library)
    }

    /// Saves where the video was and closes it. The player's threads are
    /// stopped and joined on a thread of their own: one can be inside a
    /// network read or a long software decode, and waiting for it here
    /// froze the headset's frame loop (quitting while a 10-bit file over
    /// SMB was buffering hung the app).
    pub fn close(mut self, library: &Library) {
        self.trickplay = None;
        self.save_progress(library, true);
        self.save_key(library, true);
        // Until its server takes where a download was left, the headset's
        // resume point is the newer one, and [`crate::services::offline_plays`] tells
        // it. Without a session the headset kept none.
        let note = |library: &Library, id, offline| {
            if let Err(e) = library.set_played_offline(id, offline) {
                log::warn!("noting where the download was watched: {e}");
            }
        };
        if self.downloaded
            && self.session.is_some()
            && let Some(id) = self.record_id
        {
            note(library, id, true);
        }
        if let Some(w) = self.watch.take() {
            let (library, id) = (library.clone(), self.record_id);
            // Near the end, the server counts it as watched.
            w.stop(self.player.position(), move |heard| {
                if let Some(id) = id.filter(|_| heard) {
                    note(&library, id, false);
                }
            });
        }
        let player = self.player;
        let closing = std::thread::Builder::new()
            .name("fp-close".into())
            .spawn(move || {
                let t = Instant::now();
                drop(player);
                log::info!("video closed in {} ms", t.elapsed().as_millis());
            });
        match closing {
            Ok(h) => lock(&CLOSING).push(h),
            // The player was dropped (closed) here.
            Err(e) => log::warn!("cannot start close thread: {e}"),
        }
    }
}

/// Who in FramePlayerX holds hardware decoders, for the log when a video
/// cannot get one: sessions left by videos that never finished closing
/// keep every later video in software until a restart.
fn hardware_holders() -> String {
    let closing = lock(&CLOSING).iter().filter(|h| !h.is_finished()).count();
    format!(
        "FramePlayerX holds {} hardware decoder session(s), {closing} closed video(s) still closing",
        fp_media::hardware_sessions()
    )
}

/// Players still closing (see [`Playback::close`]).
static CLOSING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

/// How long opening a video waits for the previous one to close.
const CLOSE_WAIT: Duration = Duration::from_secs(5);

/// Waits up to `limit` for closing players to finish; true when none is
/// left.
pub fn wait_closed(limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    let mut closing = lock(&CLOSING);
    loop {
        let (done, open): (Vec<_>, Vec<_>) = std::mem::take(&mut *closing)
            .into_iter()
            .partition(JoinHandle::is_finished);
        for h in done {
            let _ = h.join();
        }
        *closing = open;
        if closing.is_empty() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        drop(closing);
        std::thread::sleep(Duration::from_millis(10));
        closing = lock(&CLOSING);
    }
}

const DECODE_CHECK_SECS: f64 = 10.0;

/// Over one check period: playback stalled more than once waiting for the
/// decoder, or dropped more than 5% of frames.
fn falling_behind(stalls: u64, dropped: u64, shown: u64) -> bool {
    stalls >= 2 || dropped * 20 > dropped + shown
}

/// Whether the Frame's hardware decoder takes this stream.
fn has_hardware_decoder(v: &StreamInfo) -> bool {
    // Only an AV1 video asks the device.
    let av1 = v.codec == "av1" && fp_media::av1_hardware();
    hardware_decodes(v, fp_media::hevc_10bit_hardware(), av1)
}

/// 8-bit 4:2:0 HEVC and H.264, and AV1 where the device takes it (`av1`,
/// [`fp_media::av1_hardware`]), and 10-bit 4:2:0 HEVC and AV1 when
/// `ten_bit_q10c` (the renderer shows Q10C, see
/// [`fp_media::set_hevc_10bit_hardware`]). Not interlaced H.264, nor video
/// being deinterlaced, which takes pictures in memory.
fn hardware_decodes(v: &StreamInfo, ten_bit_q10c: bool, av1: bool) -> bool {
    let codec = match v.codec.as_str() {
        "hevc" | "h264" => true,
        "av1" => av1,
        _ => false,
    };
    let depth = v.bit_depth <= 8
        || (ten_bit_q10c && matches!(v.codec.as_str(), "hevc" | "av1") && v.bit_depth == 10);
    codec
        && depth
        && v.chroma() == "4:2:0"
        && !v.deinterlaced
        && !(v.interlaced && v.codec == "h264")
}

/// The stream's codec, with its bit depth and chroma when they are not
/// plain 8-bit 4:2:0 ("10-bit HEVC", "4:2:2 HEVC"), and whether it is
/// interlaced.
fn stream_desc(v: &StreamInfo) -> String {
    let codec = match v.codec.as_str() {
        "hevc" if v.mv_hevc => "MV-HEVC".to_string(),
        "hevc" => "HEVC".to_string(),
        "h264" => "H.264".to_string(),
        "av1" => "AV1".to_string(),
        "vp9" => "VP9".to_string(),
        c => c.to_uppercase(),
    };
    let chroma = v.chroma();
    let desc = match (v.bit_depth > 8, chroma != "4:2:0") {
        (true, true) => format!("{}-bit {chroma} {codec}", v.bit_depth),
        (true, false) => format!("{}-bit {codec}", v.bit_depth),
        (false, true) => format!("{chroma} {codec}"),
        (false, false) => codec,
    };
    if v.interlaced || v.deinterlaced {
        tr!("decoder-stream-interlaced", stream = desc)
    } else {
        desc
    }
}

/// Why a video decodes in software, for the stream info: the hardware
/// decoder's error when it was tried (less the "unsupported: " most start
/// with), else why it wasn't.
pub(crate) fn software_reason(
    v: &StreamInfo,
    hardware_on: bool,
    hardware_error: Option<&str>,
) -> String {
    match hardware_error {
        Some(e) if e.contains("no V4L2 decoder") => {
            tr!("decoder-why-none", stream = stream_desc(v))
        }
        Some(e) => e.strip_prefix("unsupported: ").unwrap_or(e).to_string(),
        None if !has_hardware_decoder(v) => tr!("decoder-why-none", stream = stream_desc(v)),
        None if !hardware_on => tr!("decoder-why-off").to_string(),
        None => tr!("decoder-why-untried").to_string(),
    }
}

/// A warning pill on the control bar: a few words, and all of it in the tip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub label: String,
    pub detail: String,
    /// Selecting the pill opens the video again, to try the hardware
    /// decoder once more.
    pub retry: bool,
    /// Pressing the pill ends the Steam browser helpers holding the hardware
    /// decoder and reopens the video.
    pub free_decoder: bool,
}

impl Notice {
    fn new(label: impl Into<String>, detail: impl Into<String>) -> Notice {
        Notice {
            label: label.into(),
            detail: detail.into(),
            retry: false,
            free_decoder: false,
        }
    }

    fn free_decoder(label: impl Into<String>, detail: impl Into<String>) -> Notice {
        Notice {
            free_decoder: true,
            ..Notice::new(label, detail)
        }
    }
}

/// A program holding the hardware decoder, as the person in the headset knows
/// it.
fn holder_name(program: &str) -> String {
    match program {
        "steam" => "Steam".into(),
        "steamwebhelper" => tr!("decoder-holder-steam-browser").to_string(),
        other => other.into(),
    }
}

/// Why a software-decoded video stutters, and what plays smoothly instead.
/// `hardware_on` is the hardware decoding setting; `hardware_error` why the
/// hardware decoder, when tried, is not decoding, and `holders` who held it.
pub(crate) fn slow_decode_notice(
    v: &StreamInfo,
    hardware_on: bool,
    hardware_error: Option<&str>,
    holders: &fp_media::SessionHolders,
) -> Notice {
    let desc = stream_desc(v);
    if !has_hardware_decoder(v) || hardware_error.is_some_and(|e| e.contains("no V4L2 decoder")) {
        return Notice::new(
            tr!("decoder-pill-none"),
            tr!("decoder-notice-none", stream = desc),
        );
    }
    if !hardware_on {
        return Notice::new(
            tr!("decoder-pill-off"),
            tr!("decoder-notice-off", stream = desc),
        );
    }
    let size = format!("{}x{}", v.width, v.height);
    if hardware_error.is_some_and(|e| e.contains("too big")) {
        return Notice::new(
            tr!("decoder-pill-too-big"),
            tr!("decoder-notice-too-big", stream = desc, size = size),
        );
    }
    if holders.browser_blocks {
        return Notice::free_decoder(
            tr!("decoder-pill-free"),
            tr!("decoder-notice-browser", stream = desc),
        );
    }
    if holders.recording_blocks {
        return Notice::new(
            tr!("decoder-pill-busy"),
            tr!("decoder-notice-recording", stream = desc),
        );
    }
    // Not busy: it refused to start with nothing else on it, and may start
    // when tried again.
    if holders.nobody_else {
        return Notice {
            retry: true,
            ..Notice::new(
                tr!("decoder-pill-failed"),
                tr!("decoder-notice-failed", stream = desc),
            )
        };
    }
    // Out of decoder memory or sessions: other apps hold the hardware decoder.
    let busy = hardware_error.is_none_or(|e| {
        let e = e.to_ascii_lowercase();
        e.contains("memory") || e.contains("busy") || e.contains("no free")
    });
    if !busy {
        Notice::new(
            tr!("decoder-pill-refused"),
            tr!("decoder-notice-refused", stream = desc, size = size),
        )
    } else if holders.programs.is_empty() {
        Notice::new(
            tr!("decoder-pill-busy"),
            tr!("decoder-notice-busy", stream = desc),
        )
    } else {
        let names = holders
            .programs
            .iter()
            .map(|p| holder_name(p))
            .collect::<Vec<_>>()
            .join(", ");
        Notice::new(
            tr!("decoder-pill-busy"),
            tr!("decoder-notice-held", stream = desc, holders = names),
        )
    }
}

/// How long a jump over a damaged stretch holds the picture before
/// "Skipping damaged video…" shows: one through what was read ahead is over
/// in milliseconds, too soon to notice.
const SKIPPING_SHOWN_AFTER: Duration = Duration::from_secs(1);

/// Whether a jump, `skipping` now and since `since` (kept up to date here),
/// has held the picture for [`SKIPPING_SHOWN_AFTER`] by `now`.
fn held_long(since: &mut Option<Instant>, skipping: bool, now: Instant) -> bool {
    if !skipping {
        *since = None;
        return false;
    }
    now.duration_since(*since.get_or_insert(now)) >= SKIPPING_SHOWN_AFTER
}

/// The notice for `jumps` damaged stretches skipped, `skipped` seconds of
/// video in all (rounded up, so a short one doesn't read as none).
fn damage_notice(jumps: u64, skipped: f64) -> Option<Notice> {
    (jumps > 0).then(|| {
        Notice::new(
            tr!("notice-pill-damaged"),
            tr!(
                "notice-damaged",
                count = jumps,
                time = fmt_time(skipped.ceil())
            ),
        )
    })
}

fn damage_skip_step(seen_jumps: &mut u64, skipping: bool, total_jumps: u64) -> (bool, bool) {
    let completed = !skipping && total_jumps > *seen_jumps;
    if completed {
        *seen_jumps = total_jumps;
    }
    (skipping, completed)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn the_next_track_goes_round_and_needs_another() {
        let next = |items: &[u8], on: Option<u8>| after(items, |x| Some(*x) == on).copied();
        assert_eq!(next(&[4, 7, 9], Some(4)), Some(7));
        assert_eq!(next(&[4, 7, 9], Some(9)), Some(4));
        assert_eq!(next(&[4, 7, 9], None), Some(4), "none playing");
        assert_eq!(next(&[4], Some(4)), None);
        assert_eq!(next(&[], None), None);
    }

    #[test]
    fn repeated_bookmarks_show_once_and_are_removed_together() {
        let library = Library::open_in_memory().unwrap();
        let id = library
            .upsert(&fp_library::MediaUpsert::new("/videos/clip.mp4", "local"))
            .unwrap()
            .id;
        // Ten presses at one moment, from before repeats were prevented,
        // and one bookmark further on.
        for _ in 0..10 {
            library.add_marker(id, 60.2, "Bookmark 1:00").unwrap();
        }
        library.add_marker(id, 300.0, "Bookmark 5:00").unwrap();
        let info = fp_media::MediaInfo {
            name: "clip.mp4".into(),
            container: "mp4".into(),
            duration: 600.0,
            streams: Vec::new(),
            chapters: vec![fp_media::info::Chapter {
                start: 60.0,
                end: 120.0,
                title: "Opening".into(),
            }],
            hints: Default::default(),
            video: None,
            audio: None,
            title: None,
        };
        let record = library.get(id).unwrap();
        let mut m = markers(&info, None, record.as_ref(), &library);
        let shown: Vec<_> = m.iter().map(|m| (m.time, m.name.as_str())).collect();
        assert_eq!(
            shown,
            [
                (60.0, "Opening"),
                (60.2, "Bookmark 1:00"),
                (300.0, "Bookmark 5:00")
            ]
        );
        assert_eq!(m[0].bookmark, None);
        assert_eq!(m[1].bookmark.as_ref().map(Vec::len), Some(10));

        // Another press near a bookmark is a repeat; near a chapter it isn't.
        assert!(bookmarked_near(&m, 60.9));
        assert!(!bookmarked_near(&m, 61.5));
        assert!(!bookmarked_near(&m[..1], 60.0));

        // A chapter can't be removed; a bookmark goes with all its copies.
        remove_bookmark(&mut m, 0, &library).unwrap();
        assert_eq!(m.len(), 3);
        remove_bookmark(&mut m, 1, &library).unwrap();
        assert_eq!(m.len(), 2);
        let left: Vec<_> = library.markers(id).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].name, "Bookmark 5:00");
    }

    #[test]
    fn the_backdrop_is_found_in_a_second_read_of_the_file() {
        let dir = std::env::temp_dir().join(format!("fpx-backdrop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A person in front of a green screen, as a still picture.
        let path = dir.join("screen.png");
        image::RgbImage::from_fn(320, 180, |x, y| {
            if (140..180).contains(&x) && y > 50 {
                image::Rgb([170, 130, 110])
            } else {
                image::Rgb([40, 190, 70])
            }
        })
        .save(&path)
        .unwrap();
        let search = |location: &std::path::Path| {
            let mut s = BackdropSearch::new(None, location.to_string_lossy().into_owned(), None);
            s.start(Arc::new(Opener::new()), 0.0);
            let until = Instant::now() + Duration::from_secs(20);
            while s.state == Backdrop::Looking && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
                s.poll();
            }
            s.state
        };
        // The green at full strength.
        let Backdrop::Found([r, g, b]) = search(&path) else {
            panic!("no backdrop found");
        };
        assert!(
            r < 0.02 && g > 0.98 && (b - 0.2).abs() < 0.03,
            "{:?}",
            [r, g, b]
        );
        assert_eq!(search(&dir.join("gone.mp4")), Backdrop::NotFound);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn source_owned_requests_bind_the_owner_without_a_library_record() {
        let location = fp_sources::location::encode("server", "mb", "item=movie&version=edition");
        let mut request = OpenRequest {
            location,
            ..Default::default()
        };
        assert_eq!(
            request.bound_source_id().unwrap().as_deref(),
            Some("server")
        );
        request.source_id = Some("another-account".into());
        assert!(request.bound_source_id().is_err());
        request.source_id = None;
        request.location = "source://wrong/server/mb/item".into();
        assert!(request.bound_source_id().is_err());
        request.location = "http://public.example/movie.mp4".into();
        assert!(request.bound_source_id().unwrap().is_none());
    }

    #[test]
    fn an_entry_cannot_change_another_sources_saved_metadata() {
        let library = Library::open_in_memory().unwrap();
        let private = fp_sources::location::encode("private", "http", "clip.mp4");
        let id = library
            .upsert_entry(
                "private",
                &Entry::new("Private title", &private, EntryKind::Video),
            )
            .unwrap()
            .id;
        let opener = Opener::new();
        opener.insert_source(Arc::new(fp_sources::LocalSource::new(
            &fp_sources::LocalConfig {
                id: "public".into(),
                name: "Public".into(),
                root: "/".into(),
            },
        )));
        let request = OpenRequest {
            location: "/public/clip.mp4".into(),
            source_id: Some("public".into()),
            entry: Some(Entry::new("Changed title", private, EntryKind::Video)),
            ..Default::default()
        };
        assert!(
            open(
                request,
                &opener,
                &library,
                &Settings::default(),
                &Reports::start()
            )
            .is_err()
        );
        assert_eq!(library.get(id).unwrap().unwrap().title, "Private title");
        assert!(library.history(10).unwrap().is_empty());
    }

    #[test]
    fn videos_resume_from_their_server_else_the_headset_with_history_kept() {
        let on = Settings::default();
        let off = Settings {
            watch_history: false,
            ..Default::default()
        };
        let no_resume = Settings {
            resume: false,
            ..Default::default()
        };
        assert_eq!(resume_point(Some(30.0), Some(60.0), &on), Some(30.0));
        assert_eq!(resume_point(None, Some(60.0), &on), Some(60.0));
        assert_eq!(resume_point(Some(30.0), Some(60.0), &off), Some(30.0));
        assert_eq!(resume_point(None, Some(60.0), &off), None);
        assert_eq!(resume_point(Some(30.0), Some(60.0), &no_resume), None);
        assert_eq!(resume_point(Some(0.5), None, &on), None);
    }

    #[test]
    fn with_the_watch_history_off_a_play_keeps_nothing() {
        let library = Library::open_in_memory().unwrap();
        let stable = fp_sources::location::encode("rooted", "http", "clip.mp4");
        let id = library
            .upsert(&fp_library::MediaUpsert::new(&stable, "rooted"))
            .unwrap()
            .id;
        let opener = Opener::new();
        opener.insert_source(Arc::new(RootedClip {
            root: "http://old.example/videos/",
            opened: Default::default(),
        }));
        let settings = Settings {
            hardware_decoding: false,
            haptics_enabled: false,
            watch_history: false,
            ..Default::default()
        };
        let request = OpenRequest {
            location: stable.clone(),
            source_id: Some("rooted".into()),
            entry: Some(Entry::new("Clip", &stable, EntryKind::Video)),
            paused: true,
            ..Default::default()
        };
        let reports = Reports::start();
        let playback = open(request, &opener, &library, &settings, &reports)
            .unwrap()
            .playback;
        assert_eq!(playback.record_id, Some(id));
        playback.close(&library);
        assert!(library.history(10).unwrap().is_empty());
        assert!(!library.has_history().unwrap());
    }

    #[test]
    fn a_cast_video_keeps_nothing_and_uses_nothing_kept() {
        let library = Library::open_in_memory().unwrap();
        let clip = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../fp-media/tests/data/h264_long_gop.mp4"
        );
        let settings = Settings {
            hardware_decoding: false,
            haptics_enabled: false,
            ..Default::default()
        };
        let (opener, reports) = (Opener::new(), Reports::start());
        // The same address, watched before from the library.
        let id = library
            .upsert(&fp_library::MediaUpsert::new(clip, "local"))
            .unwrap()
            .id;
        let session = library.start_playback(id).unwrap();
        library.update_playback(session, 7.0, false).unwrap();
        let before = library.get(id).unwrap().unwrap();
        assert_eq!(before.resume_position, 7.0);

        let request = OpenRequest {
            location: clip.into(),
            entry: Some(Entry::new("Coral Reef", clip, EntryKind::Video)),
            paused: true,
            cast: true,
            ..Default::default()
        };
        let mut playback = open(request, &opener, &library, &settings, &reports)
            .unwrap()
            .playback;
        assert_eq!(playback.record_id, None);
        assert_eq!(playback.title, "Coral Reef");
        assert!(playback.player.position() < 1.0, "from the start");
        playback.player.seek(3.0, false);
        playback.save_progress(&library, true);
        playback.close(&library);
        assert_eq!(library.history(10).unwrap().len(), 1);
        assert_eq!(library.get(id).unwrap().unwrap(), before);
    }

    #[test]
    fn with_the_history_paused_a_play_keeps_nothing_and_the_history_still_resumes() {
        let library = Library::open_in_memory().unwrap();
        let stable = fp_sources::location::encode("rooted", "http", "clip.mp4");
        let id = library
            .upsert(&fp_library::MediaUpsert::new(&stable, "rooted"))
            .unwrap()
            .id;
        let opener = Opener::new();
        opener.insert_source(Arc::new(RootedClip {
            root: "http://old.example/videos/",
            opened: Default::default(),
        }));
        let settings = Settings {
            hardware_decoding: false,
            haptics_enabled: false,
            history_paused: true,
            ..Default::default()
        };
        let request = OpenRequest {
            location: stable.clone(),
            source_id: Some("rooted".into()),
            entry: Some(Entry::new("Clip", &stable, EntryKind::Video)),
            paused: true,
            ..Default::default()
        };
        let playback = open(request, &opener, &library, &settings, &Reports::start())
            .unwrap()
            .playback;
        assert_eq!(playback.record_id, Some(id));
        assert!(!playback.kept_in_history());
        playback.close(&library);
        assert!(library.history(10).unwrap().is_empty());
        // Where a video already in the history was left still counts.
        assert_eq!(resume_point(None, Some(60.0), &settings), Some(60.0));
    }

    #[test]
    fn titles_from_names() {
        assert_eq!(title_from_name("My.Video_2024.mkv"), "My Video 2024");
    }

    struct RootedClip {
        root: &'static str,
        opened: Arc<Mutex<Vec<(String, String)>>>,
    }

    impl Source for RootedClip {
        fn id(&self) -> &str {
            "rooted"
        }
        fn name(&self) -> &str {
            "Rooted clip"
        }
        fn kind(&self) -> fp_sources::SourceKind {
            fp_sources::SourceKind::Http
        }
        fn describe(&self) -> String {
            self.root.into()
        }
        fn canonical_location(&self, location: &str) -> Option<String> {
            let key = if fp_sources::is_source_location(location) {
                let reference = fp_sources::location::decode(location)?;
                if reference.source_id != self.id() || reference.kind != "http" {
                    return None;
                }
                reference.key
            } else {
                location.strip_prefix(self.root)?.into()
            };
            Some(fp_sources::location::encode(self.id(), "http", &key))
        }
        fn list(&self, _: Option<&str>) -> fp_sources::Result<Vec<Entry>> {
            Ok(Vec::new())
        }
        fn open(&self, location: &str) -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
            let reference = fp_sources::location::decode(location)
                .filter(|r| r.source_id == self.id() && r.kind == "http" && r.key == "clip.mp4")
                .ok_or_else(|| fp_sources::Error::Unsupported("not this source's clip".into()))?;
            lock(&self.opened).push((self.root.into(), reference.key));
            let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../fp-media/tests/data/h264_aac_180_LR.mp4");
            Ok(Arc::new(fp_core::source::FileSource::open(&clip)?))
        }
    }

    fn reopen_rooted_clip(legacy_collision: bool) {
        let library = Library::open_in_memory().unwrap();
        let stable = fp_sources::location::encode("rooted", "http", "clip.mp4");
        let original = "http://old.example/videos/clip.mp4";
        let canonical_id = library
            .upsert(&fp_library::MediaUpsert::new(&stable, "rooted"))
            .unwrap()
            .id;
        let canonical_view = ViewSettings {
            zoom: 1.25,
            brightness: 0.1,
            ..Default::default()
        };
        library
            .set_view_settings(canonical_id, Some(&canonical_view))
            .unwrap();
        let (expected_id, expected_view) = if legacy_collision {
            let id = library
                .upsert(&fp_library::MediaUpsert::new(original, "rooted"))
                .unwrap()
                .id;
            let view = ViewSettings {
                zoom: 1.75,
                brightness: -0.2,
                ..Default::default()
            };
            library.set_view_settings(id, Some(&view)).unwrap();
            library.set_favorite(id, true).unwrap();
            (id, view)
        } else {
            (canonical_id, canonical_view)
        };
        let playlist = library.create_playlist("Keep this version").unwrap();
        library.add_to_playlist(playlist, &[expected_id]).unwrap();
        let opened = Arc::new(Mutex::new(Vec::new()));
        let opener = Opener::new();
        opener.insert_source(Arc::new(RootedClip {
            root: "http://old.example/videos/",
            opened: opened.clone(),
        }));
        let settings = Settings {
            hardware_decoding: false,
            resume: false,
            haptics_enabled: false,
            ..Default::default()
        };
        let reports = Reports::start();
        let request = OpenRequest {
            location: original.into(),
            source_id: Some("rooted".into()),
            entry: Some(Entry::new("Clip", original, EntryKind::Video)),
            paused: true,
            ..Default::default()
        };
        let first = open(request, &opener, &library, &settings, &reports)
            .unwrap()
            .playback;
        assert_eq!(first.record_id, Some(expected_id));
        assert_eq!(first.settings, expected_view);
        assert_eq!(first.request.entry.as_ref().unwrap().location, stable);
        assert!(first.player.is_paused());
        assert!(!first.request.paused, "for this open only");
        let mut reopen = first.request.clone();
        reopen.paused = true;
        reopen.quality = Quality::Original;
        reopen.start_at = Some(0.0);
        first.close(&library);

        // Quality changes clone Playback.request. The source now has a
        // different endpoint and must receive the canonical entry, while
        // a legacy row retained after a collision must keep its own ID.
        opener.insert_source(Arc::new(RootedClip {
            root: "https://new.example/moved/",
            opened: opened.clone(),
        }));
        let second = open(reopen, &opener, &library, &settings, &reports)
            .unwrap()
            .playback;
        assert_eq!(second.record_id, Some(expected_id));
        assert_eq!(second.settings, expected_view);
        assert_eq!(second.request.entry.as_ref().unwrap().location, stable);
        assert_eq!(
            second.request.location,
            if legacy_collision { original } else { &stable }
        );
        assert_eq!(
            *lock(&opened),
            [
                ("http://old.example/videos/".into(), "clip.mp4".into()),
                ("https://new.example/moved/".into(), "clip.mp4".into()),
            ]
        );
        let history = library.history(10).unwrap();
        assert_eq!(history.len(), 2);
        assert!(history.iter().all(|entry| entry.media_id == expected_id));
        assert_eq!(
            library.playlist_items(playlist).unwrap()[0].record.id,
            expected_id
        );
        assert_eq!(
            library.get(canonical_id).unwrap().unwrap().view_settings,
            Some(canonical_view)
        );
        if legacy_collision {
            assert!(library.get(expected_id).unwrap().unwrap().favorite);
            assert!(library.get_by_location(original).unwrap().is_some());
        } else {
            assert!(library.get_by_location(original).unwrap().is_none());
        }
        second.close(&library);
        assert!(wait_closed(Duration::from_secs(5)));
    }

    #[test]
    fn canonical_entries_survive_endpoint_changes_and_quality_reopens() {
        reopen_rooted_clip(false);
    }

    #[test]
    fn colliding_legacy_history_keeps_its_user_data_on_quality_reopen() {
        reopen_rooted_clip(true);
    }

    /// A server that can transcode to 1080p or 720p using a real test clip.
    /// By default its original file cannot play.
    #[derive(Default)]
    struct Unplayable {
        files: Mutex<u32>,
        asked: Mutex<Vec<(String, f64)>>,
        plex: bool,
        original_available: bool,
        refuses_subtitles: bool,
        transcode_subtitles: Mutex<Vec<Option<String>>>,
        transcode_audio: Mutex<Vec<Option<String>>>,
    }

    fn open_test_clip() -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
        let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fp-media/tests/data/h264_aac_180_LR.mp4");
        Ok(Arc::new(fp_core::source::FileSource::open(&clip)?))
    }

    impl Source for Unplayable {
        fn id(&self) -> &str {
            "server"
        }
        fn name(&self) -> &str {
            "Server"
        }
        fn kind(&self) -> fp_sources::SourceKind {
            if self.plex {
                fp_sources::SourceKind::Plex
            } else {
                fp_sources::SourceKind::MediaBrowser
            }
        }
        fn describe(&self) -> String {
            String::new()
        }
        fn list(&self, _: Option<&str>) -> fp_sources::Result<Vec<Entry>> {
            Ok(Vec::new())
        }
        fn open(&self, _: &str) -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
            *lock(&self.files) += 1;
            if self.original_available {
                return open_test_clip();
            }
            if self.plex {
                return Err(fp_sources::Error::Unsupported(
                    "Plex requires conversion".into(),
                ));
            }
            Ok(Arc::new(fp_core::source::MemorySource(vec![7; 64 << 10])))
        }
        fn watch_session(&self, _: &Entry) -> Option<fp_sources::WatchSession> {
            Some(fp_sources::WatchSession {
                item: "1".into(),
                title: "Film".into(),
                endpoint: None,
                id: "session".into(),
                duration_ms: Some(300000),
                media_id: self.plex.then(|| "10".into()),
                audio_stream: None,
                subtitle_stream: None,
            })
        }
        fn playback_tracks(&self, _: &Entry) -> fp_sources::Result<Vec<fp_sources::PlaybackTrack>> {
            let track = |id: &str, index, subtitle, language: &str| fp_sources::PlaybackTrack {
                id: id.into(),
                index: Some(index),
                location: None,
                subtitle,
                title: "Server track".into(),
                language: Some(language.into()),
                codec: String::new(),
                selected: index != 3,
                ..Default::default()
            };
            Ok(if self.plex {
                vec![track("301", 2, true, "eng")]
            } else {
                vec![
                    track("2", 1, false, "eng"),
                    track("4", 3, false, "ger"),
                    track("5", 4, true, "eng"),
                ]
            })
        }
        fn transcode_targets(&self, _: &Entry) -> Vec<TranscodeTarget> {
            [1080, 720]
                .map(|h| TranscodeTarget {
                    id: h.to_string(),
                    label: format!("{h}p"),
                    height: Some(h),
                    bitrate: None,
                    automatic: true,
                    seekable: true,
                })
                .to_vec()
        }
        fn open_transcode(
            &self,
            _: &str,
            id: &str,
            start: f64,
        ) -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
            lock(&self.asked).push((id.to_string(), start));
            open_test_clip()
        }
        fn open_transcode_session(
            &self,
            location: &str,
            id: &str,
            start: f64,
            session: &fp_sources::WatchSession,
        ) -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
            lock(&self.transcode_subtitles).push(session.subtitle_stream.clone());
            lock(&self.transcode_audio).push(session.audio_stream.clone());
            if self.refuses_subtitles && session.subtitle_stream.is_some() {
                return Err(fp_sources::Error::Unsupported("subtitles".into()));
            }
            self.open_transcode(location, id, start)
        }
    }

    /// A Jellyfin-like server out of reach: everything but a watch session
    /// fails, and that answers only when `answers`.
    #[derive(Default)]
    struct OutOfReach {
        asked: Mutex<Vec<&'static str>>,
        answers: bool,
        reports_taken: bool,
    }

    impl Source for OutOfReach {
        fn id(&self) -> &str {
            "far"
        }
        fn name(&self) -> &str {
            "Far"
        }
        fn kind(&self) -> fp_sources::SourceKind {
            fp_sources::SourceKind::MediaBrowser
        }
        fn describe(&self) -> String {
            String::new()
        }
        fn list(&self, _: Option<&str>) -> fp_sources::Result<Vec<Entry>> {
            Err(fp_sources::Error::Io(std::io::Error::other("unreachable")))
        }
        fn open(&self, _: &str) -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
            lock(&self.asked).push("open");
            Err(fp_sources::Error::Io(std::io::Error::other("unreachable")))
        }
        fn details(&self, _: &Entry) -> fp_sources::Result<Entry> {
            lock(&self.asked).push("details");
            Err(fp_sources::Error::Io(std::io::Error::other("unreachable")))
        }
        fn sidecars(&self, _: &Entry) -> fp_sources::Result<fp_sources::Sidecars> {
            lock(&self.asked).push("sidecars");
            Err(fp_sources::Error::Io(std::io::Error::other("unreachable")))
        }
        fn transcode_targets(&self, _: &Entry) -> Vec<TranscodeTarget> {
            lock(&self.asked).push("targets");
            Vec::new()
        }
        fn watch_session(&self, _: &Entry) -> Option<fp_sources::WatchSession> {
            self.answers.then(|| fp_sources::WatchSession {
                item: "1".into(),
                title: "Film".into(),
                endpoint: None,
                id: "far-session".into(),
                duration_ms: None,
                media_id: None,
                audio_stream: None,
                subtitle_stream: None,
            })
        }
        fn report_watch(
            &self,
            _: &fp_sources::WatchSession,
            _: fp_sources::WatchEvent,
        ) -> fp_sources::Result<()> {
            if self.reports_taken {
                Ok(())
            } else {
                Err(fp_sources::Error::Io(std::io::Error::other("unreachable")))
            }
        }
    }

    /// Plays the downloaded film of `server` from the library, then
    /// closes it; whether its download is noted as watched offline.
    fn play_download(server: Arc<OutOfReach>) -> bool {
        let dir = std::env::temp_dir().join(format!(
            "fp-playback-download-{}-{}",
            std::process::id(),
            server.answers as u8 + 2 * server.reports_taken as u8
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fp-media/tests/data/h264_aac_180_LR.mp4");
        std::fs::copy(&clip, dir.join("Film.mp4")).unwrap();
        std::fs::write(
            dir.join("Film.en.srt"),
            "1\n00:00:00,000 --> 00:00:01,000\nHi\n",
        )
        .unwrap();
        let library = Library::open_in_memory().unwrap();
        let location = "mb:http://far#item=1";
        let id = library
            .upsert(&fp_library::MediaUpsert::new(location, "far"))
            .unwrap()
            .id;
        let folder = dir.to_string_lossy().into_owned();
        library.add_download(id, &folder, "Film.mp4", None).unwrap();
        let subtitle = SubtitleFile {
            name: "Film.en.srt".into(),
            location: "Film.en.srt".into(),
            language: Some("en".into()),
            language_name: None,
            flags: Default::default(),
        };
        library
            .set_download_side_files(id, &[subtitle], &[])
            .unwrap();
        library.finish_download(id, 1).unwrap();
        let opener = Opener::new();
        opener.insert_source(server.clone());
        let settings = Settings {
            hardware_decoding: false,
            haptics_enabled: false,
            ..Settings::default()
        };
        let reports = Reports::start();
        let req = OpenRequest {
            location: location.into(),
            source_id: Some("far".into()),
            title: Some("Film".into()),
            paused: true,
            ..Default::default()
        };
        let began = Instant::now();
        let mut pb = open(req, &opener, &library, &settings, &reports)
            .unwrap()
            .playback;
        assert!(began.elapsed() < Duration::from_secs(10));
        assert!(pb.downloaded && !pb.streams);
        assert_eq!(pb.record_id, Some(id));
        assert_eq!(pb.subtitle_files.len(), 1, "its subtitles came with it");
        assert!(pb.subtitle_files[0].location.ends_with("/Film.en.srt"));
        assert!(
            lock(&server.asked).is_empty(),
            "its server was asked {:?}",
            lock(&server.asked)
        );
        // Its server hears of it once it answers.
        let deadline = Instant::now() + Duration::from_secs(5);
        while server.answers && pb.watch.is_none() && Instant::now() < deadline {
            pb.sync_watch();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(pb.watch.is_some(), server.answers);
        reports.flush(Duration::from_secs(5));
        pb.close(&library);
        assert!(wait_closed(Duration::from_secs(5)));
        reports.flush(Duration::from_secs(5));
        let offline = library.played_offline(id).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        offline
    }

    #[test]
    fn a_download_plays_without_asking_its_server_and_notes_when_it_heard_nothing() {
        assert!(play_download(Arc::new(OutOfReach::default())));
        assert!(play_download(Arc::new(OutOfReach {
            answers: true,
            ..Default::default()
        })));
        assert!(!play_download(Arc::new(OutOfReach {
            answers: true,
            reports_taken: true,
            ..Default::default()
        })));
    }

    fn open_from(
        server: Arc<Unplayable>,
        quality: Quality,
        transcode: Option<&str>,
    ) -> Result<Opened, String> {
        let opener = Opener::new();
        opener.insert_source(server);
        let mut entry = Entry::new("Film", "mb:http://s#item=1", EntryKind::Video);
        entry.duration = Some(300.0);
        let req = OpenRequest {
            location: entry.location.clone(),
            source_id: Some("server".into()),
            entry: Some(entry),
            start_at: Some(30.0),
            quality,
            transcode: transcode.map(str::to_string),
            ..Default::default()
        };
        let settings = Settings {
            resume: false,
            ..Settings::default()
        };
        let lib = Library::open_in_memory().unwrap();
        open(req, &opener, &lib, &settings, &Reports::start())
    }

    #[test]
    fn a_file_that_cannot_play_plays_the_servers_transcode() {
        let server = Arc::new(Unplayable::default());
        let pb = open_from(server.clone(), Quality::Automatic, None)
            .unwrap()
            .playback;
        assert_eq!(pb.transcoding.as_ref().map(|t| t.id.as_str()), Some("1080"));
        assert_eq!(pb.request.transcode.as_deref(), Some("1080"));
        assert!(
            pb.notice
                .as_ref()
                .is_some_and(|n| n.detail.contains("1080p"))
        );
        // From where it was asked, as long as the video, and it seeks.
        assert_eq!(*lock(&server.asked), [("1080".to_string(), 30.0)]);
        assert_eq!(pb.player.duration(), 300.0);
        assert!(pb.player.can_seek());
        assert_eq!(pb.targets.len(), 2);
    }

    #[test]
    fn free_decoder_is_offered_to_do_unasked_once() {
        let mut pb = open_from(Arc::new(Unplayable::default()), Quality::Automatic, None)
            .unwrap()
            .playback;
        assert!(!pb.take_free_offer(), "another notice");
        pb.notice = Some(Notice::free_decoder("Free decoder", ""));
        assert!(pb.take_free_offer());
        assert!(!pb.take_free_offer());
    }

    #[test]
    fn a_video_starts_in_the_audio_language_unless_a_track_is_picked() {
        let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fp-media/tests/data/audio_languages.mkv");
        // English, a German commentary, German.
        let plays = |language: Option<&str>, picked| {
            let req = OpenRequest {
                location: clip.to_string_lossy().into_owned(),
                picked: fp_library::PickedTracks {
                    audio: picked,
                    ..Default::default()
                },
                ..Default::default()
            };
            let settings = Settings {
                audio_language: language.map(Into::into),
                ..Settings::default()
            };
            let lib = Library::open_in_memory().unwrap();
            let reports = Reports::start();
            let opened = open(req, &Opener::new(), &lib, &settings, &reports).unwrap();
            opened.playback.player.audio_stream()
        };
        assert_eq!(plays(None, None), Some(1));
        assert_eq!(plays(Some("de"), None), Some(3), "not the commentary");
        assert_eq!(plays(Some("fr"), None), Some(1));
        assert_eq!(plays(Some("de"), Some(2)), Some(2), "picked");
        assert_eq!(plays(Some("de"), Some(9)), Some(3), "picked, but gone");
    }

    #[test]
    fn a_transcode_is_asked_for_in_the_audio_language() {
        let asked = |language: Option<&str>, picked, plex| {
            let server = Arc::new(Unplayable {
                plex,
                ..Default::default()
            });
            let opener = Opener::new();
            opener.insert_source(server.clone());
            let req = OpenRequest {
                location: "mb:http://s#item=1".into(),
                source_id: Some("server".into()),
                quality: Quality::Transcode("720".into()),
                transcode: Some("720".into()),
                picked: fp_library::PickedTracks {
                    audio: picked,
                    ..Default::default()
                },
                ..Default::default()
            };
            let settings = Settings {
                audio_language: language.map(Into::into),
                ..Settings::default()
            };
            let lib = Library::open_in_memory().unwrap();
            open(req, &opener, &lib, &settings, &Reports::start()).unwrap();
            lock(&server.transcode_audio).clone()
        };
        assert_eq!(asked(None, None, false), [Some("2".into())], "its default");
        assert_eq!(asked(Some("de"), None, false), [Some("4".into())]);
        assert_eq!(asked(Some("de"), Some(1), false), [Some("2".into())]);
        assert_eq!(asked(Some("de"), None, true), [None], "Plex's own");
    }

    #[test]
    fn a_transcode_carries_the_files_subtitles_when_the_server_can() {
        for refuses_subtitles in [false, true] {
            let server = Arc::new(Unplayable {
                refuses_subtitles,
                ..Default::default()
            });
            let opener = Opener::new();
            opener.insert_source(server.clone());
            let req = OpenRequest {
                location: "mb:http://s#item=1".into(),
                source_id: Some("server".into()),
                quality: Quality::Transcode("720".into()),
                transcode: Some("720".into()),
                picked: fp_library::PickedTracks {
                    subtitles: Some(fp_library::PickedSubtitles::Stream(4)),
                    ..Default::default()
                },
                ..Default::default()
            };
            let lib = Library::open_in_memory().unwrap();
            let pb = open(req, &opener, &lib, &Settings::default(), &Reports::start())
                .unwrap()
                .playback;
            let mut asked = vec![Some("5".into())];
            asked.extend(refuses_subtitles.then_some(None));
            assert_eq!(*lock(&server.transcode_subtitles), asked);
            let listed: Vec<_> = pb.tracks().streams.iter().map(|s| s.index).collect();
            assert_eq!(listed, [1, 3, 4], "the file's, not the stream's");
            assert_eq!(pb.audio_playing(), Some(1));
            assert_eq!(
                pb.file_tracks.unwrap().subtitles.is_none(),
                refuses_subtitles
            );
        }
    }

    #[test]
    fn a_video_opened_again_goes_on_as_it_was_left() {
        let server = || {
            Arc::new(Unplayable {
                plex: true,
                original_available: true,
                ..Default::default()
            })
        };
        let opened = |quality, id| open_from(server(), quality, id).unwrap().playback;
        let mut was = opened(Quality::Original, None);
        let vr = was.format;
        was.player.set_speed(1.5);
        was.part.mark_start(12.0);
        was.last_subtitles = Some(Pick::Stream(2));
        was.settings.exposure = 0.5;
        was.settings.yaw = 40.0;
        was.settings_dirty = true;

        let mut now = opened(Quality::Transcode("720".into()), Some("720"));
        now.keep(was.kept());
        assert_eq!(now.player.speed(), 1.5);
        assert_eq!(now.part.range(300.0), Some((12.0, 300.0)));
        assert_eq!(now.last_subtitles, Some(Pick::Stream(2)));
        assert_eq!(now.settings, was.settings);
        assert!(now.settings_dirty, "still to be saved");
        assert_eq!(now.saved_settings.exposure, 0.0);

        // Saved ones are read back as the video opens, not carried over.
        was.settings_dirty = false;
        let mut now = opened(Quality::Original, None);
        now.settings.exposure = 0.1;
        now.keep(was.kept());
        assert_eq!((now.settings.exposure, now.settings_dirty), (0.1, false));

        // A flat screen stays where it was moved to, which is never saved.
        let flat = VideoFormat {
            projection: format::Projection::Flat,
            ..vr
        };
        (was.format, now.format) = (flat, flat);
        now.place_flat(-10.0);
        now.keep(was.kept());
        assert_eq!((now.settings.yaw, now.saved_settings.yaw), (40.0, 40.0));
        // One that was a 180° picture before opens before the viewer.
        was.format = vr;
        now.place_flat(-10.0);
        now.keep(was.kept());
        assert_eq!(now.settings.yaw, -10.0);
    }

    #[test]
    fn subtitles_the_server_puts_in_turn_off_and_on() {
        let server = Arc::new(Unplayable {
            plex: true,
            ..Default::default()
        });
        let id = Quality::Transcode("720".into());
        let mut pb = open_from(server, id, Some("720")).unwrap().playback;
        assert!(pb.server_tracks());
        let listed = |pb: &Playback| crate::app::remote::tracks(pb, "en").1;

        assert_eq!(pb.subtitles_showing(), Pick::Off);
        assert!(!listed(&pb)[0].selected);
        let (pick, title) = pb.subtitles_toggled("en").expect("the server's are there");
        assert_eq!(pick, Pick::Stream(2));
        assert_eq!(title.as_deref(), Some("Server track"));
        let id = pb.server_track(pick).map(|t| t.id.clone());
        assert_eq!(id.as_deref(), Some("301"));

        pb.request.source_subtitle = id;
        assert_eq!(pb.subtitles_showing(), pick);
        assert_eq!(pb.subtitles_toggled("en"), Some((Pick::Off, None)));
        let on = listed(&pb);
        assert_eq!(on.len(), 1);
        assert_eq!(
            (on[0].label.as_str(), on[0].selected),
            ("Server track", true)
        );

        // Turned back on, it is the one turned off, not the best one.
        pb.source_tracks.push(fp_sources::PlaybackTrack {
            id: "302".into(),
            index: Some(3),
            subtitle: true,
            title: "Second".into(),
            ..Default::default()
        });
        pb.last_subtitles = Some(Pick::Stream(3));
        pb.request.source_subtitle = Some("0".into());
        let (pick, title) = pb.subtitles_toggled("en").unwrap();
        assert_eq!((pick, title.as_deref()), (Pick::Stream(3), Some("Second")));
    }

    #[test]
    fn plex_conversion_required_falls_back_only_under_automatic() {
        let server = Arc::new(Unplayable {
            plex: true,
            ..Default::default()
        });
        let pb = open_from(server.clone(), Quality::Automatic, None)
            .unwrap()
            .playback;
        assert_eq!(pb.transcoding.as_ref().map(|t| t.id.as_str()), Some("1080"));
        assert_eq!(*lock(&server.asked), [("1080".into(), 30.0)]);
        drop(pb);
        lock(&server.asked).clear();
        assert!(open_from(server.clone(), Quality::Original, None).is_err());
        assert!(lock(&server.asked).is_empty());
    }

    #[test]
    fn saved_subtitle_download_restores_with_timing_in_plex_original_and_transcode() {
        use fp_library::{NewUserSubtitle, PickedSubtitles, PickedTracks, SubtitleStore};

        let dir = std::env::temp_dir().join(format!("fpx-plex-subs-{}", std::process::id()));
        let store = SubtitleStore::new(dir.clone());
        let server = Arc::new(Unplayable {
            plex: true,
            original_available: true,
            ..Default::default()
        });
        let opener = Opener::with_subtitle_store(store.clone());
        opener.insert_source(server.clone());
        let mut entry = Entry::new("Film", "plex://source/server/item/1", EntryKind::Video);
        entry.duration = Some(300.0);
        let library = Library::open_in_memory().unwrap();
        let id = library.upsert_entry("server", &entry).unwrap().id;
        let bytes = b"1\n00:00:00,150 --> 00:00:00,550\nLocal original\n\n\
                      2\n00:00:30,150 --> 00:00:30,550\nLocal transcode\n";
        let attachment = store
            .commit(
                store.stage(bytes).unwrap(),
                &library,
                &library.subtitle_target(id).unwrap(),
                NewUserSubtitle {
                    provider: "opensubtitles".into(),
                    provider_file_id: 42,
                    download_parameters: "srt:utf-8".into(),
                    display_name: "Film.en.srt".into(),
                    language: "en".into(),
                    language_name: None,
                    release: None,
                    flags: Default::default(),
                    checksum: "fixture".into(),
                    original_signature: None,
                },
            )
            .unwrap();
        library
            .set_tracks(
                id,
                &PickedTracks {
                    audio: None,
                    subtitles: Some(PickedSubtitles::File(attachment.location())),
                    ..Default::default()
                },
            )
            .unwrap();
        library.set_subtitle_delay(id, &attachment.id, 500).unwrap();
        let settings = Settings {
            hardware_decoding: false,
            resume: false,
            ..Default::default()
        };
        let reports = Reports::start();

        for (quality, target, start, text) in [
            (Quality::Original, None, 0.8, "Local original"),
            (
                Quality::Transcode("720".into()),
                Some("720"),
                30.8,
                "Local transcode",
            ),
        ] {
            let request = OpenRequest {
                location: entry.location.clone(),
                source_id: Some("server".into()),
                entry: Some(entry.clone()),
                start_at: Some(start),
                quality,
                transcode: target.map(str::to_owned),
                // A copied request still has a server subtitle selected.
                source_subtitle: Some("301".into()),
                paused: true,
                ..Default::default()
            };
            let pb = open(request, &opener, &library, &settings, &reports)
                .unwrap()
                .playback;
            assert_eq!(pb.transcoding.as_ref().map(|t| t.id.as_str()), target);
            assert_eq!(pb.request.source_subtitle.as_deref(), Some("0"));
            assert_eq!(
                pb.active_managed_subtitle().map(|sub| &sub.id),
                Some(&attachment.id)
            );
            assert!(pb.player.is_paused());
            let until = Instant::now() + Duration::from_secs(5);
            while pb.player.current_frame().is_none() {
                assert!(
                    Instant::now() < until,
                    "video did not decode: {:?}",
                    pb.player.error()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            let cues = pb.player.subtitles();
            assert_eq!(cues.len(), 1, "position {}", pb.player.position());
            assert_eq!(cues[0].text, text);
        }
        assert_eq!(*lock(&server.transcode_subtitles), [Some("0".into())]);
        store.remove(&library, id, &attachment.id).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    /// A clip of the test data, opened anew each time, and its library.
    pub(crate) struct Clip {
        location: String,
        pub(crate) library: Library,
        id: MediaId,
        opener: Arc<Opener>,
        reports: Reports,
    }

    impl Clip {
        pub(crate) fn new(file: &str) -> Clip {
            let location = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../fp-media/tests/data")
                .join(file)
                .to_string_lossy()
                .into_owned();
            let library = Library::open_in_memory().unwrap();
            let upsert = fp_library::MediaUpsert::new(&location, "local");
            Clip {
                id: library.upsert(&upsert).unwrap().id,
                location,
                library,
                opener: Arc::new(Opener::new()),
                reports: Reports::start(),
            }
        }

        pub(crate) fn play(&self) -> Playback {
            let request = OpenRequest {
                location: self.location.clone(),
                ..Default::default()
            };
            let settings = Settings {
                hardware_decoding: false,
                ..Default::default()
            };
            open(
                request,
                &self.opener,
                &self.library,
                &settings,
                &self.reports,
            )
            .unwrap()
            .playback
        }

        /// The adjustments saved with it.
        pub(crate) fn saved_view(&self) -> Option<ViewSettings> {
            self.library.get(self.id).unwrap().unwrap().view_settings
        }

        fn detected(&self) -> DetectedFormat {
            self.library.get(self.id).unwrap().unwrap().detected
        }

        /// Starts looking at the picture, once the clip has been read ahead.
        fn search(&self, pb: &mut Playback) {
            let until = Instant::now() + Duration::from_secs(20);
            while !pb.format_search.as_ref().unwrap().started() {
                assert!(Instant::now() < until, "never read ahead");
                std::thread::sleep(Duration::from_millis(5));
                pb.search_format(&self.opener);
            }
        }

        /// Whether the format changed once the picture was looked at.
        fn changed(&self, pb: &mut Playback) -> bool {
            let until = Instant::now() + Duration::from_secs(20);
            let mut changed = false;
            while pb.format_search.is_some() {
                assert!(Instant::now() < until, "no answer");
                std::thread::sleep(Duration::from_millis(5));
                changed |= pb.poll_format(&self.library);
            }
            changed
        }
    }

    #[test]
    fn an_intro_is_skipped_again_when_the_video_is_played_again() {
        use fp_core::source::{Segment, SegmentKind};

        let clip = Clip::new("camera_clip.mp4");
        let mut pb = clip.play();
        let mut entry = Entry::new("clip", &clip.location, EntryKind::Video);
        entry.segments = vec![Segment {
            kind: SegmentKind::Intro,
            start: 0.0,
            end: Some(1.5),
        }];
        pb.request.entry = Some(entry);
        let mut skips = 0;
        for played in 1..=3 {
            let until = Instant::now() + Duration::from_secs(20);
            while pb.player.state() != PlayerState::Ended {
                assert!(
                    Instant::now() < until,
                    "never ended: {:?}",
                    pb.player.error()
                );
                skips += usize::from(pb.skip_intro(true));
                // It plays on only as its frames are shown.
                pb.player.current_frame();
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(skips, played);
            // As the app does in each frame while it waits at the end.
            for _ in 0..3 {
                pb.skips.ended();
                assert!(!pb.skip_intro(true));
            }
            pb.player.seek(0.0, false);
            pb.player.play();
        }
    }

    #[test]
    fn unlabelled_3d_is_told_by_the_picture_and_remembered() {
        use fp_core::format::StereoLayout::{HalfSideBySide, TopBottom};

        let clip = Clip::new("untold_3d.mp4");
        let found = DetectedFormat {
            format: VideoFormat::new(format::Projection::Flat, HalfSideBySide),
            evidence: Evidence::Picture,
        };

        let mut pb = clip.play();
        assert_eq!(
            (pb.format, pb.evidence),
            (VideoFormat::default(), Evidence::AspectRatio)
        );
        // Picked by hand while the picture is looked at: that stays.
        clip.search(&mut pb);
        let picked = VideoFormat::new(format::Projection::Flat, TopBottom);
        pb.set_format(&clip.library, Some(picked));
        assert!(!clip.changed(&mut pb));
        assert_eq!((pb.format, pb.detected), (picked, found));
        pb.set_format(&clip.library, None);
        assert_eq!(pb.format, found.format, "Automatic");
        assert_eq!(clip.detected(), found);

        // Known from the start the next time, and not looked at again.
        let pb = clip.play();
        assert_eq!((pb.format, pb.evidence), (found.format, found.evidence));
        assert!(pb.format_search.is_none());

        // Without a library entry it turns 3D as it plays.
        clip.library.remove_media(clip.id).unwrap();
        let mut pb = clip.play();
        clip.search(&mut pb);
        assert!(clip.changed(&mut pb));
        assert_eq!((pb.format, pb.evidence), (found.format, found.evidence));
    }

    #[test]
    fn a_youtube_vr180_download_without_its_projection_is_180() {
        use fp_core::format::StereoLayout::{HalfSideBySide, SideBySide};

        // The file says side by side but not of what, as for a film.
        let clip = Clip::new("youtube_eyes.mkv");
        let mut pb = clip.play();
        let film = VideoFormat::new(format::Projection::Flat, HalfSideBySide);
        assert_eq!((pb.format, pb.evidence), (film, Evidence::Metadata));
        clip.search(&mut pb);
        assert!(clip.changed(&mut pb));
        let vr180 = VideoFormat::new(format::Projection::EQUIRECT_180, SideBySide);
        assert_eq!(pb.format, vr180);
        assert_eq!(clip.detected().format, vr180);

        let pb = clip.play();
        assert_eq!((pb.format, pb.evidence), (vr180, Evidence::Metadata));
        assert!(pb.format_search.is_none());
        assert_eq!(clip.detected().format, vr180, "opening it keeps it");
    }

    #[test]
    fn a_picked_video_track_is_kept_and_leaves_the_librarys_format_alone() {
        use fp_core::StereoLayout::{HalfSideBySide, Mono};
        use fp_library::PickedTracks;

        let location = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fp-media/tests/data/two_videos.mkv")
            .to_string_lossy()
            .into_owned();
        let library = Library::open_in_memory().unwrap();
        let picked = |video| PickedTracks {
            video,
            ..Default::default()
        };
        let play = |request: OpenRequest| {
            let settings = Settings {
                hardware_decoding: false,
                ..Default::default()
            };
            let request = OpenRequest {
                location: location.clone(),
                ..request
            };
            let reports = Reports::start();
            let pb = open(request, &Opener::new(), &library, &settings, &reports);
            let pb = pb.unwrap().playback;
            (pb.player.info().video, pb.format.stereo)
        };
        assert_eq!(play(OpenRequest::default()), (Some(0), Mono));
        // Without a library row the request keeps it.
        let request = OpenRequest {
            picked: picked(Some(1)),
            ..Default::default()
        };
        assert_eq!(play(request.clone()), (Some(1), HalfSideBySide));

        let upsert = fp_library::MediaUpsert::new(&location, "local");
        let id = library.upsert(&upsert).unwrap().id;
        assert_eq!(play(request), (Some(0), Mono), "the row has no pick");
        let detected = library.get(id).unwrap().unwrap().detected;
        library.set_tracks(id, &picked(Some(1))).unwrap();
        assert_eq!(play(OpenRequest::default()), (Some(1), HalfSideBySide));
        assert_eq!(library.get(id).unwrap().unwrap().detected, detected);
        // A file changed since, which has fewer tracks.
        library.set_tracks(id, &picked(Some(7))).unwrap();
        assert_eq!(play(OpenRequest::default()), (Some(0), Mono));
    }

    #[test]
    fn a_tracks_timing_is_kept_with_the_video_and_put_on_the_player() {
        use fp_library::{PickedSubtitles, PickedTracks};

        let dir = std::env::temp_dir().join(format!("fp-playback-timing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fp-media/tests/data");
        let video = dir.join("Film.mp4");
        let subtitles = dir.join("Film.en.srt");
        std::fs::copy(data.join("h264_aac_180_LR.mp4"), &video).unwrap();
        std::fs::copy(data.join("h264_aac_180_LR.srt"), &subtitles).unwrap();
        let location = video.to_string_lossy().into_owned();
        let file = subtitles.to_string_lossy().into_owned();
        let library = Library::open_in_memory().unwrap();
        let mut upsert = fp_library::MediaUpsert::new(&location, "local");
        upsert.subtitles = vec![file.clone()];
        let id = library.upsert(&upsert).unwrap().id;
        let mut picked = PickedTracks {
            subtitles: Some(PickedSubtitles::File(file.clone())),
            ..Default::default()
        };
        picked.set_delay_ms(TimedTrack::SubtitleFile(file.clone()), 600);
        library.set_tracks(id, &picked).unwrap();
        let settings = Settings {
            hardware_decoding: false,
            resume: false,
            ..Default::default()
        };
        let request = OpenRequest {
            location,
            start_at: Some(1.5),
            paused: true,
            ..Default::default()
        };
        let mut pb = open(
            request,
            &Opener::new(),
            &library,
            &settings,
            &Reports::start(),
        )
        .unwrap()
        .playback;
        let until = Instant::now() + Duration::from_secs(5);
        while pb.player.current_frame().is_none() {
            assert!(Instant::now() < until, "{:?}", pb.player.error());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            pb.timing(TrackKind::Subtitles),
            Timing::Kept(TimedTrack::SubtitleFile(file.clone()))
        );
        assert_eq!(pb.delay_ms(TrackKind::Subtitles), 600);
        assert_eq!(pb.earliest_delay_ms(TrackKind::Subtitles), -MAX_DELAY_MS);
        // 1.5 s in and 0.6 s later: the line due at 0.9 s.
        assert_eq!(pb.player.subtitles()[0].text, "Hello world");

        let Timing::Kept(audio) = pb.timing(TrackKind::Audio) else {
            panic!("its audio can be moved");
        };
        pb.picked.set_delay_ms(audio, -150);
        pb.picked.set_delay_ms(TimedTrack::SubtitleFile(file), 0);
        pb.apply_timing();
        assert_eq!(pb.delay_ms(TrackKind::Audio), -150);
        assert_eq!(pb.player.subtitles()[0].text, "Second line\nwith break");
        drop(pb);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn under_original_a_file_that_cannot_play_fails() {
        let server = Arc::new(Unplayable::default());
        assert!(open_from(server.clone(), Quality::Original, None).is_err());
        assert!(lock(&server.asked).is_empty());
    }

    #[test]
    fn a_transcode_picked_plays_without_the_file() {
        let server = Arc::new(Unplayable::default());
        let q = Quality::Transcode("720".into());
        let pb = open_from(server.clone(), q, Some("720")).unwrap().playback;
        assert_eq!(pb.transcoding.map(|t| t.label), Some("720p".to_string()));
        assert!(pb.notice.is_none());
        assert_eq!(*lock(&server.files), 0);
    }

    #[test]
    fn an_opening_video_shows_its_title_not_its_address() {
        let from_library = OpenRequest {
            location: "https://server/heresphere/4127".into(),
            title: Some("Beach Day".into()),
            ..Default::default()
        };
        assert_eq!(from_library.shown_title(), "Beach Day");
        let from_a_feed = OpenRequest {
            location: "https://server/deovr/4127".into(),
            entry: Some(Entry::new(
                "Beach Day",
                "https://server/deovr/4127",
                EntryKind::Video,
            )),
            ..Default::default()
        };
        assert_eq!(from_a_feed.shown_title(), "Beach Day");
        let by_address = OpenRequest {
            location: "https://nas/videos/Beach_Day.mp4?token=abc".into(),
            ..Default::default()
        };
        assert_eq!(by_address.shown_title(), "Beach Day");
    }

    #[test]
    fn library_opens_keep_the_format_the_source_declared() {
        use fp_core::format::{Projection, StereoLayout};
        use fp_core::source::EntryKind;
        let lib = Library::open_in_memory().unwrap();
        let loc = "http://127.0.0.1:1/deovr/scene/7/Room_Scene_7_LR_ALPHA.json";
        let mut e = Entry::new("Room Scene", loc, EntryKind::Video);
        e.format = Some(VideoFormat::new(
            Projection::fisheye(190.0),
            StereoLayout::SideBySide,
        ));
        lib.upsert_entry("feed", &e).unwrap();
        let record = lib.get_by_location(loc).unwrap();
        let resolve = |declared: Option<VideoFormat>| {
            let hints = declared.map_or_else(ContainerHints::default, |f| ContainerHints {
                projection: Some(f.projection),
                stereo: Some(f.stereo),
                eyes_swapped: f.eyes_swapped,
            });
            format::resolve(None, hints, &last_segment(loc), 2160, 1080).format
        };

        // From the source's browser and from the library or home (no
        // entry): a masked fisheye, not a flat screen.
        for declared in [
            declared_format(Some(&e), None),
            declared_format(None, record.as_ref()),
        ] {
            let f = resolve(declared);
            assert_eq!(f.projection, Projection::fisheye(190.0));
            assert_eq!(f.stereo, StereoLayout::SideBySide);
            assert!(f.alpha_packed);
        }
        // What the name alone gives.
        assert_eq!(resolve(None).projection, Projection::Flat);

        // A format guessed from the name or shape is not a declaration.
        let local = "/v/Clip_LR.mp4";
        lib.upsert(&fp_library::MediaUpsert::new(local, "movies"))
            .unwrap();
        let r = lib.get_by_location(local).unwrap();
        assert_eq!(declared_format(None, r.as_ref()), None);
    }

    #[test]
    fn a_servers_word_on_the_eyes_and_the_mask_counts() {
        use fp_core::format::{Projection, StereoLayout};
        let vr180 = VideoFormat::new(Projection::EQUIRECT_180, StereoLayout::SideBySide);
        let mut e = Entry::new("Scene", "http://vr:9999/heresphere/7", EntryKind::Video);
        e.format = Some(VideoFormat {
            eyes_swapped: true,
            alpha_packed: true,
            ..vr180
        });
        e.view = ServerView {
            eyes_swapped: true,
            masked: true,
            ..ServerView::default()
        };
        let settings = Settings::default();
        let detect = |hints, entry: &Entry, record| {
            let info = fp_media::MediaInfo {
                name: "7".into(),
                container: "mp4".into(),
                duration: 60.0,
                streams: Vec::new(),
                chapters: Vec::new(),
                hints,
                video: None,
                audio: None,
                title: None,
            };
            detect_format("7", &info, Some(entry), record, false, &settings).0
        };
        let file = ContainerHints {
            projection: Some(Projection::EQUIRECT_180),
            stereo: Some(StereoLayout::SideBySide),
            eyes_swapped: false,
        };
        // Whether or not the file says how it is packed.
        for hints in [ContainerHints::default(), file] {
            let f = detect(hints, &e, None).format;
            assert_eq!(f.projection, vr180.projection);
            assert!(f.eyes_swapped && f.alpha_packed, "{hints:?}");
        }
        // Without it, as the file has it: a format read from a name doesn't
        // turn a file's eyes round.
        e.view = ServerView::default();
        let f = detect(file, &e, None).format;
        assert!(!f.eyes_swapped && !f.alpha_packed);
    }

    #[test]
    fn a_servers_chroma_key_starts_a_video_nothing_is_saved_for() {
        let view = Settings::default().new_video_view();
        let key = ServerView {
            chroma_key: true,
            key_color: Some([0.24, 0.69, 0.25]),
            ..ServerView::default()
        };
        let (s, find) = starting_view(view, &key);
        assert!(s.chroma_key && s.own_key() && !find);
        // At full strength, as a colour found in the picture is.
        assert_eq!(s.key_color[..2], [0.0, 1.0]);
        assert_eq!(s.key_similarity, view.key_similarity);
        // No colour to go by: it is found in the picture.
        let (s, find) = starting_view(
            view,
            &ServerView {
                key_color: None,
                ..key
            },
        );
        assert!(s.chroma_key && find);
        // Its own mask does the cutting out.
        let masked = ServerView {
            masked: true,
            ..key
        };
        assert_eq!(starting_view(view, &masked), (view, false));
        assert_eq!(starting_view(view, &ServerView::default()), (view, false));
    }

    #[test]
    fn where_a_flat_screen_was_moved_is_not_saved() {
        let turned = ViewSettings {
            yaw: 30.0,
            pitch: -10.0,
            zoom: 1.2,
            ..ViewSettings::default()
        };
        let flat = kept_with_video(turned, VideoFormat::default());
        assert_eq!((flat.yaw, flat.pitch, flat.zoom), (0.0, 0.0, 1.2));
        let vr = VideoFormat {
            projection: format::Projection::EQUIRECT_180,
            ..VideoFormat::default()
        };
        assert_eq!(kept_with_video(turned, vr), turned);
    }

    #[test]
    fn opening_waits_for_closing_videos_but_not_forever() {
        let (tx, rx) = mpsc::channel::<()>();
        let slow = std::thread::spawn(move || {
            let _ = rx.recv();
        });
        CLOSING.lock().unwrap().push(slow);
        assert!(!wait_closed(Duration::from_millis(50)), "still closing");
        drop(tx);
        assert!(wait_closed(Duration::from_secs(5)));
        assert!(CLOSING.lock().unwrap().is_empty());
    }

    #[test]
    fn slow_decoding_is_noticed_and_explained() {
        assert!(!falling_behind(0, 0, 600));
        assert!(!falling_behind(1, 10, 590), "one stall, few drops");
        assert!(falling_behind(2, 0, 400));
        assert!(falling_behind(0, 40, 560));
        assert!(!falling_behind(0, 0, 0));
        let stream = |codec: &str, bit_depth| StreamInfo {
            index: 0,
            kind: fp_media::StreamKind::Video,
            codec: codec.into(),
            language: None,
            title: None,
            default: true,
            forced: false,
            hearing_impaired: false,
            aside: false,
            width: 8192,
            height: 4096,
            fps: 59.94,
            bit_depth,
            pixel_format: if bit_depth > 8 {
                "yuv420p10le".into()
            } else {
                "yuv420p".into()
            },
            interlaced: false,
            deinterlaced: false,
            transfer: Default::default(),
            rotation: 0,
            pixel_aspect: 1.0,
            mvc: false,
            mv_hevc: false,
            frame_sequential: false,
            hints: Default::default(),
            sample_rate: 0,
            channels: 0,
            ambisonic: false,
        };
        let nobody = fp_media::SessionHolders::default();
        let n = slow_decode_notice(&stream("hevc", 10), true, None, &nobody).detail;
        assert!(
            n.contains("10-bit HEVC") && n.contains("8-bit 4:2:0 H.265"),
            "{n}"
        );
        // AV1 where the device lists no AV01, as on SteamOS 0.5.9 and where
        // tests run: no hardware decoding (like VP9), whether it was tried
        // or hardware decoding is off. A PC's GPU may have it.
        let no_av1 = "unsupported: no V4L2 decoder for Av1 with NV12 output";
        let off = (!fp_media::av1_hardware()).then_some((false, None));
        for (on, error) in [(true, Some(no_av1))].into_iter().chain(off) {
            let n = slow_decode_notice(&stream("av1", 8), on, error, &nobody).detail;
            assert!(n.contains("for AV1,"), "{n}");
            assert_eq!(
                software_reason(&stream("av1", 8), on, error),
                "no hardware decoding for AV1"
            );
        }
        let n = slow_decode_notice(&stream("vp9", 8), true, None, &nobody).detail;
        assert!(n.contains("for VP9,"), "{n}");
        let busy = "hardware decoder busy: other video sessions leave room for 8192x4064, \
                    not 8192x4096 10-bit";
        let n = slow_decode_notice(&stream("hevc", 8), true, Some(busy), &nobody).detail;
        assert!(n.contains("busy"), "{n}");
        let wrapper = "V4L2 REQBUFS: Cannot allocate memory (os error 12)";
        let n = slow_decode_notice(&stream("hevc", 8), true, Some(wrapper), &nobody).detail;
        assert!(n.contains("busy"), "{n}");
        // Granted fewer buffers than the video's reference pictures need:
        // the driver ran out of memory partway, as busy as when it has
        // none. (A 10-bit stream gets the same where the renderer shows
        // 10-bit, a setting this test leaves alone.)
        let short = "unsupported: V4L2 REQBUFS capture granted 5 of the 13 buffers asked for, \
                     fewer than the 6 the decoder keeps: the driver is out of memory";
        let n = slow_decode_notice(&stream("hevc", 8), true, Some(short), &nobody);
        assert_eq!(n.label, "Decoder busy");
        assert!(n.detail.contains("busy"), "{}", n.detail);
        // Named when they are known, by the names people know.
        let held = fp_media::SessionHolders {
            programs: vec!["steam".into(), "steamwebhelper".into(), "mpv".into()],
            ..Default::default()
        };
        let n = slow_decode_notice(&stream("hevc", 8), true, Some(busy), &held).detail;
        assert!(
            n.contains("held by Steam, Steam's browser, mpv") && n.contains("HEVC"),
            "{n}"
        );
        assert!(n.contains("restart the headset"), "{n}");
        // Asked to turn recording off only when that frees enough room.
        assert!(!n.contains("Recording Off"), "{n}");
        let recording = fp_media::SessionHolders {
            programs: vec!["steam".into()],
            recording_blocks: true,
            ..Default::default()
        };
        let n = slow_decode_notice(&stream("hevc", 8), true, Some(busy), &recording).detail;
        assert!(n.contains("Choose Recording Off"), "{n}");
        assert_eq!(
            slow_decode_notice(&stream("hevc", 8), true, Some(busy), &recording).label,
            "Decoder busy"
        );
        // Failed to start with nothing else on the decoder (its firmware
        // refused the session, out of memory as the driver put it): not
        // busy, and selecting the pill tries again.
        let refused_start =
            "unsupported: V4L2 STREAMON capture: Cannot allocate memory (os error 12)";
        let alone = fp_media::SessionHolders {
            nobody_else: true,
            ..Default::default()
        };
        let n = slow_decode_notice(&stream("hevc", 8), true, Some(refused_start), &alone);
        assert_eq!(n.label, "Decoder didn't start");
        assert!(n.retry);
        assert!(
            n.detail.contains("failed to start") && !n.detail.contains("busy"),
            "{}",
            n.detail
        );
        // Busy notices aren't selectable.
        assert!(!slow_decode_notice(&stream("hevc", 8), true, Some(busy), &held).retry);
        // Steam's browser helper holds the decoder and ending it makes room:
        // Free decoder offers to do so, ahead of turning recording off when
        // either alone would fit.
        let browser = fp_media::SessionHolders {
            programs: vec!["steam".into(), "steamwebhelper".into()],
            recording_blocks: true,
            browser_blocks: true,
            ..Default::default()
        };
        let n = slow_decode_notice(&stream("hevc", 8), true, Some(busy), &browser);
        assert_eq!(n.label, "Free decoder");
        assert!(n.free_decoder);
        assert!(
            n.detail.contains("Steam's browser") && n.detail.contains("Free decoder"),
            "{}",
            n.detail
        );
        // Too big says so, whoever else is open.
        let too_big = "too big for the hardware decoder: 8192x8192, even with nothing else open";
        let mut square = stream("hevc", 8);
        square.height = 8192;
        let n = slow_decode_notice(&square, true, Some(too_big), &recording).detail;
        assert!(n.contains("HEVC (8192x8192) is too big"), "{n}");
        assert_eq!(
            slow_decode_notice(&square, true, Some(too_big), &recording).label,
            "Too big for hardware"
        );
        assert!(!n.contains("busy") && !n.contains("Recording Off"), "{n}");
        // 8-bit, but 4:2:2: the hardware can't, whatever Windows says.
        let mut s422 = stream("hevc", 8);
        s422.pixel_format = "yuv422p".into();
        let n = slow_decode_notice(&s422, true, None, &nobody).detail;
        assert!(n.contains("for 4:2:2 HEVC"), "{n}");
        let n = slow_decode_notice(&stream("hevc", 8), false, None, &nobody).detail;
        assert!(n.contains("turn on hardware decoding"), "{n}");
        let refused = "unsupported: V4L2: stream size unknown";
        let n = slow_decode_notice(&stream("hevc", 8), true, Some(refused), &nobody).detail;
        assert!(n.contains("can't play this HEVC (8192x4096)"), "{n}");

        // The stream info's reason: the error when tried, else why not.
        let r = software_reason(&stream("hevc", 10), true, None);
        assert_eq!(r, "no hardware decoding for 10-bit HEVC");
        let r = software_reason(&stream("hevc", 10), false, None);
        assert_eq!(r, "no hardware decoding for 10-bit HEVC");
        let r = software_reason(&stream("hevc", 8), false, None);
        assert_eq!(r, "hardware decoding is off in Settings");
        let r = software_reason(&stream("hevc", 10), true, Some(busy));
        assert_eq!(r, busy);
        let r = software_reason(&stream("hevc", 8), true, Some(refused));
        assert_eq!(r, "V4L2: stream size unknown");

        // 10-bit HEVC and AV1 in hardware where the renderer shows Q10C;
        // never other 10-bit codecs. AV1 only where the device takes it.
        assert!(hardware_decodes(&stream("hevc", 10), true, false));
        assert!(!hardware_decodes(&stream("hevc", 10), false, false));
        assert!(hardware_decodes(&stream("av1", 10), true, true));
        assert!(!hardware_decodes(&stream("av1", 10), false, true));
        assert!(hardware_decodes(&stream("av1", 8), false, true));
        assert!(!hardware_decodes(&stream("av1", 8), false, false));
        assert!(!hardware_decodes(&stream("av1", 10), true, false));
        assert!(!hardware_decodes(&stream("h264", 10), true, false));
        assert!(!hardware_decodes(&stream("vp9", 8), true, true));
        let mut s12 = stream("hevc", 12);
        s12.pixel_format = "yuv420p12le".into();
        assert!(!hardware_decodes(&s12, true, false));
        let mut s422 = stream("hevc", 10);
        s422.pixel_format = "yuv422p10le".into();
        assert!(!hardware_decodes(&s422, true, false));
        assert!(hardware_decodes(&stream("h264", 8), false, false));

        // Interlaced H.264, and video being deinterlaced, decode in software.
        let mut tv = stream("h264", 8);
        tv.interlaced = true;
        assert!(!hardware_decodes(&tv, false, false));
        assert_eq!(
            software_reason(&tv, true, None),
            "no hardware decoding for interlaced H.264"
        );
        let mut forced = stream("hevc", 8);
        forced.deinterlaced = true;
        assert!(!hardware_decodes(&forced, false, false));
    }

    #[test]
    fn picks_become_the_servers_tracks_and_back() {
        use fp_library::{PickedSubtitles, PickedTracks};
        use fp_sources::PlaybackTrack;
        let track =
            |id: &str, index: Option<usize>, location: Option<&str>, subtitle| PlaybackTrack {
                id: id.into(),
                index,
                location: location.map(Into::into),
                subtitle,
                title: String::new(),
                language: None,
                codec: String::new(),
                ..Default::default()
            };
        let tracks = [
            track("201", Some(1), None, false),
            track("202", Some(2), None, false),
            track("301", Some(3), None, true),
            track("302", None, Some("plex://sub"), true),
        ];
        let saved = |audio, subtitles| {
            saved_source_tracks(
                &PickedTracks {
                    audio,
                    subtitles,
                    ..Default::default()
                },
                &tracks,
            )
        };
        assert_eq!(saved(None, None), (None, None), "nothing picked");
        assert_eq!(
            saved(Some(2), Some(PickedSubtitles::Stream(3))),
            (Some("202".into()), Some("301".into()))
        );
        assert_eq!(
            saved(None, Some(PickedSubtitles::File("plex://sub".into()))).1,
            Some("302".into())
        );
        assert_eq!(saved(None, Some(PickedSubtitles::Off)).1, Some("0".into()));
        assert_eq!(
            saved(Some(9), Some(PickedSubtitles::Stream(9))),
            (None, None)
        );

        assert_eq!(
            picked_source_subtitles(None, &tracks),
            Some(PickedSubtitles::Off)
        );
        assert_eq!(
            picked_source_subtitles(Some("301"), &tracks),
            Some(PickedSubtitles::Stream(3))
        );
        assert_eq!(
            picked_source_subtitles(Some("302"), &tracks),
            Some(PickedSubtitles::File("plex://sub".into()))
        );
        assert_eq!(picked_source_subtitles(Some("999"), &tracks), None);

        // An old copy of the request from Up next, then subtitles turned off
        // and another audio track picked: the saved picks win.
        let mut old = OpenRequest {
            source_audio: Some("201".into()),
            source_subtitle: Some("301".into()),
            ..Default::default()
        };
        use_saved_source_tracks(
            &mut old,
            &PickedTracks {
                audio: Some(2),
                subtitles: Some(PickedSubtitles::Off),
                ..Default::default()
            },
            &tracks,
        );
        assert_eq!(old.source_audio.as_deref(), Some("202"));
        assert_eq!(old.source_subtitle.as_deref(), Some("0"));
        // Nothing saved: what the request asks for stands.
        let mut asked = OpenRequest {
            source_audio: Some("201".into()),
            ..Default::default()
        };
        use_saved_source_tracks(&mut asked, &PickedTracks::default(), &tracks);
        assert_eq!(asked.source_audio.as_deref(), Some("201"));
    }

    #[test]
    fn damaged_stretches_make_one_notice_that_counts_them() {
        assert_eq!(damage_notice(0, 0.0), None);
        let one = damage_notice(1, 0.43).unwrap();
        assert_eq!(one.label, tr!("notice-pill-damaged"));
        assert!(one.detail.contains("0:01"), "{}", one.detail);
        let three = damage_notice(3, 72.2).unwrap();
        assert!(
            three.detail.contains('3') && three.detail.contains("1:13"),
            "{}",
            three.detail
        );
    }

    #[test]
    fn only_a_jump_held_long_enough_to_notice_says_so() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut since = None;
        assert!(!held_long(&mut since, false, at(0)));
        // A jump from what was read ahead, over before anyone notices.
        assert!(!held_long(&mut since, true, at(0)));
        assert!(!held_long(&mut since, true, at(120)));
        assert!(!held_long(&mut since, false, at(130)));
        // One that holds the picture: shown once it has for a second.
        assert!(!held_long(&mut since, true, at(1000)));
        assert!(!held_long(&mut since, true, at(1900)));
        assert!(held_long(&mut since, true, at(2000)));
        assert!(held_long(&mut since, true, at(4000)));
        // Done, and the next jump starts its own second.
        assert!(!held_long(&mut since, false, at(4100)));
        assert!(!held_long(&mut since, true, at(5000)));
        assert!(held_long(&mut since, true, at(6000)));
    }

    #[test]
    fn damage_skip_step_reports_in_flight_and_completion() {
        let mut seen = 0;
        assert_eq!(damage_skip_step(&mut seen, false, 0), (false, false));
        // Jump starts: skipping is live, not yet completed.
        assert_eq!(damage_skip_step(&mut seen, true, 1), (true, false));
        assert_eq!(seen, 0);
        // Jump completes: signals completion once, then returns to steady state.
        assert_eq!(damage_skip_step(&mut seen, false, 1), (false, true));
        assert_eq!(seen, 1);
        assert_eq!(damage_skip_step(&mut seen, false, 1), (false, false));
        // Another jump occurs later.
        assert_eq!(damage_skip_step(&mut seen, true, 2), (true, false));
        assert_eq!(damage_skip_step(&mut seen, false, 2), (false, true));
        assert_eq!(seen, 2);
    }

    #[test]
    fn folder_browsed_video_keeps_sidecar_subtitles_when_opened_from_home_or_history() {
        use fp_library::PickedSubtitles;

        let dir =
            std::env::temp_dir().join(format!("fp-playback-history-subs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fp-media/tests/data");
        std::fs::copy(data.join("h264_aac_180_LR.mp4"), dir.join("Film.mp4")).unwrap();
        std::fs::write(
            dir.join("Film.srt"),
            "1\n00:00:00,000 --> 00:00:03,000\nBeside video\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("Film.ja.srt"),
            "1\n00:00:00,000 --> 00:00:01,000\nFirst ja\n\n\
             2\n00:00:01,000 --> 00:00:03,000\nSecond ja\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("Film.funscript"),
            r#"{"actions":[{"at":0,"pos":0},{"at":1000,"pos":100}]}"#,
        )
        .unwrap();

        let source = Arc::new(fp_sources::LocalSource::new(&fp_sources::LocalConfig {
            id: crate::services::REMOVABLE_SOURCE.into(),
            name: "microSD and USB drives".into(),
            root: dir.clone(),
        }));
        let opener = Opener::new();
        opener.insert_source(source.clone());
        let listed = source.list(None).unwrap();
        let entry = listed
            .into_iter()
            .find(|e| e.kind == EntryKind::Video)
            .unwrap();
        assert!(
            entry.subtitles.is_empty(),
            "folder listings carry no sidecars"
        );

        let library = Library::open_in_memory().unwrap();
        let settings = Settings {
            hardware_decoding: false,
            haptics_enabled: true,
            resume: false,
            ..Default::default()
        };
        let reports = Reports::start();

        let wait_frame = |pb: &Playback| {
            let until = Instant::now() + Duration::from_secs(5);
            while pb.player.current_frame().is_none() {
                assert!(Instant::now() < until, "{:?}", pb.player.error());
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        // 1. Open from folder browser (like browsing a microSD card).
        let browse_req = OpenRequest {
            location: entry.location.clone(),
            source_id: Some(crate::services::REMOVABLE_SOURCE.into()),
            entry: Some(entry),
            start_at: Some(0.5),
            paused: true,
            ..Default::default()
        };
        let opened = open(browse_req, &opener, &library, &settings, &reports).unwrap();
        assert_eq!(opened.scripts.len(), 1);
        let pb = opened.playback;
        wait_frame(&pb);
        assert_eq!(pb.subtitle_files.len(), 2);
        assert_eq!(pb.player.subtitles()[0].text, "Beside video");
        pb.close(&library);
        assert!(wait_closed(Duration::from_secs(5)));

        let record = library
            .search(&fp_library::Query {
                watched_only: true,
                ..Default::default()
            })
            .unwrap()
            .remove(0);
        assert!(
            record.subtitles.is_empty(),
            "folder opens do not populate scan sidecars in media.subtitles"
        );

        // 2. Reopen from Home / History without an explicit pick: automatic
        //    sidecar detection still finds Film.srt.
        let mut from_history = OpenRequest::of_record(&record);
        assert!(from_history.entry.is_none() && from_history.source_id.is_none());
        from_history.start_at = Some(0.5);
        from_history.paused = true;
        let opened = open(from_history, &opener, &library, &settings, &reports).unwrap();
        assert_eq!(opened.scripts.len(), 1);
        let mut pb = opened.playback;
        wait_frame(&pb);
        assert_eq!(pb.subtitle_files.len(), 2);
        assert_eq!(pb.player.subtitles()[0].text, "Beside video");

        // 3. Pick Film.ja.srt, then reopen from Home / History again: the saved
        //    subtitle file choice is restored.
        let ja_loc = fp_core::local::location(&dir.join("Film.ja.srt")).unwrap();
        pb.picked.subtitles = Some(PickedSubtitles::File(ja_loc.clone()));
        pb.save_tracks(&library);
        pb.close(&library);
        assert!(wait_closed(Duration::from_secs(5)));

        let record = library.continue_watching(10).unwrap().remove(0);
        let mut from_home = OpenRequest::of_record(&record);
        from_home.start_at = Some(1.2);
        from_home.paused = true;
        let pb = open(from_home, &opener, &library, &settings, &reports)
            .unwrap()
            .playback;
        wait_frame(&pb);
        assert_eq!(
            pb.active_subtitle_file
                .map(|i| pb.subtitle_files[i].location.as_str()),
            Some(ja_loc.as_str())
        );
        assert_eq!(pb.player.subtitles()[0].text, "Second ja");
        pb.close(&library);
        assert!(wait_closed(Duration::from_secs(5)));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
