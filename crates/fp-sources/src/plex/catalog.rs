//! Maps Plex library and metadata responses to the shared catalog, keeping
//! Plex's item types, query keys and pagination inside this adapter.

use super::{BACKDROP, LANDSCAPE, LISTING_LIMIT, PAGE_LIMIT, POSTER, PlexSource, container};
use crate::catalog::{
    Catalog, CatalogCapabilities, CatalogFacets, CatalogFilter, CatalogHome, CatalogItem,
    CatalogKind, CatalogLanguage, CatalogPage, CatalogQuery, CatalogSort, CatalogVersion,
    CatalogVideoType, CatalogWidth, ExtraKind,
};
use crate::error::{Error, Result};
use crate::json::{array, boolean, num, text, uint};
use crate::urlutil::encode_form_value;
use fp_core::format::detect_from_name;
use fp_core::source::Entry;
use fp_core::sync::lock;
use serde_json::Value;
use std::collections::HashSet;

/// The videos in progress and next up, directly: `/hubs/continueWatching`
/// without `/items` wraps them in a hub.
const CONTINUE_WATCHING: &str = "/hubs/continueWatching/items";

/// The id of the playlists library: Plex keeps playlists apart from its
/// libraries, and its apps show them as one.
const PLAYLISTS: &str = "playlists";

const AUDIO_LANGUAGE: &str = "audioLanguage";
const SUBTITLE_LANGUAGE: &str = "subtitleLanguage";

impl PlexSource {
    pub(super) fn libraries(&self) -> Result<Vec<CatalogItem>> {
        self.client()?;
        // Sections is available to shared users too; section/all is the
        // main provider's newer endpoint and is not universal on older PMS.
        let v = match self.json("/library/sections") {
            Ok(v) => v,
            Err(Error::NotFound(_)) => self.json("/library/sections/all")?,
            Err(e) => return Err(e),
        };
        Ok(array(container(&v), "Directory")
            .iter()
            .filter_map(|section| {
                let typ = text(section, "type")?;
                if !matches!(typ.as_str(), "movie" | "show" | "video") {
                    return None;
                }
                let id = text(section, "key")?;
                let item = CatalogItem {
                    id: format!("section:{id}"),
                    name: text(section, "title").unwrap_or_default(),
                    kind: CatalogKind::Library,
                    collection_type: Some(
                        match typ.as_str() {
                            "movie" => "movies",
                            "show" => "tvshows",
                            _ => "homevideos",
                        }
                        .into(),
                    ),
                    location: self.location("section", &id, None),
                    poster: text(section, "thumb").and_then(|p| self.image(&p, POSTER)),
                    backdrop: text(section, "art").and_then(|p| self.image(&p, BACKDROP)),
                    ..Default::default()
                };
                Some(item)
            })
            .collect())
    }

