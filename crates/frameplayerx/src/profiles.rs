//! Profiles: each person's own sources, sign-ins, history, downloads and
//! settings, in the folders [`fp_core::dirs`] gives the open one.
//!
//! The first profile is the files that were there before any other, which
//! older versions open; it can't be deleted. Each profile's name, colour and
//! PIN are in its own `profile.json`, so the profiles are simply the folders
//! that have one: no list to lose. Only a profile someone deleted is marked
//! so ([`delete`]), and nothing else is ever deleted as one.

use fp_core::dirs::{self, PROFILES};
use fp_core::unread::{self, Unread};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How many characters a name may have.
pub const NAME_MAX: usize = 20;
/// How many colours a profile can be given ([`crate::ui::theme::PROFILE`]).
pub const COLOURS: u8 = 8;
/// The folder on a card holding the other profiles' downloads, beside the
/// first profile's ([`crate::services::downloads::CARD_FOLDER`]): a copy cleaning that
/// one deletes any folder its own library doesn't list.
pub const CARD_FOLDER: &str = ".frameplayerx-profiles";

const FILE: &str = "profile.json";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    /// `None` for the first profile.
    #[serde(skip)]
    pub id: Option<String>,
    pub name: String,
    pub colour: u8,
    /// The PIN's hash ([`crate::pin`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    /// A picture from the set FramePlayerX has, by name
    /// ([`crate::ui::profiles::PICTURES`]); with none, the initial shows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// A picture of its own, kept in its folder: its media server account's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<OwnPicture>,
    /// Unix seconds: the profiles are listed in the order they were made.
    pub created: u64,
    /// What a newer version saved, kept.
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
    /// What it saved in another form than this one reads.
    #[serde(skip)]
    unread: Unread,
}

/// A profile's picture of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnPicture {
    /// Its file in the profile's folder, named anew each time it changes.
    pub file: String,
    /// The source whose account it is.
    pub source: String,
}

/// How many pixels across a picture of its own is kept.
const PICTURE_PX: u32 = 256;

impl Profile {
    pub fn is_first(&self) -> bool {
        self.id.is_none()
    }

    fn folder(&self) -> PathBuf {
        dirs::profile_dir(dirs::config_dir(), self.id.as_deref())
    }

    /// Where its picture of its own is.
    pub fn picture_path(&self) -> Option<PathBuf> {
        let p = self.picture.as_ref()?;
        // Only a plain name in its own folder.
        (!p.file.contains(['/', '\\']) && !p.file.starts_with('.'))
            .then(|| self.folder().join(&p.file))
    }

    /// Makes `image` its picture, as `source`'s account has it: cut square
    /// from its middle and made small. False when it isn't a picture.
    pub fn set_picture(&mut self, image: &[u8], source: &str) -> std::io::Result<bool> {
        let Some(file) = write_picture(&self.folder(), image)? else {
            return Ok(false);
        };
        self.clear_picture();
        self.picture = Some(OwnPicture {
            file,
            source: source.to_string(),
        });
        self.icon = None;
        Ok(true)
    }

    /// Goes back to the initial, or to `icon` from the set.
    pub fn set_icon(&mut self, icon: Option<&str>) {
        self.clear_picture();
        self.icon = icon.map(str::to_string);
    }

    fn clear_picture(&mut self) {
        if let Some(path) = self.picture_path() {
            let _ = std::fs::remove_file(path);
        }
        self.picture = None;
    }

    /// The name, or the first letter of it for a picture.
    pub fn initial(&self) -> String {
        self.name
            .chars()
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default()
    }

    /// Saves its name, colour and PIN.
    pub fn save(&self) -> std::io::Result<()> {
        self.save_in(&dirs::config_dir())
    }

    fn save_in(&self, config: &Path) -> std::io::Result<()> {
        let mut now = serde_json::to_value(self).map_err(std::io::Error::other)?;
        self.unread.put_back(&mut now);
        let mut json = serde_json::to_vec_pretty(&now).map_err(std::io::Error::other)?;
        json.push(b'\n');
        fp_core::files::write_private(&file(config, self.id.as_deref()), &json)
    }
}

