//! Being found: answers casting apps' searches over SSDP, and says when the
//! receiver starts and stops. Wi-Fi sleeps between packets and then misses
//! most searches, so for apps that don't know the headset yet it can be made
//! [`Discoverable`] for a while.

use super::{SERVER, SERVICES, Service};
use crate::RemoteError;
use crate::net::{is_allowed_peer, lan_addresses};
use fp_core::sync::lock;
use socket2::{Domain, Protocol, Socket, Type};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
const PORT: u16 = 1900;
const DEVICE: &str = "urn:schemas-upnp-org:device:MediaRenderer:1";
/// How long an announcement holds, and how often it is made again.
const MAX_AGE: Duration = Duration::from_secs(1800);
const ANNOUNCE_EVERY: Duration = Duration::from_secs(600);
/// How often the headset's addresses are looked at: Wi-Fi comes and goes.
const ADDRESSES_EVERY: Duration = Duration::from_secs(5);
/// How long the headset is discoverable at a time; the settings name it.
const DISCOVERABLE_FOR: Duration = Duration::from_secs(120);
/// How often it announces itself then: some apps search when they hear one.
const ANNOUNCE_OFTEN: Duration = Duration::from_secs(10);
/// How often the router is pinged then, which keeps Wi-Fi awake. Five times a
/// second wasn't enough.
const PING_EVERY: Duration = Duration::from_millis(100);
const POLL: Duration = PING_EVERY;

/// Until when the headset is made easy to find.
#[derive(Default)]
pub(super) struct Discoverable(Mutex<Option<Instant>>);

impl Discoverable {
    pub(super) fn set(&self, on: bool) {
        *lock(&self.0) = on.then(|| Instant::now() + DISCOVERABLE_FOR);
    }

    pub(super) fn left(&self) -> Option<Duration> {
        let until = *lock(&self.0);
        until?.checked_duration_since(Instant::now())
    }
}

pub(super) struct Ssdp {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Ssdp {
    /// Answers searches for the receiver `uuid` at `port`.
    pub(super) fn start(
        uuid: String,
        port: u16,
        discoverable: Arc<Discoverable>,
    ) -> Result<Ssdp, RemoteError> {
        let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, PORT));
        let socket = listen(addr).map_err(|source| RemoteError::Bind { addr, source })?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = thread::Builder::new()
            .name("cast-ssdp".into())
            .spawn(move || run(&socket, &uuid, port, &discoverable, &stopping))?;
        Ok(Ssdp {
            stop,
            thread: Some(thread),
        })
    }

    pub(super) fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Other programs on the headset may listen for SSDP too.
fn listen(addr: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.bind(&addr.into())?;
    let socket = UdpSocket::from(socket);
    socket.set_read_timeout(Some(POLL))?;
    Ok(socket)
}

