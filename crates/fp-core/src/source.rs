//! The contract between media sources (local, SMB, WebDAV, HTTP, DLNA,
//! DeoVR feeds) and the rest of FramePlayerX.

use serde::{Deserialize, Serialize};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

/// Random-access read of a remote or local file. The media pipeline wraps
/// this in an FFmpeg I/O context, so FFmpeg never touches the network.
///
/// Implementations must be safe to call from the demux thread while another
/// thread holds the same `Arc`.
pub trait ByteSource: Send + Sync {
    /// Total size in bytes, when known. Seeking needs it for most containers.
    fn size(&self) -> Option<u64>;
    /// Last modification time in Unix seconds, if the reader can determine it.
    fn modified(&self) -> Option<i64> {
        None
    }
    /// Arbitrary offsets can be read without consuming the bytes in between.
    /// A reader that emulates seeks by streaming forward must leave this false.
    fn efficient_random_access(&self) -> bool {
        false
    }
    /// Reads up to `buf.len()` bytes at `offset`. Returns 0 at end of file.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize>;
    /// Human-readable description for logs and errors.
    fn describe(&self) -> String;
    /// Read front to back only, as it arrives (a server transcoding live):
    /// demuxers must not seek in it. Told it could, FFmpeg's MP4 reader
    /// reads a fragmented stream to its end first, which a live one never
    /// reaches.
    fn streamed(&self) -> bool {
        false
    }
    /// Read over a network, whose speed can drop at any moment, so a player
    /// should keep more in hand. A live transcode isn't: it arrives no faster
    /// than the server encodes.
    fn remote(&self) -> bool {
        false
    }
    /// Every reader makes the app that sends it do its work again, so nothing
    /// but the player should read it.
    fn one_reader(&self) -> bool {
        false
    }
    /// How reading it over the network is going; `None` when it isn't read
    /// through the block cache.
    fn net(&self) -> Option<Arc<NetCounters>> {
        None
    }
    /// What opens the pieces it names, when it is the playlist of a stream
    /// that comes in pieces (HLS). Such a playlist is read by FFmpeg's `hls`
    /// demuxer.
    fn pieces(&self) -> Option<&dyn Pieces> {
        None
    }
}

/// Opens what the playlist of a stream in pieces names: more playlists, and
/// the pieces. The playlist holds one [`Run`] of the stream.
pub trait Pieces: Send + Sync {
    /// Opens `name`, as the playlist has it. Its reads wait for the network,
    /// and fail once `stop` is set.
    fn open(&self, name: &str, stop: Arc<AtomicBool>) -> io::Result<Arc<dyn ByteSource>>;
    /// Why no more of the stream can be read. Told of a piece it can't open,
    /// FFmpeg goes on to the next, and so to the end.
    fn failure(&self) -> Option<String>;
    /// The whole video's length in seconds; `None` for a live one, which can't
    /// skip either.
    fn duration(&self) -> Option<f64>;
    /// The clock of this run: see [`Run::clock`].
    fn clock(&self) -> u64;
    /// What a sound track beside the picture is called. The playlist names
    /// each by its number; 0 is the picture's own.
    fn track_name(&self, track: usize) -> Option<String>;
    /// The stream from the piece that shows at `seconds` on, with these sound
    /// tracks.
    fn at(&self, seconds: f64, tracks: &[usize]) -> Option<Run>;
    /// What comes after this run.
    fn after(&self, tracks: &[usize]) -> Option<Run>;
}

/// Pieces whose timestamps go on from each other. An advert put into a
/// stream has a clock of its own.
pub struct Run {
    pub playlist: Arc<dyn ByteSource>,
    /// Where in the video its first piece starts, seconds.
    pub start: f64,
    /// Runs of the same number share a clock.
    pub clock: u64,
}

/// Running totals of a network file's reads, counted as they happen.
#[derive(Debug, Default)]
pub struct NetCounters {
    /// Bytes received.
    pub bytes: AtomicU64,
    /// Requests that failed, and SMB connections made again.
    pub retries: AtomicU64,
    playing: AtomicBool,
    awaiting_first_read: AtomicBool,
    first_read_ms: AtomicU64,
}

impl NetCounters {
    /// The file is open in the player, which reads on and on. A thumbnail or
    /// a look at its details reads a little here and there, and has no use
    /// for several requests at once.
    pub fn set_playing(&self) {
        self.playing.store(true, Ordering::Relaxed);
    }

