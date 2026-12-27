//! The web remote and the other apps that control the player: what they ask
//! for, and what they are told of the open video.

use super::App;
use crate::playback::OpenRequest;
use crate::playback::Playback;
use crate::playback::subtitles::Pick;
use crate::services::Services;
use crate::ui::{Action, PlayerAction, QueueAction, RemoteAction, Screen, TrackAction};
use crate::wording::{display_title, format_short};
use fp_core::{PlaybackStatus, SubtitleTrack};
use fp_remote::{RemoteAudio, RemoteDetails, RemoteMarker, RemoteSubtitles};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How often the details are built again; publishing compares first, so
/// details that did not change cost only the building.
const EVERY: Duration = Duration::from_millis(250);

/// What remotes and the haptic devices were last told.
pub(super) struct Published {
    /// None once they know that no video is open.
    status: Option<PlaybackStatus>,
    /// When the web remote's details were last built.
    details_at: Instant,
    /// The open video's picture for it, by its location.
    picture: Option<(String, Option<PathBuf>)>,
}

impl Published {
    pub(super) fn new() -> Self {
        Self {
            status: None,
            details_at: Instant::now(),
            picture: None,
        }
    }
}

impl App {
    pub(super) fn remote_action(&mut self, a: RemoteAction) {
        match a {
            RemoteAction::RegenerateToken => {
                if let Some(h) = &self.services.remote
                    && let Err(e) = h.regenerate_token()
                {
                    self.ui.toast(e.to_string());
                }
            }
            RemoteAction::NewPairingCode => {
                if let Some(h) = &self.services.remote {
                    h.new_pairing_code();
                }
            }
            RemoteAction::AnswerCast(answer) => self.answer_cast(answer),
            RemoteAction::ForgetCastDevices => self.forget_cast_devices(),
            RemoteAction::MakeDiscoverable(on) => {
                if let Some(remote) = &self.services.remote {
                    remote.make_discoverable(on);
                }
            }
        }
    }

    pub(super) fn remote_events(&mut self) {
        for ev in self.services.remote_events() {
            match ev {
                // Nothing plays before someone is picked.
                fp_remote::RemoteEvent::Command(_) if self.ui.profiles.who.is_some() => {}
                fp_remote::RemoteEvent::Command(c) => self.player_command(c),
                fp_remote::RemoteEvent::Cast(c) => self.cast_event(c),
                fp_remote::RemoteEvent::Text(t) => {
                    // Typed on the phone: into whichever panel has a focused field.
                    if let Some(p) = self
                        .panels
                        .iter_mut()
                        .find(|p| p.visible && p.wants_keyboard())
                    {
                        p.push(egui::Event::Text(t));
                    } else if self.settings.watch_history {
                        // A search of what was watched.
                        self.ui.history.grid.search = t;
                        self.ui.screen = Screen::History;
                        self.ui.close_details_on(Screen::History);
                        self.ui.invalidate();
                        self.show_browser = true;
                        self.ui_visible = true;
                    }
                }
            }
        }
    }

    /// What a remote asks of whatever plays.
    pub(super) fn player_command(&mut self, c: fp_core::PlayerCommand) {
        use fp_core::PlayerCommand as C;
        let a: Action = match c {
            C::Open { location } => QueueAction::Play(OpenRequest {
                location,
                ..Default::default()
            })
            .into(),
            C::Play => {
                if let Some(p) = &self.playback {
                    p.player.play();
                }
                return;
            }
            C::Pause => {
                if let Some(p) = &self.playback {
                    p.player.pause();
                }
                return;
            }
            C::TogglePause => PlayerAction::TogglePause.into(),
            C::Seek { position } => PlayerAction::Seek(position).into(),
            C::SeekRelative { delta } => PlayerAction::SeekRelative(delta).into(),
            C::SetSpeed { speed } => PlayerAction::SetSpeed(speed).into(),
            C::Stop => PlayerAction::Close.into(),
            C::Recenter => Action::Recenter,
            C::SetVolume { volume } => {
                self.ui.bar.unmute_volume = None;
                PlayerAction::SetVolume(volume as f32).into()
            }
            C::ToggleMute => {
                self.toggle_mute();
                return;
            }
            C::Previous => QueueAction::Step(-1).into(),
            C::Next => QueueAction::Step(1).into(),
            C::SelectAudio { stream } => TrackAction::Audio(stream).into(),
            C::SelectSubtitles { track } => {
                use crate::playback::subtitles::Pick;
                TrackAction::Subtitles(match track {
                    None => Pick::Off,
                    Some(SubtitleTrack::Stream(i)) => Pick::Stream(i),
                    Some(SubtitleTrack::File(i)) => Pick::File(i),
                })
                .into()
            }
            C::PlayQueued { index } => QueueAction::Jump(index).into(),
            // Set, not flipped: a tap the phone sends twice
            // doesn't undo itself.
            C::SetLoopVideo { on } => {
                self.settings.loop_video = on;
                return;
            }
            C::SetAutoplay { on } => {
                self.settings.autoplay = on;
                return;
            }
            C::SetLoopPlaylist { on } => {
                self.settings.loop_playlist = on;
                return;
            }
        };
        self.apply(a);
    }

