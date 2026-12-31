//! What an add-on may contact: the sites it names and the addresses the
//! person types in, and where those send it on to. Its videos and pictures
//! may be anywhere on the internet, but in the home network only where one of
//! those is.

use crate::http::AddressRule;
use crate::urlutil::redact;
use serde::Deserialize;
use std::net::{IpAddr, Ipv4Addr};
use url::Url;

/// A site as `addon.json` names it: `example.com`, `*.example.com`, or one
/// on this device or in the home network with its port, `localhost:9000`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Site {
    host: String,
    /// The ones below `host` are meant.
    below: bool,
    port: Option<u16>,
}

impl TryFrom<String> for Site {
    type Error = String;

    fn try_from(said: String) -> Result<Site, String> {
        let bad = |why: &str| format!("the site \"{said}\" {why}");
        let (below, rest) = match said.strip_prefix("*.") {
            Some(rest) => (true, rest),
            None => (false, said.as_str()),
        };
        // Read as an address, so that it is written as theirs are.
        let url = Url::parse(&format!("http://{rest}/"))
            .map_err(|_| bad("isn't a name like example.com"))?;
        let host = url.host_str().unwrap_or_default().to_string();
        if rest.contains(['/', '?', '#', '@', '*'])
            || host.is_empty()
            || (below && host.split('.').count() < 2)
        {
            return Err(bad("isn't a name like example.com"));
        }
        // Not `Url::port`, which leaves out 80.
        let port = rest
            .rsplit_once(':')
            .and_then(|(_, port)| port.parse().ok());
        if port.is_none() && at_home(&host) {
            return Err(bad("needs its port, as it is in the home network"));
        }
        Ok(Site { host, below, port })
    }
}

impl std::fmt::Display for Site {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let below = if self.below { "*." } else { "" };
        write!(f, "{below}{}", self.host)?;
        self.port.map_or(Ok(()), |port| write!(f, ":{port}"))
    }
}

impl Site {
    /// It is a program on this device.
    pub fn is_this_device(&self) -> bool {
        self.host == "localhost" || self.host.parse().is_ok_and(|ip: IpAddr| ip.is_loopback())
    }

    fn is(&self, host: &str, port: u16) -> bool {
        let named = match self.below {
            true => host
                .strip_suffix(self.host.as_str())
                .is_some_and(|sub| sub.ends_with('.')),
            false => host == self.host,
        };
        named
            && match self.port {
                Some(p) => p == port,
                None => matches!(port, 80 | 443),
            }
    }
}

/// A server whose address was typed in; without a port, on the usual two.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Typed {
    host: String,
    port: Option<u16>,
}

impl Typed {
    fn is(&self, host: &str, port: u16) -> bool {
        host == self.host && self.port.map_or(matches!(port, 80 | 443), |p| p == port)
    }
}

/// The address typed in, which may be without a scheme or with one of its
/// own (`app://host/...`), as a server's; `None` when it isn't one.
pub(super) fn server(typed: &str) -> Option<Url> {
    let typed = typed.trim();
    let (scheme, rest) = typed.split_once("://").unwrap_or(("", typed));
    let parse = |scheme: &str| {
        Url::parse(&format!("{scheme}://{rest}"))
            .ok()
            .filter(|url| url.host_str().is_some_and(|h| !h.is_empty()))
    };
    match scheme.to_ascii_lowercase().as_str() {
        said @ ("http" | "https") => parse(said),
        // Few servers at home have a certificate.
        _ => match parse("https")? {
            url if at_home(url.host_str()?) => parse("http"),
            url => Some(url),
        },
    }
}

/// Where one source's add-on may go.
#[derive(Clone, Debug, Default)]
pub(super) struct Reach {
    sites: Vec<Site>,
    typed: Vec<Typed>,
}

impl Reach {
    pub fn new<'a>(sites: &[Site], typed: impl Iterator<Item = &'a str>) -> Reach {
        let typed = typed
            .filter_map(server)
            .filter_map(|url| {
                Some(Typed {
                    host: url.host_str()?.to_string(),
                    port: url.port(),
                })
            })
            .collect();
        Reach {
            sites: sites.to_vec(),
            typed,
        }
    }

    /// Why the script may not contact `url`.
    pub fn refuses(&self, url: &Url) -> Option<String> {
        if !matches!(url.scheme(), "http" | "https") {
            return Some(format!("{}: only http and https", url.scheme()));
        }
        let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
            return Some(format!("{}: no server", redact(url.as_str())));
        };
        let may = self.typed.iter().any(|t| t.is(host, port))
            || self.sites.iter().any(|s| s.is(host, port));
        (!may).then(|| {
            let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
            format!("{host}{port} isn't one of the add-on's sites")
        })
    }

    /// A server typed in, or a site named with its port, is meant wherever
    /// it is.
    fn trusts(&self, host: &str, port: u16) -> bool {
        self.typed.iter().any(|t| t.is(host, port))
            || self
                .sites
                .iter()
                .any(|s| s.port.is_some() && s.is(host, port))
    }
}

