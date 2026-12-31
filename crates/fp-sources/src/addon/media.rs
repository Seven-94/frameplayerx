//! An add-on browsed as a media server is: its script gives lists of films
//! and series, and the app draws their pages.

use super::{
    AddOnSource, CONTENT, Host, LINKS, MOST_ITEMS, Version, date, line, number, paragraphs,
    positive, text, without_paths,
};
use crate::catalog::{
    Catalog, CatalogCapabilities, CatalogControls, CatalogFacets, CatalogHome, CatalogItem,
    CatalogKind, CatalogPage, CatalogQuery, CatalogVersion, CatalogVersions,
};
use crate::error::{Error, Result};
use fp_core::sync::lock;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

/// The most a script is asked for one page of a listing.
const MOST_CALLS: usize = 12;

/// What an item is known by, in locations and as [`CatalogItem::id`]. An
/// episode's names its series, as only that knows its episodes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Key {
    List(String),
    Item(String),
    Episode(String, String),
    Season(String, Option<u32>),
}

impl Key {
    pub(super) fn read(said: &str) -> Result<Key> {
        Ok(serde_json::from_str(said)?)
    }

    fn said(&self) -> String {
        json!(self).to_string()
    }

    /// The script's own id of a video.
    pub(super) fn video(&self) -> Result<&str> {
        match self {
            Key::Item(id) | Key::Episode(_, id) => Ok(id),
            Key::List(id) | Key::Season(id, _) => Err(Error::invalid(id, "not a video")),
        }
    }
}

/// A version of a video, as it is kept to play it again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Picked {
    pub id: String,
    /// Those of the same kind share it, from one episode to the next.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<String>,
}

impl Picked {
    pub(super) fn read(said: &str) -> Option<Picked> {
        serde_json::from_str(said).ok()
    }

    pub(super) fn said(&self) -> String {
        json!(self).to_string()
    }
}

type Slot<T> = Arc<Mutex<Option<(Instant, Arc<T>)>>>;

/// What the script answered, kept for a while. However many want an answer
/// at once, it is asked for it once.
struct Answers<T>(Mutex<HashMap<String, Slot<T>>>);

impl<T> Default for Answers<T> {
    fn default() -> Self {
        Answers(Mutex::default())
    }
}

impl<T> Answers<T> {
    fn get(&self, key: &str, ask: impl FnOnce() -> Result<T>) -> Result<Arc<T>> {
        let fresh = |kept: &Option<(Instant, Arc<T>)>| {
            kept.as_ref()
                .filter(|(at, _)| at.elapsed() < LINKS)
                .map(|(_, said)| said.clone())
        };
        let slot = {
            let mut all = lock(&self.0);
            all.retain(|_, slot| slot.try_lock().map_or(true, |kept| fresh(&kept).is_some()));
            all.entry(key.to_string()).or_default().clone()
        };
        let mut slot = lock(&slot);
        if let Some(said) = fresh(&slot) {
            return Ok(said);
        }
        let said = Arc::new(ask()?);
        *slot = Some((Instant::now(), said.clone()));
        Ok(said)
    }
}

struct List {
    id: String,
    title: String,
    /// It has videos with wide pictures, not films with posters.
    videos: bool,
    genres: Vec<String>,
    search: bool,
}

/// A film, video or series with all there is to say of it.
struct Detailed {
    item: CatalogItem,
    episodes: Vec<CatalogItem>,
}

/// A listing as far as it was walked.
#[derive(Default)]
struct Walk {
    begun: Option<Instant>,
    items: Vec<CatalogItem>,
    ids: HashSet<String>,
    /// What the script wants back for those that follow.
    next: Option<Value>,
}

/// What the script said, and what was made of it.
#[derive(Default)]
struct Told {
    details: Answers<Detailed>,
    versions: Answers<CatalogVersions>,
    walks: Mutex<HashMap<String, Arc<Mutex<Walk>>>>,
    /// Of the last search.
    notice: Mutex<Option<(String, String)>>,
}

#[derive(Default)]
pub(super) struct Media {
    told: Mutex<Arc<Told>>,
    /// Those its front page has.
    lists: Mutex<Vec<List>>,
    /// The version each video opened since the app started played from last,
    /// for when no history is kept.
    playing: Mutex<HashMap<String, String>>,
}

impl Media {
    fn told(&self) -> Arc<Told> {
        lock(&self.told).clone()
    }

    pub(super) fn forget(&self) {
        *lock(&self.told) = Arc::default();
    }
}

