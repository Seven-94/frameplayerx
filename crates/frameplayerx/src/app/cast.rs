//! Videos other devices cast to the headset: plays what they send, asks
//! about a device the first time, and tells them how it goes.

use super::App;
use crate::playback::OpenRequest;
use crate::ui::RemoteAction;
use crate::ui::player::CastAsk;
use fp_core::PlayerCommand;
use fp_media::PlayerState;
use fp_remote::{CastAnswer, CastEvent, CastMedia, CastState, CastStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long the headset asks about a new device. It may be off the head
/// when the phone casts.
const ASK_FOR: Duration = Duration::from_secs(120);

/// An app that hasn't sent its video by now is what holds it up: the
/// headset has reached it, or said it can't.
const APP_WAITS: Duration = Duration::from_secs(8);

/// How far the video cast last got.
#[derive(Default)]
pub(super) struct Cast {
    /// Its [`CastMedia::id`].
    pub(super) id: u64,
    /// The video opening now is that one.
    pub(super) opening: bool,
    failed: bool,
    /// Where to start: apps that resume a video seek as soon as they told
    /// it to play.
    seek: Option<f64>,
    /// The opening video's [`OpenRequest::stop`].
    stop: Arc<AtomicBool>,
}

impl Cast {
    /// Nobody waits for the video opening now. Left alone, it would go on
    /// asking the app that sends it.
    pub(super) fn stop_opening(&self) {
        if self.opening {
            self.stop.store(true, Ordering::Relaxed);
        }
    }
}

impl App {
    pub(super) fn cast_event(&mut self, event: CastEvent) {
        let Some(event) = self.hold_cast(event) else {
            return;
        };
        match event {
            CastEvent::Open(media) => self.play_cast(&media),
            CastEvent::Ask { media, address } => {
                self.ui.bar.cast_ask = Some(CastAsk {
                    title: request(&media).shown_title(),
                    media,
                    address: address.to_string(),
                    since: Instant::now(),
                });
                self.repaint_cast_ask();
            }
            CastEvent::Withdrawn(id) => {
                self.ui.bar.cast_ask.take_if(|a| a.media.id == id);
                self.repaint_cast_ask();
            }
            CastEvent::Control(command) => self.control_cast(command),
            CastEvent::Mute(on) => {
                let muted = self.player().is_some_and(|p| p.volume() <= 0.001);
                if on != muted {
                    self.toggle_mute();
                }
            }
        }
    }

    /// A casting app controls what it cast, not a video opened since.
    fn control_cast(&mut self, command: PlayerCommand) {
        let opening = self.cast.opening && self.ui.opening.title.is_some();
        let playing = self.playback.as_ref().is_some_and(|p| p.request.cast);
        match command {
            PlayerCommand::Seek { position } if opening => self.cast.seek = Some(position),
            command if opening || playing => self.player_command(command),
            _ => {}
        }
    }

    fn play_cast(&mut self, media: &CastMedia) {
        self.cast.id = media.id;
        self.cancel_folder_play_all();
        // The app that casts has its own list of what comes next.
        self.queue.set(Vec::new(), 0);
        self.open_request(request(media));
    }

    /// Notes whether the video about to open is cast.
    pub(super) fn cast_opens(&mut self, req: &mut OpenRequest) {
        self.cast.stop_opening();
        req.stop = Arc::default();
        self.cast.stop = req.stop.clone();
        self.cast.opening = req.cast;
        self.cast.failed = false;
        self.cast.seek = None;
    }

    /// The video opened, or didn't.
    pub(super) fn cast_opened(&mut self, playing: bool) {
        if !std::mem::take(&mut self.cast.opening) {
            return;
        }
        self.cast.failed = !playing;
        if let (Some(at), Some(p)) = (self.cast.seek.take(), self.player()) {
            p.seek(at, false);
        }
    }

    /// The answer to the question about a new device.
    pub(super) fn answer_cast(&mut self, answer: CastAnswer) {
        let Some(ask) = self.ui.bar.cast_ask.take() else {
            return;
        };
        self.repaint_cast_ask();
        let Some(remote) = &self.services.remote else {
            return;
        };
        if let Some(device) = remote.answer_cast(ask.media.id, answer) {
            self.settings.cast_devices.push(device);
            self.play_cast(&ask.media);
        }
    }

    pub(super) fn forget_cast_devices(&mut self) {
        self.settings.cast_devices.clear();
        if let Some(remote) = &self.services.remote {
            remote.forget_cast_devices();
        }
    }

    pub(super) fn repaint_cast_ask(&mut self) {
        self.panels[super::MAIN].request_repaint();
        self.panels[super::SKIP].request_repaint();
    }

    /// Every frame.
    pub(super) fn publish_cast(&mut self) {
        self.ui.opening.cast_waits = self.cast.opening && self.opening.asked.elapsed() >= APP_WAITS;
        let casting = self
            .services
            .remote
            .as_ref()
            .is_some_and(|r| r.cast_addr().is_some());
        if !casting {
            // Turned off while it asked.
            self.ui.bar.cast_ask = None;
            return;
        }
        if self
            .ui
            .bar
            .cast_ask
            .as_ref()
            .is_some_and(|a| a.since.elapsed() > ASK_FOR)
        {
            self.apply(RemoteAction::AnswerCast(CastAnswer::Later));
        }
        let playback = self.playback.as_ref().filter(|p| p.request.cast);
        let state = match playback.map(|p| (p.player.state(), p.player.is_paused())) {
            _ if self.cast.opening && self.ui.opening.title.is_some() => CastState::Opening,
            None if self.cast.failed => CastState::Failed,
            None | Some((PlayerState::Ended, _)) => CastState::Closed,
            Some((PlayerState::Failed, _)) => CastState::Failed,
            Some((_, true)) => CastState::Paused,
            Some(_) => CastState::Playing,
        };
        let volume = self
            .player()
            .map_or(self.settings.volume, fp_media::Player::volume);
        let status = CastStatus {
            id: self.cast.id,
            state,
            position: playback.map_or(0.0, |p| p.player.position()),
            duration: playback.map_or(0.0, |p| p.player.duration()),
            seekable: playback.is_some_and(|p| p.player.can_seek()),
            // What it goes back to, as apps keep the two apart.
            volume: f64::from(self.ui.bar.unmute_volume.unwrap_or(volume)),
            muted: volume <= 0.001,
        };
        if let Some(remote) = &self.services.remote {
            remote.publish_cast(status);
        }
    }
}

/// What to open for a cast video: neither history nor progress is kept.
fn request(media: &CastMedia) -> OpenRequest {
    OpenRequest {
        location: media.uri.clone(),
        entry: fp_sources::dlna::cast_video(&media.metadata, &media.uri),
        cast: true,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cast_video_goes_by_its_apps_title() {
        let media = |metadata: &str| CastMedia {
            id: 1,
            uri: "http://192.168.1.4:8080/play/8c1f?t=1".into(),
            metadata: metadata.into(),
        };
        let didl = r#"<DIDL-Lite><item><dc:title>Coral Reef 180 LR</dc:title><upnp:class>object.item.videoItem</upnp:class></item></DIDL-Lite>"#;
        let req = request(&media(didl));
        assert!(req.cast);
        assert_eq!(req.shown_title(), "Coral Reef 180 LR");
        assert_eq!(req.entry.unwrap().location, req.location);
        assert_eq!(request(&media("")).shown_title(), "8c1f");
    }
}