/// Keeps the script's own requests out of the home network, but for the
/// servers there it was given: a site it names could turn out to be the
/// router.
#[derive(Debug)]
pub(super) struct ForScript(pub Reach);

impl AddressRule for ForScript {
    fn allows(&self, host: &str, port: u16, ip: IpAddr) -> bool {
        !is_home(ip) || self.0.trusts(host, port)
    }
}

/// The same for the videos and pictures it points to. One given a server at
/// home may point to others there, as that server knows them.
#[derive(Debug)]
pub(super) struct ForPlayer(pub Reach);

impl AddressRule for ForPlayer {
    fn allows(&self, host: &str, port: u16, ip: IpAddr) -> bool {
        !is_home(ip)
            || self.0.trusts(host, port)
            || (!ip.is_loopback() && self.0.typed.iter().any(|t| at_home(&t.host)))
    }
}

/// Whether a server is in the home network by the look of its name.
fn at_home(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse() {
        return is_home(ip);
    }
    const HOME: [&str; 6] = [
        ".local",
        ".lan",
        ".home",
        ".internal",
        ".home.arpa",
        ".localhost",
    ];
    !host.contains('.') || HOME.iter().any(|end| host.ends_with(end))
}

/// Whether an address is on this device or in the home network, private
/// networks between devices (100.64.0.0/10) included.
fn is_home(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip == Ipv4Addr::BROADCAST
                || a == 0
                || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(said: &str) -> Result<Site, String> {
        said.to_string().try_into()
    }

    fn reach(sites: &[&str], typed: &[&str]) -> Reach {
        let sites: Vec<Site> = sites.iter().map(|s| site(s).unwrap()).collect();
        Reach::new(&sites, typed.iter().copied())
    }

    fn refused(reach: &Reach, url: &str) -> bool {
        reach.refuses(&Url::parse(url).unwrap()).is_some()
    }

    #[test]
    fn sites_are_names_with_a_port_at_home() {
        for good in [
            "example.com",
            "*.example.com",
            "example.com:8443",
            "localhost:9000",
            "192.168.1.10:80",
        ] {
            assert_eq!(site(good).unwrap().to_string(), good);
        }
        for bad in [
            "",
            "*",
            "*.com",
            "https://example.com",
            "example.com/api",
            "a@example.com",
            "localhost",
            "192.168.1.10",
            "nas",
            "nas.local",
        ] {
            assert!(site(bad).is_err(), "{bad}");
        }
        assert!(site("localhost:9000").unwrap().is_this_device());
        assert!(!site("example.com").unwrap().is_this_device());
    }

    #[test]
    fn a_script_reaches_its_sites_and_what_was_typed() {
        let r = reach(
            &["example.com", "*.cdn.net", "localhost:9000"],
            &["http://192.168.1.10:3000/key/manifest.json", "films.org"],
        );
        for ok in [
            "https://example.com/a",
            "http://example.com/a",
            "https://a.b.cdn.net/",
            "http://localhost:9000/list",
            "http://192.168.1.10:3000/other",
            "https://films.org/x",
        ] {
            assert!(!refused(&r, ok), "{ok}");
        }
        for no in [
            "https://www.example.com/",
            "https://example.com:8443/",
            "https://badexample.com/",
            "https://cdn.net/",
            "https://evilcdn.net/",
            "http://localhost:23554/",
            "http://127.0.0.1:9000/",
            "http://192.168.1.10/",
            "http://192.168.1.1/",
            "ftp://example.com/",
            "file:///etc/passwd",
        ] {
            assert!(refused(&r, no), "{no}");
        }
    }

    #[test]
    fn an_address_may_have_a_scheme_of_its_own() {
        let r = reach(&[], &["app://host.org/key/manifest.json"]);
        assert!(!refused(&r, "https://host.org/key/manifest.json"));
        assert_eq!(server("not an address"), None);
        assert_eq!(server(""), None);
    }

    #[test]
    fn a_public_name_that_leads_home_is_not_followed() {
        let home: IpAddr = "192.168.1.1".parse().unwrap();
        let this: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        let public: IpAddr = "93.184.216.34".parse().unwrap();
        let named = reach(&["example.com"], &["https://films.org"]);
        for ip in [home, this] {
            assert!(!ForScript(named.clone()).allows("example.com", 443, ip));
            assert!(!ForPlayer(named.clone()).allows("video.net", 443, ip));
        }
        // The person's own server may be behind a name.
        assert!(ForScript(named.clone()).allows("films.org", 443, home));
        assert!(ForScript(named.clone()).allows("example.com", 443, public));
        assert!(ForPlayer(named).allows("video.net", 443, public));
        let at_home = ForPlayer(reach(&[], &["http://192.168.1.10:3000"]));
        assert!(at_home.allows("192.168.1.20", 8080, "192.168.1.20".parse().unwrap()));
        assert!(!at_home.allows("localhost", 23554, "127.0.0.1".parse().unwrap()));
    }
}
