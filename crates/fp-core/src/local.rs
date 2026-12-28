//! Files on this system's own disks, as locations.
//!
//! A location is the file's path with forward slashes on every system
//! (`/home/deck/Videos/a.mkv`, `C:/Users/me/Videos/a.mkv`,
//! `//nas/films/a.mkv`), which Windows takes too, so code that splits
//! locations needs to know one separator only.

use std::borrow::Cow;
use std::path::Path;

/// The location of the file or folder at `path`. `None` for a path that
/// isn't valid Unicode.
pub fn location(path: &Path) -> Option<String> {
    path.to_str().map(|p| normal(p).into_owned())
}

/// `path` as [`location`] writes it.
#[cfg(not(windows))]
pub fn normal(path: &str) -> Cow<'_, str> {
    Cow::Borrowed(path)
}

/// `path` as [`location`] writes it: forward slashes, a capital drive
/// letter, and without the `\\?\` that `canonicalize` puts before it.
#[cfg(windows)]
pub fn normal(path: &str) -> Cow<'_, str> {
    let mut out = match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!("//{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(path).to_string(),
    };
    if out.contains('\\') {
        out = out.replace('\\', "/");
    }
    if has_drive(&out) {
        out[..1].make_ascii_uppercase();
    }
    if out == path {
        Cow::Borrowed(path)
    } else {
        Cow::Owned(out)
    }
}

/// Whether `location` is a full path on this system, not a URL, a card's
/// location or a source's.
pub fn is_path(location: &str) -> bool {
    location.starts_with('/')
        || cfg!(windows) && (has_drive(location) || location.starts_with('\\'))
}

/// Whether it starts with a drive letter and a slash: `C:/`.
fn has_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_card_locations_are_no_paths() {
        assert!(is_path("/home/deck/a.mkv"));
        for other in [
            "",
            "a.mkv",
            "http://nas/a.mkv",
            "volume:1A2B-3C4D/a.mkv",
            "source://source/x/webdav/a.mkv",
            "plex://source/x",
        ] {
            assert!(!is_path(other), "{other}");
        }
        assert_eq!(is_path("C:/Videos/a.mkv"), cfg!(windows));
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths_get_one_spelling() {
        for (path, location) in [
            (r"C:\Videos\a.mkv", "C:/Videos/a.mkv"),
            (r"c:/Videos\a.mkv", "C:/Videos/a.mkv"),
            (r"\\?\C:\Videos", "C:/Videos"),
            (r"\\nas\films\a.mkv", "//nas/films/a.mkv"),
            (r"\\?\UNC\nas\films", "//nas/films"),
        ] {
            assert_eq!(normal(path), location);
            assert!(is_path(path) && is_path(location));
        }
    }
}
