//! Videos whose file was renamed, moved or replaced: what each is known by
//! wherever its file goes, and handing what the viewer kept with one to the
//! row its file has now.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use fp_core::fingerprint::{key_size, key_start, movie_hash};
use fp_core::format::{DetectedFormat, Evidence};
use fp_core::source::FileSource;
use fp_core::volume::{self, Mounts};
use rusqlite::{Connection, OptionalExtension, params};

use crate::library::{
    NOTHING_KEPT, ON_THIS_DEVICE, get_conn, json, json_opt, on_inserted_cards, prune_tags,
    query_records, remake_pictures,
};
use crate::record::{TimedTrack, effective_columns, evidence_str, stem_of};
use crate::{
    Error, Library, MediaId, MediaRecord, PickedSubtitles, PickedTracks, Result, SUBTITLE_SCHEME,
};

/// The most earlier entries one video takes over from.
const EARLIER: usize = 4;

/// A video that may be the same one as another, under an earlier location.
#[derive(Clone, Debug)]
pub struct Earlier {
    pub record: MediaRecord,
    pub known_by: Vec<String>,
}

impl Library {
    /// What video `id` is known by wherever its file goes: its file's
    /// [key](fp_core::fingerprint::MovieHash::key) and the ids its server
    /// gives it ([`Entry::ids`](fp_core::Entry::ids)). `None` before anything
    /// looked.
    pub fn known_by(&self, id: MediaId) -> Result<Option<Vec<String>>> {
        self.with(|c| known_by(c, id))
    }

    /// Stores what `rec` is known by, unless a rescan found another file
    /// there since.
    pub fn set_known_by(&self, rec: &MediaRecord, known_by: &[String]) -> Result<()> {
        let known_by = json(&known_by)?;
        self.with(|c| {
            c.execute(
                "UPDATE media SET known_by = ?2
                 WHERE id = ?1 AND location = ?3 AND size IS ?4 AND mtime IS ?5",
                params![
                    rec.id.0,
                    known_by,
                    rec.library_location(),
                    rec.size.and_then(|s| i64::try_from(s).ok()),
                    rec.mtime
                ],
            )?;
            Ok(())
        })?;
        self.note_mount(rec, &Mounts::read())
    }

    /// Notes what the filesystem `rec`'s file is on was mounted from, if the
    /// file is there. A card has its ID in the location.
    fn note_mount(&self, rec: &MediaRecord, mounts: &Mounts) -> Result<()> {
        let from = fp_core::local::is_path(&rec.location)
            .then(|| mounts.holding(Path::new(&rec.location)));
        let Some(from) = from.flatten() else {
            return Ok(());
        };
        self.with(|c| {
            c.prepare_cached(
                "UPDATE media SET mounted_from = ?2 WHERE id = ?1 AND mounted_from IS NOT ?2",
            )?
            .execute(params![rec.id.0, from])?;
            Ok(())
        })
    }

    /// Whether the file of `rec`, on the headset or a card, was deleted,
    /// renamed or moved: not when what it was on isn't mounted, such as a
    /// network folder while its server is off.
    pub fn file_gone(&self, rec: &MediaRecord) -> Result<bool> {
        let from: Option<Option<String>> = self.with(|c| {
            Ok(
                c.prepare_cached("SELECT mounted_from FROM media WHERE id = ?1")?
                    .query_row([rec.id.0], |r| r.get(0))
                    .optional()?,
            )
        })?;
        Ok(volume::gone(&rec.location, from.flatten().as_deref()))
    }

    /// The videos with something to keep that nothing has looked at yet,
    /// last played first.
    pub(crate) fn unidentified(&self) -> Result<Vec<MediaRecord>> {
        let sql = format!(
            "WHERE m.known_by IS NULL AND m.missing = 0 AND NOT {NOTHING_KEPT}{}
             ORDER BY m.last_played DESC, m.id DESC",
            on_inserted_cards()
        );
        self.with(|c| query_records(c, &sql, []))
    }

    /// The videos `id` may take over from, last played first: those with
    /// something to keep whose file had `size` bytes or that share one of
    /// `ids`, and are the same title of a disc. One that was downloaded stays
    /// its own, as it still plays, and one of another source while that is
    /// hidden stays hidden.
    pub fn earlier(&self, id: MediaId, size: Option<u64>, ids: &[String]) -> Result<Vec<Earlier>> {
        if size.is_none() && ids.is_empty() {
            return Ok(Vec::new());
        }
        let hidden = self.hidden();
        let file = size.map_or_else(String::new, |s| format!("{}%", key_start(s)));
        let ids = json(&ids)?;
        let sql = format!(
            "WHERE m.id <> ?1 AND NOT {NOTHING_KEPT}
               AND NOT EXISTS (SELECT 1 FROM downloads d WHERE d.media_id = m.id)
               AND EXISTS (SELECT 1 FROM json_each(m.known_by) k
                           WHERE k.value LIKE ?2 OR k.value IN (SELECT value FROM json_each(?3)))
             ORDER BY m.last_played DESC, m.id DESC"
        );
        self.with(|c| {
            let Some(video) = get_conn(c, id)? else {
                return Ok(Vec::new());
            };
            query_records(c, &sql, params![id.0, file, ids])?
                .into_iter()
                .filter(|r| r.disc_title == video.disc_title)
                .filter(|r| r.source_id == video.source_id || !hidden.hides(&r.source_id))
                .take(EARLIER)
                .map(|record| {
                    let known_by = known_by(c, record.id)?.unwrap_or_default();
                    Ok(Earlier { record, known_by })
                })
                .collect()
        })
    }

