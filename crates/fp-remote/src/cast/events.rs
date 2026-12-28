//! Telling the apps that ask for it (`SUBSCRIBE`) what changed, so they need
//! not ask over and over.

use super::session::View;
use super::{Service, percent, sink, state, status, tracks};
use crate::hub::Shared;
use fp_core::sync::lock;
use fp_core::xml::escape;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How often changes are looked for; no app is told more often.
const TICK: Duration = Duration::from_millis(200);
const SEND_TIMEOUT: Duration = Duration::from_secs(2);
const MOST: usize = 32;
const LONGEST: Duration = Duration::from_secs(1800);
const SHORTEST: Duration = Duration::from_secs(60);

/// Where an app listens.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Callback {
    addr: SocketAddr,
    path: String,
}

#[derive(Clone)]
struct Subscription {
    sid: String,
    service: Service,
    callback: Callback,
    device: String,
    expires: Instant,
    /// Number of the next event.
    seq: u32,
    /// What it was told last.
    told: String,
}

#[derive(Default)]
pub(super) struct Subscriptions(Mutex<Vec<Subscription>>);

impl Subscriptions {
    pub(super) fn full(&self) -> bool {
        lock(&self.0).len() >= MOST
    }

    pub(super) fn add(
        &self,
        sid: String,
        service: Service,
        callback: Callback,
        device: String,
        lasts: Duration,
    ) {
        lock(&self.0).push(Subscription {
            sid,
            service,
            callback,
            device,
            expires: Instant::now() + lasts,
            seq: 0,
            told: String::new(),
        });
    }

    pub(super) fn renew(&self, sid: &str, lasts: Duration) -> bool {
        let mut all = lock(&self.0);
        let Some(s) = all.iter_mut().find(|s| s.sid == sid) else {
            return false;
        };
        s.expires = Instant::now() + lasts;
        true
    }

    pub(super) fn remove(&self, sid: &str) -> bool {
        let mut all = lock(&self.0);
        let before = all.len();
        all.retain(|s| s.sid != sid);
        all.len() < before
    }
}

/// How long a subscription lasts when an app asks for `seconds`.
pub(super) fn lasting(seconds: Option<u64>) -> Duration {
    seconds
        .map_or(LONGEST, Duration::from_secs)
        .clamp(SHORTEST, LONGEST)
}

/// The address in a `CALLBACK` header (`<http://192.168.1.4:5000/x>`), only
/// if it is `peer`'s own: anything else would have the headset send
/// messages to others for it.
pub(super) fn callback(header: &str, peer: IpAddr) -> Option<Callback> {
    header.split(['<', '>']).find_map(|url| {
        let rest = url.trim().strip_prefix("http://")?;
        let (host, path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, "/"),
        };
        let addr = host
            .parse()
            .or_else(|_| host.parse().map(|ip: IpAddr| SocketAddr::new(ip, 80)))
            .ok()?;
        let plain = path.bytes().all(|b| b.is_ascii_graphic());
        (addr.ip() == peer && plain).then(|| Callback {
            addr,
            path: path.to_owned(),
        })
    })
}

pub(super) fn start(
    subscriptions: Arc<Subscriptions>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("cast-events".into())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
                tell_all(&subscriptions, &shared);
                thread::sleep(TICK);
            }
        })
        .map(drop)
}

fn tell_all(subscriptions: &Subscriptions, shared: &Shared) {
    let now = Instant::now();
    let all = {
        let mut all = lock(&subscriptions.0);
        all.retain(|s| s.expires > now);
        all.clone()
    };
    for s in all {
        let news = news(s.service, &lock(&shared.cast).view(&s.device));
        if news == s.told {
            continue;
        }
        if let Err(e) = tell(&s, &news) {
            log::debug!("casting: telling {}: {e}", s.callback.addr);
            subscriptions.remove(&s.sid);
            continue;
        }
        let mut all = lock(&subscriptions.0);
        if let Some(s) = all.iter_mut().find(|o| o.sid == s.sid) {
            s.told = news;
            // After the last one it goes on from 1: 0 is the first of all.
            s.seq = s.seq.checked_add(1).unwrap_or(1);
        }
    }
}

