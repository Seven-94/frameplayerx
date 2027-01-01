//! Sources people add themselves: an add-on is a zip in the add-ons folder
//! with a script that says what there is and where a video is. This reads
//! the zip ([`Package`]), runs the script and plays what it points to.
//!
//! An add-on is one of two kinds. The first is browsed folder by folder. Its
//! script has these functions, each of which may be `async`:
//!
//! - `list(folder)`: what is in a folder; `null` is the top one.
//! - `play(video)`: the address of a video, and what it needs.
//! - `search(text)`, with `"search": true` in `addon.json`.
//! - `check()`: throws when the settings can't work. Without one its top
//!   folder is listed.
//!
//! The other, with `"kind": "media"`, is browsed as a media server is, and
//! the app keeps what was watched. It has `check()`, and:
//!
//! - `lists()`: its lists, each a row of the front page and a page of its
//!   own, with the `genres` it can be kept to and whether it can `search`.
//!   One of videos with wide pictures says so with `"kind": "video"`.
//! - `items({list, genre, search, from})`: the films, series and videos in
//!   one. More follow when it also gives `next`, which comes back as `from`.
//! - `search(text)`, with `"search": true`: those in all of it.
//! - `item(id)`: all there is to say of one, a series with its `episodes`.
//! - `versions(id)`, with `"versions": true`: what a film or episode can be
//!   played from, the best first. Those of one kind share a `group`, which
//!   the next episode goes by.
//! - `play(id, version)`: the address; `null` when that version is gone.
//!
//! It can only reach the sites it names and the addresses typed in.
//!
//! What either kind says in other languages is in `translations/en.json` and
//! so on: `%key%` stands for a text in `addon.json`, and `t(key)` in the
//! script.

mod media;
mod package;
mod reach;
#[cfg(feature = "add-ons")]
mod script;

pub use package::{
    Choice, Field, FieldKind, Kind, Manifest, Package, Text, Unfinished, folder, install, installed,
};
pub use reach::Site;

use crate::cache::CacheOptions;
use crate::config::{AddOnConfig, SourceKind};
use crate::error::{Error, Result};
use crate::http::{HttpClient, HttpOptions};
use crate::urlutil::last_segment;
use crate::{Sidecars, Source, location};
use fp_core::source::{ByteSource, Entry, EntryKind, SubtitleFile, Version, is_subtitle_name};
use fp_core::sync::lock;
use reach::{ForPlayer, ForScript, Reach};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use url::Url;

/// Whether this build runs add-ons.
pub const AVAILABLE: bool = cfg!(feature = "add-ons");

/// How long a script gets to answer.
const LIMIT: Duration = Duration::from_secs(40);
/// How long an address `play` gave is good without asking again.
const LINKS: Duration = Duration::from_secs(5 * 60);
/// What a script's `cache` holds, in bytes.
const CACHE: usize = 16 << 20;
/// The most a folder shows, and the longest text in it.
const MOST_ITEMS: usize = 5000;
const LONGEST: usize = 300;

/// Kinds of locations. A name ending in `-id` is known not to be a file's.
const FOLDER: &str = "add-on-folder";
const SEARCH: &str = "add-on-search";
const VIDEO: &str = "add-on-id";
/// Of an add-on browsed as a media server.
const CONTENT: &str = "add-on-item-id";
const PICTURE: &str = "add-on-picture";
const SUBTITLE: &str = "add-on-subtitle";

static LANGUAGE: RwLock<String> = RwLock::new(String::new());

/// The interface's language, for scripts that have more than one.
pub fn set_language(code: &str) {
    let mut language = LANGUAGE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    code.clone_into(&mut language);
}

