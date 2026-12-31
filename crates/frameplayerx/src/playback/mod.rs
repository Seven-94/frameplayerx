//! The media currently open: player, format, adjustments, scripts,
//! subtitles and markers, plus progress bookkeeping in the library.

pub mod audio_track;
pub mod file_tracks;
#[cfg(test)]
mod hls_tests;
pub mod loop_part;
mod open;
pub mod queue;
mod request;
pub mod shuffle;
pub mod skips;
pub mod styled_subtitles;
pub mod subtitles;
pub mod trickplay;
pub mod watch;

use crate::services::{OpenError, Opener};
use crate::settings::Settings;
use crate::wording::fmt_time;
use file_tracks::FileTracks;
use fp_core::PlaybackStatus;
use fp_core::format::{self, DetectedFormat, Evidence, VideoFormat};
use fp_core::source::{Entry, SubtitleFile, Version};
use fp_core::sync::lock;
use fp_core::time::now_ms;
use fp_core::view::{BackgroundEnvironment, ViewSettings};
use fp_haptics::Heatmap;
use fp_library::{Library, MediaId, SessionId, TimedTrack};
use fp_media::thumb::{Crop, Grabber, PicturesOf};
use fp_media::{Player, PlayerState, StreamInfo};
use fp_sources::urlutil::last_segment;
use fp_sources::{Source, TranscodeTarget, WatchSession};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use subtitles::Pick;
use watch::{Reports, Watch};

pub(crate) use open::picked_source_subtitles;
pub use open::{Opened, open};
pub use request::{OpenRequest, Quality};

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

