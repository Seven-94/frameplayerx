//! Database schema and forward-only migrations.
//!
//! The schema version lives in `PRAGMA user_version`. Migration `i` (zero
//! based) in [`MIGRATIONS`] upgrades version `i` to `i + 1`. Each migration
//! runs in its own transaction together with the version bump, so a crash
//! leaves the database at a consistent version. Never edit a migration that
//! has shipped; append a new one instead.
//!
//! Versions of FramePlayerX share the library, an older one started by
//! mistake too, so a migration only adds: tables, indexes, and columns that
//! can be left out of an insert. One that has to do more raises [`FORMAT`].

use rusqlite::Connection;

use crate::error::Result;

/// Version 1: the initial schema.
const V1: &str = r#"
CREATE TABLE media (
    id                INTEGER PRIMARY KEY,
    location          TEXT    NOT NULL UNIQUE,
    source_id         TEXT    NOT NULL,
    title             TEXT    NOT NULL,
    size              INTEGER,
    mtime             INTEGER,
    duration          REAL,
    width             INTEGER,
    height            INTEGER,
    video_codec       TEXT,
    -- fp_core::VideoFormat as JSON, and fp_core::format::Evidence.
    detected_format   TEXT    NOT NULL,
    detected_evidence TEXT    NOT NULL,
    -- User override (fp_core::VideoFormat JSON), NULL when none.
    user_format       TEXT,
    -- Effective format, denormalised for filtering (user wins over detected).
    projection_kind   TEXT    NOT NULL,
    stereo            TEXT    NOT NULL,
    view_settings     TEXT,
    keyframes         TEXT    NOT NULL DEFAULT '{"frames":[]}',
    rating            INTEGER NOT NULL DEFAULT 0 CHECK (rating BETWEEN 0 AND 5),
    favorite          INTEGER NOT NULL DEFAULT 0,
    play_count        INTEGER NOT NULL DEFAULT 0,
    last_played       INTEGER,
    resume_position   REAL    NOT NULL DEFAULT 0,
    added_at          INTEGER NOT NULL,
    missing           INTEGER NOT NULL DEFAULT 0,
    thumbnail         TEXT,
    preview_strip     TEXT,
    thumbnail_url     TEXT,
    probed            INTEGER NOT NULL DEFAULT 0,
    probe_error       TEXT,
    scripts           TEXT    NOT NULL DEFAULT '[]',
    subtitles         TEXT    NOT NULL DEFAULT '[]'
);
CREATE INDEX media_source      ON media(source_id);
CREATE INDEX media_added       ON media(added_at);
CREATE INDEX media_last_played ON media(last_played);
CREATE INDEX media_pending     ON media(probed, missing);

CREATE TABLE tags (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE
);
CREATE TABLE media_tags (
    media_id INTEGER NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    tag_id   INTEGER NOT NULL REFERENCES tags(id)  ON DELETE CASCADE,
    PRIMARY KEY (media_id, tag_id)
) WITHOUT ROWID;
CREATE INDEX media_tags_tag ON media_tags(tag_id);

