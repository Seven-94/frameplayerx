//! A receiver for casting: a UPnP AV MediaRenderer, which phone and PC apps
//! find as a DLNA device and send videos to, as they would to a TV.
//!
//! `ssdp` makes it known on the network, a small HTTP server describes it
//! and takes the apps' calls (`soap`), `events` tells the apps that ask
//! what changed, and `session` holds what is cast and by whom.

mod events;
mod session;
mod soap;
mod ssdp;

use crate::hub::Shared;
use crate::net::is_allowed_peer;
use crate::{RemoteError, token};
use events::Subscriptions;
use fp_core::PlayerCommand;
use fp_core::sync::lock;
pub(crate) use session::Session;
use session::{Transport, View};
use soap::{Call, Fault, clock};
use std::io::Read;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tiny_http::{Header, Request, Response, Server};

pub(crate) use crate::hub::RemoteEvent as Event;

/// A video a casting app sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CastMedia {
    /// Tells it from the ones before and after it ([`CastStatus::id`]).
    pub id: u64,
    /// Its web address.
    pub uri: String,
    /// What the app says about it, as DIDL-Lite; often nothing.
    pub metadata: String,
}

/// What casting apps ask of the player.
#[derive(Clone, Debug, PartialEq)]
pub enum CastEvent {
    /// Play this.
    Open(CastMedia),
    /// A device that was never allowed wants to play this: answer with
    /// [`crate::RemoteHub::answer_cast`].
    Ask {
        /// What it wants to play.
        media: CastMedia,
        /// The device's address.
        address: IpAddr,
    },
    /// The device behind [`CastEvent::Ask`] no longer wants to play it.
    Withdrawn(u64),
    /// Play, pause, seek or stop, meant only for a cast video.
    Control(PlayerCommand),
    /// Sound off or on.
    Mute(bool),
}

/// The answer to [`CastEvent::Ask`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastAnswer {
    /// The device may cast from now on.
    Allow,
    /// It isn't asked about again until the receiver starts again.
    Refuse,
    /// Not now: it may ask again.
    Later,
}

/// What the player is doing with a cast video.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CastState {
    /// It ended or was closed, or there is none.
    #[default]
    Closed,
    Opening,
    Playing,
    Paused,
    /// It could not be played.
    Failed,
}

/// The cast video in the player, and the sound.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CastStatus {
    /// The [`CastMedia::id`] the player took up last.
    pub id: u64,
    pub state: CastState,
    /// Seconds from the start.
    pub position: f64,
    /// Seconds; 0 when not known.
    pub duration: f64,
    /// Whether it can go to another time.
    pub seekable: bool,
    /// 1.0 is full; the player goes louder, apps don't.
    pub volume: f64,
    pub muted: bool,
}

const SERVER: &str = "Linux/1.0 UPnP/1.0 FramePlayerX/1.0";
const ICON: &[u8] = include_bytes!("../../../../assets/steam/icon.png");
const XML: &str = "text/xml; charset=\"utf-8\"";
const WORKERS: usize = 2;
const RECV_POLL: Duration = Duration::from_millis(200);
/// The longest call: an address and a description, escaped.
const MAX_BODY: u64 = 512 * 1024;

/// The kinds of video apps are told they can send. The address decides what
/// plays; apps only look for theirs in here.
const TYPES: [&str; 19] = [
    "video/mp4",
    "video/x-m4v",
    "video/quicktime",
    "video/x-matroska",
    "video/x-mkv",
    "video/webm",
    "video/avi",
    "video/x-msvideo",
    "video/mpeg",
    "video/mp2t",
    "video/vnd.dlna.mpeg-tts",
    "video/3gpp",
    "video/ogg",
    "video/x-flv",
    "video/x-ms-wmv",
    "video/x-ms-asf",
    "application/vnd.apple.mpegurl",
    "application/x-mpegURL",
    "application/octet-stream",
];

fn sink() -> String {
    TYPES.map(|t| format!("http-get:*:{t}:*")).join(",")
}