    pub fn playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    /// A skip is starting: the next read at a new place is its first.
    pub fn expect_first_read(&self) {
        self.first_read_ms.store(0, Ordering::Relaxed);
        self.awaiting_first_read.store(true, Ordering::Relaxed);
    }

    /// Whether a read at a new place is the first one being waited for.
    pub fn take_first_read(&self) -> bool {
        self.awaiting_first_read.swap(false, Ordering::Relaxed)
    }

    pub fn set_first_read(&self, took: Duration) {
        // 0 means not known, so the quickest read counts as 1 ms.
        let ms = (took.as_millis() as u64).max(1);
        self.first_read_ms.store(ms, Ordering::Relaxed);
    }

    /// How long the last skip's first read took, once it has finished.
    pub fn first_read(&self) -> Option<Duration> {
        match self.first_read_ms.load(Ordering::Relaxed) {
            0 => None,
            ms => Some(Duration::from_millis(ms)),
        }
    }
}

/// A `ByteSource` over a local file.
pub struct FileSource {
    file: std::fs::File,
    size: u64,
    path: String,
}

impl FileSource {
    pub fn open(path: &std::path::Path) -> io::Result<FileSource> {
        let file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        Ok(FileSource {
            file,
            size,
            path: path.display().to_string(),
        })
    }
}

impl ByteSource for FileSource {
    fn size(&self) -> Option<u64> {
        Some(self.size)
    }
    fn modified(&self) -> Option<i64> {
        let modified = self.file.metadata().ok()?.modified().ok()?;
        match modified.duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_secs().try_into().ok(),
            Err(error) => Some(-i64::try_from(error.duration().as_secs()).ok()?),
        }
    }
    fn efficient_random_access(&self) -> bool {
        true
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            self.file.read_at(buf, offset)
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileExt;
            self.file.seek_read(buf, offset)
        }
    }
    fn describe(&self) -> String {
        self.path.clone()
    }
}

/// An in-memory `ByteSource`.
pub struct MemorySource(pub Vec<u8>);

impl ByteSource for MemorySource {
    fn size(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn efficient_random_access(&self) -> bool {
        true
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let start = (offset as usize).min(self.0.len());
        let n = buf.len().min(self.0.len() - start);
        buf[..n].copy_from_slice(&self.0[start..start + n]);
        Ok(n)
    }
    fn describe(&self) -> String {
        format!("memory ({} bytes)", self.0.len())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Directory,
    Video,
    /// Haptic script (`.funscript`), subtitle or other side file.
    Other,
}

/// One item when browsing a source.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    /// Location understood by the source that produced it: a path for local
    /// files, a URL otherwise (`smb://`, `http(s)://`, `webdav(s)://`, ...).
    pub location: String,
    pub kind: EntryKind,
    #[serde(default)]
    pub size: Option<u64>,
    /// Unix seconds.
    #[serde(default)]
    pub modified: Option<i64>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub thumbnail_url: Option<String>,
    /// A source-provided seek preview sheet. It may be a short-lived signed URL.
    #[serde(skip)]
    pub trickplay_url: Option<String>,
    /// A short clip of the video for its card. It may be a short-lived signed
    /// URL as well.
    #[serde(skip)]
    pub preview_url: Option<String>,
    /// Format the source declares (DeoVR feeds, DLNA metadata).
    #[serde(default)]
    pub format: Option<crate::format::VideoFormat>,
    /// How its server says to show it (HereSphere APIs).
    #[serde(default, skip_serializing_if = "ServerView::is_empty")]
    pub view: ServerView,
    /// Haptic script locations that belong to this video.
    #[serde(default)]
    pub scripts: Vec<String>,
    /// Subtitle files that belong to this video.
    #[serde(default)]
    pub subtitles: Vec<SubtitleFile>,
    /// Named timestamps (chapters) the source provides.
    #[serde(default)]
    pub markers: Vec<(f64, String)>,
    /// Where the server says watching stopped, in seconds: Jellyfin and
    /// Emby keep it per user (0 when not started or watched to the end).
    #[serde(default)]
    pub resume: Option<f64>,
    /// When its server last heard of it being watched, by its details, Unix
    /// seconds.
    #[serde(skip)]
    pub last_played: Option<i64>,
    /// How far it was watched, 0 to 1, for its row in a folder: its
    /// server's word, else the watch history's. Not kept, as it changes.
    #[serde(skip)]
    pub progress: Option<f32>,
    /// Watched to the end, by the same word.
    #[serde(skip)]
    pub played: bool,
    /// What the source says about it: Jellyfin's overview, a scene's
    /// description.
    #[serde(default)]
    pub description: Option<String>,
    /// The source's tags for it.
    #[serde(default)]
    pub tags: Vec<String>,
    /// The intro, recap and credits its server marks, in time order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<Segment>,
    /// A film's or episode's IMDb and TMDb ids, by its server's details:
    /// `movie:imdb:133093`. Another copy of it has the same.
    #[serde(skip)]
    pub ids: Vec<String>,
    /// Its whole stars on its server, by its details, when the server takes
    /// new ones.
    #[serde(skip)]
    pub rating: Option<u8>,
    /// Which of the versions its source has of it to play, for a source that
    /// leaves that to be kept here; by its details, the one that plays.
    #[serde(skip)]
    pub version: Option<Version>,
    /// Going on now, such as a TV channel, by its details: it starts where
    /// it is, and keeps no place to resume from.
    #[serde(skip)]
    pub live: bool,
}

/// One of the versions a source has of a video, in the source's own words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Version {
    /// This one, and no other.
    This(String),
    /// The one it played from last, or else the nearest there is now.
    Again(String),
    /// The nearest to this one, which another episode played from.
    Like(String),
}