fn language() -> String {
    LANGUAGE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// What a script's `cache` keeps, until the app closes.
#[derive(Default)]
struct Kept {
    values: HashMap<String, (Instant, String)>,
    size: usize,
}

/// An add-on as one source runs it.
struct Host {
    /// The source's name.
    name: String,
    package: Package,
    settings: Map<String, Value>,
    reach: Reach,
    script_client: HttpClient,
    /// For its videos, pictures and subtitles.
    client: HttpClient,
    kept: Mutex<Kept>,
}

impl Host {
    fn new(config: &AddOnConfig, package: Package) -> Host {
        let mut settings = package.manifest.settled(&config.settings);
        let mut typed = Vec::new();
        for f in &package.manifest.settings {
            let texts = f.texts(&settings);
            // Addresses reach the script whole, whatever was left out.
            let texts: Vec<String> = match f.kind {
                FieldKind::Address => texts
                    .into_iter()
                    .filter_map(reach::server)
                    .map(String::from)
                    .collect(),
                _ => texts.into_iter().map(str::to_string).collect(),
            };
            if f.kind == FieldKind::Address {
                typed.extend(texts.iter().cloned());
            }
            if f.many {
                settings.insert(f.id.clone(), json!(texts));
            } else if f.kind == FieldKind::Address {
                let one = texts.into_iter().next().unwrap_or_default();
                settings.insert(f.id.clone(), Value::String(one));
            }
        }
        let reach = Reach::new(&package.manifest.sites, typed.iter().map(String::as_str));
        let options = HttpOptions {
            hide_paths: true,
            ..HttpOptions::default()
        };
        let script = HttpOptions {
            connect_timeout: Duration::from_secs(10),
            max_retries: 0,
            reach_once: true,
            address_rule: Some(Arc::new(ForScript(reach.clone()))),
            ..options.clone()
        };
        let player = HttpOptions {
            address_rule: Some(Arc::new(ForPlayer(reach.clone()))),
            read_where_sent: true,
            cache: CacheOptions::for_downloads(config.parallel_downloads),
            ..options
        };
        Host {
            name: config.name.clone(),
            package,
            settings,
            reach,
            script_client: HttpClient::new(script, None).without_redirects(),
            client: HttpClient::new(player, None),
            kept: Mutex::default(),
        }
    }

    fn recall(&self, key: &str) -> Option<String> {
        let kept = lock(&self.kept);
        let (until, value) = kept.values.get(key)?;
        (*until > Instant::now()).then(|| value.clone())
    }

    fn keep(&self, key: String, value: String, seconds: f64) {
        let mut kept = lock(&self.kept);
        let size = |key: &str, value: &str| key.len() + value.len();
        if let Some((_, old)) = kept.values.remove(&key) {
            kept.size -= size(&key, &old);
        }
        let now = Instant::now();
        let until = Duration::try_from_secs_f64(seconds)
            .ok()
            .filter(|s| !s.is_zero())
            .and_then(|s| now.checked_add(s));
        let (Some(until), true) = (until, size(&key, &value) <= CACHE) else {
            return;
        };
        if kept.size + size(&key, &value) > CACHE {
            kept.values.retain(|_, (until, _)| *until > now);
            kept.size = kept.values.iter().map(|(k, (_, v))| size(k, v)).sum();
        }
        if kept.size + size(&key, &value) > CACHE {
            *kept = Kept::default();
        }
        kept.size += size(&key, &value);
        kept.values.insert(key, (until, value));
    }

    /// What the script's `t(key)` is, with its values still to be put in.
    #[cfg(feature = "add-ons")]
    fn text(&self, key: &str) -> Option<String> {
        self.package.text(&language(), key).map(str::to_string)
    }

    fn said(&self, message: impl AsRef<str>) -> Error {
        let message = one_line(&without_paths(message.as_ref()));
        Error::AddOn {
            name: self.name.clone(),
            message,
        }
    }

    /// What `function` of the script gives for `args`; `None` when it has no
    /// such function.
    fn call(self: &Arc<Self>, function: &str, args: Value) -> Result<Option<Value>> {
        #[cfg(feature = "add-ons")]
        {
            let globals = json!({
                "settings": self.settings,
                "app": { "format": package::FORMAT, "language": language() },
            });
            let started = Instant::now();
            let script = &self.package.script;
            let answer = script::call(self, script, &globals, function, &args, LIMIT);
            log::debug!(
                "add-on {}: {function} took {} ms",
                self.name,
                started.elapsed().as_millis()
            );
            match answer {
                Ok(None) => Ok(None),
                Ok(Some(json)) => serde_json::from_str(&json)
                    .map(Some)
                    .map_err(|e| self.said(e.to_string())),
                Err(script::Failure::Said(message)) => Err(self.said(message)),
                Err(e) => {
                    log::warn!("add-on {}: {function}: {e:?}", self.name);
                    Err(Error::AddOnSlow(self.name.clone()))
                }
            }
        }
        #[cfg(not(feature = "add-ons"))]
        {
            let _ = (function, args, LIMIT, language());
            Err(self.said("this version has no add-ons"))
        }
    }

    /// Like [`Host::call`], of a function the script must have.
    fn ask(self: &Arc<Self>, function: &str, args: Value) -> Result<Value> {
        self.call(function, args)?
            .ok_or_else(|| self.said(format!("source.js has no {function}")))
    }

    /// What `play` gives for `args`; `None` when it says it is gone.
    fn links(self: &Arc<Self>, args: &Value) -> Result<Option<Links>> {
        match self.ask("play", args.clone())? {
            Value::Null => Ok(None),
            answer => Links::read(&answer).map(Some).map_err(|e| self.said(e)),
        }
    }

    /// Opens a video's address, or a subtitle file's. A video counts its
    /// reads in `net` when given.
    fn open(
        &self,
        links: &Links,
        subtitle: Option<usize>,
        net: Option<Arc<fp_core::NetCounters>>,
    ) -> Result<Arc<dyn ByteSource>> {
        let client = self
            .client
            .clone()
            .with_headers_everywhere(links.headers.clone())
            .scoped_to(&links.url)
            .counting_in(net);
        match subtitle {
            None => client.open_video(&links.url),
            Some(i) => {
                let file = links.subtitles.get(i);
                let file = file.ok_or_else(|| Error::NotFound("subtitles".into()))?;
                Ok(Arc::new(client.open(&file.url)?))
            }
        }
    }
}

/// Whether `e` says an address no longer works, rather than that its server
/// can't be reached.
fn ran_out(e: &Error) -> bool {
    matches!(
        e,
        Error::Auth(_) | Error::NotFound(_) | Error::HttpStatus { .. }
    )
}

/// A video whose address can run out while it is open, as during a long
/// pause: the script is then asked for a new one.
struct Lasting {
    host: Arc<Host>,
    /// What `play` was asked for.
    args: Value,
    size: Option<u64>,
    /// What reads it, and since when.
    now: RwLock<(Instant, Arc<dyn ByteSource>)>,
    asking: Mutex<()>,
}

/// An address that ran out sooner than this isn't asked for again.
const LASTED: Duration = Duration::from_secs(20);

impl Lasting {
    fn around(host: Arc<Host>, args: Value, file: Arc<dyn ByteSource>) -> Arc<dyn ByteSource> {
        // A stream can't be taken up again where it was.
        if file.streamed() || file.pieces().is_some() || file.size().is_none() {
            return file;
        }
        Arc::new(Lasting {
            host,
            args,
            size: file.size(),
            now: RwLock::new((Instant::now(), file)),
            asking: Mutex::default(),
        })
    }

    fn now(&self) -> (Instant, Arc<dyn ByteSource>) {
        self.now
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The same video at a new address, for a reader `old` failed.
    fn again(&self, old: &Arc<dyn ByteSource>) -> Option<Arc<dyn ByteSource>> {
        let _one = lock(&self.asking);
        let (since, now) = self.now();
        if !Arc::ptr_eq(&now, old) {
            return Some(now);
        }
        if since.elapsed() < LASTED {
            return None;
        }
        let new = self.host.links(&self.args);
        // The player has the old one's counters, and the cache reads at
        // once over several connections only while they say it plays.
        let new = new.and_then(|links| {
            let links = links.ok_or(Error::AddOnGone)?;
            self.host.open(&links, None, old.net())
        });
        let mut current = self
            .now
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        current.0 = Instant::now();
        match new {
            Ok(new) if new.size() == self.size => {
                log::info!("add-on {}: its video has a new address", self.host.name);
                current.1 = new.clone();
                Some(new)
            }
            Ok(_) => {
                log::warn!("add-on {}: another video at its address", self.host.name);
                None
            }
            Err(e) => {
                log::warn!("add-on {}: no new address: {e}", self.host.name);
                None
            }
        }
    }
}

impl ByteSource for Lasting {
    fn size(&self) -> Option<u64> {
        self.size
    }

    fn modified(&self) -> Option<i64> {
        self.now().1.modified()
    }

    fn efficient_random_access(&self) -> bool {
        self.now().1.efficient_random_access()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let (_, file) = self.now();
        let e = match file.read_at(offset, buf) {
            Err(e) => e,
            read => return read,
        };
        let ran_out = e
            .get_ref()
            .and_then(|e| e.downcast_ref())
            .is_some_and(ran_out);
        match ran_out.then(|| self.again(&file)).flatten() {
            Some(new) => new.read_at(offset, buf),
            None => Err(e),
        }
    }

    fn describe(&self) -> String {
        self.now().1.describe()
    }

    fn remote(&self) -> bool {
        true
    }

    fn net(&self) -> Option<Arc<fp_core::NetCounters>> {
        self.now().1.net()
    }
}

/// What `play` gave.
#[derive(Debug, PartialEq)]
struct Links {
    url: String,
    headers: Vec<(String, String)>,
    title: Option<String>,
    picture: Option<String>,
    description: Option<String>,
    /// The name of the video's file, which can say its format.
    file: Option<String>,
    length: Option<f64>,
    size: Option<u64>,
    subtitles: Vec<Subtitle>,
    live: bool,
}

#[derive(Debug, PartialEq)]
struct Subtitle {
    url: String,
    name: String,
    language: Option<String>,
}

/// A web address, as a player may open it.
fn web(value: &Value) -> Option<String> {
    let url = Url::parse(value.as_str()?.trim()).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then(|| url.into())
}

impl Links {
    fn read(said: &Value) -> std::result::Result<Links, String> {
        let url = match said {
            Value::String(_) => said,
            said => &said["url"],
        };
        let url = web(url).ok_or("play gave no web address")?;
        // The player's own, for reading in parts.
        const OURS: [&str; 7] = [
            "host",
            "connection",
            "content-length",
            "transfer-encoding",
            "accept-encoding",
            "range",
            "if-range",
        ];
        let headers = said["headers"].as_object().into_iter().flatten();
        let headers = headers
            .filter(|(name, _)| !OURS.iter().any(|o| name.eq_ignore_ascii_case(o)))
            .filter_map(|(name, value)| Some((name.clone(), text(value)?)))
            .collect();
        let subtitles = said["subtitles"].as_array().into_iter().flatten();
        let subtitles = subtitles
            .filter_map(|s| {
                let url = web(&s["url"])?;
                Some(Subtitle {
                    name: line(&s["name"]).unwrap_or_default(),
                    language: line(&s["language"]),
                    url,
                })
            })
            .collect();
        let named =
            |url: &str| Some(last_segment(url)).filter(|name| fp_core::source::is_video_name(name));
        Ok(Links {
            headers,
            title: line(&said["title"]),
            picture: web(&said["picture"]),
            description: paragraphs(&said["description"]),
            file: line(&said["file"]).or_else(|| named(&url)),
            length: positive(&said["length"]),
            size: positive(&said["size"]).map(|s| s as u64),
            subtitles,
            live: said["live"] == true,
            url,
        })
    }
}

/// Text or a number, as text.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// [`text`] to show on one line; `None` when there is nothing in it.
fn line(value: &Value) -> Option<String> {
    text(value).map(|t| one_line(&t)).filter(|t| !t.is_empty())
}

/// Text of any reasonable length, in lines of [`one_line`].
fn paragraphs(value: &Value) -> Option<String> {
    let text = text(value)?;
    let lines = text.lines().take(50).map(|l| {
        let words = l.split_whitespace().collect::<Vec<_>>().join(" ");
        words.chars().take(2000).collect::<String>()
    });
    let text = lines.collect::<Vec<_>>().join("\n");
    Some(text.trim().to_string()).filter(|t| !t.is_empty())
}

fn one_line(text: &str) -> String {
    let words = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty());
    let mut line = String::new();
    for word in words {
        if !line.is_empty() {
            line.push(' ');
        }
        line.extend(word.chars().take(LONGEST));
        if line.len() >= LONGEST {
            break;
        }
    }
    match line.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

/// `said` with only the servers of the addresses in it, as the rest can hold
/// a person's key.
fn without_paths(said: &str) -> String {
    let mut out = String::new();
    let mut rest = said;
    while let Some(at) = rest.find("://") {
        let server = at + 3;
        let end = |from: usize, stop: fn(char) -> bool| {
            rest[from..].find(stop).map_or(rest.len(), |i| from + i)
        };
        let over = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')');
        let path = end(server, |c| {
            c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\'' | '<' | '>' | ')')
        });
        let host = rest[server..path].rsplit('@').next().unwrap_or_default();
        out.push_str(&rest[..server]);
        out.push_str(host);
        rest = &rest[end(path, over)..];
    }
    out + rest
}

