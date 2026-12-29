//! Incremental scanner for local folders, and for network folders the app
//! lists.
//!
//! Walks a folder recursively (hidden files and folders skipped), finds
//! videos with [`fp_core::source::is_video_name`], attaches side files
//! (haptic scripts, subtitles) and indexes everything in batched
//! transactions. Unchanged files (same size, mtime and side files) cause no
//! writes; files that disappeared are marked missing, never deleted, and
//! one on the headset or a card that was renamed or moved takes along what
//! the viewer kept with it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use fp_core::local::location;
use fp_core::source::{Entry, EntryKind, is_script_name, is_subtitle_name, is_video_name};
use rusqlite::{Row, params};
use walkdir::WalkDir;

use crate::error::{Error, Result};
use crate::library::{Library, MediaUpsert, UpsertStatus, detect_name, upsert_conn};
use crate::record::{MediaId, stem_of};

/// Axis names recognised in multi-axis script names (`video.<axis>.funscript`):
/// MultiFunPlayer / OSR names and raw TCode channel ids.
pub const SCRIPT_AXES: &[&str] = &[
    "surge", "sway", "suck", "twist", "roll", "pitch", "vib", "pump", "lube", "valve", "stroke",
    "raw", "l0", "l1", "l2", "r0", "r1", "r2", "v0", "v1", "v2", "a0", "a1", "a2",
];

/// The axis of a multi-axis script location (`clip.roll.funscript` →
/// `Some("roll")`), `None` for a main script or anything else.
pub fn script_axis(location: &str) -> Option<String> {
    let name = crate::record::file_name_of(location);
    if !is_script_name(&name) {
        return None;
    }
    let (_, axis) = stem_of(&name).rsplit_once('.')?;
    let axis = axis.to_ascii_lowercase();
    SCRIPT_AXES.contains(&axis.as_str()).then_some(axis)
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScanOptions {
    /// DeoVR-style fallback folder searched for `stem.funscript` (and axis
    /// scripts) when none sit next to a video. Default:
    /// [`fp_core::dirs::interactive_dir`].
    pub interactive_dir: Option<PathBuf>,
    /// Follow symbolic links to files and folders.
    pub follow_links: bool,
    /// Re-index every file as if it had changed, so the metadata worker
    /// probes and thumbnails it again.
    pub force: bool,
    /// Rows written per transaction; the library lock is released between
    /// batches so the UI stays responsive.
    pub batch_size: usize,
    /// What the folder's videos and side files are located under instead
    /// of its path: a card's location ([`fp_core::volume`]), so they keep
    /// it whatever the card is mounted as.
    pub location_root: Option<String>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        ScanOptions {
            interactive_dir: Some(fp_core::dirs::interactive_dir()),
            follow_links: true,
            force: false,
            batch_size: 256,
            location_root: None,
        }
    }
}

/// Stage of a running scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanPhase {
    /// Walking the folder tree.
    Walking,
    /// Writing to the database.
    Indexing,
    /// Marking files that disappeared.
    MarkingMissing,
}

/// Progress passed to the scan callback.
#[derive(Clone, Debug, PartialEq)]
pub struct ScanProgress {
    pub phase: ScanPhase,
    /// Files looked at so far.
    pub files_seen: usize,
    /// Videos found so far.
    pub videos_found: usize,
    /// Videos indexed so far (during [`ScanPhase::Indexing`]).
    pub indexed: usize,
    /// The video just found or indexed.
    pub current: Option<PathBuf>,
}

/// A path the scan could not read.
#[derive(Clone, Debug, PartialEq)]
pub struct ScanError {
    /// File or folder.
    pub path: PathBuf,
    pub message: String,
}

/// Summary of a finished scan.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScanReport {
    /// Absolute root that was scanned; empty for a [`SourceScan`].
    pub root: PathBuf,
    /// Videos found on disk.
    pub videos: usize,
    pub added: usize,
    /// Rows whose file or side files changed.
    pub updated: usize,
    pub unchanged: usize,
    /// Rows that were missing and are back (also counted in `updated`).
    pub restored: usize,
    /// Rows newly marked missing.
    pub missing: usize,
    /// Unreadable paths. Rows below them are not marked missing.
    pub errors: Vec<ScanError>,
}

/// A video found by a scan.
struct FoundVideo {
    /// Where it is on disk; empty for one on a server.
    path: PathBuf,
    location: String,
    name: String,
    size: Option<u64>,
    mtime: Option<i64>,
}

#[derive(Default)]
struct DirFiles {
    videos: Vec<FoundVideo>,
    /// Script and subtitle file names.
    side: Vec<String>,
}

/// A video with the locations of its scripts and subtitles.
type Attached = (FoundVideo, Vec<String>, Vec<String>);

/// The scripts in the fallback folder for videos that have none.
struct Interactive {
    dir: PathBuf,
    names: Vec<String>,
}

impl Interactive {
    fn of(options: &ScanOptions) -> Option<Interactive> {
        let dir = options.interactive_dir.clone()?;
        let names = list_interactive(&dir);
        (!names.is_empty()).then_some(Interactive { dir, names })
    }
}

/// Attaches a folder's scripts and subtitles, `side` files located by
/// `locate`, to its videos.
fn attach(
    files: DirFiles,
    interactive: Option<&Interactive>,
    locate: impl Fn(String) -> String,
) -> Vec<Attached> {
    let stems: Vec<&str> = files.videos.iter().map(|v| stem_of(&v.name)).collect();
    let matched = match_side_files(&stems, &files.side);
    let fallback = interactive.map(|i| (&i.dir, match_side_files(&stems, &i.names)));
    let mut out = Vec::with_capacity(files.videos.len());
    for (i, ((scripts, subs), video)) in matched.into_iter().zip(files.videos).enumerate() {
        let mut scripts: Vec<String> = scripts.into_iter().map(&locate).collect();
        if scripts.is_empty()
            && let Some((dir, found)) = &fallback
        {
            scripts = found[i]
                .0
                .iter()
                .map(|s| path_string(&dir.join(s)))
                .collect();
        }
        out.push((video, scripts, subs.into_iter().map(&locate).collect()));
    }
    out
}