/// Whether what `protocol_info` (`http-get:*:video/mp4:*`) names can play:
/// not music or pictures.
fn protocol_plays(protocol_info: &str) -> bool {
    let kind = protocol_info.split(':').nth(2).unwrap_or("");
    let kind = kind.to_ascii_lowercase();
    // HLS has an audio type too (`audio/x-mpegurl`), and servers use it for
    // video.
    kind.contains("mpegurl") || !kind.starts_with("audio/") && !kind.starts_with("image/")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Service {
    AvTransport,
    RenderingControl,
    ConnectionManager,
}

const SERVICES: [Service; 3] = [
    Service::AvTransport,
    Service::RenderingControl,
    Service::ConnectionManager,
];

impl Service {
    fn name(self) -> &'static str {
        match self {
            Service::AvTransport => "AVTransport",
            Service::RenderingControl => "RenderingControl",
            Service::ConnectionManager => "ConnectionManager",
        }
    }

    fn urn(&self) -> &'static str {
        match self {
            Service::AvTransport => "urn:schemas-upnp-org:service:AVTransport:1",
            Service::RenderingControl => "urn:schemas-upnp-org:service:RenderingControl:1",
            Service::ConnectionManager => "urn:schemas-upnp-org:service:ConnectionManager:1",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Service::AvTransport => include_str!("av_transport.xml"),
            Service::RenderingControl => include_str!("rendering_control.xml"),
            Service::ConnectionManager => include_str!("connection_manager.xml"),
        }
    }

    fn named(name: &str) -> Option<Service> {
        SERVICES.into_iter().find(|s| s.name() == name)
    }
}

/// The device description; its addresses are under the server's own.
fn description(uuid: &str) -> String {
    let services: String = SERVICES
        .iter()
        .map(|s| {
            let (name, urn) = (s.name(), s.urn());
            format!(
                "<service><serviceType>{urn}</serviceType>\
                 <serviceId>urn:upnp-org:serviceId:{name}</serviceId>\
                 <SCPDURL>/{name}.xml</SCPDURL>\
                 <controlURL>/control/{name}</controlURL>\
                 <eventSubURL>/event/{name}</eventSubURL></service>"
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
         <root xmlns=\"urn:schemas-upnp-org:device-1-0\" \
         xmlns:dlna=\"urn:schemas-dlna-org:device-1-0\">\
         <specVersion><major>1</major><minor>0</minor></specVersion>\
         <device><deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType>\
         <dlna:X_DLNADOC>DMR-1.50</dlna:X_DLNADOC>\
         <friendlyName>FramePlayerX</friendlyName>\
         <manufacturer>FramePlayerX</manufacturer>\
         <manufacturerURL>https://frameplayerx.org.uk/</manufacturerURL>\
         <modelName>FramePlayerX</modelName>\
         <UDN>uuid:{uuid}</UDN>\
         <iconList><icon><mimetype>image/png</mimetype><width>256</width>\
         <height>256</height><depth>32</depth><url>/icon.png</url></icon></iconList>\
         <serviceList>{services}</serviceList></device></root>"
    )
}

struct Ctx {
    shared: Arc<Shared>,
    uuid: String,
    stop: Arc<AtomicBool>,
    subscriptions: Arc<Subscriptions>,
}

/// A running receiver.
pub(crate) struct CastServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    server: Option<Arc<Server>>,
    ssdp: Option<ssdp::Ssdp>,
    discoverable: Arc<ssdp::Discoverable>,
    threads: Vec<JoinHandle<()>>,
}

impl CastServer {
    /// `secret`: random hex digits, the same each time, that apps know the
    /// receiver by.
    pub(crate) fn start(
        bind: SocketAddr,
        shared: Arc<Shared>,
        secret: &str,
    ) -> Result<CastServer, RemoteError> {
        let listener =
            TcpListener::bind(bind).map_err(|source| RemoteError::Bind { addr: bind, source })?;
        let addr = listener.local_addr()?;
        let server = Arc::new(
            Server::from_listener(listener, None).map_err(|e| RemoteError::Http(e.to_string()))?,
        );
        let uuid = uuid(secret);
        let stop = Arc::new(AtomicBool::new(false));
        let mut cast = CastServer {
            addr,
            stop: stop.clone(),
            server: Some(server.clone()),
            ssdp: None,
            discoverable: Arc::default(),
            threads: Vec::new(),
        };
        let subscriptions = Arc::new(Subscriptions::default());
        // Not waited for when stopping: an app that is gone may hold it up.
        events::start(subscriptions.clone(), shared.clone(), stop.clone())?;
        let ctx = Arc::new(Ctx {
            shared,
            uuid: uuid.clone(),
            stop,
            subscriptions,
        });
        for i in 0..WORKERS {
            let (server, ctx) = (server.clone(), ctx.clone());
            let worker = thread::Builder::new()
                .name(format!("cast-{i}"))
                .spawn(move || worker(&server, &ctx))?;
            cast.threads.push(worker);
        }
        // Nobody else can reach an address of the headset's own.
        if !bind.ip().is_loopback() {
            cast.ssdp = Some(ssdp::Ssdp::start(
                uuid,
                addr.port(),
                cast.discoverable.clone(),
            )?);
        }
        log::info!("casting: receiving on {addr}");
        Ok(cast)
    }

    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub(crate) fn make_discoverable(&self, on: bool) {
        self.discoverable.set(on);
    }

    pub(crate) fn discoverable_left(&self) -> Option<Duration> {
        self.discoverable.left()
    }

    pub(crate) fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(server) = &self.server {
            for _ in 0..WORKERS {
                server.unblock();
            }
        }
        if let Some(ssdp) = &mut self.ssdp {
            ssdp.stop();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        self.server = None;
    }
}

impl Drop for CastServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Random hex digits as a UUID.
fn uuid(hex: &str) -> String {
    let part = |r: std::ops::Range<usize>| hex.get(r).unwrap_or("0");
    format!(
        "{}-{}-{}-{}-{}",
        part(0..8),
        part(8..12),
        part(12..16),
        part(16..20),
        part(20..32)
    )
}

/// What a device is remembered by: its network adapter's address, as the
/// router may give it another IP address tomorrow, else its IP address.
fn device_of(ip: IpAddr) -> String {
    #[cfg(windows)]
    let adapter = crate::net::adapter_of(ip);
    #[cfg(not(windows))]
    let adapter = std::fs::read_to_string("/proc/net/arp")
        .ok()
        .and_then(|arp| adapter_of(&arp, ip));
    adapter.unwrap_or_else(|| ip.to_string())
}

/// `ip`'s adapter address in `/proc/net/arp`.
#[cfg(not(windows))]
fn adapter_of(arp: &str, ip: IpAddr) -> Option<String> {
    let ip = ip.to_string();
    arp.lines()
        .skip(1)
        .map(|l| l.split_whitespace().collect::<Vec<_>>())
        .find(|f| f.first() == Some(&ip.as_str()))
        .and_then(|f| f.get(3).copied())
        .filter(|mac| *mac != "00:00:00:00:00:00")
        .map(str::to_owned)
}

fn worker(server: &Server, ctx: &Ctx) {
    while !ctx.stop.load(Ordering::Acquire) {
        match server.recv_timeout(RECV_POLL) {
            Ok(Some(rq)) => {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(rq, ctx)));
                if r.is_err() {
                    log::error!("casting: request handler panicked");
                }
            }
            Ok(None) => {}
            Err(e) => {
                log::error!("casting: server failed: {e}");
                break;
            }
        }
    }
}

