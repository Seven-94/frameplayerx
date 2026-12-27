//! VR scenes published as JSON through the DeoVR feed or the HereSphere
//! API, by any server that offers either.
//!
//! Both map to the same shape: the root lists scene groups as folders, a
//! group lists its scenes as videos, and [`Source::details`] fetches one
//! scene's full description (declared projection and stereo layout,
//! scripts, subtitles, markers). [`Source::open`] resolves a scene to its
//! best media URL (the tallest encoding not above
//! [`FeedConfig::max_height`]) and reads it over HTTP.
//!
//! Parsing is tolerant: numbers may arrive as strings, unknown fields are
//! ignored and missing ones fall back to sensible defaults.
//!
//! Source-owned locations retain published scene IDs. Scene and asset URLs
//! otherwise remain unchanged: their addresses need not follow the feed's
//! endpoint, even when they share an origin.

mod deovr;
mod heresphere;
mod scene;

pub use scene::{FeedLibrary, FeedScene, MediaSource, PreviewClip, SceneGroup, SceneInfo};

use crate::config::{Credentials, FeedConfig, SourceKind};
use crate::error::{Error, Result};
use crate::http::{HttpClient, HttpOptions, HttpReply};
use crate::httpdir::clean_url_and_credentials;
use crate::json::{array, get, num, text, uint};
use crate::sidecar::Sidecars;
use crate::urlutil::last_segment;
use crate::urlutil::{
    encode_form_value, encode_segment, is_http_url, percent_decode, redact, resolve, same_origin,
};
use crate::watch::{WatchEvent, WatchKind, WatchSession};
use crate::{Source, dir_entry};
use fp_core::format::{StereoLayout, detect_from_name};
use fp_core::source::{
    ByteSource, Entry, EntryKind, SubtitleFile, is_script_name, is_subtitle_name, is_video_name,
};
use fp_core::sync::lock;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Largest JSON document accepted from a feed.
const JSON_LIMIT: u64 = 64 << 20;

/// How long scene addresses read from the feed are used before asking it
/// again. They may be signed, so not for long, but opening a scene looks its
/// address up several times, and filling in a group's details once a scene.
const LINKS_FRESH: Duration = Duration::from_secs(60);

/// Parallel requests when a HereSphere group is listed.
const DETAIL_WORKERS: usize = 6;

// ---- fields both formats use ----

fn url_field(v: &Value, key: &str, base: &str) -> Option<String> {
    text(v, key).and_then(|u| resolve(base, &u).ok())
}

/// A date given as Unix seconds (or milliseconds) or as an ISO 8601 string.
fn date_field(v: &Value, key: &str) -> Option<i64> {
    match get(v, key)? {
        Value::Number(n) => n
            .as_f64()
            .filter(|t| *t > 0.0)
            .map(|t| if t > 1e11 { t / 1000.0 } else { t } as i64),
        Value::String(s) => crate::timeutil::parse_iso8601(s),
        _ => None,
    }
}

/// A rating out of 5.
fn rating_field(v: &Value, key: &str) -> Option<f32> {
    num(v, key)
        .filter(|r| *r > 0.0 && *r <= 5.0)
        .map(|r| r as f32)
}

/// Names from `[{"name": ...}]` (or plain strings).
fn names(v: &Value, key: &str) -> Vec<String> {
    array(v, key)
        .iter()
        .filter_map(|x| text(x, "name").or_else(|| x.as_str().map(|s| s.trim().to_string())))
        .filter(|s| !s.is_empty())
        .collect()
}

/// Subtitles from `[{"url": ..., "name": ..., "language": ...}]`.
fn subtitle_files(v: &Value, base: &str) -> Vec<SubtitleFile> {
    array(v, "subtitles")
        .iter()
        .filter_map(|s| {
            let mut file = crate::sidecar::subtitle_file(&url_field(s, "url", base)?, "");
            if let Some(name) = text(s, "name").filter(|n| !n.is_empty()) {
                file.name = name;
            }
            file.language = text(s, "language").filter(|l| !l.is_empty());
            Some(file)
        })
        .collect()
}

fn media_source(v: &Value, label: &str, base: &str) -> Option<MediaSource> {
    let url = url_field(v, "url", base)?;
    let height = uint(v, "height").or_else(|| uint(v, "resolution"));
    Some(MediaSource {
        url,
        height,
        width: uint(v, "width"),
        label: label.to_string(),
        size: num(v, "size").filter(|s| *s > 0.0).map(|s| s as u64),
    })
}

fn stereo_from(mode: &str) -> Option<StereoLayout> {
    Some(match mode.trim().to_ascii_lowercase().as_str() {
        "sbs" | "lr" | "sidebyside" | "fsbs" => StereoLayout::SideBySide,
        "hsbs" | "half_sbs" | "half-sbs" | "halfsbs" => StereoLayout::HalfSideBySide,
        "tb" | "ou" | "topbottom" | "fou" | "ftb" => StereoLayout::TopBottom,
        "hou" | "htb" | "half_tb" | "half-tb" | "half_ou" | "half-ou" | "halfou" | "halftb" => {
            StereoLayout::HalfTopBottom
        }
        "off" | "mono" | "none" | "" => StereoLayout::Mono,
        _ => return None,
    })
}

/// Location of a group folder.
fn group_location(feed_url: &str, name: &str) -> String {
    format!("{feed_url}#group={}", encode_segment(name))
}

/// Splits a group location into feed URL and group name.
fn split_group(location: &str) -> Option<(&str, String)> {
    let (feed, name) = location.split_once("#group=")?;
    Some((feed, percent_decode(name)))
}

/// True when a URL obviously points at a file rather than a scene document.
fn is_direct_file(url: &str) -> bool {
    let name = last_segment(url);
    is_video_name(&name) || is_script_name(&name) || is_subtitle_name(&name)
}

/// True when a response looks like JSON rather than media.
fn is_json_reply(r: &HttpReply) -> bool {
    match r.header("content-type") {
        None => true,
        Some(ct) => {
            let ct = ct.to_ascii_lowercase();
            ct.contains("json") || ct.starts_with("text/") || ct.contains("javascript")
        }
    }
}

/// What scene feeds offer beyond browsing folders.
pub trait SceneFeed: Send + Sync {
    /// Every group and scene of the feed, quickly: a HereSphere listing has
    /// only scene addresses ([`FeedScene::bare`]) until [`SceneFeed::scan`]
    /// or [`SceneFeed::scene`] fills them in.
    fn library(&self) -> Result<FeedLibrary>;

    /// One scene's details; `with_media` also asks for its media sources,
    /// which is slower on some servers.
    fn scene(&self, url: &str, with_media: bool) -> Result<SceneInfo>;

    /// The short clip the server keeps of a scene, `None` when it keeps none.
    fn preview_clip(&self, url: &str) -> Result<Option<PreviewClip>>;

    /// Titles, dates and tags of every scene at once, from servers that
    /// answer a scan (`<url>/scan`); `None` from those that don't.
    /// Slower than the library: seconds, and megabytes, for a large one.
    /// See [`FeedLibrary::merge_scan`].
    fn scan(&self) -> Option<Vec<FeedScene>>;

    /// Marks or unmarks a scene as a favourite on the server, for scenes
    /// whose details say it takes that ([`SceneInfo::write_favorite`]).
    fn set_favorite(&self, url: &str, favorite: bool) -> Result<()>;

    /// Whether some of its scenes can take a rating.
    fn takes_ratings(&self) -> bool {
        false
    }

    /// Gives a scene 1 to 5 stars on the server, or none (0), for scenes
    /// whose details say it takes that ([`SceneInfo::write_rating`]).
    fn set_rating(&self, url: &str, rating: u8) -> Result<()>;

    /// Plays the scene from the file `version` names
    /// ([`MediaSource::version_id`]) wherever it is opened, until the app
    /// closes; `None` plays the tallest that fits the maximum height.
    fn set_version(&self, url: &str, version: Option<&str>);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Protocol {
    /// The DeoVR feed's JSON. With credentials, documents are fetched with
    /// a `POST` of the form fields `login` and `password` (the DeoVR app's
    /// login); otherwise with `GET`.
    DeoVr,
    /// The HereSphere JSON API. Every request is a `POST` with a JSON body,
    /// carrying `username` and `password` when credentials are configured,
    /// and the `auth-token` header from a server that gives one at
    /// `<api>/auth`.
    HereSphere,
}

impl Protocol {
    fn label(self) -> &'static str {
        match self {
            Protocol::DeoVr => "DeoVR feed",
            Protocol::HereSphere => "HereSphere API",
        }
    }
}

/// A DeoVR feed or HereSphere API.
pub struct FeedSource {
    protocol: Protocol,
    id: String,
    name: String,
    url: String,
    creds: Option<Credentials>,
    client: HttpClient,
    max_height: Option<u32>,
    /// Each scene's event server, as its details named it.
    event_servers: Mutex<HashMap<String, String>>,
    scene_links: Mutex<SceneLinks>,
    /// Held while asking the feed for a scene's address, so workers filling
    /// in details don't all download it at once.
    resolving: Mutex<()>,
    /// What a HereSphere server gave for the login, held while signing in so
    /// that workers filling in details sign in once.
    token: Mutex<Token>,
    /// The file chosen for each scene, by its location.
    versions: Mutex<HashMap<String, String>>,
}