fn number(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| n.try_into().ok())
}

fn positive(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite() && *n > 0.0)
}

/// Unix seconds from a number of them or an ISO date.
fn date(value: &Value) -> Option<i64> {
    match value {
        Value::String(date) => crate::timeutil::parse_iso8601(date),
        value => positive(value).map(|s| s as i64),
    }
}

/// A source an add-on gives.
pub struct AddOnSource {
    config: AddOnConfig,
    /// Where the add-ons are.
    folder: PathBuf,
    host: Mutex<Option<Arc<Host>>>,
    /// What `play` gave, by what it was asked for.
    links: Mutex<HashMap<String, (Instant, Arc<Links>)>>,
    media: media::Media,
    /// What the script said about each folder it listed.
    notices: Mutex<HashMap<Option<String>, String>>,
}

impl AddOnSource {
    /// Doesn't look for the add-on yet: without it the source stays, and says
    /// so when opened.
    pub fn new(config: &AddOnConfig) -> AddOnSource {
        AddOnSource::with_folder(config, &folder())
    }

    pub fn with_folder(config: &AddOnConfig, folder: &Path) -> AddOnSource {
        AddOnSource {
            config: config.clone(),
            folder: folder.to_path_buf(),
            host: Mutex::default(),
            links: Mutex::default(),
            media: Default::default(),
            notices: Mutex::default(),
        }
    }

