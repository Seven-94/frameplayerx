//! The catalog shown by media-server browsers: items, pages, filters and
//! the blocking operations supplied by each server protocol.

use crate::error::{Error, Result};
use fp_core::format::VideoFormat;
use fp_core::language::Tag;
use fp_core::source::{Entry, EntryKind};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// What a library item is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CatalogKind {
    Movie,
    /// A TV series (holds seasons).
    Series,
    /// A season of a series (holds episodes).
    Season,
    /// An episode of a series.
    Episode,
    /// Any other video (home videos, mixed libraries).
    Video,
    MusicVideo,
    /// A collection of films.
    BoxSet,
    /// A playlist the server keeps: videos in the order they were put in.
    Playlist,
    Folder,
    /// One of the user's libraries (a view).
    Library,
    /// Someone in the cast or crew.
    Person,
    /// Anything else (photos...).
    #[default]
    Other,
}

impl CatalogKind {
    /// Plays rather than opens.
    pub fn playable(self) -> bool {
        matches!(
            self,
            CatalogKind::Movie
                | CatalogKind::Episode
                | CatalogKind::Video
                | CatalogKind::MusicVideo
        )
    }

    /// Shown as a 2:3 poster rather than 16:9 art.
    pub fn portrait(self) -> bool {
        matches!(
            self,
            CatalogKind::Movie
                | CatalogKind::Series
                | CatalogKind::Season
                | CatalogKind::BoxSet
                | CatalogKind::Person
        )
    }
}

/// One catalog item, with what the server browser shows of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CatalogItem {
    /// Server id.
    pub id: String,
    pub name: String,
    pub kind: CatalogKind,
    /// Of a library: `movies`, `tvshows`, `boxsets`, `homevideos`...
    pub collection_type: Option<String>,
    /// Plot or description.
    pub overview: Option<String>,
    /// Production year.
    pub year: Option<i32>,
    /// Length in seconds.
    pub runtime: Option<f64>,
    /// Audience rating out of 10.
    pub community_rating: Option<f32>,
    /// Age rating ("PG-13").
    pub official_rating: Option<String>,
    pub genres: Vec<String>,
    /// Tags (details only).
    pub tags: Vec<String>,
    /// Studios (details only).
    pub studios: Vec<String>,
    /// Cast and crew as (name, role), actors first (details only).
    pub people: Vec<(String, String)>,
    /// Series of an episode or season.
    pub series_id: Option<String>,
    /// Name of that series.
    pub series_name: Option<String>,
    /// Season of an episode.
    pub season_id: Option<String>,
    /// Episode number, or a season's number.
    pub index: Option<u32>,
    /// Season number of an episode.
    pub parent_index: Option<u32>,
    /// Items inside (seasons of a series, films of a collection).
    pub child_count: Option<u32>,
    /// Watched.
    pub played: bool,
    /// Resume position in seconds (0 when not started).
    pub position: f64,
    /// The user's favourite.
    pub favorite: bool,
    /// Unwatched episodes of a series or season.
    pub unplayed: Option<u32>,
    /// When it was added, Unix seconds.
    pub added: Option<i64>,
    /// When the user last watched any of it, Unix seconds.
    pub last_played: Option<i64>,
    /// 2:3 poster (an episode's still for episodes).
    pub poster: Option<String>,
    /// 16:9 art for rows of landscape cards.
    pub landscape: Option<String>,
    /// Large wide art for the top of a details page.
    pub backdrop: Option<String>,
    /// Location for [`Source::open`](crate::Source::open) and browsing.
    pub location: String,
    /// Projection and stereo layout from the file name or 3D metadata.
    pub format: Option<VideoFormat>,
    /// The files it can be played from (details only): one, or several
    /// when the server keeps more than one version (4K and 1080p, a cut).
    pub versions: Vec<CatalogVersion>,
    /// The version chosen with [`Catalog::set_version`]
    /// (details only); `None` plays the tallest that fits the source's
    /// maximum height.
    pub version: Option<String>,
    /// Whether the server lets this video's files be deleted (never a
    /// series, a season or a folder).
    pub can_delete: bool,
    /// Whether the server lets this video be downloaded to the headset
    /// (never a series, a season or a folder).
    pub can_download: bool,
    /// Of an extra (a trailer, a deleted scene...): what kind it is.
    pub extra: Option<ExtraKind>,
    /// Of an extra: the title it belongs to, which goes in front of its
    /// name in [`full_title`](Self::full_title).
    pub extra_of: Option<String>,
}

