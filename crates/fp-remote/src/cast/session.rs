//! What is cast and by whom: turns what casting apps ask for into events for
//! the player, and the player's state into what they are told.
//!
//! DLNA has no sign-in, so a device plays nothing until it was allowed in
//! the headset. Until then it is told only about its own request.

use super::soap::Fault;
use super::{CastEvent, CastMedia, CastState, CastStatus, protocol_plays};
use fp_core::{PlayerCommand, xml};
use std::net::IpAddr;

/// Longest address or description taken from an app.
const MAX_URI: usize = 8192;
const MAX_METADATA: usize = 64 * 1024;

/// What the player should do about a call, in order.
pub(super) type Events = Vec<super::Event>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Transport {
    NoMedia,
    Stopped,
    Opening,
    Playing,
    Paused,
}

/// What one device is told.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct View {
    pub(super) transport: Transport,
    /// The video could not be played.
    pub(super) failed: bool,
    pub(super) uri: String,
    pub(super) metadata: String,
    pub(super) status: CastStatus,
}

/// A device waiting to be allowed, and what it wants to play.
struct Waiting {
    device: String,
    address: IpAddr,
    media: CastMedia,
    /// It pressed play: the headset asks.
    asked: bool,
}

#[derive(Default)]
pub(crate) struct Session {
    pub(crate) allowed: Vec<String>,
    refused: Vec<String>,
    last_id: u64,
    /// The video an allowed device set, and whether it was told to play.
    current: Option<(CastMedia, bool)>,
    waiting: Option<Waiting>,
    pub(crate) status: CastStatus,
}

impl Session {
    fn allows(&self, device: &str) -> bool {
        self.allowed.iter().any(|d| d == device)
    }

    fn check(&self, device: &str) -> Result<(), Fault> {
        if self.allows(device) {
            Ok(())
        } else {
            Err(Fault::NOT_AUTHORIZED)
        }
    }

    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    pub(super) fn view(&self, device: &str) -> View {
        let own = self.waiting.as_ref().filter(|w| w.device == device);
        let (transport, media) = match (own, &self.current) {
            (Some(w), _) if w.asked => (Transport::Opening, Some(&w.media)),
            (Some(w), _) => (Transport::Stopped, Some(&w.media)),
            (None, Some((media, played))) if self.allows(device) => {
                let transport = match self.status.state {
                    _ if !played => Transport::Stopped,
                    // The player has not taken it up yet.
                    _ if self.status.id != media.id => Transport::Opening,
                    CastState::Closed | CastState::Failed => Transport::Stopped,
                    CastState::Opening => Transport::Opening,
                    CastState::Playing => Transport::Playing,
                    CastState::Paused => Transport::Paused,
                };
                (transport, Some(media))
            }
            _ => (Transport::NoMedia, None),
        };
        let showing = matches!(transport, Transport::Playing | Transport::Paused);
        View {
            transport,
            failed: transport == Transport::Stopped
                && self.status.state == CastState::Failed
                && media.is_some_and(|m| m.id == self.status.id),
            uri: media.map(|m| m.uri.clone()).unwrap_or_default(),
            metadata: media.map(|m| m.metadata.clone()).unwrap_or_default(),
            status: CastStatus {
                position: if showing { self.status.position } else { 0.0 },
                duration: if showing { self.status.duration } else { 0.0 },
                ..self.status
            },
        }
    }

    /// `SetAVTransportURI`. While this device's video plays, the new one
    /// plays at once.
    pub(super) fn set_uri(
        &mut self,
        device: &str,
        address: IpAddr,
        uri: &str,
        metadata: &str,
    ) -> Result<Events, Fault> {
        if self.refused.iter().any(|d| d == device) {
            return Err(Fault::NOT_AUTHORIZED);
        }
        let allowed = self.allows(device);
        if uri.is_empty() {
            if allowed {
                self.current = None;
            }
            return Ok(Events::new());
        }
        let http = |scheme: &str| {
            uri.get(..scheme.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(scheme))
        };
        if !(http("http://") || http("https://"))
            || uri.len() > MAX_URI
            || metadata.len() > MAX_METADATA
        {
            return Err(Fault::NOT_FOUND);
        }
        if !is_video(metadata) {
            return Err(Fault::NOT_VIDEO);
        }
        let media = CastMedia {
            id: 0,
            uri: uri.to_owned(),
            metadata: metadata.to_owned(),
        };
        if allowed {
            let plays = matches!(
                self.view(device).transport,
                Transport::Playing | Transport::Opening
            );
            self.current = Some((media, false));
            return if plays {
                self.play(device)
            } else {
                Ok(Events::new())
            };
        }
        let asked = match &self.waiting {
            Some(w) if w.device == device => w.asked,
            Some(w) if w.asked => return Err(Fault::LOCKED),
            _ => false,
        };
        self.waiting = Some(Waiting {
            device: device.to_owned(),
            address,
            media,
            asked: false,
        });
        if asked {
            self.play(device)
        } else {
            Ok(Events::new())
        }
    }