    /// The videos in progress and next up; none when the server can't say.
    fn continue_watching(&self) -> Vec<CatalogItem> {
        self.json(&format!("{CONTINUE_WATCHING}?X-Plex-Container-Size=20"))
            .map(|v| {
                array(container(&v), "Metadata")
                    .iter()
                    .filter_map(|v| self.catalog_item(v))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `libraries`, then the playlists where there are any and our own
    /// Folders library where it is asked for.
    fn with_playlists_and_folders(&self, mut libraries: Vec<CatalogItem>) -> Vec<CatalogItem> {
        let playlists = self
            .json("/playlists?playlistType=video&X-Plex-Container-Start=0&X-Plex-Container-Size=1");
        match playlists {
            Ok(v) if !array(container(&v), "Metadata").is_empty() => {
                // Named by the app, in the interface's language.
                libraries.push(CatalogItem {
                    id: PLAYLISTS.into(),
                    kind: CatalogKind::Library,
                    collection_type: Some("playlists".into()),
                    location: self.location("playlists", "all", None),
                    ..Default::default()
                });
            }
            Ok(_) => {}
            Err(e) => log::debug!("playlists on {}: {e}", self.name),
        }
        if lock(&self.config).folders_library {
            let location = self.location("folders", "all", None);
            libraries.push(CatalogItem::folders_library(location));
        }
        libraries
    }

    pub(super) fn catalog_item(&self, v: &Value) -> Option<CatalogItem> {
        let id = text(v, "ratingKey")?;
        let kind = match text(v, "type")?.as_str() {
            "movie" if text(v, "subtype").as_deref() == Some("clip") => CatalogKind::Video,
            "movie" => CatalogKind::Movie,
            "show" => CatalogKind::Series,
            "season" => CatalogKind::Season,
            "episode" => CatalogKind::Episode,
            "clip" | "video" => CatalogKind::Video,
            "collection" => CatalogKind::BoxSet,
            "playlist" => CatalogKind::Playlist,
            "folder" => CatalogKind::Folder,
            _ => return None,
        };
        let versions: Vec<CatalogVersion> = array(v, "Media")
            .iter()
            .filter_map(|media| {
                let id = text(media, "id")?;
                let path = array(media, "Part").first().and_then(|p| text(p, "file"));
                let video = array(media, "Part")
                    .iter()
                    .flat_map(|p| array(p, "Stream"))
                    .find(|s| num(s, "streamType") == Some(1.0));
                let range = video.and_then(|s| {
                    if boolean(s, "DOVIPresent") == Some(true) {
                        Some("Dolby Vision".into())
                    } else if uint(s, "bitDepth").is_some_and(|n| n > 8)
                        && text(s, "colorTrc")
                            .is_some_and(|s| s.contains("smpte2084") || s.contains("arib"))
                    {
                        Some("HDR".into())
                    } else {
                        None
                    }
                });
                Some(CatalogVersion {
                    id,
                    name: text(media, "videoResolution")
                        .map(|s| {
                            if s.chars().all(|c| c.is_ascii_digit()) {
                                format!("{s}p")
                            } else {
                                s
                            }
                        })
                        .unwrap_or_default(),
                    height: uint(media, "height"),
                    codec: text(media, "videoCodec")
                        .or_else(|| video.and_then(|s| text(s, "codec"))),
                    range,
                    size: array(media, "Part").iter().try_fold(0u64, |sum, p| {
                        num(p, "size").map(|n| sum.saturating_add(n.max(0.0) as u64))
                    }),
                    format: path.as_deref().and_then(detect_from_name),
                    note: None,
                })
            })
            .collect();
        let selected = lock(&self.versions).get(&id).cloned();
        let selected_media = self.choose_media(v, selected.as_deref()).ok();
        let format = selected_media
            .and_then(|m| array(m, "Part").first())
            .and_then(|p| text(p, "file"))
            .as_deref()
            .and_then(detect_from_name)
            .or_else(|| text(v, "title").as_deref().and_then(detect_from_name));
        let thumb = text(v, "thumb")
            .or_else(|| text(v, "parentThumb"))
            .or_else(|| text(v, "grandparentThumb"))
            .or_else(|| text(v, "composite"));
        let art = text(v, "art").or_else(|| text(v, "grandparentArt"));
        // An episode's thumb is its still, wider than anything's poster.
        let wide = if kind == CatalogKind::Episode {
            thumb.as_ref().or(art.as_ref())
        } else {
            art.as_ref().or(thumb.as_ref())
        };
        let landscape = wide.and_then(|p| self.image(p, LANDSCAPE));
        let poster = thumb.and_then(|p| self.image(&p, POSTER));
        let backdrop = art.and_then(|p| self.image(&p, BACKDROP));
        let unplayed = num(v, "leafCount")
            .zip(num(v, "viewedLeafCount"))
            .map(|(n, v)| (n - v).max(0.0) as u32);
        // A show's or season's viewCount counts plays and stays up when
        // episodes are marked unwatched: only its episodes say it is finished.
        let viewed = match kind {
            CatalogKind::Series | CatalogKind::Season => {
                unplayed == Some(0) && num(v, "leafCount").is_some_and(|n| n > 0.0)
            }
            _ => num(v, "viewCount").unwrap_or(0.0) > 0.0,
        };
        Some(CatalogItem {
            id: id.clone(),
            name: text(v, "title").unwrap_or_default(),
            kind,
            overview: text(v, "summary"),
            year: num(v, "year").map(|n| n as i32),
            runtime: num(v, "duration").map(|n| n / 1000.0),
            community_rating: num(v, "audienceRating")
                .or_else(|| num(v, "rating"))
                .map(|n| n as f32),
            official_rating: text(v, "contentRating"),
            genres: tags(v, "Genre"),
            tags: Vec::new(),
            studios: text(v, "studio").into_iter().collect(),
            people: array(v, "Role")
                .iter()
                .filter_map(|p| Some((text(p, "tag")?, text(p, "role").unwrap_or_default())))
                .collect(),
            series_id: text(v, "grandparentRatingKey").or_else(|| {
                (kind == CatalogKind::Season)
                    .then(|| text(v, "parentRatingKey"))
                    .flatten()
            }),
            series_name: text(v, "grandparentTitle").or_else(|| {
                (kind == CatalogKind::Season)
                    .then(|| text(v, "parentTitle"))
                    .flatten()
            }),
            season_id: (kind == CatalogKind::Episode)
                .then(|| text(v, "parentRatingKey"))
                .flatten(),
            index: num(v, "index").map(|n| n.max(0.0) as u32),
            parent_index: num(v, "parentIndex").map(|n| n.max(0.0) as u32),
            child_count: num(v, "childCount")
                .or_else(|| num(v, "leafCount"))
                .map(|n| n.max(0.0) as u32),
            played: viewed,
            position: num(v, "viewOffset").map_or(0.0, |n| n / 1000.0),
            unplayed,
            added: num(v, "addedAt").map(|n| n as i64),
            last_played: num(v, "lastViewedAt").map(|n| n as i64),
            landscape,
            poster,
            backdrop,
            location: self.location("item", &id, None),
            format,
            versions,
            version: selected,
            can_delete: kind.playable() && self.cached_allow_deletion().unwrap_or(false),
            can_download: kind.playable() && self.cached_allow_sync().unwrap_or(false),
            extra: text(v, "extraType")
                .map(|_| extra_kind(&text(v, "subtype").unwrap_or_default())),
            ..Default::default()
        })
    }

    /// An actor a search found.
    fn person(&self, v: &Value) -> Option<CatalogItem> {
        let id = text(v, "id")?;
        // Plex sends an icon of its own for someone without a picture.
        let thumb = text(v, "thumb").filter(|t| !t.starts_with("/:/resources/"));
        Some(CatalogItem {
            name: text(v, "tag")?,
            kind: CatalogKind::Person,
            location: self.location("person", &id, None),
            poster: thumb.and_then(|t| self.portrait(&t, POSTER)),
            id,
            ..Default::default()
        })
    }

    pub(super) fn choose_media<'a>(
        &self,
        item: &'a Value,
        selected: Option<&str>,
    ) -> Result<&'a Value> {
        let media = array(item, "Media");
        if let Some(id) = selected {
            if let Some(chosen) = media.iter().find(|m| text(m, "id").as_deref() == Some(id)) {
                return Ok(chosen);
            }
            // Its file was replaced on the server. The video is still there.
            log::info!("Plex version {id} is gone; choosing another");
        }
        let max = lock(&self.config).max_height;
        media
            .iter()
            .filter(|m| max.is_none_or(|max| uint(m, "height").is_none_or(|h| h <= max)))
            .max_by_key(|m| uint(m, "height").unwrap_or(0))
            .or_else(|| {
                media
                    .iter()
                    .min_by_key(|m| uint(m, "height").unwrap_or(u32::MAX))
            })
            .ok_or_else(|| Error::Unsupported("Plex item has no playable media version".into()))
    }

    /// One request's page, and how many items the server sent: more than
    /// the page has when some aren't kept.
    fn page(&self, path: &str, query: &CatalogQuery) -> Result<(CatalogPage, usize)> {
        let v = self.json(path)?;
        let c = container(&v);
        let raw = array(c, "Metadata");
        let mut items: Vec<_> = raw.iter().filter_map(|v| self.catalog_item(v)).collect();
        if !query.types.is_empty() {
            items.retain(|i| {
                query.types.contains(&i.kind)
                    || (matches!(i.kind, CatalogKind::Movie | CatalogKind::Video)
                        && query
                            .types
                            .iter()
                            .any(|k| matches!(k, CatalogKind::Movie | CatalogKind::Video)))
            });
        }
        let offset = num(c, "offset").map_or(query.start, |n| n.max(0.0) as usize);
        if offset != query.start && !raw.is_empty() {
            return Err(Error::parse(
                "Plex page",
                "server returned a different page offset",
            ));
        }
        let total = num(c, "totalSize")
            .map(|n| n.max(0.0) as usize)
            .unwrap_or_else(|| offset.saturating_add(raw.len()));
        let page = CatalogPage {
            items,
            total,
            more: false,
        };
        Ok((page, raw.len()))
    }

    /// Up to `query.limit` items from `query.start`, over as many requests as
    /// Plex's page limit takes. A grid reloading all it shows can ask for more
    /// than one page holds.
    fn listing(&self, query: &CatalogQuery) -> Result<CatalogPage> {
        let wanted = query.limit.max(1);
        let mut q = query.clone();
        let mut sent = 0;
        let mut items = Vec::new();
        let mut last_first = None;
        loop {
            q.limit = (wanted - sent).min(PAGE_LIMIT);
            let (page, raw) = self.page(&self.query_path(&q)?, &q)?;
            if wanted >= LISTING_LIMIT && page.total > LISTING_LIMIT {
                return Err(Error::Unsupported("Plex listing is too large".into()));
            }
            let first = page.items.first().map(|i| i.id.clone());
            if first.is_some() && first == last_first {
                return Err(Error::parse(
                    "Plex listing",
                    "server listing did not advance",
                ));
            }
            last_first = first;
            items.extend(page.items);
            sent += raw;
            q.start += raw;
            if raw == 0 || sent >= wanted || q.start >= page.total {
                return Ok(CatalogPage {
                    items,
                    total: page.total,
                    more: false,
                });
            }
        }
    }

    pub(super) fn whole_listing(&self, query: CatalogQuery) -> Result<Vec<CatalogItem>> {
        let page = self.items(&CatalogQuery {
            start: 0,
            limit: LISTING_LIMIT,
            ..query
        })?;
        Ok(page.items)
    }

    /// The Folders library: each library, listed as its folders.
    pub(super) fn library_folders(&self) -> Result<Vec<Entry>> {
        Ok(self
            .libraries()?
            .into_iter()
            .filter_map(|l| {
                let section = l.id.strip_prefix("section:")?;
                let location = self.location("folder", section, None);
                Some(crate::dir_entry(l.name, location, None))
            })
            .collect())
    }

    /// A folder of a library as it is on the server's disks: `id` is the
    /// library's, then for a folder under its top ":" and Plex's number for
    /// that.
    pub(super) fn folder(&self, id: &str) -> Result<Vec<Entry>> {
        let (section, parent) = match id.split_once(':') {
            Some((section, parent)) => (section, Some(parent)),
            None => (id, None),
        };
        let mut path = format!(
            "/library/sections/{}/folder?X-Plex-Container-Size={PAGE_LIMIT}",
            encode_form_value(section)
        );
        if let Some(parent) = parent {
            path += &format!("&parent={}", encode_form_value(parent));
        }
        let mut entries = Vec::new();
        let mut start = 0;
        loop {
            let v = self.json(&format!("{path}&X-Plex-Container-Start={start}"))?;
            let c = container(&v);
            let raw = array(c, "Metadata");
            entries.extend(raw.iter().filter_map(|v| self.folder_entry(section, v)));
            start += raw.len();
            let total = num(c, "totalSize").map_or(start, |n| n.max(0.0) as usize);
            if total > LISTING_LIMIT {
                return Err(Error::Unsupported("Plex listing is too large".into()));
            }
            if raw.is_empty() || start >= total {
                return Ok(entries);
            }
        }
    }

    /// A folder has only a name and the address that lists it.
    fn folder_entry(&self, section: &str, v: &Value) -> Option<Entry> {
        if text(v, "ratingKey").is_none() {
            let key = text(v, "key")?;
            let (_, query) = key.split_once('?')?;
            let (_, parent) =
                url::form_urlencoded::parse(query.as_bytes()).find(|(name, _)| name == "parent")?;
            let id = format!("{section}:{parent}");
            return Some(crate::dir_entry(
                text(v, "title")?,
                self.location("folder", &id, None),
                None,
            ));
        }
        let item = self.catalog_item(v)?;
        let mut e = item.to_entry();
        e.size = item.versions.first().and_then(|v| v.size);
        e.progress = Some(item.progress().unwrap_or(0.0));
        e.played = item.played;
        Some(e)
    }

    fn query_path(&self, query: &CatalogQuery) -> Result<String> {
        let page = format!(
            "X-Plex-Container-Start={}&X-Plex-Container-Size={}",
            query.start,
            query.limit.clamp(1, PAGE_LIMIT)
        );
        if query.playlist {
            let id = query.parent.as_deref().unwrap_or_default();
            return Ok(format!("/playlists/{}/items?{page}", encode_form_value(id)));
        }
        if query.parent.as_deref() == Some(PLAYLISTS) {
            return Ok(format!(
                "/playlists?playlistType=video&sort=titleSort:asc&{page}"
            ));
        }
        if query.filter == CatalogFilter::Favorites
            || query
                .video_types
                .iter()
                .any(|t| *t != CatalogVideoType::Hdr)
            || !query.tags.is_empty()
        {
            return Err(Error::Unsupported(
                "this Plex catalog filter is not available".into(),
            ));
        }
        let (path, section) = match query.parent.as_deref() {
            Some(p) if p.starts_with("section:") => {
                let section = p.trim_start_matches("section:");
                (
                    format!("/library/sections/{}/all", encode_form_value(section)),
                    Some(section),
                )
            }
            Some(p) => (
                format!("/library/metadata/{}/children", encode_form_value(p)),
                None,
            ),
            None => ("/library/all".to_string(), None),
        };
        let mut url =
            url::Url::parse(&format!("http://placeholder{path}")).expect("an encoded path");
        {
            let mut p = url.query_pairs_mut();
            p.append_pair("X-Plex-Container-Start", &query.start.to_string());
            p.append_pair(
                "X-Plex-Container-Size",
                &query.limit.clamp(1, PAGE_LIMIT).to_string(),
            );
            let key = match query.sort {
                CatalogSort::Name => "titleSort",
                CatalogSort::Added => "addedAt",
                CatalogSort::Released => "originallyAvailableAt",
                CatalogSort::Rating => "audienceRating",
                CatalogSort::Runtime => "duration",
                CatalogSort::LastWatched => "lastViewedAt",
                CatalogSort::Random => "random",
            };
            p.append_pair(
                "sort",
                &format!("{key}:{}", if query.descending { "desc" } else { "asc" }),
            );
            if let Some(person) = &query.person {
                // Films, shows and episodes together, which one type isn't.
                p.append_pair("actor", person);
            } else if let Some(kind) = query.types.first().and_then(|k| type_number(*k)) {
                p.append_pair("type", kind);
            }
            if !query.search.trim().is_empty() {
                p.append_pair("title", query.search.trim());
            }
            match query.filter {
                CatalogFilter::Unplayed => {
                    p.append_pair("unwatched", "1");
                }
                CatalogFilter::Resumable => {
                    p.append_pair("inProgress", "1");
                }
                _ => {}
            }
            for (key, values) in [("genre", &query.genres), ("studio", &query.studios)] {
                if !values.is_empty() {
                    let section = section.ok_or_else(|| {
                        Error::Unsupported("Plex facets require a library".into())
                    })?;
                    let values: Vec<_> = values
                        .iter()
                        .map(|name| {
                            if key == "studio" {
                                // Studios are strings, not genre IDs. PMS's
                                // choice key may already be URL-encoded. It
                                // splits values at commas, then decodes each,
                                // so a comma in a name is escaped once more.
                                name.replace('%', "%25").replace(',', "%2C")
                            } else {
                                lock(&self.facets)
                                    .get(&format!("{section}/{key}/{name}"))
                                    .cloned()
                                    .unwrap_or_else(|| name.clone())
                            }
                        })
                        .collect();
                    // String equality is `studio==...`; plain `studio=...`
                    // performs a substring match instead.
                    p.append_pair(
                        if key == "studio" { "studio=" } else { key },
                        &values.join(","),
                    );
                }
            }
            if let Some(width) = query.width {
                let named = match width {
                    CatalogWidth::Sd => "sd,480,576",
                    CatalogWidth::AtLeast(..=1280) => "720,1080,2k,4k,8k",
                    CatalogWidth::AtLeast(..=3840) => "4k,8k",
                    CatalogWidth::AtLeast(_) => "8k",
                };
                p.append_pair("resolution", named);
            }
            if query.video_types.contains(&CatalogVideoType::Hdr) {
                p.append_pair("hdr", "1");
            }
            if !query.age_ratings.is_empty() {
                p.append_pair("contentRating", &query.age_ratings.join(","));
            }
            for (key, languages) in [
                (AUDIO_LANGUAGE, &query.audio_languages),
                (SUBTITLE_LANGUAGE, &query.subtitle_languages),
            ] {
                if !languages.is_empty() {
                    p.append_pair(key, &CatalogLanguage::any_of(languages));
                }
            }
            if !query.years.is_empty() {
                p.append_pair(
                    "year",
                    &query
                        .years
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                );
            }
        }
        Ok(format!(
            "{}?{}",
            url.path(),
            url.query().unwrap_or_default()
        ))
    }

    /// Path and query string of how many items of a library's listing start
    /// with each character.
    fn letters_path(&self, query: &CatalogQuery) -> Result<String> {
        let all = self.query_path(&CatalogQuery {
            start: 0,
            limit: PAGE_LIMIT,
            ..query.clone()
        })?;
        Ok(all.replacen("/all?", "/firstCharacter?", 1))
    }

    fn facet(&self, section: &str, kind: &str) -> Result<Vec<String>> {
        let v = self.json(&format!(
            "/library/sections/{}/{kind}",
            encode_form_value(section)
        ))?;
        let mut names = Vec::new();
        for d in array(container(&v), "Directory") {
            if let (Some(name), Some(key)) = (text(d, "title"), text(d, "key")) {
                lock(&self.facets).insert(format!("{section}/{kind}/{name}"), key);
                names.push(name);
            }
        }
        Ok(names)
    }

    /// Field `field` of what a library lists at `kind`: nothing when it has
    /// no such list, as older servers don't.
    fn choices(&self, section: &str, kind: &str, field: &str) -> Vec<String> {
        match self.json(&format!(
            "/library/sections/{}/{kind}",
            encode_form_value(section)
        )) {
            Ok(v) => array(container(&v), "Directory")
                .iter()
                .filter_map(|d| text(d, field))
                .collect(),
            Err(e) => {
                log::debug!("filters of {}: {e}", self.name);
                Vec::new()
            }
        }
    }
}

impl Catalog for PlexSource {
    fn capabilities(&self) -> CatalogCapabilities {
        CatalogCapabilities {
            favorites: false,
            // It calls 5K and 6K videos 4k.
            widths: &[1280, 3840, 7680],
            tags: false,
            ..CatalogCapabilities::default()
        }
    }