    /// Publishes playback status to remotes and the haptics engine.
    pub(super) fn publish_status(&mut self) {
        let Some(p) = &self.playback else {
            // Once, so remotes and haptics stop following the closed video.
            if self.published.status.take().is_some() {
                let idle = PlaybackStatus {
                    sampled_at_ms: fp_core::time::now_ms(),
                    ..Default::default()
                };
                if let Some(h) = self.services.haptics() {
                    h.set_status(idle.clone());
                }
                if let Some(r) = &self.services.remote {
                    r.publish(&idle);
                }
            }
            return;
        };
        let s = p.status();
        let changed = match &self.published.status {
            Some(prev) => {
                fp_remote::significant_change(prev, &s, s.sampled_at_ms)
                    || s.sampled_at_ms.saturating_sub(prev.sampled_at_ms) > 1000
            }
            None => true,
        };
        if changed {
            if let Some(h) = self.services.haptics() {
                h.set_status(s.clone());
            }
            if let Some(r) = &self.services.remote {
                r.publish(&s);
            }
            self.published.status = Some(s);
        }
    }

    /// What the web remote shows of the open video beyond its playback
    /// status: its picture, format, markers, volume, tracks, Up next and the
    /// loop and Autoplay switches.
    pub(super) fn publish_details(&mut self) {
        let Some(remote) = &self.services.remote else {
            return;
        };
        if self.published.details_at.elapsed() < EVERY {
            return;
        }
        self.published.details_at = Instant::now();
        let Some(p) = &self.playback else {
            self.published.picture = None;
            remote.publish_details(&RemoteDetails {
                choosing_profile: self.ui.profiles.who.is_some(),
                ..RemoteDetails::default()
            });
            return;
        };
        // Once a video: it asks the library.
        if self
            .published
            .picture
            .as_ref()
            .is_none_or(|(at, _)| *at != p.request.location)
        {
            self.published.picture = Some((p.request.location.clone(), picture(&self.services, p)));
        }
        let (audio, subtitles) = tracks(p, self.settings.subtitle_language());
        let queue = &self.queue;
        let has = |dir: i32| queue.neighbour(dir, self.settings.loop_playlist).is_some();
        remote.publish_details(&RemoteDetails {
            format: format_short(&p.format),
            picture: self.published.picture.as_ref().and_then(|(_, p)| p.clone()),
            markers: p
                .markers
                .iter()
                .map(|m| RemoteMarker {
                    time: m.time,
                    name: m.name.clone(),
                })
                .collect(),
            volume: f64::from(p.player.volume()),
            audio,
            subtitles,
            has_previous: has(-1),
            has_next: has(1),
            up_next: queue
                .items
                .iter()
                .map(|r| display_title(&r.shown_title()))
                .collect(),
            up_next_at: queue.pos,
            loop_video: self.settings.loop_video,
            autoplay: self.settings.autoplay,
            loop_playlist: self.settings.loop_playlist,
            choosing_profile: false,
        });
    }
}

/// The audio and subtitles to choose from, as the headset's picker lists
/// them: a server's own tracks while it puts them in the stream it
/// transcodes.
pub(crate) fn tracks(p: &Playback, language: &str) -> (Vec<RemoteAudio>, Vec<RemoteSubtitles>) {
    let info = p.tracks();
    let showing = p.subtitles_showing();
    let subtitle = |pick: Pick, label: String, detail: String| {
        let track = match pick {
            Pick::Stream(i) => SubtitleTrack::Stream(i),
            Pick::File(i) => SubtitleTrack::File(i),
            Pick::Off => return None,
        };
        Some(RemoteSubtitles {
            track,
            label,
            detail,
            selected: pick == showing,
        })
    };
    let rows = crate::playback::subtitles::rows(language, info, &p.subtitle_files);
    if p.server_tracks() {
        let of = |subtitles: bool| {
            p.source_tracks
                .iter()
                .filter(move |t| t.subtitle == subtitles)
        };
        let audio = of(false)
            .filter_map(|t| {
                Some(RemoteAudio {
                    stream: t.index?,
                    label: t.title.clone(),
                    detail: t.codec.clone(),
                    selected: p.hears(t),
                })
            })
            .collect();
        let own =
            of(true).filter_map(|t| subtitle(p.server_pick(t)?, t.title.clone(), t.codec.clone()));
        let files = rows
            .into_iter()
            .filter(|r| matches!(r.pick, Pick::File(_)) && p.server_track(r.pick).is_none())
            .filter_map(|r| subtitle(r.pick, r.title, r.detail));
        return (audio, own.chain(files).collect());
    }
    let playing = p.audio_playing();
    let audio = info
        .audio_streams()
        .map(|s| {
            let (label, detail) = crate::playback::subtitles::audio_label(info, s);
            RemoteAudio {
                stream: s.index,
                label,
                detail,
                selected: playing == Some(s.index),
            }
        })
        .collect();
    let subtitles = rows
        .into_iter()
        .filter_map(|r| subtitle(r.pick, r.title, r.detail))
        .collect();
    (audio, subtitles)
}

/// The video's picture on the headset: the server's, if the image cache
/// already holds it, else the thumbnail made on the headset.
fn picture(services: &Services, p: &Playback) -> Option<PathBuf> {
    let record = p
        .record_id
        .and_then(|id| services.library.get(id).ok().flatten());
    let url = record
        .as_ref()
        .and_then(|r| r.thumbnail_url.clone())
        .or_else(|| {
            p.request
                .entry
                .as_ref()
                .and_then(|e| e.thumbnail_url.clone())
        });
    url.and_then(|u| services.images.cached_file(&u))
        .or_else(|| record.and_then(|r| r.thumbnail))
}
