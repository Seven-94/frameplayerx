//! A media-server catalog: the server's libraries and rows of what to watch
//! next, poster grids the server searches, sorts, shuffles and filters
//! (genres, decades, resolution, studios, tags), series with their seasons
//! and episodes, and details pages. Watched marks, resume points and
//! favourites are the server's own.

use super::page::{self, Card};
use super::theme::{self, Weight};
use super::widgets::{self, Kind, Tip};
use super::{Browse, DeleteAction, FolderAction, QueueAction, View, icons};
use crate::playback::OpenRequest;
use crate::services::catalog::{Load, Loaded, PAGE, Part};
use crate::settings::ServerSort;
use crate::wording::{fmt_time, format_short, language_name};
use egui::{Align2, Color32, RichText, Sense, Vec2};
use fp_core::source::Version;
use fp_sources::{
    Catalog, CatalogCapabilities, CatalogControls, CatalogFacets, CatalogFilter, CatalogHome,
    CatalogItem, CatalogKind, CatalogLanguage, CatalogQuery, CatalogSort, CatalogVersion,
    CatalogVersions, CatalogVideoType, CatalogWidth, ExtraKind,
};
use std::time::{Duration, Instant};

/// What a media server's pages ask for.
#[derive(Clone, Debug)]
pub enum CatalogAction {
    /// Loads a server catalog page; the answer goes to the page
    /// that asked (`seq`).
    Load {
        source: String,
        seq: u64,
        load: Load,
    },
    /// A server grid's Play all when its first videos aren't all loaded:
    /// fetches them by `query`, then plays them as Play all does, from the
    /// one at `from` among them.
    PlayAll {
        source: String,
        query: CatalogQuery,
        from: usize,
    },
    /// Marks a catalog item as a favourite, or as watched, on the
    /// server.
    Mark {
        source: String,
        id: String,
        mark: Mark,
        on: bool,
    },
    /// Plays a catalog video from one of its versions (a media
    /// source id) from now on; `None` from the tallest that fits.
    SetVersion {
        source: String,
        location: String,
        version: Option<String>,
    },
}

/// Typing rests this long before a search goes to the server.
const SEARCH_DELAY: Duration = Duration::from_millis(600);
/// The names of the widths the Resolution filter keeps.
const RESOLUTIONS: [(CatalogWidth, &str); 5] = [
    (CatalogWidth::Sd, "SD"),
    (CatalogWidth::AtLeast(1280), "HD"),
    (CatalogWidth::AtLeast(3840), "4K"),
    (CatalogWidth::AtLeast(5760), "6K"),
    (CatalogWidth::AtLeast(7680), "8K"),
];
/// Heights of the banners of series and details pages.
const BANNER: f32 = 320.0;
const DETAILS_BANNER: f32 = 356.0;
/// Rows of lists asked for at once: an add-on can have dozens.
const ROWS_AT_ONCE: usize = 4;

/// The pages open on a server, the one shown last.
pub struct CatalogView {
    pub pages: Vec<Page>,
    /// Listings closed since the app started: opened again, each keeps its
    /// search, filters, order and place.
    closed: Vec<Page>,
    /// The pages under the one shown when something was watched, brought up to
    /// date once they show again.
    behind: Vec<u64>,
}

pub struct Page {
    /// The page's identity; its facets use it independently of data loads.
    pub seq: u64,
    /// Only the latest listing/search/details request can update the page.
    pub(super) request_seq: Option<u64>,
    pub loading: bool,
    pub error: Option<String>,
    pub body: Body,
}

pub enum Body {
    /// Libraries and rows of what to watch.
    Home {
        home: Option<CatalogHome>,
        /// Its lists' first items.
        rows: Vec<ListRow>,
        search: String,
        /// When the search text last changed.
        typed: Option<Instant>,
    },
    /// What a search of the server found, a row per kind (films, series,
    /// collections, other videos), as Jellyfin shows it.
    Search {
        /// The search field, in the header.
        search: String,
        typed: Option<Instant>,
        /// What the results are for.
        asked: String,
        results: Vec<(&'static str, Vec<CatalogItem>)>,
        notice: Option<String>,
    },
    /// A library, collection or folder, a page at a time.
    Grid(Box<Grid>),
    Series {
        series: Box<CatalogItem>,
        seasons: Vec<CatalogItem>,
        season: Option<String>,
        episodes: Vec<CatalogItem>,
        next_up: Option<Box<CatalogItem>>,
        /// The series' extras, then the season's.
        extras: Vec<CatalogItem>,
        /// How many of `extras` are the series'.
        series_extras: usize,
    },
    /// A film, episode or video.
    Item {
        item: Box<CatalogItem>,
        extras: Vec<CatalogItem>,
        streams: Asked<CatalogVersions>,
    },
    /// The server's Folders library, in the folder browser other sources
    /// get: `name` is the library's.
    Folders { name: String, browse: Box<Browse> },
}

/// What a page shows in a place of its own, asked for once it is on screen.
#[derive(Default)]
pub enum Asked<T> {
    /// There is none to ask for.
    #[default]
    Never,
    Wanted,
    Waiting,
    Got(T),
    Failed(String),
}

impl<T> Asked<T> {
    fn answer(&mut self, answer: fp_sources::Result<T>) {
        *self = match answer {
            Ok(got) => Asked::Got(got),
            Err(e) => Asked::Failed(crate::errors::source(&e)),
        };
    }
}

/// A list of an add-on on its front page.
pub struct ListRow {
    list: CatalogItem,
    items: Vec<CatalogItem>,
    state: Asked<()>,
}

/// A library, collection or folder, a page at a time.
pub struct Grid {
    pub title: String,
    pub query: CatalogQuery,
    pub items: Vec<CatalogItem>,
    pub total: usize,
    /// More follow than `total` counts.
    pub more: bool,
    pub typed: Option<Instant>,
    /// Every item of a shuffle, in its order, which its pages follow.
    pub order: Option<Vec<String>>,
    pub facets: Facets,
    pub filters_open: bool,
    /// How the drawer's long sections are narrowed, by title.
    pub lists: std::collections::HashMap<&'static str, page::ListState>,
    /// What the page is for, before any search, filter or sort: its tags
    /// ("Tagged ...") are not filters.
    pub base: CatalogQuery,
    /// The id of the server's library it lists, whose order is kept in the
    /// settings; `None` for a collection, a folder and the like.
    pub library: Option<String>,
    /// Which of the listing's items `items` are.
    pub window: page::Window,
}

/// A grid's genres, years, studios and tags, asked for when its Filters
/// drawer first opens.
pub enum Facets {
    Unasked,
    Asked,
    Got(CatalogFacets),
    Failed(String),
}

/// One filter that is on, as its chip under the sorts names it.
enum On {
    Genre(String),
    Decade(i32),
    Width(CatalogWidth),
    AgeRating(String),
    Type(CatalogVideoType),
    Audio(CatalogLanguage),
    Subtitles(CatalogLanguage),
    Studio(String),
    Tag(String),
}

impl Grid {
    fn new(title: String, query: CatalogQuery) -> Grid {
        Grid {
            title,
            base: query.clone(),
            query,
            library: None,
            items: Vec::new(),
            total: 0,
            more: false,
            typed: None,
            order: None,
            facets: Facets::Unasked,
            filters_open: false,
            lists: Default::default(),
            window: Default::default(),
        }
    }

    fn on(&self) -> Vec<On> {
        let q = &self.query;
        let mut on: Vec<On> = q.genres.iter().cloned().map(On::Genre).collect();
        on.extend(decades_on(&q.years).into_iter().map(On::Decade));
        on.extend(q.age_ratings.iter().cloned().map(On::AgeRating));
        on.extend(q.width.map(On::Width));
        on.extend(q.video_types.iter().copied().map(On::Type));
        on.extend(q.audio_languages.iter().cloned().map(On::Audio));
        on.extend(q.subtitle_languages.iter().cloned().map(On::Subtitles));
        on.extend(q.studios.iter().cloned().map(On::Studio));
        on.extend(
            q.tags
                .iter()
                .filter(|t| !self.base.tags.contains(t))
                .cloned()
                .map(On::Tag),
        );
        on
    }

    /// The names of the filters that are on.
    fn labels(&self) -> Vec<String> {
        self.on()
            .into_iter()
            .map(|o| match o {
                On::Genre(g) => tr!("filter-on-genre", genre = g),
                On::Decade(d) => tr!("filter-decade", decade = d),
                On::Width(CatalogWidth::Sd) => "SD".to_string(),
                On::Width(w) => tr!("filter-width-and-up", width = width_label(w)),
                On::AgeRating(r) => tr!("filter-on-age-rating", rating = r),
                On::Type(t) => type_label(t).to_string(),
                On::Audio(l) => tr!("filter-on-audio", language = language_label(&l)),
                On::Subtitles(l) => tr!("filter-on-subtitles", language = language_label(&l)),
                On::Studio(s) => tr!("filter-on-studio", studio = s),
                On::Tag(t) => tr!("filter-on-tag", tag = t),
            })
            .collect()
    }

    /// Takes off filter `i` of [`Grid::labels`].
    fn take_off(&mut self, i: usize) {
        let on = self.on().into_iter().nth(i);
        let q = &mut self.query;
        match on {
            Some(On::Genre(g)) => q.genres.retain(|x| *x != g),
            Some(On::Decade(d)) => q.years.retain(|y| !(d..d + 10).contains(y)),
            Some(On::Width(_)) => q.width = None,
            Some(On::AgeRating(r)) => q.age_ratings.retain(|x| *x != r),
            Some(On::Type(t)) => q.video_types.retain(|x| *x != t),
            Some(On::Audio(l)) => q.audio_languages.retain(|x| *x != l),
            Some(On::Subtitles(l)) => q.subtitle_languages.retain(|x| *x != l),
            Some(On::Studio(s)) => q.studios.retain(|x| *x != s),
            Some(On::Tag(t)) => q.tags.retain(|x| *x != t),
            None => {}
        }
    }

    fn clear_filters(&mut self) {
        let q = &mut self.query;
        q.genres.clear();
        q.years.clear();
        q.width = None;
        q.age_ratings.clear();
        q.video_types.clear();
        q.audio_languages.clear();
        q.subtitle_languages.clear();
        q.studios.clear();
        q.tags.retain(|t| self.base.tags.contains(t));
    }

    /// A changed filter/search/sort starts a new listing, including a new
    /// shuffle snapshot; old page IDs must not leak into a later refresh.
    fn restart(&mut self) -> CatalogQuery {
        self.query.start = 0;
        self.query.limit = PAGE;
        self.query.ids.clear();
        self.order = None;
        self.window.restart();
        self.query.clone()
    }

    /// Choosing another action this frame must leave an unsent facets
    /// request eligible for the next frame.
    fn unasked_facets(&self) -> Option<CatalogQuery> {
        matches!(self.facets, Facets::Unasked).then(|| self.query.clone())
    }

    /// Where the items loaded end in the listing.
    fn end(&self) -> usize {
        self.window.first + self.items.len()
    }

    /// How many it holds, as far as that is known.
    fn count(&self) -> String {
        match self.more {
            true => format!("{}+", self.total),
            false => tr!("count-items", count = self.total),
        }
    }

    /// How many of its items a Play all takes.
    fn playable(&self) -> usize {
        match self.more {
            true => PLAY_ALL_LIMIT,
            false => self.total.min(PLAY_ALL_LIMIT),
        }
    }

    /// The next page: of a shuffle, its next items by id.
    fn next_page(&self) -> CatalogQuery {
        let start = self.end();
        let ids = self
            .order
            .as_ref()
            .map(|o| o.iter().skip(start).take(PAGE).cloned().collect())
            .unwrap_or_default();
        CatalogQuery {
            start,
            limit: PAGE,
            ids,
            ..self.query.clone()
        }
    }
}

/// The decades `years` make, newest first.
fn decades(years: &[i32]) -> Vec<i32> {
    let mut d: Vec<i32> = years.iter().map(|y| y - y.rem_euclid(10)).collect();
    d.sort_unstable_by(|a, b| b.cmp(a));
    d.dedup();
    d
}

/// The decades a query keeps whole (the Released filter adds and takes
/// off a decade's ten years).
fn decades_on(years: &[i32]) -> Vec<i32> {
    decades(years)
        .into_iter()
        .filter(|d| (*d..*d + 10).all(|y| years.contains(&y)))
        .collect()
}

fn type_label(t: CatalogVideoType) -> &'static str {
    match t {
        CatalogVideoType::ThreeD => "3D",
        CatalogVideoType::Dvd => "DVD",
        CatalogVideoType::BluRay => "Blu-ray",
        CatalogVideoType::Iso => "ISO",
        CatalogVideoType::Hdr => "HDR",
    }
}

fn language_label(l: &CatalogLanguage) -> String {
    language_name(l.code).unwrap_or_default()
}

fn width_label(w: CatalogWidth) -> &'static str {
    RESOLUTIONS
        .iter()
        .find(|(x, _)| *x == w)
        .map_or("", |(_, label)| label)
}

/// A mark the server keeps per item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Favorite,
    Played,
}

/// Gives a season or episode its source has no name for one.
fn name_unnamed(item: &mut CatalogItem) {
    if !item.name.is_empty() {
        return;
    }
    item.name = match (item.kind, item.index) {
        (CatalogKind::Season, None | Some(0)) => tr!("jf-specials").to_string(),
        (CatalogKind::Season, Some(n)) => tr!("jf-season", number = n),
        (_, Some(n)) => tr!("jf-episode", number = n),
        (_, None) => return,
    };
}

/// `extras`, each knowing the title it belongs to unless its name already
/// starts with it (Emby's trailers).
fn belonging_to(mut extras: Vec<CatalogItem>, of: &str) -> Vec<CatalogItem> {
    for e in extras.iter_mut().filter(|e| !e.name.starts_with(of)) {
        e.extra_of = Some(of.to_string());
    }
    extras
}

impl CatalogView {
    /// The server's front page, loading under `seq`.
    pub fn new(seq: u64) -> CatalogView {
        CatalogView {
            pages: vec![Page {
                seq,
                request_seq: None,
                loading: true,
                error: None,
                body: Body::Home {
                    home: None,
                    rows: Vec::new(),
                    search: String::new(),
                    typed: None,
                },
            }],
            closed: Vec::new(),
            behind: Vec::new(),
        }
    }

    /// Something was watched, which any page can show; what brings the one
    /// shown up to date.
    pub fn watched(&mut self) -> Option<(u64, Load)> {
        self.behind = self.pages.iter().map(|p| p.seq).collect();
        self.catch_up()
    }

    /// What brings the page shown up to date, if it is behind.
    fn catch_up(&mut self) -> Option<(u64, Load)> {
        let shown = self.pages.last()?.seq;
        self.behind.contains(&shown).then(|| self.reload())?
    }

    /// Back to the first `len` pages, the server's front page always one of
    /// them.
    pub fn close_to(&mut self, len: usize) {
        for mut p in self.pages.split_off(len.max(1).min(self.pages.len())) {
            let Body::Grid(g) = &mut p.body else { continue };
            g.filters_open = false;
            // What it was waiting for comes to no page.
            if g.typed.take().is_some() {
                g.window.restart();
            }
            if matches!(g.facets, Facets::Asked) {
                g.facets = Facets::Unasked;
            }
            let base = &g.base;
            self.closed
                .retain(|c| !matches!(&c.body, Body::Grid(o) if o.base == *base));
            self.closed.push(p);
        }
    }