    /// Asks the add-on whether it can work as it is set up.
    pub fn check(&self) -> Result<()> {
        let host = self.host()?;
        if host.call("check", json!([]))?.is_none() {
            match host.package.manifest.kind {
                Kind::Folders => host.ask("list", json!([null]))?,
                Kind::Media => host.ask("lists", json!([]))?,
            };
        }
        Ok(())
    }

    /// The add-on, read again when its file has changed.
    fn host(&self) -> Result<Arc<Host>> {
        let mut host = lock(&self.host);
        if let Some(h) = host.as_ref().filter(|h| h.package.is_current()) {
            return Ok(h.clone());
        }
        let (packages, mut errors) = installed(&self.folder);
        let found = packages
            .into_iter()
            .find(|p| p.manifest.id == self.config.add_on)
            .ok_or_else(|| match errors.pop() {
                Some(e) if errors.is_empty() => e,
                _ => Error::AddOnMissing(self.config.name.clone()),
            })?;
        log::info!(
            "add-on {}: {} {}",
            self.config.name,
            found.manifest.id,
            found.manifest.version
        );
        lock(&self.links).clear();
        self.media.forget();
        Ok(host
            .insert(Arc::new(Host::new(&self.config, found)))
            .clone())
    }

    /// What `play` gives for `args`, as it said within the last [`LINKS`]
    /// unless it is to be asked `again`; `None` when that is gone.
    fn links(&self, host: &Arc<Host>, args: &Value, again: bool) -> Result<Option<Arc<Links>>> {
        let key = args.to_string();
        if !again
            && let Some((at, links)) = lock(&self.links).get(&key)
            && at.elapsed() < LINKS
        {
            return Ok(Some(links.clone()));
        }
        let Some(links) = host.links(args)?.map(Arc::new) else {
            return Ok(None);
        };
        let mut kept = lock(&self.links);
        kept.retain(|_, (at, _)| at.elapsed() < LINKS);
        kept.insert(key, (Instant::now(), links.clone()));
        Ok(Some(links))
    }