/// What a HereSphere server answered to the login posted to `<api>/auth`.
#[derive(Clone, Debug, Default, PartialEq)]
enum Token {
    /// Not asked yet, or the token it gave was refused.
    #[default]
    Unknown,
    /// Sent as `auth-token` with every request to the server.
    Given(String),
    /// No token: the login goes only in each request's body.
    NoneGiven,
    /// It refused the login (`"access": -1`), which isn't tried again until
    /// the source is opened.
    Refused,
}

#[derive(Default)]
struct SceneLinks {
    /// When these were read from the feed.
    read: Option<Instant>,
    by_url: HashMap<String, String>,
    by_reference: HashMap<String, String>,
    entries: HashMap<String, Entry>,
}

impl std::fmt::Debug for FeedSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FeedSource")
            .field("protocol", &self.protocol)
            .field("id", &self.id)
            .field("url", &redact(&self.url))
            .field("credentials", &self.creds)
            .field("max_height", &self.max_height)
            .finish_non_exhaustive()
    }
}

impl FeedSource {
    /// A DeoVR JSON feed.
    pub fn deovr(config: &FeedConfig) -> Result<FeedSource> {
        FeedSource::new(config, Protocol::DeoVr)
    }

    /// A HereSphere JSON API.
    pub fn heresphere(config: &FeedConfig) -> Result<FeedSource> {
        FeedSource::new(config, Protocol::HereSphere)
    }

    fn new(config: &FeedConfig, protocol: Protocol) -> Result<FeedSource> {
        if !is_http_url(&config.url) {
            return Err(Error::invalid(
                &config.url,
                "expected an http:// or https:// feed URL",
            ));
        }
        let (url, creds) = clean_url_and_credentials(&config.url, config.credentials.as_ref())?;
        let opts = HttpOptions {
            insecure_tls: config.insecure_tls,
            cache: crate::cache::CacheOptions::for_downloads(config.parallel_downloads),
            ..HttpOptions::default()
        };
        Ok(FeedSource {
            protocol,
            id: config.id.clone(),
            name: config.name.clone(),
            client: HttpClient::new(opts, creds.as_ref()).scoped_to(&url),
            url,
            creds,
            max_height: config.max_height,
            event_servers: Mutex::new(HashMap::new()),
            scene_links: Mutex::new(SceneLinks::default()),
            resolving: Mutex::new(()),
            token: Mutex::new(Token::Unknown),
            versions: Mutex::new(HashMap::new()),
        })
    }

    fn location_kind(&self) -> &'static str {
        match self.protocol {
            Protocol::DeoVr => "deovr",
            Protocol::HereSphere => "heresphere",
        }
    }

    fn resolved_location(&self, location: &str) -> Result<String> {
        if !crate::is_source_location(location) {
            return Ok(location.into());
        }
        let reference = crate::location::decode(location)
            .filter(|reference| reference.source_id == self.id)
            .ok_or_else(|| Error::invalid(location, "not a location of this scene source"))?;
        if reference.kind == format!("{}-id", self.location_kind()) {
            // Resolve the published ID afresh: the media/API URL may be signed
            // or have changed since the listing was saved.
            let fresh = || {
                let links = lock(&self.scene_links);
                links
                    .read
                    .filter(|read| read.elapsed() < LINKS_FRESH)
                    .and_then(|_| links.by_reference.get(location).cloned())
            };
            if let Some(address) = fresh() {
                return Ok(address);
            }
            let _asking = lock(&self.resolving);
            if let Some(address) = fresh() {
                return Ok(address);
            }
            self.groups(&self.url)?;
            return lock(&self.scene_links)
                .by_reference
                .get(location)
                .cloned()
                .ok_or_else(|| Error::NotFound("scene is no longer in the feed".into()));
        }
        if reference.kind == format!("{}-group", self.location_kind()) {
            return Ok(group_location(&self.url, &reference.key));
        }
        Err(Error::invalid(
            location,
            "not a location of this scene source",
        ))
    }

    /// The file chosen for the scene at `location`, however it is named.
    fn chosen_version(&self, location: &str) -> Option<String> {
        let key = self.canonical_location(location);
        lock(&self.versions)
            .get(key.as_deref().unwrap_or(location))
            .cloned()
    }

    fn stable_entry(&self, entry: &mut Entry) {
        if let Some(stable) = self.canonical_location(&entry.location) {
            entry.location = stable;
        }
    }

    fn listed_entry(&self, location: &str) -> Option<Entry> {
        let links = lock(&self.scene_links);
        let key = links.by_url.get(location).map_or(location, String::as_str);
        links.entries.get(key).cloned()
    }

    /// Fetches a document; `Ok(None)` when the server answered with
    /// something that is not JSON (a media stream), without downloading it.
    /// `with_media` asks a HereSphere video document for its media sources.
    fn fetch(&self, url: &str, with_media: Option<bool>) -> Result<Option<Value>> {
        match self.protocol {
            Protocol::DeoVr => match self.creds_for(url) {
                Some(c) => {
                    let form = format!(
                        "login={}&password={}",
                        encode_form_value(&c.username),
                        encode_form_value(&c.password)
                    );
                    self.json(
                        "POST",
                        url,
                        Some("application/x-www-form-urlencoded"),
                        Some(form.as_bytes()),
                        &[],
                    )
                }
                None => self.json("GET", url, None, None, &[]),
            },
            Protocol::HereSphere => {
                let mut body = self.heresphere_body(url);
                if let Some(m) = with_media {
                    body.insert("needsMediaSource".into(), Value::Bool(m));
                }
                let bytes = serde_json::to_vec(&Value::Object(body))?;
                self.heresphere_post(url, &bytes)
            }
        }
    }

    /// `body` posted to a HereSphere `url`, with the server's token.
    fn heresphere_post(&self, url: &str, body: &[u8]) -> Result<Option<Value>> {
        self.with_token(
            url,
            |token| self.json("POST", url, Some("application/json"), Some(body), token),
            |answer| answer.as_ref().is_some_and(no_access),
        )
    }

    /// What `send` gets from `url`, sending the server's token when it gave
    /// one. A token it refuses (HTTP 401 or 403, or an answer `refused`
    /// says is one) is replaced by signing in again, once.
    fn with_token<T>(
        &self,
        url: &str,
        send: impl Fn(&[(&str, &str)]) -> Result<T>,
        refused: impl Fn(&T) -> bool,
    ) -> Result<T> {
        let Some(token) = self.token_for(url)? else {
            return send(&[]);
        };
        let answer = send(&[("auth-token", token.as_str())]);
        let expired = match &answer {
            Ok(a) => refused(a),
            Err(e) => matches!(e, Error::Auth(_)),
        };
        if !expired {
            return answer;
        }
        log::info!("{}: the server refused its sign-in token", self.name);
        {
            let mut held = lock(&self.token);
            if *held == Token::Given(token) {
                *held = Token::Unknown;
            }
        }
        match self.token_for(url)? {
            Some(token) => send(&[("auth-token", token.as_str())]),
            None => send(&[]),
        }
    }

    /// The token for a request to `url`, signing in the first time as
    /// HereSphere does: the login posted to `<api>/auth`. `None` without a
    /// login, for another server, or from a server that gives none.
    fn token_for(&self, url: &str) -> Result<Option<String>> {
        if self.protocol != Protocol::HereSphere {
            return Ok(None);
        }
        let Some(c) = self.creds_for(url) else {
            return Ok(None);
        };
        let mut held = lock(&self.token);
        match &*held {
            Token::Given(token) => return Ok(Some(token.clone())),
            Token::NoneGiven => return Ok(None),
            Token::Refused => return Err(Error::Auth(redact(&self.url))),
            Token::Unknown => {}
        }
        let auth = heresphere::auth_url(&self.url);
        let login = serde_json::to_vec(&serde_json::json!({
            "username": c.username,
            "password": c.password,
        }))?;
        let answer = match self.json("POST", &auth, Some("application/json"), Some(&login), &[]) {
            Ok(answer) => answer,
            // A refused login, or a server out of reach or failing: asked
            // again next time.
            Err(
                e @ (Error::Auth(_) | Error::SignInRefused(_) | Error::Http { .. } | Error::Io(_)),
            ) => {
                return Err(e);
            }
            Err(e @ Error::HttpStatus { status: 500.., .. }) => return Err(e),
            // No such address, or one the server takes for something else,
            // such as a scene's ID.
            Err(e) => {
                log::debug!("{}: no sign-in token at {}: {e}", self.name, redact(&auth));
                None
            }
        };
        if answer.as_ref().is_some_and(no_access) {
            *held = Token::Refused;
            return Err(Error::Auth(redact(&self.url)));
        }
        let token = answer
            .as_ref()
            .and_then(|v| text(v, "auth-token"))
            .filter(|t| !t.is_empty());
        log::info!(
            "{}: {}",
            self.name,
            if token.is_some() {
                "signed in with a token"
            } else {
                "no sign-in token, so the login goes with each request"
            }
        );
        *held = token.clone().map_or(Token::NoneGiven, Token::Given);
        Ok(token)
    }

    /// The login, for the feed's own server only: a document it links to
    /// on another host gets none.
    fn creds_for(&self, url: &str) -> Option<&Credentials> {
        self.creds.as_ref().filter(|_| same_origin(url, &self.url))
    }

    /// A HereSphere request's body for `url`: the user's name and password,
    /// when configured and `url` is on the feed's server.
    fn heresphere_body(&self, url: &str) -> serde_json::Map<String, Value> {
        let mut body = serde_json::Map::new();
        if let Some(c) = self.creds_for(url) {
            body.insert("username".into(), Value::String(c.username.clone()));
            body.insert("password".into(), Value::String(c.password.clone()));
        }
        body
    }

    fn fetch_required(&self, url: &str, with_media: Option<bool>) -> Result<Value> {
        self.fetch(url, with_media)?.ok_or_else(|| {
            Error::parse(
                self.protocol.label(),
                format!("{} is not JSON", redact(url)),
            )
        })
    }

    fn json(
        &self,
        method: &str,
        url: &str,
        content_type: Option<&str>,
        body: Option<&[u8]>,
        extra: &[(&str, &str)],
    ) -> Result<Option<Value>> {
        let mut headers = vec![("Accept", "application/json")];
        if let Some(ct) = content_type {
            headers.push(("Content-Type", ct));
        }
        headers.extend_from_slice(extra);
        let (reply, read) =
            self.client
                .request_if(method, url, &headers, body, JSON_LIMIT, is_json_reply)?;
        let reply = reply.error_for_status(url)?;
        if !read {
            return Ok(None);
        }
        serde_json::from_slice(&reply.body)
            .map(Some)
            .map_err(|e| Error::parse(format!("JSON from {}", redact(url)), e))
    }

    fn groups(&self, feed_url: &str) -> Result<Vec<SceneGroup>> {
        let v = self.fetch_required(feed_url, None)?;
        let mut groups = match self.protocol {
            Protocol::DeoVr => deovr::parse_deovr_root(&v, feed_url),
            Protocol::HereSphere => heresphere::parse_heresphere_library(&v, feed_url)?,
        };
        let mut published = HashMap::<String, Option<String>>::new();
        if self.protocol == Protocol::DeoVr {
            for scene in array(&v, "scenes")
                .iter()
                .flat_map(|group| array(group, "list"))
            {
                let id = scene.get("id").and_then(|id| {
                    id.as_str()
                        .map(str::to_string)
                        .or_else(|| id.as_u64().map(|id| id.to_string()))
                });
                let address = url_field(scene, "video_url", feed_url)
                    .or_else(|| url_field(scene, "videoUrl", feed_url));
                if let Some((id, address)) = id.filter(|id| !id.is_empty()).zip(address) {
                    published
                        .entry(id)
                        .and_modify(|old| {
                            if old.as_ref() != Some(&address) {
                                *old = None;
                            }
                        })
                        .or_insert(Some(address));
                }
            }
        }
        let ids: HashMap<_, _> = published
            .into_iter()
            .filter_map(|(id, address)| address.map(|address| (address, id)))
            .collect();
        let mut links = SceneLinks {
            read: Some(Instant::now()),
            ..SceneLinks::default()
        };
        for group in &mut groups {
            for entry in &mut group.scenes {
                let address = entry.location.clone();
                let stable = ids.get(&address).map(|id| {
                    crate::location::encode(&self.id, &format!("{}-id", self.location_kind()), id)
                });
                if let Some(stable) = stable {
                    links.by_url.insert(address.clone(), stable.clone());
                    links.by_reference.insert(stable.clone(), address);
                    entry.location = stable;
                }
                links.entries.insert(entry.location.clone(), entry.clone());
            }
        }
        *lock(&self.scene_links) = links;
        Ok(groups)
    }

    fn parse_scene(&self, v: &Value, base: &str) -> SceneInfo {
        match self.protocol {
            Protocol::DeoVr => deovr::parse_deovr_scene(v, base),
            Protocol::HereSphere => heresphere::parse_heresphere_video(v, base),
        }
    }

    fn group_entries(&self, groups: &[SceneGroup]) -> Vec<Entry> {
        groups
            .iter()
            .map(|g| {
                let mut e = dir_entry(
                    g.name.clone(),
                    crate::location::encode(
                        &self.id,
                        &format!("{}-group", self.location_kind()),
                        &g.name,
                    ),
                    None,
                );
                e.thumbnail_url = g.scenes.iter().find_map(|s| s.thumbnail_url.clone());
                e
            })
            .collect()
    }

    /// Fills in titles and details for scenes listed by address only (a
    /// HereSphere group), several requests at a time. Scenes whose details
    /// fail keep their address-derived name.
    fn fill(&self, mut scenes: Vec<Entry>) -> Vec<Entry> {
        let next = AtomicUsize::new(0);
        let details: Vec<(usize, SceneInfo)> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..DETAIL_WORKERS.min(scenes.len()))
                .map(|_| {
                    scope.spawn(|| {
                        let mut out = Vec::new();
                        loop {
                            let i = next.fetch_add(1, Ordering::Relaxed);
                            let Some(e) = scenes.get(i) else { break };
                            match self.scene(&e.location, false) {
                                Ok(info) => out.push((i, info)),
                                Err(err) => log::debug!(
                                    "scene details for {} failed: {err}",
                                    redact(&e.location)
                                ),
                            }
                        }
                        out
                    })
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|w| w.join().unwrap_or_default())
                .collect()
        });
        for (i, info) in details {
            info.apply_to(&mut scenes[i]);
        }
        scenes
    }
}

