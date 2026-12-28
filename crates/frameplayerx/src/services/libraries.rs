//! Libraries: folders on the headset or on a microSD card or USB drive,
//! each a source of its own whose videos are scanned into the media
//! library. A card's library knows the card by its filesystem ID
//! ([`fp_core::volume`]), so two cards with the same folders stay apart.

use fp_core::volume::{self, Volume};
use fp_sources::{CardRef, LibraryConfig, SourceConfig};
use std::path::{Path, PathBuf};

/// Why a folder can't be a library; [`crate::errors::folder`] puts it in
/// words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderError {
    NotFound,
    /// It isn't a full path.
    NotWhole,
    /// Its name can't be read.
    Name,
    /// The folder cards and drives are in, or a whole Windows drive's.
    HoldsDrives,
    /// On a card with no ID to know it by.
    NoCardId,
}

/// The library of the folder at `path`: on a card, by the card's ID.
pub fn config_for(id: String, name: String, path: &Path) -> Result<LibraryConfig, FolderError> {
    if path.is_absolute() && !path.is_dir() {
        return Err(FolderError::NotFound);
    }
    config_in(&volume::mounted(), id, name, path)
}

/// [`config_for`] with the cards `volumes` mounted.
pub fn config_in(
    volumes: &[Volume],
    id: String,
    name: String,
    path: &Path,
) -> Result<LibraryConfig, FolderError> {
    if !path.is_absolute() {
        return Err(FolderError::NotWhole);
    }
    let path: PathBuf = path.components().collect();
    let text = fp_core::local::location(&path).ok_or(FolderError::Name)?;
    if volume::holds_drives(&text) {
        return Err(FolderError::HoldsDrives);
    }
    let stable = volume::stable_in(volumes, &text);
    if let Some((card, folder)) = volume::split(&stable) {
        let label = volumes
            .iter()
            .find(|v| v.id.as_deref() == Some(card))
            .map(Volume::name)
            .unwrap_or_default();
        return Ok(LibraryConfig {
            id,
            name,
            folder: folder.into(),
            card: Some(CardRef {
                id: card.to_string(),
                label,
            }),
        });
    }
    if path.starts_with(volume::REMOVABLE_ROOT) {
        let holds_a_card = |v: &Volume| v.mount != path && v.mount.starts_with(&path);
        return Err(if volumes.iter().any(holds_a_card) {
            FolderError::HoldsDrives
        } else {
            FolderError::NoCardId
        });
    }
    Ok(LibraryConfig {
        id,
        name,
        folder: text.into(),
        card: None,
    })
}

/// The name of the library in `others` whose folder holds `config`'s, is
/// inside it, or is the same.
pub fn overlap<'a>(config: &LibraryConfig, others: &'a [SourceConfig]) -> Option<&'a str> {
    let root = config.root();
    others
        .iter()
        .filter_map(|c| match c {
            SourceConfig::Library(l) if l.id != config.id => Some(l),
            _ => None,
        })
        .find(|l| {
            let other = l.root();
            within(&root, &other) || within(&other, &root)
        })
        .map(|l| l.name.as_str())
}