    /// Opens the video `play` gives for `args`, or one of its subtitle files.
    /// When its address doesn't work the script is asked for it once more, as
    /// it may have run out, even one the script gave just now but had kept.
    fn open_linked(&self, args: Value, subtitle: Option<usize>) -> Result<Arc<dyn ByteSource>> {
        let host = self.host()?;
        let open = |again| {
            let links = self.links(&host, &args, again)?;
            host.open(&*links.ok_or(Error::AddOnGone)?, subtitle, None)
        };
        let file = match open(false) {
            Err(e) if ran_out(&e) => open(true)?,
            opened => opened?,
        };
        Ok(match subtitle {
            None => Lasting::around(host, args, file),
            Some(_) => file,
        })
    }

    /// What `play` is asked for to play the video at `own`, and which of its
    /// versions that is.
    fn to_ask(
        &self,
        host: &Arc<Host>,
        own: &location::Location,
        want: Option<&Version>,
    ) -> Result<(Value, Option<String>)> {
        match own.kind.as_str() {
            VIDEO => Ok((json!([own.key]), None)),
            CONTENT => self.to_play(host, &own.key, want),
            _ => Err(Error::invalid(&own.kind, "not a video")),
        }
    }

    fn at(&self, kind: &str, key: &str) -> String {
        location::encode(&self.config.id, kind, key)
    }

