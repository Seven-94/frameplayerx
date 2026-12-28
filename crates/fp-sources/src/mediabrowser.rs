//! Jellyfin and Emby media server source via the MediaBrowser REST API.
//!
//! Jellyfin and Emby share the MediaBrowser API family. Browsing starts at
//! `/Users/{userId}/Views` (the user's libraries) and drills down through
//! `/Users/{userId}/Items?ParentId=...`.
//!
//! Media streams are played directly via `/Videos/{itemId}/stream?static=true`.
//! Video details (subtitles and chapter markers) are resolved in [`Source::details`].
//! Playback progress can be reported back to the server using the session API.

use crate::config::{Credentials, MediaBrowserConfig, SourceKind};
use crate::dir_entry;
use crate::error::{Error, Result};
use crate::http::{HttpClient, HttpOptions, HttpReply};
use crate::json::{array, boolean, get, num, text, uint};
use crate::media_identity::{
    MediaIdentity, MediaKind, display_title, external_id, release_basename,
};
use crate::sidecar::Sidecars;
use crate::sign_in::SignIn;
use crate::transcode::{self, Streamed, TranscodeTarget};
use crate::urlutil::{encode_form_value, redact};
use crate::watch::{PlaybackTrack, TrackChoice, WatchEvent, WatchKind, WatchSession};
use crate::{Source, Trickplay};
use fp_core::format::{Projection, StereoLayout, VideoFormat, detect_from_name};
use fp_core::source::{ByteSource, Entry, EntryKind, Segment, SegmentKind};
use fp_core::sync::lock;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod catalog;
mod trickplay;
pub use catalog::{MbFacets, MbFilter, MbHome, MbItem, MbKind, MbPage, MbQuery, MbSort, MbVersion};

/// Largest JSON document accepted from a MediaBrowser API endpoint (64 MiB).
const JSON_LIMIT: u64 = 64 << 20;

/// Number of items to fetch per page when listing a folder.
const PAGE_SIZE: usize = 200;

/// Client name reported in the MediaBrowser authorization header.
const CLIENT_NAME: &str = "FramePlayerX";

/// Device name reported in the MediaBrowser authorization header.
const DEVICE_NAME: &str = "SteamFrame";

static DEVICE_ID: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

/// Sets the id this installation, or the profile open in it, gives servers,
/// before its sources make their first request. Jellyfin and Emby sign a
/// user's sessions on a device out when the same device id signs in again,
/// so two installations, or two profiles, must not share one.
pub fn set_device_id(id: String) {
    *fp_core::sync::write(&DEVICE_ID) = Some(id);
}

/// The id from [`set_device_id`]; else one from the host name.
fn device_id() -> String {
    if let Some(id) = fp_core::sync::read(&DEVICE_ID).as_ref() {
        return id.clone();
    }
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let host = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "frameplayerx-client".to_string());
    let mut hasher = DefaultHasher::new();
    host.hash(&mut hasher);
    format!("frameplayerx-{:016x}", hasher.finish())
}

/// Builds the `MediaBrowser` authorization header value.
pub(crate) fn mediabrowser_header(dev_id: &str, token: Option<&str>) -> String {
    let version = env!("CARGO_PKG_VERSION");
    match token {
        Some(tok) => format!(
            "MediaBrowser Client=\"{CLIENT_NAME}\", Device=\"{DEVICE_NAME}\", DeviceId=\"{dev_id}\", Version=\"{version}\", Token=\"{tok}\""
        ),
        None => format!(
            "MediaBrowser Client=\"{CLIENT_NAME}\", Device=\"{DEVICE_NAME}\", DeviceId=\"{dev_id}\", Version=\"{version}\""
        ),
    }
}

/// Encodes a location for a MediaBrowser view, folder, or item.
pub(crate) fn encode_location(base: &str, kind: &str, id: &str) -> String {
    format!("mb:{base}#{kind}={id}")
}

/// The location of one version (media source) of an item kept in several:
/// each has its own library record, so its own format and adjustments.
pub(crate) fn encode_version_location(base: &str, id: &str, version: &str) -> String {
    format!("mb:{base}#item={id}&version={version}")
}

/// Decodes a location string into its `(kind, id)` parts.
pub(crate) fn decode_location(loc: &str) -> Option<(&str, &str)> {
    let rest = loc.strip_prefix("mb:")?;
    let (_, fragment) = rest.rsplit_once('#')?;
    let (kind, rest) = fragment.split_once('=')?;
    let id = rest.split_once('&').map_or(rest, |(id, _)| id);
    Some((kind, id))
}

/// The version a location names ([`encode_version_location`]).
pub(crate) fn location_version(loc: &str) -> Option<&str> {
    let (_, fragment) = loc.strip_prefix("mb:")?.rsplit_once('#')?;
    fragment
        .split('&')
        .find_map(|p| p.strip_prefix("version="))
        .filter(|v| !v.is_empty())
}

/// Extracts the item or folder identifier from a MediaBrowser location.
pub(crate) fn item_id(loc: &str) -> Result<String> {
    decode_location(loc)
        .map(|(_, id)| id.to_string())
        .ok_or_else(|| Error::invalid(loc, "not a MediaBrowser location"))
}

/// Converts MediaBrowser ticks (1 tick = 100 ns = 10^-7 s) to seconds.
pub(crate) fn ticks_to_seconds(ticks: f64) -> f64 {
    ticks / 10_000_000.0
}

/// Converts seconds to MediaBrowser ticks.
pub(crate) fn seconds_to_ticks(secs: f64) -> i64 {
    (secs * 10_000_000.0) as i64
}

/// Extracts the video height in pixels from a MediaBrowser `MediaSource` object.
pub(crate) fn media_source_height(ms: &Value) -> Option<u32> {
    uint(ms, "Height").or_else(|| {
        array(ms, "MediaStreams")
            .iter()
            .find(|s| text(s, "Type").as_deref() == Some("Video"))
            .and_then(|s| uint(s, "Height"))
    })
}

/// Picks the tallest media source not exceeding `max_height`; falls back to the smallest source
/// when all exceed `max_height`. Sources of unknown height rank lowest.
pub(crate) fn best_media_source(
    media_sources: &[Value],
    max_height: Option<u32>,
) -> Option<&Value> {
    if media_sources.is_empty() {
        return None;
    }
    let h = |s: &Value| media_source_height(s).unwrap_or(0);
    let fits = |s: &&Value| max_height.is_none_or(|m| h(s) <= m);
    media_sources
        .iter()
        .rev()
        .filter(fits)
        .max_by_key(|s| h(s))
        .or_else(|| media_sources.iter().min_by_key(|s| h(s)))
}

/// The media source `chosen` names when there is one, else
/// [`best_media_source`].
pub(crate) fn pick_media_source<'a>(
    media_sources: &'a [Value],
    chosen: Option<&str>,
    max_height: Option<u32>,
) -> Option<&'a Value> {
    chosen
        .and_then(|id| {
            media_sources
                .iter()
                .find(|ms| text(ms, "Id").as_deref() == Some(id))
        })
        .or_else(|| best_media_source(media_sources, max_height))
}

/// Whether `item` is one of Emby's, which numbers them where Jellyfin gives
/// them GUIDs.
fn is_emby(item: &str) -> bool {
    item.bytes().all(|b| b.is_ascii_digit())
}

/// The sizes and data rates media source `ms` of item `item` can be
/// transcoded to: its own size, then the usual heights below it, the width
/// kept in proportion. Their ids are
/// `<media source>/<width>x<height>/<bits a second>`.
pub(crate) fn targets_of(item: &str, ms: &Value) -> Vec<TranscodeTarget> {
    let Some(source) = text(ms, "Id") else {
        return Vec::new();
    };
    let video = array(ms, "MediaStreams")
        .iter()
        .find(|s| text(s, "Type").as_deref() == Some("Video"));
    let (Some(width), Some(height)) = (
        video.and_then(|v| uint(v, "Width")),
        video
            .and_then(|v| uint(v, "Height"))
            .or_else(|| uint(ms, "Height")),
    ) else {
        return Vec::new();
    };
    let fps = video
        .and_then(|v| num(v, "RealFrameRate").or_else(|| num(v, "AverageFrameRate")))
        .unwrap_or(30.0);
    let file = video
        .and_then(|v| num(v, "BitRate"))
        .or_else(|| num(ms, "Bitrate"))
        .map(|b| b as u64);
    let server = if is_emby(item) {
        transcode::EMBY
    } else {
        transcode::JELLYFIN
    };
    server
        .choices(width, height, fps, file)
        .into_iter()
        .map(|c| TranscodeTarget {
            id: format!("{source}/{}x{}/{}", c.width, c.height, c.bitrate),
            label: transcode::height_label(Some(c.height)),
            height: Some(c.height),
            bitrate: Some(c.bitrate),
            automatic: c.automatic,
            seekable: true,
        })
        .collect()
}

/// The subtitles in a transcode: the server's number for them, and the codec
/// they are asked for in.
type Embedded<'a> = (&'a str, &'a str);

/// What a server is asked to put subtitles `s` into a transcode as: what they
/// are, or SRT for text Matroska has no place for. `None` when they can't be
/// in one: teletext and captions inside the picture.
fn embedded_codec(s: &Value) -> Option<String> {
    let codec = text(s, "Codec")?.to_ascii_lowercase();
    match codec.as_str() {
        "subrip" | "srt" | "ass" | "ssa" | "pgssub" | "dvdsub" | "dvbsub" => Some(codec),
        _ if codec.starts_with("eia") || codec.starts_with("cea") => None,
        _ => (boolean(s, "IsTextSubtitleStream") == Some(true)).then(|| "srt".into()),
    }
}

/// What subtitles `number` of media source `ms` are asked for in.
fn subtitle_codec(ms: &Value, number: &str) -> Result<String> {
    array(ms, "MediaStreams")
        .iter()
        .find(|s| text(s, "Index").as_deref() == Some(number))
        .and_then(embedded_codec)
        .ok_or_else(|| Error::NotFound(format!("subtitles {number}")))
}

/// The audio and subtitle tracks in media source `ms`' file. Each `id` is
/// the server's number for it, which isn't its place in the file (`index`):
/// Jellyfin numbers the subtitle files beside a video before what is in it.
pub(crate) fn tracks_of(ms: &Value) -> Vec<PlaybackTrack> {
    let streams = array(ms, "MediaStreams");
    let beside = |s: &&Value| boolean(s, "IsExternal") == Some(true);
    // From 0, which `uint` reads as absent.
    let number_of = |s: &Value| num(s, "Index").map(|n| n.max(0.0) as usize);
    streams
        .iter()
        .filter(|s| !beside(s))
        .filter_map(|s| {
            let subtitle = match text(s, "Type")?.as_str() {
                "Audio" => false,
                "Subtitle" if embedded_codec(s).is_some() => true,
                _ => return None,
            };
            let number = number_of(s)?;
            let before = streams
                .iter()
                .filter(beside)
                .filter(|s| number_of(s).is_some_and(|n| n < number))
                .count();
            Some(PlaybackTrack {
                id: number.to_string(),
                index: number.checked_sub(before),
                location: None,
                subtitle,
                title: text(s, "Title").unwrap_or_default(),
                language: text(s, "Language"),
                // As FFmpeg names them, which names the file's own.
                codec: match text(s, "Codec").unwrap_or_default().as_str() {
                    "PGSSUB" => "hdmv_pgs_subtitle".into(),
                    "DVDSUB" => "dvd_subtitle".into(),
                    "DVBSUB" => "dvb_subtitle".into(),
                    codec => codec.into(),
                },
                channels: uint(s, "Channels").unwrap_or(0),
                forced: boolean(s, "IsForced") == Some(true),
                hearing_impaired: boolean(s, "IsHearingImpaired") == Some(true),
                selected: boolean(s, "IsDefault") == Some(true),
            })
        })
        .collect()
}

/// A transcode id's media source, width, height and bitrate.
pub(crate) fn parse_transcode_id(id: &str) -> Option<(&str, u32, u32, u64)> {
    let (rest, bitrate) = id.rsplit_once('/')?;
    let (source, size) = rest.rsplit_once('/')?;
    let (w, h) = size.split_once('x')?;
    Some((
        source,
        w.parse().ok()?,
        h.parse().ok()?,
        bitrate.parse().ok()?,
    ))
}

/// The address of item `item`'s media source `source` encoded at most
/// `width` x `height` from `start` seconds: HEVC when the server encodes it
/// (an admin's choice), else H.264, with audio track `audio` ([`tracks_of`]),
/// or the server's choice, and all of its `channels` where the server sends
/// that many. Neither is copied from the file, so the picture and sound both
/// begin at `start`. It is MPEG-TS, or Matroska with subtitles in it, which
/// MPEG-TS has no place for; those are copied, as text the viewer's own way of
/// showing it applies to.
#[allow(clippy::too_many_arguments)]
pub(crate) fn transcode_url(
    base: &str,
    item: &str,
    source: &str,
    (width, height, bitrate): (u32, u32, u64),
    start: f64,
    audio: Option<&str>,
    channels: u32,
    subtitles: Option<Embedded>,
    session: &str,
    device: &str,
    token: &str,
) -> String {
    let container = if subtitles.is_some() { "mkv" } else { "ts" };
    // Emby sends no more than 5.1 in any codec.
    let channels = if is_emby(item) { 6 } else { channels };
    let codec = transcode::audio_codec(channels);
    let (channels, audio_bitrate) = if channels >= 8 {
        (8, 512_000)
    } else {
        (6, 384_000)
    };
    let mut url = format!(
        "{base}/Videos/{}/stream.{container}?MediaSourceId={}&DeviceId={}&PlaySessionId={session}\
         &VideoCodec=hevc,h264&AudioCodec={codec}&MaxWidth={width}&MaxHeight={height}\
         &VideoBitrate={bitrate}&AudioBitrate={audio_bitrate}\
         &TranscodingMaxAudioChannels={channels}\
         &AllowVideoStreamCopy=false&AllowAudioStreamCopy=false&StartTimeTicks={}",
        encode_form_value(item),
        encode_form_value(source),
        encode_form_value(device),
        seconds_to_ticks(start.max(0.0)),
    );
    if let Some(audio) = audio {
        url.push_str(&format!("&AudioStreamIndex={}", encode_form_value(audio)));
    }
    if let Some((number, codec)) = subtitles {
        url.push_str(&format!(
            "&SubtitleStreamIndex={}&SubtitleMethod=Embed&SubtitleCodec={}",
            encode_form_value(number),
            encode_form_value(codec)
        ));
    }
    if !token.is_empty() {
        url.push_str(&format!("&api_key={token}"));
    }
    url
}