/// What kind of bonus video an extra is, in the order a details page
/// lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExtraKind {
    Trailer,
    Featurette,
    BehindTheScenes,
    Interview,
    DeletedScene,
    /// A scene or sample of the film.
    Scene,
    /// A short film.
    Short,
    /// Anything the server does not sort further.
    Other,
}

/// One version of a film or video: a media source of the item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CatalogVersion {
    /// The server version id, for [`Catalog::set_version`].
    pub id: String,
    /// The server's name for it ("2160p", "Director's Cut").
    pub name: String,
    /// Picture height in pixels.
    pub height: Option<u32>,
    /// Video codec ("hevc").
    pub codec: Option<String>,
    /// Dynamic range other than SDR ("HDR", "DOVI").
    pub range: Option<String>,
    /// File size in bytes.
    pub size: Option<u64>,
    /// Projection and stereo layout from its file name or 3D metadata.
    pub format: Option<VideoFormat>,
    /// What else an add-on says of it, in lines.
    pub note: Option<String>,
}

/// What [`Catalog::versions`] gives.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CatalogVersions {
    /// In the source's order, the one it would play first.
    pub versions: Vec<CatalogVersion>,
    /// What it has to say about them.
    pub notice: Option<String>,
}

impl CatalogVersion {
    /// What tells it apart: "2160p · HEVC · HDR · 18.2 GB", after the
    /// server's name when that says something more.
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        let height = self.height.map(|h| format!("{h}p"));
        if !self.name.is_empty() && height.as_deref() != Some(self.name.as_str()) {
            parts.push(self.name.clone());
        }
        parts.extend(height);
        parts.extend(self.codec.as_ref().map(|c| c.to_uppercase()));
        parts.extend(self.range.clone());
        parts.extend(self.size.map(|b| format!("{:.1} GB", b as f64 / 1e9)));
        parts.join(" · ")
    }
}

impl CatalogItem {
    /// Jellyfin's and Emby's Folders library, when the server shows one:
    /// the libraries' folders as they are on disk, browsed a folder at a
    /// time rather than listed by kind.
    pub fn is_folder_view(&self) -> bool {
        self.kind == CatalogKind::Library && self.collection_type.as_deref() == Some("folders")
    }

    /// The same for a server without one of its own: every library as its
    /// folders, listed at `location`. It has no name, for the app to give it
    /// one in the interface's language.
    pub(crate) fn folders_library(location: String) -> CatalogItem {
        CatalogItem {
            id: "folders".into(),
            kind: CatalogKind::Library,
            collection_type: Some("folders".into()),
            location,
            ..Default::default()
        }
    }

    /// Fraction watched when partly watched.
    pub fn progress(&self) -> Option<f32> {
        let d = self.runtime.filter(|d| *d > 0.0)?;
        (self.position > 0.0).then(|| (self.position / d).clamp(0.0, 1.0) as f32)
    }

    /// "S1:E3" for an episode.
    pub fn episode_label(&self) -> Option<String> {
        match (self.parent_index, self.index) {
            (Some(s), Some(e)) => Some(format!("S{s}:E{e}")),
            (None, Some(e)) => Some(format!("E{e}")),
            _ => None,
        }
    }

    /// The format of the version chosen, else the item's own.
    pub fn shown_format(&self) -> Option<VideoFormat> {
        self.version
            .as_ref()
            .and_then(|id| self.versions.iter().find(|v| &v.id == id))
            .and_then(|v| v.format)
            .or(self.format)
    }