/// How a side file relates to a video stem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SideKind {
    MainScript,
    AxisScript,
    Subtitle,
}

/// Whether `file` (a side-file name) belongs to a video with stem `stem`.
fn side_kind(stem: &str, file: &str) -> Option<SideKind> {
    let stem_l = stem.to_lowercase();
    let file_l = file.to_lowercase();
    if is_script_name(file) {
        let base = stem_of(&file_l);
        if base == stem_l {
            return Some(SideKind::MainScript);
        }
        let axis = base.strip_prefix(&stem_l)?.strip_prefix('.')?;
        return SCRIPT_AXES.contains(&axis).then_some(SideKind::AxisScript);
    }
    if is_subtitle_name(file) {
        // `stem.srt`, `stem.en.srt`, `stem_eng.srt`, `stem - English.srt`;
        // but not `stem2.srt`, which belongs to another video.
        let rest = file_l.strip_prefix(&stem_l)?;
        return rest
            .chars()
            .next()
            .filter(|c| !c.is_alphanumeric())
            .map(|_| SideKind::Subtitle);
    }
    None
}

/// Scripts tagged with their kind, before sorting.
type KindedScripts = Vec<(SideKind, String)>;

/// For each video (by index into `stems`): scripts (main first, then axes
/// by name) and subtitles. A side file matching several videos goes to the
/// one with the longest stem (`a.b.srt` belongs to `a.b.mp4`, not `a.mp4`).
fn match_side_files(stems: &[&str], side: &[String]) -> Vec<(Vec<String>, Vec<String>)> {
    let mut out: Vec<(KindedScripts, Vec<String>)> =
        stems.iter().map(|_| (Vec::new(), Vec::new())).collect();
    for file in side {
        let best = stems
            .iter()
            .enumerate()
            .filter_map(|(i, s)| side_kind(s, file).map(|k| (i, s.len(), k)))
            .max_by_key(|(_, len, _)| *len);
        if let Some((i, _, kind)) = best {
            match kind {
                SideKind::Subtitle => out[i].1.push(file.clone()),
                k => out[i].0.push((k, file.clone())),
            }
        }
    }
    out.into_iter()
        .map(|(mut scripts, mut subs)| {
            scripts.sort_by(|a, b| {
                (a.0 != SideKind::MainScript, a.1.to_lowercase())
                    .cmp(&(b.0 != SideKind::MainScript, b.1.to_lowercase()))
            });
            subs.sort_by_key(|s| s.to_lowercase());
            (scripts.into_iter().map(|(_, s)| s).collect(), subs)
        })
        .collect()
}

/// Folders never searched for videos: hidden ones, Steam game libraries
/// (common on a microSD card shared with SteamOS) and filesystem
/// housekeeping folders on removable drives.
fn is_skipped(name: &std::ffi::OsStr) -> bool {
    const SKIP: [&str; 5] = [
        "steamapps",
        "lost+found",
        "$RECYCLE.BIN",
        "System Volume Information",
        "compatdata",
    ];
    name.as_encoded_bytes().first() == Some(&b'.')
        || SKIP.iter().any(|s| name.eq_ignore_ascii_case(s))
}

fn mtime_secs(meta: &std::fs::Metadata) -> Option<i64> {
    let t = meta.modified().ok()?;
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).ok(),
        Err(e) => i64::try_from(e.duration().as_secs()).ok().map(|s| -s),
    }
}

fn path_string(p: &Path) -> String {
    fp_core::local::normal(&p.to_string_lossy()).into_owned()
}

/// Script names in the interactive fallback folder.
fn list_interactive(dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.filter_map(std::result::Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_script_name(n) && !n.starts_with('.'))
        .collect()
}

/// State of a row before the scan, for the incremental check.
struct Known {
    source_id: String,
    size: Option<i64>,
    mtime: Option<i64>,
    missing: bool,
    scripts: String,
    subtitles: String,
}

const KNOWN_COLUMNS: &str = "location, source_id, size, mtime, missing, scripts, subtitles";

fn known_row(r: &Row<'_>) -> rusqlite::Result<(String, Known)> {
    Ok((
        r.get(0)?,
        Known {
            source_id: r.get(1)?,
            size: r.get(2)?,
            mtime: r.get(3)?,
            missing: r.get(4)?,
            scripts: r.get(5)?,
            subtitles: r.get(6)?,
        },
    ))
}

/// Compares what a scan finds with the rows from before it and writes what
/// changed.
struct Indexer<'a> {
    library: &'a Library,
    source_id: &'a str,
    options: &'a ScanOptions,
    known: HashMap<String, Known>,
    seen: HashSet<String>,
    added: HashSet<MediaId>,
    /// Videos looked at so far.
    indexed: usize,
    report: ScanReport,
}