    fn own(&self, at: &str) -> Result<location::Location> {
        location::decode(at)
            .filter(|l| l.source_id == self.config.id)
            .ok_or_else(|| Error::invalid(at, "not this source's"))
    }

    fn picture(&self, value: &Value) -> Option<String> {
        web(value).map(|url| self.at(PICTURE, &url))
    }

    fn entry(&self, item: &Value) -> Option<Entry> {
        let key = text(&item["id"])?;
        let folder = item["folder"].as_bool().unwrap_or(false);
        let (kind, place) = match folder {
            true => (EntryKind::Directory, FOLDER),
            false => (EntryKind::Video, VIDEO),
        };
        let mut e = Entry::new(line(&item["title"])?, self.at(place, &key), kind);
        e.thumbnail_url = self.picture(&item["picture"]);
        e.modified = date(&item["date"]);
        e.description = line(&item["note"]);
        if !folder {
            e.size = positive(&item["size"]).map(|s| s as u64);
            e.duration = positive(&item["length"]);
            let file = line(&item["file"]);
            e.format = fp_core::format::detect_from_name(file.as_deref().unwrap_or(&e.name));
        }
        Some(e)
    }
}

impl Source for AddOnSource {
    fn id(&self) -> &str {
        &self.config.id
    }

    fn name(&self) -> &str {
        &self.config.name
    }

    fn kind(&self) -> SourceKind {
        SourceKind::AddOn
    }

    fn describe(&self) -> String {
        format!("add-on {}", self.config.add_on)
    }

    fn canonical_location(&self, location: &str) -> Option<String> {
        let own = self.own(location).ok()?;
        Some(self.at(&own.kind, &own.key))
    }

    fn list(&self, location: Option<&str>) -> Result<Vec<Entry>> {
        let own = location.map(|l| self.own(l)).transpose()?;
        let (function, key) = match &own {
            None => ("list", None),
            Some(l) if l.kind == FOLDER => ("list", Some(&l.key)),
            Some(l) if l.kind == SEARCH => ("search", Some(&l.key)),
            Some(l) => return Err(Error::invalid(&l.kind, "not a folder")),
        };
        let host = self.host()?;
        let answer = host.ask(function, json!([key]))?;
        let items = match &answer {
            Value::Array(items) => items,
            answer => answer["items"]
                .as_array()
                .ok_or_else(|| host.said(format!("{function} gave no list")))?,
        };
        let entries: Vec<Entry> = items
            .iter()
            .take(MOST_ITEMS)
            .filter_map(|i| self.entry(i))
            .collect();
        if entries.len() < items.len() {
            log::warn!(
                "add-on {}: {} of {} items had no id or title, or came after {MOST_ITEMS}",
                host.name,
                items.len() - entries.len(),
                items.len()
            );
        }
        let mut notices = lock(&self.notices);
        let folder = location.map(str::to_string);
        match line(&answer["notice"]) {
            Some(notice) => notices.insert(folder, without_paths(&notice)),
            None => notices.remove(&folder),
        };
        Ok(entries)
    }

    fn notice(&self, location: Option<&str>) -> Option<String> {
        lock(&self.notices)
            .get(&location.map(str::to_string))
            .cloned()
    }