/// Parses the access token and user ID from a `/Users/AuthenticateByName` response.
pub(crate) fn parse_auth_response(v: &Value, url: &str) -> Result<(String, String)> {
    let access_token = text(v, "AccessToken")
        .or_else(|| text(v, "Token"))
        .or_else(|| text(v, "AuthenticationToken"))
        .ok_or_else(|| Error::invalid(url, "missing AccessToken in auth response"))?;
    let user_id = get(v, "User")
        .and_then(|u| text(u, "Id"))
        .or_else(|| text(v, "UserId"))
        .or_else(|| get(v, "SessionInfo").and_then(|s| text(s, "UserId")))
        .ok_or_else(|| Error::invalid(url, "missing User.Id in auth response"))?;
    Ok((access_token, user_id))
}

/// Parses the code and secret from a `/QuickConnect/Initiate` response.
pub(crate) fn parse_quick_connect_initiate(v: &Value, url: &str) -> Result<QuickConnectState> {
    let code =
        text(v, "Code").ok_or_else(|| Error::invalid(url, "missing Code in initiate response"))?;
    let secret = text(v, "Secret")
        .ok_or_else(|| Error::invalid(url, "missing Secret in initiate response"))?;
    Ok(QuickConnectState { code, secret })
}

/// Parses authentication status and credentials from a `/QuickConnect/Connect` response.
pub(crate) fn parse_quick_connect_connect(v: &Value) -> (bool, Option<String>, Option<String>) {
    let authenticated = boolean(v, "Authenticated").unwrap_or(false);
    let auth_res = get(v, "AuthenticationResult");
    let token = auth_res
        .and_then(|ar| text(ar, "AccessToken").or_else(|| text(ar, "AuthenticationToken")))
        .or_else(|| text(v, "AccessToken"))
        .or_else(|| text(v, "AuthenticationToken"))
        .or_else(|| text(v, "Token"));
    let user_id = auth_res
        .and_then(|ar| text(ar, "UserId").or_else(|| get(ar, "User").and_then(|u| text(u, "Id"))))
        .or_else(|| text(v, "UserId"))
        .or_else(|| get(v, "User").and_then(|u| text(u, "Id")));
    (authenticated, token, user_id)
}

/// An item's primary image at card size. Its tag is in the address, so a
/// changed image has a new one.
fn primary_image(base_url: &str, id: &str, item: &Value) -> String {
    let mut url = format!("{base_url}/Items/{id}/Images/Primary?maxWidth=480&quality=80");
    if let Some(tag) = get(item, "ImageTags").and_then(|t| text(t, "Primary")) {
        url += &format!("&tag={}", encode_form_value(&tag));
    }
    url
}

/// Converts an item from `/Users/{userId}/Views` into a directory [`Entry`].
pub(crate) fn parse_views(v: &Value, base_url: &str) -> Vec<Entry> {
    array(v, "Items")
        .iter()
        .filter_map(|item| {
            let id = text(item, "Id")?;
            let name = text(item, "Name").unwrap_or_default();
            let mut e = dir_entry(&name, encode_location(base_url, "view", &id), None);
            e.thumbnail_url = Some(primary_image(base_url, &id, item));
            e.modified = text(item, "DateCreated").and_then(|d| crate::timeutil::parse_iso8601(&d));
            Some(e)
        })
        .collect()
}

/// Converts a MediaBrowser item JSON object into an [`Entry`].
pub(crate) fn item_to_entry(v: &Value, base_url: &str) -> Option<Entry> {
    let item_type = text(v, "Type")?;
    let id = text(v, "Id")?;
    let name = text(v, "Name").unwrap_or_default();
    match item_type.as_str() {
        // A music or photo library, as the Folders library lists them all.
        "CollectionFolder" if !catalog::holds_video(text(v, "CollectionType").as_deref()) => None,
        // A home videos folder with a photo in it is a photo album, its
        // videos inside.
        "CollectionFolder" | "Folder" | "Series" | "Season" | "BoxSet" | "PhotoAlbum" => {
            let mut e = dir_entry(&name, encode_location(base_url, "folder", &id), None);
            e.thumbnail_url = Some(primary_image(base_url, &id, v));
            e.modified = text(v, "DateCreated").and_then(|d| crate::timeutil::parse_iso8601(&d));
            Some(e)
        }
        "UserView" => {
            let mut e = dir_entry(&name, encode_location(base_url, "view", &id), None);
            e.thumbnail_url = Some(primary_image(base_url, &id, v));
            e.modified = text(v, "DateCreated").and_then(|d| crate::timeutil::parse_iso8601(&d));
            Some(e)
        }
        "Movie" | "Video" | "Episode" | "MusicVideo" => {
            let location = encode_location(base_url, "item", &id);
            let mut e = Entry::new(&name, location, EntryKind::Video);
            e.duration = num(v, "RunTimeTicks").map(ticks_to_seconds);
            e.size = array(v, "MediaSources")
                .first()
                .and_then(|m| num(m, "Size"))
                .filter(|s| *s > 0.0)
                .map(|s| s as u64);
            // The 16:9 art Jellyfin's own rows show, as the library keeps it
            // wherever the video was started from.
            e.thumbnail_url =
                catalog::parse_item(v, base_url).and_then(|i| i.landscape.or(i.poster));
            e.modified = text(v, "DateCreated").and_then(|d| crate::timeutil::parse_iso8601(&d));
            let path = text(v, "Path").unwrap_or_default();
            e.format = detect_from_name(&path)
                .or_else(|| detect_from_name(&name))
                .or_else(|| video_3d_format(v));
            if let Some(user) = get(v, "UserData") {
                let at = num(user, "PlaybackPositionTicks").map_or(0.0, ticks_to_seconds);
                e.progress = Some(match e.duration.filter(|d| *d > 0.0) {
                    Some(d) => (at / d).clamp(0.0, 1.0) as f32,
                    None => 0.0,
                });
                e.played = boolean(user, "Played").unwrap_or(false);
            }
            Some(e)
        }
        _ => None,
    }
}

fn provider_id(item: &Value, provider: &str) -> Option<u64> {
    let ids = get(item, "ProviderIds")?;
    let (key, _) = ids
        .as_object()?
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(provider))?;
    text(ids, key).and_then(|id| external_id(&id))
}

fn source_media_identity(item: &Value, version: Option<&Value>) -> MediaIdentity {
    let kind = match text(item, "Type").as_deref() {
        Some("Movie") => Some(MediaKind::Movie),
        Some("Episode") => Some(MediaKind::Episode),
        _ => None,
    };
    let coordinate = |key| {
        text(item, key)
            .filter(|_| kind == Some(MediaKind::Episode))?
            .parse()
            .ok()
    };
    let release = match version {
        Some(version) => text(version, "Path"),
        None => text(item, "Path"),
    };
    MediaIdentity {
        title: text(item, "Name").and_then(|name| display_title(&name)),
        year: uint(item, "ProductionYear"),
        kind,
        series_title: text(item, "SeriesName").and_then(|name| display_title(&name)),
        season: coordinate("ParentIndexNumber"),
        episode: coordinate("IndexNumber"),
        imdb_id: provider_id(item, "imdb"),
        tmdb_id: provider_id(item, "tmdb"),
        release_basename: release.and_then(|name| release_basename(&name)),
        ..Default::default()
    }
}

/// Parses 3D video layout from Jellyfin / Emby item or stream metadata.
fn video_3d_format(v: &Value) -> Option<VideoFormat> {
    let mode = text(v, "Video3DFormat").or_else(|| {
        array(v, "MediaStreams")
            .iter()
            .find(|s| text(s, "Type").as_deref() == Some("Video"))
            .and_then(|s| text(s, "Video3DFormat"))
    })?;
    let stereo = match mode.to_ascii_lowercase().as_str() {
        "halfsidebyside" | "hsbs" => StereoLayout::HalfSideBySide,
        "fullsidebyside" | "fsbs" | "sidebyside" => StereoLayout::SideBySide,
        "halftopandbottom" | "halfoverunder" | "hou" | "htb" => StereoLayout::HalfTopBottom,
        "fulltopandbottom" | "fulloverunder" | "fou" | "ftb" | "topandbottom" => {
            StereoLayout::TopBottom
        }
        _ => return None,
    };
    Some(VideoFormat::new(Projection::Flat, stereo))
}

/// Parses an items listing response from `/Users/{userId}/Items`.
pub(crate) fn parse_items(v: &Value, base_url: &str) -> Vec<Entry> {
    array(v, "Items")
        .iter()
        .filter_map(|item| item_to_entry(item, base_url))
        .collect()
}

/// Populates an entry with media stream details, format, and chapter markers.
pub(crate) fn apply_item_details(
    entry: &mut Entry,
    v: &Value,
    base_url: &str,
    item_id: &str,
    chosen: Option<&str>,
    max_height: Option<u32>,
) {
    // Named as the server names it: an entry made from the library may
    // know no more than the address.
    if let Some(item) = catalog::parse_item(v, base_url).filter(|i| !i.name.trim().is_empty()) {
        entry.name = item.name_opened_as(&entry.name);
    }
    entry.ids = source_media_identity(v, None).ids();
    if let Some(ticks) = num(v, "RunTimeTicks") {
        entry.duration = Some(ticks_to_seconds(ticks));
    }
    if let Some(overview) = text(v, "Overview").filter(|o| !o.trim().is_empty()) {
        entry.description = Some(overview);
    }
    let tags = catalog::tag_names(v);
    if !tags.is_empty() {
        entry.tags = tags;
    }
    if let Some(user) = get(v, "UserData") {
        entry.resume = Some(
            num(user, "PlaybackPositionTicks")
                .filter(|t| *t > 0.0)
                .map_or(0.0, ticks_to_seconds),
        );
        entry.last_played = catalog::last_played(user);
    }

    let media_sources = array(v, "MediaSources");
    let ms = pick_media_source(media_sources, chosen, max_height).or_else(|| media_sources.first());

    // Versions differ in format and are adjusted apart: each is its own video.
    if media_sources.len() > 1
        && let Some(id) = ms.and_then(|m| text(m, "Id"))
    {
        entry.location = encode_version_location(base_url, item_id, &id);
        entry.size = None;
        // The listing's guess came from the first version's file.
        entry.format = None;
    }

    if let Some(ms) = ms {
        if entry.size.is_none() {
            entry.size = num(ms, "Size").filter(|s| *s > 0.0).map(|s| s as u64);
        }
        let media_source_id = text(ms, "Id").unwrap_or_else(|| item_id.to_string());
        // Embedded subtitles come with the file (it streams as is); the
        // server only has to hand over the ones beside it. Asking it for an
        // embedded one makes it extract that from the whole file first,
        // which can take minutes.
        for stream in array(ms, "MediaStreams") {
            if text(stream, "Type").as_deref() != Some("Subtitle")
                || boolean(stream, "IsExternal") != Some(true)
            {
                continue;
            }
            let codec = text(stream, "Codec").unwrap_or_else(|| "srt".to_string());
            let index = num(stream, "Index").map(|n| n as u32).unwrap_or(0);
            let location = format!(
                "{base_url}/Videos/{item_id}/{media_source_id}/Subtitles/{index}/Stream.{codec}"
            );
            let mut file = crate::sidecar::subtitle_file(&location, "");
            // The address names every file `Stream.<codec>`; without its own
            // file name or title the player labels it by language and format.
            file.name = text(stream, "Path")
                .map(|p| crate::urlutil::last_segment(&p))
                .or_else(|| text(stream, "Title"))
                .unwrap_or_default();
            let mut tag = text(stream, "Language").unwrap_or_default();
            for (flag, word) in [("IsForced", ".forced"), ("IsHearingImpaired", ".sdh")] {
                if boolean(stream, flag) == Some(true) {
                    tag.push_str(word);
                }
            }
            file.language = Some(tag).filter(|t| !t.is_empty());
            entry.subtitles.push(file);
        }
    }

    let path = ms.and_then(|m| text(m, "Path")).or_else(|| text(v, "Path"));
    if let Some(p) = path
        && let Some(fmt) = detect_from_name(&p)
    {
        entry.format = Some(fmt);
    }
    if entry.format.is_none() {
        entry.format = detect_from_name(&entry.name);
    }
    if entry.format.is_none() {
        entry.format = ms.and_then(video_3d_format).or_else(|| video_3d_format(v));
    }

    let chapters = array(v, "Chapters");
    for ch in chapters {
        // Emby's intro and credits markers are chapters too.
        if text(ch, "MarkerType").is_some_and(|t| t != "Chapter") {
            continue;
        }
        let name = text(ch, "Name").unwrap_or_default();
        if let Some(ticks) = num(ch, "StartPositionTicks") {
            entry.markers.push((ticks_to_seconds(ticks), name));
        }
    }
    entry.segments = emby_segments(chapters);
}

/// The intro and credits of Emby's marker chapters: an intro from its start
/// marker to its end, the credits from theirs to the end of the video.
fn emby_segments(chapters: &[Value]) -> Vec<Segment> {
    let at = |kind: &str| {
        chapters
            .iter()
            .filter(|c| text(c, "MarkerType").as_deref() == Some(kind))
            .find_map(|c| num(c, "StartPositionTicks").map(ticks_to_seconds))
    };
    let mut segments = Vec::new();
    if let (Some(start), Some(end)) = (at("IntroStart"), at("IntroEnd")) {
        segments.push(Segment {
            kind: SegmentKind::Intro,
            start,
            end: Some(end),
        });
    }
    if let Some(start) = at("CreditsStart") {
        segments.push(Segment {
            kind: SegmentKind::Credits,
            start,
            end: None,
        });
    }
    Segment::tidy(&mut segments);
    segments
}

/// The intro and credits of Jellyfin's media segments: its Outro is the
/// credits.
fn jellyfin_segments(v: &Value) -> Vec<Segment> {
    let mut segments: Vec<Segment> = array(v, "Items")
        .iter()
        .filter_map(|s| {
            let kind = match text(s, "Type")?.as_str() {
                "Intro" => SegmentKind::Intro,
                "Recap" => SegmentKind::Recap,
                "Outro" => SegmentKind::Credits,
                _ => return None,
            };
            Some(Segment {
                kind,
                start: ticks_to_seconds(num(s, "StartTicks")?),
                end: Some(ticks_to_seconds(num(s, "EndTicks")?)),
            })
        })
        .collect();
    Segment::tidy(&mut segments);
    segments
}