/// What a video's server says of showing it that neither its file nor a
/// [`crate::format::VideoFormat`] read from a name does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerView {
    /// The right eye comes first, whatever the file says.
    pub eyes_swapped: bool,
    /// It carries its own see-through mask
    /// ([`crate::format::VideoFormat::alpha_packed`]).
    pub masked: bool,
    /// Its backdrop is to be keyed out.
    pub chroma_key: bool,
    /// The backdrop's colour, sRGB 0..1, when the server gives a usable one.
    pub key_color: Option<[f32; 3]>,
    /// How far apart the cameras' lenses were, metres.
    pub lens_spacing: Option<f32>,
}

impl ServerView {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A part of a video its server marks, which the player offers to skip.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub kind: SegmentKind,
    /// Seconds.
    pub start: f64,
    /// Seconds; `None` runs to the end of the video.
    pub end: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentKind {
    Intro,
    /// The previous episodes' story.
    Recap,
    Credits,
}

impl Segment {
    /// Puts `segments` in time order without empty ones or repeats: a server
    /// with two plugins that find them reports each twice.
    pub fn tidy(segments: &mut Vec<Segment>) {
        segments.retain(|s| s.start.is_finite() && s.end.is_none_or(|e| e > s.start));
        // By start, then kind and end, so repeats lie together.
        let end = |s: &Segment| s.end.unwrap_or(f64::INFINITY);
        segments.sort_by(|a, b| {
            a.start
                .total_cmp(&b.start)
                .then((a.kind as u8).cmp(&(b.kind as u8)))
                .then(end(a).total_cmp(&end(b)))
        });
        segments.dedup();
    }
}

/// A subtitle file belonging to a video.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitleFile {
    /// File name or title.
    pub name: String,
    /// Location to open with the same source (or a URL for feeds).
    pub location: String,
    /// Language tag from the name or the source (`en`, `de.forced`, `pt-BR`).
    /// See [`crate::language::Tag`] for base-language matching.
    #[serde(default)]
    pub language: Option<String>,
    /// Display name supplied by a subtitle provider, including language variants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_name: Option<String>,
    #[serde(default, skip_serializing_if = "SubtitleFlags::is_empty")]
    pub flags: SubtitleFlags,
}

/// Explicit attributes supplied with an external subtitle file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubtitleFlags {
    pub forced: bool,
    pub sdh: bool,
    pub machine_translated: bool,
    pub ai_translated: bool,
}

impl SubtitleFlags {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl Entry {
    pub fn new(name: impl Into<String>, location: impl Into<String>, kind: EntryKind) -> Entry {
        Entry {
            name: name.into(),
            location: location.into(),
            kind,
            size: None,
            modified: None,
            duration: None,
            thumbnail_url: None,
            trickplay_url: None,
            preview_url: None,
            format: None,
            view: ServerView::default(),
            scripts: Vec::new(),
            subtitles: Vec::new(),
            markers: Vec::new(),
            resume: None,
            last_played: None,
            progress: None,
            played: false,
            description: None,
            tags: Vec::new(),
            segments: Vec::new(),
            ids: Vec::new(),
            rating: None,
            version: None,
            live: false,
        }
    }
}

/// File extensions treated as video.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "f4v", "mkv", "mk3d", "webm", "mov", "avi", "divx", "ts", "m2ts", "mts", "m2t",
    "tp", "trp", "ssif", "iso", "flv", "wmv", "asf", "mpg", "mpeg", "vob", "ogv",
];