impl SceneFeed for FeedSource {
    fn library(&self) -> Result<FeedLibrary> {
        let mut lib = FeedLibrary::from_groups(self.groups(&self.url)?);
        // A DeoVR root carries titles, lengths and posters; a HereSphere
        // library only scene addresses.
        if self.protocol == Protocol::HereSphere {
            for s in &mut lib.scenes {
                s.bare = true;
            }
        }
        Ok(lib)
    }

    fn scene(&self, url: &str, with_media: bool) -> Result<SceneInfo> {
        let resolved = self.resolved_location(url)?;
        let document = if is_direct_file(&resolved) {
            None
        } else {
            self.fetch(&resolved, Some(with_media))?
        };
        let info = match document {
            Some(v) => {
                let mut info = self.parse_scene(&v, &resolved);
                if self.protocol == Protocol::DeoVr
                    && (info.trickplay_url.is_none() || info.preview_url.is_none())
                    && let Some(listed) = self.listed_entry(url)
                {
                    info.trickplay_url = info.trickplay_url.or(listed.trickplay_url);
                    info.preview_url = info.preview_url.or(listed.preview_url);
                }
                info
            }
            None => {
                let entry = self.listed_entry(url);
                SceneInfo {
                    title: entry
                        .as_ref()
                        .map(|entry| entry.name.clone())
                        .unwrap_or_default(),
                    duration: entry.as_ref().and_then(|entry| entry.duration),
                    thumbnail_url: entry.as_ref().and_then(|entry| entry.thumbnail_url.clone()),
                    trickplay_url: entry.as_ref().and_then(|entry| entry.trickplay_url.clone()),
                    preview_url: entry.and_then(|entry| entry.preview_url),
                    sources: vec![MediaSource {
                        url: resolved.clone(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }
            }
        };
        if let Some(events) = &info.event_server {
            lock(&self.event_servers).insert(url.to_string(), events.clone());
        }
        let mut info = info;
        info.version = self
            .chosen_version(url)
            .filter(|id| info.files().iter().any(|f| f.version_id() == id));
        Ok(info)
    }

    fn preview_clip(&self, url: &str) -> Result<Option<PreviewClip>> {
        // Its address is read anew each time, as it may expire.
        let info = self.scene(url, false)?;
        let Some(clip) = info.preview_url else {
            return Ok(None);
        };
        Ok(Some(PreviewClip {
            name: last_segment(&clip),
            media: Arc::new(self.client.open(&clip)?),
            format: info.format.or_else(|| detect_from_name(&info.title)),
        }))
    }

    fn set_favorite(&self, url: &str, favorite: bool) -> Result<()> {
        self.change(url, "isFavorite", favorite.into())
    }

    fn takes_ratings(&self) -> bool {
        self.protocol == Protocol::HereSphere
    }

    fn set_rating(&self, url: &str, rating: u8) -> Result<()> {
        self.change(url, "rating", f64::from(rating).into())
    }

    fn set_version(&self, url: &str, version: Option<&str>) {
        let key = self
            .canonical_location(url)
            .unwrap_or_else(|| url.to_string());
        let mut versions = lock(&self.versions);
        match version {
            Some(id) => versions.insert(key, id.to_string()),
            None => versions.remove(&key),
        };
    }

    fn scan(&self) -> Option<Vec<FeedScene>> {
        if self.protocol != Protocol::HereSphere {
            return None;
        }
        match self.fetch(&heresphere::scan_url(&self.url), None) {
            Ok(Some(v)) => Some(heresphere::parse_heresphere_scan(&v, &self.url)),
            Ok(None) => None,
            Err(e) => {
                log::debug!("no HereSphere scan at {}: {e}", redact(&self.url));
                None
            }
        }
    }
}

impl FeedSource {
    /// Changes `field` of a scene on the server: HereSphere posts it to the
    /// video's own URL, as when it is changed in the player.
    fn change(&self, url: &str, field: &str, value: Value) -> Result<()> {
        let resolved = self.resolved_location(url)?;
        let url = resolved.as_str();
        if self.protocol != Protocol::HereSphere {
            return Err(Error::Unsupported("a DeoVR feed takes no changes".into()));
        }
        let mut body = self.heresphere_body(url);
        body.insert(field.into(), value);
        body.insert("needsMediaSource".into(), Value::Bool(false));
        let bytes = serde_json::to_vec(&Value::Object(body))?;
        self.heresphere_post(url, &bytes)?;
        Ok(())
    }

    /// HereSphere asks for a video's files to be deleted with `"deleteFile":
    /// true` posted to its own URL. A server that doesn't let players delete
    /// may still answer as usual, so the video is asked for again: it is
    /// deleted only once it's gone or has no media left.
    fn delete_scene(&self, url: &str) -> Result<()> {
        let resolved = self.resolved_location(url)?;
        let scene_url = resolved.as_str();
        if self.protocol != Protocol::HereSphere {
            return Err(Error::Unsupported(
                "a DeoVR feed cannot delete files".into(),
            ));
        }
        if split_group(scene_url).is_some() || is_direct_file(scene_url) {
            return Err(Error::invalid(url, "not a HereSphere video"));
        }
        let mut body = self.heresphere_body(scene_url);
        body.insert("deleteFile".into(), Value::Bool(true));
        body.insert("needsMediaSource".into(), Value::Bool(false));
        let bytes = serde_json::to_vec(&Value::Object(body))?;
        self.with_token(
            scene_url,
            |token| {
                let mut headers = vec![
                    ("Accept", "application/json"),
                    ("Content-Type", "application/json"),
                ];
                headers.extend_from_slice(token);
                self.client
                    .request_no_status_retry("POST", scene_url, &headers, Some(&bytes), JSON_LIMIT)?
                    .error_for_status(scene_url)
            },
            reply_refuses_token,
        )?;
        match self.scene(url, true) {
            Ok(info) if !info.sources.is_empty() => {
                return Err(Error::Auth(format!("{} kept the file", redact(scene_url))));
            }
            Ok(_) | Err(Error::NotFound(_)) => {}
            // A server that doesn't let players delete answers as usual, so
            // only this says the file went.
            Err(e) => {
                log::warn!("{}: couldn't check the delete: {e}", redact(scene_url));
                return Err(e);
            }
        }
        lock(&self.event_servers).remove(scene_url);
        let mut links = lock(&self.scene_links);
        links.entries.remove(url);
        links.entries.remove(scene_url);
        if let Some(stable) = links.by_url.remove(scene_url) {
            links.by_reference.remove(&stable);
            links.entries.remove(&stable);
        }
        if let Some(raw) = links.by_reference.remove(url) {
            links.by_url.remove(&raw);
            links.entries.remove(&raw);
        }
        Ok(())
    }
}

impl Source for FeedSource {
    fn canonical_location(&self, location: &str) -> Option<String> {
        if crate::is_source_location(location) {
            let reference = crate::location::decode(location)?;
            return (reference.source_id == self.id
                && [
                    format!("{}-id", self.location_kind()),
                    format!("{}-group", self.location_kind()),
                ]
                .contains(&reference.kind))
            .then(|| crate::location::encode(&self.id, &reference.kind, &reference.key));
        }
        if let Some((feed, name)) = split_group(location)
            && same_origin(feed, &self.url)
        {
            return Some(crate::location::encode(
                &self.id,
                &format!("{}-group", self.location_kind()),
                &name,
            ));
        }
        if let Some(stable) = lock(&self.scene_links).by_url.get(location).cloned() {
            return Some(stable);
        }
        None
    }
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> SourceKind {
        match self.protocol {
            Protocol::DeoVr => SourceKind::DeoVr,
            Protocol::HereSphere => SourceKind::HereSphere,
        }
    }

    fn describe(&self) -> String {
        format!("{} {}", self.protocol.label(), redact(&self.url))
    }

    /// The feed's address, then the scene's.
    fn display_location(&self, location: Option<&str>) -> Option<String> {
        let base = crate::urlutil::display_url(&self.url);
        crate::location::display_opaque(self, &base, location)
    }

    fn list(&self, location: Option<&str>) -> Result<Vec<Entry>> {
        if location.is_none() {
            self.client.ask_again();
            let mut held = lock(&self.token);
            if *held == Token::Refused {
                *held = Token::Unknown;
            }
        }
        let resolved = location
            .map(|location| self.resolved_location(location))
            .transpose()?;
        let feed_url = resolved.as_deref().unwrap_or(&self.url);
        let Some((feed, name)) = split_group(feed_url) else {
            return Ok(self.group_entries(&self.groups(feed_url)?));
        };
        let scenes = find_group(self.groups(feed)?, &name, feed_url)?;
        Ok(match self.protocol {
            Protocol::DeoVr => scenes,
            Protocol::HereSphere => self.fill(scenes),
        })
    }

    fn learns_locations(&self) -> bool {
        true
    }

    fn open_to_recognize(&self, _: &Entry, _: Instant) -> Result<Option<Arc<dyn ByteSource>>> {
        Ok(None)
    }

    fn open(&self, location: &str) -> Result<Arc<dyn ByteSource>> {
        let version = self.chosen_version(location);
        let resolved = self.resolved_location(location)?;
        let location = resolved.as_str();
        let url = if is_direct_file(location) {
            location.to_string()
        } else {
            match self.fetch(location, Some(true))? {
                Some(v) => self
                    .parse_scene(&v, location)
                    .chosen_source(version.as_deref(), self.max_height)
                    .map(|s| s.url.clone())
                    .ok_or_else(|| {
                        Error::NotFound(format!("no playable source in {}", redact(location)))
                    })?,
                None => location.to_string(),
            }
        };
        Ok(Arc::new(self.client.open(&url)?))
    }

    /// A scene can be downloaded when it lists a file, not only encodings
    /// the server transcodes: that takes asking the server.
    fn download_allowed(&self, location: &str) -> Option<bool> {
        let resolved = self.resolved_location(location).ok()?;
        is_direct_file(&resolved).then_some(true)
    }

    fn ask_download_allowed(&self, location: &str) -> Result<bool> {
        if let Some(allowed) = self.download_allowed(location) {
            return Ok(allowed);
        }
        let scene = self.scene(location, true)?;
        Ok(scene.sources.iter().any(|s| !s.is_transcode()))
    }

    /// The file playback picks: the tallest within the maximum height.
    fn open_download(&self, video: &Entry) -> Result<crate::OriginalFile> {
        let resolved = self.resolved_location(&video.location)?;
        let (url, title) = if is_direct_file(&resolved) {
            (resolved.clone(), video.name.clone())
        } else {
            let scene = self.scene(&video.location, true)?;
            let file = scene
                .best_source(self.max_height)
                .filter(|s| !s.is_transcode())
                .ok_or_else(|| {
                    Error::Unsupported(format!(
                        "{} only transcodes {}",
                        self.name,
                        redact(&video.location)
                    ))
                })?;
            let title = Some(scene.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| video.name.clone());
            (file.url.clone(), title)
        };
        let reader = self.client.open_bulk(&url)?;
        let served = last_segment(&url);
        let name = if is_video_name(&served) {
            served
        } else {
            title
        };
        Ok(crate::OriginalFile { reader, name })
    }

    fn transcode_targets(&self, video: &Entry) -> Vec<crate::TranscodeTarget> {
        let Ok(resolved) = self.resolved_location(&video.location) else {
            return Vec::new();
        };
        if is_direct_file(&resolved) {
            return Vec::new();
        }
        match self.scene(&video.location, true) {
            Ok(s) => crate::transcode::within(self.max_height, s.transcode_targets()),
            Err(e) => {
                log::warn!("transcode targets of {}: {e}", redact(&video.location));
                Vec::new()
            }
        }
    }

    /// `id` is the address the scene names for that encoding; the server
    /// encodes from it when asked and stops when the stream is closed.
    fn open_transcode(&self, _location: &str, id: &str, start: f64) -> Result<Arc<dyn ByteSource>> {
        let resolved = self.resolved_location(id)?;
        let id = resolved.as_str();
        let url = if start > 0.0 && scene::takes_start(id) {
            crate::transcode::with_query(id, "start", &format!("{start:.3}"))
        } else {
            id.to_string()
        };
        log::info!(
            "{}: transcode {} from {start:.1} s",
            self.name,
            redact(&url)
        );
        let body = self.client.get_stream(&url)?;
        Ok(crate::transcode::Streamed::wrap(body, redact(&url), None))
    }

    fn details(&self, entry: &Entry) -> Result<Entry> {
        let resolved = self.resolved_location(&entry.location)?;
        if entry.kind != EntryKind::Video || is_direct_file(&resolved) {
            let mut entry = self
                .listed_entry(&entry.location)
                .unwrap_or_else(|| entry.clone());
            self.stable_entry(&mut entry);
            return Ok(entry);
        }
        let mut e = entry.clone();
        self.scene(&entry.location, true)?.apply_to(&mut e);
        self.stable_entry(&mut e);
        Ok(e)
    }

    fn has_trickplay(&self, entry: &Entry) -> bool {
        self.protocol == Protocol::DeoVr
            && entry.kind == EntryKind::Video
            && entry
                .trickplay_url
                .as_deref()
                .and_then(deovr::timeline_tile_size)
                .is_some()
    }

    fn trickplay(&self, entry: &Entry) -> Result<Option<crate::Trickplay>> {
        if self.protocol != Protocol::DeoVr || entry.kind != EntryKind::Video {
            return Ok(None);
        }
        let Some((url, tile)) = entry
            .trickplay_url
            .as_ref()
            .and_then(|url| deovr::timeline_tile_size(url).map(|tile| (url.clone(), tile)))
        else {
            return Ok(None);
        };
        let client = self.client.clone();
        Ok(Some(crate::Trickplay::new(
            crate::TrickplayTiming::EvenlySpaced { tile },
            move |index, cancelled| {
                if index != 0 {
                    return Err(Error::NotFound("DeoVR timeline preview sheet".into()));
                }
                client.get_trickplay_sheet(&url, cancelled)
            },
        )))
    }

    fn sidecars(&self, video: &Entry) -> Result<Sidecars> {
        let full = if video.scripts.is_empty() && video.subtitles.is_empty() {
            self.details(video)?
        } else {
            video.clone()
        };
        Ok(Sidecars::from_entry(&full))
    }

    /// For a HereSphere video whose details name an event server.
    fn watch_session(&self, video: &Entry) -> Option<WatchSession> {
        if self.protocol != Protocol::HereSphere || is_direct_file(&video.location) {
            return None;
        }
        let cached = lock(&self.event_servers).get(&video.location).cloned();
        let endpoint = match cached {
            Some(e) => e,
            None => self.scene(&video.location, false).ok()?.event_server?,
        };
        Some(WatchSession::new(
            video.location.clone(),
            video.name.clone(),
            Some(endpoint),
        ))
    }

    /// The events HereSphere itself sends: open, play (also after a seek
    /// or a change of speed), pause and close, each with the position in
    /// milliseconds.
    fn report_watch(&self, session: &WatchSession, event: WatchEvent) -> Result<()> {
        const OPEN: u8 = 0;
        const PLAY: u8 = 1;
        const PAUSE: u8 = 2;
        const CLOSE: u8 = 3;
        let Some(endpoint) = &session.endpoint else {
            return Ok(());
        };
        let item = self.resolved_location(&session.item)?;
        let codes: &[u8] = match event.kind {
            WatchKind::Start if event.paused => &[OPEN],
            WatchKind::Start => &[OPEN, PLAY],
            WatchKind::Tick => &[],
            WatchKind::Seek | WatchKind::Speed if event.paused => &[PAUSE],
            WatchKind::Pause => &[PAUSE],
            WatchKind::Resume | WatchKind::Seek | WatchKind::Speed => &[PLAY],
            WatchKind::Stop => &[CLOSE],
        };
        for &code in codes {
            let body = serde_json::to_vec(&serde_json::json!({
                "username": self.creds.as_ref().map_or("", |c| c.username.as_str()),
                "id": item,
                "title": session.title,
                "event": code,
                "time": event.position * 1000.0,
                "speed": event.speed,
                "utc": fp_core::time::now_ms(),
                "connectionKey": "",
            }))?;
            self.with_token(
                endpoint,
                |token| {
                    let mut headers = vec![("Content-Type", "application/json")];
                    headers.extend_from_slice(token);
                    self.client
                        .request("POST", endpoint, &headers, Some(&body), JSON_LIMIT)?
                        .error_for_status(endpoint)
                },
                reply_refuses_token,
            )?;
        }
        Ok(())
    }

    fn as_scene_feed(&self) -> Option<&dyn SceneFeed> {
        Some(self)
    }

    fn can_delete(&self) -> bool {
        self.protocol == Protocol::HereSphere
    }

    fn delete(&self, location: &str) -> Result<()> {
        self.delete_scene(location)
    }
}

/// Whether a HereSphere server refuses the login or token, which it says in
/// an answer with HTTP status 200.
fn no_access(answer: &Value) -> bool {
    num(answer, "access").is_some_and(|a| a < 0.0)
}

/// [`no_access`] for a reply that needn't be JSON.
fn reply_refuses_token(reply: &HttpReply) -> bool {
    serde_json::from_slice(&reply.body).is_ok_and(|v| no_access(&v))
}

fn find_group(groups: Vec<SceneGroup>, name: &str, location: &str) -> Result<Vec<Entry>> {
    groups
        .into_iter()
        .find(|g| g.name == name)
        .map(|g| g.scenes)
        .ok_or_else(|| Error::NotFound(redact(location)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server;
    use fp_core::format::{Projection, VideoFormat};
    use serde_json::json;

    #[test]
    fn deovr_seek_previews_are_lazy_and_use_source_scoped_credentials() {
        // A test password made at run time from no string literal, so code
        // scanning doesn't take it for a real one.
        let password = std::process::id().to_string();
        let file = "/images/4096_timelinePreview341x195.jpg";
        let cdn = test_server::TestServer::start(|_| {
            test_server::resp(
                200,
                b"external image bytes",
                &[("Content-Type", "image/jpeg")],
            )
        });
        let inline_sheet = cdn.url(file);
        let server = test_server::TestServer::start(move |r| match r.path() {
            "/feed" => test_server::resp(
                200,
                json!({"scenes": [{"name": "All", "list": [
                    {"id": 1, "title": "Detail", "video_url": "/scene/1"},
                    {"id": 2, "title": "Inline", "video_url": "/movie.mp4",
                     "timelinePreview": inline_sheet}
                ]}]})
                .to_string(),
                &[("Content-Type", "application/json")],
            ),
            "/scene/1" => test_server::resp(
                200,
                json!({"title": "Detail", "videoUrl": "/movie.mp4",
                       "timelinePreview": format!("{file}?signature=1")})
                .to_string(),
                &[("Content-Type", "application/json")],
            ),
            p if p == file => {
                test_server::resp(200, b"image bytes", &[("Content-Type", "image/jpeg")])
            }
            _ => test_server::resp(404, Vec::new(), &[]),
        });
        let feed = FeedSource::deovr(&FeedConfig {
            id: "deo".into(),
            name: "DeoVR".into(),
            url: server.url("/feed"),
            credentials: Some(Credentials::new("test", password)),
            insecure_tls: false,
            parallel_downloads: false,
            max_height: None,
        })
        .unwrap();
        let from_history = |id| {
            Entry::new(
                "Saved",
                crate::location::encode("deo", "deovr-id", id),
                EntryKind::Video,
            )
        };
        let detailed = feed.details(&from_history("1")).unwrap();
        assert!(feed.has_trickplay(&detailed));
        assert!(
            !serde_json::to_string(&detailed)
                .unwrap()
                .contains("signature")
        );
        let preview = feed.trickplay(&detailed).unwrap().unwrap();
        assert_eq!(
            preview.timing,
            crate::TrickplayTiming::EvenlySpaced { tile: [341, 195] }
        );
        assert!(preview.fetch_sheet(0, &|| true).is_err());
        assert!(preview.fetch_sheet(1, &|| false).is_err());
        assert_eq!(server.requests().len(), 2);
        assert_eq!(preview.fetch_sheet(0, &|| false).unwrap(), b"image bytes");
        let requests = server.requests();
        assert_eq!(requests[2].url, format!("{file}?signature=1"));
        assert_eq!(requests[2].method, "GET");
        assert!(requests[2].header("Authorization").is_some());

        let inline = feed.details(&from_history("2")).unwrap();
        assert!(feed.has_trickplay(&inline));
        let preview = feed.trickplay(&inline).unwrap().unwrap();
        assert!(cdn.requests().is_empty());
        assert_eq!(
            preview.fetch_sheet(0, &|| false).unwrap(),
            b"external image bytes"
        );
        assert!(cdn.requests()[0].header("Authorization").is_none());
    }

    #[test]
    fn preview_clips_come_from_the_scene_or_else_the_listing() {
        let password = std::process::id().to_string();
        let answer = |v: Value| {
            test_server::resp(200, v.to_string(), &[("Content-Type", "application/json")])
        };
        let clip = |bytes: &[u8]| test_server::resp(200, bytes, &[("Content-Type", "video/mp4")]);
        let cdn = test_server::TestServer::start(move |_| clip(b"elsewhere"));
        let elsewhere = cdn.url("/2.mp4");
        let server = test_server::TestServer::start(move |r| match r.path() {
            "/deovr" => answer(json!({"scenes": [{"name": "All", "list": [
                {"title": "One", "video_url": "/deovr/1"},
                {"title": "Two", "video_url": "/deovr/2", "videoPreview": elsewhere},
                {"title": "Three", "video_url": "/deovr/3"}
            ]}]})),
            "/deovr/1" => answer(json!({"title": "One", "screenType": "dome",
                "stereoMode": "sbs", "videoPreview": "/clips/1.mp4?key=1"})),
            "/deovr/2" => answer(json!({"title": "Two_360_TB"})),
            "/deovr/3" => answer(json!({"title": "Three", "videoPreview": ""})),
            "/heresphere/1" => answer(json!({"title": "One", "projection": "equirectangular",
                "stereo": "sbs", "thumbnailVideo": "/clips/1.mp4?key=1"})),
            "/clips/1.mp4" => clip(b"a clip"),
            _ => test_server::resp(404, Vec::new(), &[]),
        });
        let config = |path: &str| FeedConfig {
            id: "feed".into(),
            name: "Scenes".into(),
            url: server.url(path),
            credentials: Some(Credentials::new("test", password.clone())),
            insecure_tls: false,
            parallel_downloads: false,
            max_height: None,
        };
        let bytes = |c: &PreviewClip| {
            let mut b = vec![0; c.media.size().unwrap() as usize];
            c.media.read_at(0, &mut b).unwrap();
            b
        };
        let half_dome = VideoFormat::new(Projection::EQUIRECT_180, StereoLayout::SideBySide);

        let deovr = FeedSource::deovr(&config("/deovr")).unwrap();
        deovr.library().unwrap();
        let one = deovr
            .preview_clip(&server.url("/deovr/1"))
            .unwrap()
            .unwrap();
        assert_eq!((one.name.as_str(), one.format), ("1.mp4", Some(half_dome)));
        assert_eq!(bytes(&one), b"a clip");
        let two = deovr
            .preview_clip(&server.url("/deovr/2"))
            .unwrap()
            .unwrap();
        assert_eq!(two.format.unwrap().stereo, StereoLayout::TopBottom);
        assert_eq!(bytes(&two), b"elsewhere");
        assert!(
            cdn.requests()
                .iter()
                .all(|r| r.header("Authorization").is_none()),
            "the login stays with its own server"
        );
        assert!(
            deovr
                .preview_clip(&server.url("/deovr/3"))
                .unwrap()
                .is_none()
        );

        let heresphere = FeedSource::heresphere(&config("/heresphere")).unwrap();
        let one = heresphere
            .preview_clip(&server.url("/heresphere/1"))
            .unwrap()
            .unwrap();
        assert_eq!(one.format, Some(half_dome));
        assert_eq!(bytes(&one), b"a clip");
    }

    #[test]
    fn a_scenes_address_is_asked_for_again_once_it_may_have_expired() {
        let server = test_server::TestServer::start(|_| {
            test_server::resp(
                200,
                r#"{"scenes":[{"name":"All","list":[
                    {"id":"7","title":"Seven","video_url":"http://media/seven.mp4?token=1"}
                ]}]}"#,
                &[("Content-Type", "application/json")],
            )
        });
        let feed = FeedSource::deovr(&FeedConfig {
            id: "deo".into(),
            name: "Scenes".into(),
            url: server.url("/feed"),
            credentials: None,
            insecure_tls: false,
            parallel_downloads: false,
            max_height: None,
        })
        .unwrap();
        let scene = crate::location::encode("deo", "deovr-id", "7");
        assert!(feed.resolved_location(&scene).unwrap().contains("token=1"));
        feed.resolved_location(&scene).unwrap();
        assert_eq!(server.requests().len(), 1, "still fresh");

        lock(&feed.scene_links).read = Instant::now().checked_sub(LINKS_FRESH);
        feed.resolved_location(&scene).unwrap();
        assert_eq!(server.requests().len(), 2, "may have expired");

        let gone = crate::location::encode("deo", "deovr-id", "8");
        assert!(matches!(
            feed.resolved_location(&gone),
            Err(Error::NotFound(_))
        ));
        assert_eq!(
            server.requests().len(),
            3,
            "one the list doesn't have may be new"
        );
    }

    #[test]
    fn a_scene_plays_from_the_file_chosen_wherever_it_opens() {
        // Signed addresses: each answer gives the files another query.
        let answers = Arc::new(AtomicUsize::new(0));
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let (count, seen) = (answers.clone(), asked.clone());
        let server = test_server::TestServer::start(move |r| {
            if r.path().starts_with("/files/") {
                lock(&seen).push(r.path().to_string());
                return test_server::resp(200, b"video".to_vec(), &[("Content-Type", "video/mp4")]);
            }
            let n = count.fetch_add(1, Ordering::Relaxed);
            let file = |name: &str, height: u32| {
                json!({"resolution": height, "height": height,
                    "url": format!("/files/{name}.mp4?sig={n}")})
            };
            let scene = json!({"title": "Beach", "encodings": [
                {"name": "h265", "videoSources": [file("8k", 4096), file("6k", 2880)]},
                {"name": "h264", "videoSources": [file("4k", 1920)]},
                {"name": "transcoding", "videoSources": [
                    {"resolution": 1080, "url": "/scene/1/stream.mp4?resolution=FULL_HD"}]}
            ]});
            test_server::resp(
                200,
                scene.to_string().into_bytes(),
                &[("Content-Type", "application/json")],
            )
        });
        let feed = FeedSource::deovr(&FeedConfig {
            id: "deo".into(),
            name: "DeoVR".into(),
            url: server.url("/deovr"),
            credentials: None,
            insecure_tls: false,
            parallel_downloads: false,
            max_height: Some(2880),
        })
        .unwrap();
        let scene = server.url("/deovr/1");
        let info = feed.scene(&scene, true).unwrap();
        let files: Vec<_> = info.files().iter().map(|f| f.height).collect();
        assert_eq!(files, [Some(4096), Some(2880), Some(1920)], "no transcode");
        assert_eq!(info.version, None);
        let read = |feed: &FeedSource| {
            let file = feed.open(&scene).unwrap();
            let mut buf = [0u8; 5];
            file.read_at(0, &mut buf).unwrap();
            lock(&asked).last().cloned().unwrap()
        };
        assert_eq!(read(&feed), "/files/6k.mp4", "the tallest within 2880");

        let four_k = info.files()[2].version_id().to_string();
        feed.set_version(&scene, Some(&four_k));
        assert_eq!(
            read(&feed),
            "/files/4k.mp4",
            "chosen, under another signature"
        );
        assert_eq!(feed.scene(&scene, true).unwrap().version, Some(four_k));
        // The maximum height doesn't stop a file chosen.
        feed.set_version(&scene, Some(info.files()[0].version_id()));
        assert_eq!(read(&feed), "/files/8k.mp4");
        feed.set_version(&scene, None);
        assert_eq!(read(&feed), "/files/6k.mp4");
        // A file the scene no longer has: the tallest that fits again.
        feed.set_version(&scene, Some("/files/gone.mp4"));
        assert_eq!(read(&feed), "/files/6k.mp4");
        assert_eq!(feed.scene(&scene, true).unwrap().version, None);
    }

    #[test]
    fn the_file_comes_before_the_servers_transcode() {
        // A server with live transcodes may list them first, claiming
        // more than the file (2160 against 2048).
        let transcodes = json!({"name": "transcoding", "videoSources": [
            {"resolution": 2160, "url": "https://vr/scene/1/stream.mp4?resolution=FOUR_K"},
            {"resolution": 1080, "url": "https://vr/scene/1/stream.mp4?resolution=FULL_HD"}
        ]});
        let direct = json!({"name": "direct", "videoSources": [
            {"resolution": 2048, "url": "https://vr/scene/1/stream"}
        ]});
        let deovr = json!({"title": "A", "encodings": [transcodes, direct]});
        let s = deovr::parse_deovr_scene(&deovr, "https://vr/deovr/1");
        assert!(s.sources[0].is_transcode() && !s.sources[2].is_transcode());
        assert_eq!(
            s.best_source(None).unwrap().url,
            "https://vr/scene/1/stream"
        );
        // A limit the file is over: still the file, never a transcode.
        assert_eq!(
            s.best_source(Some(1080)).unwrap().url,
            "https://vr/scene/1/stream"
        );

        // HereSphere lists the file first; the same choice.
        let heresphere = json!({"title": "A", "media": [
            {"name": "direct", "sources": [{"resolution": 2048, "url": "https://vr/scene/1/stream"}]},
            {"name": "transcoding", "sources": [
                {"resolution": 2160, "url": "https://vr/scene/1/stream.mp4?resolution=FOUR_K"}
            ]}
        ]});
        let s = heresphere::parse_heresphere_video(&heresphere, "https://vr/heresphere/1");
        assert_eq!(
            s.best_source(None).unwrap().url,
            "https://vr/scene/1/stream"
        );

        // Only transcodes: one of them.
        let only = json!({"title": "A", "encodings": [{"name": "Transcoding", "videoSources": [
            {"resolution": 720, "url": "https://vr/scene/1/stream.mp4?resolution=STANDARD_HD"}
        ]}]});
        let s = deovr::parse_deovr_scene(&only, "https://vr/deovr/1");
        assert!(s.best_source(None).unwrap().is_transcode());
    }

    #[test]
    fn a_scene_downloads_its_file_and_never_a_transcode() {
        let server = test_server::TestServer::start(move |r| {
            let scene = |v: Value| {
                test_server::resp(200, v.to_string(), &[("Content-Type", "application/json")])
            };
            match r.path() {
                "/feed" => scene(json!({"scenes": [{"name": "All", "list": [
                    {"id": 1, "title": "Both", "video_url": "/scene/1"},
                    {"id": 2, "title": "Transcoded", "video_url": "/scene/2"}
                ]}]})),
                "/scene/1" => scene(json!({"title": "Both", "encodings": [
                    {"name": "transcoding", "videoSources": [
                        {"resolution": 1080, "url": "/stream/1.mp4?resolution=FULL_HD"}]},
                    {"name": "direct", "videoSources": [
                        {"resolution": 2880, "url": "/files/Both_180_LR.mp4"}]}
                ]})),
                "/scene/2" => scene(json!({"title": "Transcoded", "encodings": [
                    {"name": "transcoding", "videoSources": [
                        {"resolution": 1080, "url": "/stream/2.mp4?resolution=FULL_HD"}]}
                ]})),
                "/files/Both_180_LR.mp4" => test_server::serve_bytes(r, b"scene file", true),
                _ => test_server::resp(404, Vec::new(), &[]),
            }
        });
        let feed = FeedSource::deovr(&FeedConfig {
            id: "deo".into(),
            name: "DeoVR".into(),
            url: server.url("/feed"),
            credentials: None,
            insecure_tls: false,
            parallel_downloads: false,
            max_height: None,
        })
        .unwrap();
        let scene = |id: &str| {
            Entry::new(
                "Saved",
                crate::location::encode("deo", "deovr-id", id),
                EntryKind::Video,
            )
        };
        assert_eq!(feed.download_allowed(&scene("1").location), None);
        assert!(feed.ask_download_allowed(&scene("1").location).unwrap());
        assert!(!feed.ask_download_allowed(&scene("2").location).unwrap());
        let file = feed.open_download(&scene("1")).unwrap();
        assert_eq!(file.name, "Both_180_LR.mp4");
        let mut bytes = [0; 32];
        let n = file.reader.read_at(0, &mut bytes).unwrap();
        assert_eq!(&bytes[..n], b"scene file");
        assert!(matches!(
            feed.open_download(&scene("2")),
            Err(Error::Unsupported(_))
        ));
        assert_eq!(server.count(|r| r.path().starts_with("/stream/")), 0);
    }

    #[test]
    fn transcodes_are_listed_tallest_first_once_each() {
        let v = json!({"title": "A", "encodings": [
            {"name": "direct", "videoSources": [{"resolution": 2880, "url": "https://vr/scene/1/stream"}]},
            {"name": "transcoding", "videoSources": [
                {"resolution": 720, "url": "https://vr/scene/1/stream.mp4?resolution=STANDARD_HD"},
                {"resolution": 2160, "url": "https://vr/scene/1/stream.webm?resolution=FOUR_K"},
                {"resolution": 2160, "url": "https://vr/scene/1/stream.mp4?resolution=FOUR_K"},
                {"resolution": 1080, "url": "https://vr/other/1080"}
            ]}
        ]});
        let s = deovr::parse_deovr_scene(&v, "https://vr/");
        let t = s.transcode_targets();
        let labels: Vec<&str> = t.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["2160p", "1080p", "720p"]);
        // The MP4 of two at one height; a stream.*?resolution= one starts at
        // a time, an address of another kind doesn't.
        assert_eq!(t[0].id, "https://vr/scene/1/stream.mp4?resolution=FOUR_K");
        assert!(t[0].seekable && !t[1].seekable && t[2].seekable);
        assert_eq!(
            crate::transcode::with_query(&t[0].id, "start", "61.500"),
            "https://vr/scene/1/stream.mp4?resolution=FOUR_K&start=61.500"
        );
    }

