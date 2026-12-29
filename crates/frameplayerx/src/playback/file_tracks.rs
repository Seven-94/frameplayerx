//! The tracks of a file that Jellyfin or Emby transcodes. The stream it
//! sends has only the ones it was asked for, so the pickers list the file's
//! own, from what the server says of them, and picking another asks again.

use crate::playback::audio_track;
use crate::playback::subtitles::{self, Pick};
use crate::settings::Settings;
use fp_core::source::SubtitleFile;
use fp_library::PickedTracks;
use fp_media::{MediaInfo, StreamInfo, StreamKind};
use fp_sources::{PlaybackTrack, WatchSession};

pub struct FileTracks {
    /// The file's audio and subtitle streams, as it would say itself.
    pub info: MediaInfo,
    /// The ones in the server's stream, by their place in the file.
    pub audio: Option<usize>,
    pub subtitles: Option<usize>,
    /// The server's ids for them, by their place in the file.
    ids: Vec<(usize, String)>,
}

impl FileTracks {
    /// Of a file with `tracks`; None when the server says of none.
    pub fn new(name: &str, tracks: &[PlaybackTrack]) -> Option<FileTracks> {
        let placed: Vec<_> = tracks.iter().filter_map(|t| Some((t.index?, t))).collect();
        if placed.is_empty() {
            return None;
        }
        let streams: Vec<_> = placed
            .iter()
            .map(|(index, t)| {
                let kind = if t.subtitle {
                    StreamKind::Subtitle
                } else {
                    StreamKind::Audio
                };
                StreamInfo {
                    codec: t.codec.clone(),
                    language: t.language.clone(),
                    title: Some(t.title.clone()).filter(|t| !t.is_empty()),
                    default: t.selected,
                    forced: t.forced,
                    hearing_impaired: t.hearing_impaired,
                    channels: t.channels,
                    ..StreamInfo::new(*index, kind)
                }
            })
            .collect();
        let audio = || streams.iter().filter(|s| s.kind == StreamKind::Audio);
        let own = audio().find(|s| s.default).or_else(|| audio().next());
        Some(FileTracks {
            info: MediaInfo {
                name: name.to_string(),
                container: String::new(),
                duration: 0.0,
                video: None,
                audio: own.map(|s| s.index),
                title: None,
                disc_titles: Vec::new(),
                disc_title: None,
                chapters: Vec::new(),
                hints: Default::default(),
                streams,
            },
            audio: None,
            subtitles: None,
            ids: placed.iter().map(|(i, t)| (*i, t.id.clone())).collect(),
        })
    }

    /// Asks in `session` for the tracks the video starts with, as it would
    /// were the file playing, and returns the subtitles: a stream by its
    /// place in the file.
    pub fn ask(
        &mut self,
        session: &mut WatchSession,
        picked: &PickedTracks,
        settings: &Settings,
        files: &[SubtitleFile],
    ) -> Pick {
        self.audio = audio_track::starting(picked.audio, settings.audio_language(), &self.info)
            .or(self.info.audio);
        let pick = subtitles::starting(
            picked.subtitles.as_ref(),
            self.audio,
            settings.subtitles,
            settings.subtitle_language(),
            &self.info,
            files,
            &self.info.name,
        );
        self.subtitles = pick.stream();
        session.audio_stream = self.id(self.audio);
        session.subtitle_stream = self.id(self.subtitles);
        pick
    }

    fn id(&self, index: Option<usize>) -> Option<String> {
        let (_, id) = self.ids.iter().find(|(i, _)| Some(*i) == index)?;
        Some(id.clone())
    }
}
