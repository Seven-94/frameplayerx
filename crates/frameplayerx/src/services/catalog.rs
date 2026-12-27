//! What a media server's pages show, asked for and answered.

use fp_sources::{
    Catalog, CatalogFacets, CatalogHome, CatalogItem, CatalogPage, CatalogQuery, CatalogSort,
};

/// Items per page of a grid.
pub const PAGE: usize = 60;
/// Matches shown per section of a search.
const SEARCH_LIMIT: usize = 50;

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
    Facets(Result<CatalogFacets, String>),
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
}

/// Asks the server (blocking: run it on a job thread).
pub fn run(src: &dyn Catalog, load: &Load) -> fp_sources::Result<Loaded> {
    Ok(match load {
        Load::Home => Loaded::Home(src.home()?),
        Load::Front { retry } => Loaded::Home(src.front(*retry)?),
        Load::Search(text) => Loaded::Search {
            text: text.clone(),
            results: src.search(text, SEARCH_LIMIT)?,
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
        Load::Facets(q) => Loaded::Facets(src.facets(q).map_err(|e| crate::errors::source(&e))),
        // Extras are asked for beside the page's own requests, so they
        // don't hold it up.
        Load::Series { id, season } => std::thread::scope(|s| -> fp_sources::Result<Loaded> {
            let series_extras = s.spawn(|| extras_of(src, id));
            let series = Box::new(src.item(id)?);
            let seasons = src.seasons(id)?;
            let next_up = src
                .next_up(Some(id), 1)
                .ok()
                .and_then(|n| n.into_iter().next())
                .map(Box::new);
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
