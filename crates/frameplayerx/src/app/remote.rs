//! What the web remote shows of the open video beyond its playback status:
//! its picture, format, markers, volume, tracks, Up next and the loop
//! and Autoplay switches.

use super::App;
use crate::playback::Playback;
use crate::playback::subtitles::Pick;
use crate::services::Services;
use crate::wording::{display_title, format_short};
use fp_core::SubtitleTrack;
use fp_remote::{RemoteAudio, RemoteDetails, RemoteMarker, RemoteSubtitles};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How often the details are built again; publishing compares first, so
/// details that did not change cost only the building.
const EVERY: Duration = Duration::from_millis(250);

impl App {
    pub(super) fn publish_details(&mut self) {
        let Some(remote) = &self.services.remote else {
            return;
        };
        if self.remote_details_at.elapsed() < EVERY {
            return;
        }
        self.remote_details_at = Instant::now();
        let Some(p) = &self.playback else {
            self.remote_picture = None;
            remote.publish_details(&RemoteDetails {
                choosing_profile: self.ui.who.is_some(),
                ..RemoteDetails::default()
            });
            return;
        };
        // Once a video: it asks the library.
        if self
            .remote_picture
            .as_ref()
            .is_none_or(|(at, _)| *at != p.request.location)
        {
            self.remote_picture = Some((p.request.location.clone(), picture(&self.services, p)));
        }
        let (audio, subtitles) = tracks(p, self.settings.subtitle_language());
        let queue = &self.queue;
        let has = |dir: i32| queue.neighbour(dir, self.settings.loop_playlist).is_some();
        remote.publish_details(&RemoteDetails {
            format: format_short(&p.format),
            picture: self.remote_picture.as_ref().and_then(|(_, p)| p.clone()),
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