fn run(socket: &UdpSocket, uuid: &str, port: u16, discoverable: &Discoverable, stop: &AtomicBool) {
    let mut on: Vec<Ipv4Addr> = Vec::new();
    let mut look_at = Instant::now();
    let mut announce_at = Instant::now() + ANNOUNCE_EVERY;
    let mut ping_at = Instant::now();
    let mut easy = false;
    let mut routers = Vec::new();
    let pings = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::ICMPV4))
        .inspect_err(|e| log::debug!("casting: can't keep Wi-Fi awake: {e}"))
        .ok();
    let mut buf = [0u8; 2048];
    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        if easy != discoverable.left().is_some() {
            easy = !easy;
            announce_at = if easy { now } else { now + ANNOUNCE_EVERY };
        }
        if now >= look_at {
            look_at = now + ADDRESSES_EVERY;
            let mut found = lan_addresses();
            found.retain(|ip| is_allowed_peer(IpAddr::V4(*ip)));
            for ip in found.iter().filter(|ip| !on.contains(ip)) {
                // Already in the group, when an address came back.
                if let Err(e) = socket.join_multicast_v4(&GROUP, ip) {
                    log::debug!("casting: joining SSDP on {ip}: {e}");
                }
                announce(*ip, uuid, Some(port));
            }
            on = found;
            routers = wifi_routers();
        }
        if easy && now >= ping_at {
            ping_at = now + PING_EVERY;
            for (router, pings) in routers.iter().zip(pings.iter().cycle()) {
                // An echo request; the kernel fills in its checksum.
                let to = SocketAddrV4::new(*router, 0);
                let _ = pings.send_to(&[8, 0, 0, 0, 0, 0, 0, 0], &to.into());
            }
        }
        if now >= announce_at {
            announce_at = now + if easy { ANNOUNCE_OFTEN } else { ANNOUNCE_EVERY };
            for ip in &on {
                announce(*ip, uuid, Some(port));
            }
        }
        let Ok((n, from)) = socket.recv_from(&mut buf) else {
            continue;
        };
        if !is_allowed_peer(from.ip()) {
            continue;
        }
        let Some(target) = searched(&String::from_utf8_lossy(&buf[..n])) else {
            continue;
        };
        let answers = answers(&target, uuid);
        let Some(ip) = (!answers.is_empty()).then(|| address_for(from)).flatten() else {
            continue;
        };
        for (st, usn) in answers {
            let _ = socket.send_to(found(ip, port, &st, &usn).as_bytes(), from);
        }
    }
    for ip in on {
        announce(ip, uuid, None);
    }
}

/// The routers reached over Wi-Fi.
fn wifi_routers() -> Vec<Ipv4Addr> {
    let table = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
    routers(&table, |device| {
        Path::new("/sys/class/net")
            .join(device)
            .join("wireless")
            .exists()
    })
}

/// The routers in the kernel's routing `table` on the devices `on` takes.
fn routers(table: &str, on: impl Fn(&str) -> bool) -> Vec<Ipv4Addr> {
    let mut found: Vec<_> = table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (device, router) = (fields.next()?, fields.nth(1)?);
            let router = u32::from_str_radix(router, 16).ok()?;
            (router != 0 && on(device)).then(|| Ipv4Addr::from(router.to_ne_bytes()))
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// The headset's address on the network `peer` is on.
fn address_for(peer: SocketAddr) -> Option<IpAddr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect(peer).ok()?;
    Some(s.local_addr().ok()?.ip())
}

/// Says on `ip`'s network that the receiver is there at `port`, or gone.
fn announce(ip: Ipv4Addr, uuid: &str, port: Option<u16>) {
    let send = || -> io::Result<()> {
        // Bound to one address, it goes out on that address's network.
        let s = UdpSocket::bind((ip, 0))?;
        s.set_multicast_ttl_v4(4)?;
        for (nt, usn) in names(uuid) {
            let text = notification(ip, port, &nt, &usn);
            s.send_to(text.as_bytes(), SocketAddrV4::new(GROUP, PORT))?;
        }
        Ok(())
    };
    if let Err(e) = send() {
        log::debug!("casting: announcing on {ip}: {e}");
    }
}

/// What the receiver goes by: each search target with its unique name.
fn names(uuid: &str) -> Vec<(String, String)> {
    let mut all = vec![(format!("uuid:{uuid}"), format!("uuid:{uuid}"))];
    all.extend(
        ["upnp:rootdevice", DEVICE]
            .into_iter()
            .chain(SERVICES.iter().map(Service::urn))
            .map(|t| (t.to_owned(), format!("uuid:{uuid}::{t}"))),
    );
    all
}

/// The names that match a search for `target`.
fn answers(target: &str, uuid: &str) -> Vec<(String, String)> {
    let mut all = names(uuid);
    if target != "ssdp:all" {
        all.retain(|(st, _)| st == target);
    }
    all
}

/// What an `M-SEARCH` looks for; `None` for any other message.
fn searched(text: &str) -> Option<String> {
    let mut lines = text.lines();
    if !lines.next()?.starts_with("M-SEARCH * HTTP/1.") {
        return None;
    }
    let header = |name: &str| {
        lines.clone().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
        })
    };
    if header("MAN")?.trim_matches('"') != "ssdp:discover" {
        return None;
    }
    header("ST").map(str::to_owned)
}