    /// Opens the listing for `base` again as it was closed, if it was; what
    /// brings it up to date.
    fn open_again(&mut self, base: &CatalogQuery) -> Option<(u64, Load)> {
        let at = self
            .closed
            .iter()
            .position(|p| matches!(&p.body, Body::Grid(g) if g.base == *base))?;
        self.pages.push(self.closed.remove(at));
        self.reload()
    }

    /// Starts a request without changing the page's identity. What has a
    /// place of its own on it is asked for independently, so changing a
    /// filter cannot strand the drawer.
    pub fn begin_request(&mut self, seq: u64, request_seq: u64, load: &Load) -> Option<u64> {
        let page = self.pages.iter_mut().find(|page| page.seq == seq)?;
        if load.beside() {
            match (&mut page.body, load) {
                (Body::Grid(grid), Load::Facets(_)) => grid.facets = Facets::Asked,
                (Body::Home { rows, .. }, Load::Row { list }) => {
                    if let Some(row) = rows.iter_mut().find(|r| r.list.id == *list) {
                        row.state = Asked::Waiting;
                    }
                }
                (Body::Item { streams, .. }, Load::Versions { .. }) => *streams = Asked::Waiting,
                _ => {}
            }
            return Some(page.seq);
        }
        page.request_seq = Some(request_seq);
        page.loading = true;
        Some(request_seq)
    }

    /// Whether answer `seq` is for one of these pages.
    pub fn awaits(&self, seq: u64) -> bool {
        self.pages
            .iter()
            .any(|p| p.seq == seq || p.request_seq == Some(seq))
    }

    /// Gives an answer to its page, discarding superseded data loads.
    pub fn loaded(&mut self, seq: u64, result: Result<Loaded, String>) {
        let beside = result.as_ref().is_ok_and(Loaded::beside);
        let Some(p) = self.pages.iter_mut().find(|p| {
            if beside {
                p.seq == seq
            } else {
                p.request_seq.unwrap_or(p.seq) == seq
            }
        }) else {
            return;
        };
        // These come beside the page's own answers.
        if !beside {
            p.loading = false;
        }
        let loaded = match result {
            Ok(l) => l,
            Err(e) => {
                p.error = Some(e);
                return;
            }
        };
        if !beside {
            p.error = None;
        }
        match (&mut p.body, loaded) {
            (Body::Home { home, rows, .. }, Loaded::Home(mut h)) => {
                for l in h.libraries.iter_mut().filter(|l| l.name.is_empty()) {
                    if l.is_folder_view() {
                        l.name = tr!("local-folders").to_string();
                    } else if l.collection_type.as_deref() == Some("playlists") {
                        l.name = tr!("nav-playlists").to_string();
                    }
                }
                // Those shown before stay until they are asked for again.
                let mut before = std::mem::take(rows);
                *rows = std::mem::take(&mut h.lists)
                    .into_iter()
                    .map(|list| {
                        let same = before.iter_mut().find(|r| r.list.id == list.id);
                        let items = same.map(|r| std::mem::take(&mut r.items));
                        ListRow {
                            list,
                            items: items.unwrap_or_default(),
                            state: Asked::Wanted,
                        }
                    })
                    .collect();
                *home = Some(h);
            }
            (Body::Home { rows, .. }, Loaded::Row { list, page }) => {
                if let Some(row) = rows.iter_mut().find(|r| r.list.id == list) {
                    row.state.answer(page.map(|page| row.items = page.items));
                }
            }
            (Body::Item { streams, .. }, Loaded::Versions(found)) => streams.answer(found),
            (
                Body::Search {
                    asked,
                    results,
                    notice,
                    ..
                },
                Loaded::Search {
                    text,
                    results: r,
                    notice: n,
                },
            ) => {
                *asked = text;
                *results = r;
                *notice = n;
            }
            (
                Body::Grid(g),
                Loaded::Grid {
                    page,
                    part,
                    order,
                    by_id,
                },
            ) => {
                let brought = page.items.len();
                match part {
                    Part::After => g.items.extend(page.items),
                    Part::Before(first) => {
                        g.items.splice(..0, page.items);
                        g.window.first = first;
                    }
                    Part::From { first, go_to } => {
                        g.items = page.items;
                        g.window.first = first;
                        if let Some(at) = go_to {
                            g.window.skip(first, at);
                        }
                    }
                }
                if order.is_some() {
                    g.order = order;
                } else if !by_id && matches!(part, Part::From { .. }) {
                    g.order = None;
                }
                g.total = match &g.order {
                    Some(o) => o.len(),
                    // A server can count more than it lists (Emby, a
                    // playlist's videos): a page bringing none ends it.
                    None if brought == 0 && !matches!(part, Part::Before(_)) => g.end(),
                    None => page.total.max(g.end()),
                };
                if !matches!(part, Part::Before(_)) {
                    g.more = page.more && brought > 0;
                }
            }
            (Body::Grid(g), Loaded::Facets(f)) => {
                g.facets = match f {
                    Ok(f) => Facets::Got(f),
                    Err(e) => Facets::Failed(crate::errors::source(&e)),
                }
            }
            (
                Body::Series {
                    series,
                    seasons,
                    season,
                    episodes,
                    next_up,
                    extras,
                    series_extras,
                },
                Loaded::Series {
                    series: s,
                    seasons: mut ss,
                    season: chosen,
                    episodes: mut es,
                    next_up: mut n,
                    extras: ex,
                    series_extras: count,
                },
            ) => {
                let unnamed = ss.iter_mut().chain(&mut es).chain(n.as_deref_mut());
                unnamed.for_each(name_unnamed);
                *extras = belonging_to(ex, &s.name);
                *series_extras = count;
                *series = s;
                *seasons = ss;
                *season = chosen;
                *episodes = es;
                *next_up = n;
            }
            (
                Body::Series {
                    series,
                    episodes,
                    extras,
                    series_extras,
                    ..
                },
                Loaded::Episodes {
                    episodes: mut es,
                    extras: ex,
                },
            ) => {
                es.iter_mut().for_each(name_unnamed);
                *episodes = es;
                extras.truncate(*series_extras);
                extras.extend(belonging_to(ex, &series.name));
            }
            (Body::Item { item, extras, .. }, Loaded::Item(mut i, ex)) => {
                name_unnamed(&mut i);
                *extras = belonging_to(ex, &i.full_title());
                *item = i;
            }
            _ => {}
        }
    }

    /// What brings the page shown up to date (after watching something).
    /// Opens a page, loading until answer `seq` arrives.
    fn open(&mut self, seq: u64, body: Body) {
        self.pages.push(Page {
            seq,
            request_seq: None,
            loading: true,
            error: None,
            body,
        });
    }

    pub fn reload(&mut self) -> Option<(u64, Load)> {
        let p = self.pages.last_mut()?;
        let load = match &p.body {
            Body::Home { .. } => Load::Home,
            Body::Search { asked, .. } => Load::Search(asked.clone()),
            Body::Grid(g) => {
                let query = CatalogQuery {
                    start: g.window.first,
                    limit: g.items.len().max(PAGE),
                    ..g.query.clone()
                };
                match &g.order {
                    // The same shuffle, brought up to date.
                    Some(o) => Load::Grid(CatalogQuery {
                        ids: o.iter().take(query.limit).cloned().collect(),
                        limit: g.query.limit,
                        ..query
                    }),
                    None if query.start > 0 => Load::GridAt(query),
                    None => Load::Grid(query),
                }
            }
            Body::Series { series, season, .. } => Load::Series {
                id: series.id.clone(),
                season: season.clone(),
            },
            Body::Item { item, .. } => Load::Item {
                id: item.id.clone(),
            },
            // Its folder is listed again as any source's is.
            Body::Folders { .. } => return None,
        };
        p.loading = true;
        let seq = p.seq;
        self.behind.retain(|behind| *behind != seq);
        Some((seq, load))
    }

    /// Has what the page shown asked for once, asked for again.
    fn ask_again(&mut self) {
        if let Some(Body::Item { streams, .. }) = self.pages.last_mut().map(|p| &mut p.body)
            && !matches!(streams, Asked::Never)
        {
            *streams = Asked::Wanted;
        }
    }

    /// The folder listing on screen, a [`Body::Folders`] page's.
    pub fn folder(&self) -> Option<&Browse> {
        match self.pages.last().map(|p| &p.body) {
            Some(Body::Folders { browse, .. }) => Some(browse),
            _ => None,
        }
    }

    pub fn folder_mut(&mut self) -> Option<&mut Browse> {
        match self.pages.last_mut().map(|p| &mut p.body) {
            Some(Body::Folders { browse, .. }) => Some(browse),
            _ => None,
        }
    }

    /// Whether the page shown has its Filters drawer open.
    pub fn filters_open(&self) -> bool {
        matches!(self.pages.last().map(|p| &p.body), Some(Body::Grid(g)) if g.filters_open)
    }

    /// Opens or closes the Filters drawer of the page shown, a grid.
    pub fn show_filters(&mut self, open: bool) {
        if let Some(Body::Grid(g)) = self.pages.last_mut().map(|p| &mut p.body) {
            g.filters_open = open;
        }
    }

    /// Shows a mark at once wherever the item appears; the server is told
    /// separately.
    fn mark(&mut self, id: &str, mark: Mark, on: bool) {
        let set = |i: &mut CatalogItem| {
            if i.id != id {
                return;
            }
            match mark {
                Mark::Favorite => i.favorite = on,
                Mark::Played => {
                    i.played = on;
                    i.position = 0.0;
                }
            }
        };
        for p in &mut self.pages {
            match &mut p.body {
                Body::Home {
                    home: Some(h),
                    rows,
                    ..
                } => {
                    for i in h
                        .resume
                        .iter_mut()
                        .chain(h.next_up.iter_mut())
                        .chain(h.latest.iter_mut().flat_map(|(_, l)| l.iter_mut()))
                        .chain(rows.iter_mut().flat_map(|r| r.items.iter_mut()))
                    {
                        set(i);
                    }
                }
                Body::Search { results, .. } => results
                    .iter_mut()
                    .flat_map(|(_, items)| items.iter_mut())
                    .for_each(set),
                Body::Grid(g) => g.items.iter_mut().for_each(set),
                Body::Series {
                    series,
                    episodes,
                    next_up,
                    ..
                } => {
                    set(series);
                    episodes.iter_mut().for_each(set);
                    if let Some(n) = next_up {
                        set(n);
                    }
                }
                Body::Item { item, .. } => set(item),
                _ => {}
            }
        }
    }

    /// Removes a deleted item from every open page, dropping an open item
    /// details page for it if needed, and returns picture URLs to forget.
    pub fn remove_item(&mut self, id: Option<&str>, locations: &[String]) -> Vec<String> {
        let matches = |item: &CatalogItem| {
            id.is_some_and(|i| item.id == i) || locations.contains(&item.location)
        };
        let mut forgotten = Vec::new();
        fn push_thumbs(item: &CatalogItem, forgotten: &mut Vec<String>) {
            for p in [
                item.poster.as_deref(),
                item.landscape.as_deref(),
                item.backdrop.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                forgotten.push(p.to_string());
            }
        }
        fn drop_from(
            items: &mut Vec<CatalogItem>,
            id: Option<&str>,
            locations: &[String],
            forgotten: &mut Vec<String>,
        ) {
            items.retain(|i| {
                let hit = id.is_some_and(|x| i.id == x) || locations.contains(&i.location);
                if hit {
                    push_thumbs(i, forgotten);
                    false
                } else {
                    true
                }
            });
        }
        let mut keep = |p: &mut Page| match &mut p.body {
            Body::Home { home: Some(h), .. } => {
                drop_from(&mut h.resume, id, locations, &mut forgotten);
                drop_from(&mut h.next_up, id, locations, &mut forgotten);
                for (_, items) in &mut h.latest {
                    drop_from(items, id, locations, &mut forgotten);
                }
                true
            }
            // A folder page's listing loses it as other folder listings do.
            Body::Home { home: None, .. } | Body::Folders { .. } => true,
            Body::Search { results, .. } => {
                for (_, items) in results {
                    drop_from(items, id, locations, &mut forgotten);
                }
                true
            }
            Body::Grid(g) => {
                // A shuffle pages through its order by the items shown, so
                // whatever leaves those leaves the order too.
                let gone: Vec<String> = g
                    .items
                    .iter()
                    .filter(|i| matches(i))
                    .map(|i| i.id.clone())
                    .collect();
                let before = g.items.len();
                drop_from(&mut g.items, id, locations, &mut forgotten);
                let removed = before.saturating_sub(g.items.len());
                g.total = g.total.saturating_sub(removed);
                if let Some(order) = &mut g.order {
                    order.retain(|oid| id != Some(oid.as_str()) && !gone.contains(oid));
                }
                true
            }
            Body::Series {
                episodes, next_up, ..
            } => {
                drop_from(episodes, id, locations, &mut forgotten);
                if let Some(n) = next_up.as_deref()
                    && matches(n)
                {
                    push_thumbs(n, &mut forgotten);
                    *next_up = None;
                }
                true
            }
            Body::Item { item, .. } => {
                if matches(item) {
                    push_thumbs(item, &mut forgotten);
                    false
                } else {
                    true
                }
            }
        };
        self.pages.retain_mut(&mut keep);
        self.closed.retain_mut(&mut keep);
        forgotten
    }
}

/// What the page asked for while it was drawn.
enum Go {
    /// Into a library, collection, folder, series or season.
    Open(CatalogItem),
    /// This item alone; `.1` from the start.
    Play(CatalogItem, bool),
    /// These in turn from the one at `.1`: the page's Play all, a
    /// playlist from a video.
    PlayAll(Vec<CatalogItem>, usize),
    /// [`PLAY_ALL_LIMIT`] videos of this listing, fetched first, from the
    /// one at `.1` among them: a grid's Play all when fewer are loaded.
    PlayFirst(CatalogQuery, usize),
    /// Play next (`true`) or Add to queue.
    Queue(CatalogItem, bool),
    AddToPlaylist(CatalogItem),
    Delete(CatalogItem),
    /// Everything on the server with this tag.
    Tag(String),
    Details(CatalogItem),
    /// Load again what the page shows (`Load` with the page's number).
    Reload(Load),
    /// The Filters drawer's choices, beside what the page shows.
    Facets(CatalogQuery),
    Mark(String, Mark, bool),
    /// Play the item at this location from this version (`None`: the
    /// tallest that fits).
    Version(String, Option<String>),
    /// Play this item from this of its streams.
    Stream(CatalogItem, String),
    /// Load what has a place of its own on the page.
    Beside(Load),
    Search(String),
}