    pub(super) fn play(&mut self, device: &str) -> Result<Events, Fault> {
        let transport = self.view(device).transport;
        let id = self.next_id();
        if let Some(w) = self.waiting.as_mut().filter(|w| w.device == device) {
            if w.asked {
                return Ok(Events::new());
            }
            w.asked = true;
            w.media.id = id;
            return Ok(vec![cast(CastEvent::Ask {
                media: w.media.clone(),
                address: w.address,
            })]);
        }
        self.check(device)?;
        match (&mut self.current, transport) {
            (None, _) => Err(Fault::WRONG_STATE),
            (_, Transport::Paused) => Ok(control(PlayerCommand::Play)),
            (_, Transport::Playing | Transport::Opening) => Ok(Events::new()),
            (Some((media, played)), _) => {
                *played = true;
                media.id = id;
                Ok(vec![cast(CastEvent::Open(media.clone()))])
            }
        }
    }

    pub(super) fn pause(&self, device: &str) -> Result<Events, Fault> {
        self.check(device)?;
        match self.view(device).transport {
            Transport::Playing => Ok(control(PlayerCommand::Pause)),
            Transport::Paused => Ok(Events::new()),
            _ => Err(Fault::WRONG_STATE),
        }
    }

    /// Apps stop whatever plays before they cast, so a device not allowed
    /// yet may ask too: only its own request ends.
    pub(super) fn stop(&mut self, device: &str) -> Events {
        if let Some(w) = self.waiting.take_if(|w| w.device == device) {
            return if w.asked {
                vec![cast(CastEvent::Withdrawn(w.media.id))]
            } else {
                Events::new()
            };
        }
        if !self.allows(device) {
            return Events::new();
        }
        let played = match &mut self.current {
            Some((_, played)) => std::mem::take(played),
            None => false,
        };
        let open = !matches!(self.status.state, CastState::Closed | CastState::Failed);
        if played || open {
            control(PlayerCommand::Stop)
        } else {
            Events::new()
        }
    }

    pub(super) fn seek(&self, device: &str, position: f64) -> Result<Events, Fault> {
        self.check(device)?;
        let view = self.view(device);
        match view.transport {
            Transport::NoMedia | Transport::Stopped => Err(Fault::WRONG_STATE),
            Transport::Playing | Transport::Paused if !view.status.seekable => {
                Err(Fault::WRONG_STATE)
            }
            _ => Ok(control(PlayerCommand::Seek { position })),
        }
    }

    /// `percent`: 0 to 100.
    pub(super) fn set_volume(&self, device: &str, percent: u8) -> Result<Events, Fault> {
        self.check(device)?;
        let volume = f64::from(percent.min(100)) / 100.0;
        Ok(vec![super::Event::Command(PlayerCommand::SetVolume {
            volume,
        })])
    }

    pub(super) fn set_mute(&self, device: &str, on: bool) -> Result<Events, Fault> {
        self.check(device)?;
        Ok(vec![cast(CastEvent::Mute(on))])
    }

    /// The headset's answer to [`CastEvent::Ask`] `id`. Allowed, returns the
    /// device to remember; the player opens the video itself.
    pub(crate) fn answer(&mut self, id: u64, answer: super::CastAnswer) -> Option<String> {
        let w = self.waiting.take_if(|w| w.asked && w.media.id == id)?;
        match answer {
            super::CastAnswer::Allow => {
                self.allowed.push(w.device.clone());
                self.current = Some((w.media, true));
                Some(w.device)
            }
            super::CastAnswer::Refuse => {
                self.refused.push(w.device);
                None
            }
            super::CastAnswer::Later => None,
        }
    }

    /// Every device has to be allowed again.
    pub(crate) fn forget(&mut self) {
        self.allowed.clear();
        self.refused.clear();
        self.current = None;
    }
}

