//! What a video's server offers before it plays: its tracks, a watch session
//! and what it can transcode it to.

use super::video::Video;
use crate::playback::request::OpenRequest;
use fp_library::{PickedSubtitles, PickedTracks};
use fp_sources::{PlaybackTrack, Source, TrackChoice, TranscodeTarget, WatchSession};
use std::sync::Arc;

pub(super) struct Server {
    pub source: Arc<dyn Source>,
    /// Its tracks for the video, for one that goes by its own IDs for them
    /// ([`TrackChoice::ServerIds`]).
    pub tracks: Vec<PlaybackTrack>,
    pub session: Option<WatchSession>,
    /// Tallest first.
    pub targets: Vec<TranscodeTarget>,
}

impl Server {
    /// Asks `source` for `video`, and puts the tracks `picked` for it on `req`
    /// as the server knows them.
    pub fn ask(
        source: &Arc<dyn Source>,
        video: &Video,
        picked: &PickedTracks,
        req: &mut OpenRequest,
    ) -> Server {
        let by_its_ids = source.track_choice() == TrackChoice::ServerIds;
        let entry = video.as_entry();
        let tracks = if by_its_ids {
            source.playback_tracks(&entry).unwrap_or_default()
        } else {
            Vec::new()
        };
        // What was picked for this video, as the server's track IDs: a transcode
        // has only the tracks the server puts in it.
        if !tracks.is_empty() {
            use_saved_source_tracks(req, picked, &tracks);
        }
        let mut session = source.watch_session(&entry);
        if by_its_ids && let Some(session) = &mut session {
            session.audio_stream = req.source_audio.clone();
            session.subtitle_stream =
                Some(req.source_subtitle.clone().unwrap_or_else(|| "0".into()));
        }
        Server {
            source: source.clone(),
            tracks,
            session,
            targets: source.transcode_targets(&entry),
        }
    }
}

/// Puts what was picked for a video on its request. The saved pick goes first:
/// the request can be an old copy, kept in Up next before the pick was made.
pub(super) fn use_saved_source_tracks(
    req: &mut OpenRequest,
    picked: &PickedTracks,
    tracks: &[PlaybackTrack],
) {
    let (audio, subtitle) = saved_source_tracks(picked, tracks);
    req.source_audio = audio.or(req.source_audio.take());
    req.source_subtitle = subtitle.or(req.source_subtitle.take());
}

/// What was picked for a video, as its server's track IDs: audio, then
/// subtitles ("0" for off).
pub(super) fn saved_source_tracks(
    picked: &PickedTracks,
    tracks: &[PlaybackTrack],
) -> (Option<String>, Option<String>) {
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
    tracks: &[PlaybackTrack],
) -> Option<PickedSubtitles> {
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