/// The items of an answer, and what else it says.
fn items_of<'a>(host: &Host, function: &str, answer: &'a Value) -> Result<&'a [Value]> {
    match answer {
        Value::Array(items) => Ok(items),
        answer => answer["items"]
            .as_array()
            .map(Vec::as_slice)
            .ok_or_else(|| host.said(format!("{function} gave no list"))),
    }
}

fn notice_of(answer: &Value) -> Option<String> {
    line(&answer["notice"]).map(|n| without_paths(&n))
}

/// The lines of a list of texts, or of one.
fn lines(value: &Value) -> Vec<String> {
    match value {
        Value::Array(all) => all.iter().take(50).filter_map(line).collect(),
        one => line(one).into_iter().collect(),
    }
}

/// A name and a role each, or only names.
fn people(value: &Value) -> Vec<(String, String)> {
    let all = value.as_array().into_iter().flatten().take(100);
    all.filter_map(|p| match p {
        Value::Object(p) => {
            let of = |field: &str| p.get(field).and_then(line);
            Some((of("name")?, of("role").unwrap_or_default()))
        }
        name => Some((line(name)?, String::new())),
    })
    .collect()
}

fn is_media(host: &Host) -> bool {
    host.package.manifest.kind == super::Kind::Media
}

impl AddOnSource {
    /// Whether its add-on is browsed as a media server is.
    pub(super) fn is_media(&self) -> bool {
        // Asked for every frame.
        let known = lock(&self.host).as_deref().map(is_media);
        known.unwrap_or_else(|| self.host().is_ok_and(|h| is_media(&h)))
    }

    fn id_at(&self, key: &Key) -> (String, String) {
        let id = key.said();
        let location = self.at(CONTENT, &id);
        (id, location)
    }

    /// What a film, a series and an episode all have.
    fn described(&self, said: &Value, key: &Key) -> CatalogItem {
        let (id, location) = self.id_at(key);
        let year = text(&said["year"]).unwrap_or_default();
        let picture = self.picture(&said["picture"]);
        CatalogItem {
            id,
            location,
            name: line(&said["title"]).unwrap_or_default(),
            overview: paragraphs(&said["plot"]),
            year: year.get(..4).and_then(|y| y.parse().ok()),
            runtime: positive(&said["length"]),
            community_rating: positive(&said["rating"])
                .filter(|r| *r <= 10.0)
                .map(|r| r as f32),
            official_rating: line(&said["age"]),
            genres: lines(&said["genres"]),
            studios: lines(&said["studios"]),
            people: people(&said["people"]),
            added: date(&said["date"]),
            poster: self.picture(&said["poster"]).or_else(|| picture.clone()),
            landscape: picture,
            backdrop: self.picture(&said["backdrop"]),
            format: line(&said["file"]).and_then(|f| fp_core::format::detect_from_name(&f)),
            ..CatalogItem::default()
        }
    }

    fn item(&self, said: &Value) -> Option<CatalogItem> {
        let key = Key::Item(text(&said["id"])?);
        let kind = match said["kind"].as_str() {
            Some("film") => CatalogKind::Movie,
            Some("series") => CatalogKind::Series,
            _ => CatalogKind::Video,
        };
        let item = CatalogItem {
            kind,
            ..self.described(said, &key)
        };
        (!item.name.is_empty()).then_some(item)
    }

    /// The episodes that are out, season by season with the specials last.
    fn episodes_of(&self, id: &str, series: &CatalogItem, said: &Value) -> Vec<CatalogItem> {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(i64::MAX, |d| d.as_secs() as i64);
        let of_series = [&series.landscape, &series.backdrop, &series.poster];
        let of_series = of_series.into_iter().find_map(Clone::clone);
        let all = said["episodes"].as_array().into_iter().flatten();
        let mut episodes: Vec<CatalogItem> = all
            .take(MOST_ITEMS)
            .filter_map(|e| {
                let key = Key::Episode(id.to_string(), text(&e["id"])?);
                let season = number(&e["season"]);
                let mut item = CatalogItem {
                    kind: CatalogKind::Episode,
                    series_id: Some(series.id.clone()),
                    series_name: Some(series.name.clone()),
                    season_id: Some(Key::Season(id.to_string(), season).said()),
                    parent_index: season,
                    index: number(&e["episode"]),
                    ..self.described(e, &key)
                };
                item.landscape = item.landscape.or_else(|| of_series.clone());
                Some(item)
            })
            .filter(|e| e.added.is_none_or(|out| out <= now))
            .collect();
        let last = |n: Option<u32>| n.filter(|n| *n > 0).unwrap_or(u32::MAX);
        episodes.sort_by_key(|e| (last(e.parent_index), e.index.unwrap_or(u32::MAX)));
        episodes
    }