/// File extensions treated as subtitles.
pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt", "sup"];

/// Whether a source location ends in a server's ID for the video rather than a
/// file name: an ID of 180 is no format hint.
pub fn location_names_no_file(location: &str) -> bool {
    if let Some(rest) = location.strip_prefix("plex://source/") {
        return rest.split('/').nth(2) == Some("item");
    }
    location
        .strip_prefix("source://source/")
        .and_then(|rest| rest.split('/').nth(1))
        .is_some_and(|kind| {
            matches!(kind, "dlna" | "mb") || kind.ends_with("-id") || kind.ends_with("-group")
        })
}

pub fn is_video_name(name: &str) -> bool {
    ext_in(name, VIDEO_EXTENSIONS)
}

pub fn is_subtitle_name(name: &str) -> bool {
    ext_in(name, SUBTITLE_EXTENSIONS)
}

pub fn is_script_name(name: &str) -> bool {
    ext_in(name, &["funscript"])
}

fn ext_in(name: &str, list: &[&str]) -> bool {
    name.rsplit_once('.')
        .map(|(_, e)| list.iter().any(|x| x.eq_ignore_ascii_case(e)))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidy_segments_drop_repeats_wherever_they_were() {
        let seg = |kind, start, end| Segment { kind, start, end };
        let mut s = vec![
            seg(SegmentKind::Credits, 1300.0, None),
            seg(SegmentKind::Intro, 0.0, Some(60.0)),
            seg(SegmentKind::Recap, 0.0, Some(30.0)),
            seg(SegmentKind::Intro, 0.0, Some(60.0)),
            seg(SegmentKind::Intro, 90.0, Some(90.0)),
        ];
        Segment::tidy(&mut s);
        assert_eq!(
            s,
            [
                seg(SegmentKind::Intro, 0.0, Some(60.0)),
                seg(SegmentKind::Recap, 0.0, Some(30.0)),
                seg(SegmentKind::Credits, 1300.0, None),
            ]
        );
    }

    #[test]
    fn memory_source_reads() {
        let s = MemorySource(b"hello world".to_vec());
        let mut b = [0u8; 5];
        assert_eq!(s.read_at(6, &mut b).unwrap(), 5);
        assert_eq!(&b, b"world");
        assert_eq!(s.read_at(11, &mut b).unwrap(), 0);
        assert_eq!(s.read_at(99, &mut b).unwrap(), 0);
    }

    #[test]
    fn a_skip_times_only_its_first_read() {
        let net = NetCounters::default();
        assert!(!net.take_first_read(), "nothing to time until a skip");
        net.set_first_read(Duration::from_millis(40));
        net.expect_first_read();
        assert_eq!(net.first_read(), None, "the last skip's is gone");
        assert!(net.take_first_read());
        assert!(!net.take_first_read(), "only the first");
        net.set_first_read(Duration::ZERO);
        assert_eq!(net.first_read(), Some(Duration::from_millis(1)));
    }

    #[test]
    fn classifies_names() {
        assert!(is_video_name("a.MP4"));
        assert!(is_video_name("x.y.mkv"));
        assert!(is_video_name("Film 3D.MK3D"));
        assert!(!is_video_name("a.funscript"));
        assert!(is_script_name("a.funscript"));
        assert!(is_subtitle_name("a.en.srt"));
        assert!(is_subtitle_name("Film.en.SUP"));
        assert!(!is_video_name("mp4"));
    }

    #[test]
    fn a_servers_id_names_no_file_but_a_path_does() {
        for location in [
            "plex://source/s/m/item/180",
            "plex://source/s/m/item/180?media=1",
            "source://source/s/deovr-id/180",
            "source://source/s/heresphere-id/360",
            "source://source/s/dlna/item%3A64%241%24180",
            "source://source/s/mb/item%3Dabc",
        ] {
            assert!(location_names_no_file(location), "{location}");
        }
        for location in [
            "plex://source/s/m/image/resource?path=%2Fa.jpg",
            "source://source/s/http/VR%2FClip_180_LR.mp4",
            "source://source/s/dlna-file/x",
            "http://h/item/180.mp4",
            "/videos/180.mp4",
        ] {
            assert!(!location_names_no_file(location), "{location}");
        }
    }
}