fn within(inner: &str, outer: &str) -> bool {
    inner
        .strip_prefix(outer)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Where to scan a library now: its folder, and what its videos are
/// located under when it is on a card. `None` while the card is out.
pub fn scan_target(config: &LibraryConfig) -> Option<(PathBuf, Option<String>)> {
    let root = config.root();
    let path = PathBuf::from(volume::resolve(&root)?.as_ref());
    Some((path, config.card.is_some().then_some(root)))
}

/// Whether a library's folder can be reached: always on the headset, on a
/// card while it is in.
pub fn present(config: &LibraryConfig) -> bool {
    volume::present(&config.root())
}

/// Folders worth offering for a new library: the usual video folders and
/// the top of each card or of a PC's drive, unless a library has them
/// already.
pub fn suggestions(configs: &[SourceConfig]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = fp_core::dirs::home() {
        for d in ["Videos", "Downloads", "Movies"] {
            out.push(home.join(d));
        }
    }
    out.extend(
        volume::mounted()
            .into_iter()
            .filter(|v| cfg!(windows) || v.id.is_some())
            .map(|v| v.mount.components().collect()),
    );
    out.retain(|p| {
        config_for(String::new(), String::new(), p).is_ok_and(|c| overlap(&c, configs).is_none())
    });
    out
}

/// A location for people: where a file on a card is now, or that the card
/// is out.
pub fn display_location(location: &str) -> String {
    match volume::resolve(location) {
        Some(path) if cfg!(windows) && fp_core::local::is_path(&path) => path.replace('/', "\\"),
        Some(path) => path.into_owned(),
        None => match volume::split(location) {
            Some((_, "")) | None => tr!("location-card-out").to_string(),
            Some((_, path)) => tr!("location-on-card-out", path = path),
        },
    }
}

/// A name for the library of `path`: its folder's, or the card's for the
/// top of a card.
pub fn default_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two cards, the folder that holds them, and one on the device itself.
    #[cfg(not(windows))]
    mod places {
        pub const SDCARD: &str = "/run/media/deck/SDCARD";
        pub const USB: &str = "/run/media/deck/USB";
        pub const ABOVE: &str = "/run/media/deck";
        pub const VIDEOS: &str = "/home/deck/Videos";
    }
    #[cfg(windows)]
    mod places {
        pub const SDCARD: &str = "E:/";
        pub const USB: &str = "F:/";
        pub const ABOVE: &str = "C:/";
        pub const VIDEOS: &str = "C:/Users/deck/Videos";
    }
    use places::{ABOVE, SDCARD, USB, VIDEOS};

    fn card(mount: &str, id: &str) -> Volume {
        Volume {
            mount: PathBuf::from(mount),
            device: "/dev/mmcblk0p1".into(),
            id: Some(id.into()),
        }
    }

    fn lib(volumes: &[Volume], id: &str, path: &str) -> LibraryConfig {
        config_in(volumes, id.into(), id.into(), Path::new(path)).unwrap()
    }

    #[test]
    fn folders_on_cards_are_kept_by_the_card() {
        let v = [card(SDCARD, "AAAA-0001")];
        let c = lib(&v, "clips", &format!("{SDCARD}/Clips/"));
        assert_eq!(c.folder, PathBuf::from("Clips"));
        assert_eq!(
            c.card,
            Some(CardRef {
                id: "AAAA-0001".into(),
                label: v[0].name(),
            })
        );
        assert_eq!(c.root(), "volume:AAAA-0001/Clips");
        let whole = lib(&v, "card", SDCARD);
        assert_eq!(whole.root(), "volume:AAAA-0001");

        let movies = format!("{VIDEOS}/Movies");
        let home = lib(&v, "movies", &movies);
        assert_eq!(home.card, None);
        assert_eq!(home.root(), movies);

        let refused = |p: &str| config_in(&v, "x".into(), "x".into(), Path::new(p)).unwrap_err();
        assert_eq!(refused("Videos"), FolderError::NotWhole);
        // The one the cards are in, or all of Windows.
        assert_eq!(refused(ABOVE), FolderError::HoldsDrives);
        if cfg!(windows) {
            assert_eq!(refused("/"), FolderError::NotWhole, "of no drive");
            assert_eq!(lib(&v, "nas", USB).root(), USB, "a drive without an ID");
        } else {
            assert_eq!(refused("/"), FolderError::HoldsDrives);
            assert_eq!(refused(&format!("{USB}/x")), FolderError::NoCardId);
        }
    }

    #[test]
    fn libraries_may_not_overlap() {
        let v = [card(SDCARD, "AAAA-0001"), card(USB, "BBBB-0002")];
        let others: Vec<SourceConfig> = [
            lib(&v, "movies", &format!("{VIDEOS}/Movies")),
            lib(&v, "clips", &format!("{SDCARD}/Clips")),
        ]
        .into_iter()
        .map(SourceConfig::Library)
        .collect();
        let check = |root: &str, p: &str| overlap(&lib(&v, "new", &format!("{root}/{p}")), &others);
        assert_eq!(check(VIDEOS, ""), Some("movies"), "holds one");
        assert_eq!(check(VIDEOS, "Movies/Old"), Some("movies"));
        assert_eq!(check(VIDEOS, "Movies"), Some("movies"));
        assert_eq!(check(VIDEOS, "Movies 2"), None);
        assert_eq!(check(SDCARD, ""), Some("clips"));
        assert_eq!(check(SDCARD, "Trips"), None);
        assert_eq!(check(USB, "Clips"), None, "another card");
        // Editing a library doesn't clash with itself.
        let edited = lib(&v, "movies", &format!("{VIDEOS}/Movies/New"));
        assert_eq!(overlap(&edited, &others), None);
    }
}