/// A server's page under the way to it, `trail`; what was pressed on the
/// header.
pub fn page(
    ui: &mut egui::Ui,
    v: &mut View,
    source: &str,
    trail: &[String],
    j: &mut CatalogView,
) -> Option<page::Go> {
    let src = v.services.opener.source(source);
    let catalog = src.as_deref().and_then(|src| src.as_catalog());
    let caps = catalog.map(Catalog::capabilities).unwrap_or_default();
    let hint = match caps.history {
        true => tr!("jf-search-server"),
        // An add-on is no server.
        false => tr!("jf-search"),
    };
    let Some(p) = j.pages.last_mut() else {
        return Some(page::Go::Back);
    };
    if let Body::Folders { browse, .. } = &mut p.body {
        return super::folders::page(ui, v, trail, browse);
    }
    let mut refresh = false;
    let mut play_all: Option<Go> = None;
    let back = page::trail_header(ui, trail, None, |ui| {
        refresh = widgets::icon_button(ui, icons::ARROWS_CLOCKWISE, 44.0, false)
            .tip(tr!("feed-refresh"))
            .clicked();
        if shows_videos(&p.body) {
            let button = widgets::button_sized(
                ui,
                Some(icons::PLAY),
                tr!("common-play-all"),
                Kind::Secondary,
                44.0,
            );
            let button = match &p.body {
                Body::Grid(g) if g.more || g.total > PLAY_ALL_LIMIT => {
                    button.tip(&tr!("catalog-play-all-first", count = PLAY_ALL_LIMIT))
                }
                _ => button,
            };
            if button.clicked() {
                play_all = play_all_of(&p.body);
            }
        }
        if let Body::Series {
            series,
            seasons,
            season,
            episodes,
            ..
        } = &p.body
        {
            let name = seasons.iter().find(|s| Some(&s.id) == season.as_ref());
            let title = match name {
                Some(s) => format!("{} · {}", series.name, s.name),
                None => series.name.clone(),
            };
            let parts = super::downloads::Parts {
                state: v.state,
                services: v.services,
                actions: v.actions,
            };
            // Another season's name shows before its episodes do.
            ui.add_enabled_ui(!p.loading, |ui| {
                super::downloads::season_button(ui, parts, source, episodes, &title);
            });
        }
        if let Body::Home { search, typed, .. } | Body::Search { search, typed, .. } = &mut p.body
            && caps.search
            && page::search_field(ui, search, hint, 220.0)
        {
            *typed = Some(Instant::now());
        }
    });
    if let Some(go) = play_all {
        follow(v, source, j, go);
        return back;
    }
    if refresh {
        if let Some(catalog) = catalog {
            catalog.forget();
        }
        j.ask_again();
        if let Some((seq, load)) = j.reload() {
            v.actions.push(CatalogAction::Load {
                source: source.to_string(),
                seq,
                load,
            });
        }
        return back;
    }
    if let Some((seq, load)) = j.catch_up() {
        v.actions.push(CatalogAction::Load {
            source: source.to_string(),
            seq,
            load,
        });
    }
    let Some(p) = j.pages.last_mut() else {
        return Some(page::Go::Back);
    };
    page::status(ui, p.loading && !has_content(&p.body), p.error.as_deref());
    let loading = p.loading;
    let failed = p.error.is_some();
    // Above what scrolls, so they stay in reach.
    let controls = match &mut p.body {
        Body::Grid(g) => {
            let letters = catalog.is_some_and(|c| c.has_letters(&g.query));
            let can = catalog.map(|c| c.controls(&g.query)).unwrap_or_default();
            grid_controls(ui, v, source, g, caps, can, letters)
        }
        _ => None,
    };
    let offset = match &mut p.body {
        Body::Grid(g) => g.window.take_offset(),
        _ => None,
    };
    let mut go: Option<Go> = None;
    page::scroll_from(ui, ("catalog", p.seq), offset, |ui| {
        go = match &mut p.body {
            Body::Home {
                home,
                rows,
                search,
                typed,
            } => {
                if let Some(t) = *typed
                    && t.elapsed() >= SEARCH_DELAY
                {
                    *typed = None;
                    (!search.trim().is_empty()).then(|| Go::Search(std::mem::take(search)))
                } else {
                    if typed.is_some() {
                        ui.ctx().request_repaint_after(SEARCH_DELAY);
                    }
                    home.as_ref().and_then(|h| home_rows(ui, v, h, rows, caps))
                }
            }
            Body::Search {
                search,
                typed,
                asked,
                results,
                notice,
            } => {
                if let Some(notice) = notice.as_ref().filter(|_| !loading) {
                    say(ui, notice);
                }
                search_results(ui, v, source, search, typed, asked, results, loading, caps)
            }
            Body::Grid(g) => grid(ui, v, g, loading, failed, caps),
            Body::Series {
                series,
                seasons,
                season,
                episodes,
                next_up,
                extras,
                ..
            } => {
                let none = !caps.history && !loading && !failed && episodes.is_empty();
                let go = series_page(
                    ui,
                    v,
                    series,
                    seasons,
                    season,
                    episodes,
                    next_up.as_deref(),
                    extras,
                    caps,
                );
                if none {
                    page::prose(ui, tr!("jf-no-episodes"));
                }
                go
            }
            Body::Item {
                item,
                extras,
                streams,
            } => details(ui, v, source, item, extras, streams, caps),
            // Drawn by the folder browser before this.
            Body::Folders { .. } => None,
        };
    });
    if let Some(go) = controls.or(go) {
        follow(v, source, j, go);
    }
    back
}

/// Carries out what the page asked for.
fn follow(v: &mut View, source: &str, j: &mut CatalogView, go: Go) {
    let ask = |v: &mut View, seq: u64, load: Load| {
        v.actions.push(CatalogAction::Load {
            source: source.to_string(),
            seq,
            load,
        });
    };
    match go {
        Go::Reload(load) => {
            if let Some(p) = j.pages.last_mut() {
                p.loading = true;
                ask(v, p.seq, load);
            }
        }
        Go::Facets(query) => {
            if let Some(p) = j.pages.last() {
                ask(v, p.seq, Load::Facets(query));
            }
        }
        Go::Beside(load) => {
            if let Some(p) = j.pages.last() {
                ask(v, p.seq, load);
            }
        }
        Go::Play(item, from_start) => {
            v.actions.push(QueueAction::Play(OpenRequest::of_item(
                source, &item, from_start,
            )));
        }
        Go::Stream(item, version) => {
            let mut req = OpenRequest::of_item(source, &item, false);
            if let Some(entry) = &mut req.entry {
                entry.version = Some(Version::This(version));
            }
            v.actions.push(QueueAction::Play(req));
        }
        Go::PlayAll(items, from) => {
            let reqs = items
                .iter()
                .map(|item| OpenRequest::of_item(source, item, false))
                .collect();
            v.actions.push(QueueAction::PlayAll(reqs, from));
        }
        Go::PlayFirst(query, from) => v.actions.push(CatalogAction::PlayAll {
            source: source.to_string(),
            query,
            from,
        }),
        Go::Queue(item, next) => v.actions.push(QueueAction::Add {
            req: OpenRequest::of_item(source, &item, false),
            next,
        }),
        Go::AddToPlaylist(item) => {
            v.state.playlists.picking = Some(super::Picking {
                reqs: vec![OpenRequest::of_item(source, &item, false)],
                title: item.name.clone(),
                from_row: false,
                play: None,
            });
        }
        Go::Delete(item) => v.actions.push(DeleteAction::Delete(super::DeleteTarget {
            title: item.name,
            location: item.location,
            source_id: Some(source.to_string()),
            catalog_item_id: Some(item.id),
        })),
        Go::Mark(id, mark, on) => {
            j.mark(&id, mark, on);
            v.actions.push(CatalogAction::Mark {
                source: source.to_string(),
                id,
                mark,
                on,
            });
        }
        Go::Version(location, version) => v.actions.push(CatalogAction::SetVersion {
            source: source.to_string(),
            location,
            version,
        }),
        Go::Details(item) => {
            let of = v.services.opener.source(source);
            let streams = (of.as_ref().and_then(|s| s.as_catalog()))
                .is_some_and(|c| c.capabilities().versions);
            let seq = v.state.sources.next_seq();
            ask(
                v,
                seq,
                Load::Item {
                    id: item.id.clone(),
                },
            );
            j.open(
                seq,
                Body::Item {
                    item: Box::new(item),
                    extras: Vec::new(),
                    streams: match streams {
                        true => Asked::Wanted,
                        false => Asked::Never,
                    },
                },
            );
        }
        Go::Search(text) => {
            let seq = v.state.sources.next_seq();
            let text = text.trim().to_string();
            ask(v, seq, Load::Search(text.clone()));
            j.open(
                seq,
                Body::Search {
                    search: text.clone(),
                    typed: None,
                    asked: text,
                    results: Vec::new(),
                    notice: None,
                },
            );
        }
        Go::Open(item) if item.is_folder_view() => {
            let browse = Browse {
                source: source.to_string(),
                location: Some(item.location.clone()),
                loading: true,
                ..Default::default()
            };
            v.actions.push(FolderAction::Browse {
                source: source.to_string(),
                location: browse.location.clone(),
            });
            // Its listing loads as any folder's does, not as the catalog's.
            j.pages.push(Page {
                seq: v.state.sources.next_seq(),
                request_seq: None,
                loading: false,
                error: None,
                body: Body::Folders {
                    name: item.name,
                    browse: Box::new(browse),
                },
            });
        }
        Go::Open(item) => {
            let sort = v.settings.server_sort(source, &item.id);
            let (load, body) = page_for(item, sort);
            if let Body::Grid(g) = &body
                && let Some((seq, load)) = j.open_again(&g.base)
            {
                ask(v, seq, load);
                return;
            }
            let seq = v.state.sources.next_seq();
            ask(v, seq, load);
            j.open(seq, body);
        }
        Go::Tag(tag) => {
            let seq = v.state.sources.next_seq();
            let query = CatalogQuery {
                limit: PAGE,
                ..CatalogQuery::tagged(&tag)
            };
            let title = tr!("jf-tagged", tag = tag.as_str());
            let body = Body::Grid(Box::new(Grid::new(title, query.clone())));
            ask(v, seq, Load::Grid(query));
            j.open(seq, body);
        }
    }
}

/// What opening a library, collection, folder, series or season loads,
/// and the page that shows it, a library sorted by `sort`.
fn page_for(item: CatalogItem, sort: ServerSort) -> (Load, Body) {
    match item.kind {
        CatalogKind::Series | CatalogKind::Season => {
            let (id, season) = if item.kind == CatalogKind::Season {
                (
                    item.series_id.clone().unwrap_or_default(),
                    Some(item.id.clone()),
                )
            } else {
                (item.id.clone(), None)
            };
            let load = Load::Series {
                id: id.clone(),
                season: season.clone(),
            };
            let series = CatalogItem {
                id,
                name: item.series_name.clone().unwrap_or(item.name.clone()),
                kind: CatalogKind::Series,
                ..item
            };
            let body = Body::Series {
                series: Box::new(series),
                seasons: Vec::new(),
                season,
                episodes: Vec::new(),
                next_up: None,
                extras: Vec::new(),
                series_extras: 0,
            };
            (load, body)
        }
        _ => {
            let query = CatalogQuery {
                limit: PAGE,
                ..CatalogQuery::children(&item)
            };
            let mut g = Grid::new(item.name, query);
            if item.kind == CatalogKind::Library {
                g.library = Some(item.id);
                g.query.sort = sort.by;
                g.query.descending = sort.descending;
            }
            (Load::Grid(g.query.clone()), Body::Grid(Box::new(g)))
        }
    }
}

/// A page's place on the header's trail: what it shows ("Blade Runner").
pub fn page_name(p: &Page) -> String {
    match &p.body {
        Body::Home { .. } => String::new(),
        Body::Search { asked, .. } => tr!("jf-trail-search", text = asked.as_str()),
        Body::Grid(g) => g.title.clone(),
        Body::Series { series, .. } => series.name.clone(),
        Body::Item { item, .. } => item.name.clone(),
        Body::Folders { name, .. } => name.clone(),
    }
}

/// The page shows something already (a reload keeps it on screen).
fn has_content(body: &Body) -> bool {
    match body {
        Body::Home { home, .. } => home.is_some(),
        Body::Search { results, .. } => !results.is_empty(),
        Body::Grid(g) => !g.items.is_empty(),
        Body::Series { episodes, .. } => !episodes.is_empty(),
        Body::Item { .. } => true,
        Body::Folders { browse, .. } => !browse.entries.is_empty(),
    }
}

/// How many videos a server grid's Play all queues at most, as Jellyfin's
/// own Play does.
pub const PLAY_ALL_LIMIT: usize = 300;

/// Whether the page shows videos for Play all: a season's episodes, those a
/// search found, or a grid's (a grid of series has none).
fn shows_videos(body: &Body) -> bool {
    let any = |items: &[CatalogItem]| items.iter().any(|i| i.kind.playable());
    match body {
        Body::Series { episodes, .. } => any(episodes),
        Body::Search { results, .. } => results.iter().any(|(_, r)| any(r)),
        Body::Grid(g) => any(&g.items),
        _ => false,
    }
}

/// What the page's Play all plays: the season shown, the videos a search
/// found, or a grid's first [`PLAY_ALL_LIMIT`] in its order, fetched when
/// fewer are loaded.
fn play_all_of(body: &Body) -> Option<Go> {
    let videos = |items: &mut dyn Iterator<Item = &CatalogItem>| {
        Go::PlayAll(items.filter(|i| i.kind.playable()).cloned().collect(), 0)
    };
    Some(match body {
        Body::Series { episodes, .. } => videos(&mut episodes.iter()),
        Body::Search { results, .. } => videos(&mut results.iter().flat_map(|(_, r)| r)),
        Body::Grid(g) => {
            let wanted = g.playable();
            if g.window.first == 0 && g.items.len() >= wanted {
                videos(&mut g.items.iter().take(wanted))
            } else {
                Go::PlayFirst(
                    CatalogQuery {
                        start: 0,
                        limit: PLAY_ALL_LIMIT,
                        // A shuffle's own order.
                        ids: g
                            .order
                            .iter()
                            .flatten()
                            .take(PLAY_ALL_LIMIT)
                            .cloned()
                            .collect(),
                        ..g.query.clone()
                    },
                    0,
                )
            }
        }
        _ => return None,
    })
}

/// A playlist's videos from the one at `i` on its page: as many as Play
/// all takes, those loaded or fetched first. From further down than that,
/// they start at the one opened.
fn play_from(g: &Grid, i: usize) -> Go {
    let wanted = g.total.min(PLAY_ALL_LIMIT);
    let before = |from: usize| {
        g.items[from..i]
            .iter()
            .filter(|x| x.kind.playable())
            .count()
    };
    if i < wanted && g.items.len() >= wanted {
        let videos = g
            .items
            .iter()
            .take(wanted)
            .filter(|x| x.kind.playable())
            .cloned()
            .collect();
        return Go::PlayAll(videos, before(0));
    }
    let start = if i < PLAY_ALL_LIMIT { 0 } else { i };
    Go::PlayFirst(
        CatalogQuery {
            start,
            limit: PLAY_ALL_LIMIT,
            ..g.query.clone()
        },
        before(start),
    )
}

/// "1982 · 1:57:00", "S1:E3 · Westworld", "4 seasons", "Trailer · 2:31".
fn card_facts(item: &CatalogItem) -> String {
    let mut f = Vec::new();
    match item.kind {
        _ if item.extra.is_some() => f.extend(item.extra.map(|k| extra_label(k).to_string())),
        CatalogKind::Episode => {
            if let Some(e) = item.episode_label() {
                f.push(e);
            }
            if let Some(s) = &item.series_name {
                f.push(s.clone());
            }
        }
        CatalogKind::Series => {
            if let Some(y) = item.year {
                f.push(y.to_string());
            }
            match item.unplayed {
                Some(n) if n > 0 => f.push(tr!("jf-unwatched", count = n)),
                _ => {}
            }
        }
        // A playlist counts its songs too.
        CatalogKind::BoxSet
        | CatalogKind::Playlist
        | CatalogKind::Folder
        | CatalogKind::Library => {
            if let Some(n) = item.child_count {
                f.push(tr!("count-items", count = (n as usize)));
            }
        }
        _ => {
            if let Some(y) = item.year {
                f.push(y.to_string());
            }
        }
    }
    if item.kind.playable()
        && let Some(d) = item.runtime
    {
        f.push(fmt_time(d));
    }
    f.join("  ·  ")
}

