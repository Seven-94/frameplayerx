//! Watch sync: telling the server a video came from how watching it goes,
//! for servers that keep track (Jellyfin, Emby and Plex; HereSphere APIs that
//! name an event server). From it they keep resume points, count plays and
//! mark videos watched.

use crate::{Result, Source};
use fp_core::source::Entry;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// An original source track whose identity survives server transcoding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlaybackTrack {
    pub id: String,
    /// Index in the original container; absent for external tracks.
    pub index: Option<usize>,
    /// Source-owned location for an external subtitle file.
    pub location: Option<String>,
    pub subtitle: bool,
    pub title: String,
    /// As the server writes it (`ger`, `de`).
    pub language: Option<String>,
    pub codec: String,
    /// Of audio.
    pub channels: u32,
    /// Subtitles for only the parts in another language.
    pub forced: bool,
    /// Subtitles that describe sounds too (SDH).
    pub hearing_impaired: bool,
    pub selected: bool,
}

/// How a server is told which tracks a transcode has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackChoice {
    /// It isn't: it transcodes nothing, or leaves every track in.
    None,
    /// By its own IDs for them ([`PlaybackTrack::id`]). It keeps them for its
    /// other apps too, so only tracks the viewer picked are named.
    ServerIds,
    /// By their places in the file, for this transcode only: those that would
    /// play from the file.
    FileStreams,
}

/// One playback of one video, as its server knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchSession {
    /// The server's name for the video: a Jellyfin item, a HereSphere
    /// video URL.
    pub item: String,
    pub title: String,
    /// Where the server wants the events (a HereSphere event server).
    pub endpoint: Option<String>,
    /// Ties one playback's reports together.
    pub id: String,
    /// Original item duration, for servers whose progress reports require it.
    pub duration_ms: Option<u64>,
    /// Selected source media and stream identities, independent of output
    /// stream indexes after a server transcode.
    pub media_id: Option<String>,
    /// None leaves the track to the server. Plex saves the ones given.
    pub audio_stream: Option<String>,
    /// Drawn into the picture by Plex, whose "0" is none; a stream of its
    /// own from Jellyfin and Emby.
    pub subtitle_stream: Option<String>,
}

impl WatchSession {
    pub(crate) fn new(item: String, title: String, endpoint: Option<String>) -> WatchSession {
        WatchSession {
            item,
            title,
            endpoint,
            id: session_id(),
            duration_ms: None,
            media_id: None,
            audio_stream: None,
            subtitle_stream: None,
        }
    }
}

/// What changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchKind {
    /// The video opened.
    Start,
    /// Still open: every few seconds.
    Tick,
    Pause,
    Resume,
    /// Jumped to another position.
    Seek,
    /// Plays faster or slower.
    Speed,
    /// The video closed.
    Stop,
}

/// One report: what changed, where, and how the video plays on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WatchEvent {
    pub kind: WatchKind,
    /// Seconds into the video.
    pub position: f64,
    pub paused: bool,
    /// Playback rate, 1 at normal speed.
    pub speed: f64,
}

/// [`Source::report_offline`] for a server that counts a play from its start
/// and end alone: Jellyfin and Emby do, with when it was played.
pub(crate) fn report_start_and_stop<S: Source + ?Sized>(
    source: &S,
    video: &Entry,
    position: f64,
) -> Result<()> {
    let Some(session) = source.watch_session(video) else {
        return Ok(());
    };
    for kind in [WatchKind::Start, WatchKind::Stop] {
        source.report_watch(
            &session,
            WatchEvent {
                kind,
                position,
                paused: false,
                speed: 1.0,
            },
        )?;
    }
    Ok(())
}

/// 32 hex digits, as Jellyfin's own play session ids, different for every
/// playback.
pub(crate) fn session_id() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:016x}{:08x}{n:08x}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_differ() {
        let a = WatchSession::new("i".into(), "t".into(), None);
        let b = WatchSession::new("i".into(), "t".into(), None);
        assert_ne!(a.id, b.id);
        assert_eq!(a.id.len(), 32);
        assert!(a.id.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
