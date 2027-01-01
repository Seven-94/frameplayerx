//! What a media server's pages show, asked for and answered, and what the
//! watch history adds for a source that keeps none itself.

use fp_library::{Library, MediaRecord};
use fp_sources::{
    Catalog, CatalogFacets, CatalogHome, CatalogItem, CatalogKind, CatalogPage, CatalogQuery,
    CatalogSort, CatalogVersions,
};
use std::collections::{HashMap, HashSet};

/// Items per page of a grid.
pub const PAGE: usize = 60;
/// Matches shown per section of a search.
const SEARCH_LIMIT: usize = 50;
/// Items in the row of a list, and in the one to go on watching from.
const ROW: usize = 10;
const RESUMED: usize = 20;

/// What to ask a server for.
#[derive(Clone, Debug)]
pub enum Load {
    Home,
    /// The server's rows on the app's Home, `retry` when the viewer pressed
    /// Retry.
    Front {
        retry: bool,
    },
    /// The titles matching the text.
    Search(String),
    /// A page of a listing; past the first it adds to what is shown. A
    /// shuffle's first asks for its order too.
    Grid(CatalogQuery),
    /// Part of a listing, in place of what is shown.
    GridAt(CatalogQuery),
    /// Items of a listing before those shown.
    GridBefore(CatalogQuery),
    /// The page of a listing where a letter starts, from the first item of
    /// a row of `per_row` on. `total`: how many items the listing has.
    Letter {
        query: CatalogQuery,
        letter: char,
        per_row: usize,
        total: usize,
    },
    /// What a listing's library can be filtered by.
    Facets(CatalogQuery),
    /// A series with its seasons and one season's episodes (`season`, else
    /// the one to watch next).
    Series {
        id: String,
        season: Option<String>,
    },
    Episodes {
        series: String,
        season: String,
    },
    Item {
        id: String,
    },
    /// The first items of an add-on's list, for its row.
    Row {
        list: String,
    },
    /// What a video can be played from.
    Versions {
        id: String,
    },
}

impl Load {
    /// Asked for beside what the page itself is waiting for.
    pub fn beside(&self) -> bool {
        matches!(
            self,
            Load::Facets(_) | Load::Row { .. } | Load::Versions { .. }
        )
    }
}

/// Where a page of a listing goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// In place of the items shown, as the listing's from `first` on;
    /// scrolled to item `go_to`.
    From {
        first: usize,
        go_to: Option<usize>,
    },
    /// Before the items shown, as the listing's from this one on.
    Before(usize),
    After,
}

impl Part {
    /// The listing's first page, or one after those shown.
    pub fn page(start: usize) -> Part {
        if start > 0 {
            Part::After
        } else {
            Part::From {
                first: 0,
                go_to: None,
            }
        }
    }
}

/// A server's answer to a [`Load`].
pub enum Loaded {
    Home(CatalogHome),
    Search {
        text: String,
        results: Vec<(&'static str, Vec<CatalogItem>)>,
        notice: Option<String>,
    },
    Grid {
        page: CatalogPage,
        part: Part,
        /// A new shuffle's order.
        order: Option<Vec<String>>,
        /// Items asked for by id (a shuffle's): the order stays.
        by_id: bool,
    },
    /// Failing quietly: the drawer says so, the page goes on.
    Facets(fp_sources::Result<CatalogFacets>),
    Series {
        series: Box<CatalogItem>,
        seasons: Vec<CatalogItem>,
        season: Option<String>,
        episodes: Vec<CatalogItem>,
        next_up: Option<Box<CatalogItem>>,
        extras: Vec<CatalogItem>,
        series_extras: usize,
    },
    /// A season's episodes and extras.
    Episodes {
        episodes: Vec<CatalogItem>,
        extras: Vec<CatalogItem>,
    },
    Item(Box<CatalogItem>, Vec<CatalogItem>),
    /// Failing quietly as well, each in its own place on the page.
    Row {
        list: String,
        page: fp_sources::Result<CatalogPage>,
    },
    Versions(fp_sources::Result<CatalogVersions>),
}

impl Loaded {
    /// The answer to a [`Load`] that was [`beside`](Load::beside) others.
    pub fn beside(&self) -> bool {
        matches!(
            self,
            Loaded::Facets(_) | Loaded::Row { .. } | Loaded::Versions(_)
        )
    }
}

/// What this device's own history knows of a source's videos, for a source
/// that keeps none ([`fp_sources::CatalogCapabilities::history`]).
pub struct History {
    /// The last played first.
    watched: Vec<MediaRecord>,
    by_location: HashMap<String, usize>,
    /// The viewer keeps a watch history. Marks set by hand show without one.
    kept: bool,
}

impl History {
    /// `None` for a source that keeps its own.
    pub fn of(library: &Library, source: &str, src: &dyn Catalog, kept: bool) -> Option<History> {
        if src.capabilities().history {
            return None;
        }
        let watched = library.watched_of(source).unwrap_or_else(|e| {
            log::warn!("what was watched of {source}: {e}");
            Vec::new()
        });
        let by_location = watched.iter().enumerate();
        Some(History {
            by_location: by_location.map(|(i, r)| (r.location.clone(), i)).collect(),
            watched,
            kept,
        })
    }