/// An extra's kind, as its card names it.
fn extra_label(kind: ExtraKind) -> &'static str {
    match kind {
        ExtraKind::Trailer => tr!("jf-extra-trailer"),
        ExtraKind::Featurette => tr!("jf-extra-featurette"),
        ExtraKind::BehindTheScenes => tr!("jf-extra-behind-the-scenes"),
        ExtraKind::Interview => tr!("jf-extra-interview"),
        ExtraKind::DeletedScene => tr!("jf-extra-deleted-scene"),
        ExtraKind::Scene => tr!("jf-extra-scene"),
        ExtraKind::Short => tr!("jf-extra-short"),
        ExtraKind::Other => tr!("jf-extra-other"),
    }
}

/// A VR format worth a badge (flat films get none).
fn vr_badge(item: &CatalogItem) -> Option<String> {
    format_badge(item.format)
}

/// `format` when it is VR or 3D.
fn format_badge(format: Option<fp_core::format::VideoFormat>) -> Option<String> {
    let f = format?;
    let flat = f.projection == fp_core::format::Projection::Flat
        && f.stereo == fp_core::format::StereoLayout::Mono;
    (!flat).then(|| format_short(&f))
}

/// An item's card, a poster or 16:9 art, or with `list` a row of a list.
fn item_card(
    ui: &mut egui::Ui,
    v: &mut View,
    item: &CatalogItem,
    portrait: bool,
    list: bool,
    opens: Opens,
) -> page::CardResponse {
    let plays = item.kind.playable() && opens == Opens::Playing;
    let thumb = if portrait {
        item.poster.clone()
    } else {
        item.landscape.clone().or_else(|| item.poster.clone())
    };
    let facts = card_facts(item);
    let badge = vr_badge(item);
    let placeholder = match item.kind {
        CatalogKind::Series | CatalogKind::Season => icons::MONITOR_PLAY,
        CatalogKind::Library | CatalogKind::Folder | CatalogKind::BoxSet => icons::FOLDERS,
        CatalogKind::Playlist => icons::PLAYLIST,
        CatalogKind::Person => icons::USER,
        _ => icons::FILM_STRIP,
    };
    page::tile(
        ui,
        v.thumbs,
        &Card {
            size: if portrait {
                page::PORTRAIT
            } else {
                page::LANDSCAPE
            },
            thumb: thumb.as_deref(),
            placeholder,
            title: &item.name,
            facts: &facts,
            badge: badge.as_deref(),
            progress: item.progress(),
            watched: item.played,
            favorite: item.favorite,
            // An extra has nothing more to show than its card.
            more: plays && item.extra.is_none(),
            play: plays,
            ..Card::default()
        },
        list,
    )
}

/// What a click on a film or another video does.
#[derive(Clone, Copy, PartialEq)]
enum Opens {
    Playing,
    /// Its page, with what it can be played from.
    Page,
}

impl Opens {
    fn of(caps: CatalogCapabilities) -> Opens {
        match caps.opens_page {
            true => Opens::Page,
            false => Opens::Playing,
        }
    }
}

/// What clicking a card in `list` does.
fn card_go(c: page::CardResponse, list: &[CatalogItem], i: usize, opens: Opens) -> Option<Go> {
    let item = &list[i];
    if c.more || (c.open && opens == Opens::Page && item.kind.playable()) {
        Some(Go::Details(item.clone()))
    } else if c.open && item.kind.playable() {
        Some(Go::Play(item.clone(), false))
    } else if c.open {
        Some(Go::Open(item.clone()))
    } else {
        None
    }
}

/// A titled row of cards.
fn item_row(
    ui: &mut egui::Ui,
    v: &mut View,
    title: &str,
    items: &[CatalogItem],
    landscape: bool,
    opens: Opens,
) -> Option<Go> {
    if items.is_empty() {
        return None;
    }
    page::section_title(ui, title, None);
    cards(ui, v, title, items, landscape, opens)
}

fn cards(
    ui: &mut egui::Ui,
    v: &mut View,
    name: &str,
    items: &[CatalogItem],
    landscape: bool,
    opens: Opens,
) -> Option<Go> {
    let mut go = None;
    page::strip(ui, name, items.len(), |ui, i| {
        let portrait = !landscape && items[i].kind.portrait();
        let c = item_card(ui, v, &items[i], portrait, false, opens);
        go = go.take().or_else(|| card_go(c, items, i, opens));
    });
    go
}

/// What an add-on says of what it lists.
fn say(ui: &mut egui::Ui, notice: &str) {
    ui.label(RichText::new(format!("{}  {notice}", icons::INFO)).color(theme::WARN));
}

/// An add-on's front page: what to go on watching, and a row of each of its
/// lists, asked for as it nears the view.
fn lists(
    ui: &mut egui::Ui,
    v: &mut View,
    h: &CatalogHome,
    rows: &mut [ListRow],
    caps: CatalogCapabilities,
) -> Option<Go> {
    ui.add_space(6.0);
    if let Some(notice) = &h.notice {
        say(ui, notice);
        ui.add_space(6.0);
    }
    let mut go = item_row(ui, v, tr!("jf-continue"), &h.resume, true, Opens::Playing);
    if rows.is_empty() && h.notice.is_none() {
        page::empty_state(ui, icons::FILM_STRIP, tr!("catalog-no-lists"), "", |_| {});
    }
    let waiting = |r: &&ListRow| matches!(r.state, Asked::Waiting);
    let mut ask = rows.iter().filter(waiting).count() < ROWS_AT_ONCE;
    for row in rows {
        let near = ui.clip_rect().expand2(Vec2::new(0.0, 500.0));
        let top = ui.cursor().top();
        ui.push_id(&row.list.id, |ui| {
            if page::section_title_of_more(ui, &row.list.name) {
                go = Some(Go::Open(row.list.clone()));
            }
            if row.items.is_empty() {
                go = go.take().or(empty_row(ui, v, row));
            } else {
                let shown = cards(ui, v, "row", &row.items, false, Opens::of(caps));
                go = go.take().or(shown);
            }
        });
        let seen = top < near.bottom() && ui.cursor().top() > near.top();
        if seen && matches!(row.state, Asked::Wanted) {
            if std::mem::take(&mut ask) && go.is_none() {
                go = Some(Go::Beside(Load::Row {
                    list: row.list.id.clone(),
                }));
            }
            // The next one that is wanted.
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
    }
    go
}

/// The place of a row that shows no items: as high as they will be, so that
/// what is below doesn't move.
fn empty_row(ui: &mut egui::Ui, v: &mut View, row: &ListRow) -> Option<Go> {
    let size = match row.list.collection_type.as_deref() {
        Some("homevideos") => page::LANDSCAPE,
        _ => page::PORTRAIT,
    };
    let place = ui
        .scope_builder(egui::UiBuilder::new().invisible(), |ui| {
            page::strip(ui, "row", 1, |ui, _| {
                let card = Card {
                    size,
                    ..Card::default()
                };
                page::card(ui, v.thumbs, &card);
            });
        })
        .response
        .rect;
    let place =
        egui::Rect::from_min_size(place.min, Vec2::new(ui.available_width(), place.height()));
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(place));
    match &row.state {
        Asked::Got(()) => page::prose(&mut ui, tr!("catalog-list-empty")),
        Asked::Failed(e) => {
            page::status(&mut ui, false, Some(e));
            ui.add_space(6.0);
            let icon = Some(icons::ARROWS_CLOCKWISE);
            if widgets::button(&mut ui, icon, tr!("source-retry"), Kind::Secondary).clicked() {
                return Some(Go::Beside(Load::Row {
                    list: row.list.id.clone(),
                }));
            }
        }
        _ => page::status(&mut ui, true, None),
    }
    None
}

fn home_rows(
    ui: &mut egui::Ui,
    v: &mut View,
    h: &CatalogHome,
    rows: &mut [ListRow],
    caps: CatalogCapabilities,
) -> Option<Go> {
    if !caps.history {
        return lists(ui, v, h, rows, caps);
    }
    ui.add_space(6.0);
    let plays = Opens::Playing;
    let mut go = item_row(ui, v, tr!("jf-my-media"), &h.libraries, true, plays);
    go = go.or(item_row(ui, v, tr!("jf-continue"), &h.resume, true, plays));
    go = go.or(item_row(ui, v, tr!("jf-next-up"), &h.next_up, true, plays));
    for (library, items) in &h.latest {
        let title = tr!("jf-latest-in", library = library.name.as_str());
        go = go.or(item_row(ui, v, &title, items, false, plays));
    }
    if h.libraries.is_empty() {
        page::empty_state(
            ui,
            icons::MONITOR_PLAY,
            tr!("jf-no-libraries"),
            tr!("jf-no-libraries-desc"),
            |_| {},
        );
    }
    go
}

/// The rows of server `source` at the top of Home: what to go on watching,
/// then its libraries under its `name`. What opens a page opens it under
/// Sources, over the server's own.
pub fn home_server(
    ui: &mut egui::Ui,
    v: &mut View,
    source: &str,
    name: &str,
    view: &mut CatalogView,
) {
    let Some(Page {
        seq,
        loading,
        error,
        body: Body::Home { home, .. },
        ..
    }) = view.pages.first()
    else {
        return;
    };
    let (seq, loading) = (*seq, *loading);
    let mut go = None;
    ui.push_id("home-server", |ui| {
        if let Some(e) = error.as_deref().filter(|_| !loading) {
            page::section_title(ui, name, None);
            page::status(ui, false, Some(e));
            ui.add_space(6.0);
            if widgets::button(
                ui,
                Some(icons::ARROWS_CLOCKWISE),
                tr!("source-retry"),
                Kind::Secondary,
            )
            .clicked()
            {
                v.actions.push(CatalogAction::Load {
                    source: source.to_string(),
                    seq,
                    load: Load::Front { retry: true },
                });
            }
            ui.add_space(18.0);
        }
        match home {
            Some(h) => {
                let plays = Opens::Playing;
                go = item_row(ui, v, tr!("jf-continue"), &h.resume, true, plays);
                let libraries = item_row(ui, v, name, &h.libraries, true, plays);
                go = go.take().or(libraries);
            }
            // As much room as the rows will take, so the sources below don't
            // move under the pointer when they come.
            None if loading => {
                let rows = ui
                    .scope_builder(egui::UiBuilder::new().invisible(), |ui| {
                        for title in [tr!("jf-continue"), name] {
                            page::carousel(ui, title, None, 1, |ui, _| {
                                page::card(ui, v.thumbs, &Card::default());
                            });
                        }
                    })
                    .response
                    .rect;
                let mut top = ui.new_child(egui::UiBuilder::new().max_rect(rows));
                page::status(&mut top, true, None);
            }
            None => {}
        }
    });
    let Some(go) = go else { return };
    if matches!(go, Go::Play(..)) {
        follow(v, source, view, go);
        return;
    }
    v.state.sources.leave();
    let mut opened = match v.state.sources.take_left(source).map(|sv| sv.page) {
        Some(super::SourcePage::Catalog(j)) => j,
        _ => CatalogView::new(v.state.sources.next_seq()),
    };
    if let Some((seq, load)) = opened.reload() {
        v.actions.push(CatalogAction::Load {
            source: source.to_string(),
            seq,
            load,
        });
    }
    follow(v, source, &mut opened, go);
    v.state.open_source_view(super::SourceView {
        source: source.to_string(),
        name: name.to_string(),
        page: super::SourcePage::Catalog(opened),
    });
}

/// Search results, a row per kind. Typing in the header's search field
/// searches again on this page.
#[allow(clippy::too_many_arguments)]
fn search_results(
    ui: &mut egui::Ui,
    v: &mut View,
    source: &str,
    search: &str,
    typed: &mut Option<Instant>,
    asked: &str,
    results: &[(&'static str, Vec<CatalogItem>)],
    loading: bool,
    caps: CatalogCapabilities,
) -> Option<Go> {
    if let Some(t) = *typed {
        if t.elapsed() >= SEARCH_DELAY {
            *typed = None;
            let text = search.trim();
            if !text.is_empty() && text != asked {
                return Some(Go::Reload(Load::Search(text.to_string())));
            }
        } else {
            ui.ctx().request_repaint_after(SEARCH_DELAY);
        }
    }
    ui.add_space(6.0);
    let mut go = None;
    for (section, items) in results {
        go = go.or(item_row(ui, v, section, items, false, Opens::of(caps)));
    }
    if results.is_empty() && !loading {
        let name = v.services.opener.source(source);
        let name = name.as_deref().map_or("", fp_sources::Source::name);
        let desc = match caps.history {
            true => tr!("jf-nothing-found-desc", text = asked),
            false => tr!("catalog-nothing-found-desc", source = name, text = asked),
        };
        page::empty_state(
            ui,
            icons::MAGNIFYING_GLASS,
            tr!("jf-nothing-found"),
            &desc,
            |_| {},
        );
    }
    go
}

/// A listing's search field, filters and sorts, its Filters drawer too, and
/// its `letters` when the server can find them. A playlist and the playlists
/// library keep their order and have none, and an add-on's list only what the
/// add-on can do.
fn grid_controls(
    ui: &mut egui::Ui,
    v: &mut View,
    source: &str,
    g: &mut Grid,
    caps: CatalogCapabilities,
    can: CatalogControls,
    letters: bool,
) -> Option<Go> {
    if g.query.playlist || g.query.types == [CatalogKind::Playlist] {
        let count = if g.query.playlist {
            tr!("count-videos", count = g.total)
        } else {
            tr!("count-items", count = g.total)
        };
        ui.horizontal(|ui| {
            page::count_and_view(ui, g.total, &count, None, &mut v.settings.list_view)
        });
        ui.add_space(8.0);
        return None;
    }
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if can.search && page::search_field(ui, &mut g.query.search, tr!("jf-search"), 220.0) {
            g.typed = Some(Instant::now());
        }
        if can.filters && page::filters_button(ui, &g.labels()).clicked() {
            g.filters_open = !g.filters_open;
        }
        if !can.sorts {
            page::count_and_view(ui, g.total, &g.count(), None, &mut v.settings.list_view);
            return;
        }
        ui.add_space(10.0);
        for (f, label) in [
            (CatalogFilter::All, tr!("filter-all")),
            (CatalogFilter::Unplayed, tr!("filter-unwatched")),
            (CatalogFilter::Resumable, tr!("filter-in-progress")),
            (CatalogFilter::Favorites, tr!("filter-favorites")),
        ] {
            if f == CatalogFilter::Favorites && !caps.favorites {
                continue;
            }
            if widgets::chip(ui, label, g.query.filter == f).clicked() && g.query.filter != f {
                g.query.filter = f;
                changed = true;
            }
        }
    });
    ui.add_space(6.0);
    let mut sorted = false;
    let bar = can.sorts.then(|| {
        ui.horizontal(|ui| {
            if page::sort_bar(
                ui,
                &[
                    (CatalogSort::Name, tr!("sort-title")),
                    (CatalogSort::Added, tr!("sort-date-added")),
                    (CatalogSort::Released, tr!("sort-release-date")),
                    (CatalogSort::Rating, tr!("filter-rating")),
                    (CatalogSort::Runtime, tr!("filter-length")),
                    (CatalogSort::LastWatched, tr!("sort-last-watched")),
                    (CatalogSort::Random, tr!("sort-shuffle")),
                ],
                &mut g.query.sort,
            ) {
                g.query.descending = g.query.sort.default_descending();
                sorted = true;
            }
            sorted |= if g.query.sort == CatalogSort::Random {
                page::shuffle_again(ui)
            } else {
                page::direction(
                    ui,
                    &mut g.query.descending,
                    [tr!("sort-largest-first"), tr!("sort-smallest-first")],
                )
            };
            page::count_and_view(
                ui,
                g.total,
                &tr!("count-items", count = g.total),
                page::letters_for(letters, g.total, &mut v.settings.show_letters),
                &mut v.settings.list_view,
            )
        })
    });
    if sorted {
        changed = true;
        if let Some(library) = &g.library {
            let sort = ServerSort {
                by: g.query.sort,
                descending: g.query.descending,
            };
            v.settings.set_server_sort(source, library, sort);
        }
    }
    let letter = bar
        .is_some_and(|b| b.inner)
        .then(|| page::letters(ui))
        .flatten();
    ui.add_space(8.0);
    if let Some(t) = g.typed {
        if t.elapsed() >= SEARCH_DELAY {
            g.typed = None;
            changed = true;
        } else {
            ui.ctx().request_repaint_after(SEARCH_DELAY);
        }
    }
    let mut go = letter.map(|letter| {
        Go::Reload(Load::Letter {
            query: g.query.clone(),
            letter,
            per_row: g.window.per_row(),
            total: g.total,
        })
    });
    if g.filters_open {
        if let Some(query) = g.unasked_facets() {
            go = Some(Go::Facets(query));
        }
        let mut open = true;
        let count = g.count();
        let edit = page::filter_drawer(ui, &mut open, &count, &g.labels(), |ui| {
            changed |= drawer(ui, g, caps, can);
            g.labels()
        });
        g.filters_open = open;
        changed |= edit.is_some();
        match edit {
            Some(page::FilterEdit::Remove(i)) => g.take_off(i),
            Some(page::FilterEdit::Clear) => g.clear_filters(),
            None => {}
        }
    }
    if changed {
        go = Some(Go::Reload(Load::Grid(g.restart())));
    }
    go
}