fn file(config: &Path, id: Option<&str>) -> PathBuf {
    dirs::profile_dir(config.to_path_buf(), id).join(FILE)
}

fn read(config: &Path, id: Option<&str>) -> Option<Profile> {
    let path = file(config, id);
    let data = std::fs::read(&path).ok()?;
    let saved: serde_json::Value = serde_json::from_slice(&data)
        .inspect_err(|e| log::warn!("profile {}: {e}", path.display()))
        .ok()?;
    let (mut p, kept) = unread::read::<Profile>(&saved)?;
    if p.pin.is_none() && saved.get("pin").is_some_and(|pin| !pin.is_null()) {
        // Locked all the same: one no PIN opens.
        p.pin = Some(String::new());
    }
    p.id = id.map(str::to_string);
    p.unread = Unread::new(&saved, &kept, &p);
    if !p.unread.is_empty() {
        log::warn!(
            "profile {}: can't read {}",
            path.display(),
            p.unread.names().join(", ")
        );
    }
    Some(p)
}

/// Writes `image` into `folder` as a picture of a profile's own: cut
/// square from its middle and made small. Its file's name; `None` when it
/// isn't a picture.
pub fn write_picture(folder: &Path, image: &[u8]) -> std::io::Result<Option<String>> {
    let Ok(img) = image::load_from_memory(image) else {
        return Ok(None);
    };
    let side = img.width().min(img.height());
    let img = img
        .crop_imm(
            (img.width() - side) / 2,
            (img.height() - side) / 2,
            side,
            side,
        )
        .resize_exact(
            PICTURE_PX,
            PICTURE_PX,
            image::imageops::FilterType::Triangle,
        );
    let file = format!("picture-{}.png", fp_core::time::now_ms());
    std::fs::create_dir_all(folder)?;
    img.save_with_format(folder.join(&file), image::ImageFormat::Png)
        .map_err(std::io::Error::other)?;
    Ok(Some(file))
}

/// Whether source `c` can give the open profile its account's picture:
/// Jellyfin, Emby and Plex, signed in.
pub fn has_account_picture(c: &fp_sources::SourceConfig) -> bool {
    use fp_sources::SourceConfig as C;
    match c {
        C::MediaBrowser(m) => m.access_token.is_some() || m.credentials.is_some(),
        C::Plex(p) => !p.access_token.is_empty(),
        _ => false,
    }
}

/// Whether profile `open` may change profile `p`: the first is changed only
/// from itself.
pub fn may_change(open: &Profile, p: &Profile) -> bool {
    !p.is_first() || open.is_first()
}

/// Whether profile `open` has to give profile `p`'s PIN to change or delete
/// it: always but for one's own, and for the first, which can so help
/// someone who forgot theirs.
pub fn asks_pin(open: &Profile, p: &Profile) -> bool {
    p.pin.is_some() && p.id != open.id && !open.is_first()
}