impl<'a> Indexer<'a> {
    fn new(
        library: &'a Library,
        source_id: &'a str,
        options: &'a ScanOptions,
        known: HashMap<String, Known>,
    ) -> Indexer<'a> {
        Indexer {
            library,
            source_id,
            options,
            known,
            seen: HashSet::new(),
            added: HashSet::new(),
            indexed: 0,
            report: ScanReport::default(),
        }
    }

    /// Indexes `found`; `wrote` hears of each video written, with how many
    /// were looked at.
    fn index(&mut self, found: Vec<Attached>, mut wrote: impl FnMut(usize, PathBuf)) -> Result<()> {
        let mut pending: Vec<(PathBuf, MediaUpsert)> = Vec::new();
        for (video, scripts, subtitles) in found {
            if !self.seen.insert(video.location.clone()) {
                continue;
            }
            let size = video.size.and_then(|s| i64::try_from(s).ok());
            let scripts_json = serde_json::to_string(&scripts)?;
            let subs_json = serde_json::to_string(&subtitles)?;
            let unchanged = !self.options.force
                && self.known.get(&video.location).is_some_and(|k| {
                    k.source_id == self.source_id
                        && !k.missing
                        && k.size == size
                        && k.mtime == video.mtime
                        && k.scripts == scripts_json
                        && k.subtitles == subs_json
                });
            if unchanged {
                self.report.unchanged += 1;
                self.indexed += 1;
                continue;
            }
            let mut u = MediaUpsert::new(video.location, self.source_id);
            u.title = stem_of(&video.name).to_string();
            u.detected = detect_name(&video.name);
            u.size = video.size;
            u.mtime = video.mtime;
            u.scripts = scripts;
            u.subtitles = subtitles;
            u.reset_metadata = self.options.force;
            pending.push((video.path, u));
        }
        let mut pending = pending.into_iter();
        loop {
            let batch: Vec<_> = pending
                .by_ref()
                .take(self.options.batch_size.max(1))
                .collect();
            if batch.is_empty() {
                return Ok(());
            }
            let outcomes = self.library.in_tx(|c| {
                batch
                    .iter()
                    .map(|(_, u)| upsert_conn(c, u))
                    .collect::<Result<Vec<_>>>()
            })?;
            for ((path, _), out) in batch.into_iter().zip(outcomes) {
                match out.status {
                    UpsertStatus::Added => {
                        self.added.insert(out.id);
                    }
                    UpsertStatus::Updated => self.report.updated += 1,
                    UpsertStatus::Unchanged => self.report.unchanged += 1,
                }
                if out.restored {
                    self.report.restored += 1;
                }
                self.indexed += 1;
                wrote(self.indexed, path);
            }
        }
    }

    /// Marks the videos missing that weren't found, except those
    /// `protected`, and those downloaded, which still play.
    /// A disc's titles go and come back with its image.
    fn mark_missing(mut self, protected: impl Fn(&str) -> bool) -> Result<ScanReport> {
        let file = |loc| fp_core::disc::split(loc).0;
        let ours = || {
            self.known
                .iter()
                .filter(|(_, k)| k.source_id == self.source_id)
        };
        let gone: Vec<&String> = ours()
            .filter(|(loc, k)| {
                !k.missing && !self.seen.contains(file(loc)) && !protected(file(loc))
            })
            .map(|(loc, _)| loc)
            .collect();
        let back: Vec<&String> = ours()
            .filter(|(loc, k)| k.missing && file(loc) != *loc && self.seen.contains(file(loc)))
            .map(|(loc, _)| loc)
            .collect();
        if !gone.is_empty() || !back.is_empty() {
            self.report.missing = self.library.in_tx(|c| {
                let mut stmt = c.prepare_cached(
                    "UPDATE media SET missing = 1 WHERE location = ?1
                         AND NOT EXISTS (SELECT 1 FROM downloads d
                                         JOIN media m ON m.id = d.media_id
                                         WHERE m.location = ?2 AND d.state = 'done')",
                )?;
                let mut n = 0;
                for loc in &gone {
                    let marked = stmt.execute(params![loc, file(loc)])?;
                    // A title is no file of its own.
                    n += if file(loc) == *loc { marked } else { 0 };
                }
                for loc in &back {
                    c.execute("UPDATE media SET missing = 0 WHERE location = ?1", [loc])?;
                }
                Ok(n)
            })?;
        }
        self.report.added = self.added.len();
        Ok(self.report)
    }
}

/// A scan of a source's folders as the app lists them
/// ([`Library::scan_source`]). Dropped before [`finish`](Self::finish), it
/// marks nothing missing.
pub struct SourceScan<'a> {
    indexer: Indexer<'a>,
    /// Folders and files left out, whose videos stay as they are.
    left_out: Vec<String>,
}

impl SourceScan<'_> {
    /// Indexes the videos of one listed folder, with the scripts and
    /// subtitles beside them. Hidden files are left out.
    pub fn folder(&mut self, entries: &[Entry]) -> Result<()> {
        let mut files = DirFiles::default();
        let mut sides = HashMap::new();
        for e in entries {
            let hidden = e.name.starts_with('.');
            match e.kind {
                EntryKind::Video if hidden => self.leave_out(&e.location),
                EntryKind::Video => files.videos.push(FoundVideo {
                    path: PathBuf::new(),
                    location: e.location.clone(),
                    name: e.name.clone(),
                    size: e.size,
                    mtime: e.modified,
                }),
                EntryKind::Other if is_script_name(&e.name) || is_subtitle_name(&e.name) => {
                    files.side.push(e.name.clone());
                    sides.insert(e.name.clone(), e.location.clone());
                }
                EntryKind::Directory | EntryKind::Other => {}
            }
        }
        let found = attach(files, None, |name| {
            sides.get(&name).cloned().unwrap_or(name)
        });
        self.indexer.index(found, |_, _| {})?;
        self.indexer.report.videos = self.indexer.seen.len();
        Ok(())
    }

    /// Leaves the videos at and below `location` as they are.
    pub fn leave_out(&mut self, location: &str) {
        self.left_out.push(location.to_string());
    }

    /// Like [`leave_out`](Self::leave_out), for a folder that couldn't be
    /// listed.
    pub fn unreadable(&mut self, location: &str, message: String) {
        self.indexer.report.errors.push(ScanError {
            path: location.into(),
            message,
        });
        self.leave_out(location);
    }

    /// Videos found so far.
    pub fn videos(&self) -> usize {
        self.indexer.report.videos
    }

    /// Ends the scan without marking anything missing, for one that didn't
    /// get to every folder.
    pub fn stop(mut self) -> ScanReport {
        self.indexer.report.added = self.indexer.added.len();
        self.indexer.report
    }

    /// Marks the source's videos missing that were in no listed folder.
    pub fn finish(self) -> Result<ScanReport> {
        let left_out = self.left_out;
        self.indexer
            .mark_missing(|loc| left_out.iter().any(|folder| is_in(loc, folder)))
    }
}