/// A listing's cards, loading more as their end shows.
fn grid(
    ui: &mut egui::Ui,
    v: &mut View,
    g: &mut Grid,
    loading: bool,
    failed: bool,
    caps: CatalogCapabilities,
) -> Option<Go> {
    let opens = Opens::of(caps);
    if g.items.is_empty() && g.window.first == 0 {
        if !caps.history && !loading && !failed {
            let searched = !g.query.search.trim().is_empty();
            page::prose(
                ui,
                match searched {
                    true => tr!("jf-nothing-found"),
                    false => tr!("catalog-list-empty"),
                },
            );
        }
        if g.query.playlist && !loading && !failed {
            page::empty_state(
                ui,
                icons::PLAYLIST,
                tr!("jf-playlist-empty"),
                tr!("jf-playlist-empty-desc"),
                |_| {},
            );
        }
        return None;
    }
    // Room for a card of the first row to lift.
    ui.add_space(8.0);
    let mut go = None;
    let mut window = std::mem::take(&mut g.window);
    let items = &g.items;
    let portrait = items.iter().filter(|i| i.kind.portrait()).count() * 2 >= items.len();
    let width = if portrait {
        page::PORTRAIT.x
    } else {
        page::LANDSCAPE.x
    };
    let list = v.settings.list_view;
    let before = window.tiles(ui, list, items.len(), width, PAGE, loading, |ui, i| {
        let c = item_card(ui, v, &items[i], portrait, list, opens);
        go = go.take().or_else(|| {
            // A playlist plays on from the video opened.
            if g.query.playlist && c.open && !c.more && items[i].kind.playable() {
                Some(play_from(g, i))
            } else {
                card_go(c, items, i, opens)
            }
        });
    });
    g.window = window;
    // After a failure, Refresh or a letter asks again.
    if let Some(items) = before.filter(|_| !failed) {
        let query = CatalogQuery {
            start: items.start,
            limit: items.len(),
            ..g.query.clone()
        };
        go = go.or(Some(Go::Reload(if items.end == g.window.first {
            Load::GridBefore(query)
        } else {
            Load::GridAt(query)
        })));
    } else if (g.end() < g.total || g.more && !failed) && page::load_more(ui, loading) {
        go = Some(Go::Reload(Load::Grid(g.next_page())));
    }
    go
}

/// The Filters drawer's sections, those the library has choices for; true
/// when a filter changed.
fn drawer(
    ui: &mut egui::Ui,
    g: &mut Grid,
    caps: CatalogCapabilities,
    can: CatalogControls,
) -> bool {
    let facets = match std::mem::replace(&mut g.facets, Facets::Asked) {
        Facets::Got(f) => f,
        other => {
            match &other {
                Facets::Failed(e) => {
                    ui.label(
                        RichText::new(format!("{}  {e}", icons::WARNING_CIRCLE))
                            .color(theme::ERROR),
                    );
                }
                _ => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(tr!("jf-asking")).color(theme::TEXT_2));
                    });
                }
            }
            g.facets = other;
            return false;
        }
    };
    let mut changed = false;
    let toggle = |list: &mut Vec<String>, name: &str| match list.iter().position(|x| x == name) {
        Some(i) => {
            list.remove(i);
        }
        None => list.push(name.to_string()),
    };
    let q = &mut g.query;
    let lists = &mut g.lists;
    let mut list = |ui: &mut egui::Ui,
                    title: &'static str,
                    hint: &str,
                    names: &[&str],
                    chosen: &mut Vec<String>| {
        if names.is_empty() {
            return false;
        }
        let choices: Vec<(&str, Option<usize>)> = names.iter().map(|n| (*n, None)).collect();
        let state = lists.entry(title).or_default();
        let on = |n: &str| chosen.iter().any(|c| c == n);
        let picked = page::filter_list(ui, title, hint, &choices, on, state);
        if let Some(name) = picked {
            toggle(chosen, name);
        }
        picked.is_some()
    };
    let genres: Vec<&str> = facets.genres.iter().map(String::as_str).collect();
    changed |= list(
        ui,
        tr!("filter-genres"),
        tr!("filter-find-genre"),
        &genres,
        &mut q.genres,
    );
    if can.one_genre && q.genres.len() > 1 {
        q.genres.drain(..q.genres.len() - 1);
    }
    let decades = decades(&facets.years);
    if !decades.is_empty() {
        let on = decades_on(&q.years);
        page::filter_section(ui, tr!("filter-released"), |ui| {
            for d in decades {
                if page::filter_chip(ui, &tr!("filter-decade", decade = d), None, on.contains(&d)) {
                    if on.contains(&d) {
                        q.years.retain(|y| !(d..d + 10).contains(y));
                    } else {
                        q.years.extend(d..d + 10);
                    }
                    changed = true;
                }
            }
        });
    }
    let age_ratings: Vec<&str> = facets.age_ratings.iter().map(String::as_str).collect();
    changed |= list(
        ui,
        tr!("filter-age-rating"),
        tr!("filter-find-age-rating"),
        &age_ratings,
        &mut q.age_ratings,
    );
    // Series and folders have no width of their own.
    let videos = q.types.is_empty() || q.types.iter().any(|t| t.playable());
    if videos && !caps.widths.is_empty() {
        page::filter_section(ui, tr!("adjust-resolution"), |ui| {
            for (w, label) in RESOLUTIONS {
                if matches!(w, CatalogWidth::AtLeast(w) if !caps.widths.contains(&w)) {
                    continue;
                }
                let on = q.width == Some(w);
                if page::filter_chip(ui, label, None, on) {
                    q.width = (!on).then_some(w);
                    changed = true;
                }
            }
        });
    }
    if videos && !facets.video_types.is_empty() {
        page::filter_section(ui, tr!("filter-video-type"), |ui| {
            for &t in &facets.video_types {
                let on = q.video_types.contains(&t);
                if page::filter_chip(ui, type_label(t), None, on) {
                    if on {
                        q.video_types.retain(|x| *x != t);
                    } else {
                        q.video_types.push(t);
                    }
                    changed = true;
                }
            }
        });
    }
    for (title, all, chosen) in [
        (
            tr!("settings-audio-language"),
            &facets.audio_languages,
            &mut q.audio_languages,
        ),
        (
            tr!("filter-subtitle-language"),
            &facets.subtitle_languages,
            &mut q.subtitle_languages,
        ),
    ] {
        let mut named: Vec<_> = all.iter().map(|l| (language_label(l), l)).collect();
        named.sort_by_key(|(name, _)| name.to_lowercase());
        let names: Vec<&str> = named.iter().map(|(name, _)| name.as_str()).collect();
        let mut on = chosen.iter().map(language_label).collect();
        if list(ui, title, tr!("filter-find-language"), &names, &mut on) {
            *chosen = named
                .iter()
                .filter(|(name, _)| on.contains(name))
                .map(|(_, l)| (*l).clone())
                .collect();
            changed = true;
        }
    }
    let studios: Vec<&str> = facets.studios.iter().map(String::as_str).collect();
    changed |= list(
        ui,
        tr!("filter-studios"),
        tr!("filter-find-studio"),
        &studios,
        &mut q.studios,
    );
    // The page's own tag is no choice.
    let tags: Vec<&str> = facets
        .tags
        .iter()
        .filter(|t| caps.tags && !g.base.tags.contains(t))
        .map(String::as_str)
        .collect();
    changed |= list(
        ui,
        tr!("filter-tags"),
        tr!("filter-find-tag"),
        &tags,
        &mut q.tags,
    );
    if facets.genres.is_empty()
        && facets.age_ratings.is_empty()
        && facets.studios.is_empty()
        && tags.is_empty()
        && !videos
    {
        ui.label(RichText::new(tr!("jf-no-filters")).color(theme::TEXT_2));
    }
    g.facets = Facets::Got(facets);
    changed
}

/// Year, rating and other facts about an item.
fn item_facts(item: &CatalogItem) -> Vec<String> {
    let mut f = Vec::new();
    if let Some(y) = item.year {
        f.push(y.to_string());
    }
    if item.kind.playable()
        && let Some(d) = item.runtime
    {
        f.push(fmt_time(d));
    }
    if let Some(r) = &item.official_rating {
        f.push(r.clone());
    }
    if let Some(r) = item.community_rating {
        f.push(page::rating(r));
    }
    if let Some(b) = format_badge(item.shown_format()) {
        f.push(b);
    }
    if item.played {
        f.push(tr!("jf-watched").into());
    }
    f
}

/// The favourite and watched toggles.
fn mark_chips(ui: &mut egui::Ui, item: &CatalogItem, caps: CatalogCapabilities) -> Option<Go> {
    let mut go = None;
    let heart = if item.favorite {
        tr!("feed-favorite")
    } else {
        tr!("feed-add-favorite")
    };
    if caps.favorites && widgets::chip_icon(ui, Some(icons::HEART), heart, item.favorite).clicked()
    {
        go = Some(Go::Mark(item.id.clone(), Mark::Favorite, !item.favorite));
    }
    if widgets::chip_icon(ui, Some(icons::CHECK), tr!("jf-watched"), item.played).clicked() {
        go = Some(Go::Mark(item.id.clone(), Mark::Played, !item.played));
    }
    go
}

/// The start of a long text, cut at a word.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max).collect();
    let cut = cut.rsplit_once(' ').map(|(a, _)| a).unwrap_or(&cut);
    format!("{}…", cut.trim_end_matches([',', '.', ';']))
}

#[allow(clippy::too_many_arguments)]
fn series_page(
    ui: &mut egui::Ui,
    v: &mut View,
    series: &CatalogItem,
    seasons: &[CatalogItem],
    season: &mut Option<String>,
    episodes: &[CatalogItem],
    next_up: Option<&CatalogItem>,
    extras: &[CatalogItem],
    caps: CatalogCapabilities,
) -> Option<Go> {
    let mut go = None;
    ui.add_space(4.0);
    let key = series
        .backdrop
        .clone()
        .or_else(|| series.landscape.clone())
        .or_else(|| series.poster.clone());
    page::banner(ui, v.thumbs, key.as_deref(), BANNER, |inner| {
        inner.add_space(14.0);
        let room = inner.available_width();
        widgets::title_line(
            inner,
            &series.name,
            theme::font(Weight::Bold, 40.0),
            Color32::WHITE,
            room,
        );
        let mut f = item_facts(series);
        if !seasons.is_empty() {
            f.push(tr!("count-seasons", count = seasons.len()));
        }
        page::facts(inner, &f);
        if let Some(o) = &series.overview {
            inner.add_space(4.0);
            page::prose(inner, &clip(o, 220));
        }
        inner.add_space(14.0);
        inner.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            if let Some(n) = next_up {
                let ep = n.episode_label().unwrap_or_default();
                let label = if n.position > 1.0 {
                    tr!("jf-resume-episode", episode = ep.as_str())
                } else {
                    tr!("jf-play-episode", episode = ep.as_str())
                };
                if widgets::button(ui, Some(icons::PLAY), &label, Kind::Primary).clicked() {
                    go = Some(Go::Play(n.clone(), false));
                }
            }
            go = go.take().or(mark_chips(ui, series, caps));
        });
    });
    ui.add_space(18.0);
    if seasons.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            for s in seasons {
                let selected = season.as_deref() == Some(s.id.as_str());
                if widgets::chip(ui, &s.name, selected).clicked() && !selected {
                    *season = Some(s.id.clone());
                    go = Some(Go::Reload(Load::Episodes {
                        series: series.id.clone(),
                        season: s.id.clone(),
                    }));
                }
            }
        });
        ui.add_space(12.0);
    }
    let opens = Opens::of(caps);
    for e in episodes {
        let (open, more) = episode_row(ui, v, e, opens);
        if open && opens == Opens::Playing {
            go = Some(Go::Play(e.clone(), false));
        } else if open || more {
            go = Some(Go::Details(e.clone()));
        }
    }
    if !extras.is_empty() {
        ui.add_space(18.0);
        let title = tr!("jf-extras");
        go = go.or(item_row(ui, v, title, extras, true, Opens::Playing));
    }
    ui.add_space(20.0);
    go
}