fn tell(s: &Subscription, news: &str) -> io::Result<()> {
    let mut stream = TcpStream::connect_timeout(&s.callback.addr, SEND_TIMEOUT)?;
    stream.set_write_timeout(Some(SEND_TIMEOUT))?;
    stream.set_read_timeout(Some(SEND_TIMEOUT))?;
    let head = format!(
        "NOTIFY {} HTTP/1.1\r\n\
         HOST: {}\r\n\
         CONTENT-TYPE: text/xml; charset=\"utf-8\"\r\n\
         NT: upnp:event\r\n\
         NTS: upnp:propchange\r\n\
         SID: {}\r\n\
         SEQ: {}\r\n\
         CONTENT-LENGTH: {}\r\n\
         CONNECTION: close\r\n\r\n",
        s.callback.path,
        s.callback.addr,
        s.sid,
        s.seq,
        news.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(news.as_bytes())?;
    // Whatever it answers: closing before it does would cut off what it
    // hasn't read.
    let _ = stream.read(&mut [0u8; 256]);
    Ok(())
}

/// Everything `service` tells of the state in `view`.
fn news(service: Service, view: &View) -> String {
    let properties = match service {
        Service::AvTransport => {
            let (tracks, duration) = (tracks(view), super::clock(view.status.duration));
            let values = [
                ("TransportState", state(view)),
                ("TransportStatus", status(view)),
                ("TransportPlaySpeed", "1"),
                ("CurrentTransportActions", super::actions(view)),
                ("NumberOfTracks", &tracks),
                ("CurrentTrack", &tracks),
                ("CurrentTrackDuration", &duration),
                ("CurrentMediaDuration", &duration),
                ("AVTransportURI", &view.uri),
                ("AVTransportURIMetaData", &view.metadata),
                ("CurrentTrackURI", &view.uri),
                ("CurrentTrackMetaData", &view.metadata),
            ];
            vec![("LastChange", last_change("AVT", "", &values))]
        }
        Service::RenderingControl => {
            let (volume, mute) = (
                percent(view).to_string(),
                u8::from(view.status.muted).to_string(),
            );
            let values = [("Volume", volume.as_str()), ("Mute", &mute)];
            let change = last_change("RCS", " channel=\"Master\"", &values);
            vec![("LastChange", change)]
        }
        Service::ConnectionManager => vec![
            ("SourceProtocolInfo", String::new()),
            ("SinkProtocolInfo", sink()),
            ("CurrentConnectionIDs", "0".to_owned()),
        ],
    };
    let properties: String = properties
        .iter()
        .map(|(name, value)| {
            let value = escape(value);
            format!("<e:property><{name}>{value}</{name}></e:property>")
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
         <e:propertyset xmlns:e=\"urn:schemas-upnp-org:event-1-0\">{properties}</e:propertyset>"
    )
}

/// The one variable the two AV services tell their state in; `about` goes
/// with each value.
fn last_change(namespace: &str, about: &str, values: &[(&str, &str)]) -> String {
    let values: String = values
        .iter()
        .map(|(name, value)| format!("<{name}{about} val=\"{}\"/>", escape(value)))
        .collect();
    format!(
        "<Event xmlns=\"urn:schemas-upnp-org:metadata-1-0/{namespace}/\">\
         <InstanceID val=\"0\">{values}</InstanceID></Event>"
    )
}

#[cfg(test)]
mod tests {
    use super::super::Session;
    use super::*;
    use fp_core::xml;

    #[test]
    fn calls_back_only_the_app_that_asked() {
        let peer: IpAddr = "192.168.1.4".parse().unwrap();
        let of = |header: &str| callback(header, peer).map(|c| (c.addr.to_string(), c.path));
        let found = |addr: &str, path: &str| Some((addr.to_owned(), path.to_owned()));
        assert_eq!(
            of("<http://192.168.1.4:5000/evt?id=1>"),
            found("192.168.1.4:5000", "/evt?id=1")
        );
        assert_eq!(of("<http://192.168.1.4>"), found("192.168.1.4:80", "/"));
        assert_eq!(
            of("<http://10.0.0.9:1/a><http://192.168.1.4:5000/b>"),
            found("192.168.1.4:5000", "/b")
        );
        for other in [
            "<http://192.168.1.1:80/reboot>",
            "<http://example.com/x>",
            "<https://192.168.1.4/x>",
            "<http://192.168.1.4:5000/a b>",
            "",
        ] {
            assert_eq!(of(other), None, "{other}");
        }
    }

    #[test]
    fn news_reads_back() {
        let mut session = Session::default();
        session.allowed.push("phone".into());
        session.status.volume = 1.5;
        let uri = "http://192.168.1.4/a.mp4?x=1&y=2";
        let ip = "192.168.1.4".parse().unwrap();
        session.set_uri("phone", ip, uri, "<DIDL-Lite/>").unwrap();
        let view = session.view("phone");
        let change = |service| {
            let doc = xml::parse(&news(service, &view)).unwrap();
            xml::parse(&doc.find("LastChange").unwrap().text).unwrap()
        };
        let doc = change(Service::AvTransport);
        let value = |name: &str| doc.find(name).unwrap().attr("val").unwrap();
        assert_eq!(value("TransportState"), "STOPPED");
        assert_eq!(value("AVTransportURI"), uri);
        assert_eq!(value("AVTransportURIMetaData"), "<DIDL-Lite/>");
        let doc = change(Service::RenderingControl);
        let volume = doc.find("Volume").unwrap();
        assert_eq!(volume.attr("channel"), Some("Master"));
        assert_eq!(volume.attr("val"), Some("100"), "apps know no louder");
        let news = news(Service::ConnectionManager, &view);
        assert!(news.contains("http-get:*:video/mp4:*"));
    }

    #[test]
    fn a_subscription_lasts_as_long_as_asked_within_reason() {
        assert_eq!(lasting(None), LONGEST);
        assert_eq!(lasting(Some(300)), Duration::from_secs(300));
        assert_eq!(lasting(Some(1)), SHORTEST);
        assert_eq!(lasting(Some(u64::MAX)), LONGEST);
    }
}