    fn detailed(&self, id: &str) -> Result<Arc<Detailed>> {
        self.media.told().details.get(id, || {
            let host = self.host()?;
            let said = host.ask("item", json!([id]))?;
            let mut item = self
                .item(&said)
                .ok_or_else(|| Error::NotFound(id.to_string()))?;
            // By whatever id it is given back.
            (item.id, item.location) = self.id_at(&Key::Item(id.to_string()));
            let episodes = self.episodes_of(id, &item, &said);
            Ok(Detailed { item, episodes })
        })
    }

    fn versions_of(&self, id: &str) -> Result<Arc<CatalogVersions>> {
        self.media.told().versions.get(id, || {
            let host = self.host()?;
            let answer = host.ask("versions", json!([id]))?;
            let versions = items_of(&host, "versions", &answer)?
                .iter()
                .take(MOST_ITEMS)
                .filter_map(|v| {
                    let picked = Picked {
                        id: text(&v["id"])?,
                        group: text(&v["group"]),
                    };
                    let file = line(&v["file"]);
                    Some(CatalogVersion {
                        id: picked.said(),
                        name: line(&v["title"])?,
                        note: paragraphs(&v["note"]),
                        height: number(&v["height"]),
                        size: positive(&v["size"]).map(|s| s as u64),
                        format: file.and_then(|f| fp_core::format::detect_from_name(&f)),
                        ..CatalogVersion::default()
                    })
                })
                .collect();
            Ok(CatalogVersions {
                versions,
                notice: notice_of(&answer),
            })
        })
    }

    /// What `play` is asked for to play video `key`, of the version `want`
    /// says, or else the one it played from last.
    pub(super) fn to_play(
        &self,
        host: &Arc<Host>,
        key: &str,
        want: Option<&Version>,
    ) -> Result<(Value, Option<String>)> {
        let of = Key::read(key)?;
        let id = of.video()?;
        if !host.package.manifest.versions {
            return Ok((json!([id]), None));
        }
        let args = |v: &Picked| json!([id, v.id]);
        let before = lock(&self.media.playing).get(key).cloned();
        let before = before.map(Version::Again);
        let want = want.or(before.as_ref());
        let like = match want {
            None => None,
            Some(Version::This(v)) => {
                let picked = Picked::read(v).ok_or(Error::AddOnGone)?;
                return Ok((args(&picked), Some(v.clone())));
            }
            Some(Version::Like(v)) => Picked::read(v),
            Some(Version::Again(v)) => {
                let picked = Picked::read(v);
                if let Some(picked) = &picked
                    && self.links(host, &args(picked), false)?.is_some()
                {
                    return Ok((args(picked), Some(v.clone())));
                }
                picked
            }
        };
        let all = self.versions_of(id)?;
        let mut picked = all.versions.iter().filter_map(|v| Picked::read(&v.id));
        let group = like.and_then(|l| l.group);
        let alike = picked
            .clone()
            .find(|v| group.is_some() && v.group == group)
            .or_else(|| picked.next());
        match (alike, &all.notice) {
            (Some(v), _) => Ok((args(&v), Some(v.said()))),
            (None, Some(notice)) => Err(host.said(notice)),
            (None, None) => Err(Error::AddOnNothing(host.name.clone())),
        }
    }

    /// Notes that video `key` plays from `version` now.
    pub(super) fn plays_from(&self, key: &str, version: Option<&String>) {
        if let Some(version) = version {
            lock(&self.media.playing).insert(key.to_string(), version.clone());
        }
    }

    fn list_of<T>(&self, query: &CatalogQuery, f: impl FnOnce(&List) -> T) -> Option<T> {
        let Ok(Key::List(id)) = Key::read(query.parent.as_deref()?) else {
            return None;
        };
        let lists = lock(&self.media.lists);
        lists.iter().find(|l| l.id == id).map(f)
    }

