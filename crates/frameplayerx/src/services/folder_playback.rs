//! Walking a source's folders: for Play all when it includes subfolders, and
//! for scanning a share that is a library.

use crate::settings::DEFAULT_PLAY_ALL_LIMIT;
use fp_core::source::{Entry, EntryKind};
use fp_library::{Library, ScanReport};
use fp_sources::{EntrySort, Source, SourceKind};
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::ops::ControlFlow;
use std::path::PathBuf;

/// Folders listed at most in one walk, so links on a server that this can't
/// see through (SMB, WebDAV) can't keep it going.
const MAX_FOLDERS: usize = 10_000;

/// What a walk left out; nothing when it is the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Incomplete {
    /// Some subfolders weren't listed: one couldn't be, or there were more
    /// than [`MAX_FOLDERS`].
    pub unavailable: bool,
    /// More videos were found than this limit takes.
    pub limit_reached: Option<usize>,
}

pub struct Scan {
    pub videos: Vec<Entry>,
    pub incomplete: Incomplete,
}

pub struct ScanOptions<'a> {
    pub sort: EntrySort,
    pub filter: &'a str,
    /// The most videos taken; `None` takes them all.
    pub max_videos: Option<usize>,
}

#[derive(PartialEq, Eq, Hash)]
enum Location {
    Local(PathBuf),
    Source(String),
    /// Where a source says a folder really is.
    Real(String),
}

impl Location {
    /// A folder's: where it really is when the source can tell, as NFS and
    /// SFTP listings follow links; `None` for a root that can't.
    fn of_folder(source: &dyn Source, location: Option<&str>) -> Option<Self> {
        if let Some(real) = source.folder_identity(location) {
            return Some(Self::Real(real));
        }
        location.map(|l| Self::of(source, l))
    }

    fn of(source: &dyn Source, location: &str) -> Self {
        // Local listings follow symlinks. Compare their filesystem targets
        // to keep a link to an ancestor from starting the walk again.
        if matches!(source.kind(), SourceKind::Local | SourceKind::Library)
            && let Some(path) = fp_core::volume::resolve(location)
            && let Ok(path) = std::fs::canonicalize(path.as_ref())
        {
            return Self::Local(path);
        }
        Self::Source(
            source
                .canonical_location(location)
                .unwrap_or_else(|| location.to_owned()),
        )
    }
}

fn dav_path(key: &str) -> &str {
    key.split_once('?')
        .map_or(key, |(path, _)| path)
        .trim_end_matches('/')
}

fn dav_folder_key(source: &dyn Source, folder: Option<&str>) -> fp_sources::Result<String> {
    let Some(folder) = folder else {
        return Ok(String::new());
    };
    source
        .canonical_location(folder)
        .as_deref()
        .and_then(fp_sources::location::decode)
        .map(|location| location.key)
        .ok_or_else(|| fp_sources::Error::InvalidLocation {
            location: fp_sources::urlutil::redact(folder),
            reason: "folder is outside the WebDAV source".into(),
        })
}

fn is_dav_child(source: &dyn Source, folder: &str, location: &str) -> bool {
    let Some(location) = fp_sources::location::decode(location) else {
        return false;
    };
    if location.source_id != source.id() || location.kind != "webdav" {
        return false;
    }
    let path = dav_path(&location.key);
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    if name.is_empty() {
        return false;
    }
    let folder = dav_path(folder);
    if parent == folder {
        return true;
    }
    // A server may spell the same parent with different URL escapes.
    let parent = fp_sources::urlutil::percent_decode(parent);
    !parent.contains('\u{fffd}') && parent == fp_sources::urlutil::percent_decode(folder)
}