/// What our own Folders library has for an ID; a server's are numbers or
/// GUIDs.
const FOLDERS_LIBRARY: &str = "folders";

/// A Jellyfin or Emby media server browsed via the MediaBrowser REST API.
pub struct MediaBrowserSource {
    id: String,
    /// The device id of the profile it was made for, which it may outlive.
    device: String,
    name: String,
    base_url: String,
    credentials: Option<Credentials>,
    insecure_tls: bool,
    parallel_downloads: bool,
    /// Show a Folders library of our own, unless the server has one.
    folders_library: bool,
    max_height: Option<u32>,
    auth: Mutex<Option<AuthState>>,
    sign_in: SignIn,
    parents: Mutex<HashMap<String, String>>,
    /// The server's tags and when they were read.
    tags: Mutex<Option<(Instant, Vec<String>)>>,
    /// The version chosen for an item (item id to media source id), kept
    /// while the app runs.
    versions: Mutex<HashMap<String, String>>,
    /// Per-item `CanDelete` cached from server listings and details.
    deletable: Mutex<HashMap<String, bool>>,
    /// Per-item `CanDownload`, cached the same way: false when the user
    /// may not download.
    downloadable: Mutex<HashMap<String, bool>>,
    /// The play session of the transcode the server is encoding for us.
    encoding: Arc<Mutex<Option<String>>>,
    /// The server has no media segments (Emby, Jellyfin before 10.10).
    no_segments: AtomicBool,
}

/// Authentication and session state for an active server connection.
struct AuthState {
    user_id: String,
    #[allow(dead_code)]
    access_token: String,
    #[allow(dead_code)]
    server_name: String,
    client: HttpClient,
}

impl fmt::Debug for AuthState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthState")
            .field("user_id", &self.user_id)
            .field("access_token", &"***")
            .field("server_name", &self.server_name)
            .finish_non_exhaustive()
    }
}

/// Quick Connect pairing state returned by [`MediaBrowserSource::quick_connect_initiate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickConnectState {
    /// 6-digit code to display to the user for pairing on another device.
    pub code: String,
    /// Secret used to poll for authorization.
    pub secret: String,
}

impl MediaBrowserSource {
    fn stable_asset(&self, location: &str) -> Option<String> {
        let mut url = url::Url::parse(location).ok()?;
        let pairs: Vec<_> = url
            .query_pairs()
            .filter(|(key, _)| {
                !matches!(
                    key.to_ascii_lowercase().as_str(),
                    "api_key" | "access_token" | "token" | "x-emby-token"
                )
            })
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        url.set_query(None);
        if !pairs.is_empty() {
            url.query_pairs_mut().extend_pairs(pairs);
        }
        let relative = crate::location::relative_url(&self.base_url, url.as_str())?;
        Some(crate::location::encode(&self.id, "mb-asset", &relative))
    }

    fn stable_entry(&self, entry: &mut Entry) {
        if let Some(location) = self.canonical_location(&entry.location) {
            entry.location = location;
        }
        if let Some(url) = entry.thumbnail_url.as_mut()
            && let Some(stable) = self.stable_asset(url)
        {
            *url = stable;
        }
        for subtitle in &mut entry.subtitles {
            if let Some(stable) = self.stable_asset(&subtitle.location) {
                subtitle.location = stable;
            }
        }
        for script in &mut entry.scripts {
            if let Some(stable) = self.stable_asset(script) {
                *script = stable;
            }
        }
    }

    /// Restores a source-owned item reference to the adapter's internal form.
    /// The embedded owner is checked before any server request is made.
    fn resolved_location(&self, location: &str) -> Result<String> {
        if !crate::is_source_location(location) {
            return Ok(location.to_string());
        }
        let reference = crate::location::decode(location)
            .filter(|reference| reference.source_id == self.id && reference.kind == "mb")
            .ok_or_else(|| Error::invalid(location, "not an item of this MediaBrowser source"))?;
        let restored = format!("mb:{}#{}", self.base_url, reference.key);
        if decode_location(&restored).is_none() {
            return Err(Error::invalid(
                location,
                "invalid MediaBrowser item reference",
            ));
        }
        Ok(restored)
    }

    /// Creates a new MediaBrowser (Jellyfin/Emby) source from configuration.
    pub fn new(config: &MediaBrowserConfig) -> Result<Self> {
        let base_url = config.url.trim_end_matches('/').to_string();
        if !crate::urlutil::is_http_url(&base_url) {
            return Err(Error::invalid(
                &config.url,
                "expected an http:// or https:// MediaBrowser URL",
            ));
        }
        let device = device_id();
        let auth = if let (Some(token), Some(uid)) = (&config.access_token, &config.user_id) {
            let authed_header = mediabrowser_header(&device, Some(token));
            let opts = HttpOptions {
                insecure_tls: config.insecure_tls,
                cache: crate::cache::CacheOptions::for_downloads(config.parallel_downloads),
                ..HttpOptions::default()
            };
            let authed_client = HttpClient::new_with_header(opts, &authed_header, &base_url);
            Some(AuthState {
                user_id: uid.clone(),
                access_token: token.clone(),
                server_name: config.name.clone(),
                client: authed_client,
            })
        } else {
            None
        };
        Ok(MediaBrowserSource {
            id: config.id.clone(),
            device,
            name: config.name.clone(),
            base_url,
            credentials: config.credentials.clone(),
            insecure_tls: config.insecure_tls,
            parallel_downloads: config.parallel_downloads,
            folders_library: config.folders_library,
            max_height: config.max_height,
            auth: Mutex::new(auth),
            sign_in: SignIn::default(),
            parents: Mutex::new(HashMap::new()),
            tags: Mutex::new(None),
            versions: Mutex::new(HashMap::new()),
            deletable: Mutex::new(HashMap::new()),
            downloadable: Mutex::new(HashMap::new()),
            encoding: Arc::default(),
            no_segments: AtomicBool::new(false),
        })
    }

    pub(crate) fn record_deletable(&self, id: &str, can_delete: bool) {
        if id.is_empty() {
            return;
        }
        let mut cache = lock(&self.deletable);
        if cache.len() >= 4096 {
            cache.clear();
        }
        cache.insert(id.to_string(), can_delete);
    }

    pub(crate) fn record_downloadable(&self, id: &str, can_download: bool) {
        if id.is_empty() {
            return;
        }
        let mut cache = lock(&self.downloadable);
        if cache.len() >= 4096 {
            cache.clear();
        }
        cache.insert(id.to_string(), can_download);
    }

    fn delete_item_by_id(&self, id: &str) -> Result<()> {
        let path = format!("/Items/{}", encode_form_value(id));
        self.api_send("DELETE", &path, None, false)?;
        lock(&self.deletable).remove(id);
        Ok(())
    }

    /// The media source of `location` that plays: the version it names,
    /// the one chosen, else the tallest that fits the maximum height.
    fn playing_version(&self, location: &str, item: &Value) -> Option<Value> {
        let location = self.resolved_location(location).ok()?;
        let location = location.as_str();
        let id = text(item, "Id").unwrap_or_default();
        let chosen = location_version(location)
            .map(str::to_string)
            .or_else(|| self.chosen_version(&id));
        pick_media_source(
            array(item, "MediaSources"),
            chosen.as_deref(),
            self.max_height,
        )
        .cloned()
    }

    /// The item at `location` with its media sources.
    fn with_media_sources(&self, location: &str) -> Result<Value> {
        let id = item_id(&self.resolved_location(location)?)?;
        let (_, user) = self.client()?;
        self.api_get_json(&format!("/Users/{user}/Items/{id}?Fields=MediaSources"))
    }

    /// Stops the encode the server is running for us, then asks for this
    /// one, with `watch`'s tracks. Dropping the stream stops its encode: Emby
    /// otherwise encodes on to the end, Jellyfin for a while.
    fn transcode(
        &self,
        location: &str,
        id: &str,
        start: f64,
        watch: Option<&WatchSession>,
    ) -> Result<Arc<dyn ByteSource>> {
        let resolved = self.resolved_location(location)?;
        let location = resolved.as_str();
        let item = item_id(location)?;
        let (source, width, height, bitrate) = parse_transcode_id(id)
            .ok_or_else(|| Error::invalid(location, format!("no transcode {id}")))?;
        let media = self.with_media_sources(location)?;
        let media = array(&media, "MediaSources")
            .iter()
            .find(|ms| text(ms, "Id").as_deref() == Some(source))
            .ok_or_else(|| Error::NotFound(format!("version {source}")))?;
        let audio = watch.and_then(|w| w.audio_stream.as_deref());
        let channels = tracks_of(media)
            .iter()
            .find(|t| !t.subtitle && audio.map_or(t.selected, |id| t.id == id))
            .map_or(0, |t| t.channels);
        let subtitles = match watch.and_then(|w| w.subtitle_stream.as_deref()) {
            Some(number) => Some((number, subtitle_codec(media, number)?)),
            None => None,
        };
        let (client, _) = self.client()?;
        let session = crate::watch::session_id();
        if let Some(before) = lock(&self.encoding).replace(session.clone()) {
            Self::stop_encoding(&client, &self.base_url, &self.device, &before);
        }
        let token = self.auth_credentials().map(|(t, _)| t).unwrap_or_default();
        let url = transcode_url(
            &self.base_url,
            &item,
            source,
            (width, height, bitrate),
            start,
            audio,
            channels,
            subtitles
                .as_ref()
                .map(|(number, codec)| (*number, codec.as_str())),
            &session,
            &self.device,
            &token,
        );
        log::info!(
            "{}: transcode {width}x{height} at {:.1} Mbit/s from {start:.1} s",
            self.name,
            bitrate as f64 / 1e6
        );
        let body = client.get_stream(&url)?;
        let (base, encoding) = (self.base_url.clone(), self.encoding.clone());
        let device = self.device.clone();
        let stop = move || {
            {
                let mut playing = lock(&encoding);
                if playing.as_deref() == Some(session.as_str()) {
                    *playing = None;
                }
            }
            Self::stop_encoding(&client, &base, &device, &session);
        };
        Ok(Streamed::wrap(body, redact(&url), Some(Box::new(stop))))
    }

    /// Tells the server to stop the encode of play session `session`.
    fn stop_encoding(client: &HttpClient, base: &str, device: &str, session: &str) {
        let url = format!(
            "{base}/Videos/ActiveEncodings?DeviceId={}&PlaySessionId={session}",
            encode_form_value(device)
        );
        match client.request("DELETE", &url, &[], None, 64 << 10) {
            Ok(r) if r.status < 300 || r.status == 404 => {}
            Ok(r) => log::warn!("stopping transcode {session}: HTTP {}", r.status),
            Err(e) => log::warn!("stopping transcode {session}: {e}"),
        }
    }

    /// Plays the video at `location` from the media source `version` from
    /// now on (subtitles included); `None` goes back to the tallest that
    /// fits the maximum height.
    pub fn set_version(&self, location: &str, version: Option<&str>) {
        let Ok(location) = self.resolved_location(location) else {
            return;
        };
        let location = location.as_str();
        let Ok(id) = item_id(location) else {
            return;
        };
        let mut versions = lock(&self.versions);
        match version {
            Some(v) => versions.insert(id, v.to_string()),
            None => versions.remove(&id),
        };
    }

    /// The version chosen for the item `id`.
    fn chosen_version(&self, id: &str) -> Option<String> {
        lock(&self.versions).get(id).cloned()
    }

    /// Authenticates with the server using configured credentials, storing the session token.
    fn authenticate(&self) -> Result<()> {
        let creds = self
            .credentials
            .as_ref()
            .ok_or_else(|| Error::SignedOut(redact(&self.base_url)))?;
        let opts = HttpOptions {
            insecure_tls: self.insecure_tls,
            cache: crate::cache::CacheOptions::for_downloads(self.parallel_downloads),
            ..HttpOptions::default()
        };
        let unauthed_client = HttpClient::new(opts.clone(), None);
        let auth_url = format!("{}/Users/AuthenticateByName", self.base_url);
        let auth_header = mediabrowser_header(&self.device, None);
        let body = serde_json::to_vec(&serde_json::json!({
            "Username": creds.username,
            "Pw": creds.password,
            "Password": creds.password,
        }))
        .map_err(|e| Error::invalid(&auth_url, e.to_string()))?;

        let reply = unauthed_client.request(
            "POST",
            &auth_url,
            &[
                ("Authorization", &auth_header),
                ("X-Emby-Authorization", &auth_header),
                ("Accept", "application/json"),
                ("Content-Type", "application/json"),
            ],
            Some(&body),
            JSON_LIMIT,
        )?;
        if matches!(reply.status, 401 | 403) {
            self.sign_in.stop();
            return Err(Error::SignInRefused(redact(&self.base_url)));
        }
        let reply = reply.error_for_status(&auth_url)?;
        self.sign_in.accepted();

        let v: Value = serde_json::from_slice(&reply.body)
            .map_err(|e| Error::invalid(&auth_url, format!("invalid JSON: {e}")))?;
        let (access_token, user_id) = parse_auth_response(&v, &auth_url)?;

        let info_url = format!("{}/System/Info/Public", self.base_url);
        let server_name = unauthed_client
            .request(
                "GET",
                &info_url,
                &[
                    ("Authorization", &auth_header),
                    ("X-Emby-Authorization", &auth_header),
                    ("Accept", "application/json"),
                ],
                None,
                JSON_LIMIT,
            )
            .ok()
            .and_then(|r| serde_json::from_slice::<Value>(&r.body).ok())
            .and_then(|info| text(&info, "ProductName"))
            .unwrap_or_else(|| "MediaBrowser Server".to_string());

        let authed_header = mediabrowser_header(&self.device, Some(&access_token));
        let authed_client = HttpClient::new_with_header(opts, &authed_header, &self.base_url);

        let mut auth = lock(&self.auth);
        *auth = Some(AuthState {
            user_id,
            access_token,
            server_name,
            client: authed_client,
        });

        Ok(())
    }