    fn search_location(&self, text: &str) -> Option<String> {
        let host = lock(&self.host);
        let searches = host.as_ref()?.package.manifest.search;
        searches.then(|| self.at(SEARCH, text.trim()))
    }

    fn open(&self, location: &str) -> Result<Arc<dyn ByteSource>> {
        let own = self.own(location)?;
        match own.kind.as_str() {
            VIDEO | CONTENT => {
                let (args, _) = self.to_ask(&self.host()?, &own, None)?;
                self.open_linked(args, None)
            }
            SUBTITLE => {
                let (args, i, _name): (Value, usize, String) = serde_json::from_str(&own.key)?;
                self.open_linked(args, Some(i))
            }
            PICTURE => Ok(Arc::new(self.host()?.client.open(&own.key)?)),
            _ => Err(Error::invalid(&own.kind, "a folder can't be opened")),
        }
    }

    /// What the script sends may be a stream, or another encoding each time.
    fn open_to_recognize(&self, _: &Entry, _: Instant) -> Result<Option<Arc<dyn ByteSource>>> {
        Ok(None)
    }

    fn picture_request(&self, location: &str) -> Option<(HttpClient, String)> {
        let own = self.own(location).ok().filter(|l| l.kind == PICTURE)?;
        Some((self.host().ok()?.client.clone(), own.key))
    }

    /// Asks where the video is, which opening it then needs anyway.
    fn details(&self, entry: &Entry) -> Result<Entry> {
        let own = self.own(&entry.location)?;
        if !matches!(own.kind.as_str(), VIDEO | CONTENT) {
            return Ok(entry.clone());
        }
        let host = self.host()?;
        let (args, version) = self.to_ask(&host, &own, entry.version.as_ref())?;
        let links = self.links(&host, &args, false)?;
        let links = links.ok_or(Error::AddOnGone)?;
        self.plays_from(&own.key, version.as_ref());
        let mut e = entry.clone();
        e.version = version.map(Version::Again);
        e.location = self.at(&own.kind, &own.key);
        // Its page and lists have said it better.
        let named = own.kind == CONTENT && !e.name.is_empty();
        if let Some(title) = links.title.as_ref().filter(|_| !named) {
            e.name.clone_from(title);
        }
        let pictured = own.kind == CONTENT && e.thumbnail_url.is_some();
        if let Some(picture) = links.picture.as_ref().filter(|_| !pictured) {
            e.thumbnail_url = Some(self.at(PICTURE, picture));
        }
        if links.description.is_some() {
            e.description.clone_from(&links.description);
        }
        e.duration = links.length.or(e.duration);
        e.size = links.size.or(e.size);
        e.live = links.live;
        if let Some(file) = &links.file {
            e.format = fp_core::format::detect_from_name(file).or(e.format);
        }
        e.subtitles = links
            .subtitles
            .iter()
            .enumerate()
            .map(|(i, s)| {
                // The name in the location says the file's type.
                let served = Some(last_segment(&s.url)).filter(|n| is_subtitle_name(n));
                let file = served.unwrap_or_else(|| "subtitles".into());
                let key = json!([args, i, file]).to_string();
                SubtitleFile {
                    name: s.name.clone(),
                    location: self.at(SUBTITLE, &key),
                    language: s.language.clone(),
                    language_name: None,
                    flags: Default::default(),
                }
            })
            .collect();
        Ok(e)
    }

    fn sidecars(&self, video: &Entry) -> Result<Sidecars> {
        Ok(Sidecars::from_entry(video))
    }

