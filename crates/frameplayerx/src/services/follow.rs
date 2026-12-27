//! Videos whose file was renamed, moved or replaced by another copy: what
//! each is known by wherever its file goes ([`Library::known_by`]), and which
//! earlier video one that opens used to be. The same file is known by its
//! size and content, another copy of a film or an episode by its server's
//! ids. The library's own files are followed by its scan instead.

use crate::playback::OpenRequest;
use crate::services::Opener;
use fp_core::fingerprint::{key_size, movie_hash};
use fp_core::source::{ByteSource, Entry, EntryKind};
use fp_core::volume;
use fp_library::{Earlier, Library, MediaId, MediaRecord};
use fp_sources::catalog::{CatalogKind, CatalogQuery};
use fp_sources::{Error, SourceKind};
use std::cell::OnceCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// How long reading a file's two ends may take.
const READ_TIME: Duration = Duration::from_secs(10);

/// How long opening a video waits to hear that an earlier one is gone.
const GONE_WAIT: Duration = Duration::from_secs(3);

/// The most videos of the same name looked at for one that is gone.
const NAMESAKES: usize = 5;

/// How far apart, as a fraction, two copies of a film can be in length: a
/// server can take a home video for a film of a similar name.
const LENGTH_APART: f64 = 0.1;

/// What the video at `location` is known by wherever its file goes. Asks its
/// source, so not on the frame loop.
pub fn known_by(
    opener: &Opener,
    source_id: &str,
    location: &str,
    stop: &AtomicBool,
) -> fp_sources::Result<Vec<String>> {
    let mut known_by = match opener.source(source_id) {
        Some(source) if source.as_catalog().is_some() => source.details(&video(location))?.ids,
        _ => Vec::new(),
    };
    match file_key(opener, source_id, location, stop) {
        Ok(key) => known_by.extend(key),
        // The server's ids still find other copies; opening it reads the
        // file again.
        Err(e) if !known_by.is_empty() && !stop.load(Ordering::Relaxed) => {
            log::debug!("the file of {location}: {e}");
        }
        Err(e) => return Err(e),
    }
    Ok(known_by)
}

/// Stores what video `id` is known by once it has opened as `entry`, unless
/// that is known already. Without an entry it keeps its server's ids.
pub fn note(opener: &Opener, library: &Library, id: MediaId, entry: Option<&Entry>) {
    let Ok(Some(record)) = library.get(id) else {
        return;
    };
    let size = entry.and_then(|e| e.size).or(record.size);
    let known = library.known_by(id).ok().flatten().unwrap_or_default();
    let (keys, known_ids): (Vec<&String>, Vec<&String>) =
        known.iter().partition(|k| key_size(k).is_some());
    let ids = entry.map_or(known_ids, |e| e.ids.iter().collect());
    let key = keys
        .into_iter()
        .find(|k| key_size(k).zip(size).is_none_or(|(a, b)| a == b));
    if key.is_some() && ids.iter().all(|id| known.contains(id)) {
        return;
    }
    let file = match file_key(
        opener,
        &record.source_id,
        &record.location,
        &AtomicBool::new(false),
    ) {
        Ok(file) => file,
        Err(e) if !ids.is_empty() => {
            log::debug!("the file of {}: {e}", record.location);
            key.cloned()
        }
        Err(e) => {
            log::debug!("what {} is known by: {e}", record.location);
            return;
        }
    };
    let known_by: Vec<String> = ids.into_iter().cloned().chain(file).collect();
    if let Err(e) = library.set_known_by(&record, &known_by) {
        log::debug!("what {} is known by: {e}", record.location);
    }
}