struct Reply {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    headers: Vec<(&'static str, String)>,
}

impl Reply {
    fn new(content_type: &'static str, body: impl Into<Vec<u8>>) -> Reply {
        Reply {
            status: 200,
            content_type,
            body: body.into(),
            headers: Vec::new(),
        }
    }

    fn status(status: u16) -> Reply {
        Reply {
            status,
            ..Reply::new("text/plain", "")
        }
    }
}

fn respond(rq: Request, reply: Reply) {
    let mut r = Response::from_data(reply.body).with_status_code(reply.status);
    let all = [
        ("Content-Type", reply.content_type.to_owned()),
        ("Server", SERVER.to_owned()),
        ("Ext", String::new()),
    ];
    for (n, v) in all.into_iter().chain(reply.headers) {
        if let Ok(h) = Header::from_bytes(n.as_bytes(), v.as_bytes()) {
            r.add_header(h);
        }
    }
    if let Err(e) = rq.respond(r) {
        log::debug!("casting: answer not delivered: {e}");
    }
}

fn header<'a>(rq: &'a Request, name: &'static str) -> Option<&'a str> {
    rq.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

fn handle(mut rq: Request, ctx: &Ctx) {
    let Some(peer) = rq
        .remote_addr()
        .map(|a| a.ip().to_canonical())
        .filter(|ip| is_allowed_peer(*ip))
    else {
        log::warn!("casting: refusing non-LAN peer {:?}", rq.remote_addr());
        return respond(rq, Reply::status(403));
    };
    // Apps use the address they were given. Another name in its place is a
    // web page that had its own name lead here.
    let by_address = header(&rq, "Host")
        .is_none_or(|h| h.parse::<SocketAddr>().is_ok() || h.parse::<IpAddr>().is_ok());
    if !by_address {
        return respond(rq, Reply::status(403));
    }
    let method = rq.method().as_str().to_owned();
    let path = rq.url().split('?').next().unwrap_or("").to_owned();
    let service = |prefix: &str| Service::named(path.strip_prefix(prefix)?);
    match method.as_str() {
        "GET" | "HEAD" => {
            let named = path.strip_prefix('/').and_then(|p| p.strip_suffix(".xml"));
            let reply = match path.as_str() {
                "/description.xml" => Reply::new(XML, description(&ctx.uuid)),
                "/icon.png" => Reply::new("image/png", ICON),
                _ => match named.and_then(Service::named) {
                    Some(s) => Reply::new(XML, s.description()),
                    None => Reply::status(404),
                },
            };
            respond(rq, reply);
        }
        "POST" => {
            let reply = match service("/control/") {
                Some(s) => control(&mut rq, s, peer, ctx),
                None => Reply::status(404),
            };
            respond(rq, reply);
        }
        "SUBSCRIBE" => match service("/event/") {
            Some(s) => subscribe(rq, s, peer, ctx),
            None => respond(rq, Reply::status(404)),
        },
        "UNSUBSCRIBE" => {
            let known = header(&rq, "SID").is_some_and(|sid| ctx.subscriptions.remove(sid));
            respond(rq, Reply::status(if known { 200 } else { 412 }));
        }
        _ => respond(rq, Reply::status(405)),
    }
}

fn subscribe(rq: Request, service: Service, peer: IpAddr, ctx: &Ctx) {
    let asked = header(&rq, "TIMEOUT").and_then(|t| t.strip_prefix("Second-")?.parse().ok());
    let lasts = events::lasting(asked);
    let accepted = |sid: String| Reply {
        headers: vec![
            ("SID", sid),
            ("TIMEOUT", format!("Second-{}", lasts.as_secs())),
        ],
        ..Reply::status(200)
    };
    if let Some(sid) = header(&rq, "SID") {
        let reply = if ctx.subscriptions.renew(sid, lasts) {
            accepted(sid.to_owned())
        } else {
            Reply::status(412)
        };
        return respond(rq, reply);
    }
    let callback = header(&rq, "CALLBACK").and_then(|c| events::callback(c, peer));
    let Some(callback) = callback else {
        return respond(rq, Reply::status(412));
    };
    let sid = match token::generate_token() {
        Ok(t) => format!("uuid:{}", uuid(&t)),
        Err(e) => {
            log::warn!("casting: {e}");
            return respond(rq, Reply::status(500));
        }
    };
    if ctx.subscriptions.full() {
        return respond(rq, Reply::status(503));
    }
    // The app knows it before the first event comes.
    respond(rq, accepted(sid.clone()));
    ctx.subscriptions
        .add(sid, service, callback, device_of(peer), lasts);
}

fn control(rq: &mut Request, service: Service, peer: IpAddr, ctx: &Ctx) -> Reply {
    // A web page can't send this header without being let.
    let Some(action) = header(rq, "SOAPACTION").map(str::to_owned) else {
        return Reply::status(400);
    };
    let mut body = Vec::new();
    match rq.as_reader().take(MAX_BODY + 1).read_to_end(&mut body) {
        Ok(n) if n as u64 <= MAX_BODY => {}
        Ok(_) => return Reply::status(413),
        Err(_) => return Reply::status(400),
    }
    let call = Call::parse(&action, &String::from_utf8_lossy(&body));
    let result = match &call {
        Some(call) => carry_out(call, service, peer, ctx),
        None => Err(Fault::INVALID_ACTION),
    };
    let action = call.map(|c| c.action).unwrap_or_default();
    match result {
        Ok(out) => Reply::new(XML, soap::answer(service.urn(), &action, &out)),
        Err(f) => {
            log::debug!("casting: {action} from {peer}: {} {}", f.0, f.1);
            Reply {
                status: 500,
                ..Reply::new(XML, soap::fault(f))
            }
        }
    }
}

type Out = Vec<(&'static str, String)>;

fn carry_out(call: &Call, service: Service, peer: IpAddr, ctx: &Ctx) -> Result<Out, Fault> {
    let device = device_of(peer);
    let mut session = lock(&ctx.shared.cast);
    let text = str::to_owned;
    let view = session.view(&device);
    let mut events = Vec::new();
    let out = match (service, call.action.as_str()) {
        (Service::AvTransport, "SetAVTransportURI") => {
            let (uri, metadata) = (call.arg("CurrentURI"), call.arg("CurrentURIMetaData"));
            events = session.set_uri(&device, peer, uri, metadata)?;
            Out::new()
        }
        (Service::AvTransport, "Play") => {
            if !matches!(call.arg("Speed"), "1" | "") {
                return Err(Fault::SPEED);
            }
            events = session.play(&device)?;
            Out::new()
        }
        (Service::AvTransport, "Pause") => {
            events = session.pause(&device)?;
            Out::new()
        }
        (Service::AvTransport, "Stop") => {
            events = session.stop(&device);
            Out::new()
        }
        (Service::AvTransport, "Seek") => {
            if !matches!(call.arg("Unit"), "REL_TIME" | "ABS_TIME") {
                return Err(Fault::SEEK_MODE);
            }
            let to = soap::parse_clock(call.arg("Target")).ok_or(Fault::INVALID_ARGS)?;
            events = session.seek(&device, to)?;
            Out::new()
        }
        // The app that casts has the list.
        (Service::AvTransport, "Next" | "Previous") => return Err(Fault::WRONG_STATE),
        (Service::AvTransport, "GetMediaInfo") => vec![
            ("NrTracks", tracks(&view)),
            ("MediaDuration", clock(view.status.duration)),
            ("CurrentURI", view.uri),
            ("CurrentURIMetaData", view.metadata),
            ("NextURI", String::new()),
            ("NextURIMetaData", String::new()),
            ("PlayMedium", text("NETWORK")),
            ("RecordMedium", text("NOT_IMPLEMENTED")),
            ("WriteStatus", text("NOT_IMPLEMENTED")),
        ],
        (Service::AvTransport, "GetTransportInfo") => vec![
            ("CurrentTransportState", text(state(&view))),
            ("CurrentTransportStatus", text(status(&view))),
            ("CurrentSpeed", text("1")),
        ],
        (Service::AvTransport, "GetPositionInfo") => vec![
            ("Track", tracks(&view)),
            ("TrackDuration", clock(view.status.duration)),
            ("TrackMetaData", view.metadata),
            ("TrackURI", view.uri),
            ("RelTime", clock(view.status.position)),
            ("AbsTime", clock(view.status.position)),
            ("RelCount", i32::MAX.to_string()),
            ("AbsCount", i32::MAX.to_string()),
        ],
        (Service::AvTransport, "GetDeviceCapabilities") => vec![
            ("PlayMedia", text("NETWORK")),
            ("RecMedia", text("NOT_IMPLEMENTED")),
            ("RecQualityModes", text("NOT_IMPLEMENTED")),
        ],
        (Service::AvTransport, "GetTransportSettings") => vec![
            ("PlayMode", text("NORMAL")),
            ("RecQualityMode", text("NOT_IMPLEMENTED")),
        ],
        (Service::AvTransport, "GetCurrentTransportActions") => {
            vec![("Actions", text(actions(&view)))]
        }
        (Service::RenderingControl, "GetVolume") => {
            vec![("CurrentVolume", percent(&view).to_string())]
        }
        (Service::RenderingControl, "SetVolume") => {
            let to = call.arg("DesiredVolume").parse::<u16>();
            let to = to.map_err(|_| Fault::INVALID_ARGS)?.min(100) as u8;
            events = session.set_volume(&device, to)?;
            Out::new()
        }
        (Service::RenderingControl, "GetMute") => {
            vec![("CurrentMute", u8::from(view.status.muted).to_string())]
        }
        (Service::RenderingControl, "SetMute") => {
            let on = match call.arg("DesiredMute").to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" => true,
                "0" | "false" | "no" => false,
                _ => return Err(Fault::INVALID_ARGS),
            };
            events = session.set_mute(&device, on)?;
            Out::new()
        }
        (Service::RenderingControl, "ListPresets") => {
            vec![("CurrentPresetNameList", text("FactoryDefaults"))]
        }
        (Service::RenderingControl, "SelectPreset") => Out::new(),
        (Service::ConnectionManager, "GetProtocolInfo") => {
            vec![("Source", String::new()), ("Sink", sink())]
        }
        (Service::ConnectionManager, "GetCurrentConnectionIDs") => {
            vec![("ConnectionIDs", text("0"))]
        }
        (Service::ConnectionManager, "GetCurrentConnectionInfo") => vec![
            ("RcsID", text("0")),
            ("AVTransportID", text("0")),
            ("ProtocolInfo", String::new()),
            ("PeerConnectionManager", String::new()),
            ("PeerConnectionID", text("-1")),
            ("Direction", text("Input")),
            ("Status", text("OK")),
        ],
        _ => return Err(Fault::INVALID_ACTION),
    };
    drop(session);
    for e in events {
        log::info!("casting: {} from {peer}", call.action);
        ctx.shared.emit(e);
    }
    Ok(out)
}

fn tracks(view: &View) -> String {
    let any = view.transport != Transport::NoMedia;
    u8::from(any).to_string()
}

fn state(view: &View) -> &'static str {
    match view.transport {
        Transport::NoMedia => "NO_MEDIA_PRESENT",
        Transport::Stopped => "STOPPED",
        Transport::Opening => "TRANSITIONING",
        Transport::Playing => "PLAYING",
        Transport::Paused => "PAUSED_PLAYBACK",
    }
}

fn status(view: &View) -> &'static str {
    if view.failed { "ERROR_OCCURRED" } else { "OK" }
}

