//! Local folders and libraries: internal storage, microSD cards, USB
//! drives.
//!
//! Locations are absolute paths, and on cards `volume:` locations
//! ([`fp_core::volume`]), which listings hand out and every method takes.
//! Files open as [`fp_core::source::FileSource`].

use crate::config::{LibraryConfig, LocalConfig, SourceKind};
use crate::error::{Error, Result};
use crate::{Source, dir_entry, file_entry, sort_entries};
use fp_core::source::{ByteSource, Entry, FileSource};
use fp_core::time::unix_seconds;
use fp_core::{local, volume};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// A local folder or a library.
#[derive(Clone, Debug)]
pub struct LocalSource {
    id: String,
    name: String,
    kind: SourceKind,
    /// The location listed by `list(None)`.
    root: String,
}

impl LocalSource {
    /// Creates a source rooted at `config.root`.
    pub fn new(config: &LocalConfig) -> LocalSource {
        LocalSource {
            id: config.id.clone(),
            name: config.name.clone(),
            kind: SourceKind::Local,
            root: local::normal(&config.root.to_string_lossy()).into_owned(),
        }
    }

    /// Creates the source browsing a library's folder.
    pub fn library(config: &LibraryConfig) -> LocalSource {
        LocalSource {
            id: config.id.clone(),
            name: config.name.clone(),
            kind: SourceKind::Library,
            root: config.root(),
        }
    }

    /// The location listed by `list(None)`.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// Permanently deletes a local file at `path`, rejecting folders.
    pub fn delete_path(path: &Path) -> Result<()> {
        let meta = std::fs::symlink_metadata(path).map_err(|e| not_found_or_io(e, path))?;
        if meta.is_dir() {
            return Err(Error::Unsupported("folders cannot be deleted".into()));
        }
        std::fs::remove_file(path).map_err(|e| not_found_or_io(e, path))
    }

    /// The file at `location` on the headset or a card, for a video whose
    /// source may not be known.
    pub fn open_at(location: &str) -> Result<Arc<dyn ByteSource>> {
        let path = path_of(location)?;
        let file = FileSource::open(&path).map_err(|e| not_found_or_io(e, &path))?;
        Ok(Arc::new(file))
    }

    /// The folder `location` on the headset or a card is in.
    pub fn parent_of(location: &str) -> Option<String> {
        parent_in(&volumes_for(location), location)
    }

    /// Scripts and subtitles next to `location` on the headset or a card,
    /// for an open that carries no source (Home, History, Playlists or CLI).
    pub fn sidecars_at(location: &str) -> Result<crate::Sidecars> {
        let video = Entry::new("", location, fp_core::source::EntryKind::Video);
        sidecars_in(&volumes_for(location), &video)
    }
}

/// Where `location` is now.
fn path_of(location: &str) -> Result<PathBuf> {
    volume::resolve(location)
        .map(|p| PathBuf::from(p.as_ref()))
        .ok_or(Error::NotInserted)
}

fn not_found_or_io(e: std::io::Error, path: &Path) -> Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        Error::NotFound(path.display().to_string())
    } else {
        Error::Io(e)
    }
}

impl Source for LocalSource {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> SourceKind {
        self.kind
    }

    fn describe(&self) -> String {
        format!("local folder {}", self.root)
    }

    /// Lists a folder, following symbolic links and skipping hidden files
    /// and names that are not valid UTF-8.
    fn list(&self, location: Option<&str>) -> Result<Vec<Entry>> {
        let folder = location.unwrap_or(&self.root);
        list_in(&volumes_for(folder), folder)
    }

    /// Listings follow symbolic links.
    fn folder_identity(&self, location: Option<&str>) -> Option<String> {
        self.file_identity(location.unwrap_or(&self.root))
    }

    fn file_identity(&self, location: &str) -> Option<String> {
        let path = volume::resolve(location)?;
        let real = std::fs::canonicalize(path.as_ref()).ok()?;
        real.into_os_string().into_string().ok()
    }

    fn sidecars(&self, video: &Entry) -> Result<crate::Sidecars> {
        sidecars_in(&volumes_for(&video.location), video)
    }

    fn open(&self, location: &str) -> Result<Arc<dyn ByteSource>> {
        Self::open_at(location)
    }