pub struct Playback {
    pub player: Player,
    pub request: OpenRequest,
    pub title: String,
    pub record_id: Option<MediaId>,
    /// The disc's title that its image opens with, by its
    /// [`DiscTitle::id`](fp_media::info::DiscTitle::id).
    pub main_title: Option<String>,
    /// Its stars, 0 for none: its server's where that takes new ones, else
    /// the library's.
    pub rating: u8,
    session: Option<SessionId>,
    /// Until the viewer has it: see [`Self::begin`].
    beginning: Option<Beginning>,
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
    /// The disc's title, video track, audio and subtitles picked for this
    /// video in the player (see [`Self::save_tracks`]).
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

/// What starts once the viewer has the video ([`Playback::begin`]).
struct Beginning {
    /// The watch history keeps this play.
    history: bool,
    /// Who hears how watching it goes.
    watch: Option<(Arc<dyn Source>, WatchSession)>,
    /// Where it starts, seconds.
    at: f64,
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

impl Kept {
    /// What another title of the same disc goes on with: nothing about this
    /// one's times and tracks.
    pub fn for_another_title(self) -> Kept {
        Kept {
            part: Default::default(),
            skips: Default::default(),
            last_subtitles: None,
            ..self
        }
    }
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
    of: PicturesOf,
    answer: Option<mpsc::Receiver<Option<T>>>,
    /// Stops its reads when the video closes.
    stop: Arc<AtomicBool>,
}

impl<T: Send + 'static> SecondReader<T> {
    fn new(source_id: Option<String>, location: String, of: PicturesOf) -> SecondReader<T> {
        SecondReader {
            source_id,
            location,
            of,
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
        let (source_id, location, of, stop) = (
            self.source_id.clone(),
            self.location.clone(),
            self.of.clone(),
            self.stop.clone(),
        );
        // Without a thread its sender is gone, which answers None.
        self.answer = Some(rx);
        let spawned = std::thread::Builder::new()
            .name(what.into())
            .spawn(move || {
                crate::services::prober::background();
                let began = Instant::now();
                let look = || -> Result<Option<T>, OpenError> {
                    let src = opener.open_in(source_id.as_deref(), &location)?;
                    let name = last_segment(&location);
                    let mut grabber = Grabber::open_for(src, &name, &of, stop)?;
                    let length = Some(grabber.info().duration)
                        .filter(|d| *d > 0.0)
                        .unwrap_or(duration);
                    Ok(find(&mut grabber, length)?)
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
    pub fn new(source_id: Option<String>, location: String, of: PicturesOf) -> BackdropSearch {
        BackdropSearch {
            reader: SecondReader::new(source_id, location, of),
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

/// What is saved with a video: not where a flat screen was moved to, as it
/// opens where the browse panel is. A 180°/360° picture keeps its turn.
fn kept_with_video(mut s: ViewSettings, format: VideoFormat) -> ViewSettings {
    if format.projection == format::Projection::Flat {
        s.yaw = 0.0;
        s.pitch = 0.0;
    }
    s
}

/// Asks a download's server, off the frame loop, for the watch session it
/// keeps for the video; it may never answer.
pub(crate) struct PendingWatch {
    source: Arc<dyn Source>,
    answer: mpsc::Receiver<WatchSession>,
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
) -> Result<fp_media::subtitle::Subtitles, OpenError> {
    let read = opener.open(&file.location).and_then(|s| {
        let name = last_segment(&file.location);
        Ok(fp_media::subtitle::load_file(
            s,
            &name,
            file.language.as_deref(),
        )?)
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
        BackgroundEnvironment::Grand => fp_render::CinemaRoom::Grand,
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

    /// The row of `room` this video sits in, its own or the global one.
    pub fn cinema_row(&self, settings: &Settings, room: fp_render::CinemaRoom) -> u8 {
        crate::settings::row_in(&self.settings, room).unwrap_or_else(|| settings.cinema_row(room))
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

    /// The viewer has the video: the watch history has it from now on, and its
    /// server hears of it. One closed without this, as another was picked
    /// while it opened, was never watched.
    pub fn begin(&mut self, library: &Library) {
        let Some(beginning) = self.beginning.take() else {
            return;
        };
        self.session = self
            .record_id
            .filter(|_| beginning.history)
            .and_then(|id| library.start_playback(id).ok());
        let from = self.request.entry.as_ref().and_then(|e| e.version.as_ref());
        if let (Some(_), Some(id), Some(Version::Again(v))) = (self.session, self.record_id, from)
            && let Err(e) = library.set_version(id, v)
        {
            log::warn!("keeping what it plays from: {e}");
        }
        self.watch = beginning.watch.map(|(source, session)| {
            Watch::start_session(&self.reports, source, session, beginning.at)
        });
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
                (Some(e), _) => e.to_string(),
                (None, false) => "off in Settings".into(),
                (None, true) => "not tried".into(),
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

/// Whether there is a hardware decoder here for this stream.
fn has_hardware_decoder(v: &StreamInfo) -> bool {
    let besides = match v.codec.as_str() {
        // Only an AV1 video asks the device.
        "av1" => fp_media::av1_hardware(),
        codec => fp_core::on_a_pc() && fp_media::pc_hardware(codec, v.bit_depth > 8),
    };
    hardware_decodes(v, fp_media::hevc_10bit_hardware(), besides)
}

/// 8-bit 4:2:0 HEVC and H.264, and any other codec where the device takes it
/// (`besides`: [`fp_media::av1_hardware`], [`fp_media::pc_hardware`]), and
/// all but H.264 in 10-bit 4:2:0 when `ten_bit` (the renderer shows it, see
/// [`fp_media::set_hevc_10bit_hardware`]). Not interlaced H.264, nor video
/// being deinterlaced, which takes pictures in memory.
fn hardware_decodes(v: &StreamInfo, ten_bit: bool, besides: bool) -> bool {
    let codec = matches!(v.codec.as_str(), "hevc" | "h264") || besides;
    let depth = v.bit_depth <= 8 || (ten_bit && v.codec != "h264" && v.bit_depth == 10);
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
/// decoder's error when it was tried, else why it wasn't.
pub(crate) fn software_reason(
    v: &StreamInfo,
    hardware_on: bool,
    hardware_error: Option<&fp_media::Error>,
) -> String {
    use fp_media::Error as E;
    match hardware_error {
        Some(E::NoHardwareDecoder(_)) => tr!("decoder-why-none", stream = stream_desc(v)),
        Some(E::Unsupported(why)) => why.clone(),
        Some(e) => crate::errors::media(e),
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
    hardware_error: Option<&fp_media::Error>,
    holders: &fp_media::SessionHolders,
) -> Notice {
    use fp_media::Error as E;
    let desc = stream_desc(v);
    if !has_hardware_decoder(v) || matches!(hardware_error, Some(E::NoHardwareDecoder(_))) {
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
    if matches!(hardware_error, Some(E::HardwareTooBig(_))) {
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
    if hardware_error.is_some_and(|e| !e.out_of_room()) {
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
    use fp_core::source::EntryKind;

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
            disc_titles: Vec::new(),
            disc_title: None,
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
            let location = location.to_string_lossy().into_owned();
            let mut s = BackdropSearch::new(None, location, PicturesOf::default());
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
    fn each_title_of_a_disc_is_a_video_of_its_own() {
        let disc = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fp-media/tests/data/titles.iso")
            .to_string_lossy()
            .into_owned();
        let library = Library::open_in_memory().unwrap();
        let film = fp_library::MediaUpsert::new(&disc, "local");
        let film = library.upsert(&film).unwrap().id;
        let open = |request: OpenRequest| {
            let settings = Settings {
                hardware_decoding: false,
                ..Default::default()
            };
            let reports = Reports::start();
            let opened = open(request, &Opener::new(), &library, &settings, &reports);
            opened.map(|o| {
                let info = o.playback.player.info();
                let at = o.playback.beginning.as_ref().unwrap().at;
                let title = info.disc_title.clone().unwrap();
                let main = o.playback.main_title.as_deref();
                assert_eq!(
                    main == Some(&title),
                    o.playback.request.disc_title.is_none()
                );
                (o.playback.record_id.unwrap(), title, info.duration, at)
            })
        };
        let pick = |title: Option<&str>| {
            open(OpenRequest {
                location: disc.clone(),
                disc_title: title.map(str::to_owned),
                ..Default::default()
            })
        };
        let playing = |title: &str, length, at| (title.to_string(), length, at);

        let (id, title, length, at) = pick(None).unwrap();
        assert_eq!(id, film);
        assert_eq!((title, length, at), playing("00800", 7451.0, 0.0));
        let session = library.start_playback(film).unwrap();
        library.update_playback(session, 1.2, false).unwrap();

        let (extra, title, length, at) = pick(Some("00801")).unwrap();
        assert_ne!(extra, film);
        assert_eq!((title, length, at), playing("00801", 144.0, 0.0));
        let session = library.start_playback(extra).unwrap();
        library.update_playback(session, 1.4, false).unwrap();

        // Each goes on where it was left, and has its own card in the history.
        assert_eq!(pick(None).unwrap().3, 1.2);
        assert_eq!(pick(Some("00801")).unwrap().3, 1.4);
        let mut cards = library.continue_watching(9).unwrap();
        cards.sort_by_key(|r| r.id);
        let titles: Vec<&str> = cards.iter().map(|r| &*r.title).collect();
        assert_eq!(titles, ["titles", "titles · 00801"]);
        for (card, title) in cards.iter().zip(["00800", "00801"]) {
            let opened = open(OpenRequest::of_record(card)).unwrap();
            assert_eq!((opened.0, &*opened.1), (card.id, title));
        }
        // Watching the extra to its end says nothing of the film.
        library.update_playback(session, 144.0, true).unwrap();
        let film = library.get(film).unwrap().unwrap();
        assert_eq!((film.play_count, film.resume_position), (0, 1.2));

        // One the disc doesn't have, and one whose clip isn't there.
        for title in ["00900", "00802"] {
            assert!(pick(Some(title)).is_err());
        }
        assert_eq!(library.disc_titles(&disc).unwrap().len(), 1);

        // Made the main one, the extra is what the disc opens with, and the
        // film has the entry of its own, each still at its place.
        let session = library.start_playback(extra).unwrap();
        library.update_playback(session, 1.4, false).unwrap();
        library.make_main_title(extra, "00800").unwrap();
        let (id, title, _, at) = pick(None).unwrap();
        assert_eq!((id, &*title, at), (extra, "00801", 1.4));
        let (id, title, _, at) = pick(Some("00800")).unwrap();
        assert_eq!((id, &*title, at), (film.id, "00800", 1.2));
        let card = library.get(film.id).unwrap().unwrap();
        assert_eq!(card.title, "titles · 00800");
        assert_eq!(open(OpenRequest::of_record(&card)).unwrap().1, "00800");
    }

    #[test]
    fn another_title_goes_on_without_what_was_about_the_one_before() {
        let kept = Kept {
            part: Default::default(),
            skips: Default::default(),
            speed: 1.5,
            place: Some([10.0, 0.0]),
            unsaved: None,
            last_subtitles: Some(fp_library::PickedSubtitles::Stream(3)),
        };
        let next = kept.for_another_title();
        assert_eq!((next.speed, next.place), (1.5, Some([10.0, 0.0])));
        assert_eq!(next.last_subtitles, None);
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
        use fp_media::Error as E;
        let nobody = fp_media::SessionHolders::default();
        let n = slow_decode_notice(&stream("hevc", 10), true, None, &nobody).detail;
        assert!(
            n.contains("10-bit HEVC") && n.contains("8-bit 4:2:0 H.265"),
            "{n}"
        );
        // AV1 where the device lists no AV01, as on SteamOS 0.5.9 and where
        // tests run: no hardware decoding (like VP9), whether it was tried
        // or hardware decoding is off. A PC's GPU may have it.
        let no_av1 = &E::NoHardwareDecoder("no V4L2 decoder for Av1 with NV12 output".into());
        let off = (!fp_media::av1_hardware()).then_some((false, None));
        for (on, error) in [(true, Some(no_av1))].into_iter().chain(off) {
            let n = slow_decode_notice(&stream("av1", 8), on, error, &nobody).detail;
            assert!(n.contains("for AV1,"), "{n}");
            assert_eq!(
                software_reason(&stream("av1", 8), on, error),
                "no hardware decoding for AV1"
            );
        }
        // Direct3D decodes VP9 on a Windows PC; nothing does elsewhere.
        let vp9 = slow_decode_notice(&stream("vp9", 8), false, None, &nobody).detail;
        if cfg!(windows) {
            assert!(vp9.contains("turn on hardware decoding"), "{vp9}");
        } else {
            assert!(vp9.contains("for VP9,"), "{vp9}");
        }
        let room = "other video sessions leave room for 8192x4064, not 8192x4096 10-bit";
        let busy = &E::HardwareBusy(room.into(), nobody.clone());
        let n = slow_decode_notice(&stream("hevc", 8), true, Some(busy), &nobody).detail;
        assert!(n.contains("busy"), "{n}");
        // As FFmpeg's decoder says it.
        let wrapper = &E::Ffmpeg {
            context: "send packet",
            code: -12,
            message: "Cannot allocate memory".into(),
        };
        let n = slow_decode_notice(&stream("hevc", 8), true, Some(wrapper), &nobody).detail;
        assert!(n.contains("busy"), "{n}");
        // Granted fewer buffers than the video's reference pictures need:
        // the driver ran out of memory partway, as busy as when it has
        // none. (A 10-bit stream gets the same where the renderer shows
        // 10-bit, a setting this test leaves alone.)
        let short = &E::HardwareMemory("V4L2 REQBUFS capture granted 5 of 13 buffers".into());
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
        let refused_start = &E::HardwareMemory("V4L2 STREAMON capture".into());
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
        let too_big = &E::HardwareTooBig("8192x8192, even with nothing else open".into());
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
        let refused = &E::Unsupported("V4L2: stream size unknown".into());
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
        assert_eq!(r, busy.to_string());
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
        assert!(!hardware_decodes(&stream("vp9", 8), true, false));
        assert!(hardware_decodes(&stream("vp9", 10), true, true));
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
}