    /// Asks for more of a listing until it holds `wanted` or ends.
    fn walk(&self, host: &Arc<Host>, asked: &Value, walk: &mut Walk, wanted: usize) -> Result<()> {
        for _ in 0..MOST_CALLS {
            let more = walk.begun.is_none() || walk.next.is_some();
            if !more || walk.items.len() >= wanted.min(MOST_ITEMS) {
                return Ok(());
            }
            let mut asked = asked.clone();
            asked["from"] = walk.next.clone().unwrap_or_default();
            let answer = host.ask("items", json!([asked]))?;
            let new = items_of(host, "items", &answer)?.iter();
            let new: Vec<CatalogItem> = new
                .filter_map(|i| self.item(i))
                .filter(|i| walk.ids.insert(i.id.clone()))
                .collect();
            walk.items.extend(new);
            walk.begun.get_or_insert_with(Instant::now);
            let next = answer.get("next").filter(|n| !n.is_null()).cloned();
            // One that says the same again would go on for ever.
            walk.next = next.filter(|n| walk.next.as_ref() != Some(n));
        }
        Ok(())
    }
}

impl Catalog for AddOnSource {
    fn capabilities(&self) -> CatalogCapabilities {
        let host = lock(&self.host).clone();
        let manifest = host.as_ref().map(|h| &h.package.manifest);
        let versions = manifest.is_some_and(|m| m.versions);
        let play_first = self.config.play_first;
        let play_first = play_first.or(manifest.map(|m| m.play_first));
        CatalogCapabilities {
            favorites: false,
            widths: &[],
            tags: false,
            search: manifest.is_some_and(|m| m.search),
            history: false,
            versions,
            opens_page: versions && play_first != Some(true),
        }
    }

    fn home(&self) -> Result<CatalogHome> {
        let host = self.host()?;
        let answer = host.ask("lists", json!([]))?;
        let lists: Vec<List> = items_of(&host, "lists", &answer)?
            .iter()
            .take(MOST_ITEMS)
            .filter_map(|l| {
                Some(List {
                    id: text(&l["id"])?,
                    title: line(&l["title"])?,
                    videos: l["kind"] == "video",
                    genres: lines(&l["genres"]),
                    search: l["search"].as_bool().unwrap_or(false),
                })
            })
            .collect();
        let shown = lists
            .iter()
            .map(|l| {
                let (id, location) = self.id_at(&Key::List(l.id.clone()));
                CatalogItem {
                    id,
                    location,
                    name: l.title.clone(),
                    kind: CatalogKind::Library,
                    collection_type: l.videos.then(|| "homevideos".into()),
                    ..CatalogItem::default()
                }
            })
            .collect();
        *lock(&self.media.lists) = lists;
        Ok(CatalogHome {
            lists: shown,
            notice: notice_of(&answer),
            ..CatalogHome::default()
        })
    }

    fn front(&self, _retry: bool) -> Result<CatalogHome> {
        self.home()
    }

    fn search(&self, text: &str, limit: usize) -> Result<Vec<(&'static str, Vec<CatalogItem>)>> {
        let host = self.host()?;
        let answer = host.ask("search", json!([text]))?;
        let mut ids = HashSet::new();
        let found: Vec<CatalogItem> = items_of(&host, "search", &answer)?
            .iter()
            .take(MOST_ITEMS)
            .filter_map(|i| self.item(i))
            .filter(|i| ids.insert(i.id.clone()))
            .collect();
        *lock(&self.media.told().notice) = notice_of(&answer).map(|n| (text.to_string(), n));
        let sections = [
            ("Movies", CatalogKind::Movie),
            ("Shows", CatalogKind::Series),
            ("Videos", CatalogKind::Video),
        ];
        Ok(sections
            .into_iter()
            .map(|(name, kind)| {
                let of = found.iter().filter(|i| i.kind == kind);
                (name, of.take(limit).cloned().collect::<Vec<_>>())
            })
            .filter(|(_, items)| !items.is_empty())
            .collect())
    }

    fn search_notice(&self, text: &str) -> Option<String> {
        let told = self.media.told();
        let notice = lock(&told.notice);
        let (of, notice) = notice.as_ref()?;
        (of == text).then(|| notice.clone())
    }

    fn controls(&self, query: &CatalogQuery) -> CatalogControls {
        let (search, filters) = self
            .list_of(query, |l| (l.search, !l.genres.is_empty()))
            .unwrap_or_default();
        CatalogControls {
            search,
            filters,
            one_genre: true,
            sorts: false,
        }
    }

