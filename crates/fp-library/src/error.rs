//! Error type shared by every part of the library crate.

use std::path::PathBuf;

use crate::record::{MediaId, PlaylistId};

/// Everything that can go wrong in the media library.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// A file system operation failed.
    #[error("I/O error on {path}: {source}")]
    Io {
        /// The file or directory involved.
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// A JSON column or an import document could not be (de)serialised.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Encoding a thumbnail as JPEG failed.
    #[error("JPEG encoding failed: {0}")]
    Jpeg(String),
    /// A newer FramePlayerX moved the library to a format this one can't use.
    #[error("the library is in format {found}, and this version uses {supported}")]
    TooNew { found: i64, supported: i64 },
    #[error("media {0} not found")]
    MediaNotFound(MediaId),
    #[error("playlist {0} not found")]
    PlaylistNotFound(PlaylistId),
    /// A caller passed a value outside its allowed range.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// A [`MediaProber`](crate::MediaProber) could not read the media.
    #[error("probe failed: {0}")]
    Probe(String),
    /// A [`MediaProber`](crate::MediaProber) could not read the media because
    /// its source doesn't answer for now; the video stays pending.
    #[error("its source doesn't answer: {0}")]
    Unreachable(String),
    #[error("could not start worker thread: {0}")]
    Spawn(#[source] std::io::Error),
    /// The prober gave up on a video for now (it is busy with something
    /// else, or the app is quitting); the video stays pending.
    #[error("cancelled")]
    Cancelled,
}

impl Error {
    /// Wraps an I/O error with the path it concerns.
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Error {
        Error::Io {
            path: path.into(),
            source,
        }
    }

    /// What to keep of it with a video: what the prober said, in the words
    /// it said it in.
    pub(crate) fn said(&self) -> String {
        match self {
            Error::Probe(said) | Error::Unreachable(said) => said.clone(),
            e => e.to_string(),
        }
    }
}

/// Result alias used throughout the crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;