    fn as_catalog(&self) -> Option<&dyn crate::Catalog> {
        self.is_media().then_some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_keeps_only_the_servers_of_its_addresses() {
        for (said, shown) in [
            ("no answer", "no answer"),
            (
                "https://a.org/key/x.json?token=1 failed (see http://bob:pw@b.org:80/c)",
                "https://a.org failed (see http://b.org:80)",
            ),
            (
                "\"https://a.org/key\" and https://b.org",
                "\"https://a.org\" and https://b.org",
            ),
        ] {
            assert_eq!(without_paths(said), shown);
        }
    }

    /// A video that reads until it is `over`.
    struct Until {
        over: std::sync::atomic::AtomicBool,
        size: u64,
        net: Arc<fp_core::NetCounters>,
    }

    impl ByteSource for Until {
        fn size(&self) -> Option<u64> {
            Some(self.size)
        }
        fn read_at(&self, _: u64, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.over.load(std::sync::atomic::Ordering::SeqCst) {
                true => Err(Error::Auth("https://a.org".into()).into()),
                false => Ok(buf.len()),
            }
        }
        fn describe(&self) -> String {
            String::new()
        }
        fn net(&self) -> Option<Arc<fp_core::NetCounters>> {
            Some(self.net.clone())
        }
    }

    #[test]
    fn a_video_goes_on_at_a_new_address_only_when_it_is_the_same() {
        let server = crate::test_server::TestServer::start(|r| {
            crate::test_server::serve_bytes(r, &[7; 9000], true)
        });
        let config = AddOnConfig {
            id: "a".into(),
            name: "A".into(),
            add_on: "a".into(),
            settings: Map::new(),
            play_first: None,
            parallel_downloads: false,
        };
        let folder = tempfile::tempdir().unwrap();
        let site = server.url("").replace("http://", "").replace('/', "");
        let manifest = json!({"format": 1, "id": "own", "name": "A", "sites": [site]});
        std::fs::write(folder.path().join("addon.json"), manifest.to_string()).unwrap();
        let script = format!("const play = () => '{}';", server.url("/v.mp4"));
        std::fs::write(folder.path().join("source.js"), script).unwrap();
        let host = Arc::new(Host::new(&config, Package::read(folder.path()).unwrap()));
        let long_ago = Instant::now().checked_sub(LASTED).unwrap();
        for (size, since, goes_on) in [
            (9000, long_ago, true),
            (9001, long_ago, false),
            (9000, Instant::now(), false),
        ] {
            let net = Arc::new(fp_core::NetCounters::default());
            net.set_playing();
            let old = Arc::new(Until {
                over: false.into(),
                size,
                net: net.clone(),
            });
            let video = Lasting {
                host: host.clone(),
                args: json!(["v"]),
                size: Some(size),
                now: RwLock::new((since, old.clone())),
                asking: Mutex::default(),
            };
            let mut buf = [0; 4];
            assert_eq!(video.read_at(0, &mut buf).unwrap(), 4);
            old.over.store(true, std::sync::atomic::Ordering::SeqCst);
            assert_eq!(video.read_at(8, &mut buf).is_ok(), goes_on, "{size}");
            assert_eq!(buf == [7; 4], goes_on);
            // Those the player has.
            assert!(Arc::ptr_eq(&video.net().unwrap(), &net), "{size}");
        }
        // Not for the last one, whose address had only just been given.
        assert_eq!(server.requests().len(), 2);
    }

    #[test]
    fn text_is_shown_on_one_line() {
        assert_eq!(
            one_line("  A film\n\t in\r\nlines \u{7} "),
            "A film in lines"
        );
        let long = one_line(&"é".repeat(5000));
        assert_eq!(long.chars().count(), LONGEST);
        let long = one_line(&"word ".repeat(5000));
        assert!(long.chars().count() <= LONGEST + 5, "{}", long.len());
    }

    #[test]
    fn play_gives_an_address_or_more() {
        let read = |said| Links::read(&said);
        assert_eq!(
            read(json!("https://a.org/v")).unwrap().url,
            "https://a.org/v"
        );
        let links = read(json!({
            "url": "https://a.org/Film_180_sbs.mp4",
            "headers": {"Referer": "https://a.org/", "Range": "bytes=0-1", "X": 1},
            "length": "long",
            "subtitles": [{"url": "https://a.org/en.srt", "language": "en"}, {"url": "nope"}, 3],
            "live": "yes",
        }))
        .unwrap();
        assert_eq!(links.headers.len(), 2);
        assert_eq!(links.file.as_deref(), Some("Film_180_sbs.mp4"));
        assert_eq!((links.length, links.subtitles.len()), (None, 1));
        assert!(!links.live);
        let channel = json!({"url": "https://a.org/channel/1.m3u8", "live": true});
        assert!(read(channel).unwrap().live);
        for bad in [
            json!(null),
            json!({}),
            json!("file:///etc/passwd"),
            json!({"url": 3}),
        ] {
            assert!(read(bad).is_err());
        }
    }
}