fn actions(view: &View) -> &'static str {
    let seekable = view.status.seekable;
    match view.transport {
        Transport::NoMedia => "",
        Transport::Stopped => "Play",
        Transport::Opening => "Stop,Seek",
        Transport::Playing if seekable => "Pause,Stop,Seek",
        Transport::Playing => "Pause,Stop",
        Transport::Paused if seekable => "Play,Stop,Seek",
        Transport::Paused => "Play,Stop",
    }
}

/// The volume as apps have it, 0 to 100.
fn percent(view: &View) -> u8 {
    (view.status.volume.clamp(0.0, 1.0) * 100.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::xml;

    #[test]
    fn describes_itself_and_each_service() {
        let doc = xml::parse(&description("abc")).unwrap();
        assert_eq!(doc.find("UDN").unwrap().text, "uuid:abc");
        let mut services = Vec::new();
        doc.find_all("service", &mut services);
        assert_eq!(services.len(), 3);
        for s in SERVICES {
            let doc = xml::parse(s.description()).unwrap();
            let mut variables = Vec::new();
            doc.find_all("stateVariable", &mut variables);
            let named = |n: &str| variables.iter().any(|v| v.child_text("name") == Some(n));
            let mut arguments = Vec::new();
            doc.find_all("argument", &mut arguments);
            assert!(!arguments.is_empty());
            for a in arguments {
                let about = a.child_text("relatedStateVariable").unwrap();
                assert!(named(about), "{}: {about}", s.name());
            }
        }
    }

    #[test]
    fn a_device_without_an_adapter_goes_by_its_ip_address() {
        assert_eq!(device_of("127.0.0.1".parse().unwrap()), "127.0.0.1");
    }

    #[cfg(not(windows))]
    #[test]
    fn a_device_goes_by_its_adapter() {
        let arp = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.1.20     0x1         0x2         a4:83:e7:01:02:03     *        wlan0
192.168.1.21     0x1         0x0         00:00:00:00:00:00     *        wlan0
";
        let of = |ip: &str| adapter_of(arp, ip.parse().unwrap());
        assert_eq!(of("192.168.1.20").as_deref(), Some("a4:83:e7:01:02:03"));
        assert_eq!(of("192.168.1.21"), None, "not known yet");
        assert_eq!(of("192.168.1.2"), None);
    }

    #[test]
    fn music_and_pictures_do_not_play() {
        for (kind, plays) in [
            ("video/mp4", true),
            ("application/octet-stream", true),
            ("*", true),
            ("audio/mpeg", false),
            ("IMAGE/jpeg", false),
            ("application/vnd.apple.mpegurl", true),
            ("audio/x-mpegURL", true),
        ] {
            let info = format!("http-get:*:{kind}:DLNA.ORG_OP=01");
            assert_eq!(protocol_plays(&info), plays, "{kind}");
        }
        assert!(protocol_plays(""));
    }

    #[test]
    fn a_uuid_of_random_digits() {
        let id = uuid(&token::generate_token().unwrap());
        let lengths: Vec<_> = id.split('-').map(str::len).collect();
        assert_eq!(lengths, [8, 4, 4, 4, 12]);
    }
}
