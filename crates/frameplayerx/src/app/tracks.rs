//! Which of the open video's tracks play, in what quality, and their timing.

use super::App;
use crate::playback::{self, MAX_DELAY_MS, OpenRequest, Quality, Timing, TrackKind};
use crate::ui::TrackAction;
use fp_library::PickedTracks;

impl App {
    pub(super) fn track_action(&mut self, a: TrackAction) {
        match a {
            TrackAction::DiscTitle(id) => self.play_disc_title(id),
            TrackAction::MainTitle => self.make_main_title(),
            TrackAction::Video(i) => self.play_video_track(i),
            TrackAction::Audio(i) => self.select_audio(i),
            TrackAction::SourceAudio(id) => self.play_source_track(Some(id), None),
            TrackAction::Subtitles(pick) => self.select_subtitles(pick),
            TrackAction::SourceSubtitles(id) => self.play_source_track(None, Some(id)),
            TrackAction::Timing(kind, step) => self.adjust_timing(kind, step),
            TrackAction::Quality(q) => self.play_quality(q),
        }
    }

    fn select_audio(&mut self, i: usize) {
        if let Some(p) = &mut self.playback {
            if p.server_tracks() {
                let track = p
                    .source_tracks
                    .iter()
                    .find(|t| !t.subtitle && t.index == Some(i))
                    .filter(|t| !p.hears(t))
                    .map(|t| t.id.clone());
                if track.is_some() {
                    self.play_source_track(track, None);
                }
                return;
            }
            if p.file_tracks.is_some() {
                if p.audio_playing() == Some(i) {
                    return;
                }
                p.picked.audio = Some(i);
                p.save_tracks(&self.services.library);
                self.reopen();
                return;
            }
            p.player.select_audio(i);
            p.picked.audio = Some(i);
            p.request.source_audio = p
                .source_tracks
                .iter()
                .find(|t| !t.subtitle && t.index == Some(i))
                .map(|t| t.id.clone());
            p.save_tracks(&self.services.library);
            p.apply_timing();
        }
    }

    /// Plays title `id` of the disc, a video of its own: from where it was
    /// left, with what was picked for it.
    fn play_disc_title(&mut self, id: String) {
        let Some(p) = &self.playback else {
            return;
        };
        if p.player.info().disc_title.as_ref() == Some(&id) {
            return;
        }
        let title = (p.main_title.as_ref() != Some(&id)).then_some(id);
        let req = OpenRequest {
            picked: PickedTracks::default(),
            start_at: None,
            source_audio: None,
            source_subtitle: None,
            ..p.request_from_here().for_disc_title(title)
        };
        self.reopen_on_another_title(req);
    }

    /// Makes the title playing the disc's main one: the one its image opens
    /// with, and is in its folder.
    fn make_main_title(&mut self) {
        let Some(p) = &mut self.playback else {
            return;
        };
        let playing = p.player.info().disc_title.clone();
        let (Some(id), Some(was), Some(now)) = (p.record_id, p.main_title.clone(), playing) else {
            return;
        };
        if was == now {
            return;
        }
        let library = &self.services.library;
        let r = library.make_main_title(id, &was);
        if r.is_ok() {
            if let Ok(Some(r)) = library.get(id) {
                p.title = r.title;
            }
            p.request = std::mem::take(&mut p.request).for_disc_title(None);
            (self.queue).main_title_changed(&p.request.location, &was, &now);
            p.main_title = Some(now);
        }
        self.library_changed("the main title", |e| tr!("error-save-change", error = e), r);
    }

    /// Plays video stream `stream` of the file from where it is, and keeps
    /// it as this video's pick. The file opens again for it: another track
    /// can have another codec, size and 3D format.
    fn play_video_track(&mut self, stream: usize) {
        let Some(p) = &mut self.playback else {
            return;
        };
        if p.transcoding.is_some() || p.player.info().video == Some(stream) {
            return;
        }
        p.picked.video = Some(stream);
        p.save_tracks(&self.services.library);
        self.reopen();
    }

    pub(super) fn play_source_track(
        &mut self,
        audio: Option<String>,
        subtitle: Option<Option<String>>,
    ) {
        let Some(p) = &mut self.playback else { return };
        if p.transcoding.is_none() || p.source_tracks.is_empty() {
            return;
        }
        // Kept for when this video next opens, as a pick in the player is.
        if let Some(id) = &audio {
            p.picked.audio = p
                .source_tracks
                .iter()
                .find(|t| !t.subtitle && t.id == *id)
                .and_then(|t| t.index);
        }
        if let Some(subtitle) = &subtitle {
            self.subtitle_search.selection += 1;
            p.picked.subtitles =
                playback::picked_source_subtitles(subtitle.as_deref(), &p.source_tracks);
        }
        p.save_tracks(&self.services.library);
        let mut req = p.request_from_here();
        if let Some(audio) = audio {
            req.source_audio = Some(audio);
        }
        if let Some(subtitle) = subtitle {
            req.source_subtitle = Some(subtitle.unwrap_or_else(|| "0".into()));
        }
        self.reopen_as(req);
    }

    /// Opens the video playing again from where it is, as `quality`.
    fn play_quality(&mut self, quality: Quality) {
        let Some(p) = &self.playback else {
            return;
        };
        let transcode = match &quality {
            Quality::Transcode(id) => Some(id.clone()),
            _ => None,
        };
        if p.request.quality == quality && p.request.transcode == transcode {
            return;
        }
        let req = OpenRequest {
            quality,
            transcode,
            ..p.request_from_here()
        };
        self.reopen_as(req);
    }

    /// Moves the playing audio or the subtitles showing by `step`
    /// milliseconds, or back to where they were without one, and keeps that
    /// with the video.
    fn adjust_timing(&mut self, kind: TrackKind, step: Option<i32>) {
        let Some(p) = &mut self.playback else { return };
        let delay_ms = step.map_or(0, |step| {
            (p.delay_ms(kind) + step).clamp(p.earliest_delay_ms(kind), MAX_DELAY_MS)
        });
        match p.timing(kind) {
            Timing::Kept(track) => {
                p.picked.set_delay_ms(track, delay_ms);
                p.save_tracks(&self.services.library);
            }
            Timing::Download => {
                let (Some(media), Some(id)) = (
                    p.record_id,
                    p.active_managed_subtitle().map(|s| s.id.clone()),
                ) else {
                    return;
                };
                match self
                    .services
                    .library
                    .set_subtitle_delay(media, &id, delay_ms)
                {
                    Ok(true) => {
                        if let Some(s) = p.managed_subtitles.iter_mut().find(|s| s.id == id) {
                            s.delay_ms = delay_ms;
                        }
                    }
                    Ok(false) | Err(_) => {
                        self.ui.toast(tr!("subtitle-error-storage"));
                        return;
                    }
                }
            }
            Timing::InPicture | Timing::Nothing => return,
        }
        p.apply_timing();
    }
}