CREATE TABLE markers (
    id          INTEGER PRIMARY KEY,
    media_id    INTEGER NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    time        REAL    NOT NULL,
    name        TEXT    NOT NULL,
    from_source INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX markers_media ON markers(media_id, time);

CREATE TABLE playlists (
    id          INTEGER PRIMARY KEY,
    name        TEXT    NOT NULL,
    smart_query TEXT,
    created_at  INTEGER NOT NULL
);
CREATE TABLE playlist_items (
    playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    media_id    INTEGER NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    PRIMARY KEY (playlist_id, position)
) WITHOUT ROWID;
CREATE INDEX playlist_items_media ON playlist_items(media_id);

CREATE TABLE history (
    id         INTEGER PRIMARY KEY,
    media_id   INTEGER NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    started_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    position   REAL    NOT NULL DEFAULT 0,
    completed  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX history_media   ON history(media_id);
CREATE INDEX history_started ON history(started_at);
"#;

/// Version 2: what a video's source says about it.
const V2: &str = "ALTER TABLE media ADD COLUMN description TEXT;";

/// Version 3: the frame where a partly watched video was left off, and the
/// position it was made for; scrub-preview sheets are gone.
const V3: &str = "
ALTER TABLE media DROP COLUMN preview_strip;
ALTER TABLE media ADD COLUMN resume_thumbnail TEXT;
ALTER TABLE media ADD COLUMN resume_thumbnail_at REAL;
";

/// Version 4: the audio and subtitles picked for a video.
const V4: &str = "ALTER TABLE media ADD COLUMN tracks TEXT;";

/// Version 5: durable subtitle attachments. The lazy per-row target token
/// distinguishes a deleted video from any new row reusing its numeric ID.
const V5: &str = "
ALTER TABLE media ADD COLUMN subtitle_target_token BLOB;

CREATE TABLE user_subtitles (
    id                    TEXT PRIMARY KEY NOT NULL,
    media_id              INTEGER NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    provider              TEXT NOT NULL,
    provider_file_id      INTEGER NOT NULL,
    download_parameters   TEXT NOT NULL,
    storage_key           TEXT NOT NULL UNIQUE,
    display_name          TEXT NOT NULL,
    language              TEXT NOT NULL,
    language_name         TEXT,
    release               TEXT,
    flags                 TEXT NOT NULL,
    checksum              TEXT NOT NULL,
    original_signature    TEXT,
    delay_ms              INTEGER NOT NULL DEFAULT 0 CHECK (delay_ms BETWEEN -10000 AND 10000),
    added_at              INTEGER NOT NULL,
    UNIQUE (media_id, provider, provider_file_id, download_parameters)
);";

/// Version 6: videos downloaded to the headset or a card, one folder each.
/// `folder` is a path or a `volume:` location; `subtitles` and `scripts`
/// name the side files in it.
const V6: &str = "
CREATE TABLE downloads (
    media_id       INTEGER PRIMARY KEY REFERENCES media(id) ON DELETE CASCADE,
    folder         TEXT    NOT NULL UNIQUE,
    file           TEXT    NOT NULL,
    size           INTEGER,
    received       INTEGER NOT NULL DEFAULT 0,
    state          TEXT    NOT NULL DEFAULT 'waiting'
                   CHECK (state IN ('waiting', 'done', 'failed')),
    error          TEXT,
    subtitles      TEXT    NOT NULL DEFAULT '[]',
    scripts        TEXT    NOT NULL DEFAULT '[]',
    played_offline INTEGER NOT NULL DEFAULT 0,
    added_at       INTEGER NOT NULL,
    finished_at    INTEGER
);
CREATE INDEX downloads_added ON downloads(added_at);";

/// Version 7: what a video is known by wherever its file goes, a JSON list
/// ([`Library::known_by`](crate::Library::known_by)); NULL until it is
/// looked at.
const V7: &str = "ALTER TABLE media ADD COLUMN known_by TEXT;";

/// Version 8: `played_offline`, that the last play's position never reached
/// the server, stays with the video once its download is removed.
const V8: &str = "
ALTER TABLE media ADD COLUMN played_offline INTEGER NOT NULL DEFAULT 0;
UPDATE media SET played_offline = 1
 WHERE id IN (SELECT media_id FROM downloads WHERE played_offline);
ALTER TABLE downloads DROP COLUMN played_offline;";

/// Version 9: what the filesystem a file on the headset is on was mounted
/// from ([`Library::file_gone`](crate::Library::file_gone)); NULL until it is
/// looked at.
const V9: &str = "ALTER TABLE media ADD COLUMN mounted_from TEXT;";

/// Version 10: the title the viewer made a disc image's main one; NULL leaves
/// that to the player.
const V10: &str = "ALTER TABLE media ADD COLUMN main_title TEXT;";

/// Version 11: which of the versions its source has of a video played last
/// ([`Library::set_version`](crate::Library::set_version)).
const V11: &str = "ALTER TABLE media ADD COLUMN version TEXT;";

/// Version 12: going on now, such as a TV channel, by what its source said
/// when it last played ([`Library::set_live`](crate::Library::set_live)).
const V12: &str = "ALTER TABLE media ADD COLUMN live INTEGER NOT NULL DEFAULT 0;";

/// All migrations, oldest first. The schema version equals the number of
/// migrations applied.
pub(crate) const MIGRATIONS: &[&str] = &[V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11, V12];

/// Schema version this build writes.
pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

/// The first schema version whose builds can use the library as this build
/// leaves it; its file is named for it. Raised to [`SCHEMA_VERSION`] by a
/// migration that takes away or changes what earlier builds rely on: the
/// library then moves to a file of its own, and they ask to be updated.
pub(crate) const FORMAT: i64 = 8;

/// Sets connection pragmas: WAL journal, foreign keys, busy timeout.
pub(crate) fn configure(conn: &Connection) -> Result<()> {
    // `journal_mode` returns a row; in-memory databases answer "memory".
    let _mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;",
    )?;
    Ok(())
}

/// Reads `PRAGMA user_version`.
pub(crate) fn version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// Brings the database up to `migrations.len()`. One a newer build has
/// added to stays as it is.
pub(crate) fn migrate(conn: &mut Connection, migrations: &[&str]) -> Result<()> {
    let found = version(conn)?;
    for (index, sql) in migrations.iter().enumerate().skip(found as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        // PRAGMA does not accept bound parameters; the value is an integer we
        // computed, so formatting it in is safe.
        tx.execute_batch(&format!("PRAGMA user_version = {}", index + 1))?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table_names(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    #[test]
    fn fresh_database_reaches_latest_version() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, MIGRATIONS).unwrap();
        assert_eq!(version(&conn).unwrap(), SCHEMA_VERSION);
        let tables = table_names(&conn);
        for t in [
            "downloads",
            "history",
            "markers",
            "media",
            "media_tags",
            "playlist_items",
            "playlists",
            "tags",
            "user_subtitles",
        ] {
            assert!(tables.iter().any(|x| x == t), "missing table {t}");
        }
        // Running again is a no-op.
        migrate(&mut conn, MIGRATIONS).unwrap();
        assert_eq!(version(&conn).unwrap(), SCHEMA_VERSION);
    }

    #[test]
    fn forward_migration_keeps_data() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, MIGRATIONS).unwrap();
        conn.execute(
            "INSERT INTO media (location, source_id, title, detected_format, detected_evidence,
                                projection_kind, stereo, added_at)
             VALUES ('/a.mp4', 'local', 'a', '{}', 'default', 'flat', 'mono', 0)",
            [],
        )
        .unwrap();
        let v2 = "ALTER TABLE media ADD COLUMN note TEXT NOT NULL DEFAULT 'none';";
        let mut next: Vec<&str> = MIGRATIONS.to_vec();
        next.push(v2);
        migrate(&mut conn, &next).unwrap();
        assert_eq!(version(&conn).unwrap(), SCHEMA_VERSION + 1);
        let (title, note): (String, String) = conn
            .query_row("SELECT title, note FROM media", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((title.as_str(), note.as_str()), ("a", "none"));
    }

    #[test]
    fn plays_no_server_heard_of_stay_noted() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &MIGRATIONS[..7]).unwrap();
        for id in [1, 2] {
            conn.execute(
                "INSERT INTO media (id, location, source_id, title, detected_format,
                                    detected_evidence, projection_kind, stereo, added_at)
                 VALUES (?1, ?1, 's', '', '{}', 'default', 'flat', 'mono', 0)",
                [id],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO downloads (media_id, folder, file, played_offline, added_at)
                 VALUES (?1, ?1, '', ?1 = 2, 0)",
                [id],
            )
            .unwrap();
        }
        migrate(&mut conn, MIGRATIONS).unwrap();
        let noted: i64 = conn
            .query_row("SELECT id FROM media WHERE played_offline", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(noted, 2);
    }

    #[test]
    fn failed_migration_rolls_back() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, MIGRATIONS).unwrap();
        let mut next: Vec<&str> = MIGRATIONS.to_vec();
        next.push("CREATE TABLE extra (x); THIS IS NOT SQL;");
        assert!(migrate(&mut conn, &next).is_err());
        assert_eq!(version(&conn).unwrap(), SCHEMA_VERSION);
        assert!(!table_names(&conn).iter().any(|t| t == "extra"));
    }

    /// Whether builds from before `sql` can go on using the library.
    fn only_adds(sql: &str) -> bool {
        let bare: Vec<&str> = sql
            .lines()
            .filter(|l| !l.trim().starts_with("--"))
            .collect();
        bare.join(" ")
            .split(';')
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty())
            .all(|s| {
                let column = s.starts_with("ALTER TABLE") && s.contains(" ADD COLUMN ");
                s.starts_with("CREATE TABLE ")
                    || s.starts_with("CREATE INDEX ")
                    || column && (!s.contains("NOT NULL") || s.contains(" DEFAULT "))
            })
    }

    #[test]
    fn migrations_since_the_format_only_add() {
        for sql in &MIGRATIONS[FORMAT as usize..] {
            assert!(only_adds(sql), "raise FORMAT, or only add: {sql}");
        }
        assert!(only_adds(V6) && only_adds(V7));
        assert!(!only_adds(V8), "it drops a column");
        assert!(!only_adds("ALTER TABLE media ADD COLUMN x TEXT NOT NULL;"));
    }
}