    /// Hands `new` everything the viewer kept with `old`, whose file is
    /// gone, and deletes `old`. What `new` already has stays. `same_file`:
    /// it is that very file, not another copy of the film, so its tracks are
    /// numbered the same.
    pub fn absorb(&self, old: MediaId, new: MediaId, same_file: bool) -> Result<()> {
        self.in_tx(|c| absorb(c, old, new, same_file))
    }

    /// Finds the videos on the headset and its cards whose file was renamed
    /// or moved, and has the row for the file's new place absorb the old
    /// one. Looks at those under `prefix`, the folder just scanned, and at
    /// those elsewhere the size of a file in it, so that other folders,
    /// such as a network one that stopped answering, aren't touched.
    /// Returns those rows.
    pub(crate) fn follow_files(&self, prefix: &str) -> Result<Vec<MediaId>> {
        let hidden = self.hidden();
        let kept = self.with(|c| {
            query_records(
                c,
                &format!(
                    "WHERE m.known_by IS NOT NULL AND {ON_THIS_DEVICE} AND NOT {NOTHING_KEPT}
                       AND NOT EXISTS (SELECT 1 FROM downloads d WHERE d.media_id = m.id)"
                ),
                [],
            )
        })?;
        let sizes_here = self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT DISTINCT size FROM media
                 WHERE substr(location, 1, length(?1)) = ?1 AND size IS NOT NULL",
            )?;
            let sizes = stmt.query_map([prefix], |r| r.get::<_, i64>(0))?;
            Ok(sizes.collect::<rusqlite::Result<HashSet<_>>>()?)
        })?;
        let mounts = Mounts::read();
        let mut followed = Vec::new();
        for old in &kept {
            let known_by = self.known_by(old.id)?.unwrap_or_default();
            let Some((key, size)) = known_by.iter().find_map(|k| Some((k, key_size(k)?))) else {
                continue;
            };
            let size_here = i64::try_from(size).is_ok_and(|s| sizes_here.contains(&s));
            if !old.location.starts_with(prefix) && !size_here {
                continue;
            }
            if !self.file_gone(old)? {
                self.note_mount(old, &mounts)?;
                continue;
            }
            let same_size = self.with(|c| {
                query_records(
                    c,
                    &format!("WHERE m.size = ?1 AND m.id <> ?2 AND {ON_THIS_DEVICE} ORDER BY m.id"),
                    params![i64::try_from(size).unwrap_or(i64::MAX), old.id.0],
                )
            })?;
            let now = same_size.iter().find(|r| {
                r.disc_title.is_none()
                    && (r.source_id == old.source_id || !hidden.hides(&old.source_id))
                    && file_key(&r.location).as_ref() == Some(key)
            });
            if let Some(now) = now {
                let now = match &old.disc_title {
                    // The scan finds images, not their titles.
                    Some(title) => self.upsert_disc_title(now, title)?.id,
                    None => now.id,
                };
                self.absorb(old.id, now, true)?;
                followed.push(now);
            }
        }
        Ok(followed)
    }
}

fn known_by(conn: &Connection, id: MediaId) -> Result<Option<Vec<String>>> {
    let list: Option<Option<String>> = conn
        .prepare_cached("SELECT known_by FROM media WHERE id = ?1")?
        .query_row([id.0], |r| r.get(0))
        .optional()?;
    Ok(list
        .flatten()
        .map(|l| serde_json::from_str(&l))
        .transpose()?)
}

/// The key of the file at `location` on the headset or a card.
fn file_key(location: &str) -> Option<String> {
    let path = volume::resolve(location)?;
    let file = FileSource::open(Path::new(&*path)).ok()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    Some(movie_hash(&file, deadline, || false).ok()??.key())
}