    /// The name to remember it by: episodes carry their series and number,
    /// extras what they belong to.
    pub fn full_title(&self) -> String {
        if let Some(of) = &self.extra_of {
            return format!("{of} · {}", self.name);
        }
        match (&self.series_name, self.episode_label()) {
            (Some(series), Some(ep)) if self.kind == CatalogKind::Episode => {
                match self.name.is_empty() {
                    true => format!("{series} {ep}"),
                    false => format!("{series} {ep} · {}", self.name),
                }
            }
            _ => self.name.clone(),
        }
    }

    /// What it is called once opened as `opened_as`: its full title, but an
    /// extra opened with its film's name ("Film · Teaser") keeps that, as
    /// servers leave the film out.
    pub(crate) fn name_opened_as(&self, opened_as: &str) -> String {
        if self.extra.is_some() && opened_as.ends_with(&format!(" · {}", self.name)) {
            opened_as.to_string()
        } else {
            self.full_title()
        }
    }

    /// A browse entry to open it with.
    pub fn to_entry(&self) -> Entry {
        let kind = if self.kind.playable() {
            EntryKind::Video
        } else {
            EntryKind::Directory
        };
        let mut e = Entry::new(self.full_title(), self.location.clone(), kind);
        e.duration = self.runtime;
        e.thumbnail_url = self.landscape.clone().or_else(|| self.poster.clone());
        e.modified = self.added;
        e.format = self.format;
        e
    }
}

/// Order of a listing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogSort {
    /// By title.
    #[default]
    Name,
    /// Newest additions first.
    Added,
    /// By release date.
    Released,
    /// By audience rating.
    Rating,
    /// By length.
    Runtime,
    /// Most recently watched first.
    LastWatched,
    /// Shuffled.
    Random,
}

impl CatalogSort {
    /// Whether this order reads best largest first.
    pub fn default_descending(self) -> bool {
        matches!(
            self,
            CatalogSort::Added
                | CatalogSort::Released
                | CatalogSort::Rating
                | CatalogSort::LastWatched
        )
    }
}

/// Which items a listing keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CatalogFilter {
    /// Everything.
    #[default]
    All,
    /// Not watched yet.
    Unplayed,
    /// Partly watched.
    Resumable,
    /// The user's favourites.
    Favorites,
}

/// The videos a listing keeps by their width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogWidth {
    /// Narrower than HD's 1280 pixels.
    Sd,
    /// At least this many pixels.
    AtLeast(u32),
}

/// A kind of video file a listing can keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogVideoType {
    ThreeD,
    /// A DVD's or Blu-ray's folders.
    Dvd,
    BluRay,
    /// A disc image.
    Iso,
    Hdr,
}

/// A language a listing's videos have audio or subtitles in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogLanguage {
    /// ISO 639-1.
    pub code: &'static str,
    /// The server's own words for it, which can be several: "en" and "eng".
    pub tags: Vec<String>,
}

impl CatalogLanguage {
    /// The languages a server's `tags` say. One the app has no name for is
    /// left out, as is "undetermined".
    pub(crate) fn of(tags: impl IntoIterator<Item = String>) -> Vec<CatalogLanguage> {
        let mut all: Vec<CatalogLanguage> = Vec::new();
        for tag in tags {
            let Some(code) = Tag::parse(&tag).code else {
                continue;
            };
            match all.iter_mut().find(|l| l.code == code) {
                Some(l) => l.tags.push(tag),
                None => all.push(CatalogLanguage {
                    code,
                    tags: vec![tag],
                }),
            }
        }
        all
    }

    /// The words of any of `languages`, as servers take them.
    pub(crate) fn any_of(languages: &[CatalogLanguage]) -> String {
        let tags: Vec<&str> = languages
            .iter()
            .flat_map(|l| l.tags.iter().map(String::as_str))
            .collect();
        tags.join(",")
    }
}