    pub fn mark(&self, item: &mut CatalogItem) {
        let Some(r) = self.by_location.get(&item.location) else {
            return;
        };
        let r = &self.watched[*r];
        item.played = r.play_count > 0;
        item.runtime = r.duration.or(item.runtime);
        if self.kept {
            item.position = if r.partly_watched() {
                r.resume_position
            } else {
                0.0
            };
            item.last_played = r.last_played;
            item.version.clone_from(&r.version);
        }
    }

    /// The videos to go on watching, one of each series.
    fn resume(&self, src: &dyn Catalog) -> Vec<CatalogItem> {
        let mut series = HashSet::new();
        self.watched
            .iter()
            .filter(|r| self.kept && r.last_played.is_some() && (r.partly_watched() || r.live))
            .filter_map(|r| {
                let mut item = CatalogItem {
                    id: src.id_of(&r.location)?,
                    name: r.title.clone(),
                    kind: CatalogKind::Movie,
                    location: r.location.clone(),
                    landscape: r.picture(),
                    format: Some(r.effective_format().format),
                    ..CatalogItem::default()
                };
                if let Some(of) = src.series_of(&r.location) {
                    if !series.insert(of.clone()) {
                        return None;
                    }
                    item.kind = CatalogKind::Episode;
                    item.series_id = Some(of);
                    if let Some((show, (season, episode))) = super::downloads::episode(r) {
                        item.series_name = Some(show);
                        (item.parent_index, item.index) = (season, Some(episode));
                        item.name = String::new();
                        let numbers = item.full_title();
                        let name = r.title.strip_prefix(&numbers).unwrap_or(&r.title);
                        item.name = name.trim_start_matches(" · ").to_string();
                    }
                }
                self.mark(&mut item);
                Some(item)
            })
            .take(RESUMED)
            .collect()
    }