    /// Returns an authenticated HTTP client and current user ID, authenticating lazily if needed.
    fn client(&self) -> Result<(HttpClient, String)> {
        let signed_in = || {
            lock(&self.auth)
                .as_ref()
                .map(|state| (state.client.clone(), state.user_id.clone()))
        };
        if let Some(client) = signed_in() {
            return Ok(client);
        }
        let _turn = self.sign_in.begin(&redact(&self.base_url))?;
        // Another thread may have had the turn before.
        if let Some(client) = signed_in() {
            return Ok(client);
        }
        self.authenticate()?;
        signed_in().ok_or_else(|| Error::Auth(redact(&self.base_url)))
    }

    /// Sends an authenticated API request with automatic single retry on 401.
    fn api_request(
        &self,
        method: &str,
        path_and_query: &str,
        body: Option<&[u8]>,
    ) -> Result<HttpReply> {
        self.api_send(method, path_and_query, body, true)
    }

    fn api_send(
        &self,
        method: &str,
        path_and_query: &str,
        body: Option<&[u8]>,
        retry_status: bool,
    ) -> Result<HttpReply> {
        let (client, _) = self.client()?;
        let url = format!("{}{}", self.base_url, path_and_query);
        let headers: &[(&str, &str)] = if body.is_some() {
            &[
                ("Content-Type", "application/json"),
                ("Accept", "application/json"),
            ]
        } else {
            &[("Accept", "application/json")]
        };
        let send = |client: &HttpClient| {
            if retry_status {
                client.request(method, &url, headers, body, JSON_LIMIT)
            } else {
                client.request_no_status_retry(method, &url, headers, body, JSON_LIMIT)
            }
        };
        let reply = send(&client)?;
        if reply.status == 401 {
            log::debug!("MediaBrowser 401 at {}, re-authenticating", redact(&url));
            {
                let mut auth = lock(&self.auth);
                *auth = None;
            }
            if self.credentials.is_none() {
                return Err(Error::SignedOut(redact(&self.base_url)));
            }
            self.sign_in.expired();
            let (client, _) = self.client()?;
            let reply = send(&client)?;
            return reply.error_for_status(&url);
        }
        reply.error_for_status(&url)
    }

    /// Item `id`'s intro and credits from Jellyfin's media segments (10.10
    /// on), none where the server has none: older ones and Emby answer 404,
    /// and from then on aren't asked.
    fn media_segments(&self, id: &str) -> Vec<Segment> {
        if self.no_segments.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let path = format!(
            "/MediaSegments/{}?includeSegmentTypes=Intro&includeSegmentTypes=Recap&includeSegmentTypes=Outro",
            encode_form_value(id)
        );
        match self.api_get_json(&path) {
            Ok(v) => jellyfin_segments(&v),
            Err(e) => {
                if matches!(e, Error::NotFound(_)) {
                    self.no_segments.store(true, Ordering::Relaxed);
                }
                log::debug!("media segments of {id} on {}: {e}", self.name);
                Vec::new()
            }
        }
    }

    /// Sends an authenticated GET request and parses the body as JSON.
    fn api_get_json(&self, path_and_query: &str) -> Result<Value> {
        let reply = self.api_request("GET", path_and_query, None)?;
        let url = format!("{}{}", self.base_url, path_and_query);
        serde_json::from_slice(&reply.body)
            .map_err(|e| Error::invalid(&url, format!("invalid JSON: {e}")))
    }

    /// Sends an authenticated POST request with a JSON body.
    fn api_post_json(&self, path: &str, body: &Value) -> Result<()> {
        let json_bytes =
            serde_json::to_vec(body).map_err(|e| Error::invalid(path, e.to_string()))?;
        self.api_request("POST", path, Some(&json_bytes))?;
        Ok(())
    }

    /// Checks if Quick Connect is enabled on the server.
    pub fn quick_connect_enabled(&self) -> Result<bool> {
        let opts = HttpOptions {
            insecure_tls: self.insecure_tls,
            cache: crate::cache::CacheOptions::for_downloads(self.parallel_downloads),
            ..HttpOptions::default()
        };
        let client = HttpClient::new(opts, None);
        let url = format!("{}/QuickConnect/Enabled", self.base_url);
        let reply = client.request("GET", &url, &[], None, JSON_LIMIT)?;
        if reply.status == 404 {
            return Ok(false);
        }
        let reply = reply.error_for_status(&url)?;
        let text = reply.text();
        Ok(text.trim().eq_ignore_ascii_case("true"))
    }

    /// Initiates Quick Connect, returning the code to display to the user.
    pub fn quick_connect_initiate(&self) -> Result<QuickConnectState> {
        let opts = HttpOptions {
            insecure_tls: self.insecure_tls,
            cache: crate::cache::CacheOptions::for_downloads(self.parallel_downloads),
            ..HttpOptions::default()
        };
        let client = HttpClient::new(opts, None);
        let url = format!("{}/QuickConnect/Initiate", self.base_url);
        let auth_header = mediabrowser_header(&self.device, None);
        let reply = client.request(
            "POST",
            &url,
            &[
                ("Authorization", &auth_header),
                ("X-Emby-Authorization", &auth_header),
                ("Accept", "application/json"),
                ("Content-Type", "application/json"),
            ],
            Some(b"{}"),
            JSON_LIMIT,
        )?;
        if reply.status == 404 {
            return Err(Error::Unsupported(
                "Quick Connect on this server (Emby has none): sign in with your \
                 user name and password"
                    .into(),
            ));
        }
        let reply = reply.error_for_status(&url)?;
        let v: Value = serde_json::from_slice(&reply.body)
            .map_err(|e| Error::invalid(&url, format!("invalid JSON: {e}")))?;
        parse_quick_connect_initiate(&v, &url)
    }

    /// Polls for Quick Connect authorization. Returns `Ok(Some((token, user_id)))` when authorized.
    pub fn quick_connect_poll_auth(&self, secret: &str) -> Result<Option<(String, String)>> {
        let opts = HttpOptions {
            insecure_tls: self.insecure_tls,
            cache: crate::cache::CacheOptions::for_downloads(self.parallel_downloads),
            ..HttpOptions::default()
        };
        let client = HttpClient::new(opts.clone(), None);
        let encoded_secret = encode_form_value(secret);
        let url = format!(
            "{}/QuickConnect/Connect?secret={encoded_secret}",
            self.base_url
        );
        let auth_header = mediabrowser_header(&self.device, None);
        let reply = client.request(
            "GET",
            &url,
            &[
                ("Authorization", &auth_header),
                ("X-Emby-Authorization", &auth_header),
                ("Accept", "application/json"),
            ],
            None,
            JSON_LIMIT,
        )?;
        let reply = reply.error_for_status(&url)?;
        let v: Value = serde_json::from_slice(&reply.body)
            .map_err(|e| Error::invalid(&url, format!("invalid JSON: {e}")))?;
        let (authenticated, token_opt, user_id_opt) = parse_quick_connect_connect(&v);
        if !authenticated {
            return Ok(None);
        }

        let (token, user_id) = if let Some(token) = token_opt {
            let uid = if let Some(uid) = user_id_opt {
                uid
            } else {
                let authed_header = mediabrowser_header(&self.device, Some(&token));
                let authed_client =
                    HttpClient::new_with_header(opts.clone(), &authed_header, &self.base_url);
                let me_url = format!("{}/Users/Me", self.base_url);
                authed_client
                    .request(
                        "GET",
                        &me_url,
                        &[
                            ("Authorization", &authed_header),
                            ("X-Emby-Authorization", &authed_header),
                            ("Accept", "application/json"),
                        ],
                        None,
                        JSON_LIMIT,
                    )
                    .ok()
                    .and_then(|r| serde_json::from_slice::<Value>(&r.body).ok())
                    .and_then(|me| text(&me, "Id"))
                    .unwrap_or_default()
            };
            (token, uid)
        } else {
            let qc_auth_url = format!("{}/Users/AuthenticateWithQuickConnect", self.base_url);
            let body = serde_json::to_vec(&serde_json::json!({
                "Secret": secret,
            }))
            .map_err(|e| Error::invalid(&qc_auth_url, e.to_string()))?;
            let reply = client
                .request(
                    "POST",
                    &qc_auth_url,
                    &[
                        ("Authorization", &auth_header),
                        ("X-Emby-Authorization", &auth_header),
                        ("Accept", "application/json"),
                        ("Content-Type", "application/json"),
                    ],
                    Some(&body),
                    JSON_LIMIT,
                )?
                .error_for_status(&qc_auth_url)?;
            let auth_v: Value = serde_json::from_slice(&reply.body)
                .map_err(|e| Error::invalid(&qc_auth_url, format!("invalid JSON: {e}")))?;
            parse_auth_response(&auth_v, &qc_auth_url)?
        };

        let authed_header = mediabrowser_header(&self.device, Some(&token));
        let authed_client = HttpClient::new_with_header(opts, &authed_header, &self.base_url);

        let info_url = format!("{}/System/Info/Public", self.base_url);
        let server_name = client
            .request(
                "GET",
                &info_url,
                &[
                    ("Authorization", &auth_header),
                    ("X-Emby-Authorization", &auth_header),
                    ("Accept", "application/json"),
                ],
                None,
                JSON_LIMIT,
            )
            .ok()
            .and_then(|r| serde_json::from_slice::<Value>(&r.body).ok())
            .and_then(|info| text(&info, "ProductName"))
            .unwrap_or_else(|| "MediaBrowser Server".to_string());

        let mut auth = lock(&self.auth);
        *auth = Some(AuthState {
            user_id: user_id.clone(),
            access_token: token.clone(),
            server_name,
            client: authed_client,
        });

        Ok(Some((token, user_id)))
    }

    /// Polls for Quick Connect authorization. Returns `true` when authorized.
    pub fn quick_connect_poll(&self, secret: &str) -> Result<bool> {
        Ok(self.quick_connect_poll_auth(secret)?.is_some())
    }

    /// Returns the current access token and user ID if authenticated.
    pub fn auth_credentials(&self) -> Option<(String, String)> {
        let auth = lock(&self.auth);
        auth.as_ref()
            .map(|a| (a.access_token.clone(), a.user_id.clone()))
    }
}

impl Source for MediaBrowserSource {
    fn id(&self) -> &str {
        &self.id
    }