/// Whether `id` could name a profile's folder.
pub fn valid_id(id: &str) -> bool {
    (4..=16).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Every profile, the first first and the others in the order they were
/// made. The first is there, unnamed, before anyone names it.
pub fn list() -> Vec<Profile> {
    list_in(&dirs::config_dir())
}

fn list_in(config: &Path) -> Vec<Profile> {
    let mut others: Vec<Profile> = names_in(config)
        .filter(|name| valid_id(name))
        .filter_map(|id| read(config, Some(&id)))
        .collect();
    others.sort_by(|a, b| a.created.cmp(&b.created).then(a.id.cmp(&b.id)));
    let first = read(config, None).unwrap_or_default();
    std::iter::once(first).chain(others).collect()
}

/// What is in the folder of the profiles after the first.
fn names_in(config: &Path) -> impl Iterator<Item = String> + use<> {
    std::fs::read_dir(config.join(PROFILES))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
}

/// Every profile's id, `None` for the first: those too whose file can't be
/// read.
pub fn ids() -> Vec<Option<String>> {
    let others = names_in(&dirs::config_dir()).filter(|name| valid_id(name));
    std::iter::once(None).chain(others.map(Some)).collect()
}

/// A new profile, saved.
pub fn create(name: &str, colour: u8) -> std::io::Result<Profile> {
    create_in(&dirs::config_dir(), name, colour)
}

fn create_in(config: &Path, name: &str, colour: u8) -> std::io::Result<Profile> {
    let mut bytes = [0u8; 4];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .map_err(|_| std::io::Error::other("no randomness for a profile's name"))?;
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let p = Profile {
        id: Some(id),
        name: name.trim().chars().take(NAME_MAX).collect(),
        colour: colour % COLOURS,
        created: fp_core::time::unix_now() as u64,
        ..Profile::default()
    };
    p.save_in(config)?;
    Ok(p)
}

/// What a deleted profile's mark ends in, after its id.
const DELETED: &str = ".deleted";

/// Deletes profile `id`: it is gone from the list at once, and marked so
/// that [`clear_deleted`] finds what it had.
pub fn delete(id: &str) -> std::io::Result<()> {
    delete_in(&dirs::config_dir(), id)
}

fn delete_in(config: &Path, id: &str) -> std::io::Result<()> {
    if !valid_id(id) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mark = config.join(PROFILES).join(format!("{id}{DELETED}"));
    std::fs::write(&mark, b"")?;
    match std::fs::remove_file(file(config, Some(id))) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            // It stays, so nothing of it may go.
            let _ = std::fs::remove_file(&mark);
            Err(e)
        }
        _ => Ok(()),
    }
}

fn deleted_in(config: &Path) -> Vec<String> {
    names_in(config)
        .filter_map(|name| Some(name.strip_suffix(DELETED)?.to_string()))
        .filter(|id| valid_id(id))
        .collect()
}

