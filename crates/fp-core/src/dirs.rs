//! Folders for config, data and cache: the XDG ones, and on Windows those
//! under `%APPDATA%` and `%LOCALAPPDATA%` unless an XDG variable is set.
//!
//! What belongs to the headset is in [`config_dir`], [`data_dir`] and
//! [`cache_dir`]. What belongs to the person whose profile is open is in
//! the `own_` ones: the same folders for the first profile, so older
//! versions find its files where they always were, and a `profiles/<id>`
//! folder in each for the others.

use std::path::PathBuf;
use std::sync::RwLock;

/// The folder in each of the three that holds the other profiles' folders.
pub const PROFILES: &str = "profiles";

/// The open profile, when it isn't the first.
static PROFILE: RwLock<Option<String>> = RwLock::new(None);

/// Opens profile `id`'s folders, or the first profile's with `None`. Call
/// it only while nothing else reads or writes a profile's files.
pub fn set_profile(id: Option<&str>) {
    *crate::sync::write(&PROFILE) = id.map(str::to_string);
}

/// The open profile, `None` for the first.
pub fn profile() -> Option<String> {
    crate::sync::read(&PROFILE).clone()
}

/// `base`, or profile `id`'s folder in it.
pub fn profile_dir(base: PathBuf, id: Option<&str>) -> PathBuf {
    match id {
        None => base,
        Some(id) => base.join(PROFILES).join(id),
    }
}

/// The open profile's settings, sources and sign-ins.
pub fn own_config_dir() -> PathBuf {
    profile_dir(config_dir(), profile().as_deref())
}

/// The open profile's library, downloads and subtitles.
pub fn own_data_dir() -> PathBuf {
    profile_dir(data_dir(), profile().as_deref())
}

/// The open profile's thumbnails and listings.
pub fn own_cache_dir() -> PathBuf {
    profile_dir(cache_dir(), profile().as_deref())
}

fn from_env(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The user's home folder.
pub fn home() -> Option<PathBuf> {
    from_env(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
}

/// `$var`, else `windows` there and `fallback` in the home folder elsewhere.
fn xdg(var: &str, fallback: &str, windows: &str) -> PathBuf {
    from_env(var)
        .or_else(|| from_env(windows).filter(|_| cfg!(windows)))
        .unwrap_or_else(|| home().unwrap_or_else(|| PathBuf::from(".")).join(fallback))
}

/// `$XDG_CONFIG_HOME/frameplayerx`: the headset's settings, and the first
/// profile's settings, sources and sign-ins.
pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config", "APPDATA").join("frameplayerx")
}

/// `$XDG_DATA_HOME/frameplayerx`: updates and the log, and the first
/// profile's library.
pub fn data_dir() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share", "LOCALAPPDATA").join("frameplayerx")
}

/// `$XDG_CACHE_HOME/frameplayerx`: server pictures, and the first profile's
/// thumbnails.
pub fn cache_dir() -> PathBuf {
    if cfg!(windows) && from_env("XDG_CACHE_HOME").is_none() {
        return data_dir().join("cache");
    }
    xdg("XDG_CACHE_HOME", ".cache", "LOCALAPPDATA").join("frameplayerx")
}

/// Default folder scanned for scripts when none sit next to the video
/// (DeoVR's convention).
pub fn interactive_dir() -> PathBuf {
    data_dir().join("Interactive")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_profile_has_the_base_folders() {
        let base = PathBuf::from("base");
        assert_eq!(profile_dir(base.clone(), None), base);
        assert_eq!(
            profile_dir(base.clone(), Some("a1b2")),
            base.join("profiles").join("a1b2")
        );
    }
}