    #[test]
    fn display_location_is_the_feeds_address_then_the_scenes() {
        let d = FeedSource::deovr(&FeedConfig {
            id: "f".into(),
            name: "Feed".into(),
            url: "http://u:pwx9@vr:9999/deovr?apikey=SECRETKEY".into(),
            credentials: None,
            insecure_tls: false,
            parallel_downloads: false,
            max_height: None,
        })
        .unwrap();
        assert_eq!(
            d.display_location(None).as_deref(),
            Some("http://vr:9999/deovr")
        );
        let scene = crate::location::encode("f", "deovr-id", "7");
        assert_eq!(
            d.display_location(Some(&scene)).as_deref(),
            Some("http://vr:9999/deovr · 7")
        );
        let other = crate::location::encode("g", "deovr-id", "7");
        assert_eq!(d.display_location(Some(&other)), None);
    }

    #[test]
    fn describe_and_debug_hide_secrets() {
        let config = FeedConfig {
            id: "f".into(),
            name: "Feed".into(),
            url: "http://u:pwx9@vr:9999/deovr?apikey=SECRETKEY".into(),
            credentials: Some(Credentials::new("bob", "hunter2")),
            insecure_tls: false,
            parallel_downloads: false,
            max_height: None,
        };
        let d = FeedSource::deovr(&config).unwrap();
        let h = FeedSource::heresphere(&config).unwrap();
        for t in [
            d.describe(),
            format!("{d:?}"),
            h.describe(),
            format!("{h:?}"),
        ] {
            assert!(
                !t.contains("SECRETKEY") && !t.contains("hunter2") && !t.contains("pwx9"),
                "{t}"
            );
        }
        assert!(
            FeedSource::deovr(&FeedConfig {
                url: "ftp://x/".into(),
                ..config
            })
            .is_err()
        );
    }