    fn home(&self) -> Result<CatalogHome> {
        let libraries = self.libraries()?;
        let mut latest = Vec::new();
        for library in &libraries {
            let page = self.items(&CatalogQuery {
                parent: Some(library.id.clone()),
                sort: CatalogSort::Added,
                descending: true,
                limit: 12,
                ..Default::default()
            });
            match page {
                Ok(page) if !page.items.is_empty() => latest.push((library.clone(), page.items)),
                Ok(_) => {}
                Err(e) => log::debug!("latest in {} on {}: {e}", library.name, self.name),
            }
        }
        Ok(CatalogHome {
            resume: self.continue_watching(),
            libraries: self.with_playlists_and_folders(libraries),
            latest,
            ..CatalogHome::default()
        })
    }

    fn front(&self, _retry: bool) -> Result<CatalogHome> {
        Ok(CatalogHome {
            libraries: self.with_playlists_and_folders(self.libraries()?),
            resume: self.continue_watching(),
            ..CatalogHome::default()
        })
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<(&'static str, Vec<CatalogItem>)>> {
        let v = self.json(&format!(
            "/hubs/search?query={}&limit={}",
            encode_form_value(query),
            limit.clamp(1, PAGE_LIMIT)
        ))?;
        let mut groups: Vec<(&'static str, Vec<CatalogItem>)> = Vec::new();
        let mut people: Vec<CatalogItem> = Vec::new();
        for hub in array(container(&v), "Hub") {
            let typ = text(hub, "type").unwrap_or_default();
            if typ == "actor" {
                // Someone is found once in each library they are in.
                for person in array(hub, "Directory") {
                    if let Some(person) = self.person(person)
                        && people.iter().all(|p| p.id != person.id)
                    {
                        people.push(person);
                    }
                }
                continue;
            }
            let title = match typ.as_str() {
                "movie" => "Movies",
                "show" => "Shows",
                "collection" => "Collections",
                "episode" | "clip" => "Videos",
                _ => continue,
            };
            let found: Vec<_> = array(hub, "Metadata")
                .iter()
                .filter_map(|v| self.catalog_item(v))
                .collect();
            if found.is_empty() {
                continue;
            }
            if let Some((_, items)) = groups.iter_mut().find(|(k, _)| *k == title) {
                items.extend(found);
            } else {
                groups.push((title, found));
            }
        }
        if !people.is_empty() {
            groups.push(("People", people));
        }
        Ok(groups)
    }

    fn items(&self, query: &CatalogQuery) -> Result<CatalogPage> {
        if !query.ids.is_empty() {
            let mut items = Vec::new();
            for chunk in query.ids.chunks(60) {
                let ids = chunk
                    .iter()
                    .map(|id| encode_form_value(id))
                    .collect::<Vec<_>>()
                    .join(",");
                match self.json(&format!("/library/metadata/{ids}")) {
                    Ok(value) => {
                        let mut found: std::collections::HashMap<_, _> =
                            array(container(&value), "Metadata")
                                .iter()
                                .filter_map(|v| self.catalog_item(v).map(|i| (i.id.clone(), i)))
                                .collect();
                        items.extend(chunk.iter().filter_map(|id| found.remove(id)));
                    }
                    Err(Error::NotFound(_)) => {
                        for id in chunk {
                            match self.item(id) {
                                Ok(item) => items.push(item),
                                Err(Error::NotFound(_)) => {}
                                Err(e) => return Err(e),
                            }
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
            return Ok(CatalogPage {
                total: items.len(),
                items,
                more: false,
            });
        }
        self.listing(query)
    }

    fn shuffled(&self, query: &CatalogQuery) -> Result<Vec<String>> {
        let listed = self.whole_listing(CatalogQuery {
            sort: CatalogSort::Name,
            ..query.clone()
        })?;
        let mut seen = HashSet::new();
        let mut ids: Vec<String> = listed
            .into_iter()
            .map(|item| item.id)
            .filter(|id| seen.insert(id.clone()))
            .collect();
        // PMS random pagination is not stable. Snapshot by a stable sort,
        // then assign each id a local seeded key exactly once.
        let seed = fp_core::time::now_ms();
        ids.sort_by_cached_key(|id| fp_core::shuffle::key(seed, id));
        Ok(ids)
    }

    /// Only a library's own listing: Plex counts no others by letter.
    fn has_letters(&self, query: &CatalogQuery) -> bool {
        query.by_title()
            && query
                .parent
                .as_deref()
                .is_some_and(|p| p.starts_with("section:"))
    }

    fn letter_start(&self, query: &CatalogQuery, letter: char) -> Result<usize> {
        let v = self.json(&self.letters_path(query)?)?;
        // `#`, A to Z, then other scripts, as their characters compare.
        Ok(array(container(&v), "Directory")
            .iter()
            .filter(|d| {
                let first = text(d, "title").and_then(|t| t.chars().next());
                first.is_some_and(|c| {
                    if query.descending {
                        c > letter
                    } else {
                        c < letter
                    }
                })
            })
            .filter_map(|d| num(d, "size"))
            .map(|size| size.max(0.0) as usize)
            .sum())
    }

    fn facets(&self, query: &CatalogQuery) -> Result<CatalogFacets> {
        let Some(section) = query
            .parent
            .as_deref()
            .and_then(|p| p.strip_prefix("section:"))
        else {
            return Ok(CatalogFacets::default());
        };
        let genres = self.facet(section, "genre")?;
        let studios = self.facet(section, "studio")?;
        let mut years: Vec<i32> = self
            .facet(section, "year")?
            .iter()
            .filter_map(|s| s.parse().ok())
            .collect();
        years.sort_unstable_by(|a, b| b.cmp(a));
        // Which others a library has depends on its kind and the server.
        let filters = self.choices(section, "filters", "filter");
        let choices = |kind: &str| {
            if filters.iter().any(|f| f == kind) {
                self.choices(section, kind, "key")
            } else {
                Vec::new()
            }
        };
        let mut age_ratings = choices("contentRating");
        // Its word for those without one.
        age_ratings.retain(|r| r != "None");
        Ok(CatalogFacets {
            genres,
            studios,
            years,
            tags: Vec::new(),
            video_types: filters
                .iter()
                .any(|f| f == "hdr")
                .then_some(CatalogVideoType::Hdr)
                .into_iter()
                .collect(),
            age_ratings,
            audio_languages: CatalogLanguage::of(choices(AUDIO_LANGUAGE)),
            subtitle_languages: CatalogLanguage::of(choices(SUBTITLE_LANGUAGE)),
        })
    }

    fn item(&self, id: &str) -> Result<CatalogItem> {
        if id.starts_with("section:") {
            return self
                .libraries()?
                .into_iter()
                .find(|i| i.id == id)
                .ok_or_else(|| Error::NotFound("Plex library".into()));
        }
        self.catalog_item(&self.raw_item(id)?)
            .ok_or_else(|| Error::Unsupported("Plex item is not a video".into()))
    }

    fn seasons(&self, series: &str) -> Result<Vec<CatalogItem>> {
        self.all_children(series, Some(CatalogKind::Season))
    }
    fn extras(&self, id: &str) -> Result<Vec<CatalogItem>> {
        let v = self.json(&format!(
            "/library/metadata/{}/extras",
            encode_form_value(id)
        ))?;
        Ok(array(container(&v), "Metadata")
            .iter()
            .filter_map(|raw| self.catalog_item(raw))
            .filter(|i| i.kind.playable() && i.extra.is_some())
            .collect())
    }
    fn episodes(&self, series: &str, season: Option<&str>) -> Result<Vec<CatalogItem>> {
        match season {
            Some(season) => self.all_children(season, Some(CatalogKind::Episode)),
            None => {
                let mut episodes = Vec::new();
                for season in self.seasons(series)? {
                    episodes.extend(self.all_children(&season.id, Some(CatalogKind::Episode))?);
                }
                Ok(episodes)
            }
        }
    }
    fn next_up(&self, series: Option<&str>, limit: usize) -> Result<Vec<CatalogItem>> {
        let v = self.json(&format!("{CONTINUE_WATCHING}?X-Plex-Container-Size=100"))?;
        Ok(array(container(&v), "Metadata")
            .iter()
            .filter_map(|v| self.catalog_item(v))
            .filter(|i| {
                i.kind == CatalogKind::Episode
                    && series.is_none_or(|s| i.series_id.as_deref() == Some(s))
            })
            .take(limit)
            .collect())
    }
    fn set_played(&self, id: &str, played: bool) -> Result<()> {
        self.request(
            "PUT",
            &format!(
                "/:/{}?identifier=com.plexapp.plugins.library&key={}",
                if played { "scrobble" } else { "unscrobble" },
                encode_form_value(id)
            ),
            &[],
        )?;
        // Marking a show marks its episodes too.
        lock(&self.metadata).clear();
        Ok(())
    }
    fn id_of(&self, location: &str) -> Option<String> {
        let location = self.parse_location(location).ok()?;
        (location.kind == "item").then_some(location.id)
    }
    fn set_version(&self, location: &str, version: Option<&str>) {
        let Ok(location) = self.parse_location(location) else {
            return;
        };
        if location.kind != "item" {
            return;
        }
        let id = location.id;
        let mut versions = lock(&self.versions);
        match version {
            Some(v) => {
                versions.insert(id.to_string(), v.to_string());
            }
            None => {
                versions.remove(&id);
            }
        }
    }
}

impl PlexSource {
    fn all_children(&self, id: &str, kind: Option<CatalogKind>) -> Result<Vec<CatalogItem>> {
        let mut items = self.whole_listing(CatalogQuery {
            parent: Some(id.into()),
            types: kind.into_iter().collect(),
            ..Default::default()
        })?;
        if matches!(kind, Some(CatalogKind::Season | CatalogKind::Episode)) {
            items.sort_by_key(|i| (i.parent_index, i.index));
        }
        Ok(items)
    }
}

fn tags(v: &Value, key: &str) -> Vec<String> {
    array(v, key)
        .iter()
        .filter_map(|t| text(t, "tag"))
        .collect()
}
/// An extra's kind, from its `subtype`.
fn extra_kind(subtype: &str) -> ExtraKind {
    match subtype {
        "trailer" => ExtraKind::Trailer,
        "featurette" => ExtraKind::Featurette,
        "behindTheScenes" => ExtraKind::BehindTheScenes,
        "interview" => ExtraKind::Interview,
        "deletedScene" => ExtraKind::DeletedScene,
        "sceneOrSample" => ExtraKind::Scene,
        "short" => ExtraKind::Short,
        _ => ExtraKind::Other,
    }
}

fn type_number(kind: CatalogKind) -> Option<&'static str> {
    match kind {
        CatalogKind::Movie | CatalogKind::Video | CatalogKind::MusicVideo => Some("1"),
        CatalogKind::Series => Some("2"),
        CatalogKind::Season => Some("3"),
        CatalogKind::Episode => Some("4"),
        CatalogKind::BoxSet => Some("18"),
        _ => None,
    }
}