    /// The one of `episodes`, all a series has, to watch next: the one left
    /// off in, else the first not watched after the one played last.
    fn next_up(&self, episodes: &[CatalogItem]) -> Option<CatalogItem> {
        let last = episodes
            .iter()
            .enumerate()
            .filter_map(|(i, e)| Some((e.last_played?, i)))
            .max();
        let from = match last {
            Some((_, i)) if episodes[i].played && episodes[i].position <= 0.0 => i + 1,
            Some((_, i)) => return Some(episodes[i].clone()),
            None => 0,
        };
        episodes[from..].iter().find(|e| !e.played).cloned()
    }
}

/// Marks video `id` of `source`, or each episode of a series, as watched or
/// not in this device's history.
pub fn set_watched(
    library: &Library,
    source: &str,
    src: &dyn Catalog,
    id: &str,
    watched: bool,
) -> Result<(), String> {
    let videos = src.item(id).and_then(|item| match item.kind {
        CatalogKind::Series => src.episodes(id, None),
        _ => Ok(vec![item]),
    });
    let videos = videos.map_err(|e| crate::errors::source(&e))?;
    let known = |v: &CatalogItem| Ok(library.get_by_location(&v.location)?.map(|r| r.id));
    let mark = || {
        let ids = if watched {
            let entries: Vec<_> = videos.iter().map(CatalogItem::to_entry).collect();
            let rows = library.upsert_entries(source, &entries)?;
            rows.iter().map(|r| r.id).collect()
        } else {
            let ids: fp_library::Result<Vec<_>> = videos.iter().map(known).collect();
            ids?.into_iter().flatten().collect::<Vec<_>>()
        };
        library.set_watched(&ids, watched)
    };
    mark().map_err(|e| e.to_string())
}

/// Asks the server (blocking: run it on a job thread), and says of its videos
/// what `history` knows.
pub fn run(
    src: &dyn Catalog,
    history: Option<&History>,
    load: &Load,
) -> fp_sources::Result<Loaded> {
    let mut loaded = ask(src, history, load)?;
    let Some(history) = history else {
        return Ok(loaded);
    };
    let mark_all = |items: &mut Vec<CatalogItem>| {
        for item in items {
            history.mark(item);
        }
    };
    match &mut loaded {
        Loaded::Home(h) => h.resume = history.resume(src),
        Loaded::Search { results, .. } => {
            results.iter_mut().for_each(|(_, items)| mark_all(items));
        }
        Loaded::Grid { page, .. } | Loaded::Row { page: Ok(page), .. } => mark_all(&mut page.items),
        Loaded::Episodes { episodes, .. } | Loaded::Series { episodes, .. } => mark_all(episodes),
        Loaded::Item(item, _) => history.mark(item),
        Loaded::Facets(_) | Loaded::Versions(_) | Loaded::Row { .. } => {}
    }
    Ok(loaded)
}

fn ask(src: &dyn Catalog, history: Option<&History>, load: &Load) -> fp_sources::Result<Loaded> {
    Ok(match load {
        Load::Home => Loaded::Home(src.home()?),
        Load::Front { retry } => Loaded::Home(src.front(*retry)?),
        Load::Search(text) => Loaded::Search {
            text: text.clone(),
            results: src.search(text, SEARCH_LIMIT)?,
            notice: src.search_notice(text),
        },
        // A page of a shuffle: those items, wherever the listing starts.
        Load::Grid(q) if !q.ids.is_empty() => Loaded::Grid {
            page: src.items(&CatalogQuery {
                start: 0,
                limit: q.ids.len(),
                ..q.clone()
            })?,
            part: Part::page(q.start),
            order: None,
            by_id: true,
        },
        // Server shuffles differ page to page: its order is asked for once.
        Load::Grid(q) if q.sort == CatalogSort::Random => {
            let order = src.shuffled(q)?;
            let first: Vec<String> = order.iter().take(q.limit).cloned().collect();
            let items = if first.is_empty() {
                Vec::new()
            } else {
                src.items(&CatalogQuery {
                    start: 0,
                    limit: first.len(),
                    ids: first,
                    ..q.clone()
                })?
                .items
            };
            Loaded::Grid {
                page: CatalogPage {
                    total: order.len(),
                    items,
                    more: false,
                },
                part: Part::page(0),
                order: Some(order),
                by_id: true,
            }
        }
        Load::Grid(q) => Loaded::Grid {
            page: src.items(q)?,
            part: Part::page(q.start),
            order: None,
            by_id: false,
        },
        Load::GridAt(q) => Loaded::Grid {
            page: src.items(q)?,
            part: Part::From {
                first: q.start,
                go_to: None,
            },
            order: None,
            by_id: false,
        },
        Load::GridBefore(q) => Loaded::Grid {
            page: src.items(q)?,
            part: Part::Before(q.start),
            order: None,
            by_id: false,
        },
        Load::Letter {
            query,
            letter,
            per_row,
            total,
        } => {
            // Past the last item, the last one.
            let at = src
                .letter_start(query, *letter)?
                .min(total.saturating_sub(1));
            let first = at - at % per_row;
            Loaded::Grid {
                page: src.items(&CatalogQuery {
                    start: first,
                    limit: PAGE,
                    ..query.clone()
                })?,
                part: Part::From {
                    first,
                    go_to: Some(at),
                },
                order: None,
                by_id: false,
            }
        }
        Load::Facets(q) => Loaded::Facets(src.facets(q)),
        // Extras are asked for beside the page's own requests, so they
        // don't hold it up.
        Load::Series { id, season } => std::thread::scope(|s| -> fp_sources::Result<Loaded> {
            let series_extras = s.spawn(|| extras_of(src, id));
            let mut series = Box::new(src.item(id)?);
            let seasons = src.seasons(id)?;
            let next_up = match history {
                None => src
                    .next_up(Some(id), 1)
                    .ok()
                    .and_then(|n| n.into_iter().next()),
                Some(history) => {
                    let mut all = src.episodes(id, None)?;
                    all.iter_mut().for_each(|e| history.mark(e));
                    series.played = !all.is_empty() && all.iter().all(|e| e.played);
                    history.next_up(&all)
                }
            };
            let next_up = next_up.map(Box::new);
            let season = season
                .clone()
                .or_else(|| next_up.as_ref().and_then(|e| e.season_id.clone()))
                .or_else(|| seasons.first().map(|s| s.id.clone()));
            let season_extras = season
                .clone()
                .map(|season| s.spawn(move || extras_of(src, &season)));
            let episodes = src.episodes(id, season.as_deref())?;
            let mut extras = series_extras.join().unwrap_or_default();
            let series_extras = extras.len();
            if let Some(h) = season_extras {
                extras.extend(h.join().unwrap_or_default());
            }
            Ok(Loaded::Series {
                series,
                seasons,
                season,
                episodes,
                next_up,
                extras,
                series_extras,
            })
        })?,
        Load::Episodes { series, season } => {
            std::thread::scope(|s| -> fp_sources::Result<Loaded> {
                let extras = s.spawn(|| extras_of(src, season));
                let episodes = src.episodes(series, Some(season))?;
                Ok(Loaded::Episodes {
                    episodes,
                    extras: extras.join().unwrap_or_default(),
                })
            })?
        }
        Load::Item { id } => std::thread::scope(|s| -> fp_sources::Result<Loaded> {
            let extras = s.spawn(|| extras_of(src, id));
            let item = Box::new(src.item(id)?);
            Ok(Loaded::Item(item, extras.join().unwrap_or_default()))
        })?,
        Load::Row { list } => Loaded::Row {
            list: list.clone(),
            page: src.items(&CatalogQuery {
                parent: Some(list.clone()),
                limit: ROW,
                ..CatalogQuery::default()
            }),
        },
        Load::Versions { id } => Loaded::Versions(src.versions(id)),
    })
}

/// What a page says when `load` failed. Home opens with its server's, so one
/// that is asleep gets plain words there.
pub fn failure(load: &Load, e: &fp_sources::Error) -> String {
    use fp_sources::Error::{Http, Io};
    if matches!((load, e), (Load::Front { .. }, Http { .. } | Io(_))) {
        log::info!("the server on Home: {e}");
        return tr!("home-server-unreachable").to_string();
    }
    crate::errors::source(e)
}

/// `id`'s extras, trailers first and then by kind; none when the server
/// can't say, as they are only a row of the page.
fn extras_of(src: &dyn Catalog, id: &str) -> Vec<CatalogItem> {
    let mut extras = src.extras(id).unwrap_or_else(|e| {
        log::debug!("extras of {id}: {e}");
        Vec::new()
    });
    extras.sort_by_key(|e| e.extra);
    extras
}

#[cfg(all(test, feature = "add-ons"))]
pub(crate) mod tests {
    use super::*;
    use fp_library::MediaId;
    use fp_sources::addon::AddOnSource;
    use fp_sources::{AddOnConfig, Source};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const SCRIPT: &str = r#"
        const episodes = [[1, 1], [1, 2], [2, 1]].map(([season, episode]) =>
          ({ id: `e${season}${episode}`, season, episode, title: `Part ${season}${episode}` }));
        const lists = () => [{ id: "all", title: "Everything" }];
        const items = () => [{ id: "f", kind: "film", title: "Film" }, { id: "s", kind: "series", title: "Show" }];
        const item = (id) => id === "s" ? { ...items()[1], episodes } : { ...items()[0], id };
    "#;