/// Whether the source location `location` is `folder` or below it. Its key is
/// one encoded path, a folder's ending in a slash.
fn is_in(location: &str, folder: &str) -> bool {
    const SLASH: &str = "%2F";
    location
        .strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || folder.ends_with(SLASH) || rest.starts_with(SLASH))
}

/// Whether a scan leaves out the folder `name` of a server: those it leaves
/// out on the headset, and what NAS boxes keep for themselves.
pub fn is_skipped_on_server(name: &str) -> bool {
    const SKIP: [&str; 4] = ["@eaDir", "@Recycle", "#recycle", "#snapshot"];
    is_skipped(name.as_ref()) || SKIP.iter().any(|s| name.eq_ignore_ascii_case(s))
}

impl Library {
    /// Starts a scan of the folders of source `source_id`, which the app
    /// lists and hands over one by one: each folder's videos are in the
    /// library at once. Of `options`, [`force`](ScanOptions::force) and
    /// [`batch_size`](ScanOptions::batch_size) count.
    pub fn scan_source<'a>(
        &'a self,
        source_id: &'a str,
        options: &'a ScanOptions,
    ) -> Result<SourceScan<'a>> {
        let known = self.with(|c| {
            let sql = format!("SELECT {KNOWN_COLUMNS} FROM media WHERE source_id = ?1");
            let mut stmt = c.prepare(&sql)?;
            let rows = stmt.query_map([source_id], known_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        Ok(SourceScan {
            indexer: Indexer::new(self, source_id, options, known),
            left_out: Vec::new(),
        })
    }

    /// Scans `root` recursively and indexes its videos under `source_id`.
    ///
    /// The file system is walked without holding the library lock; rows
    /// are then written in batches of [`ScanOptions::batch_size`]. Rows of
    /// `source_id` below `root` that were not found are marked missing
    /// (user data is kept, and they come back when the file reappears),
    /// except below folders that could not be read. Fails when `root` is
    /// not a readable folder, so an unmounted drive never marks a whole
    /// library missing.
    pub fn scan_folder(
        &self,
        root: impl AsRef<Path>,
        source_id: &str,
        options: &ScanOptions,
        mut progress: impl FnMut(&ScanProgress),
    ) -> Result<ScanReport> {
        let root = std::path::absolute(root.as_ref()).map_err(|e| Error::io(root.as_ref(), e))?;
        let meta = std::fs::metadata(&root).map_err(|e| Error::io(&root, e))?;
        if !meta.is_dir() {
            return Err(Error::io(
                &root,
                std::io::Error::new(std::io::ErrorKind::NotADirectory, "not a folder"),
            ));
        }
        std::fs::read_dir(&root).map_err(|e| Error::io(&root, e))?;

        // Where a file under the folder is located.
        let locate = |path: &Path| -> Option<String> {
            match &options.location_root {
                Some(base) => match &*location(path.strip_prefix(&root).ok()?)? {
                    "" => Some(base.clone()),
                    rest => Some(format!("{}/{rest}", base.trim_end_matches('/'))),
                },
                None => location(path),
            }
        };
        let mut errors: Vec<ScanError> = Vec::new();
        let mut status = ScanProgress {
            phase: ScanPhase::Walking,
            files_seen: 0,
            videos_found: 0,
            indexed: 0,
            current: None,
        };

        // 1. Walk.
        let mut dirs: BTreeMap<PathBuf, DirFiles> = BTreeMap::new();
        let mut unreadable: Vec<String> = Vec::new();
        let walker = WalkDir::new(&root)
            .follow_links(options.follow_links)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !is_skipped(e.file_name()));
        for entry in walker {
            let entry = match entry {
                Ok(e) => e,
                Err(err) => {
                    let path = err.path().map(Path::to_path_buf).unwrap_or(root.clone());
                    unreadable.push(locate(&path).unwrap_or_else(|| path_string(&path)));
                    errors.push(ScanError {
                        path,
                        message: err.to_string(),
                    });
                    continue;
                }
            };
            if !entry.file_type().is_file() {
                continue;
            }
            status.files_seen += 1;
            let Some(name) = entry.file_name().to_str() else {
                errors.push(ScanError {
                    path: entry.path().to_path_buf(),
                    message: "file name is not valid UTF-8".into(),
                });
                continue;
            };
            let name = name.to_string();
            let parent = entry.path().parent().unwrap_or(&root).to_path_buf();
            if is_video_name(&name) {
                let meta = match entry.metadata() {
                    Ok(m) => m,
                    Err(err) => {
                        unreadable.push(
                            locate(entry.path()).unwrap_or_else(|| path_string(entry.path())),
                        );
                        errors.push(ScanError {
                            path: entry.path().to_path_buf(),
                            message: err.to_string(),
                        });
                        continue;
                    }
                };
                let Some(location) = locate(entry.path()) else {
                    errors.push(ScanError {
                        path: entry.path().to_path_buf(),
                        message: "path is not valid UTF-8".into(),
                    });
                    continue;
                };
                status.videos_found += 1;
                status.current = Some(entry.path().to_path_buf());
                progress(&status);
                dirs.entry(parent).or_default().videos.push(FoundVideo {
                    path: entry.path().to_path_buf(),
                    location,
                    name,
                    size: Some(meta.len()),
                    mtime: mtime_secs(&meta),
                });
            } else if is_script_name(&name) || is_subtitle_name(&name) {
                dirs.entry(parent).or_default().side.push(name);
            }
        }

        // 2. Attach side files.
        let interactive = Interactive::of(options);
        let mut found: Vec<Attached> = Vec::new();
        for (dir, files) in dirs {
            found.extend(attach(files, interactive.as_ref(), |name| {
                let p = dir.join(name);
                locate(&p).unwrap_or_else(|| path_string(&p))
            }));
        }

        // 3. Compare with the database and write changes.
        let base = options
            .location_root
            .clone()
            .unwrap_or_else(|| path_string(&root));
        let prefix = format!("{}/", base.trim_end_matches('/'));
        let known = self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {KNOWN_COLUMNS} FROM media WHERE substr(location, 1, length(?1)) = ?1"
            ))?;
            let rows = stmt.query_map([&prefix], known_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        status.phase = ScanPhase::Indexing;
        let mut indexer = Indexer::new(self, source_id, options, known);
        indexer.report = ScanReport {
            root,
            videos: status.videos_found,
            errors,
            ..ScanReport::default()
        };
        indexer.index(found, |indexed, path| {
            status.indexed = indexed;
            status.current = Some(path);
            progress(&status);
        })?;

        // Before marking what disappeared, so what moved counts as neither
        // new nor missing.
        for id in self.follow_files(&prefix)? {
            indexer.added.remove(&id);
        }

        // 4. Mark what disappeared.
        status.phase = ScanPhase::MarkingMissing;
        status.current = None;
        progress(&status);
        indexer.mark_missing(|loc| {
            unreadable.iter().any(|u| {
                loc == u
                    || loc
                        .strip_prefix(u.as_str())
                        .is_some_and(|r| r.starts_with('/'))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::Projection;
    use fp_core::format::Evidence;
    use std::fs;

    fn touch(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn opts(interactive: Option<PathBuf>) -> ScanOptions {
        ScanOptions {
            interactive_dir: interactive,
            ..ScanOptions::default()
        }
    }

    fn names(paths: &[String]) -> Vec<String> {
        paths
            .iter()
            .map(|p| crate::record::file_name_of(p).to_string())
            .collect()
    }

    #[test]
    fn side_file_rules() {
        assert_eq!(
            side_kind("Clip", "clip.funscript"),
            Some(SideKind::MainScript)
        );
        assert_eq!(
            side_kind("Clip", "Clip.roll.funscript"),
            Some(SideKind::AxisScript)
        );
        assert_eq!(
            side_kind("Clip", "Clip.L1.funscript"),
            Some(SideKind::AxisScript)
        );
        assert_eq!(side_kind("Clip", "Clip.other.funscript"), None);
        assert_eq!(side_kind("Clip", "Clip2.funscript"), None);
        assert_eq!(side_kind("Clip", "Clip.srt"), Some(SideKind::Subtitle));
        assert_eq!(side_kind("Clip", "clip.en.vtt"), Some(SideKind::Subtitle));
        assert_eq!(
            side_kind("Clip", "Clip - English.ass"),
            Some(SideKind::Subtitle)
        );
        assert_eq!(side_kind("Clip", "Clip2.srt"), None);
        assert_eq!(side_kind("Clip", "Clip.txt"), None);
        assert_eq!(
            script_axis("/x/a.b.twist.funscript").as_deref(),
            Some("twist")
        );
        assert_eq!(script_axis("/x/a.funscript"), None);
        assert_eq!(script_axis("/x/a.roll.mp4"), None);
        let key = "VR_180_LR/Caf%C3%A9%20clip.roll.funscript?token=ignored";
        let owned = format!(
            "source://source/server/http/{}",
            percent_encoding::utf8_percent_encode(key, percent_encoding::NON_ALPHANUMERIC)
        );
        assert_eq!(script_axis(&owned).as_deref(), Some("roll"));
    }

    #[test]
    fn longest_stem_wins() {
        let side = vec![
            "a.srt".to_string(),
            "a.b.srt".to_string(),
            "a.b.funscript".to_string(),
            "a.funscript".to_string(),
            "a.pitch.funscript".to_string(),
            "a.b.roll.funscript".to_string(),
        ];
        let m = match_side_files(&["a", "a.b"], &side);
        assert_eq!(m[0].0, vec!["a.funscript", "a.pitch.funscript"]);
        assert_eq!(m[0].1, vec!["a.srt"]);
        assert_eq!(m[1].0, vec!["a.b.funscript", "a.b.roll.funscript"]);
        assert_eq!(m[1].1, vec!["a.b.srt"]);
    }

    #[test]
    fn scan_finds_videos_and_side_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("media");
        touch(&root.join("Scene_180_LR.mp4"), b"video1");
        touch(&root.join("Scene_180_LR.funscript"), b"{}");
        touch(&root.join("Scene_180_LR.roll.funscript"), b"{}");
        touch(&root.join("Scene_180_LR.twist.funscript"), b"{}");
        touch(&root.join("scene_180_lr.en.srt"), b"1");
        touch(&root.join("Scene_180_LR_es.vtt"), b"1");
        touch(&root.join("notes.txt"), b"x");
        touch(&root.join("sub/deeper/Trip_360.MKV"), b"video2");
        touch(&root.join("sub/Other.mp4"), b"video3");
        touch(&root.join(".hidden/secret.mp4"), b"no");
        touch(&root.join("steamapps/common/Game/intro.mp4"), b"no");
        touch(&root.join("._Scene_180_LR.mp4"), b"appledouble");
        let interactive = tmp.path().join("Interactive");
        touch(&interactive.join("Other.funscript"), b"{}");
        touch(&interactive.join("Other.surge.funscript"), b"{}");
        touch(&interactive.join("Trip_360.funscript.bak"), b"{}");

        let lib = Library::open_in_memory().unwrap();
        let mut calls = Vec::new();
        let report = lib
            .scan_folder(&root, "local", &opts(Some(interactive.clone())), |p| {
                calls.push(p.clone());
            })
            .unwrap();
        assert_eq!(report.videos, 3);
        assert_eq!(report.added, 3);
        assert_eq!(
            (report.updated, report.unchanged, report.missing),
            (0, 0, 0)
        );
        assert!(report.errors.is_empty());
        assert!(calls.iter().any(|p| p.phase == ScanPhase::Walking));
        assert_eq!(
            calls
                .iter()
                .filter(|p| p.phase == ScanPhase::Indexing)
                .count(),
            3
        );
        assert_eq!(calls.last().unwrap().phase, ScanPhase::MarkingMissing);

        let loc = |p: &Path| location(p).unwrap();
        let scene = lib
            .get_by_location(&loc(&root.join("Scene_180_LR.mp4")))
            .unwrap()
            .unwrap();
        assert_eq!(
            names(&scene.scripts),
            vec![
                "Scene_180_LR.funscript",
                "Scene_180_LR.roll.funscript",
                "Scene_180_LR.twist.funscript"
            ]
        );
        assert_eq!(
            names(&scene.subtitles),
            vec!["scene_180_lr.en.srt", "Scene_180_LR_es.vtt"]
        );
        assert_eq!(scene.detected.evidence, Evidence::FileName);
        assert_eq!(scene.detected.format.projection, Projection::EQUIRECT_180);
        assert_eq!(scene.size, Some(6));
        assert!(scene.mtime.is_some());

        let other = lib
            .get_by_location(&loc(&root.join("sub/Other.mp4")))
            .unwrap()
            .unwrap();
        assert_eq!(
            other.scripts,
            vec![
                loc(&interactive.join("Other.funscript")),
                loc(&interactive.join("Other.surge.funscript"))
            ]
        );
        let trip = lib
            .get_by_location(&loc(&root.join("sub/deeper/Trip_360.MKV")))
            .unwrap()
            .unwrap();
        assert!(trip.scripts.is_empty());
        assert_eq!(trip.detected.format.projection, Projection::EQUIRECT_360);
    }

    #[test]
    fn a_discs_titles_go_and_come_back_with_it_and_are_not_the_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("media");
        let (film, other) = (root.join("Film.iso"), root.join("Other.mp4"));
        touch(&film, b"film");
        touch(&other, b"other");
        let lib = Library::open_in_memory().unwrap();
        let scan = || {
            let r = lib.scan_folder(&root, "local", &opts(None), |_| {});
            let r = r.unwrap();
            (r.added, r.restored, r.missing)
        };
        assert_eq!(scan(), (2, 0, 0));
        let disc = lib.get_by_location(&location(&film).unwrap()).unwrap();
        let title = lib.upsert_disc_title(&disc.unwrap(), "00801").unwrap().id;
        lib.start_playback(title).unwrap();
        let missing = || lib.get(title).unwrap().unwrap().missing;

        assert_eq!(scan(), (0, 0, 0));
        assert!(!missing(), "its image is there");
        fs::remove_file(&film).unwrap();
        assert_eq!(scan(), (0, 0, 1));
        assert!(missing());
        touch(&film, b"film");
        assert_eq!(scan(), (0, 1, 0));
        assert!(!missing());

        let shown = |q: crate::Query| lib.count(&q).unwrap();
        let folder = crate::Query {
            sources: vec!["local".into()],
            ..Default::default()
        };
        assert_eq!(shown(folder), 2, "a folder has its files");
        let history = crate::Query {
            watched_only: true,
            ..Default::default()
        };
        assert_eq!(shown(history), 1);
    }

    #[test]
    fn incremental_rescan_and_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("media");
        touch(&root.join("a.mp4"), b"aaaa");
        touch(&root.join("b.mp4"), b"bbbb");
        touch(&root.join("dir/c.mp4"), b"cccc");
        let lib = Library::open_in_memory().unwrap();
        let o = opts(None);
        let r1 = lib.scan_folder(&root, "local", &o, |_| {}).unwrap();
        assert_eq!(r1.added, 3);

        let loc = |n: &str| location(&root.join(n)).unwrap();
        let b = lib.get_by_location(&loc("b.mp4")).unwrap().unwrap();
        lib.set_rating(b.id, 4).unwrap();
        lib.set_tags(b.id, &["keep"]).unwrap();

        // Nothing changed: no writes.
        let r2 = lib.scan_folder(&root, "local", &o, |_| {}).unwrap();
        assert_eq!(
            (r2.added, r2.updated, r2.unchanged, r2.missing),
            (0, 0, 3, 0)
        );

        // Modify a, add a script to c, remove b, add d.
        touch(&root.join("a.mp4"), b"aaaaaaaa");
        touch(&root.join("dir/c.funscript"), b"{}");
        fs::remove_file(root.join("b.mp4")).unwrap();
        touch(&root.join("d.webm"), b"d");
        let r3 = lib.scan_folder(&root, "local", &o, |_| {}).unwrap();
        assert_eq!(
            (r3.added, r3.updated, r3.unchanged, r3.missing),
            (1, 2, 0, 1)
        );
        let a = lib.get_by_location(&loc("a.mp4")).unwrap().unwrap();
        assert_eq!(a.size, Some(8));
        let c = lib.get_by_location(&loc("dir/c.mp4")).unwrap().unwrap();
        assert_eq!(c.scripts.len(), 1);
        let b2 = lib.get(b.id).unwrap().unwrap();
        assert!(b2.missing);
        assert_eq!(b2.rating, 4, "user data kept while missing");
        assert_eq!(lib.count(&crate::Query::default()).unwrap(), 3);

        // Missing again is not counted twice.
        let r4 = lib.scan_folder(&root, "local", &o, |_| {}).unwrap();
        assert_eq!((r4.missing, r4.unchanged), (0, 3));

        // b comes back with its data.
        touch(&root.join("b.mp4"), b"bbbb");
        let r5 = lib.scan_folder(&root, "local", &o, |_| {}).unwrap();
        assert_eq!((r5.restored, r5.updated), (1, 1));
        let b3 = lib.get(b.id).unwrap().unwrap();
        assert!(!b3.missing);
        assert_eq!(b3.tags, vec!["keep"]);

        // Rows of other sources or outside the root are left alone.
        lib.upsert(&MediaUpsert::new("/elsewhere/x.mp4", "local"))
            .unwrap();
        lib.upsert(&MediaUpsert::new(loc("foreign.mp4"), "nas"))
            .unwrap();
        let r6 = lib.scan_folder(&root, "local", &o, |_| {}).unwrap();
        assert_eq!(r6.missing, 0);

        // Force re-indexes everything.
        let r7 = lib
            .scan_folder(
                &root,
                "local",
                &ScanOptions {
                    force: true,
                    ..o.clone()
                },
                |_| {},
            )
            .unwrap();
        assert_eq!(r7.updated, 4);
    }

    #[test]
    fn cards_with_the_same_folders_are_indexed_apart() {
        let tmp = tempfile::tempdir().unwrap();
        // Two cards with one label, in the same mount folder in turn.
        let mount = tmp.path().join("SDCARD");
        let lib = Library::open_in_memory().unwrap();
        let card = |id: &str| ScanOptions {
            location_root: Some(format!("volume:{id}/Clips")),
            ..opts(None)
        };
        touch(&mount.join("Clips/a.mp4"), b"from card A");
        touch(&mount.join("Clips/a.srt"), b"1");
        let ra = lib
            .scan_folder(mount.join("Clips"), "lib-a", &card("AAAA"), |_| {})
            .unwrap();
        assert_eq!(ra.added, 1);
        let a = lib
            .get_by_location("volume:AAAA/Clips/a.mp4")
            .unwrap()
            .unwrap();
        assert_eq!(a.subtitles, vec!["volume:AAAA/Clips/a.srt"]);
        lib.set_rating(a.id, 5).unwrap();

        fs::write(mount.join("Clips/a.mp4"), b"card B").unwrap();
        fs::remove_file(mount.join("Clips/a.srt")).unwrap();
        let rb = lib
            .scan_folder(mount.join("Clips"), "lib-b", &card("BBBB"), |_| {})
            .unwrap();
        assert_eq!((rb.added, rb.missing), (1, 0));
        let b = lib
            .get_by_location("volume:BBBB/Clips/a.mp4")
            .unwrap()
            .unwrap();
        assert_ne!(a.id, b.id);
        assert_eq!((b.rating, b.size), (0, Some(6)));
        let a = lib.get(a.id).unwrap().unwrap();
        assert_eq!((a.rating, a.missing, a.size), (5, false, Some(11)));

        // Card A's own scan marks what left it.
        fs::remove_file(mount.join("Clips/a.mp4")).unwrap();
        let ra = lib
            .scan_folder(mount.join("Clips"), "lib-a", &card("AAAA"), |_| {})
            .unwrap();
        assert_eq!(ra.missing, 1);
        assert!(!lib.get(b.id).unwrap().unwrap().missing);
    }

    #[test]
    fn scanning_a_subfolder_only_marks_inside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("m");
        touch(&root.join("a.mp4"), b"a");
        touch(&root.join("ab/b.mp4"), b"b");
        let lib = Library::open_in_memory().unwrap();
        lib.scan_folder(&root, "local", &opts(None), |_| {})
            .unwrap();
        // Prefix "m/a" must not match "m/ab/...".
        fs::remove_file(root.join("a.mp4")).unwrap();
        fs::create_dir_all(root.join("a")).unwrap();
        let r = lib
            .scan_folder(root.join("a"), "local", &opts(None), |_| {})
            .unwrap();
        assert_eq!(r.missing, 0);
        let r = lib
            .scan_folder(&root, "local", &opts(None), |_| {})
            .unwrap();
        assert_eq!(r.missing, 1);
    }

    #[test]
    fn missing_root_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::open_in_memory().unwrap();
        touch(&tmp.path().join("m/a.mp4"), b"a");
        lib.scan_folder(tmp.path().join("m"), "local", &opts(None), |_| {})
            .unwrap();
        fs::remove_dir_all(tmp.path().join("m")).unwrap();
        assert!(matches!(
            lib.scan_folder(tmp.path().join("m"), "local", &opts(None), |_| {}),
            Err(Error::Io { .. })
        ));
        let file = tmp.path().join("f.mp4");
        touch(&file, b"x");
        assert!(
            lib.scan_folder(&file, "local", &opts(None), |_| {})
                .is_err()
        );
        // Nothing was marked missing by the failed scans.
        assert_eq!(lib.count(&crate::Query::default()).unwrap(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_folder_is_reported_and_protected() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("m");
        touch(&root.join("locked/a.mp4"), b"a");
        touch(&root.join("b.mp4"), b"b");
        let lib = Library::open_in_memory().unwrap();
        lib.scan_folder(&root, "local", &opts(None), |_| {})
            .unwrap();
        let locked = root.join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Root can read anything; only check when permissions bite.
        let bites = fs::read_dir(&locked).is_err();
        let r = lib
            .scan_folder(&root, "local", &opts(None), |_| {})
            .unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if bites {
            assert_eq!(r.errors.len(), 1);
            assert_eq!(r.missing, 0);
        }
    }

    /// A location in the share `nas`; a folder's ends in a slash.
    fn on_nas(path: &str) -> String {
        let key = percent_encoding::utf8_percent_encode(path, percent_encoding::NON_ALPHANUMERIC);
        format!("source://source/nas/smb/{key}")
    }

    fn entry(path: &str, size: u64) -> Entry {
        let name = path.rsplit('/').next().unwrap();
        let kind = if is_video_name(name) {
            EntryKind::Video
        } else {
            EntryKind::Other
        };
        Entry {
            size: Some(size),
            modified: Some(1_700_000_000),
            ..Entry::new(name, on_nas(path), kind)
        }
    }

    fn titles(lib: &Library) -> Vec<String> {
        let mut titles: Vec<String> = lib
            .search(&crate::Query::default())
            .unwrap()
            .into_iter()
            .map(|r| r.title)
            .collect();
        titles.sort();
        titles
    }

    #[test]
    fn a_shares_folders_are_indexed_as_they_are_listed() {
        let lib = Library::open_in_memory().unwrap();
        let options = opts(None);
        let top = [
            entry("Scene_180_LR.mp4", 10),
            entry("Scene_180_LR.funscript", 1),
            entry("Scene_180_LR.en.srt", 1),
            entry("notes.txt", 1),
            entry(".hidden.mp4", 1),
        ];
        let mut scan = lib.scan_source("nas", &options).unwrap();
        scan.folder(&top).unwrap();
        assert_eq!(titles(&lib), ["Scene_180_LR"], "there before the scan ends");
        scan.folder(&[entry("Films/Film.mkv", 20)]).unwrap();
        assert_eq!(scan.videos(), 2);
        let report = scan.finish().unwrap();
        assert_eq!((report.videos, report.added, report.missing), (2, 2, 0));
        let scene = lib
            .get_by_location(&on_nas("Scene_180_LR.mp4"))
            .unwrap()
            .unwrap();
        assert_eq!(scene.detected.format.projection, Projection::EQUIRECT_180);
        assert_eq!(scene.scripts, [on_nas("Scene_180_LR.funscript")]);
        assert_eq!(scene.subtitles, [on_nas("Scene_180_LR.en.srt")]);

        // The same again writes nothing; a replaced file is read anew.
        let mut scan = lib.scan_source("nas", &options).unwrap();
        scan.folder(&top).unwrap();
        scan.folder(&[entry("Films/Film.mkv", 21)]).unwrap();
        let report = scan.finish().unwrap();
        assert_eq!((report.unchanged, report.updated, report.added), (1, 1, 0));
    }

    #[test]
    fn only_videos_gone_from_a_listed_folder_go_missing() {
        let lib = Library::open_in_memory().unwrap();
        let options = opts(None);
        let paths = [
            "stays.mp4",
            "gone.mp4",
            "downloaded.mp4",
            "Closed/film.mp4",
            "Closed too/film.mp4",
            "#recycle/old.mp4",
        ];
        let mut scan = lib.scan_source("nas", &options).unwrap();
        scan.folder(&paths.map(|p| entry(p, 1))).unwrap();
        scan.finish().unwrap();
        let other = lib
            .upsert(&MediaUpsert::new("/home/deck/x.mp4", "local"))
            .unwrap()
            .id;
        let id = |path: &str| lib.get_by_location(&on_nas(path)).unwrap().unwrap().id;
        let downloaded = id("downloaded.mp4");
        lib.add_download(downloaded, "/d", "downloaded.mp4", None)
            .unwrap();
        lib.finish_download(downloaded, 1).unwrap();

        // Given up on, it says nothing about what it didn't get to.
        let mut scan = lib.scan_source("nas", &options).unwrap();
        scan.folder(&[entry("stays.mp4", 1)]).unwrap();
        assert_eq!(scan.stop().missing, 0);

        let mut scan = lib.scan_source("nas", &options).unwrap();
        scan.folder(&[entry("stays.mp4", 1)]).unwrap();
        scan.unreadable(&on_nas("Closed/"), "denied".into());
        scan.leave_out(&on_nas("#recycle/"));
        let report = scan.finish().unwrap();
        assert_eq!((report.missing, report.errors.len()), (2, 1));
        let missing = |id| lib.get(id).unwrap().unwrap().missing;
        assert!(missing(id("gone.mp4")) && missing(id("Closed too/film.mp4")));
        for path in [
            "stays.mp4",
            "downloaded.mp4",
            "Closed/film.mp4",
            "#recycle/old.mp4",
        ] {
            assert!(!missing(id(path)), "{path}");
        }
        assert!(!missing(other), "another source's");

        let mut scan = lib.scan_source("nas", &options).unwrap();
        scan.folder(&[entry("gone.mp4", 1)]).unwrap();
        assert_eq!(scan.finish().unwrap().restored, 1);
    }

    #[test]
    fn a_nas_keeps_its_own_folders_out_of_a_scan() {
        for name in [".Trash", "@eaDir", "#Recycle", "$RECYCLE.BIN", "steamapps"] {
            assert!(is_skipped_on_server(name), "{name}");
        }
        assert!(!is_skipped_on_server("Videos"));
    }
}