/// A server-side listing: search, sort, filter and paging.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogQuery {
    /// Library, folder or collection to list; `None` for the whole server.
    pub parent: Option<String>,
    /// Item kinds to keep; empty keeps every kind.
    pub types: Vec<CatalogKind>,
    /// Look inside sub-folders too.
    pub recursive: bool,
    /// Words to search for; empty lists everything.
    pub search: String,
    pub sort: CatalogSort,
    /// Largest first.
    pub descending: bool,
    /// Which items to keep.
    pub filter: CatalogFilter,
    /// Items to skip (paging).
    pub start: usize,
    /// Items per page.
    pub limit: usize,
    /// Only items with one of these tags.
    pub tags: Vec<String>,
    /// Only items in one of these genres.
    pub genres: Vec<String>,
    /// Only items from one of these years.
    pub years: Vec<i32>,
    /// Only items from one of these studios.
    pub studios: Vec<String>,
    /// Only videos this wide.
    pub width: Option<CatalogWidth>,
    /// Only videos of these types: any of the disc ones, and 3D and HDR.
    pub video_types: Vec<CatalogVideoType>,
    /// Only items with one of these age ratings ("PG-13").
    pub age_ratings: Vec<String>,
    /// Only videos with audio in one of these.
    pub audio_languages: Vec<CatalogLanguage>,
    /// Only videos with subtitles in one of these.
    pub subtitle_languages: Vec<CatalogLanguage>,
    /// Only items this person is in, by id (one: Jellyfin and Emby separate
    /// several differently).
    pub person: Option<String>,
    /// These items, in this order (a page of a shuffle); the other fields
    /// still choose what is listed.
    pub ids: Vec<String>,
    /// `parent` is a playlist: its videos in the playlist's order. Search,
    /// sorts and filters don't apply.
    pub playlist: bool,
}

impl CatalogQuery {
    /// Whether the listing comes in the order of its titles, which a search
    /// (best match first) and a playlist don't.
    pub(crate) fn by_title(&self) -> bool {
        self.sort == CatalogSort::Name && self.search.trim().is_empty() && !self.playlist
    }
}

impl Default for CatalogQuery {
    fn default() -> CatalogQuery {
        CatalogQuery {
            parent: None,
            types: Vec::new(),
            recursive: false,
            search: String::new(),
            sort: CatalogSort::Name,
            descending: false,
            filter: CatalogFilter::All,
            start: 0,
            limit: 60,
            tags: Vec::new(),
            genres: Vec::new(),
            years: Vec::new(),
            studios: Vec::new(),
            width: None,
            video_types: Vec::new(),
            age_ratings: Vec::new(),
            audio_languages: Vec::new(),
            subtitle_languages: Vec::new(),
            person: None,
            ids: Vec::new(),
            playlist: false,
        }
    }
}

impl CatalogQuery {
    /// Everything on the server with `tag`, by name.
    pub fn tagged(tag: &str) -> CatalogQuery {
        CatalogQuery {
            types: vec![
                CatalogKind::Movie,
                CatalogKind::Series,
                CatalogKind::Episode,
                CatalogKind::Video,
                CatalogKind::MusicVideo,
            ],
            recursive: true,
            tags: vec![tag.to_string()],
            ..CatalogQuery::default()
        }
    }

    /// What opening `item` lists: a film library its films, a TV library
    /// its series, the playlists library its playlists, a collection or
    /// folder what is in it, a playlist its videos in order, a person what
    /// they are in.
    pub fn children(item: &CatalogItem) -> CatalogQuery {
        if item.kind == CatalogKind::Playlist {
            return CatalogQuery {
                parent: Some(item.id.clone()),
                playlist: true,
                ..CatalogQuery::default()
            };
        }
        if item.kind == CatalogKind::Person {
            return CatalogQuery {
                types: vec![
                    CatalogKind::Movie,
                    CatalogKind::Series,
                    CatalogKind::Episode,
                    CatalogKind::Video,
                    CatalogKind::MusicVideo,
                ],
                recursive: true,
                person: Some(item.id.clone()),
                ..CatalogQuery::default()
            };
        }
        let types: &[CatalogKind] = match (item.kind, item.collection_type.as_deref()) {
            (CatalogKind::Library, Some("movies")) => &[CatalogKind::Movie],
            (CatalogKind::Library, Some("tvshows")) => &[CatalogKind::Series],
            (CatalogKind::Library, Some("boxsets")) => &[CatalogKind::BoxSet],
            (CatalogKind::Library, Some("playlists")) => &[CatalogKind::Playlist],
            (CatalogKind::Library, Some("homevideos")) => &[CatalogKind::Video],
            (CatalogKind::Library, Some("musicvideos")) => &[CatalogKind::MusicVideo],
            (CatalogKind::Library, _) => &[
                CatalogKind::Movie,
                CatalogKind::Series,
                CatalogKind::Video,
                CatalogKind::MusicVideo,
            ],
            _ => &[],
        };
        CatalogQuery {
            parent: Some(item.id.clone()),
            types: types.to_vec(),
            recursive: item.kind == CatalogKind::Library,
            ..CatalogQuery::default()
        }
    }
}