/// What a walk comes to.
enum Step<'a> {
    /// A folder and what is in it, within the walk's scope.
    Listed(Vec<Entry>),
    /// A folder below the first that couldn't be listed.
    Unlisted(&'a str, fp_sources::Error),
    /// A folder that is one listed before, under another location.
    Again(&'a str),
    /// More than [`MAX_FOLDERS`]: the rest aren't listed.
    TooMany,
}

/// Goes through the folder `root` and every folder below it that `enter`
/// takes, from the top, until `visit` breaks it off. `root_entries` is the
/// first folder's listing, when there is one already.
fn walk(
    source: &dyn Source,
    root: Option<&str>,
    mut root_entries: Option<Vec<Entry>>,
    cancelled: impl Fn() -> bool,
    mut enter: impl FnMut(&Entry) -> bool,
    mut visit: impl FnMut(Step<'_>) -> fp_sources::Result<ControlFlow<()>>,
) -> fp_sources::Result<()> {
    let stopped = || fp_sources::Error::from(std::io::Error::from(std::io::ErrorKind::Interrupted));
    let mut pending = VecDeque::from([root.map(str::to_owned)]);
    let mut folders = HashSet::new();
    let webdav = source.kind() == SourceKind::WebDav;
    let mut first = true;
    while let Some(folder) = pending.pop_front() {
        if cancelled() {
            return Err(stopped());
        }
        if let Some(key) = Location::of_folder(source, folder.as_deref())
            && !folders.insert(key)
        {
            if let Some(folder) = &folder
                && visit(Step::Again(folder))?.is_break()
            {
                break;
            }
            continue;
        }
        if folders.len() > MAX_FOLDERS {
            let _ = visit(Step::TooMany)?;
            break;
        }
        let dav_folder = webdav
            .then(|| dav_folder_key(source, folder.as_deref()))
            .transpose()?;
        let listed = root_entries
            .take()
            .map_or_else(|| source.list(folder.as_deref()), Ok);
        let top = std::mem::take(&mut first);
        let mut entries = match (listed, &folder) {
            (Ok(entries), _) => entries,
            (Err(e), Some(folder)) if !top => {
                if visit(Step::Unlisted(folder, e))?.is_break() {
                    break;
                }
                continue;
            }
            (Err(e), _) => return Err(e),
        };
        // Ordinary browsing shows the server's response. An automatic
        // walk only follows URLs within this folder's Depth: 1 scope.
        if let Some(folder) = &dav_folder {
            entries.retain(|e| is_dav_child(source, folder, &e.location));
        }
        pending.extend(
            entries
                .iter()
                .filter(|e| e.kind == EntryKind::Directory && enter(e))
                .map(|e| Some(e.location.clone())),
        );
        if visit(Step::Listed(entries))?.is_break() {
            break;
        }
    }
    if cancelled() {
        return Err(stopped());
    }
    Ok(())
}

/// The videos of the folder `root` and every folder below it, reusing the
/// listing already on screen: the first [`ScanOptions::max_videos`] found,
/// folder by folder from the top, then sorted. A scan with no limit calls
/// `large_scan` once it has found more than [`DEFAULT_PLAY_ALL_LIMIT`].
pub fn collect(
    source: &dyn Source,
    root: Option<&str>,
    root_entries: Vec<Entry>,
    options: ScanOptions<'_>,
    cancelled: impl Fn() -> bool,
    large_scan: impl Fn(),
) -> fp_sources::Result<Scan> {
    let words: Vec<_> = options
        .filter
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let mut seen_videos = HashSet::new();
    let mut scan = Scan {
        videos: Vec::new(),
        incomplete: Incomplete::default(),
    };
    let visit = |step: Step<'_>| {
        let entries = match step {
            Step::Listed(entries) => entries,
            Step::Again(_) => return Ok(ControlFlow::Continue(())),
            Step::Unlisted(..) | Step::TooMany => {
                scan.incomplete.unavailable = true;
                return Ok(ControlFlow::Continue(()));
            }
        };
        for entry in entries {
            if entry.kind != EntryKind::Video {
                continue;
            }
            let name = entry.name.to_lowercase();
            if !words.iter().all(|w| name.contains(w.as_str()))
                || !seen_videos.insert(Location::of(source, &entry.location))
            {
                continue;
            }
            if let Some(limit) = options.max_videos
                && scan.videos.len() == limit
            {
                scan.incomplete.limit_reached = Some(limit);
                return Ok(ControlFlow::Break(()));
            }
            if options.max_videos.is_none() && scan.videos.len() == DEFAULT_PLAY_ALL_LIMIT {
                large_scan();
            }
            scan.videos.push(entry);
        }
        Ok(ControlFlow::Continue(()))
    };
    walk(source, root, Some(root_entries), cancelled, |_| true, visit)?;
    fp_sources::sort_entries_by(&mut scan.videos, options.sort);
    Ok(scan)
}

/// Why a share wasn't scanned to its end; nothing was marked missing then.
#[derive(Debug)]
pub enum ScanError {
    Source(fp_sources::Error),
    Library(fp_library::Error),
}

impl From<fp_sources::Error> for ScanError {
    fn from(e: fp_sources::Error) -> Self {
        ScanError::Source(e)
    }
}

impl From<fp_library::Error> for ScanError {
    fn from(e: fp_library::Error) -> Self {
        ScanError::Library(e)
    }
}

/// Scans the share `source` for videos into `library`, folder by folder, and
/// says in `found` how many there are so far. A folder that can't be listed
/// is passed over, unless the server doesn't answer any more. `force` as for
/// [`fp_library::ScanOptions::force`].
pub fn scan_share(
    source: &dyn Source,
    library: &Library,
    force: bool,
    cancelled: impl Fn() -> bool,
    mut found: impl FnMut(usize),
) -> Result<ScanReport, ScanError> {
    let options = fp_library::ScanOptions {
        force,
        ..Default::default()
    };
    let scan = RefCell::new(library.scan_source(source.id(), &options)?);
    let mut unwritten = None;
    let mut complete = true;
    // A page can link to anywhere.
    let ours = |e: &Entry| fp_sources::location_owner(&e.location).as_deref() == Some(source.id());
    let enter = |folder: &Entry| {
        if !ours(folder) {
            return false;
        }
        let skip = fp_library::is_skipped_on_server(&folder.name);
        if skip {
            scan.borrow_mut().leave_out(&folder.location);
        }
        !skip
    };
    let visit = |step: Step<'_>| {
        let mut scan = scan.borrow_mut();
        match step {
            Step::Listed(mut entries) => {
                if cancelled() {
                    return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
                }
                entries.retain(ours);
                if let Err(e) = scan.folder(&entries) {
                    unwritten = Some(e);
                    return Ok(ControlFlow::Break(()));
                }
                found(scan.videos());
            }
            Step::Unlisted(folder, e) => {
                // The folder above it still opens, unless the server went
                // away.
                let answers = source
                    .parent(folder)
                    .is_some_and(|above| source.list(Some(&above)).is_ok());
                if !answers {
                    return Err(e);
                }
                scan.unreadable(folder, e.to_string());
            }
            // Its videos are found where it was listed.
            Step::Again(folder) => scan.leave_out(folder),
            Step::TooMany => complete = false,
        }
        Ok(ControlFlow::Continue(()))
    };
    walk(source, None, None, &cancelled, enter, visit)?;
    if let Some(e) = unwritten {
        return Err(e.into());
    }
    let scan = scan.into_inner();
    if complete {
        Ok(scan.finish()?)
    } else {
        Ok(scan.stop())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_sources::{HttpConfig, WebDavSource};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn dav<P: AsRef<str> + Send + 'static>(
        responses: Vec<(P, &'static str, String)>,
    ) -> (WebDavSource, thread::JoinHandle<()>) {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/videos/", socket.local_addr().unwrap());
        let source = WebDavSource::new(&HttpConfig {
            id: "dav".into(),
            name: "Test server".into(),
            url,
            credentials: None,
            insecure_tls: false,
            parallel_downloads: false,
            library: false,
        })
        .unwrap();
        let server = thread::spawn(move || {
            for (path, status, body) in responses {
                let (mut stream, _) = socket.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(
                    line.trim_end(),
                    format!("PROPFIND {} HTTP/1.1", path.as_ref())
                );
                let mut length = 0;
                let mut depth_one = false;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    let (name, value) = line.trim_end().split_once(':').unwrap();
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap();
                    }
                    depth_one |= name.eq_ignore_ascii_case("depth") && value.trim() == "1";
                }
                assert!(depth_one);
                reader.read_exact(&mut vec![0; length]).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (source, server)
    }

    fn dav_list(entries: &[(&str, bool, u64)]) -> String {
        let mut xml = String::from("<D:multistatus xmlns:D='DAV:'>");
        for (href, directory, size) in entries {
            let collection = if *directory { "<D:collection/>" } else { "" };
            xml.push_str(&format!(
                "<D:response><D:href>{href}</D:href><D:propstat><D:prop>\
                 <D:resourcetype>{collection}</D:resourcetype>\
                 <D:getcontentlength>{size}</D:getcontentlength></D:prop>\
                 <D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"
            ));
        }
        xml.push_str("</D:multistatus>");
        xml
    }

    fn options(max_videos: Option<usize>) -> ScanOptions<'static> {
        ScanOptions {
            sort: EntrySort::Name,
            filter: "",
            max_videos,
        }
    }

    #[test]
    fn nested_webdav_folders_stay_in_scope_and_keep_locations_and_metadata() {
        let (source, server) = dav(vec![
            (
                "/videos/selected/",
                "207 Multi-Status",
                dav_list(&[
                    ("/videos/%73elected/Root%20Clip.mp4", false, 100),
                    ("/videos/selected/Folder%20A/", true, 0),
                    ("/videos/selected/Notes.txt", false, 10),
                    ("/videos/sibling/", true, 0),
                    ("/videos/sibling/Clip%20Root.mp4", false, 100),
                    ("/outside/Clip%20Root.mp4", false, 100),
                    ("http://127.0.0.1:1/elsewhere/", true, 0),
                ]),
            ),
            (
                "/videos/selected/Folder%20A/",
                "207 Multi-Status",
                dav_list(&[
                    ("/videos/selected/Folder%20A/FolderB/", true, 0),
                    ("/videos/selected/Folder%20A/Root%20ignored.mp4", false, 400),
                ]),
            ),
            (
                "/videos/selected/Folder%20A/FolderB/",
                "207 Multi-Status",
                dav_list(&[
                    (
                        "/videos/selected/Folder%20A/FolderB/Clip%20Root_180_LR.mkv",
                        false,
                        300,
                    ),
                    (
                        "/videos/selected/Folder%20A/FolderB/Clip%20Root_180_LR.mkv",
                        false,
                        300,
                    ),
                ]),
            ),
        ]);
        let root = fp_sources::location::encode("dav", "webdav", "selected/");
        let entries = source.list(Some(&root)).unwrap();
        let scan = collect(
            &source,
            Some(&root),
            entries,
            ScanOptions {
                sort: EntrySort::Largest,
                filter: "cLiP root",
                ..options(Some(2))
            },
            || false,
            || panic!("limited scan warned"),
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(scan.incomplete, Incomplete::default());
        let videos = scan.videos;
        assert_eq!(videos.len(), 2);
        assert_eq!(videos[0].name, "Clip Root_180_LR.mkv");
        assert_eq!(videos[0].size, Some(300));
        assert!(videos[0].format.is_some());
        assert_eq!(
            fp_sources::location::decode(&videos[0].location)
                .unwrap()
                .key,
            "selected/Folder%20A/FolderB/Clip%20Root_180_LR.mkv"
        );
        assert_eq!(videos[1].name, "Root Clip.mp4");
    }

    #[test]
    fn inaccessible_children_are_reported_and_other_children_are_still_listed() {
        let (source, server) = dav(vec![
            (
                "/videos/",
                "207 Multi-Status",
                dav_list(&[
                    ("/videos/clip.mp4", false, 1),
                    ("/videos/gone/", true, 0),
                    ("/videos/good/", true, 0),
                ]),
            ),
            ("/videos/gone/", "403 Forbidden", String::new()),
            (
                "/videos/good/",
                "207 Multi-Status",
                dav_list(&[("/videos/good/child.mp4", false, 1)]),
            ),
        ]);
        let entries = source.list(None).unwrap();
        let scan = collect(&source, None, entries, options(Some(3)), || false, || {}).unwrap();
        server.join().unwrap();
        assert!(scan.incomplete.unavailable);
        let names: Vec<_> = scan.videos.into_iter().map(|entry| entry.name).collect();
        assert_eq!(names, ["child.mp4", "clip.mp4"]);
    }

    #[test]
    fn reaching_the_limit_still_reports_a_folder_that_couldnt_be_listed() {
        let (source, server) = dav(vec![
            (
                "/videos/",
                "207 Multi-Status",
                dav_list(&[
                    ("/videos/clip.mp4", false, 1),
                    ("/videos/gone/", true, 0),
                    ("/videos/good/", true, 0),
                ]),
            ),
            ("/videos/gone/", "403 Forbidden", String::new()),
            (
                "/videos/good/",
                "207 Multi-Status",
                dav_list(&[("/videos/good/child.mp4", false, 1)]),
            ),
        ]);
        let entries = source.list(None).unwrap();
        let scan = collect(&source, None, entries, options(Some(1)), || false, || {}).unwrap();
        server.join().unwrap();
        assert_eq!(
            scan.incomplete,
            Incomplete {
                unavailable: true,
                limit_reached: Some(1),
            }
        );
    }

    #[test]
    fn the_video_limit_stops_the_walk_before_further_folders() {
        let (source, server) = dav(vec![
            (
                "/videos/",
                "207 Multi-Status",
                dav_list(&[
                    ("/videos/root.mp4", false, 1),
                    ("/videos/a/", true, 0),
                    ("/videos/untouched/", true, 0),
                ]),
            ),
            (
                "/videos/a/",
                "207 Multi-Status",
                dav_list(&[
                    ("/videos/a/a1.mp4", false, 1),
                    ("/videos/a/a2.mp4", false, 1),
                ]),
            ),
        ]);
        let entries = source.list(None).unwrap();
        let scan = collect(
            &source,
            None,
            entries,
            options(Some(2)),
            || false,
            || panic!("limited scan warned"),
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(scan.incomplete.limit_reached, Some(2));
        let names: Vec<_> = scan.videos.into_iter().map(|entry| entry.name).collect();
        assert_eq!(names, ["a1.mp4", "root.mp4"]);
    }

    #[test]
    fn an_unlimited_scan_warns_once_past_the_default_limit_and_takes_every_video() {
        let per_folder = DEFAULT_PLAY_ALL_LIMIT / 3 + 1;
        let folders: Vec<_> = (0..3).map(|n| format!("/videos/folder-{n}/")).collect();
        let root_children: Vec<_> = folders
            .iter()
            .map(|folder| (folder.as_str(), true, 0))
            .collect();
        let mut responses = vec![(
            "/videos/".to_string(),
            "207 Multi-Status",
            dav_list(&root_children),
        )];
        responses.extend(folders.into_iter().map(|folder| {
            let videos: Vec<_> = (0..per_folder)
                .map(|n| format!("{folder}clip-{n}.mp4"))
                .collect();
            let list: Vec<_> = videos.iter().map(|v| (v.as_str(), false, 10)).collect();
            let body = dav_list(&list);
            (folder, "207 Multi-Status", body)
        }));
        let (source, server) = dav(responses);
        let entries = source.list(None).unwrap();
        let warnings = std::cell::Cell::new(0);
        let scan = collect(
            &source,
            None,
            entries,
            options(None),
            || false,
            || warnings.set(warnings.get() + 1),
        )
        .unwrap();
        assert_eq!(scan.incomplete, Incomplete::default());
        assert_eq!(warnings.get(), 1);
        assert_eq!(scan.videos.len(), 3 * per_folder);
        server.join().unwrap();
    }

    #[test]
    fn an_out_of_source_webdav_folder_is_rejected_before_listing_it() {
        let (source, server) = dav(Vec::<(&str, _, _)>::new());
        let result = collect(
            &source,
            Some("http://127.0.0.1:1/elsewhere/"),
            Vec::new(),
            options(Some(3)),
            || false,
            || {},
        );
        assert!(matches!(
            result,
            Err(fp_sources::Error::InvalidLocation { .. })
        ));
        server.join().unwrap();
    }

    #[test]
    fn cancellation_stops_before_listing_the_next_folder() {
        let (source, server) = dav(vec![(
            "/videos/",
            "207 Multi-Status",
            dav_list(&[("/videos/child/", true, 0)]),
        )]);
        let entries = source.list(None).unwrap();
        let checks = std::cell::Cell::new(0);
        let result = collect(
            &source,
            None,
            entries,
            options(None),
            || {
                let checked = checks.get();
                checks.set(checked + 1);
                checked > 0
            },
            || panic!("cancelled scan warned"),
        );
        assert!(matches!(result, Err(fp_sources::Error::Io(error))
            if error.kind() == std::io::ErrorKind::Interrupted));
        server.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_local_symlink_to_an_ancestor_does_not_expand_the_tree() {
        let root = std::env::temp_dir().join(format!("fp-folder-walk-{}", std::process::id()));
        let subfolder = root.join("subfolder");
        std::fs::create_dir_all(&subfolder).unwrap();
        std::fs::write(root.join("root.mp4"), []).unwrap();
        std::fs::write(subfolder.join("nested.mp4"), []).unwrap();
        std::os::unix::fs::symlink("..", subfolder.join("back")).unwrap();
        let source = fp_sources::local::LocalSource::new(&fp_sources::LocalConfig {
            id: "local".into(),
            name: "Test folder".into(),
            root: root.clone(),
        });
        let entries = source.list(root.to_str()).unwrap();
        let scan = collect(
            &source,
            root.to_str(),
            entries,
            options(Some(10)),
            || false,
            || {},
        );
        std::fs::remove_dir_all(root).unwrap();
        let scan = scan.unwrap();
        assert_eq!(scan.incomplete, Incomplete::default());
        let names: Vec<_> = scan.videos.into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["nested.mp4", "root.mp4"]);
    }

    /// Every video of source `dav`, by its key, with whether it is missing.
    fn indexed(library: &Library) -> Vec<(String, bool)> {
        let mut rows: Vec<_> = library
            .names()
            .unwrap()
            .into_iter()
            .map(|(_, location)| {
                let missing = library.get_by_location(&location).unwrap().unwrap().missing;
                (
                    fp_sources::location::decode(&location).unwrap().key,
                    missing,
                )
            })
            .collect();
        rows.sort();
        rows
    }

    fn scan(source: &WebDavSource, library: &Library) -> Result<ScanReport, ScanError> {
        scan_share(source, library, false, || false, |_| {})
    }

    #[test]
    fn a_share_is_scanned_to_the_bottom_without_the_folders_a_nas_keeps() {
        let (source, server) = dav(vec![
            (
                "/videos/",
                "207 Multi-Status",
                dav_list(&[
                    ("/videos/Trip_360.mp4", false, 1),
                    ("/videos/@eaDir/", true, 0),
                    ("/videos/Films/", true, 0),
                    ("/elsewhere/", true, 0),
                ]),
            ),
            (
                "/videos/Films/",
                "207 Multi-Status",
                dav_list(&[
                    ("/videos/Films/Film.mkv", false, 2),
                    ("/videos/Films/Film.srt", false, 2),
                ]),
            ),
        ]);
        let library = Library::open_in_memory().unwrap();
        let counts = RefCell::new(Vec::new());
        let report = scan_share(
            &source,
            &library,
            false,
            || false,
            |n| counts.borrow_mut().push(n),
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!((report.added, report.errors.len()), (2, 0));
        assert_eq!(counts.into_inner(), [1, 2]);
        let film = fp_sources::location::encode("dav", "webdav", "Films/Film.mkv");
        let film = library.get_by_location(&film).unwrap().unwrap();
        assert_eq!(film.subtitles.len(), 1);
    }

    /// The rows after a second scan, of a share that had a video at its top
    /// and one in each of two folders, by what the server says to that scan.
    fn rescanned(
        again: Vec<(&'static str, &'static str, String)>,
    ) -> (Result<ScanReport, ScanError>, Vec<(String, bool)>) {
        let top = || {
            dav_list(&[
                ("/videos/top.mp4", false, 1),
                ("/videos/a/", true, 0),
                ("/videos/b/", true, 0),
            ])
        };
        let ok = "207 Multi-Status";
        let mut responses = vec![
            ("/videos/", ok, top()),
            ("/videos/a/", ok, dav_list(&[("/videos/a/a.mp4", false, 1)])),
            ("/videos/b/", ok, dav_list(&[("/videos/b/b.mp4", false, 1)])),
        ];
        responses.extend(again);
        let (source, server) = dav(responses);
        let library = Library::open_in_memory().unwrap();
        assert_eq!(scan(&source, &library).unwrap().added, 3);
        let result = scan(&source, &library);
        server.join().unwrap();
        (result, indexed(&library))
    }

    #[test]
    fn a_folder_that_is_closed_keeps_its_videos_and_the_rest_is_scanned() {
        let ok = "207 Multi-Status";
        let folders = || dav_list(&[("/videos/a/", true, 0), ("/videos/b/", true, 0)]);
        let (result, rows) = rescanned(vec![
            ("/videos/", ok, folders()),
            ("/videos/a/", "403 Forbidden", String::new()),
            // Asked whether the server is still there.
            ("/videos/", ok, folders()),
            ("/videos/b/", ok, dav_list(&[])),
        ]);
        let report = result.unwrap();
        assert_eq!((report.missing, report.errors.len()), (2, 1));
        let row = |key: &str, missing| (key.to_string(), missing);
        assert_eq!(
            rows,
            [
                row("a/a.mp4", false),
                row("b/b.mp4", true),
                row("top.mp4", true)
            ]
        );
    }

    #[test]
    fn a_server_that_goes_away_during_a_scan_leaves_every_video_as_it_was() {
        // Nothing listens there after its last answer.
        for again in [
            vec![],
            vec![(
                "/videos/",
                "207 Multi-Status",
                dav_list(&[("/videos/a/", true, 0)]),
            )],
        ] {
            let (result, rows) = rescanned(again);
            assert!(matches!(result, Err(ScanError::Source(_))));
            assert_eq!(rows.len(), 3);
            assert!(rows.iter().all(|(_, missing)| !missing), "{rows:?}");
        }
    }

    #[test]
    fn a_scan_told_to_stop_marks_nothing_missing() {
        let library = Library::open_in_memory().unwrap();
        let old = fp_sources::location::encode("dav", "webdav", "old.mp4");
        library
            .upsert(&fp_library::MediaUpsert::new(&old, "dav"))
            .unwrap();
        let (source, server) = dav(vec![(
            "/videos/",
            "207 Multi-Status",
            dav_list(&[("/videos/new.mp4", false, 1)]),
        )]);
        let checks = std::cell::Cell::new(0);
        let stopped = || checks.replace(checks.get() + 1) > 0;
        let result = scan_share(&source, &library, false, stopped, |_| {});
        server.join().unwrap();
        assert!(result.is_err());
        assert_eq!(indexed(&library), [("old.mp4".to_string(), false)]);
    }
}