    pub struct Folder(std::path::PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A source of an add-on with a film and a series, and an empty library.
    pub fn films() -> (Folder, AddOnSource, Library) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("fpx-films-{}-{n}", std::process::id());
        let folder = Folder(std::env::temp_dir().join(name));
        let own = folder.0.join("films");
        std::fs::create_dir_all(&own).unwrap();
        let manifest = r#"{"format": 1, "id": "films", "name": "Films", "kind": "media"}"#;
        std::fs::write(own.join("addon.json"), manifest).unwrap();
        std::fs::write(own.join("source.js"), SCRIPT).unwrap();
        let config = AddOnConfig {
            id: "a1".into(),
            name: "Films".into(),
            add_on: "films".into(),
            settings: Default::default(),
            play_first: None,
            parallel_downloads: false,
        };
        let source = AddOnSource::with_folder(&config, &folder.0);
        (folder, source, Library::open_in_memory().unwrap())
    }

    /// Item `id` of [`films`]: `f`, `s` or an episode of it.
    pub fn item(source: &AddOnSource, id: &str) -> CatalogItem {
        let key = match id.starts_with('e') {
            true => format!(r#"{{"episode":["s","{id}"]}}"#),
            false => format!(r#"{{"item":"{id}"}}"#),
        };
        source.as_catalog().unwrap().item(&key).unwrap()
    }

    /// Watches it up to `at` of its 100 seconds.
    pub fn watch(library: &Library, item: &CatalogItem, at: f64) -> MediaId {
        let mut entry = item.to_entry();
        entry.duration = Some(100.0);
        let id = library.upsert_entry("a1", &entry).unwrap().id;
        let session = library.start_playback(id).unwrap();
        library.update_playback(session, at, false).unwrap();
        id
    }

    #[test]
    fn the_history_says_what_was_watched_of_a_source_without_its_own() {
        let (_folder, source, library) = films();
        let src = source.as_catalog().unwrap();
        let load = |load: Load, kept| {
            let history = History::of(&library, "a1", src, kept);
            run(src, history.as_ref(), &load).unwrap()
        };
        let resume = |kept| match load(Load::Home, kept) {
            Loaded::Home(h) => h.resume,
            _ => panic!(),
        };
        let [film, show] = ["f", "s"].map(|id| item(&source, id));
        let series = || match load(
            Load::Series {
                id: show.id.clone(),
                season: None,
            },
            true,
        ) {
            Loaded::Series {
                series,
                season,
                episodes,
                next_up,
                ..
            } => {
                let marks: Vec<_> = episodes.iter().map(|e| (e.played, e.position)).collect();
                let next = next_up.map(|n| n.name).unwrap_or_default();
                (series.played, season.unwrap_or_default(), marks, next)
            }
            _ => panic!(),
        };
        let season = |n: u32| format!(r#"{{"season":["s",{n}]}}"#);
        let new = (false, 0.0);
        assert_eq!(
            series(),
            (false, season(1), vec![new, new], "Part 11".into())
        );

        let film_id = watch(&library, &film, 30.0);
        library.set_version(film_id, "4K").unwrap();
        watch(&library, &item(&source, "e11"), 50.0);
        watch(&library, &item(&source, "e12"), 20.0);
        let rows = resume(true);
        let names: Vec<_> = rows.iter().map(CatalogItem::full_title).collect();
        assert_eq!(names, ["Show S1:E2 · Part 12", "Film"], "one of the series");
        assert_eq!((rows[1].position, rows[1].runtime), (30.0, Some(100.0)));
        assert_eq!(rows[1].version.as_deref(), Some("4K"));
        assert_eq!(rows[0].series_id.as_ref(), Some(&show.id));
        assert!(resume(false).is_empty());
        let (_, _, marks, next) = series();
        assert_eq!(
            (marks, next),
            (vec![(false, 50.0), (false, 20.0)], "Part 12".into())
        );

        // On to the next season, its episodes on show.
        watch(&library, &item(&source, "e12"), 95.0);
        assert_eq!(series(), (false, season(2), vec![new], "Part 21".into()));

        let row = Load::Row {
            list: r#"{"list":"all"}"#.into(),
        };
        for kept in [true, false] {
            let Loaded::Row { page: Ok(page), .. } = load(row.clone(), kept) else {
                panic!()
            };
            let film = &page.items[0];
            assert_eq!(film.position, if kept { 30.0 } else { 0.0 });
        }
    }

    #[test]
    fn a_series_marked_as_watched_is_in_all_its_episodes() {
        let (_folder, source, library) = films();
        let src = source.as_catalog().unwrap();
        let show = item(&source, "s");
        let film = item(&source, "f");
        let marks = |kept| {
            let history = History::of(&library, "a1", src, kept).unwrap();
            ["e11", "e12", "e21", "f"].map(|id| {
                let mut i = item(&source, id);
                history.mark(&mut i);
                i.played
            })
        };
        // Nothing to take off of what was never seen.
        set_watched(&library, "a1", src, &film.id, false).unwrap();
        assert!(library.get_by_location(&film.location).unwrap().is_none());
        set_watched(&library, "a1", src, &show.id, true).unwrap();
        assert_eq!(marks(true), [true, true, true, false]);
        assert_eq!(marks(false), [true, true, true, false]);
        set_watched(&library, "a1", src, &item(&source, "e12").id, false).unwrap();
        set_watched(&library, "a1", src, &film.id, true).unwrap();
        assert_eq!(marks(true), [true, false, true, true]);
        assert!(library.history(10).unwrap().is_empty());
    }
}