/// What a listing can be filtered by: the genres, years, studios, tags, age
/// ratings and languages its items have, and their types.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CatalogFacets {
    pub genres: Vec<String>,
    /// Newest first.
    pub years: Vec<i32>,
    pub studios: Vec<String>,
    pub tags: Vec<String>,
    /// The types of video the server can tell apart, whether the listing
    /// has any or not (but HDR on Emby).
    pub video_types: Vec<CatalogVideoType>,
    pub age_ratings: Vec<String>,
    pub audio_languages: Vec<CatalogLanguage>,
    pub subtitle_languages: Vec<CatalogLanguage>,
}

/// One page of a listing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CatalogPage {
    /// Items on this page.
    pub items: Vec<CatalogItem>,
    /// Items in the whole listing.
    pub total: usize,
    /// There are more than `total`, which only counts those found so far.
    pub more: bool,
}

/// What a listing can be narrowed and put in order by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatalogControls {
    pub search: bool,
    /// By what [`Catalog::facets`] gives.
    pub filters: bool,
    /// Takes one genre at a time.
    pub one_genre: bool,
    /// Has the sorts, and can keep only the unwatched and the like.
    pub sorts: bool,
}

impl Default for CatalogControls {
    fn default() -> Self {
        Self {
            search: true,
            filters: true,
            one_genre: false,
            sorts: true,
        }
    }
}

/// A server's front page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CatalogHome {
    /// The user's video libraries.
    pub libraries: Vec<CatalogItem>,
    /// Partly watched films and episodes.
    pub resume: Vec<CatalogItem>,
    /// The next episode of each series being watched.
    pub next_up: Vec<CatalogItem>,
    /// Newest additions, per library.
    pub latest: Vec<(CatalogItem, Vec<CatalogItem>)>,
    /// An add-on's lists, in place of libraries: each a row of its first
    /// items, which are asked for one list at a time.
    pub lists: Vec<CatalogItem>,
    /// What an add-on has to say on its front page.
    pub notice: Option<String>,
}

/// One row to go on watching from, as Emby makes its own: the videos in
/// progress and the next episodes, the last watched first, with one card per
/// series, an episode in progress or the next one, whichever is the later.
/// `finished` are the episodes finished last, the latest first: a next
/// episode goes by when its series' last one was finished, which servers
/// don't say with it.
pub(crate) fn continue_watching(
    mut resume: Vec<CatalogItem>,
    next_up: Vec<CatalogItem>,
    finished: &[CatalogItem],
) -> Vec<CatalogItem> {
    let later = |next: &CatalogItem, item: &CatalogItem| {
        finished
            .iter()
            .find(|e| e.series_id == next.series_id)
            .and_then(|e| e.last_played)
            .zip(item.last_played)
            .is_some_and(|(next, item)| next > item)
    };
    resume.retain(|item| {
        item.series_id.is_none()
            || !next_up
                .iter()
                .any(|next| next.series_id == item.series_id && later(next, item))
    });
    let mut series = HashSet::new();
    let mut one_per_series = |item: &CatalogItem| {
        item.series_id
            .as_ref()
            .is_none_or(|id| series.insert(id.clone()))
    };
    let resume: Vec<CatalogItem> = resume.into_iter().filter(&mut one_per_series).collect();
    let next_up: Vec<CatalogItem> = next_up.into_iter().filter(&mut one_per_series).collect();
    let mut row = Vec::with_capacity(resume.len() + next_up.len());
    let mut next_up = next_up.into_iter().peekable();
    for item in resume {
        while let Some(next) = next_up.next_if(|next| later(next, &item)) {
            row.push(next);
        }
        row.push(item);
    }
    row.extend(next_up);
    row
}