/// Has `record`, opening as `entry`, take over what the viewer kept with the
/// videos it used to be: when it opens for the first time, those gone from
/// where they were, and in any case `sought`, which was opened and is gone.
/// Returns where they were.
pub fn take_over(
    opener: &Opener,
    library: &Library,
    record: &MediaRecord,
    entry: Option<&Entry>,
    sought: Option<MediaId>,
) -> Vec<String> {
    if record.last_played.is_some() && sought.is_none() {
        return Vec::new();
    }
    let entry = entry.cloned().unwrap_or_else(|| Entry {
        size: record.size,
        duration: record.duration,
        ..video(&record.location)
    });
    let size = entry.size.or(record.size);
    let earlier = library
        .earlier(record.id, size, &entry.ids)
        .unwrap_or_else(|e| {
            log::warn!("looking for what {} was before: {e}", record.location);
            Vec::new()
        });
    let now = Now::new(opener, &record.source_id, Entry { size, ..entry });
    let mut were = Vec::new();
    for old in earlier {
        let was_sought = sought == Some(old.record.id);
        if !was_sought && record.last_played.is_some() {
            continue;
        }
        let Some(same_file) = now.was(&old) else {
            continue;
        };
        if !was_sought && !is_gone(opener, library, &old.record) {
            continue;
        }
        match library.absorb(old.record.id, record.id, same_file) {
            Ok(()) => {
                log::info!("{} takes over from where it was before", record.location);
                were.push(old.record.location);
            }
            Err(e) => log::warn!("{} taking over: {e}", record.location),
        }
    }
    were
}

/// Where the video `req` asked for is now that its file is gone, with its
/// row: on a media server, the film or episode with the same ids; elsewhere,
/// the same file under another name in its folder.
pub fn find(opener: &Opener, library: &Library, req: &OpenRequest) -> Option<(MediaId, Entry)> {
    let source_id = req.bound_source_id().ok().flatten();
    let source = source_id.as_deref().and_then(|id| opener.source(id));
    let canonical = source
        .as_ref()
        .and_then(|s| s.canonical_location(&req.location));
    let record = [Some(req.location.clone()), canonical]
        .into_iter()
        .flatten()
        .find_map(|l| library.get_by_location(&l).ok().flatten())?;
    let known_by = library.known_by(record.id).ok().flatten()?;
    let old = Earlier { record, known_by };
    let source = opener.source(&old.record.source_id)?;
    let was = |entry: Entry| {
        let now = Now::new(opener, &old.record.source_id, entry);
        now.was(&old).map(|_| (old.record.id, now.entry))
    };
    let Some(catalog) = source.as_catalog() else {
        let size = old.known_by.iter().find_map(|k| key_size(k));
        let folder = source.parent(&old.record.location)?;
        let mut entries = source.list(Some(&folder)).ok()?;
        entries.retain(|e| {
            e.kind == EntryKind::Video && e.size == size && e.location != old.record.location
        });
        return entries.into_iter().find_map(was);
    };
    // A server names an episode after its series here ("Series S1:E2 · Title").
    let title = &old.record.title;
    let name = title.rsplit_once(" · ").map_or(&**title, |(_, name)| name);
    let kind = old
        .known_by
        .iter()
        .find_map(|key| match key.split_once(':')?.0 {
            "movie" => Some(CatalogKind::Movie),
            "episode" => Some(CatalogKind::Episode),
            _ => None,
        })?;
    let mut found = catalog
        .items(&CatalogQuery {
            types: vec![kind],
            recursive: true,
            search: name.to_string(),
            ..CatalogQuery::default()
        })
        .ok()?
        .items;
    found.sort_by_key(|item| item.full_title() != *title);
    found
        .iter()
        .take(NAMESAKES)
        .filter_map(|item| source.details(&item.to_entry()).ok())
        .filter(|e| e.location != old.record.location)
        .find_map(was)
}

fn video(location: &str) -> Entry {
    Entry::new("", location, EntryKind::Video)
}

/// A video as its source has it now, to compare with earlier ones.
struct Now<'a> {
    opener: &'a Opener,
    source_id: &'a str,
    entry: Entry,
    /// Its file's key, read once one of the same size asks for it.
    key: OnceCell<Option<String>>,
}

