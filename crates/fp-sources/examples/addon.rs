//! Runs an add-on without the app:
//!
//! ```text
//! cargo run -p fp-sources --features add-ons --example addon -- \
//!     FOLDER ID '{"server": "https://films.example"}' [STEP]...
//! ```
//!
//! FOLDER holds the add-on, and ID is the one in its `addon.json`. It starts
//! in the top folder, or with the lists; a STEP is `check`, `search=TEXT`,
//! `wait=SECONDS`, or the number of the item to open where it is. In a list
//! it can also be `more` or `genre=TEXT`, and on a film's page `play`, for
//! what the app would choose.

use fp_core::source::{Entry, EntryKind, Version};
use fp_sources::addon::{self, AddOnSource};
use fp_sources::{
    AddOnConfig, Catalog, CatalogItem, CatalogKind, CatalogQuery, CatalogVersion, Source, location,
};
use std::time::{Duration, Instant};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

fn list(source: &AddOnSource, folder: Option<&str>) -> Outcome<Vec<Entry>> {
    let started = Instant::now();
    let entries = source.list(folder)?;
    println!(
        "{} items in {} ms",
        entries.len(),
        started.elapsed().as_millis()
    );
    for (i, e) in entries.iter().enumerate() {
        let folder = if e.kind == EntryKind::Directory {
            "/"
        } else {
            ""
        };
        let note = e.description.as_deref().unwrap_or_default();
        println!("{i:4}  {}{folder}  [{note}]", e.name);
    }
    if let Some(notice) = source.notice(folder) {
        println!("notice: {notice}");
    }
    Ok(entries)
}

fn play(source: &AddOnSource, video: &Entry) -> Outcome<()> {
    let started = Instant::now();
    let e = source.details(video)?;
    println!("{}: {} ms", e.name, started.elapsed().as_millis());
    println!("  size {:?}, length {:?}", e.size, e.duration);
    println!("  picture: {}", e.thumbnail_url.is_some());
    for s in &e.subtitles {
        println!("  subtitles {:?} {:?}", s.language, s.name);
    }
    let stream = source.open(&e.location)?;
    let mut start = [0; 16];
    let read = stream.read_at(0, &mut start)?;
    println!(
        "  opened in {} ms, {:?} bytes, starting {:02x?}",
        started.elapsed().as_millis(),
        stream.size(),
        &start[..read]
    );
    Ok(())
}

fn step(source: &AddOnSource, items: &mut Vec<Entry>, step: &str) -> Outcome<()> {
    if let Some(text) = step.strip_prefix("search=") {
        let found = source.search_location(text).ok_or("it has no search")?;
        *items = list(source, Some(&found))?;
    } else {
        let item = items.get(step.parse::<usize>()?).ok_or("no such item")?;
        let item = item.clone();
        let key = location::decode(&item.location).map(|l| l.key);
        println!("{}: {}", item.name, key.unwrap_or_default());
        match item.kind {
            EntryKind::Directory => *items = list(source, Some(&item.location))?,
            _ => play(source, &item)?,
        }
    }
    Ok(())
}

/// Where a walk through an add-on browsed as a media server is.
struct Walk<'a> {
    source: &'a AddOnSource,
    catalog: &'a dyn Catalog,
    items: Vec<CatalogItem>,
    /// Of the list open.
    query: CatalogQuery,
    /// The film or episode open, and what it can be played from.
    film: Option<(CatalogItem, Vec<CatalogVersion>)>,
}

/// As much of `text` as fits a line.
fn start_of(text: Option<&str>) -> String {
    let text = text.unwrap_or_default().replace('\n', " / ");
    text.chars().take(140).collect()
}

fn describe(item: &CatalogItem) {
    let known = [
        item.year.map(|y| y.to_string()),
        item.runtime.map(|s| format!("{s} s")),
        item.community_rating.map(|r| format!("rated {r}")),
        (!item.genres.is_empty()).then(|| item.genres.join(", ")),
        (!item.people.is_empty()).then(|| format!("{} people", item.people.len())),
        item.poster.is_some().then(|| "poster".into()),
        item.landscape.is_some().then(|| "picture".into()),
        item.backdrop.is_some().then(|| "backdrop".into()),
    ];
    let known: Vec<String> = known.into_iter().flatten().collect();
    println!("{} ({:?}): {}", item.name, item.kind, known.join(" · "));
    if item.overview.is_some() {
        println!("  {}", start_of(item.overview.as_deref()));
    }
}