/// One episode: still, number and title, facts, the start of its story;
/// returns (it clicked, its details clicked).
fn episode_row(ui: &mut egui::Ui, v: &mut View, e: &CatalogItem, opens: Opens) -> (bool, bool) {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 132.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return (false, false);
    }
    let t = ui
        .ctx()
        .animate_bool_with_time(resp.id, resp.hovered(), 0.12);
    ui.painter().rect_filled(
        rect,
        egui::CornerRadius::same(14),
        theme::SURFACE.gamma_multiply(t),
    );
    let thumb =
        egui::Rect::from_min_size(rect.min + Vec2::new(10.0, 12.0), Vec2::new(192.0, 108.0));
    page::picture(
        ui,
        v.thumbs,
        e.landscape.as_deref().or(e.poster.as_deref()),
        thumb,
        10,
        icons::FILM_STRIP,
    );
    let painter = ui.painter();
    if let Some(p) = e.progress().filter(|p| *p > 0.005) {
        let bar = egui::Rect::from_min_max(
            egui::pos2(thumb.left() + 8.0, thumb.bottom() - 8.0),
            egui::pos2(thumb.right() - 8.0, thumb.bottom() - 4.0),
        );
        painter.rect_filled(
            bar,
            egui::CornerRadius::same(2),
            Color32::from_black_alpha(140),
        );
        let mut done = bar;
        done.set_width(bar.width() * p);
        painter.rect_filled(done, egui::CornerRadius::same(2), theme::ACCENT);
    }
    if t > 0.01 && opens == Opens::Playing {
        painter.circle_filled(
            thumb.center(),
            24.0,
            Color32::from_black_alpha((t * 150.0) as u8),
        );
        widgets::play_mark(
            painter,
            thumb.center(),
            20.0,
            Color32::from_white_alpha((t * 255.0) as u8),
        );
    }
    let left = thumb.right() + 18.0;
    let width = rect.right() - left - 70.0;
    let text = |s: String, font: egui::FontId, color: Color32, rows: usize| {
        let mut job =
            egui::text::LayoutJob::single_section(s, egui::TextFormat::simple(font, color));
        job.wrap = egui::text::TextWrapping {
            max_width: width,
            max_rows: rows,
            break_anywhere: false,
            overflow_character: Some('…'),
        };
        ui.fonts(|f| f.layout_job(job))
    };
    let title = match e.index {
        Some(n) => format!("{n}. {}", e.name),
        None => e.name.clone(),
    };
    let mut facts = Vec::new();
    if let Some(d) = e.runtime {
        facts.push(fmt_time(d));
    }
    if e.position > 1.0
        && let Some(d) = e.runtime
    {
        let left = fmt_time(d - e.position);
        facts.push(tr!("jf-time-left", time = left));
    }
    if let Some(b) = vr_badge(e) {
        facts.push(b);
    }
    let full_title = title.clone();
    let title = text(title, theme::font(Weight::SemiBold, 18.0), theme::TEXT, 1);
    let line = egui::Rect::from_min_size(egui::pos2(left, rect.top() + 14.0), title.size());
    // A title cut short shows whole while it is pointed at.
    let resp = if title.elided && resp.hover_pos().is_some_and(|p| line.contains(p)) {
        resp.tip_over(&full_title, line)
    } else {
        resp
    };
    let facts = text(
        facts.join("  ·  "),
        theme::font(Weight::Regular, 15.0),
        theme::TEXT_2,
        1,
    );
    let story = text(
        e.overview.clone().unwrap_or_default(),
        theme::font(Weight::Regular, 15.0),
        theme::TEXT_3,
        2,
    );
    let painter = ui.painter();
    painter.galley(egui::pos2(left, rect.top() + 14.0), title, theme::TEXT);
    painter.galley(egui::pos2(left, rect.top() + 40.0), facts, theme::TEXT_2);
    painter.galley(egui::pos2(left, rect.top() + 64.0), story, theme::TEXT_3);
    if e.played {
        painter.text(
            egui::pos2(rect.right() - 60.0, rect.center().y),
            Align2::CENTER_CENTER,
            icons::CHECK_CIRCLE,
            theme::icon_fill(26.0),
            theme::ACCENT_HOVER,
        );
    }
    if opens == Opens::Page {
        return (resp.clicked(), false);
    }
    let more = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 24.0, rect.center().y),
        Vec2::splat(36.0),
    );
    let more_resp = ui.interact(more, resp.id.with("more"), Sense::click());
    let m = ui
        .ctx()
        .animate_bool_with_time(more_resp.id, more_resp.hovered(), 0.12);
    let painter = ui.painter();
    painter.circle_filled(
        more.center(),
        18.0,
        Color32::from_white_alpha((m * 20.0) as u8),
    );
    painter.text(
        more.center(),
        Align2::CENTER_CENTER,
        icons::DOTS_THREE,
        theme::icon(24.0),
        theme::TEXT_2.lerp_to_gamma(Color32::WHITE, m.max(t * 0.6)),
    );
    let more_clicked = more_resp.tip(tr!("jf-details")).clicked();
    (resp.clicked() && !more_clicked, more_clicked)
}

/// A film's, episode's or video's page.
fn details(
    ui: &mut egui::Ui,
    v: &mut View,
    source: &str,
    item: &mut CatalogItem,
    extras: &[CatalogItem],
    streams: &Asked<CatalogVersions>,
    caps: CatalogCapabilities,
) -> Option<Go> {
    let mut go = None;
    ui.add_space(4.0);
    let key = item
        .backdrop
        .clone()
        .or_else(|| item.landscape.clone())
        .or_else(|| item.poster.clone());
    page::banner(ui, v.thumbs, key.as_deref(), DETAILS_BANNER, |inner| {
        inner.add_space(14.0);
        if let (Some(series), Some(ep)) = (&item.series_name, item.episode_label()) {
            widgets::section_label(inner, &format!("{series} · {ep}"));
        }
        let room = inner.available_width();
        widgets::title_line(
            inner,
            &item.name,
            theme::font(Weight::Bold, 40.0),
            Color32::WHITE,
            room,
        );
        page::facts(inner, &item_facts(item));
        inner.add_space(16.0);
        inner.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let resume = item.position > 1.0;
            let label = if resume {
                tr!("jf-resume-from", time = fmt_time(item.position))
            } else {
                tr!("player-play").to_string()
            };
            if widgets::button(ui, Some(icons::PLAY), &label, Kind::Primary).clicked() {
                go = Some(Go::Play(item.clone(), false));
            }
            if resume
                && widgets::button(
                    ui,
                    Some(icons::ARROW_COUNTER_CLOCKWISE),
                    tr!("jf-start-over"),
                    Kind::Secondary,
                )
                .clicked()
            {
                go = Some(Go::Play(item.clone(), true));
            }
        });
        if matches!(
            item.kind,
            CatalogKind::Movie
                | CatalogKind::Episode
                | CatalogKind::Video
                | CatalogKind::MusicVideo
        ) {
            inner.add_space(8.0);
            inner.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let button = |ui: &mut egui::Ui, icon, label| {
                    widgets::button(ui, Some(icon), label, Kind::Secondary).clicked()
                };
                if button(ui, icons::SKIP_FORWARD, tr!("jf-play-next")) {
                    go = Some(Go::Queue(item.clone(), true));
                }
                if button(ui, icons::QUEUE, tr!("jf-add-to-queue")) {
                    go = Some(Go::Queue(item.clone(), false));
                }
                if button(ui, icons::PLAYLIST, tr!("jf-add-to-playlist")) {
                    go = Some(Go::AddToPlaylist(item.clone()));
                }
                let parts = super::downloads::Parts {
                    state: v.state,
                    services: v.services,
                    actions: v.actions,
                };
                super::downloads::button(
                    ui,
                    parts,
                    &OpenRequest::of_item(source, item, false),
                    &item.name,
                );
                if item.can_delete && super::delete_file::delete_button(ui, v.state, &item.location)
                {
                    go = Some(Go::Delete(item.clone()));
                }
            });
        }
        inner.add_space(8.0);
        inner.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            go = go.take().or(mark_chips(ui, item, caps));
            if item.kind == CatalogKind::Episode
                && let Some(id) = &item.series_id
                && widgets::chip_icon(ui, Some(icons::MONITOR_PLAY), tr!("jf-series"), false)
                    .clicked()
            {
                go = Some(Go::Open(CatalogItem {
                    id: id.clone(),
                    name: item.series_name.clone().unwrap_or_default(),
                    kind: CatalogKind::Series,
                    ..CatalogItem::default()
                }));
            }
        });
    });
    ui.add_space(20.0);
    ui.set_max_width(1100.0);
    if item.versions.len() > 1 {
        if let Some(version) = version_chips(ui, &item.versions, item.version.as_deref()) {
            item.version = version.clone();
            go = Some(Go::Version(item.location.clone(), version));
        }
        ui.add_space(14.0);
    }
    if let Some(o) = &item.overview {
        page::prose(ui, o);
        ui.add_space(14.0);
    }
    let title = tr!("jf-extras");
    go = go.or(item_row(ui, v, title, extras, true, Opens::Playing));
    go = go.or(streams_of(ui, item, streams));
    let line = |ui: &mut egui::Ui, label: &str, text: String| {
        if text.is_empty() {
            return;
        }
        widgets::section_label(ui, label);
        ui.label(RichText::new(text).color(theme::TEXT_2));
        ui.add_space(10.0);
    };
    line(ui, tr!("filter-genres"), item.genres.join("  ·  "));
    let (cast, crew): (Vec<_>, Vec<_>) = item
        .people
        .iter()
        .partition(|(_, role)| !matches!(role.as_str(), "Director" | "Writer" | "Producer"));
    line(
        ui,
        tr!("jf-cast"),
        cast.iter()
            .take(12)
            .map(|(n, r)| {
                if r.is_empty() || r == "Actor" {
                    n.clone()
                } else {
                    format!("{n} ({r})")
                }
            })
            .collect::<Vec<_>>()
            .join(",  "),
    );
    line(
        ui,
        tr!("jf-crew"),
        crew.iter()
            .map(|(n, r)| format!("{n} ({r})"))
            .collect::<Vec<_>>()
            .join(",  "),
    );
    line(ui, tr!("filter-studios"), item.studios.join("  ·  "));
    if caps.tags && !item.tags.is_empty() {
        widgets::section_label(ui, tr!("filter-tags"));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            for t in &item.tags {
                if widgets::chip(ui, t, false).clicked() {
                    go = Some(Go::Tag(t.clone()));
                }
            }
        });
    }
    ui.add_space(20.0);
    go
}

/// What an add-on has a video in, a row each: a click plays that one.
fn streams_of(
    ui: &mut egui::Ui,
    item: &CatalogItem,
    streams: &Asked<CatalogVersions>,
) -> Option<Go> {
    let ask = || {
        Go::Beside(Load::Versions {
            id: item.id.clone(),
        })
    };
    if matches!(streams, Asked::Never) {
        return None;
    }
    let mut go = None;
    page::section_title(ui, tr!("catalog-streams"), None);
    match streams {
        Asked::Never => {}
        Asked::Wanted | Asked::Waiting => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(tr!("catalog-streams-asking")).color(theme::TEXT_2));
            });
            if matches!(streams, Asked::Wanted) {
                go = Some(ask());
            }
        }
        Asked::Failed(e) => {
            page::status(ui, false, Some(e));
            ui.add_space(6.0);
            let icon = Some(icons::ARROWS_CLOCKWISE);
            if widgets::button(ui, icon, tr!("source-retry"), Kind::Secondary).clicked() {
                go = Some(ask());
            }
        }
        Asked::Got(found) => {
            if let Some(notice) = &found.notice {
                say(ui, notice);
                ui.add_space(6.0);
            } else if found.versions.is_empty() {
                page::prose(ui, tr!("catalog-no-streams"));
            }
            for s in &found.versions {
                if stream_row(ui, s, item.version.as_ref() == Some(&s.id)) {
                    go = Some(Go::Stream(item.clone(), s.id.clone()));
                }
            }
        }
    }
    ui.add_space(16.0);
    go
}

/// One stream: its name, what its add-on says of it, its size, and a mark on
/// the one that played last; whether it was clicked.
fn stream_row(ui: &mut egui::Ui, s: &CatalogVersion, last: bool) -> bool {
    const PAD: f32 = 12.0;
    let width = ui.available_width();
    let text = |ui: &egui::Ui, s: &str, font, color, width, rows| {
        let mut job =
            egui::text::LayoutJob::single_section(s.into(), egui::TextFormat::simple(font, color));
        job.wrap = egui::text::TextWrapping {
            max_width: width,
            max_rows: rows,
            break_anywhere: rows == 1,
            overflow_character: Some('…'),
        };
        ui.fonts(|f| f.layout_job(job))
    };
    let small = theme::font(Weight::Regular, 15.0);
    let facts: Vec<String> = (s.height.map(|h| format!("{h}p")).into_iter())
        .chain(s.size.map(crate::wording::fmt_size))
        .chain(format_badge(s.format))
        .collect();
    let facts = text(
        ui,
        &facts.join("  ·  "),
        small.clone(),
        theme::TEXT_2,
        260.0,
        1,
    );
    let left = 56.0;
    let room = width - left - facts.size().x - 72.0;
    let title = theme::font(Weight::SemiBold, 17.0);
    let title = text(ui, &s.name, title, theme::TEXT, room, 1);
    let note = s.note.as_deref().unwrap_or_default();
    let note = (!note.is_empty()).then(|| text(ui, note, small, theme::TEXT_2, room, 3));
    let height = title.size().y + note.as_ref().map_or(0.0, |n| n.size().y + 3.0) + PAD * 2.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    ui.add_space(4.0);
    if !ui.is_rect_visible(rect) {
        return false;
    }
    let t = ui
        .ctx()
        .animate_bool_with_time(resp.id, resp.hovered(), 0.12);
    let painter = ui.painter();
    let corner = egui::CornerRadius::same(12);
    painter.rect_filled(rect, corner, theme::SURFACE.gamma_multiply(0.55 + 0.45 * t));
    let icon = egui::pos2(rect.left() + left / 2.0, rect.center().y);
    widgets::play_mark(
        painter,
        icon,
        16.0,
        theme::TEXT_2.lerp_to_gamma(Color32::WHITE, t),
    );
    let mut at = egui::pos2(rect.left() + left, rect.top() + PAD);
    let down = title.size().y + 3.0;
    let middle = rect.center().y - facts.size().y / 2.0;
    painter.galley(
        egui::pos2(rect.right() - 60.0 - facts.size().x, middle),
        facts,
        theme::TEXT_2,
    );
    painter.galley(at, title, theme::TEXT);
    if let Some(note) = note {
        at.y += down;
        painter.galley(at, note, theme::TEXT_2);
    }
    if last {
        let check = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 30.0, rect.center().y),
            Vec2::splat(28.0),
        );
        painter.text(
            check.center(),
            Align2::CENTER_CENTER,
            icons::CHECK_CIRCLE,
            theme::icon_fill(24.0),
            theme::ACCENT_HOVER,
        );
        if resp.hover_pos().is_some_and(|p| check.contains(p)) {
            resp.clone().tip_over(tr!("catalog-stream-last"), check);
        }
    }
    resp.clicked()
}