    fn can_delete(&self) -> bool {
        true
    }

    fn delete(&self, location: &str) -> Result<()> {
        Self::delete_path(&path_of(location)?)
    }

    fn open_original(
        &self,
        video: &Entry,
        deadline: Instant,
    ) -> Result<Option<Arc<dyn ByteSource>>> {
        let path = path_of(&video.location)?;
        if Instant::now() >= deadline || !path.is_file() {
            return Ok(None);
        }
        let file = FileSource::open(&path).map_err(|e| not_found_or_io(e, &path))?;
        Ok(Some(Arc::new(file)))
    }

    fn parent(&self, location: &str) -> Option<String> {
        Self::parent_of(location)
    }
}

/// The mounted cards and drives, when `location` can be on one.
fn volumes_for(location: &str) -> Vec<volume::Volume> {
    let path = location.strip_prefix("file://").unwrap_or(location);
    if path.starts_with(volume::SCHEME) || volume::may_be_on_card(path) {
        volume::mounted()
    } else {
        Vec::new()
    }
}

/// `list` of `folder` with `volumes` mounted.
fn list_in(volumes: &[volume::Volume], folder: &str) -> Result<Vec<Entry>> {
    if cfg!(windows) && folder == volume::REMOVABLE_ROOT {
        return Ok(volumes
            .iter()
            .map(|v| {
                let mount = v.mount.to_string_lossy();
                let top = volume::stable_in(volumes, &mount).into_owned();
                dir_entry(v.name(), top, None)
            })
            .collect());
    }
    let dir = volume::resolve_in(volumes, folder)
        .map(|p| PathBuf::from(p.as_ref()))
        .ok_or(Error::NotInserted)?;
    let read = std::fs::read_dir(&dir).map_err(|e| not_found_or_io(e, &dir))?;
    let mut out = Vec::new();
    for item in read {
        let item = match item {
            Ok(i) => i,
            Err(e) => {
                log::debug!("skipping unreadable entry in {}: {e}", dir.display());
                continue;
            }
        };
        let Some(name) = item.file_name().to_str().map(str::to_string) else {
            log::debug!("skipping non-UTF-8 name in {}", dir.display());
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let path = item.path();
        // `metadata` follows symlinks; broken links are skipped.
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        let Some(location) =
            local::location(&path).map(|p| volume::stable_in(volumes, &p).into_owned())
        else {
            continue;
        };
        let modified = meta.modified().ok().map(unix_seconds);
        if meta.is_dir() {
            out.push(dir_entry(name, location, modified));
        } else if meta.is_file() {
            out.push(file_entry(name, location, Some(meta.len()), modified));
        }
    }
    sort_entries(&mut out);
    Ok(out)
}

/// `parent` with `volumes` mounted.
fn parent_in(volumes: &[volume::Volume], location: &str) -> Option<String> {
    match volume::split(location) {
        // A drive's top: the list of drives.
        Some((_, "")) if cfg!(windows) => Some(volume::REMOVABLE_ROOT.into()),
        // A card's top: the folder it is mounted in.
        Some((_, "")) => parent_in(volumes, volume::resolve_in(volumes, location)?.as_ref()),
        Some((id, path)) => Some(match path.rsplit_once('/') {
            Some((up, _)) => format!("{}{id}/{up}", volume::SCHEME),
            None => format!("{}{id}", volume::SCHEME),
        }),
        None => match Path::new(location).parent() {
            Some(p) => p.to_str().filter(|p| !p.is_empty()).map(str::to_string),
            // Also the system drive's, which keeps its letter.
            None if cfg!(windows) && location.ends_with(":/") => {
                Some(volume::REMOVABLE_ROOT.into())
            }
            None => None,
        },
    }
}

/// `sidecars` with `volumes` mounted.
fn sidecars_in(volumes: &[volume::Volume], video: &Entry) -> Result<crate::Sidecars> {
    let mut out = crate::Sidecars::from_entry(video);
    let location = video
        .location
        .strip_prefix("file://")
        .unwrap_or(&video.location);
    if let Some(parent) = parent_in(volumes, location) {
        let siblings = list_in(volumes, &parent)?;
        let path = match volume::split(location) {
            Some((_, path)) => path,
            None => location,
        };
        let file_name = Path::new(path)
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .filter(|n| !n.is_empty())
            .unwrap_or(&video.name);
        out.merge(crate::match_sidecars(file_name, &siblings));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::format::Projection;
    use fp_core::source::EntryKind;

    fn source(root: &Path) -> LocalSource {
        LocalSource::new(&LocalConfig {
            id: "l".into(),
            name: "Local".into(),
            root: root.to_path_buf(),
        })
    }

    #[test]
    fn lists_reads_and_finds_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("Sub Folder")).unwrap();
        std::fs::write(root.join("Trip_360_TB.mkv"), b"0123456789").unwrap();
        std::fs::write(root.join("Trip_360_TB.funscript"), b"{}").unwrap();
        std::fs::write(root.join("Trip_360_TB.pitch.funscript"), b"{}").unwrap();
        std::fs::write(root.join("Trip_360_TB.en.srt"), b"1").unwrap();
        std::fs::write(root.join(".hidden.mp4"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("missing"), root.join("broken.mp4")).unwrap();
        #[cfg(windows)]
        let _ = std::os::windows::fs::symlink_file(root.join("missing"), root.join("broken.mp4"));
        let src = source(root);

        let list = src.list(None).unwrap();
        let names: Vec<_> = list.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Sub Folder",
                "Trip_360_TB.en.srt",
                "Trip_360_TB.funscript",
                "Trip_360_TB.mkv",
                "Trip_360_TB.pitch.funscript",
            ]
        );
        assert_eq!(list[0].kind, EntryKind::Directory);
        let video = list.iter().find(|e| e.kind == EntryKind::Video).unwrap();
        assert_eq!(video.size, Some(10));
        assert!(video.modified.unwrap() > 1_600_000_000);
        assert_eq!(video.format.unwrap().projection, Projection::EQUIRECT_360);
        assert_eq!(list[1].kind, EntryKind::Other);

        let f = src.open(&video.location).unwrap();
        let mut buf = [0u8; 4];
        assert_eq!(f.read_at(6, &mut buf).unwrap(), 4);
        assert_eq!(&buf, b"6789");
        assert_eq!(f.size(), Some(10));

        let sc = src.sidecars(video).unwrap();
        assert_eq!(sc.scripts.len(), 2);
        assert_eq!(sc.scripts[1].axis.as_deref(), Some("pitch"));
        assert_eq!(sc.subtitles[0].language.as_deref(), Some("en"));

        let sub = src.list(Some(&list[0].location)).unwrap();
        assert!(sub.is_empty());
        assert_eq!(src.parent(&video.location), local::location(root));
    }

    #[test]
    fn missing_paths_are_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let src = source(dir.path());
        let missing = dir.path().join("nope");
        assert!(matches!(
            src.list(missing.to_str()),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            src.open(missing.to_str().unwrap()),
            Err(Error::NotFound(_))
        ));
        assert_eq!(src.kind(), SourceKind::Local);
        let root = local::location(dir.path()).unwrap();
        assert!(src.describe().contains(&root));
    }

    #[cfg(windows)]
    #[test]
    fn the_drives_are_a_folder_above_their_files() {
        let drive = |mount: &str, device: &str, id: Option<&str>| volume::Volume {
            mount: mount.into(),
            device: device.into(),
            id: id.map(str::to_string),
        };
        let volumes = [
            drive("C:/", "C:", None),
            drive("E:/", "Films (E:)", Some("AAAA-0001")),
        ];
        let list = list_in(&volumes, volume::REMOVABLE_ROOT).unwrap();
        let got: Vec<_> = list
            .iter()
            .map(|e| (e.name.as_str(), e.location.as_str(), e.kind))
            .collect();
        assert_eq!(
            got,
            [
                ("C:", "C:/", EntryKind::Directory),
                ("Films (E:)", "volume:AAAA-0001", EntryKind::Directory),
            ]
        );
        for (location, up) in [
            ("C:/Videos/a.mkv", Some("C:/Videos")),
            ("C:/Videos", Some("C:/")),
            ("C:/", Some("drives:")),
            ("volume:AAAA-0001/Clips", Some("volume:AAAA-0001")),
            ("volume:AAAA-0001", Some("drives:")),
            ("drives:", None),
            ("//nas/films/a.mkv", Some("//nas/films/")),
        ] {
            assert_eq!(parent_in(&volumes, location).as_deref(), up, "{location}");
        }
    }

    #[test]
    fn libraries_on_cards_that_are_out() {
        let card = LibraryConfig {
            id: "lib".into(),
            name: "Clips".into(),
            folder: "Clips".into(),
            card: Some(crate::config::CardRef {
                id: "FFFF-0000".into(),
                label: "SDCARD".into(),
            }),
        };
        let src = LocalSource::library(&card);
        assert_eq!(src.root(), "volume:FFFF-0000/Clips");
        assert_eq!(src.kind(), SourceKind::Library);
        assert!(matches!(src.list(None), Err(Error::NotInserted)));
        assert!(matches!(
            src.open("volume:FFFF-0000/Clips/a.mp4"),
            Err(Error::NotInserted)
        ));
        assert_eq!(
            src.parent("volume:FFFF-0000/Clips/a.mp4").as_deref(),
            Some("volume:FFFF-0000/Clips")
        );
        assert_eq!(
            src.parent("volume:FFFF-0000/Clips").as_deref(),
            Some("volume:FFFF-0000")
        );
        let above = cfg!(windows).then(|| volume::REMOVABLE_ROOT.to_string());
        assert_eq!(src.parent("volume:FFFF-0000"), above, "not mounted");
        assert!(src.can_delete());
        assert!(matches!(
            src.delete("volume:FFFF-0000/Clips/a.mp4"),
            Err(Error::NotInserted)
        ));
    }

    #[test]
    fn deletes_files_and_refuses_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = root.join("Sub");
        let clip = root.join("Clip.mp4");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&clip, b"data").unwrap();
        let src = source(root);
        assert!(src.can_delete());

        assert!(matches!(
            src.delete(folder.to_str().unwrap()),
            Err(Error::Unsupported(_))
        ));
        assert!(folder.exists());

        src.delete(clip.to_str().unwrap()).unwrap();
        assert!(!clip.exists());
        assert!(matches!(
            src.delete(clip.to_str().unwrap()),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn sidecars_at_finds_files_on_cards_and_local_folders() {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path();
        let movies = mount.join("Movies");
        std::fs::create_dir(&movies).unwrap();
        std::fs::write(movies.join("Clip%20#1.mkv"), b"video").unwrap();
        std::fs::write(movies.join("Clip%20#1.srt"), b"1").unwrap();
        std::fs::write(movies.join("Clip%20#1.zh.srt"), b"1").unwrap();
        std::fs::write(movies.join("Clip%20#1.funscript"), b"{}").unwrap();
        std::fs::write(mount.join("Top.mp4"), b"video").unwrap();
        std::fs::write(mount.join("Top.en.srt"), b"1").unwrap();

        let volumes = [volume::Volume {
            mount: mount.to_path_buf(),
            device: "/dev/mmcblk0p1".into(),
            id: Some("AAAA-0001".into()),
        }];
        let on_card = |location: &str| {
            sidecars_in(&volumes, &Entry::new("", location, EntryKind::Video)).unwrap()
        };
        let sub = on_card("volume:AAAA-0001/Movies/Clip%20#1.mkv");
        let sub_locs: Vec<_> = sub
            .subtitles
            .iter()
            .map(|s| (s.location.as_str(), s.language.as_deref()))
            .collect();
        assert_eq!(
            sub_locs,
            [
                ("volume:AAAA-0001/Movies/Clip%20#1.srt", None),
                ("volume:AAAA-0001/Movies/Clip%20#1.zh.srt", Some("zh")),
            ]
        );
        assert_eq!(
            sub.scripts[0].location,
            "volume:AAAA-0001/Movies/Clip%20#1.funscript"
        );

        let top = on_card("volume:AAAA-0001/Top.mp4");
        assert_eq!(top.subtitles.len(), 1);
        assert_eq!(top.subtitles[0].location, "volume:AAAA-0001/Top.en.srt");

        let local =
            LocalSource::sidecars_at(movies.join("Clip%20#1.mkv").to_str().unwrap()).unwrap();
        assert_eq!(local.subtitles.len(), 2);
        assert_eq!(local.scripts.len(), 1);
    }
}