    #[test]
    fn group_locations() {
        let l = group_location("http://h/deovr?apikey=1", "Recent & New");
        assert_eq!(l, "http://h/deovr?apikey=1#group=Recent%20%26%20New");
        assert_eq!(
            split_group(&l),
            Some(("http://h/deovr?apikey=1", "Recent & New".to_string()))
        );
        assert!(is_direct_file("http://h/a/b.mp4?x=1"));
        assert!(!is_direct_file("http://h/deovr/12"));
    }

    #[test]
    fn heresphere_deletes_once_the_video_is_gone_and_deovr_refuses() {
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = requests.clone();
        let server = test_server::TestServer::start(move |r| {
            lock(&seen).push(format!("{} {} {}", r.method, r.path(), r.body));
            let json = |v: &str| {
                test_server::resp(200, v.as_bytes(), &[("Content-Type", "application/json")])
            };
            let deleting = r.body.contains("deleteFile");
            match (r.method.as_str(), r.path(), deleting) {
                ("POST", "/heresphere/denied", _) => test_server::resp(403, Vec::new(), &[]),
                // The delete, answered with nothing or with the video.
                ("POST", "/heresphere/gone", true) => test_server::resp(200, Vec::new(), &[]),
                ("POST", _, true) => json(r#"{"title":"Clip"}"#),
                // The video asked for again.
                ("POST", "/heresphere/emptied", false) => json(r#"{"title":"Clip","media":[]}"#),
                ("POST", "/heresphere/kept", false) => json(
                    r#"{"title":"Clip","media":[{"name":"h264","sources":[{"resolution":1080,"url":"http://x/clip.mp4"}]}]}"#,
                ),
                // The check fails: nothing says the file went.
                ("POST", "/heresphere/unsure", false) => test_server::resp(500, Vec::new(), &[]),
                _ => test_server::resp(404, Vec::new(), &[]),
            }
        });
        let hs = FeedSource::heresphere(&FeedConfig {
            id: "hs".into(),
            name: "HS".into(),
            url: server.url("/heresphere"),
            credentials: Some(Credentials::new("alice", String::new())),
            insecure_tls: false,
            parallel_downloads: false,
            max_height: None,
        })
        .unwrap();
        assert!(hs.can_delete());

        hs.delete(&server.url("/heresphere/gone")).unwrap();
        hs.delete(&server.url("/heresphere/emptied")).unwrap();
        assert!(matches!(
            hs.delete(&server.url("/heresphere/kept")),
            Err(Error::Auth(_))
        ));
        assert!(matches!(
            hs.delete(&server.url("/heresphere/denied")),
            Err(Error::Auth(_))
        ));
        assert!(matches!(
            hs.delete(&server.url("/heresphere/video.mp4")),
            Err(Error::InvalidLocation { .. })
        ));

        let posted = lock(&requests);
        assert!(
            posted[0].starts_with("POST /heresphere/auth "),
            "a token asked for once: {posted:?}"
        );
        let delete: Value = serde_json::from_str(
            posted[1]
                .strip_prefix("POST /heresphere/gone ")
                .expect("POST path prefix"),
        )
        .unwrap();
        assert_eq!(delete["deleteFile"], Value::Bool(true));
        assert_eq!(delete["needsMediaSource"], Value::Bool(false));
        assert_eq!(delete["username"], Value::String("alice".into()));
        let check: Value =
            serde_json::from_str(posted[2].strip_prefix("POST /heresphere/gone ").unwrap())
                .unwrap();
        assert_eq!(check.get("deleteFile"), None, "the check deletes nothing");
        assert_eq!(check["needsMediaSource"], Value::Bool(true));
        // Two requests for each of the three deletes, one refused at once.
        assert_eq!(posted.len(), 8, "{posted:?}");
        drop(posted);
        assert!(hs.delete(&server.url("/heresphere/unsure")).is_err());

        let deo = FeedSource::deovr(&FeedConfig {
            id: "deo".into(),
            name: "DeoVR".into(),
            url: server.url("/deovr"),
            credentials: None,
            insecure_tls: false,
            parallel_downloads: false,
            max_height: None,
        })
        .unwrap();
        assert!(!deo.can_delete());
        assert!(matches!(
            deo.delete(&server.url("/heresphere/gone")),
            Err(Error::Unsupported(_))
        ));
    }

    fn hs_config(url: String, password: String) -> FeedConfig {
        FeedConfig {
            id: "hs".into(),
            name: "HS".into(),
            url,
            credentials: Some(Credentials::new("alice", password)),
            insecure_tls: false,
            parallel_downloads: false,
            max_height: None,
        }
    }

    /// As HereSphere's API document has it: the login posted to
    /// `<api>/auth` gives a token, sent as `auth-token` from then on.
    #[test]
    fn heresphere_signs_in_for_a_token_and_again_once_it_expires() {
        // Made at run time from no string literal, so code scanning doesn't
        // take it for a real password.
        let password = std::process::id().to_string();
        let right = password.clone();
        let tokens = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let (given, seen) = (tokens.clone(), log.clone());
        let server = test_server::TestServer::start(move |r| {
            let token = r.header("auth-token").unwrap_or("-").to_string();
            lock(&seen).push(format!("{} {token}", r.path()));
            let json = |v: Value| {
                test_server::resp(
                    200,
                    v.to_string().into_bytes(),
                    &[("Content-Type", "application/json")],
                )
            };
            let body: Value = serde_json::from_str(&r.body).unwrap_or_default();
            match r.path() {
                "/heresphere/auth" if body["password"] == Value::String(right.clone()) => {
                    let mut given = lock(&given);
                    let token = format!("t{}", given.len() + 1);
                    given.push(token.clone());
                    json(json!({"auth-token": token, "access": 1}))
                }
                "/heresphere/auth" => json(json!({"access": -1})),
                // Only the newest token is good: an older one has expired.
                _ if lock(&given).last() != Some(&token) => {
                    json(json!({"access": -1, "library": []}))
                }
                "/heresphere" => json(json!({"access": 1, "library": [
                    {"name": "All", "list": ["/heresphere/1"]}
                ]})),
                "/heresphere/1" => json(json!({"access": 1, "title": "Members only"})),
                _ => test_server::resp(404, Vec::new(), &[]),
            }
        });

        let hs = FeedSource::heresphere(&hs_config(server.url("/heresphere"), password)).unwrap();
        let listed = hs.list(None).unwrap();
        assert_eq!(listed.len(), 1);
        let all = hs.list(Some(&listed[0].location)).unwrap();
        assert_eq!(all[0].name, "Members only");
        // The server moves on to another token: t1 has expired.
        lock(&tokens).push(std::process::id().to_string());
        assert_eq!(hs.list(None).unwrap().len(), 1);
        assert_eq!(
            *lock(&log),
            [
                "/heresphere/auth -",
                "/heresphere t1",
                "/heresphere t1",
                "/heresphere/1 t1",
                "/heresphere t1",
                "/heresphere/auth -",
                "/heresphere t3",
            ],
            "signed in once, and once more when the token was refused"
        );

        let wrong = FeedSource::heresphere(&hs_config(
            server.url("/heresphere"),
            format!("{}0", std::process::id()),
        ))
        .unwrap();
        assert!(matches!(wrong.list(None), Err(Error::Auth(_))));
        let before = lock(&log).len();
        assert!(matches!(
            wrong.scene(&server.url("/heresphere/1"), false),
            Err(Error::Auth(_))
        ));
        assert_eq!(lock(&log).len(), before, "a refused login isn't sent again");
        assert!(matches!(wrong.list(None), Err(Error::Auth(_))));
        assert_eq!(lock(&log).len(), before + 1, "until the source is opened");
    }

    #[test]
    fn heresphere_deletes_and_hears_of_plays_after_its_token_expired() {
        let tokens = Arc::new(Mutex::new(0));
        let events = Arc::new(Mutex::new(Vec::<u64>::new()));
        let (given, heard) = (tokens.clone(), events.clone());
        let deleted = Mutex::new(false);
        let server = test_server::TestServer::start(move |r| {
            let json = |v: Value| {
                test_server::resp(
                    200,
                    v.to_string().into_bytes(),
                    &[("Content-Type", "application/json")],
                )
            };
            let mut newest = lock(&given);
            if r.path() == "/heresphere/auth" {
                *newest += 1;
                return json(json!({"auth-token": format!("t{newest}"), "access": 1}));
            }
            if r.header("auth-token") != Some(format!("t{newest}").as_str()) {
                return json(json!({"access": -1}));
            }
            let body: Value = serde_json::from_str(&r.body).unwrap_or_default();
            if r.path() == "/events" {
                lock(&heard).push(body["event"].as_u64().unwrap());
                // Answered with nothing.
                return test_server::resp(200, Vec::new(), &[]);
            }
            let mut deleted = lock(&deleted);
            if body["deleteFile"] == Value::Bool(true) {
                *deleted = true;
            } else if *deleted {
                return test_server::resp(404, Vec::new(), &[]);
            }
            json(
                json!({"access": 1, "title": "Clip", "library": [], "media": [
                    {"name": "h264", "sources": [{"resolution": 1080, "url": "/clip.mp4"}]}
                ]}),
            )
        });
        let login = std::process::id().to_string();
        let hs = FeedSource::heresphere(&hs_config(server.url("/heresphere"), login)).unwrap();
        hs.list(None).unwrap();

        *lock(&tokens) += 1;
        let scene = server.url("/heresphere/1");
        let session = WatchSession::new(scene.clone(), "Clip".into(), Some(server.url("/events")));
        let start = WatchEvent {
            kind: WatchKind::Start,
            position: 0.0,
            paused: false,
            speed: 1.0,
        };
        hs.report_watch(&session, start).unwrap();
        assert_eq!(*lock(&events), [0, 1], "opened and played, each once");

        *lock(&tokens) += 1;
        hs.delete(&scene).unwrap();
        assert_eq!(*lock(&tokens), 5, "signed in again after each");
    }

    /// A server without the sign-in address keeps the login in each body.
    #[test]
    fn heresphere_without_a_token_sends_the_login_as_before() {
        let password = std::process::id().to_string();
        let right = password.clone();
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = log.clone();
        let server = test_server::TestServer::start(move |r| {
            lock(&seen).push(r.path().to_string());
            let body: Value = serde_json::from_str(&r.body).unwrap_or_default();
            let member = body["password"] == Value::String(right.clone())
                && r.header("auth-token").is_none();
            match r.path() {
                // Taken for a scene's ID, answered with nothing.
                "/heresphere/auth" => test_server::resp(200, Vec::new(), &[]),
                "/heresphere" if member => test_server::resp(
                    200,
                    json!({"access": 1, "library": [{"name": "All", "list": []}]})
                        .to_string()
                        .into_bytes(),
                    &[("Content-Type", "application/json")],
                ),
                _ => test_server::resp(401, Vec::new(), &[]),
            }
        });
        let hs = FeedSource::heresphere(&hs_config(server.url("/heresphere"), password)).unwrap();
        assert_eq!(hs.list(None).unwrap().len(), 1);
        assert_eq!(hs.list(None).unwrap().len(), 1);
        assert_eq!(
            *lock(&log),
            ["/heresphere/auth", "/heresphere", "/heresphere"],
            "asked for a token once"
        );
    }
}