impl Now<'_> {
    fn new<'a>(opener: &'a Opener, source_id: &'a str, entry: Entry) -> Now<'a> {
        Now {
            opener,
            source_id,
            entry,
            key: OnceCell::new(),
        }
    }

    /// Whether `old` is this video: the same file (`Some(true)`) or another
    /// copy of the film or episode (`Some(false)`).
    fn was(&self, old: &Earlier) -> Option<bool> {
        let same_source = old.record.source_id == self.source_id;
        // A media server's video is its item, whatever else has its file.
        if !same_source
            && !(in_folders(self.opener, self.source_id, &self.entry.location)
                && in_folders(self.opener, &old.record.source_id, &old.record.location))
        {
            return None;
        }
        let same_size =
            |key: &&String| self.entry.size.is_some() && key_size(key) == self.entry.size;
        if let Some(key) = old.known_by.iter().find(same_size)
            && self.key() == Some(key)
        {
            return Some(true);
        }
        let same_ids = self.entry.ids.iter().any(|id| old.known_by.contains(id));
        let same_length = self
            .entry
            .duration
            .zip(old.record.duration)
            .is_none_or(|(a, b)| (a - b).abs() <= a.max(b) * LENGTH_APART);
        (same_source && same_ids && same_length).then_some(false)
    }

    fn key(&self) -> Option<&String> {
        self.key
            .get_or_init(|| {
                file_key(
                    self.opener,
                    self.source_id,
                    &self.entry.location,
                    &AtomicBool::new(false),
                )
                .ok()
                .flatten()
            })
            .as_ref()
    }
}

/// Whether the video's source keeps it as a file in a folder.
fn in_folders(opener: &Opener, source_id: &str, location: &str) -> bool {
    on_headset(location)
        || opener.source(source_id).is_some_and(|s| {
            matches!(
                s.kind(),
                SourceKind::Http
                    | SourceKind::WebDav
                    | SourceKind::Smb
                    | SourceKind::Sftp
                    | SourceKind::Nfs
            )
        })
}

pub(crate) fn on_headset(location: &str) -> bool {
    fp_core::local::is_path(location) || location.starts_with(volume::SCHEME)
}

/// The key of the video's file, `None` when it can't have one: too small,
/// read front to back only, or not a file its source hands over as it is.
fn file_key(
    opener: &Opener,
    source_id: &str,
    location: &str,
    stop: &AtomicBool,
) -> fp_sources::Result<Option<String>> {
    let deadline = Instant::now() + READ_TIME;
    let file: Option<Arc<dyn ByteSource>> = if on_headset(location) {
        fp_sources::LocalSource::open_at(location).map(Some)?
    } else {
        let source = opener
            .source(source_id)
            .ok_or_else(|| Error::Config("no such source".into()))?;
        match source.kind() {
            SourceKind::DeoVr | SourceKind::HereSphere => None,
            SourceKind::Http | SourceKind::WebDav | SourceKind::MediaBrowser => {
                source.open_original(&video(location), deadline)?
            }
            _ => Some(source.open(location)?),
        }
    };
    let Some(file) = file else {
        return Ok(None);
    };
    let hash = movie_hash(&*file, deadline, || stop.load(Ordering::Relaxed))?;
    Ok(hash.map(|h| h.key()))
}

