//! Starting the player: on the video's file, or on what its server
//! transcodes it to when that is asked for or the file can't play here.

use super::Context;
use super::files::Files;
use super::server::Server;
use super::video::{Known, Video};
use crate::playback::file_tracks::FileTracks;
use crate::playback::request::{OpenRequest, Quality};
use crate::playback::subtitles::Pick;
use crate::playback::{Notice, audio_track, subtitles};
use crate::services::OpenError;
use crate::settings::Settings;
use fp_core::ByteSource;
use fp_core::format::StereoLayout;
use fp_library::{MediaRecord, PickedSubtitles};
use fp_media::{MediaInfo, Player, PlayerConfig, Timeline, Tracks};
use fp_sources::{Error, PlaybackTrack, Source, TrackChoice, TranscodeTarget, WatchSession};
use std::sync::Arc;

/// What was found out about the video on the way to its player.
pub(super) struct Start<'a> {
    pub req: &'a OpenRequest,
    pub video: &'a Video,
    pub known: &'a Known<'a>,
    pub files: &'a Files,
    pub server: Option<&'a Server>,
    pub cx: Context<'a>,
}

/// The player, open on the video.
pub(super) struct Started {
    pub player: Player,
    /// The subtitles it starts with.
    pub pick: Pick,
    /// The video stream the file plays when none is picked.
    pub own_video: Option<usize>,
    pub transcoding: Option<TranscodeTarget>,
    /// The file's own tracks, when Jellyfin or Emby transcodes it.
    pub file_tracks: Option<FileTracks>,
    /// Read over a network: downloads wait while it plays.
    pub streams: bool,
    pub one_reader: bool,
    pub notice: Option<Notice>,
}