pub(crate) fn absorb(conn: &Connection, old: MediaId, new: MediaId, same_file: bool) -> Result<()> {
    let from = get_conn(conn, old)?.ok_or(Error::MediaNotFound(old))?;
    let to = get_conn(conn, new)?.ok_or(Error::MediaNotFound(new))?;
    if same_file {
        // Subtitles found for the file still fit it: only its name on the
        // server and its date can have changed.
        conn.execute(
            "UPDATE user_subtitles
             SET original_signature = json_remove(original_signature, '$.version', '$.mtime')
             WHERE media_id = ?1 AND original_signature IS NOT NULL",
            [old.0],
        )?;
        conn.execute(
            "UPDATE media SET main_title = (SELECT main_title FROM media WHERE id = ?1)
             WHERE id = ?2 AND main_title IS NULL",
            [old.0, new.0],
        )?;
    }
    for sql in [
        "UPDATE history SET media_id = ?2 WHERE media_id = ?1",
        "UPDATE markers SET media_id = ?2 WHERE media_id = ?1 AND from_source = 0",
        "UPDATE OR IGNORE user_subtitles SET media_id = ?2 WHERE media_id = ?1",
        "UPDATE playlist_items SET media_id = ?2 WHERE media_id = ?1
             AND playlist_id NOT IN (SELECT playlist_id FROM playlist_items WHERE media_id = ?2)",
        "INSERT OR IGNORE INTO media_tags (media_id, tag_id)
             SELECT ?2, tag_id FROM media_tags WHERE media_id = ?1",
        "UPDATE media SET played_offline = 1
             WHERE id = ?2 AND EXISTS (SELECT 1 FROM media WHERE id = ?1 AND played_offline)",
        "UPDATE media SET keyframes = (SELECT keyframes FROM media WHERE id = ?1)
             WHERE id = ?2 AND COALESCE(json_array_length(keyframes, '$.frames'), 0) = 0",
    ] {
        conn.execute(sql, [old.0, new.0])?;
    }

    let last = if from.last_played > to.last_played {
        &from
    } else {
        &to
    };
    let detected = if same_file && from.detected.evidence < to.detected.evidence {
        DetectedFormat {
            format: from.detected.format,
            // Only the old name told it, so it stands as the file's own
            // word: the new name would leave the video flat.
            evidence: match from.detected.evidence {
                Evidence::FileName => Evidence::Metadata,
                other => other,
            },
        }
    } else {
        to.detected
    };
    let user_format = to.user_format.or(from.user_format);
    let (kind, stereo) = effective_columns(&detected.format, user_format.as_ref());
    let tracks = if to.tracks == PickedTracks::default() {
        tracks_after(&from, &to.location, same_file)
    } else {
        to.tracks.clone()
    };
    conn.execute(
        "UPDATE media SET rating = ?2, favorite = ?3, play_count = ?4, last_played = ?5,
             resume_position = ?6, added_at = ?7, duration = ?8, detected_format = ?9,
             detected_evidence = ?10, user_format = ?11, projection_kind = ?12, stereo = ?13,
             view_settings = ?14, tracks = ?15
         WHERE id = ?1",
        params![
            new.0,
            if to.rating > 0 {
                to.rating
            } else {
                from.rating
            },
            to.favorite || from.favorite,
            to.play_count.saturating_add(from.play_count),
            last.last_played,
            last.resume_position,
            to.added_at.min(from.added_at),
            to.duration.or(from.duration.filter(|_| same_file)),
            json(&detected.format)?,
            evidence_str(detected.evidence),
            json_opt(user_format.as_ref())?,
            kind,
            stereo,
            json_opt(to.view_settings.or(from.view_settings).as_ref())?,
            json_opt(Some(&tracks).filter(|t| **t != PickedTracks::default()))?,
        ],
    )?;
    remake_pictures(conn, &to, user_format.as_ref().unwrap_or(&detected.format))?;
    conn.execute("DELETE FROM media WHERE id = ?1", [old.0])?;
    prune_tags(conn)
}