fn cast(event: CastEvent) -> super::Event {
    super::Event::Cast(event)
}

fn control(command: PlayerCommand) -> Events {
    vec![cast(CastEvent::Control(command))]
}

/// Whether `metadata` (DIDL-Lite, or nothing) may describe a video: apps
/// also cast music and pictures.
fn is_video(metadata: &str) -> bool {
    let Ok(doc) = xml::parse(metadata) else {
        return true;
    };
    let class = doc.find("class").map(|c| c.text.to_ascii_lowercase());
    if class.is_some_and(|c| c.contains("audioitem") || c.contains("imageitem")) {
        return false;
    }
    let mut resources = Vec::new();
    doc.find_all("res", &mut resources);
    let mut kinds = resources
        .iter()
        .filter_map(|r| r.attr("protocolInfo"))
        // Its subtitles.
        .filter(|p| !p.contains(":text/"))
        .peekable();
    kinds.peek().is_none() || kinds.any(protocol_plays)
}

#[cfg(test)]
mod tests {
    use super::super::{CastAnswer, Event};
    use super::*;

    const PHONE: &str = "phone";
    const GUEST: &str = "guest";
    const A: &str = "http://192.168.1.4/a.mp4";
    const B: &str = "http://192.168.1.4/b.mp4";

    fn ip() -> IpAddr {
        "192.168.1.4".parse().unwrap()
    }

    fn with_phone() -> Session {
        Session {
            allowed: vec![PHONE.into()],
            ..Session::default()
        }
    }

    impl Session {
        fn set(&mut self, device: &str, uri: &str) -> Result<Events, Fault> {
            self.set_uri(device, ip(), uri, "")
        }

        fn shown(&self, device: &str) -> Transport {
            self.view(device).transport
        }

        /// The player took up cast `id`.
        fn player(&mut self, id: u64, state: CastState) {
            self.status.id = id;
            self.status.state = state;
        }
    }

    fn opened(events: &Events) -> (u64, &str) {
        match &events[..] {
            [Event::Cast(CastEvent::Open(m))] => (m.id, &m.uri),
            other => panic!("not opened: {other:?}"),
        }
    }

    #[test]
    fn an_allowed_device_plays_pauses_and_stops() {
        let mut s = with_phone();
        assert_eq!(s.shown(PHONE), Transport::NoMedia);
        assert_eq!(s.play(PHONE), Err(Fault::WRONG_STATE));
        assert_eq!(s.set(PHONE, A), Ok(vec![]));
        assert_eq!(s.shown(PHONE), Transport::Stopped);
        let events = s.play(PHONE).unwrap();
        let (id, uri) = opened(&events);
        assert_eq!(uri, A);
        // Never "stopped" between asking and the player's first word: apps
        // take that for the end of the video.
        assert_eq!(s.shown(PHONE), Transport::Opening);
        assert_eq!(s.play(PHONE), Ok(vec![]), "already on its way");
        s.player(id, CastState::Playing);
        assert_eq!(s.shown(PHONE), Transport::Playing);
        assert_eq!(s.pause(PHONE), Ok(control(PlayerCommand::Pause)));
        s.player(id, CastState::Paused);
        assert_eq!(s.play(PHONE), Ok(control(PlayerCommand::Play)));
        assert_eq!(s.stop(PHONE), control(PlayerCommand::Stop));
        assert_eq!(s.shown(PHONE), Transport::Stopped, "at once");
        s.player(id, CastState::Closed);
        // Played again, it opens again.
        assert_ne!(opened(&s.play(PHONE).unwrap()).0, id);
    }

    #[test]
    fn a_new_video_plays_at_once_while_one_plays() {
        let mut s = with_phone();
        s.set(PHONE, A).unwrap();
        let (id, _) = opened(&s.play(PHONE).unwrap());
        s.player(id, CastState::Playing);
        let events = s.set(PHONE, B).unwrap();
        assert_eq!(opened(&events).1, B);
        assert_eq!(s.play(PHONE), Ok(vec![]));
        // One that ended waits to be told.
        s.player(opened(&events).0, CastState::Closed);
        assert_eq!(s.set(PHONE, A), Ok(vec![]));
    }