    fn items(&self, query: &CatalogQuery) -> Result<CatalogPage> {
        let parent = query.parent.as_deref().unwrap_or_default();
        let Key::List(list) = Key::read(parent)? else {
            return Err(Error::invalid(parent, "not a list"));
        };
        let host = self.host()?;
        let text = Some(query.search.trim()).filter(|t| !t.is_empty());
        let asked = json!({"list": list, "genre": query.genres.first(), "search": text});
        let told = self.media.told();
        let walk = {
            let mut walks = lock(&told.walks);
            let old = |w: &Mutex<Walk>| {
                w.try_lock()
                    .is_ok_and(|w| w.begun.is_some_and(|b| b.elapsed() > LINKS))
            };
            if query.start == 0 {
                walks.retain(|_, w| !old(w));
            }
            walks.entry(asked.to_string()).or_default().clone()
        };
        let mut walk = lock(&walk);
        let end = query.start.saturating_add(query.limit);
        let walked = self.walk(&host, &asked, &mut walk, end);
        let items: Vec<CatalogItem> = walk
            .items
            .iter()
            .skip(query.start)
            .take(query.limit)
            .cloned()
            .collect();
        // What there is shows; the rest is asked for again further down.
        if items.is_empty() {
            walked?;
        }
        Ok(CatalogPage {
            total: walk.items.len(),
            more: walk.next.is_some() && walk.items.len() < MOST_ITEMS,
            items,
        })
    }

    fn shuffled(&self, _query: &CatalogQuery) -> Result<Vec<String>> {
        Err(Error::Unsupported("a list in another order".into()))
    }

    fn facets(&self, query: &CatalogQuery) -> Result<CatalogFacets> {
        Ok(CatalogFacets {
            genres: self
                .list_of(query, |l| l.genres.clone())
                .unwrap_or_default(),
            ..CatalogFacets::default()
        })
    }

    fn item(&self, id: &str) -> Result<CatalogItem> {
        match Key::read(id)? {
            Key::Item(id) => Ok(self.detailed(&id)?.item.clone()),
            Key::Episode(series, _) => self
                .detailed(&series)?
                .episodes
                .iter()
                .find(|e| e.id == id)
                .cloned()
                .ok_or_else(|| Error::NotFound(id.into())),
            _ => Err(Error::NotFound(id.into())),
        }
    }

    fn seasons(&self, series: &str) -> Result<Vec<CatalogItem>> {
        let mut seasons: Vec<CatalogItem> = Vec::new();
        for e in self.episodes(series, None)? {
            if let Some(s) = seasons.last_mut()
                && Some(&s.id) == e.season_id.as_ref()
            {
                s.child_count = s.child_count.map(|n| n + 1);
                continue;
            }
            seasons.push(CatalogItem {
                id: e.season_id.unwrap_or_default(),
                kind: CatalogKind::Season,
                index: e.parent_index,
                series_id: e.series_id,
                series_name: e.series_name,
                child_count: Some(1),
                ..CatalogItem::default()
            });
        }
        Ok(seasons)
    }

    /// The app's history knows.
    fn next_up(&self, _series: Option<&str>, _limit: usize) -> Result<Vec<CatalogItem>> {
        Ok(Vec::new())
    }

    fn episodes(&self, series: &str, season: Option<&str>) -> Result<Vec<CatalogItem>> {
        let Key::Item(id) = Key::read(series)? else {
            return Err(Error::NotFound(series.into()));
        };
        let of = |e: &&CatalogItem| season.is_none_or(|s| e.season_id.as_deref() == Some(s));
        let series = self.detailed(&id)?;
        Ok(series.episodes.iter().filter(of).cloned().collect())
    }

    fn set_played(&self, _id: &str, _played: bool) -> Result<()> {
        Err(Error::Unsupported("marks on an add-on".into()))
    }

    /// Kept with the video it plays instead.
    fn set_version(&self, _location: &str, _version: Option<&str>) {}

    fn versions(&self, id: &str) -> Result<CatalogVersions> {
        let key = Key::read(id)?;
        Ok(self.versions_of(key.video()?)?.as_ref().clone())
    }

    fn forget(&self) {
        self.media.forget();
        lock(&self.links).clear();
        if let Some(host) = lock(&self.host).as_ref() {
            *lock(&host.kept) = super::Kept::default();
        }
    }

    fn id_of(&self, location: &str) -> Option<String> {
        let own = self.own(location).ok().filter(|l| l.kind == CONTENT)?;
        Some(own.key)
    }

    fn series_of(&self, location: &str) -> Option<String> {
        match Key::read(&self.id_of(location)?).ok()? {
            Key::Episode(series, _) => Some(Key::Item(series).said()),
            _ => None,
        }
    }
}