/// The tracks picked for `old`, for its video now at `location`: another
/// copy numbers its tracks its own way, so of those only subtitles off
/// stays.
fn tracks_after(old: &MediaRecord, location: &str, same_file: bool) -> PickedTracks {
    let mut tracks = old.tracks.clone();
    if !same_file {
        return PickedTracks {
            subtitles: tracks.subtitles.filter(|s| *s == PickedSubtitles::Off),
            ..PickedTracks::default()
        };
    }
    // A subtitle file beside the video is named after it.
    let moved = |file: &str| {
        if file.starts_with(SUBTITLE_SCHEME) {
            return Some(file.to_string());
        }
        let rest = file.strip_prefix(stem_of(&old.location))?;
        Some(format!("{}{rest}", stem_of(location)))
    };
    if let Some(PickedSubtitles::File(file)) = &tracks.subtitles {
        tracks.subtitles = moved(file).map(PickedSubtitles::File);
    }
    tracks.timing.retain_mut(|t| match &t.track {
        TimedTrack::SubtitleFile(file) => match moved(file) {
            Some(file) => {
                t.track = TimedTrack::SubtitleFile(file);
                true
            }
            None => false,
        },
        _ => true,
    });
    tracks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Hidden, MediaUpsert, NewUserSubtitle, OriginalSubtitleSignature, ScanOptions, ScanReport,
        SubtitleStore, TrackTiming,
    };
    use fp_core::fingerprint::REGION;
    use fp_core::{Projection, StereoLayout, VideoFormat, ViewSettings};
    use std::fs;

    /// A file of `len` bytes no other `seed` gives.
    fn video(path: &Path, seed: u8, len: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![seed; len]).unwrap();
    }

    const LEN: usize = 2 * REGION + 100;

    fn scan(lib: &Library, root: &Path, source: &str) -> ScanReport {
        let options = ScanOptions {
            interactive_dir: None,
            ..ScanOptions::default()
        };
        lib.scan_folder(root, source, &options, |_| {}).unwrap()
    }

    fn at(lib: &Library, path: &Path) -> Option<MediaRecord> {
        lib.get_by_location(&fp_core::local::location(path).unwrap())
            .unwrap()
    }

    /// Plays the video up to `seconds`, and notes its file as the app does.
    fn watch(lib: &Library, video: &MediaRecord, seconds: f64) {
        let session = lib.start_playback(video.id).unwrap();
        lib.update_playback(session, seconds, false).unwrap();
        let key = file_key(&video.location).unwrap();
        lib.set_known_by(video, &[key]).unwrap();
    }

    fn add(lib: &Library, location: &str, source: &str) -> MediaRecord {
        let id = lib.upsert(&MediaUpsert::new(location, source)).unwrap().id;
        lib.get(id).unwrap().unwrap()
    }

    #[test]
    fn a_renamed_file_keeps_everything_and_is_neither_new_nor_missing() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (
            dir.path().join("Clip_180_LR.mp4"),
            dir.path().join("Trips/Lisbon.mp4"),
        );
        video(&old, 1, LEN);
        let lib = Library::open_in_memory().unwrap();
        scan(&lib, dir.path(), "videos");
        let before = at(&lib, &old).unwrap();
        watch(&lib, &before, 42.0);
        let last_played = at(&lib, &old).unwrap().last_played;
        assert!(last_played.is_some());
        lib.set_rating(before.id, 4).unwrap();
        lib.add_marker(before.id, 5.0, "the tram").unwrap();
        let playlist = lib.create_playlist("Trips").unwrap();
        lib.add_to_playlist(playlist, &[before.id]).unwrap();
        let settings = ViewSettings {
            exposure: 0.5,
            ..ViewSettings::default()
        };
        lib.set_view_settings(before.id, Some(&settings)).unwrap();

        fs::create_dir_all(new.parent().unwrap()).unwrap();
        fs::rename(&old, &new).unwrap();
        let report = scan(&lib, dir.path(), "videos");
        assert_eq!((report.added, report.missing), (0, 0));
        assert!(at(&lib, &old).is_none());
        let after = at(&lib, &new).unwrap();
        assert_eq!(after.title, "Lisbon");
        assert_eq!((after.rating, after.resume_position), (4, 42.0));
        assert_eq!(after.last_played, last_played);
        assert_eq!(lib.history(9).unwrap()[0].media_id, after.id);
        assert_eq!(lib.markers(after.id).unwrap()[0].name, "the tram");
        assert_eq!(lib.playlist_items(playlist).unwrap()[0].record.id, after.id);
        assert_eq!(after.view_settings, Some(settings));
        // Its new name says nothing of the format the old one told.
        assert_eq!(after.detected.format.stereo, StereoLayout::SideBySide);
        assert_eq!(after.detected.evidence, Evidence::Metadata);
        assert_eq!(scan(&lib, dir.path(), "videos").unchanged, 1);
    }

    #[test]
    fn a_renamed_discs_titles_are_followed_each_as_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("a.iso"), dir.path().join("Film.iso"));
        video(&old, 1, LEN);
        let lib = Library::open_in_memory().unwrap();
        scan(&lib, dir.path(), "videos");
        let film = at(&lib, &old).unwrap();
        let extra = lib.upsert_disc_title(&film, "00801").unwrap().id;
        let extra = lib.get(extra).unwrap().unwrap();
        assert_eq!(extra.title, "a · 00801");
        assert_eq!(
            (&extra.location, extra.size, extra.disc_title.as_deref()),
            (&film.location, film.size, Some("00801"))
        );
        watch(&lib, &film, 42.0);
        watch(&lib, &extra, 7.0);

        fs::rename(&old, &new).unwrap();
        let report = scan(&lib, dir.path(), "videos");
        assert_eq!((report.added, report.missing), (0, 0));
        assert!(at(&lib, &old).is_none());
        assert!(lib.disc_titles(&film.location).unwrap().is_empty());
        let film = at(&lib, &new).unwrap();
        assert_eq!((&*film.title, film.resume_position), ("Film", 42.0));
        let titles = lib.disc_titles(&film.location).unwrap();
        let [extra] = &titles[..] else {
            panic!("{titles:?}")
        };
        assert_eq!(
            (&*extra.title, extra.resume_position),
            ("Film · 00801", 7.0)
        );
    }

    #[test]
    fn a_title_made_the_main_one_is_the_disc_and_each_keeps_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let (path, moved) = (dir.path().join("Film.iso"), dir.path().join("New.iso"));
        video(&path, 1, LEN);
        let lib = Library::open_in_memory().unwrap();
        scan(&lib, dir.path(), "videos");
        let menu = at(&lib, &path).unwrap();
        let image = menu.location.clone();
        let film = lib.upsert_disc_title(&menu, "00800").unwrap().id;
        let film = lib.get(film).unwrap().unwrap();
        watch(&lib, &menu, 7.0);
        watch(&lib, &film, 42.0);
        lib.add_download(menu.id, "/d/1", "Film.iso", None).unwrap();
        lib.finish_download(menu.id, 5).unwrap();
        // The disc's own entry, then its titles: name, place and main title.
        let disc = |path: &Path| {
            let main = at(&lib, path).unwrap();
            let mut all = lib.disc_titles(&main.location).unwrap();
            all.insert(0, main);
            let told = |r: MediaRecord| (r.id, r.title, r.resume_position, r.main_title);
            all.into_iter().map(told).collect::<Vec<_>>()
        };
        let entry = |id, title: &str, at, main: Option<&str>| {
            (id, title.to_string(), at, main.map(str::to_string))
        };

        assert!(lib.make_main_title(menu.id, "00001").is_err(), "it is");
        lib.make_main_title(film.id, "00001").unwrap();
        let switched = [
            entry(film.id, "Film", 42.0, Some("00800")),
            entry(menu.id, "Film · 00001", 7.0, None),
        ];
        assert_eq!(disc(&path), switched);
        let download = lib.finished_download(&image).unwrap().unwrap();
        assert_eq!(download.media_id, film.id, "of the file, so the disc's");
        let main = lib.get(film.id).unwrap().unwrap();
        assert_eq!(main.library_location(), image);
        assert_eq!(main.pictured(), format!("{image}#title=00800"));

        // A scan finds it as it is, under another name too.
        lib.remove_download(film.id).unwrap();
        assert_eq!(scan(&lib, dir.path(), "videos").unchanged, 1);
        assert_eq!(disc(&path), switched);
        fs::rename(&path, &moved).unwrap();
        scan(&lib, dir.path(), "videos");
        let [film, menu] = &disc(&moved)[..] else {
            panic!("{:?}", disc(&moved))
        };
        assert_eq!(*film, entry(film.0, "New", 42.0, Some("00800")));
        assert_eq!(*menu, entry(menu.0, "New · 00001", 7.0, None));

        lib.make_main_title(menu.0, "00800").unwrap();
        let back = [
            entry(menu.0, "New", 7.0, Some("00001")),
            entry(film.0, "New · 00800", 42.0, None),
        ];
        assert_eq!(disc(&moved), back);

        // Another disc in its place has other titles.
        video(&moved, 2, LEN + 1);
        scan(&lib, dir.path(), "videos");
        assert_eq!(at(&lib, &moved).unwrap().main_title, None);
    }

    #[test]
    fn a_main_title_nothing_is_kept_of_leaves_no_entry() {
        let lib = Library::open_in_memory().unwrap();
        let menu = add(&lib, "smb://nas/Film.iso", "nas");
        let film = lib.upsert_disc_title(&menu, "00800").unwrap().id;
        lib.make_main_title(film, "00001").unwrap();
        assert!(lib.get(menu.id).unwrap().is_none());
        assert!(lib.disc_titles(&menu.location).unwrap().is_empty());
        // The choice is the viewer's, so it is something kept.
        assert_eq!(lib.forget_unwatched("nas").unwrap(), 0);
    }

    #[test]
    fn a_disc_opened_elsewhere_takes_over_from_the_same_title() {
        let lib = Library::open_in_memory().unwrap();
        let disc = |location| {
            let film = add(&lib, location, "nas");
            let extra = lib.upsert_disc_title(&film, "00801").unwrap().id;
            [film, lib.get(extra).unwrap().unwrap()]
        };
        let (old, new) = (disc("smb://nas/a.iso"), disc("smb://nas/b.iso"));
        for (old, new) in old.iter().zip(&new) {
            let session = lib.start_playback(old.id).unwrap();
            lib.update_playback(session, 9.0, false).unwrap();
            lib.set_known_by(old, &["movie:imdb:1".into()]).unwrap();
            let earlier = lib.earlier(new.id, None, &["movie:imdb:1".into()]);
            let found: Vec<_> = (earlier.unwrap().iter()).map(|e| e.record.id).collect();
            assert_eq!(found, [old.id]);
        }
    }

    #[test]
    fn a_file_moved_to_another_library_is_followed_whichever_is_scanned_first() {
        for old_first in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (films, clips) = (dir.path().join("films"), dir.path().join("clips"));
            video(&films.join("a.mp4"), 1, LEN);
            fs::create_dir_all(&clips).unwrap();
            let lib = Library::open_in_memory().unwrap();
            scan(&lib, &films, "films");
            watch(&lib, &at(&lib, &films.join("a.mp4")).unwrap(), 9.0);
            fs::rename(films.join("a.mp4"), clips.join("b.mp4")).unwrap();
            if old_first {
                assert_eq!(scan(&lib, &films, "films").missing, 1);
            }
            assert_eq!(scan(&lib, &clips, "clips").added, 0);
            scan(&lib, &films, "films");
            assert!(at(&lib, &films.join("a.mp4")).is_none());
            let after = at(&lib, &clips.join("b.mp4")).unwrap();
            assert_eq!(
                (after.source_id.as_str(), after.resume_position),
                ("clips", 9.0)
            );
        }
    }

    #[test]
    fn copies_other_files_and_locked_libraries_stay_apart() {
        let dir = tempfile::tempdir().unwrap();
        let (films, clips) = (dir.path().join("films"), dir.path().join("clips"));
        let film = films.join("a.mp4");
        video(&film, 1, LEN);
        let lib = Library::open_in_memory().unwrap();
        scan(&lib, &films, "films");
        watch(&lib, &at(&lib, &film).unwrap(), 9.0);
        // A copy, and another file of the same size.
        video(&films.join("copy.mp4"), 1, LEN);
        video(&films.join("other.mp4"), 2, LEN);
        assert_eq!(scan(&lib, &films, "films").added, 2);
        assert_eq!(at(&lib, &film).unwrap().resume_position, 9.0);

        fs::remove_file(films.join("copy.mp4")).unwrap();
        video(&clips.join("a.mp4"), 1, LEN);
        fs::remove_file(&film).unwrap();
        lib.set_hidden(Hidden {
            sources: vec!["films".into()],
        });
        assert_eq!(scan(&lib, &clips, "clips").added, 1);
        assert!(at(&lib, &film).is_some(), "what was locked stays locked");
        lib.set_hidden(Hidden::default());
        scan(&lib, &clips, "clips");
        assert!(at(&lib, &film).is_none());
        assert_eq!(at(&lib, &clips.join("a.mp4")).unwrap().resume_position, 9.0);
    }

    #[test]
    fn a_folder_that_isnt_mounted_for_now_keeps_its_videos() {
        let dir = tempfile::tempdir().unwrap();
        let (share, local) = (dir.path().join("share"), dir.path().join("local"));
        let film = share.join("a.mp4");
        video(&film, 1, LEN);
        video(&local.join("copy.mp4"), 1, LEN);
        let lib = Library::open_in_memory().unwrap();
        scan(&lib, &share, "share");
        scan(&lib, &local, "local");
        let video = at(&lib, &film).unwrap();
        let noted = || -> Option<String> {
            let sql = "SELECT mounted_from FROM media WHERE id = ?1";
            lib.with(|c| Ok(c.query_row(sql, [video.id.0], |r| r.get(0))?))
                .unwrap()
        };
        let note = |from: Option<&str>| {
            let sql = "UPDATE media SET mounted_from = ?2 WHERE id = ?1";
            lib.with(|c| Ok(c.execute(sql, params![video.id.0, from])?))
                .unwrap()
        };
        let here = Mounts::read().holding(&film);
        assert!(here.is_some());
        watch(&lib, &video, 9.0);
        assert_eq!(noted(), here);
        // Not noted by the version that looked at it, or mounted anew since.
        for before in [None, Some("nas:/old")] {
            note(before);
            scan(&lib, &share, "share");
            assert_eq!(noted(), here);
        }

        // The server is off: the folder it is mounted in is there and empty.
        note(Some("nas:/films"));
        let away = dir.path().join("away");
        fs::rename(&share, &away).unwrap();
        fs::create_dir(&share).unwrap();
        scan(&lib, &local, "local");
        scan(&lib, &share, "share");
        assert!(!lib.file_gone(&video).unwrap());
        fs::remove_dir(&share).unwrap();
        fs::rename(&away, &share).unwrap();
        assert_eq!(scan(&lib, &share, "share").added, 0);
        assert_eq!(at(&lib, &film).unwrap().resume_position, 9.0);

        // Deleted while it is mounted, it is followed to the other copy.
        fs::remove_file(&film).unwrap();
        assert!(lib.file_gone(&video).unwrap());
        scan(&lib, &local, "local");
        let copy = at(&lib, &local.join("copy.mp4")).unwrap();
        assert_eq!(copy.resume_position, 9.0);
    }

    #[test]
    fn a_scan_leaves_other_folders_files_alone_unless_one_is_the_size_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let (films, clips) = (dir.path().join("films"), dir.path().join("clips"));
        let film = films.join("a.mp4");
        video(&film, 1, LEN);
        video(&clips.join("b.mp4"), 2, LEN + 1);
        let lib = Library::open_in_memory().unwrap();
        scan(&lib, &films, "films");
        scan(&lib, &clips, "clips");
        let video_a = at(&lib, &film).unwrap();
        watch(&lib, &video_a, 9.0);
        let noted = || -> Option<String> {
            let sql = "SELECT mounted_from FROM media WHERE id = ?1";
            lib.with(|c| Ok(c.query_row(sql, [video_a.id.0], |r| r.get(0))?))
                .unwrap()
        };
        let note = || {
            let sql = "UPDATE media SET mounted_from = 'nas:/old' WHERE id = ?1";
            lib.with(|c| Ok(c.execute(sql, [video_a.id.0])?)).unwrap()
        };
        note();
        scan(&lib, &clips, "clips");
        assert_eq!(noted().as_deref(), Some("nas:/old"), "not looked at");
        scan(&lib, &films, "films");
        assert_eq!(noted(), Mounts::read().holding(&film), "its own folder's");
        note();
        video(&clips.join("copy.mp4"), 1, LEN);
        scan(&lib, &clips, "clips");
        assert_eq!(noted(), Mounts::read().holding(&film), "one of its size");
    }

    #[test]
    fn a_file_replaced_in_place_is_looked_at_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        video(&path, 1, LEN);
        let lib = Library::open_in_memory().unwrap();
        scan(&lib, dir.path(), "videos");
        let rec = at(&lib, &path).unwrap();
        assert!(lib.unidentified().unwrap().is_empty(), "nothing to keep");
        lib.set_favorite(rec.id, true).unwrap();
        assert_eq!(lib.unidentified().unwrap().len(), 1);
        lib.set_known_by(&rec, &["file:1:a".into()]).unwrap();
        assert!(lib.unidentified().unwrap().is_empty());
        video(&path, 2, LEN + 8);
        scan(&lib, dir.path(), "videos");
        assert_eq!(lib.known_by(rec.id).unwrap(), None);
        // What was read of the file before says nothing of this one.
        lib.set_known_by(&rec, &["file:1:a".into()]).unwrap();
        assert_eq!(lib.known_by(rec.id).unwrap(), None);
    }

    #[test]
    fn earlier_videos_share_the_size_or_an_id_and_have_something_to_keep() {
        let lib = Library::open_in_memory().unwrap();
        let new = add(&lib, "item/new", "server");
        let film = "movie:imdb:133093".to_string();
        for (location, source, known_by, kept) in [
            ("item/old", "server", vec![film.clone()], true),
            ("item/unwatched", "server", vec![film.clone()], false),
            ("share/old", "nas", vec!["file:500:aa".to_string()], true),
            (
                "share/longer",
                "nas",
                vec!["file:5001:aa".to_string()],
                true,
            ),
            (
                "item/other",
                "server",
                vec!["movie:tmdb:133093".into()],
                true,
            ),
        ] {
            let rec = add(&lib, location, source);
            lib.set_known_by(&rec, &known_by).unwrap();
            lib.set_favorite(rec.id, kept).unwrap();
        }
        let found = |size, ids: &[String]| -> Vec<String> {
            let mut found: Vec<String> = lib
                .earlier(new.id, size, ids)
                .unwrap()
                .into_iter()
                .map(|e| e.record.location)
                .collect();
            found.sort();
            found
        };
        let ids = [film];
        assert_eq!(found(Some(500), &ids), ["item/old", "share/old"]);
        assert_eq!(found(None, &ids), ["item/old"]);
        assert!(found(None, &[]).is_empty());
        lib.set_hidden(Hidden {
            sources: vec!["nas".into()],
        });
        assert_eq!(found(Some(500), &ids), ["item/old"]);
        let old = lib.get_by_location("item/old").unwrap().unwrap();
        lib.add_download(old.id, "/downloads/1", "old.mkv", None)
            .unwrap();
        assert!(found(None, &ids).is_empty(), "its download still plays");
    }

    #[test]
    fn what_the_new_video_already_has_stays() {
        let lib = Library::open_in_memory().unwrap();
        let (old, new) = (add(&lib, "item/1", "s"), add(&lib, "item/2", "s"));
        let sbs = VideoFormat::new(Projection::Flat, StereoLayout::SideBySide);
        let tb = VideoFormat::new(Projection::Flat, StereoLayout::TopBottom);
        lib.set_user_format(old.id, Some(sbs)).unwrap();
        lib.set_rating(old.id, 2).unwrap();
        lib.set_favorite(old.id, true).unwrap();
        lib.add_tag(old.id, "space").unwrap();
        let keyframes = r#"{"frames":[[3.0,{"zoom":2.0}]]}"#;
        lib.with(|c| {
            let sql = "UPDATE media SET keyframes = ?2 WHERE id = ?1";
            Ok(c.execute(sql, params![old.id.0, keyframes])?)
        })
        .unwrap();
        let session = lib.start_playback(old.id).unwrap();
        lib.update_playback(session, 30.0, true).unwrap();
        lib.set_played_offline(old.id, true).unwrap();
        lib.set_user_format(new.id, Some(tb)).unwrap();
        lib.set_rating(new.id, 5).unwrap();
        lib.add_tag(new.id, "ships").unwrap();
        let session = lib.start_playback(new.id).unwrap();
        lib.update_playback(session, 12.0, false).unwrap();
        // Both in one playlist, the old alone in another.
        let both = lib.create_playlist("both").unwrap();
        lib.add_to_playlist(both, &[old.id, new.id]).unwrap();
        let one = lib.create_playlist("one").unwrap();
        lib.add_to_playlist(one, &[old.id]).unwrap();

        lib.absorb(old.id, new.id, false).unwrap();
        let after = lib.get(new.id).unwrap().unwrap();
        assert_eq!((after.user_format, after.rating), (Some(tb), 5));
        assert_eq!((after.favorite, after.play_count), (true, 1));
        assert_eq!(after.resume_position, 12.0, "played later");
        assert_eq!(after.tags, ["ships", "space"]);
        let kept: String = lib
            .with(|c| {
                let sql = "SELECT keyframes FROM media WHERE id = ?1";
                Ok(c.query_row(sql, [new.id.0], |row| row.get(0))?)
            })
            .unwrap();
        assert_eq!(kept, keyframes, "an older version still has them");
        assert!(lib.played_offline(new.id).unwrap(), "still to tell");
        assert_eq!(lib.history(9).unwrap().len(), 2);
        for list in [both, one] {
            assert_eq!(lib.playlist_items(list).unwrap().len(), 1);
        }
        assert!(lib.get(old.id).unwrap().is_none());
        assert!(lib.absorb(old.id, new.id, false).is_err());
    }

    #[test]
    fn picked_tracks_go_along_with_the_same_file_only() {
        let lib = Library::open_in_memory().unwrap();
        let picked = PickedTracks {
            audio: Some(2),
            subtitles: Some(PickedSubtitles::File("/v/Old.en.srt".into())),
            timing: vec![
                TrackTiming {
                    track: TimedTrack::SubtitleFile("/v/Old.en.srt".into()),
                    delay_ms: 300,
                },
                TrackTiming {
                    track: TimedTrack::SubtitleFile("/subs/other.srt".into()),
                    delay_ms: 100,
                },
            ],
            ..PickedTracks::default()
        };
        for same_file in [true, false] {
            let old = add(&lib, "/v/Old.mkv", "s");
            let new = add(&lib, "/films/New.mkv", "s");
            lib.set_tracks(old.id, &picked).unwrap();
            lib.absorb(old.id, new.id, same_file).unwrap();
            let after = lib.get(new.id).unwrap().unwrap().tracks;
            let expected = if same_file {
                let file = "/films/New.en.srt".to_string();
                PickedTracks {
                    audio: Some(2),
                    subtitles: Some(PickedSubtitles::File(file.clone())),
                    timing: vec![TrackTiming {
                        track: TimedTrack::SubtitleFile(file),
                        delay_ms: 300,
                    }],
                    ..PickedTracks::default()
                }
            } else {
                PickedTracks::default()
            };
            assert_eq!(after, expected);
            lib.remove_media(new.id).unwrap();
        }
        let off = PickedTracks {
            audio: Some(1),
            subtitles: Some(PickedSubtitles::Off),
            ..PickedTracks::default()
        };
        let (old, new) = (add(&lib, "item/1", "s"), add(&lib, "item/2", "s"));
        lib.set_tracks(old.id, &off).unwrap();
        lib.absorb(old.id, new.id, false).unwrap();
        let after = lib.get(new.id).unwrap().unwrap().tracks;
        assert_eq!((after.audio, after.subtitles), (None, off.subtitles));
    }

    #[test]
    fn downloaded_subtitles_go_along_and_still_fit_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = SubtitleStore::new(dir.path().join("subtitles"));
        let lib = Library::open_in_memory().unwrap();
        let (old, new) = (add(&lib, "item/1", "s"), add(&lib, "item/2", "s"));
        store
            .commit(
                store
                    .stage(b"1\n00:00:01,000 --> 00:00:02,000\nHi\n")
                    .unwrap(),
                &lib,
                &lib.subtitle_target(old.id).unwrap(),
                NewUserSubtitle {
                    provider: "opensubtitles".into(),
                    provider_file_id: 7,
                    download_parameters: String::new(),
                    display_name: "Film.en.srt".into(),
                    language: "en".into(),
                    language_name: None,
                    release: None,
                    flags: Default::default(),
                    checksum: "c".into(),
                    original_signature: Some(OriginalSubtitleSignature {
                        version: Some("v1".into()),
                        size: Some(500),
                        mtime: Some(1),
                        moviehash: Some("aa".into()),
                    }),
                },
            )
            .unwrap();
        lib.absorb(old.id, new.id, true).unwrap();
        let moved = &lib.user_subtitles(new.id).unwrap()[0];
        assert_eq!(
            moved.original_signature,
            Some(OriginalSubtitleSignature {
                size: Some(500),
                moviehash: Some("aa".into()),
                ..OriginalSubtitleSignature::default()
            })
        );
    }
}
