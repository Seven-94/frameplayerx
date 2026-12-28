//! The receiver for casting over real loopback HTTP.

mod common;

use common::*;
use fp_core::{PlayerCommand, xml};
use fp_remote::{CastAnswer, CastEvent, CastMedia, CastState, CastStatus, RemoteEvent, RemoteHub};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

const VIDEO: &str = "http://192.168.1.4:8080/reef.mp4?a=1&b=2";

fn started(allowed: bool) -> (RemoteHub, SocketAddr) {
    let hub = hub();
    // Only the headset itself is here to cast.
    let devices = if allowed {
        vec!["127.0.0.1".to_owned()]
    } else {
        Vec::new()
    };
    let addr = hub.start_cast(devices).unwrap();
    (hub, addr)
}

fn call(addr: SocketAddr, service: &str, action: &str, args: &[(&str, &str)]) -> HttpResponse {
    let args: String = args
        .iter()
        .map(|(k, v)| format!("<{k}>{}</{k}>", xml::escape(v)))
        .collect();
    let urn = format!("urn:schemas-upnp-org:service:{service}:1");
    let body = format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\">\
         <s:Body><u:{action} xmlns:u=\"{urn}\"><InstanceID>0</InstanceID>{args}</u:{action}>\
         </s:Body></s:Envelope>"
    );
    let header = format!("\"{urn}#{action}\"");
    http(
        addr,
        "POST",
        &format!("/control/{service}"),
        &[("SOAPACTION", &header), ("Content-Type", "text/xml")],
        body.as_bytes(),
    )
}

fn av(addr: SocketAddr, action: &str, args: &[(&str, &str)]) -> HttpResponse {
    call(addr, "AVTransport", action, args)
}

/// The text of `name` in an answer.
fn value(r: &HttpResponse, name: &str) -> String {
    let doc = xml::parse(&r.text()).unwrap();
    doc.find(name).map(|e| e.text.clone()).unwrap_or_default()
}

fn state(addr: SocketAddr) -> String {
    value(&av(addr, "GetTransportInfo", &[]), "CurrentTransportState")
}

fn set_and_play(addr: SocketAddr) {
    let r = av(addr, "SetAVTransportURI", &[("CurrentURI", VIDEO)]);
    assert_eq!(r.status, 200, "{}", r.text());
    let r = av(addr, "Play", &[("Speed", "1")]);
    assert_eq!(r.status, 200, "{}", r.text());
}

fn opened(hub: &RemoteHub) -> CastMedia {
    match next_event(hub) {
        RemoteEvent::Cast(CastEvent::Open(media)) => media,
        other => panic!("not opened: {other:?}"),
    }
}

#[test]
fn an_app_finds_plays_and_controls() {
    let (hub, addr) = started(true);
    let r = http(addr, "GET", "/description.xml", &[], b"");
    assert_eq!(r.status, 200);
    let doc = xml::parse(&r.text()).unwrap();
    let mut services = Vec::new();
    doc.find_all("service", &mut services);
    for s in services {
        let path = s.child_text("SCPDURL").unwrap();
        assert_eq!(http(addr, "GET", path, &[], b"").status, 200, "{path}");
    }
    let icon = http(addr, "GET", "/icon.png", &[], b"");
    assert!(icon.body.starts_with(b"\x89PNG"));

    assert_eq!(state(addr), "NO_MEDIA_PRESENT");
    set_and_play(addr);
    let media = opened(&hub);
    assert_eq!(media.uri, VIDEO);
    assert_eq!(state(addr), "TRANSITIONING");
    let playing = CastStatus {
        id: media.id,
        state: CastState::Playing,
        position: 65.4,
        duration: 3600.0,
        seekable: true,
        volume: 0.4,
        muted: false,
    };
    hub.publish_cast(playing);
    assert_eq!(state(addr), "PLAYING");
    let at = av(addr, "GetPositionInfo", &[]);
    assert_eq!(value(&at, "RelTime"), "0:01:05");
    assert_eq!(value(&at, "TrackDuration"), "1:00:00");
    assert_eq!(value(&at, "TrackURI"), VIDEO);

    let to = [("Unit", "REL_TIME"), ("Target", "00:10:00")];
    assert_eq!(av(addr, "Seek", &to).status, 200);
    let seek = PlayerCommand::Seek { position: 600.0 };
    assert_eq!(
        next_event(&hub),
        RemoteEvent::Cast(CastEvent::Control(seek))
    );
    let actions = |addr| {
        let reply = av(addr, "GetCurrentTransportActions", &[]);
        value(&reply, "Actions").to_owned()
    };
    assert_eq!(actions(addr), "Pause,Stop,Seek");
    // A live stream.
    hub.publish_cast(CastStatus {
        seekable: false,
        ..playing
    });
    assert_eq!(actions(addr), "Pause,Stop");
    assert_eq!(av(addr, "Seek", &to).status, 500);
    hub.publish_cast(playing);

    let volume = call(
        addr,
        "RenderingControl",
        "GetVolume",
        &[("Channel", "Master")],
    );
    assert_eq!(value(&volume, "CurrentVolume"), "40");
    let louder = [("Channel", "Master"), ("DesiredVolume", "75")];
    call(addr, "RenderingControl", "SetVolume", &louder);
    let set = PlayerCommand::SetVolume { volume: 0.75 };
    assert_eq!(next_event(&hub), RemoteEvent::Command(set));

    assert_eq!(av(addr, "Stop", &[]).status, 200);
    let stop = CastEvent::Control(PlayerCommand::Stop);
    assert_eq!(next_event(&hub), RemoteEvent::Cast(stop));
    assert_eq!(state(addr), "STOPPED");
}