impl Walk<'_> {
    fn show(&mut self, items: Vec<CatalogItem>, notice: Option<&str>) {
        for (i, item) in items.iter().enumerate() {
            let number = item.episode_label().unwrap_or_default();
            let year = item.year.map(|y| y.to_string()).unwrap_or_default();
            println!("{i:4}  {number} {} {year} [{:?}]", item.name, item.kind);
        }
        if let Some(notice) = notice {
            println!("notice: {notice}");
        }
        self.items = items;
    }

    fn lists(&mut self) -> Outcome<()> {
        let home = self.catalog.home()?;
        self.show(home.lists, home.notice.as_deref());
        Ok(())
    }

    fn page(&mut self) -> Outcome<()> {
        let page = self.catalog.items(&self.query)?;
        println!(
            "{} of {} (more: {})",
            page.items.len(),
            page.total,
            page.more
        );
        self.show(page.items, None);
        Ok(())
    }

    fn open(&mut self, item: &CatalogItem) -> Outcome<()> {
        self.film = None;
        match item.kind {
            CatalogKind::Library => {
                self.query = CatalogQuery {
                    limit: 60,
                    ..CatalogQuery::children(item)
                };
                println!("{:?}", self.catalog.controls(&self.query));
                self.page()
            }
            CatalogKind::Series => {
                describe(&self.catalog.item(&item.id)?);
                let seasons = self.catalog.seasons(&item.id)?;
                let seasons = seasons.iter().map(|s| (s.index, s.child_count));
                println!(
                    "seasons and their episodes: {:?}",
                    seasons.collect::<Vec<_>>()
                );
                let episodes = self.catalog.episodes(&item.id, None)?;
                self.show(episodes, None);
                Ok(())
            }
            _ => {
                match self.catalog.item(&item.id) {
                    Ok(film) => describe(&film),
                    Err(e) => println!("{e}"),
                }
                let found = self.catalog.versions(&item.id)?;
                for (i, v) in found.versions.iter().enumerate() {
                    let note = start_of(v.note.as_deref());
                    println!("{i:4}  {} {:?} [{note}]", v.name, v.size);
                }
                if let Some(notice) = &found.notice {
                    println!("notice: {notice}");
                }
                self.film = Some((item.clone(), found.versions));
                Ok(())
            }
        }
    }

    fn step(&mut self, step: &str) -> Outcome<()> {
        let started = Instant::now();
        if let Some(text) = step.strip_prefix("search=") {
            let found = self.catalog.search(text, 50)?;
            let found = found.into_iter().flat_map(|(_, items)| items).collect();
            self.show(found, self.catalog.search_notice(text).as_deref());
        } else if let Some(genre) = step.strip_prefix("genre=") {
            self.query.genres = vec![genre.into()];
            self.query.start = 0;
            self.page()?;
        } else if step == "more" {
            self.query.start += self.items.len();
            self.page()?;
        } else if let Some((film, versions)) = &self.film {
            let mut entry = film.to_entry();
            if step != "play" {
                let version = versions.get(step.parse::<usize>()?).ok_or("no such one")?;
                println!("{}", version.name);
                entry.version = Some(Version::This(version.id.clone()));
            }
            play(self.source, &entry)?;
        } else {
            let item = self.items.get(step.parse::<usize>()?);
            let item = item.ok_or("no such item")?.clone();
            println!("{}: {}", item.name, item.id);
            self.open(&item)?;
        }
        println!("{} ms", started.elapsed().as_millis());
        Ok(())
    }
}

fn main() -> Outcome<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder, id, settings, steps @ ..] = args.as_slice() else {
        return Err("usage: addon FOLDER ID SETTINGS [STEP]...".into());
    };
    let config = AddOnConfig {
        id: "example".into(),
        name: id.clone(),
        add_on: id.clone(),
        settings: serde_json::from_str(settings)?,
        play_first: None,
        parallel_downloads: true,
    };
    addon::set_language(&std::env::var("ADD_ON_LANGUAGE").unwrap_or_else(|_| "en".into()));
    let source = AddOnSource::with_folder(&config, folder.as_ref());
    let mut items = Vec::new();
    let mut walk = source.as_catalog().map(|catalog| Walk {
        source: &source,
        catalog,
        items: Vec::new(),
        query: CatalogQuery::default(),
        film: None,
    });
    let begun = match &mut walk {
        Some(walk) => walk.lists(),
        None => list(&source, None).map(|top| items = top),
    };
    if let Err(e) = begun {
        println!("{e}");
    }
    for said in steps {
        println!("\n> {said}");
        let done = if said == "check" {
            source
                .check()
                .map(|()| println!("it can work"))
                .map_err(Into::into)
        } else if let Some(seconds) = said.strip_prefix("wait=") {
            std::thread::sleep(Duration::from_secs_f64(seconds.parse()?));
            Ok(())
        } else if let Some(walk) = &mut walk {
            walk.step(said)
        } else {
            step(&source, &mut items, said)
        };
        if let Err(e) = done {
            println!("{e}");
        }
    }
    Ok(())
}