/// Whether `old`'s file is gone from where it was. One whose source doesn't
/// say so in time is still there.
fn is_gone(opener: &Opener, library: &Library, old: &MediaRecord) -> bool {
    if on_headset(&old.location) {
        return library.file_gone(old).unwrap_or(false);
    }
    let Some(source) = opener.source(&old.source_id) else {
        return false;
    };
    let entry = video(&old.location);
    let (tx, rx) = mpsc::channel();
    let asked = std::thread::Builder::new()
        .name("fp-gone".into())
        .spawn(move || {
            let there = if source.as_catalog().is_some() {
                source.details(&entry).map(drop)
            } else {
                source.open(&entry.location).map(drop)
            };
            let _ = tx.send(matches!(there, Err(Error::NotFound(_))));
        });
    asked.is_ok() && rx.recv_timeout(GONE_WAIT).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::watch::Reports;
    use crate::playback::{self, Opened};
    use crate::services::OpenError;
    use crate::settings::Settings;
    use fp_core::sync::lock;
    use fp_sources::{
        Catalog, CatalogFacets, CatalogHome, CatalogItem, CatalogPage, LocalConfig, LocalSource,
        Source,
    };
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

    /// Two clips of two seconds, one bigger than the other.
    const CLIP: &str = "h264_aac_180_LR.mp4";
    const BIGGER: &str = "camera_clip.mp4";

    fn clip(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fp-media/tests/data")
            .join(name)
    }

    #[derive(Clone)]
    struct Item {
        title: &'static str,
        /// `imdb` ids, or none.
        ids: &'static [&'static str],
        length: f64,
        file: PathBuf,
    }

    /// A media server, by its items' ids.
    #[derive(Default)]
    struct Server {
        items: Mutex<Vec<(&'static str, Item)>>,
        silent: AtomicBool,
        /// It tells what its items are and won't hand over their files.
        no_files: AtomicBool,
    }

    impl Server {
        fn put(&self, id: &'static str, item: Item) {
            lock(&self.items).push((id, item));
        }

        fn remove(&self, id: &str) {
            lock(&self.items).retain(|(i, _)| *i != id);
        }

        fn item(&self, location: &str) -> fp_sources::Result<Item> {
            if self.silent.load(Ordering::Relaxed) {
                return Err(Error::Io(std::io::Error::other("unreachable")));
            }
            lock(&self.items)
                .iter()
                .find(|(id, _)| at(id) == location)
                .map(|(_, item)| item.clone())
                .ok_or_else(|| Error::NotFound(location.into()))
        }
    }

    fn at(id: &str) -> String {
        fp_sources::location::encode("server", "mb", id)
    }

    impl Source for Server {
        fn id(&self) -> &str {
            "server"
        }
        fn name(&self) -> &str {
            "Server"
        }
        fn kind(&self) -> SourceKind {
            SourceKind::MediaBrowser
        }
        fn describe(&self) -> String {
            String::new()
        }
        fn list(&self, _: Option<&str>) -> fp_sources::Result<Vec<Entry>> {
            Ok(Vec::new())
        }
        fn details(&self, entry: &Entry) -> fp_sources::Result<Entry> {
            let item = self.item(&entry.location)?;
            let mut e = Entry::new(item.title, entry.location.clone(), EntryKind::Video);
            e.ids = item.ids.iter().map(ToString::to_string).collect();
            e.duration = Some(item.length);
            e.size = Some(std::fs::metadata(&item.file)?.len());
            // As servers say it of one not started.
            e.resume = Some(0.0);
            Ok(e)
        }
        fn open(&self, location: &str) -> fp_sources::Result<Arc<dyn ByteSource>> {
            let item = self.item(location)?;
            if self.no_files.load(Ordering::Relaxed) {
                return Err(Error::Io(std::io::Error::other("refused")));
            }
            LocalSource::open_at(&item.file.to_string_lossy())
        }
        fn open_original(
            &self,
            video: &Entry,
            _: Instant,
        ) -> fp_sources::Result<Option<Arc<dyn ByteSource>>> {
            self.open(&video.location).map(Some)
        }
        fn sidecars(&self, _: &Entry) -> fp_sources::Result<fp_sources::Sidecars> {
            Ok(Default::default())
        }
        fn as_catalog(&self) -> Option<&dyn Catalog> {
            Some(self)
        }
    }

    impl Catalog for Server {
        fn items(&self, query: &CatalogQuery) -> fp_sources::Result<CatalogPage> {
            let items = lock(&self.items)
                .iter()
                .filter(|(_, i)| i.title.ends_with(&query.search))
                .map(|(id, i)| CatalogItem {
                    id: id.to_string(),
                    name: i.title.into(),
                    kind: query.types[0],
                    location: at(id),
                    ..Default::default()
                })
                .collect();
            Ok(CatalogPage { items, total: 0 })
        }
        fn home(&self) -> fp_sources::Result<CatalogHome> {
            unimplemented!()
        }
        fn front(&self, _: bool) -> fp_sources::Result<CatalogHome> {
            unimplemented!()
        }
        fn search(
            &self,
            _: &str,
            _: usize,
        ) -> fp_sources::Result<Vec<(&'static str, Vec<CatalogItem>)>> {
            unimplemented!()
        }
        fn shuffled(&self, _: &CatalogQuery) -> fp_sources::Result<Vec<String>> {
            unimplemented!()
        }
        fn facets(&self, _: &CatalogQuery) -> fp_sources::Result<CatalogFacets> {
            unimplemented!()
        }
        fn item(&self, _: &str) -> fp_sources::Result<CatalogItem> {
            unimplemented!()
        }
        fn seasons(&self, _: &str) -> fp_sources::Result<Vec<CatalogItem>> {
            unimplemented!()
        }
        fn next_up(&self, _: Option<&str>, _: usize) -> fp_sources::Result<Vec<CatalogItem>> {
            unimplemented!()
        }
        fn episodes(&self, _: &str, _: Option<&str>) -> fp_sources::Result<Vec<CatalogItem>> {
            unimplemented!()
        }
        fn set_played(&self, _: &str, _: bool) -> fp_sources::Result<()> {
            unimplemented!()
        }
        fn set_version(&self, _: &str, _: Option<&str>) {}
    }

    struct App {
        opener: Opener,
        library: Library,
        reports: Reports,
        server: Arc<Server>,
        dir: PathBuf,
    }

    impl App {
        /// With the headset's files in a folder, and a media server.
        fn new() -> App {
            static APPS: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "fp-follow-{}-{}",
                std::process::id(),
                APPS.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let server = Arc::new(Server::default());
            let opener = Opener::new();
            opener.insert_source(server.clone());
            opener.insert_source(Arc::new(LocalSource::new(&LocalConfig {
                id: "device".into(),
                name: "This device".into(),
                root: dir.clone(),
            })));
            App {
                opener,
                library: Library::open_in_memory().unwrap(),
                reports: Reports::start(),
                server,
                dir,
            }
        }

        fn path(&self, name: &str) -> String {
            fp_core::local::location(&self.dir.join(name)).unwrap()
        }

        fn open(&self, source: &str, location: &str, entry: bool) -> Result<Opened, OpenError> {
            let settings = Settings {
                hardware_decoding: false,
                haptics_enabled: false,
                ..Default::default()
            };
            let request = OpenRequest {
                location: location.into(),
                source_id: Some(source.into()),
                entry: entry.then(|| {
                    fp_sources::file_entry(
                        fp_sources::urlutil::last_segment(location),
                        location,
                        std::fs::metadata(location).ok().map(|m| m.len()),
                        None,
                    )
                }),
                title: self.record(location).map(|r| r.title),
                paused: true,
                ..Default::default()
            };
            playback::open(
                request,
                &self.opener,
                &self.library,
                &settings,
                &self.reports,
            )
        }

        /// Plays a video a while and notes it, as the app does.
        fn watch(&self, source: &str, location: &str) -> MediaId {
            let opened = self
                .open(source, location, !fp_sources::is_source_location(location))
                .unwrap();
            let p = opened.playback;
            let id = p.record_id.unwrap();
            note(&self.opener, &self.library, id, p.request.entry.as_ref());
            p.close(&self.library);
            self.library.set_resume_position(id, 1.2).unwrap();
            id
        }

        fn record(&self, location: &str) -> Option<MediaRecord> {
            self.library.get_by_location(location).unwrap()
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn film(file: &str) -> Item {
        Item {
            title: "The Film",
            ids: &["movie:imdb:1", "movie:tmdb:2"],
            length: 2.0,
            file: clip(file),
        }
    }

    #[test]
    fn a_renamed_file_goes_on_where_it_was_left() {
        let app = App::new();
        let (old, new) = (app.path("old.mp4"), app.path("new.mp4"));
        std::fs::copy(clip(CLIP), &old).unwrap();
        let id = app.watch("device", &old);
        app.library.set_favorite(id, true).unwrap();
        std::fs::rename(&old, &new).unwrap();

        let opened = app.open("device", &new, true).unwrap();
        assert_eq!(opened.were, [old.as_str()]);
        assert!((opened.playback.player.position() - 1.2).abs() < 0.3);
        assert!(app.record(&old).is_none());
        let now = app.record(&new).unwrap();
        assert!(now.favorite);
        assert_eq!(opened.playback.record_id, Some(now.id));
        assert_eq!(app.library.history(9).unwrap().len(), 2);
    }

    #[test]
    fn opening_a_renamed_file_by_its_old_entry_finds_it_in_its_folder() {
        let app = App::new();
        let (old, new) = (app.path("old.mp4"), app.path("new.mp4"));
        std::fs::copy(clip(CLIP), &old).unwrap();
        app.watch("device", &old);
        std::fs::rename(&old, &new).unwrap();
        std::fs::copy(clip(BIGGER), app.path("another.mp4")).unwrap();

        let opened = app.open("device", &old, false).unwrap();
        assert_eq!(opened.playback.request.location, new);
        assert_eq!(opened.were, [old.as_str()]);
        assert!((opened.playback.player.position() - 1.2).abs() < 0.3);
        assert!(app.record(&old).is_none());
        // With nothing like it left, it fails as before and stays.
        opened.playback.close(&app.library);
        note(
            &app.opener,
            &app.library,
            app.record(&new).unwrap().id,
            None,
        );
        std::fs::remove_file(&new).unwrap();
        assert!(app.open("device", &new, false).is_err());
        assert!(app.record(&new).is_some());
    }

    #[test]
    fn a_copy_of_a_file_still_there_starts_on_its_own() {
        let app = App::new();
        let (first, copy) = (app.path("a.mp4"), app.path("b.mp4"));
        std::fs::copy(clip(CLIP), &first).unwrap();
        std::fs::copy(clip(CLIP), &copy).unwrap();
        app.watch("device", &first);
        let opened = app.open("device", &copy, true).unwrap();
        assert!(opened.were.is_empty());
        assert!(opened.playback.player.position() < 0.5);
        assert_eq!(app.record(&first).unwrap().resume_position, 1.2);
    }

    #[test]
    fn a_better_copy_on_a_server_goes_on_where_the_film_was_left() {
        for from_home in [false, true] {
            let app = App::new();
            app.server.put("1", film(CLIP));
            let id = app.watch("server", &at("1"));
            app.library.set_rating(id, 5).unwrap();
            app.server.remove("1");
            app.server.put("2", film(BIGGER));

            // Its new item from the library, or the old one from Home.
            let from = if from_home { "1" } else { "2" };
            let opened = app.open("server", &at(from), false).unwrap();
            assert_eq!(opened.playback.request.location, at("2"));
            assert_eq!(opened.were, [at("1")]);
            assert!((opened.playback.player.position() - 1.2).abs() < 0.3);
            assert!(app.record(&at("1")).is_none());
            assert_eq!(app.record(&at("2")).unwrap().rating, 5);
        }
    }

    #[test]
    fn an_old_entry_finds_a_better_copy_that_was_watched_already() {
        let app = App::new();
        app.server.put("1", film(CLIP));
        app.watch("server", &at("1"));
        app.server.put("2", film(BIGGER));
        app.watch("server", &at("2"));
        assert!(app.record(&at("1")).is_some(), "both are there");
        app.server.remove("1");
        let opened = app.open("server", &at("2"), false).unwrap();
        assert!(opened.were.is_empty(), "only a first play looks");
        opened.playback.close(&app.library);
        let opened = app.open("server", &at("1"), false).unwrap();
        assert_eq!(opened.were, [at("1")]);
        assert_eq!(app.library.history(9).unwrap().len(), 4);
    }

    #[test]
    fn versions_side_by_side_other_videos_and_silent_servers_stay_apart() {
        let app = App::new();
        app.server.put("1", film(CLIP));
        app.watch("server", &at("1"));
        let starts_on_its_own = |id: &'static str, item: Item| {
            app.server.put(id, item);
            let opened = app.open("server", &at(id), false).unwrap();
            assert!(opened.were.is_empty(), "{id}");
            assert!(opened.playback.player.position() < 0.5, "{id}");
            opened.playback.close(&app.library);
        };
        starts_on_its_own("side by side", film(BIGGER));
        app.server.remove("1");
        starts_on_its_own(
            "another length",
            Item {
                length: 90.0,
                ..film(BIGGER)
            },
        );
        starts_on_its_own(
            "another film",
            Item {
                ids: &["movie:imdb:7", "episode:tmdb:2"],
                ..film(BIGGER)
            },
        );
        assert_eq!(app.record(&at("1")).unwrap().resume_position, 1.2);
        app.server.silent.store(true, Ordering::Relaxed);
        let old = app.record(&at("1")).unwrap();
        assert!(!is_gone(&app.opener, &app.library, &old));
        assert!(app.open("server", &at("1"), false).is_err());
        assert!(app.record(&at("1")).is_some());
    }

    #[test]
    fn a_video_is_noted_once_and_again_when_its_file_changes() {
        let app = App::new();
        app.server.put("1", film(CLIP));
        let id = app.watch("server", &at("1"));
        let known = app.library.known_by(id).unwrap().unwrap();
        assert_eq!(known.len(), 3);
        assert_eq!(known[..2], ["movie:imdb:1", "movie:tmdb:2"]);
        assert_eq!(
            key_size(&known[2]),
            Some(std::fs::metadata(clip(CLIP)).unwrap().len())
        );
        assert_eq!(
            known_by(&app.opener, "server", &at("1"), &AtomicBool::new(false)).unwrap(),
            known
        );
        app.server.remove("1");
        app.server.put("1", film(BIGGER));
        app.watch("server", &at("1"));
        assert_ne!(app.library.known_by(id).unwrap().unwrap()[2], known[2]);
    }

    #[test]
    fn a_server_video_whose_file_cant_be_read_is_known_by_its_ids() {
        let app = App::new();
        app.server.put("1", film(CLIP));
        let ids = ["movie:imdb:1", "movie:tmdb:2"];
        let no_files = |on| app.server.no_files.store(on, Ordering::Relaxed);
        no_files(true);
        let stop = AtomicBool::new(false);
        assert_eq!(
            known_by(&app.opener, "server", &at("1"), &stop).unwrap(),
            ids
        );
        no_files(false);
        let p = app.open("server", &at("1"), false).unwrap().playback;
        let id = p.record_id.unwrap();
        no_files(true);
        note(&app.opener, &app.library, id, p.request.entry.as_ref());
        assert_eq!(app.library.known_by(id).unwrap().unwrap(), ids);
        no_files(false);
        note(&app.opener, &app.library, id, None);
        let known = app.library.known_by(id).unwrap().unwrap();
        assert_eq!(known[..2], ids, "kept without an entry");
        assert!(
            key_size(&known[2]).is_some(),
            "the file's key once it reads"
        );
        p.close(&app.library);
    }

    #[test]
    fn a_video_on_the_headset_not_found_is_asked_about_again() {
        use fp_library::MediaProber;
        let app = App::new();
        let path = app.path("film.mp4");
        std::fs::copy(clip(CLIP), &path).unwrap();
        let id = app.watch("device", &path);
        let record = app.library.get(id).unwrap().unwrap();
        std::fs::remove_file(&path).unwrap();
        let prober =
            crate::services::prober::FfmpegProber::new(Arc::new(Opener::new()), Arc::default());
        assert_eq!(prober.known_by(&record).unwrap(), None);
    }
}