/// Deletes all the deleted profiles had: their sources, history, settings
/// and downloads, on the headset and on the cards in it, and the thumbnails
/// no other profile uses. Their marks stay, for a card that is out, and for
/// a file still open, which Windows doesn't delete. Not on the frame loop.
pub fn clear_deleted() {
    for id in deleted_in(&dirs::config_dir()) {
        if let Err(e) = fp_library::forget_profile_thumbnails(&shared_thumbnails_dir(), &id) {
            log::warn!("thumbnails of a deleted profile: {e}");
        }
        let own = [dirs::config_dir(), dirs::data_dir(), dirs::cache_dir()]
            .map(|base| dirs::profile_dir(base, Some(&id)));
        let on_cards = fp_core::volume::mounted()
            .into_iter()
            .map(|v| v.mount.join(CARD_FOLDER).join(&id));
        for f in own.into_iter().chain(on_cards) {
            match std::fs::remove_dir_all(&f) {
                Ok(()) => log::info!("deleted {} of a deleted profile", f.display()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => log::warn!("deleting {}: {e}", f.display()),
            }
        }
    }
}

/// The thumbnails every profile shares ([`fp_library::SharedThumbnails`]).
pub fn shared_thumbnails_dir() -> PathBuf {
    dirs::cache_dir().join("shared-thumbnails")
}

/// Opens profile `p`'s folders.
pub fn open(p: &Profile) {
    dirs::set_profile(p.id.as_deref());
}

/// The open profile.
pub fn current() -> Profile {
    let id = dirs::profile();
    read(&dirs::config_dir(), id.as_deref()).unwrap_or(Profile {
        id,
        ..Profile::default()
    })
}

/// Whether a source can be copied to another profile: not Plex, whose
/// linking makes a source of its own.
pub fn copyable(c: &fp_sources::SourceConfig) -> bool {
    !matches!(c, fp_sources::SourceConfig::Plex(_))
}

/// Whether a copy of `c` asks the new profile's person to sign in: a media
/// server or a feed's sign-in is that person's own. A file share's is kept.
pub fn copy_signs_in(c: &fp_sources::SourceConfig) -> bool {
    use fp_sources::SourceConfig as C;
    match c {
        C::MediaBrowser(_) => true,
        C::DeoVr(f) | C::HereSphere(f) => f.credentials.is_some(),
        _ => false,
    }
}

/// `c` for another profile, without the sign-in [`copy_signs_in`] leaves
/// out. No form saves a source so, which is how [`needs_sign_in`] tells:
/// accounts without a password are signed in to like any other.
pub fn copy_for_another(c: &fp_sources::SourceConfig) -> fp_sources::SourceConfig {
    use fp_sources::SourceConfig as C;
    let mut c = c.clone();
    match &mut c {
        C::MediaBrowser(m) => {
            m.credentials = None;
            m.access_token = None;
            m.user_id = None;
        }
        C::DeoVr(f) | C::HereSphere(f) => {
            f.credentials = f.credentials.as_ref().map(|_| Default::default());
        }
        _ => {}
    }
    c
}

/// Whether source `c` has to be signed in to before it can be opened: one
/// copied from another profile ([`copy_for_another`]).
pub fn needs_sign_in(c: &fp_sources::SourceConfig) -> bool {
    use fp_sources::SourceConfig as C;
    match c {
        C::MediaBrowser(m) => m.access_token.is_none() && m.credentials.is_none(),
        C::DeoVr(f) | C::HereSphere(f) => f
            .credentials
            .as_ref()
            .is_some_and(|c| c.username.is_empty()),
        _ => false,
    }
}

/// Starts profile `p`'s files: `sources` copied to it, and settings with the
/// headset's of `from` and the PINs it has for those sources, What's New
/// already seen.
pub fn start(
    p: &Profile,
    sources: &[fp_sources::SourceConfig],
    from: &crate::settings::Settings,
) -> fp_sources::Result<()> {
    let config = dirs::profile_dir(dirs::config_dir(), p.id.as_deref());
    first_settings(sources, from).save(&config.join("settings.json"))?;
    if !sources.is_empty() {
        fp_sources::save_configs(&config.join("sources.json"), sources)?;
    }
    Ok(())
}

/// A new profile's settings: the headset's from `from`, the PINs of the
/// `sources` it has from there, and what those start with when added.
fn first_settings(
    sources: &[fp_sources::SourceConfig],
    from: &crate::settings::Settings,
) -> crate::settings::Settings {
    let mut settings = crate::settings::Settings {
        seen_version: Some(env!("CARGO_PKG_VERSION").to_string()),
        ..Default::default()
    };
    settings.take_headset(from);
    settings.source_pins = from
        .source_pins
        .iter()
        .filter(|(id, _)| sources.iter().any(|s| s.id() == id.as_str()))
        .map(|(id, pin)| (id.clone(), pin.clone()))
        .collect();
    for s in sources {
        settings.new_source(s);
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_leaves_a_server_sign_in_behind() {
        use fp_sources::{Credentials, SourceConfig as C};
        let login = Some(Credentials {
            username: "bea".into(),
            password: std::process::id().to_string(),
        });
        let jellyfin: C = serde_json::from_value(serde_json::json!({
            "type": "mediabrowser", "id": "j", "name": "Jellyfin",
            "url": "http://nas:8096", "access_token": std::process::id().to_string(),
            "user_id": "u"
        }))
        .unwrap();
        let C::MediaBrowser(mut m) = jellyfin.clone() else {
            panic!("{jellyfin:?}")
        };
        m.credentials = login.clone();
        let jellyfin = C::MediaBrowser(m);
        assert!(copy_signs_in(&jellyfin) && !needs_sign_in(&jellyfin));
        let copy = copy_for_another(&jellyfin);
        assert!(needs_sign_in(&copy), "{copy:?}");
        let C::MediaBrowser(m) = &copy else {
            panic!("{copy:?}")
        };
        assert_eq!((m.url.as_str(), m.id.as_str()), ("http://nas:8096", "j"));
        let share: C = serde_json::from_value(serde_json::json!({
            "type": "smb", "id": "s", "name": "NAS", "host": "nas", "share": "films"
        }))
        .unwrap();
        let C::Smb(mut s) = share.clone() else {
            panic!("{share:?}")
        };
        s.credentials = login;
        let share = C::Smb(s);
        assert!(!copy_signs_in(&share));
        assert_eq!(
            copy_for_another(&share),
            share,
            "a share keeps its password"
        );
        assert!(!needs_sign_in(&share));
        let feed: C = serde_json::from_value(serde_json::json!({
            "type": "deovr", "id": "d", "name": "Feed", "url": "http://nas/deovr"
        }))
        .unwrap();
        let C::DeoVr(mut d) = feed.clone() else {
            panic!("{feed:?}")
        };
        assert!(!needs_sign_in(&copy_for_another(&feed)), "it has none");
        // An account without a password is signed in to like any other.
        d.credentials = Some(Credentials {
            username: "bea".into(),
            ..Default::default()
        });
        let feed = C::DeoVr(d);
        assert!(!needs_sign_in(&feed) && needs_sign_in(&copy_for_another(&feed)));
    }

    #[test]
    fn a_source_with_a_pin_keeps_it_in_a_new_profile() {
        let share = |id: &str| -> fp_sources::SourceConfig {
            serde_json::from_value(serde_json::json!({
                "type": "smb", "id": id, "name": "NAS", "host": "nas", "share": "films"
            }))
            .unwrap()
        };
        let mut from = crate::settings::Settings::default();
        for id in ["copied", "left"] {
            from.source_pins.insert(id.into(), id.into());
        }
        let new = first_settings(&[share("copied"), share("open")], &from);
        assert_eq!(new.source_pins, [("copied".into(), "copied".into())].into());
    }

    #[test]
    fn a_copied_add_on_starts_without_queue_all() {
        let source = |json| -> fp_sources::SourceConfig { serde_json::from_value(json).unwrap() };
        let add_on = source(serde_json::json!({
            "type": "add_on", "id": "films", "name": "Films", "add_on": "films"
        }));
        let share = source(serde_json::json!({
            "type": "smb", "id": "nas", "name": "NAS", "host": "nas", "share": "films"
        }));
        let new = first_settings(&[add_on, share], &crate::settings::Settings::default());
        assert!(!new.queue_all("films") && new.queue_all("nas"));
    }

    #[test]
    fn an_account_without_a_password_is_signed_in() {
        use fp_sources::SourceConfig as C;
        let kids: C = serde_json::from_value(serde_json::json!({
            "type": "mediabrowser", "id": "j", "name": "Jellyfin", "url": "http://nas:8096",
            "credentials": {"username": "kids", "password": ""}
        }))
        .unwrap();
        assert!(!needs_sign_in(&kids), "{kids:?}");
        assert!(needs_sign_in(&copy_for_another(&kids)));
    }

    #[test]
    fn a_profile_keeps_what_a_newer_version_saved() {
        let p: Profile =
            serde_json::from_str(r#"{"name":"Ana","colour":3,"created":5,"avatar":"cat"}"#)
                .unwrap();
        assert_eq!((p.name.as_str(), p.colour, p.created), ("Ana", 3, 5));
        let back = serde_json::to_value(&p).unwrap();
        assert_eq!(back["avatar"], "cat");
        assert!(back.get("pin").is_none(), "{back}");
        assert_eq!(p.initial(), "A");
    }

    #[test]
    fn what_another_version_saved_differently_costs_no_one_their_profile() {
        let dir = std::env::temp_dir().join(format!("fpx-unread-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ana = create_in(&dir, "Ana", 3).unwrap();
        let id = ana.id.as_deref();
        std::fs::write(
            file(&dir, id),
            r#"{"name":"Ana","colour":"teal","pin":{"by":"face"},"created":5}"#,
        )
        .unwrap();
        let mut p = list_in(&dir).remove(1);
        assert_eq!((p.name.as_str(), p.colour, p.created), ("Ana", 0, 5));
        let pin = p.pin.clone().expect("still locked");
        assert!(!crate::pin::verify(&pin, "") && !crate::pin::verify(&pin, "0000"));
        p.name = "Anna".into();
        p.save_in(&dir).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(file(&dir, id)).unwrap()).unwrap();
        assert_eq!(saved["name"], "Anna");
        assert_eq!(saved["colour"], "teal");
        assert_eq!(saved["pin"]["by"], "face");
        // The first profile takes the PIN off.
        p.pin = None;
        p.save_in(&dir).unwrap();
        assert_eq!(list_in(&dir)[1].pin, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_profile_someone_deleted_is_deleted() {
        let dir = std::env::temp_dir().join(format!("fpx-deleted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bea = create_in(&dir, "Bea", 1).unwrap();
        let kai = create_in(&dir, "Kai", 2).unwrap();
        std::fs::write(file(&dir, kai.id.as_deref()), "{ not json").unwrap();
        assert_eq!(list_in(&dir).len(), 2, "Kai's file can't be read");
        assert_eq!(deleted_in(&dir), Vec::<String>::new());
        let id = bea.id.unwrap();
        delete_in(&dir, &id).unwrap();
        assert_eq!(list_in(&dir).len(), 1);
        assert_eq!(deleted_in(&dir), vec![id]);
        assert!(delete_in(&dir, "../x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profiles_are_the_folders_that_have_one() {
        let dir = std::env::temp_dir().join(format!("fpx-profiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            list_in(&dir),
            vec![Profile::default()],
            "the first, unnamed"
        );
        let first = Profile {
            name: "Sam".into(),
            ..Profile::default()
        };
        first.save_in(&dir).unwrap();
        let b = create_in(&dir, "  Bea is a long name for a profile  ", 9).unwrap();
        assert_eq!(b.name.chars().count(), NAME_MAX);
        assert_eq!(b.colour, 1);
        // Something else in the folder is no profile.
        std::fs::create_dir_all(dir.join(PROFILES).join("notes")).unwrap();
        let listed = list_in(&dir);
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert!(listed[0].is_first() && listed[0].name == "Sam");
        assert_eq!(listed[1], b);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picture_of_its_own_is_kept_small_and_square() {
        let dir = std::env::temp_dir().join(format!("fpx-picture-{}", std::process::id()));
        let mut png = Vec::new();
        image::RgbImage::new(600, 300)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let file = write_picture(&dir, &png).unwrap().unwrap();
        let kept = image::open(dir.join(&file)).unwrap();
        assert_eq!((kept.width(), kept.height()), (PICTURE_PX, PICTURE_PX));
        assert_eq!(write_picture(&dir, b"not a picture").unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_first_profile_changes_itself() {
        let first = Profile::default();
        let bea = Profile {
            id: Some("a1b2c3d4".into()),
            ..Profile::default()
        };
        assert!(may_change(&first, &first) && may_change(&first, &bea));
        assert!(may_change(&bea, &bea));
        assert!(!may_change(&bea, &first));
        let kai = Profile {
            id: Some("0a0b0c0d".into()),
            pin: Some(String::new()),
            ..Profile::default()
        };
        assert!(asks_pin(&bea, &kai));
        assert!(!asks_pin(&kai, &kai) && !asks_pin(&first, &kai) && !asks_pin(&kai, &bea));
    }

    #[test]
    fn ids_are_short_hex() {
        assert!(valid_id("a1b2c3d4"));
        assert!(!valid_id("../x"));
        assert!(!valid_id(""));
        assert!(!valid_id("profiles"));
    }
}