/// Features a server can apply to the shared catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatalogCapabilities {
    pub favorites: bool,
    /// The widths a listing can be kept at least to.
    pub widths: &'static [u32],
    pub tags: bool,
    /// The whole of it can be searched.
    pub search: bool,
    /// It keeps what was watched, else the app's own watch history does.
    pub history: bool,
    /// What a video can be played from is listed on its page
    /// ([`Catalog::versions`]).
    pub versions: bool,
    /// A click on a video opens its page, rather than play it.
    pub opens_page: bool,
}

impl Default for CatalogCapabilities {
    fn default() -> Self {
        Self {
            favorites: true,
            widths: &[1280, 3840, 5760, 7680],
            tags: true,
            search: true,
            history: true,
            versions: false,
            opens_page: false,
        }
    }
}

/// Blocking catalog operations. Call these on a job thread, never while
/// building a frame. Each protocol maps neutral kinds and fields itself.
pub trait Catalog: Send + Sync {
    fn capabilities(&self) -> CatalogCapabilities {
        CatalogCapabilities::default()
    }
    fn home(&self) -> Result<CatalogHome>;
    /// What the app's own Home shows of the server: its libraries, and as
    /// `resume` one row with the next episodes among the videos in progress.
    /// It is asked for without the viewer opening the server, so a password
    /// the server refused is tried again only with `retry`.
    fn front(&self, retry: bool) -> Result<CatalogHome>;
    fn search(&self, text: &str, limit: usize) -> Result<Vec<(&'static str, Vec<CatalogItem>)>>;
    /// What the last search for `text` had to say besides. Performs no I/O.
    fn search_notice(&self, _text: &str) -> Option<String> {
        None
    }
    /// What the listing `query` is of can be narrowed by. Performs no I/O.
    fn controls(&self, _query: &CatalogQuery) -> CatalogControls {
        CatalogControls::default()
    }
    fn items(&self, query: &CatalogQuery) -> Result<CatalogPage>;
    fn shuffled(&self, query: &CatalogQuery) -> Result<Vec<String>>;
    fn facets(&self, query: &CatalogQuery) -> Result<CatalogFacets>;
    /// Whether [`Catalog::letter_start`] can find letters in this listing.
    /// Performs no I/O.
    fn has_letters(&self, _query: &CatalogQuery) -> bool {
        false
    }
    /// Where `letter` starts (see [`fp_core::letters`]) in a listing sorted
    /// by title, whatever page `query` is of.
    fn letter_start(&self, _query: &CatalogQuery, _letter: char) -> Result<usize> {
        Err(Error::Unsupported("letters of a listing".into()))
    }
    fn item(&self, id: &str) -> Result<CatalogItem>;
    fn seasons(&self, series: &str) -> Result<Vec<CatalogItem>>;
    fn next_up(&self, series: Option<&str>, limit: usize) -> Result<Vec<CatalogItem>>;
    fn episodes(&self, series: &str, season: Option<&str>) -> Result<Vec<CatalogItem>>;
    fn set_favorite(&self, _id: &str, _favorite: bool) -> Result<()> {
        Err(Error::Unsupported("server favorites".into()))
    }
    /// The extras of film, series, season or episode `id` (trailers,
    /// featurettes, deleted scenes...), each with
    /// [`extra`](CatalogItem::extra) set, in the server's order.
    fn extras(&self, _id: &str) -> Result<Vec<CatalogItem>> {
        Ok(Vec::new())
    }
    fn set_played(&self, id: &str, played: bool) -> Result<()>;
    fn set_version(&self, location: &str, version: Option<&str>);
    /// What video `id` can be played from.
    fn versions(&self, _id: &str) -> Result<CatalogVersions> {
        Ok(CatalogVersions::default())
    }
    /// Forgets what it was told, so that whatever is asked next is asked
    /// anew. Performs no I/O.
    fn forget(&self) {}
    /// The series a video's location says it is an episode of. Performs no
    /// I/O.
    fn series_of(&self, _location: &str) -> Option<String> {
        None
    }
    /// The item a video's location names, for [`Catalog::item`]. Performs
    /// no I/O.
    fn id_of(&self, _location: &str) -> Option<String> {
        None
    }
}

/// The episode after episode `id` in its series: the next in its season, or
/// else the first of a later season with any. `None` after the last, and
/// for anything that isn't an episode. Asks the server up to a few times.
pub fn next_episode(catalog: &dyn Catalog, id: &str) -> Result<Option<CatalogItem>> {
    let item = catalog.item(id)?;
    let (CatalogKind::Episode, Some(series)) = (item.kind, item.series_id.as_deref()) else {
        return Ok(None);
    };
    let episodes = |season: Option<&str>| -> Result<Vec<CatalogItem>> {
        let mut list = catalog.episodes(series, season)?;
        list.retain(|e| e.kind == CatalogKind::Episode);
        Ok(list)
    };
    let after = |list: Vec<CatalogItem>| {
        let at = list.iter().position(|e| e.id == id)?;
        Some(list.into_iter().nth(at + 1))
    };
    if let Some(season) = item.season_id.as_deref()
        && let Some(next) = after(episodes(Some(season))?)
    {
        if next.is_some() {
            return Ok(next);
        }
        let seasons = catalog.seasons(series)?;
        for later in seasons.iter().skip_while(|s| s.id != season).skip(1) {
            if let Some(first) = episodes(Some(&later.id))?.into_iter().next() {
                return Ok(Some(first));
            }
        }
        return Ok(None);
    }
    Ok(after(episodes(None)?).flatten())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A series of seasons, each a list of episode ids; `film` is no episode.
    struct Show(Vec<(&'static str, Vec<&'static str>)>);

    fn episode(id: &str, season: &str) -> CatalogItem {
        CatalogItem {
            id: id.into(),
            kind: CatalogKind::Episode,
            series_id: Some("show".into()),
            season_id: Some(season.into()),
            ..Default::default()
        }
    }

    impl Catalog for Show {
        fn home(&self) -> Result<CatalogHome> {
            unimplemented!()
        }
        fn front(&self, _: bool) -> Result<CatalogHome> {
            unimplemented!()
        }
        fn search(&self, _: &str, _: usize) -> Result<Vec<(&'static str, Vec<CatalogItem>)>> {
            unimplemented!()
        }
        fn items(&self, _: &CatalogQuery) -> Result<CatalogPage> {
            unimplemented!()
        }
        fn shuffled(&self, _: &CatalogQuery) -> Result<Vec<String>> {
            unimplemented!()
        }
        fn facets(&self, _: &CatalogQuery) -> Result<CatalogFacets> {
            unimplemented!()
        }
        fn item(&self, id: &str) -> Result<CatalogItem> {
            if id == "film" {
                return Ok(CatalogItem {
                    id: id.into(),
                    kind: CatalogKind::Movie,
                    ..Default::default()
                });
            }
            self.0
                .iter()
                .find(|(_, eps)| eps.contains(&id))
                .map(|(season, _)| episode(id, season))
                .ok_or_else(|| Error::NotFound(id.into()))
        }
        fn seasons(&self, _: &str) -> Result<Vec<CatalogItem>> {
            Ok(self
                .0
                .iter()
                .map(|(s, _)| CatalogItem {
                    id: (*s).into(),
                    kind: CatalogKind::Season,
                    ..Default::default()
                })
                .collect())
        }
        fn next_up(&self, _: Option<&str>, _: usize) -> Result<Vec<CatalogItem>> {
            unimplemented!()
        }
        fn episodes(&self, _: &str, season: Option<&str>) -> Result<Vec<CatalogItem>> {
            Ok(self
                .0
                .iter()
                .filter(|(s, _)| season.is_none_or(|w| w == *s))
                .flat_map(|(s, eps)| eps.iter().map(|e| episode(e, s)))
                .collect())
        }
        fn set_played(&self, _: &str, _: bool) -> Result<()> {
            unimplemented!()
        }
        fn set_version(&self, _: &str, _: Option<&str>) {}
    }

    fn next(show: &Show, id: &str) -> Option<String> {
        next_episode(show, id).unwrap().map(|e| e.id)
    }

    #[test]
    fn the_next_episode_follows_on_in_its_season_then_the_next_with_any() {
        let show = Show(vec![
            ("s1", vec!["e1", "e2"]),
            ("s2", vec![]),
            ("s3", vec!["e3"]),
        ]);
        assert_eq!(next(&show, "e1").as_deref(), Some("e2"));
        assert_eq!(
            next(&show, "e2").as_deref(),
            Some("e3"),
            "past an empty season"
        );
        assert_eq!(next(&show, "e3"), None, "the last has none");
    }

    /// `id` of `series` (a film without), last watched at `at`.
    fn watched(id: &str, series: Option<&str>, at: Option<i64>) -> CatalogItem {
        CatalogItem {
            id: id.into(),
            series_id: series.map(str::to_string),
            last_played: at,
            ..Default::default()
        }
    }

    fn row(resume: &[CatalogItem], next_up: &[CatalogItem], finished: &[CatalogItem]) -> String {
        continue_watching(resume.to_vec(), next_up.to_vec(), finished)
            .into_iter()
            .map(|i| i.id)
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn next_episodes_go_among_the_videos_in_progress_by_when_their_series_was_watched() {
        // As Jellyfin answers after a1, the film, b1, half of b2, half of c2,
        // c3 and d1.
        let resume = [
            watched("c2", Some("c"), Some(50)),
            watched("b2", Some("b"), Some(40)),
            watched("film", None, Some(20)),
        ];
        let next_up = [
            watched("d2", Some("d"), None),
            watched("c4", Some("c"), None),
            watched("b2", Some("b"), Some(40)),
            watched("a2", Some("a"), None),
        ];
        let finished = [
            watched("d1", Some("d"), Some(70)),
            watched("c3", Some("c"), Some(60)),
            watched("b1", Some("b"), Some(30)),
            watched("a1", Some("a"), Some(10)),
        ];
        // c3 was finished after c2 was left, so c4 is what comes next.
        assert_eq!(row(&resume, &next_up, &finished), "d2 c4 b2 film a2");
        // A series finished too long ago to be listed goes last.
        assert_eq!(row(&resume, &next_up, &finished[..3]), "d2 c4 b2 film a2");
        assert_eq!(row(&resume, &next_up, &[]), "c2 b2 film d2 a2");
        // With c3 the last there is, c2 stays.
        let no_c4: Vec<_> = next_up.iter().filter(|i| i.id != "c4").cloned().collect();
        assert_eq!(row(&resume, &no_c4, &finished), "d2 c2 b2 film a2");
    }

    #[test]
    fn a_row_the_server_mixed_itself_stays_as_it_is() {
        // Emby's, whose next episodes and newer versions say no date.
        let mixed = [
            watched("d2", Some("d"), None),
            watched("c2", Some("c"), Some(50)),
            watched("film", None, None),
        ];
        assert_eq!(row(&mixed, &[], &[]), "d2 c2 film");
        // Two episodes of a series in progress: the one watched last.
        let two = [
            watched("c5", Some("c"), Some(60)),
            watched("c2", Some("c"), Some(50)),
        ];
        assert_eq!(row(&two, &[], &[]), "c5");
    }

    #[test]
    fn a_film_has_no_next_episode() {
        assert_eq!(next(&Show(vec![("s1", vec!["e1"])]), "film"), None);
    }
}