    fn account_picture(&self) -> Result<Option<Vec<u8>>> {
        let (_, user) = self.client()?;
        let path = format!(
            "/Users/{}/Images/Primary?maxWidth=320",
            encode_form_value(&user)
        );
        match self.api_request("GET", &path, None) {
            Ok(reply) => Ok(Some(reply.body)),
            Err(Error::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> SourceKind {
        SourceKind::MediaBrowser
    }

    fn describe(&self) -> String {
        format!("MediaBrowser server {}", redact(&self.base_url))
    }

    /// The server's address, then the item's.
    fn display_location(&self, location: Option<&str>) -> Option<String> {
        let base = crate::urlutil::display_url(&self.base_url);
        crate::location::display_opaque(self, &base, location)
    }

    fn canonical_location(&self, location: &str) -> Option<String> {
        if crate::is_source_location(location) {
            let reference = crate::location::decode(location)?;
            return (reference.source_id == self.id
                && matches!(reference.kind.as_str(), "mb" | "mb-asset"))
            .then(|| crate::location::encode(&self.id, &reference.kind, &reference.key));
        }
        if let Some((_, key)) = location
            .strip_prefix("mb:")
            .and_then(|rest| rest.rsplit_once('#'))
            && decode_location(location).is_some()
        {
            return Some(crate::location::encode(&self.id, "mb", key));
        }
        // Older callers may have saved the direct-play URL rather than the
        // item's MediaBrowser location. Recover its exact item/version,
        // excluding ephemeral authentication and streaming parameters.
        let asset = self.stable_asset(location)?;
        if let Some(reference) = crate::location::decode(&asset) {
            let path = reference.key.split('?').next()?;
            let segments: Vec<_> = path.split('/').collect();
            if let ["Videos", id, "stream"] = segments.as_slice()
                && !id.is_empty()
            {
                let parsed = url::Url::parse(location).ok()?;
                let version = parsed.query_pairs().find_map(|(key, value)| {
                    key.eq_ignore_ascii_case("MediaSourceId")
                        .then(|| value.into_owned())
                });
                let id = crate::urlutil::percent_decode(id);
                let key = match version.filter(|version| !version.is_empty()) {
                    Some(version) => format!("item={id}&version={version}"),
                    None => format!("item={id}"),
                };
                return Some(crate::location::encode(&self.id, "mb", &key));
            }
        }
        Some(asset)
    }

    fn list(&self, location: Option<&str>) -> Result<Vec<Entry>> {
        match location {
            None => {
                self.sign_in.ask_again();
                let (_, user_id) = self.client()?;
                let path = format!("/Users/{user_id}/Views");
                let v = self.api_get_json(&path)?;
                let mut entries = parse_views(&v, &self.base_url);
                for entry in &mut entries {
                    self.stable_entry(entry);
                }
                Ok(entries)
            }
            Some(loc) => {
                let resolved = self.resolved_location(loc)?;
                let loc = resolved.as_str();
                let id = item_id(loc)?;
                if id == FOLDERS_LIBRARY {
                    return self.library_folders();
                }
                let (_, user_id) = self.client()?;
                let mut start_index: usize = 0;
                let mut all_entries = Vec::new();

                loop {
                    let query = format!(
                        "/Users/{user_id}/Items?ParentId={id}&Recursive=false\
                        &Fields=Path,MediaSources,Overview,DateCreated,CanDelete,CanDownload\
                        &SortBy=SortName&SortOrder=Ascending\
                        &StartIndex={start_index}&Limit={PAGE_SIZE}"
                    );
                    let v = self.api_get_json(&query)?;
                    // The page as sent: one of only photos still goes on.
                    let raw_items = array(&v, "Items");
                    let count = raw_items.len();
                    for raw in raw_items {
                        if let Some(item) = catalog::parse_item(raw, &self.base_url) {
                            self.record_deletable(&item.id, item.can_delete);
                            self.record_downloadable(&item.id, item.can_download);
                        }
                    }
                    let mut entries = parse_items(&v, &self.base_url);
                    for entry in &mut entries {
                        self.stable_entry(entry);
                    }
                    all_entries.extend(entries);

                    let total = num(&v, "TotalRecordCount").map(|n| n as usize).unwrap_or(0);
                    start_index += PAGE_SIZE;
                    if count == 0 || start_index >= total {
                        break;
                    }
                }

                {
                    let mut parents = lock(&self.parents);
                    for entry in &all_entries {
                        parents.insert(
                            entry.location.clone(),
                            self.canonical_location(loc)
                                .unwrap_or_else(|| loc.to_string()),
                        );
                    }
                }

                Ok(all_entries)
            }
        }
    }

    fn open(&self, location: &str) -> Result<Arc<dyn ByteSource>> {
        if let Some(reference) = crate::location::decode(location)
            && reference.source_id == self.id
            && reference.kind == "mb-asset"
        {
            let url = crate::location::resolve_url(&self.base_url, &reference.key)
                .ok_or_else(|| Error::invalid(location, "invalid MediaBrowser resource path"))?;
            return Ok(Arc::new(self.client()?.0.open(&url)?));
        }
        let resolved = self.resolved_location(location)?;
        let location = resolved.as_str();
        let id = item_id(location)?;
        let (client, user_id) = self.client()?;
        let token = self.auth_credentials().map(|(t, _)| t).unwrap_or_default();
        let mut url = format!("{}/Videos/{}/stream?static=true", self.base_url, id);
        // The version the details and subtitles came from (the one chosen,
        // else by max height); otherwise the server streams its own choice.
        let version = location_version(location)
            .map(str::to_string)
            .or_else(|| self.chosen_version(&id))
            .or_else(|| {
                self.api_get_json(&format!("/Users/{user_id}/Items/{id}?Fields=MediaSources"))
                    .ok()
                    .and_then(|v| {
                        best_media_source(array(&v, "MediaSources"), self.max_height)
                            .and_then(|ms| text(ms, "Id"))
                    })
            });
        if let Some(ms) = version {
            url.push_str(&format!("&MediaSourceId={}", encode_form_value(&ms)));
        }
        if !token.is_empty() {
            url.push_str(&format!("&api_key={token}"));
        }
        Ok(Arc::new(client.open(&url)?))
    }

    fn media_identity(&self, video: &Entry) -> Result<Option<MediaIdentity>> {
        let resolved = self.resolved_location(&video.location)?;
        let Some(("item", id)) = decode_location(&resolved) else {
            return Ok(None);
        };
        let Some((client, user_id)) = lock(&self.auth)
            .as_ref()
            .map(|auth| (auth.client.clone(), encode_form_value(&auth.user_id)))
        else {
            return Ok(None);
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        let item_url = |id: &str, fields: &str| {
            format!(
                "{}/Users/{user_id}/Items/{}?Fields={fields}",
                self.base_url,
                encode_form_value(id)
            )
        };
        let fields = "ProviderIds,Path,MediaSources";
        let Some(item) = client.get_before(&item_url(id, fields), deadline, 2 << 20)? else {
            return Ok(None);
        };
        let item: Value = serde_json::from_slice(&item)?;
        let version = self.playing_version(&video.location, &item);
        let mut identity = source_media_identity(&item, version.as_ref());
        if identity.season.is_some()
            && identity.episode.is_some()
            && identity.imdb_id.is_none()
            && identity.tmdb_id.is_none()
            && let Some(series_id) = text(&item, "SeriesId")
            && let Ok(Some(series)) =
                client.get_before(&item_url(&series_id, "ProviderIds"), deadline, 2 << 20)
            && let Ok(series) = serde_json::from_slice::<Value>(&series)
        {
            identity.series_imdb_id = provider_id(&series, "imdb");
            identity.series_tmdb_id = provider_id(&series, "tmdb");
        }
        Ok(Some(identity))
    }

    fn open_original(
        &self,
        video: &Entry,
        deadline: Instant,
    ) -> Result<Option<Arc<dyn ByteSource>>> {
        let resolved = self.resolved_location(&video.location)?;
        let Some(("item", id)) = decode_location(&resolved) else {
            return Ok(None);
        };
        // Use the authenticated client already established by playback.
        let Some((client, user_id)) = lock(&self.auth)
            .as_ref()
            .map(|auth| (auth.client.clone(), auth.user_id.clone()))
        else {
            return Ok(None);
        };
        let url = format!(
            "{}/Users/{}/Items/{}?Fields=MediaSources,Path",
            self.base_url,
            encode_form_value(&user_id),
            encode_form_value(id)
        );
        let Some(bytes) = client.get_before(&url, deadline, 2 << 20)? else {
            return Ok(None);
        };
        let item: Value = serde_json::from_slice(&bytes)?;
        let Some(version) = self.playing_version(&video.location, &item) else {
            return Ok(None);
        };
        let Some(version_id) = text(&version, "Id") else {
            return Ok(None);
        };
        let local_file = matches!(text(&version, "Protocol").as_deref(), Some("File" | "0"));
        if !local_file
            || ["RequiresOpening", "IsInfiniteStream", "IsRemote"]
                .iter()
                .any(|field| boolean(&version, field) == Some(true))
            || boolean(&version, "SupportsDirectPlay") == Some(false)
            || location_version(&resolved).is_some_and(|selected| selected != version_id)
            || text(&version, "Path")
                .and_then(|path| release_basename(&path))
                .is_none()
        {
            return Ok(None);
        }
        let url = format!(
            "{}/Videos/{}/stream?static=true&MediaSourceId={}",
            self.base_url,
            encode_form_value(id),
            encode_form_value(&version_id)
        );
        let original = client.open_original(&url, deadline)?;
        let size = text(&version, "Size")
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&size| size > 0);
        Ok(original.filter(|file| size.is_none_or(|size| file.size() == Some(size))))
    }

    fn open_to_recognize(
        &self,
        video: &Entry,
        deadline: Instant,
    ) -> Result<Option<Arc<dyn ByteSource>>> {
        self.open_original(video, deadline)
    }

    fn picture_request(&self, location: &str) -> Option<(HttpClient, String)> {
        let reference = crate::location::decode(location)?;
        if reference.source_id != self.id || reference.kind != "mb-asset" {
            return None;
        }
        let url = crate::location::resolve_url(&self.base_url, &reference.key)?;
        Some((self.client().ok()?.0, url))
    }

    fn has_trickplay(&self, entry: &Entry) -> bool {
        entry.kind == EntryKind::Video
            && self
                .resolved_location(&entry.location)
                .ok()
                .as_deref()
                .and_then(decode_location)
                .is_some_and(|(kind, _)| kind == "item")
    }

    fn trickplay(&self, entry: &Entry) -> Result<Option<Trickplay>> {
        self.trickplay_for(entry)
    }

    fn parent(&self, location: &str) -> Option<String> {
        let location = self.canonical_location(location)?;
        lock(&self.parents).get(&location).cloned()
    }

    fn details(&self, entry: &Entry) -> Result<Entry> {
        let resolved = self.resolved_location(&entry.location)?;
        let Ok(id) = item_id(&resolved) else {
            return Ok(entry.clone());
        };
        let (_, user_id) = self.client()?;
        let path = format!(
            "/Users/{user_id}/Items/{id}?Fields=MediaSources,Chapters,Path,Overview,Tags,ProviderIds,CanDelete,CanDownload"
        );
        let v = self.api_get_json(&path)?;
        if let Some(parsed) = catalog::parse_item(&v, &self.base_url) {
            self.record_deletable(&parsed.id, parsed.can_delete);
            self.record_downloadable(&parsed.id, parsed.can_download);
        }
        let mut out = entry.clone();
        let chosen = location_version(&resolved)
            .map(str::to_string)
            .or_else(|| self.chosen_version(&id));
        apply_item_details(
            &mut out,
            &v,
            &self.base_url,
            &id,
            chosen.as_deref(),
            self.max_height,
        );
        if out.segments.is_empty()
            && matches!(text(&v, "Type").as_deref(), Some("Episode" | "Movie"))
        {
            out.segments = self.media_segments(&id);
        }
        self.stable_entry(&mut out);
        Ok(out)
    }

    fn sidecars(&self, video: &Entry) -> Result<Sidecars> {
        let full = if video.subtitles.is_empty() {
            self.details(video)?
        } else {
            video.clone()
        };
        Ok(Sidecars::from_entry(&full))
    }

    fn watch_session(&self, video: &Entry) -> Option<WatchSession> {
        let resolved = self.resolved_location(&video.location).ok()?;
        let id = item_id(&resolved).ok()?;
        Some(WatchSession::new(id, video.name.clone(), None))
    }

    /// The server's own playback reports: started, progress (with what
    /// changed) and stopped, which sets the resume point or marks the item
    /// played.
    fn report_watch(&self, session: &WatchSession, event: WatchEvent) -> Result<()> {
        let mut body = serde_json::json!({
            "ItemId": session.item,
            "PlaySessionId": session.id,
            "PositionTicks": seconds_to_ticks(event.position),
            "IsPaused": event.paused,
            "PlaybackRate": event.speed,
            "CanSeek": true,
            "PlayMethod": "DirectPlay",
        });
        let path = match event.kind {
            WatchKind::Start => "/Sessions/Playing",
            WatchKind::Stop => "/Sessions/Playing/Stopped",
            kind => {
                body["EventName"] = match kind {
                    WatchKind::Pause => "Pause",
                    WatchKind::Resume => "Unpause",
                    WatchKind::Speed => "PlaybackRateChange",
                    _ => "TimeUpdate",
                }
                .into();
                "/Sessions/Playing/Progress"
            }
        };
        self.api_post_json(path, &body)
    }

    /// The sizes and data rates the playing version can be transcoded to, no
    /// size above the maximum height.
    fn transcode_targets(&self, video: &Entry) -> Vec<TranscodeTarget> {
        match self.with_media_sources(&video.location) {
            Ok(item) => self
                .playing_version(&video.location, &item)
                .map(|ms| {
                    let id = text(&item, "Id").unwrap_or_default();
                    transcode::within(self.max_height, targets_of(&id, &ms))
                })
                .unwrap_or_default(),
            Err(e) => {
                log::warn!("transcode targets of {}: {e}", redact(&video.location));
                Vec::new()
            }
        }
    }

    /// The audio and subtitle tracks in the playing version's file.
    fn playback_tracks(&self, video: &Entry) -> Result<Vec<PlaybackTrack>> {
        let item = self.with_media_sources(&video.location)?;
        Ok(self
            .playing_version(&video.location, &item)
            .map(|ms| tracks_of(&ms))
            .unwrap_or_default())
    }

    fn open_transcode(&self, location: &str, id: &str, start: f64) -> Result<Arc<dyn ByteSource>> {
        self.transcode(location, id, start, None)
    }

    fn open_transcode_session(
        &self,
        location: &str,
        id: &str,
        start: f64,
        session: &WatchSession,
    ) -> Result<Arc<dyn ByteSource>> {
        self.transcode(location, id, start, Some(session))
    }

    fn track_choice(&self) -> TrackChoice {
        TrackChoice::FileStreams
    }

    fn as_catalog(&self) -> Option<&dyn crate::Catalog> {
        Some(self)
    }

    fn can_delete(&self) -> bool {
        true
    }

    fn delete_allowed(&self, location: &str) -> Option<bool> {
        let resolved = self.resolved_location(location).ok()?;
        let (kind, id) = decode_location(&resolved)?;
        if kind != "item" {
            return Some(false);
        }
        lock(&self.deletable).get(id).copied()
    }

    fn ask_delete_allowed(&self, location: &str) -> Result<bool> {
        let resolved = self.resolved_location(location)?;
        let Some((kind, id)) = decode_location(&resolved) else {
            return Err(Error::invalid(location, "not a MediaBrowser location"));
        };
        if kind != "item" {
            return Ok(false);
        }
        if let Some(can) = lock(&self.deletable).get(id).copied() {
            return Ok(can);
        }
        Ok(self.item(id)?.can_delete)
    }

    /// As the server's `CanDownload` says, which is false for a user whose
    /// policy forbids downloading.
    fn download_allowed(&self, location: &str) -> Option<bool> {
        let resolved = self.resolved_location(location).ok()?;
        let (kind, id) = decode_location(&resolved)?;
        if kind != "item" {
            return Some(false);
        }
        lock(&self.downloadable).get(id).copied()
    }

    fn ask_download_allowed(&self, location: &str) -> Result<bool> {
        let resolved = self.resolved_location(location)?;
        let Some((kind, id)) = decode_location(&resolved) else {
            return Err(Error::invalid(location, "not a MediaBrowser location"));
        };
        if kind != "item" {
            return Ok(false);
        }
        if let Some(can) = lock(&self.downloadable).get(id).copied() {
            return Ok(can);
        }
        Ok(self.item(id)?.can_download)
    }

    /// The version that plays, as the server keeps it (`static=true`):
    /// only a file the server holds, not a live or remote stream, and only
    /// when `CanDownload` allows it.
    fn open_download(&self, video: &Entry) -> Result<crate::OriginalFile> {
        let resolved = self.resolved_location(&video.location)?;
        let id = item_id(&resolved)?;
        let (client, user_id) = self.client()?;
        let item = self.api_get_json(&format!(
            "/Users/{user_id}/Items/{}?Fields=MediaSources,Path,CanDownload",
            encode_form_value(&id)
        ))?;
        let allowed = boolean(&item, "CanDownload") == Some(true);
        self.record_downloadable(&id, allowed);
        if !allowed {
            return Err(Error::Auth(format!(
                "{} does not allow downloading {}",
                self.name, video.name
            )));
        }
        let version = self
            .playing_version(&video.location, &item)
            .ok_or_else(|| Error::NotFound(format!("a file of {}", video.name)))?;
        let version_id = text(&version, "Id")
            .ok_or_else(|| Error::NotFound(format!("a file of {}", video.name)))?;
        let file = matches!(text(&version, "Protocol").as_deref(), Some("File" | "0"));
        if !file
            || ["RequiresOpening", "IsInfiniteStream", "IsRemote"]
                .iter()
                .any(|field| boolean(&version, field) == Some(true))
        {
            return Err(Error::Unsupported(format!(
                "{} has no file of {} to download",
                self.name, video.name
            )));
        }
        let mut url = format!(
            "{}/Videos/{}/stream?static=true&MediaSourceId={}",
            self.base_url,
            encode_form_value(&id),
            encode_form_value(&version_id)
        );
        if let Some((token, _)) = self.auth_credentials() {
            url.push_str(&format!("&api_key={token}"));
        }
        let name = text(&version, "Path")
            .and_then(|path| release_basename(&path))
            .unwrap_or_else(|| video.name.clone());
        Ok(crate::OriginalFile {
            reader: client.open_bulk(&url)?,
            name,
        })
    }

    fn delete(&self, location: &str) -> Result<()> {
        let resolved = self.resolved_location(location)?;
        let Some((kind, id)) = decode_location(&resolved) else {
            return Err(Error::invalid(location, "not a MediaBrowser location"));
        };
        // A series or a season would take every episode's files with it.
        if kind != "item" || !self.item(id)?.kind.playable() {
            return Err(Error::invalid(
                location,
                "only a video's files can be deleted",
            ));
        }
        self.delete_item_by_id(id)
    }
}

/// Initiates Quick Connect for a server URL.
pub fn quick_connect_initiate_url(url: &str, insecure_tls: bool) -> Result<QuickConnectState> {
    let config = MediaBrowserConfig {
        id: "qc".into(),
        name: "Jellyfin".into(),
        url: url.into(),
        credentials: None,
        insecure_tls,
        parallel_downloads: false,
        folders_library: false,
        max_height: None,
        access_token: None,
        user_id: None,
    };
    let src = MediaBrowserSource::new(&config)?;
    src.quick_connect_initiate()
}

/// Polls Quick Connect authorization for a server URL and secret.
pub fn quick_connect_poll_url(
    url: &str,
    secret: &str,
    insecure_tls: bool,
) -> Result<Option<(String, String)>> {
    let config = MediaBrowserConfig {
        id: "qc".into(),
        name: "Jellyfin".into(),
        url: url.into(),
        credentials: None,
        insecure_tls,
        parallel_downloads: false,
        folders_library: false,
        max_height: None,
        access_token: None,
        user_id: None,
    };
    let src = MediaBrowserSource::new(&config)?;
    src.quick_connect_poll_auth(secret)
}

impl fmt::Debug for MediaBrowserSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaBrowserSource")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("base_url", &redact(&self.base_url))
            .field("credentials", &self.credentials)
            .field("insecure_tls", &self.insecure_tls)
            .field("max_height", &self.max_height)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_identity::movie_hash;
    use crate::test_server::{TestServer, resp, serve_bytes};
    use serde_json::json;

    #[test]
    fn display_location_is_the_servers_address_then_the_items() {
        let s = MediaBrowserSource::new(&MediaBrowserConfig {
            id: "jf".into(),
            name: "Jellyfin".into(),
            url: "https://bob:hunter2@media.local:8920/jellyfin/".into(),
            credentials: None,
            insecure_tls: false,
            parallel_downloads: false,
            folders_library: false,
            max_height: None,
            access_token: Some("secret-token".into()),
            user_id: Some("u".into()),
        })
        .unwrap();
        assert_eq!(
            s.display_location(None).as_deref(),
            Some("https://media.local:8920/jellyfin")
        );
        let item = crate::location::encode("jf", "mb", "item=abc");
        assert_eq!(
            s.display_location(Some(&item)).as_deref(),
            Some("https://media.local:8920/jellyfin · item=abc")
        );
        let other = crate::location::encode("other", "mb", "item=abc");
        assert_eq!(s.display_location(Some(&other)), None);
    }

    #[test]
    fn downloads_follow_can_download_and_take_only_a_file_the_server_holds() {
        let server = TestServer::start(|req| {
            let item = |id: &str, can: bool, source: Value| {
                let item = json!({"Id": id, "Name": id, "Type": "Movie", "CanDownload": can,
                                  "MediaSources": [source]});
                resp(200, serde_json::to_vec(&item).unwrap(), &[])
            };
            match req.path() {
                "/Users/u/Items/film" => item(
                    "film",
                    true,
                    json!({"Id": "v1", "Path": "/media/Film (2020).mkv", "Protocol": "File"}),
                ),
                "/Users/u/Items/locked" => item(
                    "locked",
                    false,
                    json!({"Id": "v2", "Path": "/media/Locked.mkv", "Protocol": "File"}),
                ),
                "/Users/u/Items/live" => item(
                    "live",
                    true,
                    json!({"Id": "v3", "Path": "/media/Live.ts", "Protocol": "Http",
                           "IsInfiniteStream": true}),
                ),
                "/Videos/film/stream" => {
                    assert!(req.url.contains("static=true"));
                    assert!(req.url.contains("MediaSourceId=v1"));
                    serve_bytes(req, b"the whole film", true)
                }
                _ => resp(404, "", &[]),
            }
        });
        let source = MediaBrowserSource::new(&MediaBrowserConfig {
            id: "jf".into(),
            name: "Jellyfin".into(),
            url: server.base.clone(),
            credentials: None,
            insecure_tls: false,
            parallel_downloads: false,
            folders_library: false,
            max_height: None,
            access_token: Some("token".into()),
            user_id: Some("u".into()),
        })
        .unwrap();
        let video = |id: &str| {
            Entry::new(
                id,
                crate::location::encode("jf", "mb", &format!("item={id}")),
                EntryKind::Video,
            )
        };
        let folder = crate::location::encode("jf", "mb", "folder=f");
        assert_eq!(source.download_allowed(&folder), Some(false));
        assert_eq!(source.download_allowed(&video("film").location), None);
        assert!(
            source
                .ask_download_allowed(&video("film").location)
                .unwrap()
        );
        assert!(
            !source
                .ask_download_allowed(&video("locked").location)
                .unwrap()
        );
        assert_eq!(source.download_allowed(&video("film").location), Some(true));
        assert_eq!(
            source.download_allowed(&video("locked").location),
            Some(false)
        );

        let file = source.open_download(&video("film")).unwrap();
        assert_eq!(file.name, "Film (2020).mkv");
        let mut bytes = vec![0; 64];
        let n = file.reader.read_at(0, &mut bytes).unwrap();
        assert_eq!(&bytes[..n], b"the whole film");
        assert!(matches!(
            source.open_download(&video("locked")),
            Err(Error::Auth(_))
        ));
        assert!(matches!(
            source.open_download(&video("live")),
            Err(Error::Unsupported(_))
        ));
        assert_eq!(
            server.count(|req| req.path() == "/Videos/locked/stream"),
            0,
            "nothing is fetched for a user who may not download"
        );
    }

    #[test]
    fn fingerprints_only_the_permitted_selected_original() {
        let server = TestServer::start(|req| {
            assert_eq!(req.header("X-Emby-Token"), Some("source-token"));
            if req.path() == "/Users/u/Items/item" {
                let item = json!({"Id":"item", "MediaSources":[
                    {"Id":"a", "Path":"/private/A.mkv", "Protocol":"File", "Size":200000},
                    {"Id":"b", "Path":"/private/B.mkv", "Protocol":"File", "Size":200000},
                    {"Id":"live", "Path":"/private/Live.mkv", "Protocol":"File", "IsInfiniteStream":true}
                ]});
                return resp(200, serde_json::to_vec(&item).unwrap(), &[]);
            }
            assert_eq!(req.path(), "/Videos/item/stream");
            assert!(req.url.contains("static=true"));
            if req.url.contains("MediaSourceId=b") {
                return resp(403, "", &[]);
            }
            assert!(req.url.contains("MediaSourceId=a"));
            serve_bytes(req, &vec![0; 200_000], true)
        });
        let source = MediaBrowserSource::new(&MediaBrowserConfig {
            id: "library".into(),
            name: "Jellyfin".into(),
            url: server.base.clone(),
            credentials: None,
            insecure_tls: false,
            parallel_downloads: true,
            folders_library: false,
            max_height: None,
            access_token: Some("source-token".into()),
            user_id: Some("u".into()),
        })
        .unwrap();
        let entry = |version| {
            Entry::new(
                "Film",
                encode_version_location(&server.base, "item", version),
                EntryKind::Video,
            )
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        let file = source
            .open_to_recognize(&entry("a"), deadline)
            .unwrap()
            .unwrap();
        assert_eq!(
            movie_hash(&*file, deadline, || false)
                .unwrap()
                .unwrap()
                .size,
            200_000
        );
        assert!(
            source
                .open_to_recognize(&entry("b"), deadline)
                .unwrap()
                .is_none()
        );
        assert!(
            source
                .open_to_recognize(&entry("live"), deadline)
                .unwrap()
                .is_none()
        );
        assert!(
            source
                .open_to_recognize(&entry("missing"), deadline)
                .unwrap()
                .is_none()
        );
        assert_eq!(server.count(|req| req.path() == "/Videos/item/stream"), 3);
        assert_eq!(server.count(|req| req.url.contains("MediaSourceId=b")), 1);
    }

    #[test]
    fn jellyfin_segments_give_the_recap_intro_and_credits_once_each() {
        // Two plugins report each segment; a preview isn't offered.
        let v = json!({"Items": [
            {"Type": "Recap", "StartTicks": 88_000_000, "EndTicks": 418_000_000},
            {"Type": "Preview", "StartTicks": 13_234_000_000_i64, "EndTicks": 13_300_000_000_i64},
            {"Type": "Outro", "StartTicks": 12_602_000_000_i64, "EndTicks": 13_234_000_000_i64},
            {"Type": "Intro", "StartTicks": 2_578_000_000_i64, "EndTicks": 3_175_000_000_i64},
            {"Type": "Intro", "StartTicks": 2_578_000_000_i64, "EndTicks": 3_175_000_000_i64},
            {"Type": "Outro", "StartTicks": 12_602_000_000_i64, "EndTicks": 13_234_000_000_i64}
        ]});
        assert_eq!(
            jellyfin_segments(&v),
            [
                Segment {
                    kind: SegmentKind::Recap,
                    start: 8.8,
                    end: Some(41.8)
                },
                Segment {
                    kind: SegmentKind::Intro,
                    start: 257.8,
                    end: Some(317.5)
                },
                Segment {
                    kind: SegmentKind::Credits,
                    start: 1260.2,
                    end: Some(1323.4)
                },
            ]
        );
    }

    #[test]
    fn emby_marker_chapters_are_its_intro_and_credits_not_chapters() {
        let v = json!({"Chapters": [
            {"Name": "Opening", "StartPositionTicks": 0, "MarkerType": "Chapter"},
            {"Name": "Intro", "StartPositionTicks": 300_000_000, "MarkerType": "IntroStart"},
            {"Name": "Intro End", "StartPositionTicks": 900_000_000, "MarkerType": "IntroEnd"},
            {"Name": "Credits", "StartPositionTicks": 25_000_000_000_i64, "MarkerType": "CreditsStart"}
        ]});
        let mut entry = Entry::new("Episode", "mb:http://server#item=e1", EntryKind::Video);
        apply_item_details(&mut entry, &v, "http://server", "e1", None, None);
        assert_eq!(entry.markers, [(0.0, "Opening".to_string())]);
        assert_eq!(
            entry.segments,
            [
                Segment {
                    kind: SegmentKind::Intro,
                    start: 30.0,
                    end: Some(90.0)
                },
                Segment {
                    kind: SegmentKind::Credits,
                    start: 2500.0,
                    end: None
                },
            ]
        );
    }

    #[test]
    fn subtitle_matching_keeps_episode_ids_and_the_playing_release() {
        let item = json!({
            "Name":"Episode title", "ProductionYear":2022, "Type":"Episode",
            "SeriesName":"Series title", "ParentIndexNumber":0, "IndexNumber":2,
            "ProviderIds":{"Imdb":"tt0012345","Tmdb":123},
            "Path":"/srv/first/First.release.mkv"
        });
        let version = json!({"Path":"C:\\series\\Second.release.mkv"});
        let identity = source_media_identity(&item, Some(&version));
        assert_eq!(identity.kind, Some(MediaKind::Episode));
        assert_eq!(identity.series_title.as_deref(), Some("Series title"));
        assert_eq!((identity.season, identity.episode), (Some(0), Some(2)));
        assert_eq!(identity.imdb_id, Some(12345));
        assert_eq!(identity.tmdb_id, Some(123));
        assert_eq!(identity.series_imdb_id, None);
        assert_eq!(
            identity.release_basename.as_deref(),
            Some("Second.release.mkv")
        );
        assert_eq!(identity.ids(), ["episode:imdb:12345", "episode:tmdb:123"]);
    }

    #[test]
    fn test_location_roundtrip() {
        let base = "http://jellyfin:8096";

        let view_loc = encode_location(base, "view", "v123");
        assert_eq!(view_loc, "mb:http://jellyfin:8096#view=v123");
        assert_eq!(decode_location(&view_loc), Some(("view", "v123")));
        assert_eq!(item_id(&view_loc).unwrap(), "v123");

        let folder_loc = encode_location(base, "folder", "f456");
        assert_eq!(folder_loc, "mb:http://jellyfin:8096#folder=f456");
        assert_eq!(decode_location(&folder_loc), Some(("folder", "f456")));
        assert_eq!(item_id(&folder_loc).unwrap(), "f456");

        let item_loc = encode_location(base, "item", "i789");
        assert_eq!(item_loc, "mb:http://jellyfin:8096#item=i789");
        assert_eq!(decode_location(&item_loc), Some(("item", "i789")));
        assert_eq!(item_id(&item_loc).unwrap(), "i789");

        assert!(decode_location("http://not-a-mb-loc").is_none());
        assert!(decode_location("mb:invalid_without_hash").is_none());
        assert!(item_id("invalid").is_err());
    }

    #[test]
    fn test_mediabrowser_header() {
        let unauthed = mediabrowser_header("dev", None);
        assert!(unauthed.starts_with(
            "MediaBrowser Client=\"FramePlayerX\", Device=\"SteamFrame\", DeviceId=\""
        ));
        assert!(unauthed.contains(&format!("Version=\"{}\"", env!("CARGO_PKG_VERSION"))));
        assert!(!unauthed.contains("Token="));

        let authed = mediabrowser_header("dev", Some("test_access_token"));
        assert!(authed.starts_with(
            "MediaBrowser Client=\"FramePlayerX\", Device=\"SteamFrame\", DeviceId=\""
        ));
        assert!(authed.contains(&format!("Version=\"{}\"", env!("CARGO_PKG_VERSION"))));
        assert!(authed.contains("Token=\"test_access_token\""));
    }

    #[test]
    fn test_parse_auth_response() {
        let v_full = json!({
            "AccessToken": "secret_token_123",
            "User": {
                "Id": "user_id_456",
                "Name": "Alice"
            }
        });
        let (token, uid) = parse_auth_response(&v_full, "http://server/auth").unwrap();
        assert_eq!(token, "secret_token_123");
        assert_eq!(uid, "user_id_456");

        let v_root_uid = json!({
            "AccessToken": "tok_xyz",
            "UserId": "user_id_789"
        });
        let (token2, uid2) = parse_auth_response(&v_root_uid, "http://server/auth").unwrap();
        assert_eq!(token2, "tok_xyz");
        assert_eq!(uid2, "user_id_789");

        let v_missing_token = json!({
            "User": { "Id": "user_id_1" }
        });
        assert!(parse_auth_response(&v_missing_token, "http://server/auth").is_err());

        let v_missing_uid = json!({
            "AccessToken": "tok_123"
        });
        assert!(parse_auth_response(&v_missing_uid, "http://server/auth").is_err());
    }

    #[test]
    fn test_parse_views() {
        let v = json!({
            "Items": [
                {
                    "Id": "v1",
                    "Name": "Movies",
                    "Type": "UserView",
                    "DateCreated": "2024-01-15T12:00:00Z",
                    "ImageTags": {"Primary": "p1"}
                },
                {
                    "Id": "v2",
                    "Name": "TV Shows",
                    "Type": "CollectionFolder"
                }
            ],
            "TotalRecordCount": 2
        });

        let views = parse_views(&v, "http://server:8096");
        assert_eq!(views.len(), 2);

        assert_eq!(views[0].name, "Movies");
        assert_eq!(views[0].location, "mb:http://server:8096#view=v1");
        assert_eq!(views[0].kind, EntryKind::Directory);
        assert_eq!(
            views[0].thumbnail_url.as_deref(),
            Some("http://server:8096/Items/v1/Images/Primary?maxWidth=480&quality=80&tag=p1")
        );
        assert!(views[0].modified.is_some());

        assert_eq!(views[1].name, "TV Shows");
        assert_eq!(views[1].location, "mb:http://server:8096#view=v2");
        assert_eq!(views[1].kind, EntryKind::Directory);
    }

    #[test]
    fn a_listed_video_says_how_far_it_was_watched() {
        let v = json!({
            "Items": [
                {"Id": "a", "Name": "Half", "Type": "Movie", "RunTimeTicks": 72_000_000_000_i64,
                 "UserData": {"PlaybackPositionTicks": 36_000_000_000_i64, "Played": false}},
                {"Id": "b", "Name": "Seen", "Type": "Movie", "RunTimeTicks": 72_000_000_000_i64,
                 "UserData": {"PlaybackPositionTicks": 0, "Played": true}},
                {"Id": "c", "Name": "Unknown", "Type": "Movie"}
            ]
        });
        let marks: Vec<_> = parse_items(&v, "http://server:8096")
            .into_iter()
            .map(|e| (e.progress, e.played))
            .collect();
        // One the server says nothing of is left to the watch history.
        assert_eq!(
            marks,
            [(Some(0.5), false), (Some(0.0), true), (None, false)]
        );
    }

    #[test]
    fn a_folder_lists_sizes_music_videos_and_albums_of_photos_with_videos() {
        let v = json!({
            "Items": [
                {"Id": "a", "Name": "Party", "Type": "PhotoAlbum"},
                {"Id": "b", "Name": "Photo", "Type": "Photo"},
                {"Id": "c", "Name": "Song", "Type": "MusicVideo",
                 "MediaSources": [{"Id": "c", "Size": 7623}, {"Id": "d", "Size": 9}]},
                {"Id": "e", "Name": "Film", "Type": "Movie", "MediaSources": [{"Id": "e"}]}
            ]
        });
        let listed: Vec<_> = parse_items(&v, "http://server:8096")
            .into_iter()
            .map(|e| (e.name, e.kind, e.size))
            .collect();
        assert_eq!(
            listed,
            [
                ("Party".to_string(), EntryKind::Directory, None),
                ("Song".to_string(), EntryKind::Video, Some(7623)),
                ("Film".to_string(), EntryKind::Video, None),
            ]
        );
    }

    #[test]
    fn the_folders_library_lists_the_libraries_that_hold_video() {
        let v = json!({
            "Items": [
                {"Id": "a", "Name": "Movies", "Type": "CollectionFolder", "CollectionType": "movies"},
                {"Id": "b", "Name": "Music", "Type": "CollectionFolder", "CollectionType": "music"},
                {"Id": "c", "Name": "Mixed", "Type": "CollectionFolder"}
            ]
        });
        let names: Vec<_> = parse_items(&v, "http://server:8096")
            .into_iter()
            .map(|e| (e.name, e.kind))
            .collect();
        assert_eq!(
            names,
            [
                ("Movies".to_string(), EntryKind::Directory),
                ("Mixed".to_string(), EntryKind::Directory)
            ]
        );
    }

    #[test]
    fn test_parse_items_mixed() {
        let v = json!({
            "Items": [
                {
                    "Id": "f1",
                    "Name": "Sci-Fi",
                    "Type": "Folder"
                },
                {
                    "Id": "s1",
                    "Name": "Westworld",
                    "Type": "Series"
                },
                {
                    "Id": "m1",
                    "Name": "Blade Runner",
                    "Type": "Movie",
                    "RunTimeTicks": 70200000000.0,
                    "Path": "/media/Blade Runner 2049.mkv",
                    "ImageTags": {"Primary": "mp", "Thumb": "mt"}
                },
                {
                    "Id": "e1",
                    "Name": "The Original",
                    "Type": "Episode",
                    "RunTimeTicks": 40800000000.0,
                    "Path": "/media/Westworld S01E01.mp4"
                },
                {
                    "Id": "p1",
                    "Name": "Ridley Scott",
                    "Type": "Person"
                }
            ],
            "TotalRecordCount": 5
        });

        let entries = parse_items(&v, "http://server:8096");
        assert_eq!(entries.len(), 4);

        assert_eq!(entries[0].name, "Sci-Fi");
        assert_eq!(entries[0].location, "mb:http://server:8096#folder=f1");
        assert_eq!(entries[0].kind, EntryKind::Directory);

        assert_eq!(entries[1].name, "Westworld");
        assert_eq!(entries[1].location, "mb:http://server:8096#folder=s1");
        assert_eq!(entries[1].kind, EntryKind::Directory);

        assert_eq!(entries[2].name, "Blade Runner");
        assert_eq!(entries[2].location, "mb:http://server:8096#item=m1");
        assert_eq!(entries[2].kind, EntryKind::Video);
        assert_eq!(entries[2].duration, Some(7020.0));
        // The 16:9 art, not the poster.
        assert_eq!(
            entries[2].thumbnail_url.as_deref(),
            Some("http://server:8096/Items/m1/Images/Thumb?maxWidth=640&quality=90&tag=mt")
        );

        assert_eq!(entries[3].name, "The Original");
        assert_eq!(entries[3].location, "mb:http://server:8096#item=e1");
        assert_eq!(entries[3].kind, EntryKind::Video);
        assert_eq!(entries[3].duration, Some(4080.0));
        // A server that sends no tags: its still, untagged.
        assert_eq!(
            entries[3].thumbnail_url.as_deref(),
            Some("http://server:8096/Items/e1/Images/Primary?maxHeight=480&quality=90")
        );
    }

    #[test]
    fn test_item_with_subtitles_and_chapters() {
        let v = json!({
            "Id": "item100",
            "Name": "Demo VR Scene",
            "RunTimeTicks": 6000000000.0,
            "Path": "/media/demo_180_sbs.mp4",
            "Overview": "A demo scene.",
            "Tags": ["Beach", "Sunset"],
            "MediaSources": [
                {
                    "Id": "ms1",
                    "Size": 104857600,
                    "MediaStreams": [
                        {
                            "Type": "Video",
                            "Height": 1080,
                            "Width": 1920
                        },
                        {
                            "Type": "Subtitle",
                            "Index": 2,
                            "Codec": "subrip",
                            "Language": "ara"
                        },
                        {
                            "Type": "Subtitle",
                            "Index": 3,
                            "Codec": "ass",
                            "Language": "eng",
                            "IsExternal": true,
                            "Path": "/media/demo_180_sbs.en.ass"
                        },
                        {
                            "Type": "Subtitle",
                            "Index": 4,
                            "Codec": "subrip",
                            "Language": "ger",
                            "IsForced": true,
                            "IsExternal": true
                        },
                        {
                            "Type": "Subtitle",
                            "Index": 5,
                            "Codec": "subrip",
                            "IsHearingImpaired": true,
                            "IsExternal": true
                        }
                    ]
                }
            ],
            "Chapters": [
                {
                    "Name": "Intro",
                    "StartPositionTicks": 0
                },
                {
                    "Name": "Action",
                    "StartPositionTicks": 1500000000.0
                }
            ]
        });

        let mut entry = Entry::new(
            "Demo VR Scene",
            "mb:http://server:8096#item=item100",
            EntryKind::Video,
        );
        apply_item_details(&mut entry, &v, "http://server:8096", "item100", None, None);

        assert_eq!(entry.duration, Some(600.0));
        assert_eq!(entry.size, Some(104857600));
        assert_eq!(entry.description.as_deref(), Some("A demo scene."));
        assert_eq!(entry.tags, ["Beach", "Sunset"]);
        assert!(entry.format.is_some());
        // The embedded Arabic track comes with the file, not as a download.
        let subs: Vec<_> = entry
            .subtitles
            .iter()
            .map(|s| (s.location.as_str(), s.name.as_str(), s.language.as_deref()))
            .collect();
        assert_eq!(
            subs,
            [
                (
                    "http://server:8096/Videos/item100/ms1/Subtitles/3/Stream.ass",
                    "demo_180_sbs.en.ass",
                    Some("eng")
                ),
                (
                    "http://server:8096/Videos/item100/ms1/Subtitles/4/Stream.subrip",
                    "",
                    Some("ger.forced")
                ),
                (
                    "http://server:8096/Videos/item100/ms1/Subtitles/5/Stream.subrip",
                    "",
                    Some(".sdh")
                ),
            ]
        );
        assert_eq!(entry.markers.len(), 2);
        assert_eq!(entry.markers[0], (0.0, "Intro".to_string()));
        assert_eq!(entry.markers[1], (150.0, "Action".to_string()));
    }

    #[test]
    fn details_name_the_video_as_the_server_does() {
        // Opened from the library, where only the address was at hand.
        let mut entry = Entry::new(
            "generic-media.example",
            "mb:https://generic-media.example#item=e7",
            EntryKind::Video,
        );
        let v = json!({
            "Id": "e7",
            "Name": "The Original",
            "Type": "Episode",
            "ProviderIds": {"Imdb": "tt4227538", "Tvdb": "5350910"},
            "SeriesName": "Westworld",
            "ParentIndexNumber": 1,
            "IndexNumber": 1
        });
        apply_item_details(
            &mut entry,
            &v,
            "https://generic-media.example",
            "e7",
            None,
            None,
        );
        assert_eq!(entry.name, "Westworld S1:E1 · The Original");
        assert_eq!(entry.ids, ["episode:imdb:4227538"]);
        // An extra keeps its film, which the server doesn't name.
        let v = json!({"Id": "t1", "Name": "Teaser", "Type": "Trailer", "ExtraType": "Trailer"});
        let mut entry = Entry::new(
            "Blade Runner · Teaser",
            "mb:https://s#item=t1",
            EntryKind::Video,
        );
        apply_item_details(&mut entry, &v, "https://s", "t1", None, None);
        assert_eq!(entry.name, "Blade Runner · Teaser");
        let mut entry = Entry::new("s", "mb:https://s#item=t1", EntryKind::Video);
        apply_item_details(&mut entry, &v, "https://s", "t1", None, None);
        assert_eq!(entry.name, "Teaser");
        // Without a name the entry keeps its own.
        let mut entry = Entry::new("Kept", "mb:https://s#item=x", EntryKind::Video);
        apply_item_details(
            &mut entry,
            &json!({"Id": "x"}),
            "https://s",
            "x",
            None,
            None,
        );
        assert_eq!(entry.name, "Kept");
    }

    #[test]
    fn test_ticks_to_seconds() {
        assert_eq!(ticks_to_seconds(0.0), 0.0);
        assert_eq!(ticks_to_seconds(10_000_000.0), 1.0);
        assert_eq!(ticks_to_seconds(600_000_000.0), 60.0);
        assert_eq!(ticks_to_seconds(88_800_000_000.0), 8880.0);

        assert_eq!(seconds_to_ticks(0.0), 0);
        assert_eq!(seconds_to_ticks(1.0), 10_000_000);
        assert_eq!(seconds_to_ticks(60.0), 600_000_000);
        assert_eq!(seconds_to_ticks(1.5), 15_000_000);
    }

    #[test]
    fn a_chosen_version_plays_over_the_tallest() {
        let sources = vec![
            json!({"Id": "ms_4k", "Height": 2160}),
            json!({"Id": "ms_1080", "Height": 1080}),
        ];
        let id = |ms: Option<&Value>| ms.and_then(|m| text(m, "Id"));
        assert_eq!(
            id(pick_media_source(&sources, Some("ms_1080"), None)).as_deref(),
            Some("ms_1080")
        );
        // A version the item no longer has falls back to the tallest.
        assert_eq!(
            id(pick_media_source(&sources, Some("gone"), None)).as_deref(),
            Some("ms_4k")
        );
        assert_eq!(
            id(pick_media_source(&sources, None, Some(1080))).as_deref(),
            Some("ms_1080")
        );
    }

    #[test]
    fn subtitles_come_from_the_chosen_version() {
        let sub = |index: u32| json!({"Type": "Subtitle", "Index": index, "Codec": "srt", "IsExternal": true});
        let v = json!({
            "Id": "m1",
            "MediaSources": [
                {"Id": "a", "Height": 2160, "MediaStreams": [sub(3)]},
                {"Id": "b", "Height": 1080, "MediaStreams": [sub(5)]}
            ]
        });
        let mut entry = Entry::new("Film", "mb:http://s#item=m1", EntryKind::Video);
        apply_item_details(&mut entry, &v, "http://s", "m1", Some("b"), None);
        assert_eq!(
            entry.subtitles[0].location,
            "http://s/Videos/m1/b/Subtitles/5/Stream.srt"
        );
    }

    #[test]
    fn a_version_has_its_own_location() {
        let loc = encode_version_location("http://s:8096", "m1", "b");
        assert_eq!(loc, "mb:http://s:8096#item=m1&version=b");
        assert_eq!(item_id(&loc).unwrap(), "m1");
        assert_eq!(location_version(&loc), Some("b"));
        assert_eq!(location_version("mb:http://s:8096#item=m1"), None);
    }

    #[test]
    fn each_version_is_its_own_video_with_its_own_format() {
        let v = json!({
            "Id": "m1",
            "Path": "/films/Film_180_LR.mp4",
            "MediaSources": [
                {"Id": "a", "Height": 2160, "Path": "/films/Film_180_LR.mp4"},
                {"Id": "b", "Height": 1080, "Path": "/films/Film - Flat.mkv", "Size": 5}
            ]
        });
        // As listed: the guess from the first version's file.
        let listed = || {
            let mut e = Entry::new("Film", "mb:http://s#item=m1", EntryKind::Video);
            e.format = detect_from_name("/films/Film_180_LR.mp4");
            e
        };
        let mut flat = listed();
        apply_item_details(&mut flat, &v, "http://s", "m1", Some("b"), None);
        assert_eq!(flat.location, "mb:http://s#item=m1&version=b");
        assert_eq!(flat.format, detect_from_name("/films/Film - Flat.mkv"));
        assert_ne!(flat.format, detect_from_name("/films/Film_180_LR.mp4"));
        assert_eq!(flat.size, Some(5));
        let mut vr = listed();
        apply_item_details(&mut vr, &v, "http://s", "m1", None, None);
        assert_eq!(vr.location, "mb:http://s#item=m1&version=a");
        assert_eq!(vr.format, detect_from_name("/films/Film_180_LR.mp4"));

        // One version: the item's location, as before.
        let one = json!({"Id": "m2", "MediaSources": [{"Id": "x"}]});
        let mut e = Entry::new("Other", "mb:http://s#item=m2", EntryKind::Video);
        apply_item_details(&mut e, &one, "http://s", "m2", None, None);
        assert_eq!(e.location, "mb:http://s#item=m2");
    }

    #[test]
    fn set_version_is_kept_per_item() {
        let src = MediaBrowserSource::new(&MediaBrowserConfig {
            id: "jf".into(),
            name: "Jellyfin".into(),
            url: "http://s".into(),
            credentials: None,
            insecure_tls: false,
            parallel_downloads: false,
            folders_library: false,
            max_height: None,
            access_token: None,
            user_id: None,
        })
        .unwrap();
        src.set_version("mb:http://s#item=m1", Some("b"));
        assert_eq!(src.chosen_version("m1").as_deref(), Some("b"));
        assert_eq!(src.chosen_version("m2"), None);
        src.set_version("mb:http://s#item=m1", None);
        assert_eq!(src.chosen_version("m1"), None);
    }

    #[test]
    fn transcodes_keep_the_videos_proportions() {
        let ms = json!({"Id": "ms8k", "MediaStreams": [
            {"Type": "Audio"},
            {"Type": "Video", "Width": 7680, "Height": 3840, "RealFrameRate": 59.94, "BitRate": 80000000}
        ]});
        let jellyfin = "1179265010567aea9fe79a7bb9648d15";
        let t = targets_of(jellyfin, &ms);
        let mut labels: Vec<&str> = t.iter().map(|t| t.label.as_str()).collect();
        labels.dedup();
        assert_eq!(
            labels,
            ["3840p", "2880p", "2160p", "1440p", "1080p", "720p", "480p"]
        );
        assert!(t.iter().all(|t| t.seekable));
        assert_eq!(
            parse_transcode_id(&t[2].id),
            Some(("ms8k", 4320, 2160, 28_100_000))
        );
        assert_eq!(t[2].bitrate, Some(28_100_000));
        assert_eq!(
            targets_of("107", &ms)[2].bitrate,
            Some(60_000_000),
            "Emby's own list"
        );
        assert_eq!(parse_transcode_id("ms/1x2"), None);
        assert!(targets_of("1", &json!({"Id": "a", "MediaStreams": []})).is_empty());

        let url = transcode_url(
            "http://jf:8096",
            "item 1",
            "ms8k",
            (4320, 2160, 25_312_500),
            61.5,
            Some("4"),
            6,
            None,
            "p1",
            "dev",
            "tok",
        );
        assert!(url.starts_with("http://jf:8096/Videos/item%201/stream.ts?MediaSourceId=ms8k&"));
        assert!(!url.contains("Subtitle"));
        for part in [
            "&PlaySessionId=p1&",
            "&MaxWidth=4320&MaxHeight=2160&VideoBitrate=25312500&",
            "&AudioCodec=aac&",
            "&AudioBitrate=384000&TranscodingMaxAudioChannels=6&",
            "&AllowVideoStreamCopy=false&AllowAudioStreamCopy=false&",
            "&StartTimeTicks=615000000&",
            "&AudioStreamIndex=4&",
        ] {
            assert!(url.contains(part), "{part} in {url}");
        }
        assert!(url.ends_with("&api_key=tok"));

        let url = transcode_url(
            "http://jf:8096",
            "1",
            "ms8k",
            (1920, 1080, 8_000_000),
            0.0,
            None,
            8,
            Some(("8", "pgssub")),
            "p1",
            "dev",
            "",
        );
        assert!(
            url.contains("/stream.mkv?"),
            "MPEG-TS has no place for them"
        );
        assert!(url.ends_with("&SubtitleStreamIndex=8&SubtitleMethod=Embed&SubtitleCodec=pgssub"));
        assert!(url.contains("&AudioCodec=aac&"), "Emby has no 7.1: {url}");
    }

    #[test]
    fn subtitles_are_embedded_as_they_are_where_matroska_takes_them() {
        let codec = |codec: &str, is_text: bool| {
            embedded_codec(&json!({"Codec": codec, "IsTextSubtitleStream": is_text}))
        };
        assert_eq!(codec("subrip", true).as_deref(), Some("subrip"));
        assert_eq!(codec("ass", true).as_deref(), Some("ass"));
        assert_eq!(codec("PGSSUB", false).as_deref(), Some("pgssub"));
        assert_eq!(codec("DVDSUB", false).as_deref(), Some("dvdsub"));
        assert_eq!(codec("mov_text", true).as_deref(), Some("srt"));
        assert_eq!(codec("DVBTXT", false), None);
        assert_eq!(codec("eia_608", true), None);
    }

    #[test]
    fn tracks_keep_the_servers_number_and_their_place_in_the_file() {
        // The same film with a subtitle file beside it.
        let jellyfin = json!({"Id": "a", "MediaStreams": [
            {"Type": "Subtitle", "Index": 0, "IsExternal": true, "Language": "eng"},
            {"Type": "Video", "Index": 1},
            {"Type": "Audio", "Index": 2, "Language": "eng", "IsDefault": true,
             "DisplayTitle": "English - Dolby Digital - Stereo - Default"},
            {"Type": "Audio", "Index": 3, "Language": "deu", "Title": "Kommentar",
             "DisplayTitle": "Kommentar - German - Dolby Digital - Stereo"},
            {"Type": "Subtitle", "Index": 4, "Language": "deu", "Codec": "PGSSUB",
             "IsForced": true, "IsTextSubtitleStream": false}
        ]});
        let emby = json!({"Id": "a", "MediaStreams": [
            {"Type": "Video", "Index": 0},
            {"Type": "Audio", "Index": 1, "Language": "eng", "IsDefault": true,
             "DisplayTitle": "English AC3 stereo (Default)"},
            {"Type": "Audio", "Index": 2, "Language": "ger", "Title": "Kommentar",
             "DisplayTitle": "German AC3 stereo"},
            {"Type": "Subtitle", "Index": 3, "Language": "ger", "Codec": "PGSSUB",
             "IsForced": true, "IsTextSubtitleStream": false},
            {"Type": "Subtitle", "Index": 4, "IsExternal": true, "Language": "en"}
        ]});
        for (ms, ids, german) in [
            (jellyfin, ["2", "3", "4"], "deu"),
            (emby, ["1", "2", "3"], "ger"),
        ] {
            let tracks = tracks_of(&ms);
            assert_eq!(
                tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
                ids
            );
            let places: Vec<_> = tracks.iter().map(|t| t.index).collect();
            assert_eq!(places, [Some(1), Some(2), Some(3)]);
            assert!(tracks[0].selected && !tracks[1].selected);
            assert!(tracks[2].subtitle && tracks[2].forced);
            assert_eq!(tracks[2].codec, "hdmv_pgs_subtitle");
            assert_eq!(tracks[1].title, "Kommentar");
            assert_eq!(tracks[1].language.as_deref(), Some(german));
        }
    }

    #[test]
    fn test_best_media_source() {
        let ms_4k = json!({
            "Id": "ms_4k",
            "Height": 2160,
            "MediaStreams": [{"Type": "Video", "Height": 2160}]
        });
        let ms_1080 = json!({
            "Id": "ms_1080",
            "Height": 1080,
            "MediaStreams": [{"Type": "Video", "Height": 1080}]
        });
        let ms_720 = json!({
            "Id": "ms_720",
            "Height": 720,
            "MediaStreams": [{"Type": "Video", "Height": 720}]
        });
        let ms_unknown = json!({
            "Id": "ms_unknown"
        });

        let sources = vec![ms_4k.clone(), ms_1080.clone(), ms_720.clone()];

        // No max_height picks tallest
        assert_eq!(best_media_source(&sources, None), Some(&ms_4k));

        // Max height 1080 picks 1080
        assert_eq!(best_media_source(&sources, Some(1080)), Some(&ms_1080));

        // Max height 720 picks 720
        assert_eq!(best_media_source(&sources, Some(720)), Some(&ms_720));

        // When all sources exceed max_height, picks smallest
        assert_eq!(best_media_source(&sources, Some(480)), Some(&ms_720));

        // Unknown height ranks lower than known heights
        let mixed = vec![ms_unknown.clone(), ms_720.clone()];
        assert_eq!(best_media_source(&mixed, None), Some(&ms_720));

        // Empty sources returns None
        assert!(best_media_source(&[], None).is_none());
    }

    #[test]
    fn test_quick_connect_parse() {
        let init_v = json!({
            "Code": "123456",
            "Secret": "sec-abcdef"
        });
        let state = parse_quick_connect_initiate(&init_v, "http://server/quickconnect").unwrap();
        assert_eq!(state.code, "123456");
        assert_eq!(state.secret, "sec-abcdef");

        let connect_pending = json!({
            "Authenticated": false
        });
        let (auth, tok, uid) = parse_quick_connect_connect(&connect_pending);
        assert!(!auth);
        assert!(tok.is_none());
        assert!(uid.is_none());

        let connect_done = json!({
            "Authenticated": true,
            "AccessToken": "token_xyz",
            "UserId": "user_789"
        });
        let (auth, tok, uid) = parse_quick_connect_connect(&connect_done);
        assert!(auth);
        assert_eq!(tok.as_deref(), Some("token_xyz"));
        assert_eq!(uid.as_deref(), Some("user_789"));
    }

    #[test]
    fn test_video_3d_format_parse() {
        let v_hsbs = json!({
            "Video3DFormat": "HalfSideBySide"
        });
        assert_eq!(
            video_3d_format(&v_hsbs),
            Some(VideoFormat::new(
                Projection::Flat,
                StereoLayout::HalfSideBySide
            ))
        );

        let v_stream = json!({
            "MediaStreams": [
                {"Type": "Audio"},
                {"Type": "Video", "Video3DFormat": "FullSideBySide"}
            ]
        });
        assert_eq!(
            video_3d_format(&v_stream),
            Some(VideoFormat::new(Projection::Flat, StereoLayout::SideBySide))
        );
    }

    #[test]
    fn deletes_playable_items_and_checks_can_delete_permission() {
        use crate::test_server::{TestServer, resp};

        let server = TestServer::start(|r| match (r.method.as_str(), r.path()) {
            ("GET", "/Users/u1/Items/del1") => resp(
                200,
                serde_json::to_vec(&json!({
                    "Id": "del1", "Name": "Allowed", "Type": "Movie", "CanDelete": true
                }))
                .unwrap(),
                &[("Content-Type", "application/json")],
            ),
            ("GET", "/Users/u1/Items/nodel1") => resp(
                200,
                serde_json::to_vec(&json!({
                    "Id": "nodel1", "Name": "Locked", "Type": "Movie", "CanDelete": false
                }))
                .unwrap(),
                &[("Content-Type", "application/json")],
            ),
            ("GET", "/Users/u1/Items/ser1") => resp(
                200,
                serde_json::to_vec(&json!({
                    "Id": "ser1", "Name": "Series", "Type": "Series", "CanDelete": true
                }))
                .unwrap(),
                &[("Content-Type", "application/json")],
            ),
            ("DELETE", "/Items/del1" | "/Items/ser1") => resp(204, Vec::new(), &[]),
            ("DELETE", "/Items/nodel1") => resp(403, Vec::new(), &[]),
            _ => resp(404, Vec::new(), &[]),
        });
        let source = MediaBrowserSource::new(&MediaBrowserConfig {
            id: "jf".into(),
            name: "Jellyfin".into(),
            url: server.base.clone(),
            credentials: None,
            user_id: Some("u1".into()),
            access_token: Some("tok".into()),
            insecure_tls: false,
            parallel_downloads: false,
            folders_library: false,
            max_height: None,
        })
        .unwrap();
        assert!(source.can_delete());

        let allowed_loc = crate::location::encode("jf", "mb", "item=del1");
        let locked_loc = crate::location::encode("jf", "mb", "item=nodel1");
        let folder_loc = crate::location::encode("jf", "mb", "folder=f1");

        let series_loc = crate::location::encode("jf", "mb", "item=ser1");

        assert_eq!(source.delete_allowed(&folder_loc), Some(false));
        assert_eq!(source.delete_allowed(&allowed_loc), None);
        assert!(source.ask_delete_allowed(&allowed_loc).unwrap());
        assert_eq!(source.delete_allowed(&allowed_loc), Some(true));
        assert!(!source.ask_delete_allowed(&locked_loc).unwrap());
        assert_eq!(source.delete_allowed(&locked_loc), Some(false));
        assert!(!source.ask_delete_allowed(&series_loc).unwrap());

        source.delete(&allowed_loc).unwrap();
        assert!(matches!(source.delete(&locked_loc), Err(Error::Auth(_))));
        for refused in [&folder_loc, &series_loc] {
            assert!(matches!(
                source.delete(refused),
                Err(Error::InvalidLocation { .. })
            ));
        }
        assert_eq!(
            server.count(|r| r.method == "DELETE" && r.path() == "/Items/ser1"),
            0,
            "a series is never deleted"
        );
    }
}
