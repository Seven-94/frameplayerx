//! Error type shared by every source.
//!
//! URLs inside errors are always redacted (no passwords), so errors can be
//! logged and shown in the UI as they are.

use std::io;

/// Everything that can go wrong while browsing or reading a source.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Local or socket I/O failed.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// The server answered with an unexpected HTTP status.
    #[error("HTTP {status} from {url}")]
    HttpStatus {
        status: u16,
        /// Redacted request URL.
        url: String,
    },
    /// The HTTP request could not be completed (connection, TLS, timeout).
    #[error("request to {url} failed: {message}")]
    Http {
        /// Redacted request URL.
        url: String,
        message: String,
    },
    /// No connection to the server could be made: it is off, at another
    /// address, or behind a firewall.
    #[error("no connection to {0}")]
    Unreachable(String),
    /// The server was reached, but sent none of the video.
    #[error("{server} sent nothing in {seconds} s")]
    Silent { server: String, seconds: u64 },
    /// The server rejected the credentials (HTTP 401/403, SMB logon failure).
    #[error("authentication failed for {0}")]
    Auth(String),
    /// The server didn't take the source's user name, password or key. They
    /// aren't tried again until the source is edited or opened.
    #[error("{0} refused the sign-in, which isn't tried again for now")]
    SignInRefused(String),
    /// The server no longer accepts the saved sign-in and it cannot be
    /// renewed without signing in again.
    #[error("{0} has signed this headset out: edit the source under Sources and sign in again")]
    SignedOut(String),
    #[error("not found: {0}")]
    NotFound(String),
    /// The microSD card or USB drive a location is on is not mounted.
    #[error("the microSD card or USB drive it is on is not inserted")]
    NotInserted,
    /// A URL or location string could not be understood.
    #[error("invalid location {location}: {reason}")]
    InvalidLocation {
        /// Redacted location.
        location: String,
        reason: String,
    },
    /// A server response (XML, JSON, HTML) could not be parsed.
    #[error("cannot parse {what}: {message}")]
    Parse {
        /// What was being parsed.
        what: String,
        message: String,
    },
    /// A stream whose pieces only its own apps can decrypt (DRM).
    #[error("the video is copy-protected")]
    Protected,
    /// The operation is not possible with this source or server.
    #[error("not supported: {0}")]
    Unsupported(String),
    /// The server doesn't send this video as it is, only transcoded.
    #[error("not supported: {0}")]
    NeedsTranscode(String),
    #[error("SMB error: {0}")]
    Smb(String),
    /// SMB support is not available in this build.
    #[error("SMB unavailable: {0}")]
    SmbUnavailable(String),
    #[error("SFTP error: {0}")]
    Sftp(String),
    /// SFTP support is not available in this build.
    #[error("SFTP unavailable: {0}")]
    SftpUnavailable(String),
    /// The server's key isn't the one trusted for the source: another
    /// machine answers at its address, or the server was reinstalled.
    /// `key` is the one it showed, in OpenSSH form.
    #[error("{server}: the server's key changed to {fingerprint}")]
    HostKeyChanged {
        server: String,
        key: String,
        fingerprint: String,
    },
    /// The key file is password-protected and the passphrase is missing or
    /// doesn't unlock it.
    #[error("{0}: the key file's passphrase is missing or wrong")]
    KeyPassphrase(String),
    #[error("NFS error: {0}")]
    Nfs(String),
    /// NFS support is not available in this build.
    #[error("NFS unavailable: {0}")]
    NfsUnavailable(String),
    /// An add-on failed, in its own words.
    #[error("{name}: {message}")]
    AddOn { name: String, message: String },
    /// The add-on of the source of this name isn't in the add-ons folder.
    #[error("{0}: its add-on is gone")]
    AddOnMissing(String),
    #[error("{0}: its add-on took too long")]
    AddOnSlow(String),
    /// The version of a video that was picked isn't there any more.
    #[error("that version is gone")]
    AddOnGone,
    #[error("{0} has nothing to play for this")]
    AddOnNothing(String),
    /// A file in the add-ons folder isn't an add-on.
    #[error("{file} isn't an add-on: {reason}")]
    AddOnFile { file: String, reason: String },
    #[error("invalid source configuration: {0}")]
    Config(String),
}

/// Result alias for this crate.
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub(crate) fn parse(what: impl Into<String>, message: impl ToString) -> Error {
        Error::Parse {
            what: what.into(),
            message: message.to_string(),
        }
    }

    pub(crate) fn invalid(location: &str, reason: impl Into<String>) -> Error {
        Error::InvalidLocation {
            location: crate::urlutil::redact(location),
            reason: reason.into(),
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::parse("JSON", e)
    }
}

impl From<fp_core::xml::XmlError> for Error {
    fn from(e: fp_core::xml::XmlError) -> Self {
        Error::parse("XML", e)
    }
}

impl From<Error> for io::Error {
    fn from(e: Error) -> io::Error {
        let kind = match e {
            Error::Io(e) => return e,
            Error::NotFound(_) => io::ErrorKind::NotFound,
            Error::Auth(_) | Error::SignInRefused(_) => io::ErrorKind::PermissionDenied,
            Error::Unsupported(_) | Error::NeedsTranscode(_) => io::ErrorKind::Unsupported,
            Error::InvalidLocation { .. } => io::ErrorKind::InvalidInput,
            Error::Parse { .. } => io::ErrorKind::InvalidData,
            _ => io::ErrorKind::Other,
        };
        io::Error::new(kind, e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_to_io_error_kinds() {
        let e: io::Error = Error::NotFound("x".into()).into();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        let e: io::Error = Error::Unsupported("seek".into()).into();
        assert_eq!(e.kind(), io::ErrorKind::Unsupported);
        let e: io::Error = Error::Auth("u".into()).into();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn invalid_location_is_redacted() {
        let e = Error::invalid("http://bob:hunter2@nas/x", "bad");
        assert!(!e.to_string().contains("hunter2"), "{e}");
    }
}