    #[test]
    fn a_new_device_waits_to_be_allowed() {
        let mut s = with_phone();
        s.set(PHONE, A).unwrap();
        let (playing, _) = opened(&s.play(PHONE).unwrap());
        s.player(playing, CastState::Playing);

        assert_eq!(s.stop(GUEST), vec![], "stops nothing of another's");
        assert_eq!(s.set(GUEST, B), Ok(vec![]));
        let id = match &s.play(GUEST).unwrap()[..] {
            [Event::Cast(CastEvent::Ask { media, address })] => {
                assert_eq!((media.uri.as_str(), *address), (B, ip()));
                media.id
            }
            other => panic!("not asked: {other:?}"),
        };
        assert_eq!(s.shown(GUEST), Transport::Opening);
        assert_eq!(s.view(PHONE).uri, A, "what plays stays");
        for r in [
            s.pause(GUEST),
            s.seek(GUEST, 5.0),
            s.set_volume(GUEST, 100),
            s.set_mute(GUEST, true),
        ] {
            assert_eq!(r, Err(Fault::NOT_AUTHORIZED));
        }
        assert_eq!(s.set("third", A), Err(Fault::LOCKED), "one asks at a time");

        assert_eq!(s.answer(id + 1, CastAnswer::Allow), None);
        assert_eq!(s.answer(id, CastAnswer::Allow).as_deref(), Some(GUEST));
        assert_eq!(s.shown(GUEST), Transport::Opening);
        s.player(id, CastState::Playing);
        assert_eq!(s.shown(GUEST), Transport::Playing);
        assert_eq!(s.pause(GUEST), Ok(control(PlayerCommand::Pause)));
    }

    #[test]
    fn a_refused_device_does_not_ask_again() {
        let ask = |s: &mut Session| {
            s.set(GUEST, A).unwrap();
            match &s.play(GUEST).unwrap()[..] {
                [Event::Cast(CastEvent::Ask { media, .. })] => media.id,
                other => panic!("not asked: {other:?}"),
            }
        };
        let mut s = Session::default();
        let id = ask(&mut s);
        assert_eq!(s.stop(GUEST), vec![cast(CastEvent::Withdrawn(id))]);
        // Left unanswered, it may ask later.
        let id = ask(&mut s);
        assert_eq!(s.answer(id, CastAnswer::Later), None);
        let id = ask(&mut s);
        assert_eq!(s.answer(id, CastAnswer::Refuse), None);
        assert_eq!(s.set(GUEST, A), Err(Fault::NOT_AUTHORIZED));
        s.forget();
        ask(&mut s);
    }

    #[test]
    fn others_learn_nothing_of_what_plays() {
        let mut s = with_phone();
        s.set(PHONE, A).unwrap();
        let (id, _) = opened(&s.play(PHONE).unwrap());
        s.player(id, CastState::Playing);
        s.status.position = 60.0;
        let view = s.view(GUEST);
        assert_eq!(view.transport, Transport::NoMedia);
        assert!(view.uri.is_empty() && view.metadata.is_empty());
        assert_eq!(view.status.position, 0.0);
    }

    #[test]
    fn a_failed_video_is_told_apart_from_one_that_ended() {
        let mut s = with_phone();
        s.set(PHONE, A).unwrap();
        let (id, _) = opened(&s.play(PHONE).unwrap());
        s.player(id, CastState::Failed);
        let view = s.view(PHONE);
        assert_eq!((view.transport, view.failed), (Transport::Stopped, true));
        s.player(id, CastState::Closed);
        assert!(!s.view(PHONE).failed);
    }

    #[test]
    fn takes_only_videos_at_web_addresses() {
        let mut s = with_phone();
        for uri in ["file:///etc/passwd", "/home/a.mp4", "smb://nas/a.mp4", "é"] {
            assert_eq!(s.set(PHONE, uri), Err(Fault::NOT_FOUND), "{uri}");
        }
        let item = |class: &str, mime: &str| {
            format!(
                r#"<DIDL-Lite><item><upnp:class>object.item.{class}</upnp:class><res protocolInfo="http-get:*:{mime}:*">{A}</res></item></DIDL-Lite>"#
            )
        };
        for (class, mime, video) in [
            ("videoItem", "video/mp4", true),
            ("videoItem.movie", "*", true),
            ("videoItem", "application/octet-stream", true),
            ("audioItem.musicTrack", "audio/mpeg", false),
            ("imageItem.photo", "image/jpeg", false),
            ("item", "audio/mpeg", false),
        ] {
            assert_eq!(is_video(&item(class, mime)), video, "{class} {mime}");
        }
        assert!(is_video("") && is_video("NOT_IMPLEMENTED"));
    }
}