impl Start<'_> {
    pub fn player(&self) -> Result<Started, OpenError> {
        let asked = (self.req.transcode.as_ref()).and_then(|id| self.target(|t| &t.id == id));
        if let Some((server, t)) = asked {
            return self.transcode(server, t);
        }
        let automatic = self
            .target(|t| t.automatic)
            .filter(|_| self.req.quality == Quality::Automatic);
        let label = &self.video.label;
        let src = match (self.file(), automatic) {
            (Ok(src), _) => src,
            (Err(OpenError::Source(e @ Error::NeedsTranscode(_))), Some((server, t))) => {
                log::info!("{label}: {e}; asking the server to transcode");
                return self.transcode_instead(server, t);
            }
            (Err(e), _) => return Err(e),
        };
        let (streams, one_reader) = (src.remote(), src.one_reader());
        let config = PlayerConfig {
            quit: self.req.cast.then(|| self.req.stop.clone()),
            ..self.config(self.known.start_at)
        };
        let started = match (self.open_player(src, config, None), automatic) {
            (Ok(started), _) => started,
            (Err(e), Some((server, t))) if e.cannot_play_here() => {
                log::warn!("{label}: {e}; the server transcodes it to {}", t.label);
                self.transcode_instead(server, t)?
            }
            (Err(e), _) => {
                let e = OpenError::Player(e);
                // This is logged, and reports know only the library's names to
                // hide.
                return Err(if self.req.cast { e } else { e.of(label) });
            }
        };
        Ok(Started {
            streams,
            one_reader,
            ..started
        })
    }

    /// The first of what the server can transcode to that is `wanted`.
    fn target(
        &self,
        wanted: impl Fn(&TranscodeTarget) -> bool,
    ) -> Option<(&Server, &TranscodeTarget)> {
        let server = self.server?;
        Some((server, server.targets.iter().find(|t| wanted(t))?))
    }

    /// Opens the video's file.
    fn file(&self) -> Result<Arc<dyn ByteSource>, OpenError> {
        let (opener, location) = (self.cx.opener, &self.video.location);
        if let Some(server) = self.server
            && let Some(session) = &server.session
        {
            return Ok(server.source.open_playback(location, session)?);
        }
        match &self.video.download {
            Some(d) => opener.open(&d.video_location()),
            None => opener.open_in(self.req.opened_through().as_deref(), location),
        }
    }

    /// Plays what the server transcodes the video to, as the file can't play.
    fn transcode_instead(
        &self,
        server: &Server,
        target: &TranscodeTarget,
    ) -> Result<Started, OpenError> {
        let notice = Notice::new(
            tr!("notice-pill-transcoding"),
            tr!("transcode-cannot-play", quality = target.label.as_str()),
        );
        Ok(Started {
            notice: Some(notice),
            ..self.transcode(server, target)?
        })
    }

    /// Plays what the server transcodes the video to: from where it was asked
    /// to start when the server can start it there (and so seek), else from
    /// the beginning.
    fn transcode(&self, server: &Server, target: &TranscodeTarget) -> Result<Started, OpenError> {
        let Video {
            name,
            label,
            location,
            ..
        } = self.video;
        let fail = |e: OpenError| e.of(format!("{label} ({})", target.label));
        let mut session = server.session.clone();
        let mut asked = None;
        let mut file_tracks = None;
        if server.source.track_choice() == TrackChoice::FileStreams
            && let Some(session) = &mut session
        {
            let tracks = server.source.playback_tracks(&self.video.as_entry());
            let tracks = tracks.unwrap_or_else(|e| {
                log::warn!("{label}: the file's tracks: {e}");
                Vec::new()
            });
            file_tracks = FileTracks::new(name, &tracks);
            let (picked, starting) = (&self.known.picked, self.files.starting());
            asked = (file_tracks.as_mut())
                .map(|t| t.ask(session, picked, self.cx.settings, &starting))
                .map(|pick| self.files.place(pick));
        }
        let first = if target.seekable {
            self.known.start_at
        } else {
            0.0
        };
        let ask_with = |session| transcode_from(server.source.clone(), location, target, session);
        let mut ask = ask_with(session.clone());
        let mut stream = ask(first);
        // The video goes before subtitles its server can't put in.
        if let Err(e) = &stream
            && let Some(session) = session.as_mut().filter(|s| s.subtitle_stream.is_some())
            && let Some(tracks) = &mut file_tracks
        {
            log::warn!("{label}: {e}; asking for it without subtitles");
            session.subtitle_stream = None;
            tracks.subtitles = None;
            asked = Some(Pick::Off);
            ask = ask_with(Some(session.clone()));
            stream = ask(first);
        }
        let stream = stream.map_err(|e| fail(OpenError::Transcode(e)))?;
        let duration = (self.video.entry.as_ref())
            .and_then(|e| e.duration)
            .or_else(|| self.known.record.as_ref().and_then(|r| r.duration));
        let config = PlayerConfig {
            timeline: Some(Timeline {
                start: first,
                duration: duration.unwrap_or(0.0),
                restart: target.seekable.then(|| -> fp_media::Restart {
                    let refused = |e| {
                        log::warn!("the transcode from another time: {e}");
                        crate::errors::source(&e)
                    };
                    Arc::new(move |at| ask(at).map_err(refused))
                }),
            }),
            ..self.config(0.0)
        };
        let started = self
            .open_player(stream, config, asked)
            .map_err(|e| fail(OpenError::Player(e)))?;
        Ok(Started {
            transcoding: Some(target.clone()),
            file_tracks,
            ..started
        })
    }

    /// Opens the player on `src`: the file, or by `config` a transcode, in
    /// which the server was `asked` to put these subtitles.
    fn open_player(
        &self,
        src: Arc<dyn ByteSource>,
        config: PlayerConfig,
        asked: Option<Pick>,
    ) -> fp_media::Result<Started> {
        let direct = config.timeline.is_none();
        let (mut pick, mut own_video) = (Pick::Off, None);
        let player = Player::open(src, &self.video.name, config, |info| {
            own_video = info.video;
            let tracks;
            (tracks, pick) = match asked {
                Some(pick) => {
                    let own = info.subtitle_streams().next().map(|s| s.index);
                    let tracks = Tracks {
                        video: None,
                        audio: None,
                        subtitle: own.filter(|_| pick.stream().is_some()),
                    };
                    (tracks, pick)
                }
                None => self.starting_tracks(info, direct),
            };
            tracks
        })?;
        Ok(Started {
            player,
            pick,
            own_video,
            transcoding: None,
            file_tracks: None,
            streams: true,
            one_reader: false,
            notice: None,
        })
    }

    /// The tracks the video starts with, and which of its subtitles. A
    /// transcode, not `direct`, may hold only the tracks its server chose.
    fn starting_tracks(&self, info: &MediaInfo, direct: bool) -> (Tracks, Pick) {
        let picked = &self.known.picked;
        let server_tracks = !direct && !self.server_tracks().is_empty();
        let audio = if server_tracks {
            None
        } else {
            let asked = (self.req.source_audio.as_ref())
                .and_then(|id| {
                    let mut tracks = self.server_tracks().iter();
                    tracks.find(|t| !t.subtitle && t.id == *id)
                })
                .and_then(|t| t.index);
            let language = self.cx.settings.audio_language();
            audio_track::starting(asked.or(picked.audio), language, info)
        };
        let pick = self.starting_subtitles(info, audio, server_tracks);
        let tracks = Tracks {
            video: picked.video.filter(|_| direct),
            audio,
            subtitle: pick.stream(),
        };
        (tracks, pick)
    }

    fn starting_subtitles(
        &self,
        info: &MediaInfo,
        audio: Option<usize>,
        server_tracks: bool,
    ) -> Pick {
        let (picked, settings) = (&self.known.picked.subtitles, self.cx.settings);
        let files = &self.files.subtitles;
        let pick = self.files.place(subtitles::starting(
            picked.as_ref(),
            audio,
            settings.subtitles,
            settings.subtitle_language(),
            info,
            &self.files.starting(),
            &self.video.name,
        ));
        // A local file picked for this video beats the server subtitle a
        // request carries over.
        let explicit_local = match (pick, picked) {
            (Pick::File(i), Some(PickedSubtitles::File(location))) => {
                let mut tracks = self.server_tracks().iter();
                files[i].location == *location
                    && !tracks.any(|t| t.subtitle && t.location.as_ref() == Some(location))
            }
            _ => false,
        };
        if explicit_local {
            return pick;
        }
        if server_tracks {
            return Pick::Off;
        }
        let Some(id) = self.req.source_subtitle.as_deref() else {
            return pick;
        };
        let mut tracks = self.server_tracks().iter();
        tracks
            .find(|t| t.subtitle && t.id == id)
            .and_then(|t| {
                let file = |location| files.iter().position(|s| &s.location == location);
                (t.location.as_ref().and_then(file).map(Pick::File))
                    .or_else(|| t.index.map(Pick::Stream))
            })
            .unwrap_or(Pick::Off)
    }

    fn server_tracks(&self) -> &[PlaybackTrack] {
        self.server.map_or(&[], |s| &s.tracks)
    }

    fn config(&self, start_at: f64) -> PlayerConfig {
        player_config(self.cx.settings, start_at, self.known.record.as_ref())
    }
}

/// Asks for a transcode from a time (seconds).
type Ask = Box<dyn Fn(f64) -> fp_sources::Result<Arc<dyn ByteSource>> + Send + Sync>;

/// Asks `source` to transcode `location` to `t`.
fn transcode_from(
    source: Arc<dyn Source>,
    location: &str,
    t: &TranscodeTarget,
    session: Option<WatchSession>,
) -> Ask {
    let (location, id) = (location.to_string(), t.id.clone());
    Box::new(move |at| match &session {
        Some(session) => source.open_transcode_session(&location, &id, at, session),
        None => source.open_transcode(&location, &id, at),
    })
}

/// The player's settings for a video, with the sound saved in its `record`,
/// and frame sequential and interlaced or not as the viewer last said there,
/// else by its labels and headers.
fn player_config(settings: &Settings, start_at: f64, record: Option<&MediaRecord>) -> PlayerConfig {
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
        frame_sequential: user_format.map(|f| f.stereo == StereoLayout::FrameSequential),
        deinterlace: user_format.and_then(|f| f.interlaced),
        sound: settings.sound.of(&view).into(),
        ..Default::default()
    }
}