#[test]
fn a_new_device_plays_only_once_allowed() {
    let (hub, addr) = started(false);
    let louder = [("Channel", "Master"), ("DesiredVolume", "100")];
    let r = call(addr, "RenderingControl", "SetVolume", &louder);
    assert_eq!((r.status, value(&r, "errorCode").as_str()), (500, "606"));
    set_and_play(addr);
    let RemoteEvent::Cast(CastEvent::Ask { media, address }) = next_event(&hub) else {
        panic!("not asked");
    };
    assert_eq!((media.uri.as_str(), address.is_loopback()), (VIDEO, true));
    assert_eq!(state(addr), "TRANSITIONING", "while the headset asks");
    let device = hub.answer_cast(media.id, CastAnswer::Allow);
    assert_eq!(device.as_deref(), Some("127.0.0.1"));
    hub.publish_cast(CastStatus {
        id: media.id,
        state: CastState::Paused,
        ..CastStatus::default()
    });
    assert_eq!(state(addr), "PAUSED_PLAYBACK");
}

#[test]
fn a_refused_device_is_told_so() {
    let (hub, addr) = started(false);
    set_and_play(addr);
    let RemoteEvent::Cast(CastEvent::Ask { media, .. }) = next_event(&hub) else {
        panic!("not asked");
    };
    assert_eq!(hub.answer_cast(media.id, CastAnswer::Refuse), None);
    let r = av(addr, "SetAVTransportURI", &[("CurrentURI", VIDEO)]);
    assert_eq!(value(&r, "errorCode"), "606");
    assert!(hub.events().try_recv().is_err());
}

#[test]
fn discoverable_for_a_while() {
    let (hub, _) = started(true);
    assert_eq!(hub.discoverable_left(), None);
    hub.make_discoverable(true);
    let left = hub.discoverable_left().unwrap();
    assert!((Duration::from_secs(110)..=Duration::from_secs(120)).contains(&left));
    hub.make_discoverable(false);
    assert_eq!(hub.discoverable_left(), None);
    hub.make_discoverable(true);
    hub.stop_cast();
    assert_eq!(hub.discoverable_left(), None);
    hub.start_cast(Vec::new()).unwrap();
    assert_eq!(hub.discoverable_left(), None, "not after a restart");
}

#[test]
fn web_pages_cannot_cast() {
    let (hub, addr) = started(true);
    // Without the header a page can't send unasked.
    let r = http(addr, "POST", "/control/AVTransport", &[], b"<x/>");
    assert_eq!(r.status, 400);
    assert_eq!(
        http(addr, "OPTIONS", "/control/AVTransport", &[], b"").status,
        405
    );
    // Through a name of its own that leads here.
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    s.write_all(
        b"GET /description.xml HTTP/1.1\r\nHost: example.com:80\r\nConnection: close\r\n\r\n",
    )
    .unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    assert_eq!(parse_response(&raw).status, 403);
    assert!(hub.events().try_recv().is_err());
}

/// Reads one event an app is sent and answers it: its number and its text.
fn event(app: &TcpListener) -> (u32, String) {
    let (mut s, _) = app.accept().unwrap();
    s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = s.read(&mut buf).unwrap();
        raw.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&raw).into_owned();
        if n == 0 || text.ends_with("</e:propertyset>") {
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
            let seq = text.lines().find_map(|l| l.strip_prefix("SEQ: ")).unwrap();
            return (seq.parse().unwrap(), text);
        }
    }
}

#[test]
fn an_app_is_told_what_changes() {
    let (hub, addr) = started(true);
    let app = TcpListener::bind("127.0.0.1:0").unwrap();
    let callback = format!("<http://{}/evt>", app.local_addr().unwrap());
    let path = "/event/AVTransport";
    let elsewhere = [("CALLBACK", "<http://192.168.1.1/x>"), ("NT", "upnp:event")];
    assert_eq!(http(addr, "SUBSCRIBE", path, &elsewhere, b"").status, 412);

    let headers = [("CALLBACK", callback.as_str()), ("NT", "upnp:event")];
    let r = http(addr, "SUBSCRIBE", path, &headers, b"");
    assert_eq!(r.status, 200);
    let sid = r.header("SID").unwrap().to_owned();
    let (seq, text) = event(&app);
    assert_eq!(seq, 0);
    assert!(text.starts_with("NOTIFY /evt HTTP/1.1\r\n") && text.contains(&sid));
    assert!(text.contains("NO_MEDIA_PRESENT"));

    set_and_play(addr);
    let media = opened(&hub);
    hub.publish_cast(CastStatus {
        id: media.id,
        state: CastState::Playing,
        ..CastStatus::default()
    });
    // It may have been told of the opening first.
    let (seq, text) = (0..4)
        .map(|_| event(&app))
        .find(|(_, t)| t.contains("PLAYING"))
        .unwrap();
    assert!(seq > 0 && text.contains(&sid));

    let sid = [("SID", sid.as_str())];
    assert_eq!(http(addr, "SUBSCRIBE", path, &sid, b"").status, 200);
    assert_eq!(http(addr, "UNSUBSCRIBE", path, &sid, b"").status, 200);
    assert_eq!(http(addr, "SUBSCRIBE", path, &sid, b"").status, 412);
}

#[test]
fn stops_and_starts_again() {
    let (hub, addr) = started(true);
    assert_eq!(hub.cast_addr(), Some(addr));
    assert!(hub.start_cast(Vec::new()).is_err(), "already running");
    hub.stop_cast();
    assert!(hub.cast_addr().is_none());
    let addr = hub.start_cast(Vec::new()).unwrap();
    assert_eq!(http(addr, "GET", "/description.xml", &[], b"").status, 200);
}