fn location(ip: IpAddr, port: u16) -> String {
    format!("http://{}/description.xml", SocketAddr::new(ip, port))
}

/// The answer to a search.
fn found(ip: IpAddr, port: u16, st: &str, usn: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\n\
         CACHE-CONTROL: max-age={}\r\n\
         EXT:\r\n\
         LOCATION: {}\r\n\
         SERVER: {SERVER}\r\n\
         ST: {st}\r\n\
         USN: {usn}\r\n\
         CONTENT-LENGTH: 0\r\n\r\n",
        MAX_AGE.as_secs(),
        location(ip, port),
    )
}

fn notification(ip: Ipv4Addr, port: Option<u16>, nt: &str, usn: &str) -> String {
    let there = match port {
        Some(port) => format!(
            "CACHE-CONTROL: max-age={}\r\n\
             LOCATION: {}\r\n\
             SERVER: {SERVER}\r\n\
             NTS: ssdp:alive\r\n",
            MAX_AGE.as_secs(),
            location(IpAddr::V4(ip), port),
        ),
        None => "NTS: ssdp:byebye\r\n".to_owned(),
    };
    format!("NOTIFY * HTTP/1.1\r\nHOST: {GROUP}:{PORT}\r\n{there}NT: {nt}\r\nUSN: {usn}\r\n\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search(st: &str) -> String {
        format!(
            "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\n\
             Man: \"ssdp:discover\"\r\nMX: 2\r\nst: {st}\r\n\r\n"
        )
    }

    #[test]
    fn answers_searches_for_what_it_is() {
        for (st, n) in [
            ("ssdp:all", 6),
            ("upnp:rootdevice", 1),
            ("uuid:abc", 1),
            (DEVICE, 1),
            ("urn:schemas-upnp-org:service:AVTransport:1", 1),
            ("urn:schemas-upnp-org:device:MediaServer:1", 0),
            ("uuid:other", 0),
        ] {
            let target = searched(&search(st)).unwrap();
            assert_eq!(target, st);
            assert_eq!(answers(&target, "abc").len(), n, "{st}");
        }
        assert_eq!(
            answers(DEVICE, "abc"),
            [(DEVICE.to_owned(), format!("uuid:abc::{DEVICE}"))]
        );
    }

    #[test]
    fn pings_the_router_on_wifi() {
        let table = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
             wlan0\t00000000\t0104A8C0\t0003\t0\t0\t600\t00000000\n\
             wlan0\t0004A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\n\
             eth0\t00000000\t0105A8C0\t0003\t0\t0\t100\t00000000\n";
        let on = |name: &'static str| routers(table, move |device| device == name);
        assert_eq!(on("wlan0"), [Ipv4Addr::new(192, 168, 4, 1)]);
        assert_eq!(on("usb0"), [] as [Ipv4Addr; 0]);
    }

    #[test]
    fn ignores_everything_but_searches() {
        let ip = Ipv4Addr::new(192, 168, 1, 9);
        assert_eq!(searched(&notification(ip, Some(1), DEVICE, "u")), None);
        assert_eq!(
            searched("M-SEARCH * HTTP/1.1\r\nST: ssdp:all\r\n\r\n"),
            None
        );
        assert_eq!(searched(""), None);
    }

    #[test]
    fn says_where_it_is() {
        let text = found("192.168.1.9".parse().unwrap(), 8791, DEVICE, "uuid:abc");
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(text.contains("LOCATION: http://192.168.1.9:8791/description.xml\r\n"));
        assert!(text.ends_with("\r\n\r\n"));
        let gone = notification(Ipv4Addr::LOCALHOST, None, DEVICE, "uuid:abc");
        assert!(gone.contains("NTS: ssdp:byebye\r\n") && !gone.contains("LOCATION"));
    }
}