/// The versions the server keeps of a video (4K and 1080p, a director's
/// cut), with `current` the one chosen; the one clicked, to play it from
/// wherever it is opened.
pub(super) fn version_chips(
    ui: &mut egui::Ui,
    versions: &[CatalogVersion],
    current: Option<&str>,
) -> Option<Option<String>> {
    let mut chosen = None;
    widgets::section_label(ui, tr!("jf-version"));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        if widgets::chip(ui, tr!("jf-version-automatic"), current.is_none())
            .tip(tr!("jf-version-automatic-tip"))
            .clicked()
        {
            chosen = Some(None);
        }
        for version in versions {
            let on = current == Some(version.id.as_str());
            let label = match format_badge(version.format) {
                Some(b) => format!("{} · {b}", version.label()),
                None => version.label(),
            };
            if widgets::chip(ui, &label, on).clicked() {
                chosen = Some(Some(version.id.clone()));
            }
        }
    });
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_sources::CatalogPage;

    fn item(id: &str, kind: CatalogKind) -> CatalogItem {
        CatalogItem {
            id: id.into(),
            name: id.into(),
            kind,
            ..CatalogItem::default()
        }
    }

    #[test]
    fn play_all_queues_the_videos_shown_or_fetches_a_grids_first() {
        let films: Vec<CatalogItem> = (0..5)
            .map(|i| item(&format!("f{i}"), CatalogKind::Movie))
            .collect();
        let grid = |items: Vec<CatalogItem>, total: usize| {
            let mut g = Grid::new("Films".into(), CatalogQuery::default());
            g.items = items;
            g.total = total;
            Body::Grid(Box::new(g))
        };
        let ids = |go: Option<Go>| match go {
            Some(Go::PlayAll(items, 0)) => items.into_iter().map(|i| i.id).collect::<Vec<_>>(),
            _ => panic!("not a list to play"),
        };
        // All loaded: those, folders left out.
        let mut mixed = films.clone();
        mixed.insert(1, item("dir", CatalogKind::Folder));
        let body = grid(mixed, 6);
        assert!(shows_videos(&body));
        assert_eq!(ids(play_all_of(&body)), ["f0", "f1", "f2", "f3", "f4"]);
        // More than are loaded: the first PLAY_ALL_LIMIT fetched in order,
        // a shuffle by its own order.
        let mut big = Grid::new("Films".into(), CatalogQuery::default());
        big.items = films.clone();
        big.total = 1000;
        big.order = Some((0..1000).map(|i| format!("s{i}")).collect());
        match play_all_of(&Body::Grid(Box::new(big))) {
            Some(Go::PlayFirst(q, 0)) => {
                assert_eq!(
                    (q.start, q.limit, q.ids.len()),
                    (0, PLAY_ALL_LIMIT, PLAY_ALL_LIMIT)
                );
                assert_eq!(q.ids[0], "s0");
            }
            _ => panic!("not fetched"),
        }
        // A grid of series has nothing to play.
        assert!(!shows_videos(&grid(
            vec![item("show", CatalogKind::Series)],
            1
        )));
    }

    #[test]
    fn a_playlist_plays_on_from_the_video_opened() {
        let playlist = CatalogQuery::children(&item("list", CatalogKind::Playlist));
        assert!(playlist.playlist);
        assert_eq!(playlist.parent.as_deref(), Some("list"));
        let mut g = Grid::new("List".into(), playlist);
        // The same film twice: the one opened is the one that plays.
        g.items = ["e1", "f1", "e2", "f1"]
            .map(|id| item(id, CatalogKind::Movie))
            .to_vec();
        g.total = 4;
        match play_from(&g, 3) {
            Go::PlayAll(items, from) => {
                let ids: Vec<_> = items.iter().map(|i| i.id.as_str()).collect();
                assert_eq!((ids, from), (vec!["e1", "f1", "e2", "f1"], 3));
            }
            _ => panic!("not played from what is loaded"),
        }
        // Not all loaded: fetched from the start, or from the one opened
        // past what Play all takes.
        g.total = 1000;
        match play_from(&g, 2) {
            Go::PlayFirst(q, from) => {
                assert!(q.playlist);
                assert_eq!((q.start, q.limit, from), (0, PLAY_ALL_LIMIT, 2));
            }
            _ => panic!("not fetched"),
        }
        g.items = (0..400)
            .map(|i| item(&i.to_string(), CatalogKind::Movie))
            .collect();
        match play_from(&g, 350) {
            Go::PlayFirst(q, from) => assert_eq!((q.start, from), (350, 0)),
            _ => panic!("not fetched"),
        }
    }

    #[test]
    fn a_page_bringing_nothing_ends_a_listing_its_server_overcounts() {
        let mut j = CatalogView::new(1);
        let query = CatalogQuery::children(&item("list", CatalogKind::Playlist));
        j.pages.push(Page {
            seq: 2,
            request_seq: None,
            loading: true,
            error: None,
            body: Body::Grid(Box::new(Grid::new("List".into(), query))),
        });
        let page = |ids: std::ops::Range<usize>, part| {
            Ok(Loaded::Grid {
                page: CatalogPage {
                    items: ids
                        .map(|i| item(&i.to_string(), CatalogKind::Movie))
                        .collect(),
                    // As Emby counts a playlist's songs among its videos.
                    total: 6,
                    ..CatalogPage::default()
                },
                part,
                order: None,
                by_id: false,
            })
        };
        let total = |j: &CatalogView| match j.pages.last().map(|p| &p.body) {
            Some(Body::Grid(g)) => (g.items.len(), g.total),
            _ => panic!("not a grid"),
        };
        j.loaded(2, page(0..5, Part::page(0)));
        assert_eq!(total(&j), (5, 6));
        j.loaded(2, page(0..0, Part::After));
        assert_eq!(total(&j), (5, 5), "no more to load");
        // A music playlist: nothing at all.
        j.loaded(2, page(0..0, Part::page(0)));
        assert_eq!(total(&j), (0, 0));
    }

    #[test]
    fn answers_reach_the_page_that_asked() {
        let mut j = CatalogView::new(1);
        j.pages.push(Page {
            seq: 2,
            request_seq: None,
            loading: true,
            error: None,
            body: Body::Grid(Box::new(Grid::new(
                "Movies".into(),
                CatalogQuery {
                    parent: Some("lib".into()),
                    ..CatalogQuery::default()
                },
            ))),
        });
        let page = |n: usize| CatalogPage {
            items: (0..n)
                .map(|i| item(&i.to_string(), CatalogKind::Movie))
                .collect(),
            total: 100,
            ..CatalogPage::default()
        };
        let grid = |page: CatalogPage, part| Loaded::Grid {
            page,
            part,
            order: None,
            by_id: false,
        };
        j.loaded(2, Ok(grid(page(60), Part::page(0))));
        j.loaded(2, Ok(grid(page(40), Part::After)));
        // An answer for a page that is gone is dropped.
        j.loaded(9, Ok(grid(page(5), Part::page(0))));
        let Body::Grid(g) = &j.pages[1].body else {
            panic!()
        };
        assert_eq!((g.items.len(), g.total), (100, 100));
        assert!(!j.pages[1].loading);
        // The home page is still waiting.
        assert!(j.pages[0].loading);
        j.loaded(1, Err("offline".into()));
        assert_eq!(j.pages[0].error.as_deref(), Some("offline"));

        // The header's trail names the page.
        assert_eq!(page_name(&j.pages[1]), "Movies");

        // A reload covers everything shown.
        let (seq, load) = j.reload().unwrap();
        assert_eq!(seq, 2);
        let Load::Grid(q) = load else { panic!() };
        assert_eq!((q.start, q.limit), (0, 100));
    }

    #[test]
    fn a_letter_opens_the_listing_there_with_the_rest_around_it() {
        // 200 films, S starting at 130.
        let page = |q: &CatalogQuery| CatalogPage {
            items: (q.start..(q.start + q.limit).min(200))
                .map(|i| item(&i.to_string(), CatalogKind::Movie))
                .collect(),
            total: 200,
            ..CatalogPage::default()
        };
        let start = |letter: char| if letter == 'S' { 130 } else { 200 };
        let src = Server {
            extras: None,
            listing: Some((page, start)),
        };
        let mut j = CatalogView::new(1);
        let query = CatalogQuery {
            limit: PAGE,
            ..CatalogQuery::default()
        };
        j.open(2, Body::Grid(Box::new(Grid::new("Films".into(), query))));
        let load = |j: &mut CatalogView, load: Load| {
            j.loaded(
                2,
                Ok(crate::services::catalog::run(&src, None, &load).unwrap()),
            );
            let Body::Grid(g) = &j.pages[1].body else {
                panic!()
            };
            (g.window.first, g.items.len(), g.items[0].id.clone())
        };
        let query = CatalogQuery {
            limit: PAGE,
            ..CatalogQuery::default()
        };
        let letter = |letter| Load::Letter {
            query: query.clone(),
            letter,
            per_row: 6,
            total: 200,
        };
        assert_eq!(load(&mut j, letter('S')), (126, 60, "126".into()));
        // What was watched meanwhile shows without going back to the top.
        let (_, again) = j.reload().unwrap();
        assert_eq!(load(&mut j, again), (126, 60, "126".into()));
        let part = |start, limit| CatalogQuery {
            start,
            limit,
            ..query.clone()
        };
        let before = Load::GridBefore(part(66, 60));
        assert_eq!(load(&mut j, before), (66, 120, "66".into()));
        let Body::Grid(g) = &j.pages[1].body else {
            panic!()
        };
        assert!(
            g.items
                .iter()
                .map(|i| i.id.parse::<usize>().unwrap())
                .eq(66..186)
        );
        let after = Load::Grid(g.next_page());
        assert_eq!(load(&mut j, after), (66, 134, "66".into()));
        // Play all still starts with the listing's first.
        let Some(Go::PlayFirst(q, 0)) = play_all_of(&j.pages[1].body) else {
            panic!("not fetched")
        };
        assert_eq!(q.start, 0);
        assert_eq!(load(&mut j, Load::GridAt(part(12, 60))).0, 12);
        // No film from Z on: the last one.
        assert_eq!(load(&mut j, letter('Z')), (198, 2, "198".into()));
        assert_eq!(load(&mut j, Load::Grid(part(0, 60))), (0, 60, "0".into()));
    }

    #[test]
    fn a_listing_opened_again_is_as_it_was_closed() {
        let films = item("films", CatalogKind::Library);
        let base = CatalogQuery {
            limit: PAGE,
            ..CatalogQuery::children(&films)
        };
        let mut j = CatalogView::new(1);
        let (_, body) = page_for(films, ServerSort::default());
        j.open(2, body);
        let Body::Grid(g) = &mut j.pages[1].body else {
            panic!()
        };
        g.query.search = "beach".into();
        g.query.genres = vec!["Travel".into()];
        g.query.sort = CatalogSort::Rating;
        g.items = (0..100)
            .map(|i| item(&format!("f{i}"), CatalogKind::Movie))
            .collect();
        g.filters_open = true;
        g.facets = Facets::Asked;

        // An answer still on its way to it finds no page.
        j.close_to(1);
        assert_eq!(j.pages.len(), 1);
        assert!(!j.awaits(2));
        // What is deleted meanwhile is gone from it too.
        j.remove_item(Some("f7"), &[]);

        let other = CatalogQuery::children(&item("shows", CatalogKind::Library));
        assert!(j.open_again(&other).is_none());
        let (seq, load) = j.open_again(&base).unwrap();
        assert_eq!(seq, 2, "the page it was, so where it was scrolled");
        let Load::Grid(q) = load else { panic!() };
        assert_eq!((q.start, q.limit), (0, 99), "all it showed");
        assert_eq!((q.search.as_str(), q.sort), ("beach", CatalogSort::Rating));
        assert_eq!(q.genres, ["Travel"]);
        let Body::Grid(g) = &j.pages[1].body else {
            panic!()
        };
        assert!(!g.filters_open);
        assert!(g.unasked_facets().is_some(), "asked for again");
        assert!(j.open_again(&base).is_none(), "open already");
        // The server's front page is never closed.
        j.close_to(0);
        assert_eq!(j.pages.len(), 1);
    }

    #[test]
    fn pages_under_a_watched_video_catch_up_when_they_show_again() {
        let mut j = CatalogView::new(1);
        let (_, body) = page_for(item("s1", CatalogKind::Series), ServerSort::default());
        j.open(2, body);
        assert!(j.catch_up().is_none());
        assert!(matches!(j.watched(), Some((2, Load::Series { .. }))));
        assert!(j.catch_up().is_none());
        j.close_to(1);
        assert!(matches!(j.catch_up(), Some((1, Load::Home))));
        assert!(j.catch_up().is_none());
    }

    #[test]
    fn a_library_opens_in_the_order_kept_for_it() {
        let kept = ServerSort {
            by: CatalogSort::Added,
            descending: true,
        };
        let open = |kind| {
            let (Load::Grid(q), Body::Grid(g)) = page_for(item("films", kind), kept) else {
                panic!()
            };
            assert_eq!(q, g.query, "asked for as the page shows it");
            *g
        };
        let g = open(CatalogKind::Library);
        assert_eq!((g.query.sort, g.query.descending), (kept.by, true));
        assert_eq!(g.library.as_deref(), Some("films"));
        assert_eq!(g.base.sort, CatalogSort::Name, "the order is no part of it");
        let g = open(CatalogKind::BoxSet);
        assert_eq!((g.library, g.query.sort), (None, CatalogSort::Name));
    }

    #[test]
    fn late_unfiltered_answers_cannot_replace_a_studio_filtered_listing() {
        let mut view = CatalogView::new(1);
        let query = CatalogQuery::default();
        view.pages[0].body = Body::Grid(Box::new(Grid::new("Movies".into(), query.clone())));
        let old = view.begin_request(1, 2, &Load::Grid(query)).unwrap();
        let Body::Grid(grid) = &mut view.pages[0].body else {
            panic!()
        };
        grid.query.studios = vec!["Selected studio".into()];
        let query = grid.restart();
        let current = view
            .begin_request(1, 3, &Load::Grid(query.clone()))
            .unwrap();
        let facets = view.begin_request(1, 4, &Load::Facets(query)).unwrap();
        assert_eq!(facets, 1, "facets retain the page's independent identity");

        view.loaded(old, Err("an obsolete request failed".into()));
        assert!(view.pages[0].loading);
        assert!(view.pages[0].error.is_none());
        view.loaded(
            facets,
            Ok(Loaded::Facets(Ok(CatalogFacets {
                studios: vec!["Selected studio".into()],
                ..Default::default()
            }))),
        );
        assert!(view.pages[0].loading, "facets do not finish the listing");
        let reply = |id: &str| Loaded::Grid {
            page: CatalogPage {
                items: vec![item(id, CatalogKind::Movie)],
                total: 1,
                ..CatalogPage::default()
            },
            part: Part::page(0),
            order: None,
            by_id: false,
        };
        view.loaded(current, Ok(reply("filtered")));
        view.loaded(old, Ok(reply("unfiltered")));
        view.loaded(old, Err("another stale failure".into()));
        let page = &view.pages[0];
        assert_eq!(page.seq, 1);
        assert!(!page.loading);
        assert!(page.error.is_none());
        let Body::Grid(grid) = &page.body else {
            panic!()
        };
        assert_eq!(grid.items[0].id, "filtered");
        assert_eq!(grid.query.studios, ["Selected studio"]);
        assert!(matches!(&grid.facets, Facets::Got(f) if f.studios == ["Selected studio"]));

        view.loaded(current, Err("the current listing failed".into()));
        view.loaded(facets, Ok(Loaded::Facets(Ok(CatalogFacets::default()))));
        assert_eq!(
            view.pages[0].error.as_deref(),
            Some("the current listing failed")
        );
    }

    #[test]
    fn changing_filters_discards_old_shuffle_ids_and_in_flight_pages() {
        let mut view = CatalogView::new(1);
        let mut grid = Grid::new(
            "Movies".into(),
            CatalogQuery {
                sort: CatalogSort::Random,
                ..Default::default()
            },
        );
        grid.items = vec![item("old-first", CatalogKind::Movie)];
        grid.order = Some(vec!["old-first".into(), "old-next".into()]);
        grid.total = 2;
        let next = grid.next_page();
        assert_eq!(next.ids, ["old-next"]);
        view.pages[0].body = Body::Grid(Box::new(grid));
        let old_page = view.begin_request(1, 2, &Load::Grid(next)).unwrap();
        let Body::Grid(grid) = &mut view.pages[0].body else {
            panic!()
        };
        grid.query.studios = vec!["New studio".into()];
        let changed = grid.restart();
        assert!(changed.ids.is_empty());
        assert!(grid.order.is_none());
        let first_filter = view.begin_request(1, 3, &Load::Grid(changed)).unwrap();

        // Refreshing before the filtered response arrives must not reuse
        // IDs from the old shuffle, even though its cards are still visible.
        let (page, reload) = view.reload().unwrap();
        let Load::Grid(query) = &reload else { panic!() };
        assert_eq!(query.studios, ["New studio"]);
        assert!(query.ids.is_empty());
        let refreshed = view.begin_request(page, 4, &reload).unwrap();
        let reply = |id: &str, part: Part| Loaded::Grid {
            page: CatalogPage {
                items: vec![item(id, CatalogKind::Movie)],
                total: 1,
                ..CatalogPage::default()
            },
            part,
            order: (part != Part::After).then(|| vec![id.into()]),
            by_id: true,
        };
        view.loaded(old_page, Ok(reply("old-next", Part::After)));
        view.loaded(first_filter, Ok(reply("earlier-filter", Part::page(0))));
        assert!(view.pages[0].loading);
        view.loaded(refreshed, Ok(reply("new-studio", Part::page(0))));
        view.loaded(old_page, Ok(reply("old-next", Part::After)));
        let Body::Grid(grid) = &view.pages[0].body else {
            panic!()
        };
        assert_eq!(grid.items.len(), 1);
        assert_eq!(grid.items[0].id, "new-studio");
        assert_eq!(grid.order.as_deref().unwrap(), ["new-studio"]);
    }

    #[test]
    fn a_reload_that_supersedes_a_facet_action_does_not_strand_the_drawer() {
        let mut view = CatalogView::new(1);
        let mut grid = Grid::new("Movies".into(), CatalogQuery::default());
        grid.filters_open = true;
        let first_facets = grid.unasked_facets().unwrap();

        // The drawer offers a facets action, but the search debounce
        // expires in the same frame and its reload takes precedence.
        grid.query.search = "film".into();
        let query = grid.restart();
        view.pages[0].body = Body::Grid(Box::new(grid));
        view.begin_request(1, 2, &Load::Grid(query)).unwrap();
        let Body::Grid(grid) = &view.pages[0].body else {
            panic!()
        };
        assert!(grid.unasked_facets().is_some());
        assert!(matches!(grid.facets, Facets::Unasked));

        // On the next frame a dispatched facets request is marked Asked
        // and can finish independently of the pending search response.
        let seq = view
            .begin_request(1, 3, &Load::Facets(first_facets))
            .unwrap();
        let Body::Grid(grid) = &view.pages[0].body else {
            panic!()
        };
        assert!(grid.unasked_facets().is_none());
        assert!(matches!(grid.facets, Facets::Asked));
        view.loaded(seq, Ok(Loaded::Facets(Ok(CatalogFacets::default()))));
        assert!(view.pages[0].loading);
        assert!(
            matches!(&view.pages[0].body, Body::Grid(grid) if matches!(grid.facets, Facets::Got(_)))
        );
    }

    #[test]
    fn a_shuffle_pages_through_its_own_order() {
        let mut j = CatalogView::new(1);
        let mut g = Grid::new("Movies".into(), CatalogQuery::default());
        g.query.sort = CatalogSort::Random;
        j.pages[0].body = Body::Grid(Box::new(g));
        let order: Vec<String> = (0..150).map(|i| format!("id{i}")).collect();
        let items = |ids: &[String]| CatalogPage {
            items: ids.iter().map(|i| item(i, CatalogKind::Movie)).collect(),
            total: 0,
            ..CatalogPage::default()
        };
        j.loaded(
            1,
            Ok(Loaded::Grid {
                page: items(&order[..60]),
                part: Part::page(0),
                order: Some(order.clone()),
                by_id: true,
            }),
        );
        let Body::Grid(g) = &j.pages[0].body else {
            panic!()
        };
        assert_eq!(g.total, 150, "the shuffle's length");
        // The next page is the order's next 60, by id.
        let next = g.next_page();
        assert_eq!((next.start, next.ids.len()), (60, 60));
        assert_eq!(next.ids[0], "id60");
        j.loaded(
            1,
            Ok(Loaded::Grid {
                page: items(&next.ids),
                part: Part::After,
                order: None,
                by_id: true,
            }),
        );
        // A reload (after watching something) keeps the order.
        let Some((_, Load::Grid(q))) = j.reload() else {
            panic!()
        };
        assert_eq!(q.ids.len(), 120);
        assert_eq!(q.ids[..3], order[..3]);
        j.loaded(
            1,
            Ok(Loaded::Grid {
                page: items(&q.ids),
                part: Part::page(0),
                order: None,
                by_id: true,
            }),
        );
        let Body::Grid(g) = &j.pages[0].body else {
            panic!()
        };
        assert_eq!((g.items.len(), g.total), (120, 150));
        assert!(g.order.is_some());
        // The drawer's choices don't end the page's loading.
        j.pages[0].loading = true;
        j.loaded(1, Ok(Loaded::Facets(Ok(CatalogFacets::default()))));
        assert!(j.pages[0].loading);
    }

    #[test]
    fn filters_are_chips_until_taken_off() {
        let mut g = Grid::new("Tagged sea".into(), CatalogQuery::tagged("sea"));
        assert!(g.labels().is_empty(), "the page's own tag is no filter");
        g.query.genres = vec!["Drama".into()];
        g.query.years = (1990..2000).chain([2004]).collect();
        g.query.width = Some(CatalogWidth::AtLeast(3840));
        g.query.video_types = vec![CatalogVideoType::ThreeD];
        g.query.tags.push("night".into());
        assert_eq!(
            g.labels(),
            ["Genre · Drama", "1990s", "4K and up", "3D", "Tag · night"],
            "a decade counts whole"
        );
        g.take_off(1);
        assert_eq!(g.query.years, [2004]);
        g.clear_filters();
        assert!(g.labels().is_empty());
        assert_eq!(g.query.tags, ["sea"]);
        assert_eq!(decades(&[2021, 1999, 2020, 1985]), [2020, 1990, 1980]);
    }

    #[test]
    fn marks_show_everywhere() {
        let mut j = CatalogView::new(1);
        let mut watched = item("e1", CatalogKind::Episode);
        watched.position = 300.0;
        j.loaded(
            1,
            Ok(Loaded::Home(CatalogHome {
                resume: vec![watched.clone()],
                ..CatalogHome::default()
            })),
        );
        j.pages.push(Page {
            seq: 2,
            request_seq: None,
            loading: false,
            error: None,
            body: Body::Item {
                item: Box::new(watched),
                extras: Vec::new(),
                streams: Asked::Never,
            },
        });
        j.mark("e1", Mark::Played, true);
        j.mark("e1", Mark::Favorite, true);
        let Body::Item { item, .. } = &j.pages[1].body else {
            panic!()
        };
        assert!(item.played && item.favorite && item.position == 0.0);
        let Body::Home { home: Some(h), .. } = &j.pages[0].body else {
            panic!()
        };
        assert!(h.resume[0].played);
    }

    #[test]
    fn search_pages_show_rows_by_kind() {
        let mut j = CatalogView::new(1);
        j.pages.push(Page {
            seq: 2,
            request_seq: None,
            loading: true,
            error: None,
            body: Body::Search {
                search: "alien".into(),
                typed: None,
                asked: "alien".into(),
                results: vec![],
                notice: None,
            },
        });
        assert!(!has_content(&j.pages[1].body));
        j.loaded(
            2,
            Ok(Loaded::Search {
                text: "aliens".into(),
                notice: None,
                results: vec![
                    ("Movies", vec![item("m1", CatalogKind::Movie)]),
                    ("Shows", vec![item("s1", CatalogKind::Series)]),
                ],
            }),
        );
        let Body::Search { asked, results, .. } = &j.pages[1].body else {
            panic!()
        };
        assert_eq!(asked, "aliens");
        assert_eq!(results.len(), 2);
        assert_eq!(page_name(&j.pages[1]), "Search \"aliens\"");

        // Marks show in the results; a reload searches again.
        j.mark("s1", Mark::Favorite, true);
        let Body::Search { results, .. } = &j.pages[1].body else {
            panic!()
        };
        assert!(results[1].1[0].favorite);
        let (seq, load) = j.reload().unwrap();
        assert_eq!(seq, 2);
        assert!(matches!(load, Load::Search(t) if t == "aliens"));
    }

    #[test]
    fn requests_resume_from_the_server() {
        let mut m = item("m1", CatalogKind::Movie);
        m.location = "mb:http://jf#item=m1".into();
        assert_eq!(OpenRequest::of_item("jf", &m, false).start_at, None);
        m.position = 120.0;
        assert_eq!(OpenRequest::of_item("jf", &m, false).start_at, Some(120.0));
        assert_eq!(OpenRequest::of_item("jf", &m, true).start_at, Some(0.0));
        let r = OpenRequest::of_item("jf", &m, false);
        assert_eq!(r.source_id.as_deref(), Some("jf"));
        assert_eq!(r.entry.unwrap().location, "mb:http://jf#item=m1");
        assert_eq!(clip("one two three four", 9), "one two…");
        assert_eq!(clip("short", 9), "short");
    }

    #[test]
    fn remove_item_clears_pages_and_pops_item_details() {
        let mut m1 = item("m1", CatalogKind::Movie);
        m1.location = "fp-source://jf/mediabrowser/m1".into();
        m1.poster = Some("https://jf/m1/poster".into());
        let mut m2 = item("m2", CatalogKind::Movie);
        m2.location = "fp-source://jf/mediabrowser/m2".into();

        let mut j = CatalogView::new(1);
        let mut grid = Grid::new("Movies".into(), CatalogQuery::default());
        grid.items = vec![m1.clone(), m2.clone()];
        grid.total = 2;
        grid.order = Some(vec!["m1".into(), "m2".into()]);
        j.pages.push(Page {
            seq: 2,
            request_seq: None,
            loading: false,
            error: None,
            body: Body::Grid(Box::new(grid)),
        });
        j.pages.push(Page {
            seq: 3,
            request_seq: None,
            loading: false,
            error: None,
            body: Body::Item {
                item: Box::new(m1),
                extras: Vec::new(),
                streams: Asked::Never,
            },
        });

        let forgotten = j.remove_item(Some("m1"), &["fp-source://jf/mediabrowser/m1".into()]);
        assert_eq!(
            forgotten,
            vec![
                "https://jf/m1/poster".to_string(),
                "https://jf/m1/poster".to_string()
            ]
        );
        assert_eq!(j.pages.len(), 2, "home + grid kept, details popped");
        let Body::Grid(g) = &j.pages[1].body else {
            panic!()
        };
        assert_eq!(g.items.len(), 1);
        assert_eq!(g.items[0].id, "m2");
        assert_eq!(g.total, 1);
        assert_eq!(g.order.as_deref(), Some(&["m2".into()][..]));
    }

    #[test]
    fn a_video_deleted_by_location_leaves_a_shuffles_order() {
        let mut m1 = item("m1", CatalogKind::Movie);
        m1.location = "fp-source://jf/mediabrowser/m1".into();
        let mut m2 = item("m2", CatalogKind::Movie);
        m2.location = "fp-source://jf/mediabrowser/m2".into();
        let mut j = CatalogView::new(1);
        let mut grid = Grid::new("Movies".into(), CatalogQuery::default());
        grid.items = vec![m1, m2];
        grid.total = 3;
        grid.order = Some(vec!["m1".into(), "m2".into(), "m3".into()]);
        j.pages.push(Page {
            seq: 2,
            request_seq: None,
            loading: false,
            error: None,
            body: Body::Grid(Box::new(grid)),
        });
        // From history: the location alone.
        j.remove_item(None, &["fp-source://jf/mediabrowser/m1".into()]);
        let Body::Grid(g) = &j.pages[1].body else {
            panic!()
        };
        assert_eq!(g.order.as_deref(), Some(&["m2".into(), "m3".into()][..]));
        // The next page starts after what is shown.
        assert_eq!(g.next_page().ids, ["m3"]);
    }

    /// A server whose items are all films named "Film", with `extras`
    /// (failing without).
    type Listing = (fn(&CatalogQuery) -> CatalogPage, fn(char) -> usize);

    struct Server {
        extras: Option<Vec<CatalogItem>>,
        /// A listing's pages, and where its letters start.
        listing: Option<Listing>,
    }

    impl Catalog for Server {
        fn home(&self) -> fp_sources::Result<CatalogHome> {
            Ok(CatalogHome::default())
        }
        fn front(&self, _: bool) -> fp_sources::Result<CatalogHome> {
            Ok(CatalogHome::default())
        }
        fn search(
            &self,
            _: &str,
            _: usize,
        ) -> fp_sources::Result<Vec<(&'static str, Vec<CatalogItem>)>> {
            Ok(Vec::new())
        }
        fn items(&self, q: &CatalogQuery) -> fp_sources::Result<CatalogPage> {
            Ok(self.listing.map(|(page, _)| page(q)).unwrap_or_default())
        }
        fn letter_start(&self, _: &CatalogQuery, letter: char) -> fp_sources::Result<usize> {
            Ok(self.listing.map_or(0, |(_, start)| start(letter)))
        }
        fn shuffled(&self, _: &CatalogQuery) -> fp_sources::Result<Vec<String>> {
            Ok(Vec::new())
        }
        fn facets(&self, _: &CatalogQuery) -> fp_sources::Result<CatalogFacets> {
            Ok(CatalogFacets::default())
        }
        fn item(&self, id: &str) -> fp_sources::Result<CatalogItem> {
            Ok(CatalogItem {
                name: "Film".into(),
                ..item(id, CatalogKind::Movie)
            })
        }
        fn seasons(&self, _: &str) -> fp_sources::Result<Vec<CatalogItem>> {
            Ok(Vec::new())
        }
        fn next_up(&self, _: Option<&str>, _: usize) -> fp_sources::Result<Vec<CatalogItem>> {
            Ok(Vec::new())
        }
        fn episodes(&self, _: &str, _: Option<&str>) -> fp_sources::Result<Vec<CatalogItem>> {
            Ok(Vec::new())
        }
        fn extras(&self, _: &str) -> fp_sources::Result<Vec<CatalogItem>> {
            self.extras
                .clone()
                .ok_or_else(|| fp_sources::Error::NotFound("extras".into()))
        }
        fn set_played(&self, _: &str, _: bool) -> fp_sources::Result<()> {
            Ok(())
        }
        fn set_version(&self, _: &str, _: Option<&str>) {}
    }

    fn extra(id: &str, kind: ExtraKind) -> CatalogItem {
        CatalogItem {
            extra: Some(kind),
            ..item(id, CatalogKind::Video)
        }
    }

    #[test]
    fn a_films_extras_come_with_it_trailers_first_and_named_for_it() {
        let server = Server {
            extras: Some(vec![
                extra("Cut", ExtraKind::DeletedScene),
                extra("Teaser", ExtraKind::Trailer),
                extra("Film - Teaser (Trailer)", ExtraKind::Trailer),
            ]),
            listing: None,
        };
        let mut j = CatalogView::new(1);
        j.open(
            2,
            Body::Item {
                item: Box::new(item("m1", CatalogKind::Movie)),
                extras: Vec::new(),
                streams: Asked::Never,
            },
        );
        j.loaded(
            2,
            Ok(
                crate::services::catalog::run(&server, None, &Load::Item { id: "m1".into() })
                    .unwrap(),
            ),
        );
        let Body::Item { extras, .. } = &j.pages[1].body else {
            panic!()
        };
        let titles: Vec<String> = extras.iter().map(CatalogItem::full_title).collect();
        assert_eq!(
            titles,
            ["Film · Teaser", "Film - Teaser (Trailer)", "Film · Cut"]
        );
        assert_eq!(card_facts(&extras[0]), tr!("jf-extra-trailer"));

        // Only the row is missing when the server can't list them.
        let failing = Server {
            extras: None,
            listing: None,
        };
        let loaded = crate::services::catalog::run(&failing, None, &Load::Item { id: "m1".into() });
        assert!(matches!(loaded, Ok(Loaded::Item(i, e)) if i.name == "Film" && e.is_empty()));
    }

    #[test]
    fn another_season_changes_only_the_seasons_extras() {
        let mut j = CatalogView::new(1);
        j.open(
            2,
            Body::Series {
                series: Box::new(item("Show", CatalogKind::Series)),
                seasons: Vec::new(),
                season: Some("s1".into()),
                episodes: Vec::new(),
                next_up: None,
                extras: vec![
                    extra("Show featurette", ExtraKind::Featurette),
                    extra("Season 1 cut", ExtraKind::DeletedScene),
                ],
                series_extras: 1,
            },
        );
        j.loaded(
            2,
            Ok(Loaded::Episodes {
                episodes: Vec::new(),
                extras: vec![extra("Season 2 cut", ExtraKind::DeletedScene)],
            }),
        );
        let Body::Series { extras, .. } = &j.pages[1].body else {
            panic!()
        };
        let names: Vec<&str> = extras.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Show featurette", "Season 2 cut"]);
        assert_eq!(extras[1].full_title(), "Show · Season 2 cut");
    }
}
