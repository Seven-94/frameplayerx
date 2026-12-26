//! Thumbnails every profile shares: each is made once for a file, and kept
//! while some profile's library uses it. They are in a folder of their own
//! with an index of what each shows and which profiles use it, so that a
//! profile's clean-up, or the deletion of a profile, can tell when one is
//! no longer used by anyone.
//!
//! Not in a profile's own thumbnail folder: a version before profiles,
//! cleaning that, deletes any picture its own library doesn't list.

use crate::error::{Error, Result};
use crate::schema;
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Where the shared thumbnails are, and the profile the worker makes them
/// for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedThumbnails {
    pub dir: PathBuf,
    /// The open profile as the index names it: empty for the first.
    pub profile: String,
}

/// What a thumbnail shows: a video file as it is now, cropped for its
/// format ([`crate::record::effective_columns`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ThumbnailKey<'a> {
    pub location: &'a str,
    pub size: Option<u64>,
    pub mtime: Option<i64>,
    pub kind: &'a str,
    pub stereo: &'a str,
}

const INDEX: &str = "index.sqlite3";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS thumbnails (
    id       INTEGER PRIMARY KEY,
    location TEXT    NOT NULL,
    size     INTEGER,
    mtime    INTEGER,
    kind     TEXT    NOT NULL,
    stereo   TEXT    NOT NULL
);
CREATE INDEX IF NOT EXISTS thumbnails_of ON thumbnails(location, kind, stereo);
CREATE TABLE IF NOT EXISTS uses (
    thumbnail INTEGER NOT NULL REFERENCES thumbnails(id) ON DELETE CASCADE,
    profile   TEXT    NOT NULL,
    PRIMARY KEY (thumbnail, profile)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS uses_by ON uses(profile);
";

fn size(s: Option<u64>) -> Option<i64> {
    s.map(|s| i64::try_from(s).unwrap_or(i64::MAX))
}

/// The index of the shared thumbnails, open.
pub(crate) struct ThumbnailIndex {
    conn: Connection,
    dir: PathBuf,
}

impl ThumbnailIndex {
    pub(crate) fn open(dir: &Path) -> Result<ThumbnailIndex> {
        std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
        let conn = Connection::open(dir.join(INDEX))?;
        schema::configure(&conn)?;
        conn.execute_batch(SCHEMA)?;
        Ok(ThumbnailIndex {
            conn,
            dir: dir.to_path_buf(),
        })
    }

    /// A change of more than one step is made in one of these: another
    /// profile's worker, or the deletion of a profile, may be at the index
    /// too.
    fn change(&self) -> Result<Transaction<'_>> {
        Ok(Transaction::new_unchecked(
            &self.conn,
            TransactionBehavior::Immediate,
        )?)
    }

    fn path(&self, id: i64) -> PathBuf {
        self.dir.join(format!("{id}.jpg"))
    }

    /// The thumbnail `path` is, if it is one of these.
    fn id_of(&self, path: &Path) -> Option<i64> {
        if path.parent() != Some(self.dir.as_path()) {
            return None;
        }
        path.file_name()?
            .to_str()?
            .strip_suffix(".jpg")?
            .parse()
            .ok()
    }

    /// One already made of `key`, which `profile` now uses too.
    pub(crate) fn find(&self, key: &ThumbnailKey, profile: &str) -> Result<Option<PathBuf>> {
        let change = self.change()?;
        let found = self.find_in(key, profile)?;
        change.commit()?;
        Ok(found)
    }

    fn find_in(&self, key: &ThumbnailKey, profile: &str) -> Result<Option<PathBuf>> {
        let mut found = self.conn.prepare_cached(
            "SELECT id FROM thumbnails
             WHERE location = ?1 AND size IS ?2 AND mtime IS ?3 AND kind = ?4 AND stereo = ?5
             ORDER BY id",
        )?;
        let ids: Vec<i64> = found
            .query_map(
                params![
                    key.location,
                    size(key.size),
                    key.mtime,
                    key.kind,
                    key.stereo
                ],
                |r| r.get(0),
            )?
            .collect::<rusqlite::Result<_>>()?;
        for id in ids {
            if self.path(id).is_file() {
                self.use_by(id, profile)?;
                return Ok(Some(self.path(id)));
            }
            // Its file went with the cache.
            self.conn
                .execute("DELETE FROM thumbnails WHERE id = ?1", [id])?;
        }
        Ok(None)
    }

    /// A new one of `key`, used by `profile` from the start, so a clean-up
    /// meanwhile keeps it: where to write it. [`ThumbnailIndex::unmade`]
    /// takes it back when it can't be made.
    pub(crate) fn add(&self, key: &ThumbnailKey, profile: &str) -> Result<(i64, PathBuf)> {
        let change = self.change()?;
        let added = self.add_in(key, profile)?;
        change.commit()?;
        Ok(added)
    }

    fn add_in(&self, key: &ThumbnailKey, profile: &str) -> Result<(i64, PathBuf)> {
        // Not counted up: once the cache is cleared, a number given out
        // again would be one another profile's library still has for a
        // video of its own.
        self.conn.execute(
            "INSERT INTO thumbnails (id, location, size, mtime, kind, stereo)
             VALUES (random() & 0x7fffffffffffffff, ?1, ?2, ?3, ?4, ?5)",
            params![
                key.location,
                size(key.size),
                key.mtime,
                key.kind,
                key.stereo
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.use_by(id, profile)?;
        Ok((id, self.path(id)))
    }

    pub(crate) fn unmade(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM thumbnails WHERE id = ?1", [id])?;
        let _ = std::fs::remove_file(self.path(id));
        Ok(())
    }

    fn use_by(&self, id: i64, profile: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO uses (thumbnail, profile) VALUES (?1, ?2)",
            params![id, profile],
        )?;
        Ok(())
    }

    /// Takes in `file`, a thumbnail of `key` made apart, moving it here
    /// unless one of the same is here already, which it then goes for.
    /// Where it is now; `None` if it couldn't be moved.
    pub(crate) fn take_in(
        &self,
        file: &Path,
        key: &ThumbnailKey,
        profile: &str,
    ) -> Result<Option<PathBuf>> {
        if let Some(found) = self.find(key, profile)? {
            let _ = std::fs::remove_file(file);
            return Ok(Some(found));
        }
        let (id, path) = self.add(key, profile)?;
        if std::fs::rename(file, &path).is_err() {
            self.unmade(id)?;
            return Ok(None);
        }
        Ok(Some(path))
    }

    /// Makes `profile`'s uses those of `used`, the thumbnails of its library
    /// that are here with what each shows, and deletes those no one uses.
    /// One its library has that the index lost is taken in again.
    pub(crate) fn settle(&self, profile: &str, used: &[(PathBuf, ThumbnailKey)]) -> Result<usize> {
        let change = self.change()?;
        let deleted = self.settle_in(profile, used)?;
        change.commit()?;
        Ok(deleted)
    }

    fn settle_in(&self, profile: &str, used: &[(PathBuf, ThumbnailKey)]) -> Result<usize> {
        let mut ids = HashSet::new();
        for (path, key) in used {
            let Some(id) = self.id_of(path) else {
                continue;
            };
            self.conn.execute(
                "INSERT OR IGNORE INTO thumbnails (id, location, size, mtime, kind, stereo)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    id,
                    key.location,
                    size(key.size),
                    key.mtime,
                    key.kind,
                    key.stereo
                ],
            )?;
            self.use_by(id, profile)?;
            ids.insert(id);
        }
        let had: Vec<i64> = self
            .conn
            .prepare("SELECT thumbnail FROM uses WHERE profile = ?1")?
            .query_map([profile], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in had.into_iter().filter(|id| !ids.contains(id)) {
            self.conn.execute(
                "DELETE FROM uses WHERE thumbnail = ?1 AND profile = ?2",
                params![id, profile],
            )?;
        }
        self.delete_unused()
    }

    /// Profile `profile` is gone: so are the thumbnails only it used.
    pub(crate) fn forget(&self, profile: &str) -> Result<usize> {
        let change = self.change()?;
        self.conn
            .execute("DELETE FROM uses WHERE profile = ?1", [profile])?;
        let deleted = self.delete_unused()?;
        change.commit()?;
        Ok(deleted)
    }

    fn delete_unused(&self) -> Result<usize> {
        let unused: Vec<i64> = self
            .conn
            .prepare("SELECT id FROM thumbnails WHERE id NOT IN (SELECT thumbnail FROM uses)")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for &id in &unused {
            let _ = std::fs::remove_file(self.path(id));
            self.conn
                .execute("DELETE FROM thumbnails WHERE id = ?1", [id])?;
        }
        Ok(unused.len())
    }
}

/// Deletes the shared thumbnails in `dir` that only profile `profile` used,
/// as it is deleted.
pub fn forget_profile(dir: &Path, profile: &str) -> Result<()> {
    if !dir.join(INDEX).exists() {
        return Ok(());
    }
    ThumbnailIndex::open(dir)?.forget(profile)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(location: &str) -> ThumbnailKey<'_> {
        ThumbnailKey {
            location,
            size: Some(10),
            mtime: None,
            kind: "flat",
            stereo: "mono",
        }
    }

    #[test]
    fn a_thumbnail_stays_while_a_profile_uses_it() {
        let dir = tempfile::tempdir().unwrap();
        let index = ThumbnailIndex::open(dir.path()).unwrap();
        let a = key("/films/a.mp4");
        assert_eq!(index.find(&a, "").unwrap(), None);
        let (_, path) = index.add(&a, "").unwrap();
        std::fs::write(&path, b"jpeg").unwrap();
        assert_eq!(index.find(&a, "b1").unwrap(), Some(path.clone()));
        // Another file of the same name is another picture.
        let changed = ThumbnailKey {
            size: Some(11),
            ..a
        };
        assert_eq!(index.find(&changed, "b1").unwrap(), None);
        // The first profile no longer has it: Bea still does.
        assert_eq!(index.settle("", &[]).unwrap(), 0);
        assert!(path.is_file());
        assert_eq!(index.forget("b1").unwrap(), 1);
        assert!(!path.exists());
        assert_eq!(index.find(&a, "").unwrap(), None);
    }

    #[test]
    fn a_cleared_cache_gives_no_number_out_again() {
        let dir = tempfile::tempdir().unwrap();
        let index = ThumbnailIndex::open(dir.path()).unwrap();
        let (bea, _) = index.add(&key("/films/bea.mp4"), "b1").unwrap();
        drop(index);
        std::fs::remove_dir_all(dir.path()).unwrap();
        let index = ThumbnailIndex::open(dir.path()).unwrap();
        for i in 0..20 {
            let (id, _) = index.add(&key(&format!("/films/{i}.mp4")), "").unwrap();
            assert!(id > 0 && id != bea, "Bea's library still has {bea}");
        }
    }

    #[test]
    fn a_profile_s_library_is_what_it_uses() {
        let dir = tempfile::tempdir().unwrap();
        let index = ThumbnailIndex::open(dir.path()).unwrap();
        let a = key("/films/a.mp4");
        let (id, path) = index.add(&a, "").unwrap();
        std::fs::write(&path, b"jpeg").unwrap();
        // The index was lost with the cache, the file wasn't.
        drop(index);
        std::fs::remove_file(dir.path().join(INDEX)).unwrap();
        let index = ThumbnailIndex::open(dir.path()).unwrap();
        assert_eq!(index.settle("", &[(path.clone(), a)]).unwrap(), 0);
        assert_eq!(index.find(&a, "b1").unwrap(), Some(path.clone()));
        assert_eq!(index.id_of(&path), Some(id));
        assert_eq!(index.settle("", &[]).unwrap(), 0, "Bea still uses it");
        assert_eq!(index.settle("b1", &[]).unwrap(), 1);
        assert!(!path.exists());
        // A picture made apart is moved in, or swapped for one here.
        let elsewhere = tempfile::tempdir().unwrap();
        let apart = elsewhere.path().join("own.jpg");
        std::fs::write(&apart, b"jpeg").unwrap();
        let moved = index.take_in(&apart, &a, "").unwrap().unwrap();
        assert!(moved.is_file() && !apart.exists());
        let again = elsewhere.path().join("again.jpg");
        std::fs::write(&again, b"jpeg").unwrap();
        assert_eq!(index.take_in(&again, &a, "b1").unwrap(), Some(moved));
        assert!(!again.exists());
        assert!(forget_profile(&dir.path().join("none"), "b1").is_ok());
    }
}
