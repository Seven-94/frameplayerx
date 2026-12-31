//! What went wrong, in the interface's language: what `services/` answers with
//! an error of its own, and the other crates' errors. Each words itself in
//! English for the log; what a server, a file or a system library said inside
//! one is kept as it was said.

use crate::services::libraries::FolderError;
use crate::services::{DeleteError, OpenError, SourceError};

pub fn open(e: &OpenError) -> String {
    match e {
        OpenError::NoSource => tr!("open-no-source").to_string(),
        OpenError::NotInserted => tr!("open-not-inserted").to_string(),
        OpenError::File { path, error, .. } => format!("{path}: {error}"),
        OpenError::Read(e) => io(e),
        OpenError::TooLarge(limit) => tr!("error-too-large", mb = (*limit >> 20)),
        OpenError::Source(e) | OpenError::AnySource(e) | OpenError::Transcode(e) => source(e),
        OpenError::Player(e) => media(e),
        OpenError::Of(name, e) => format!("{name}: {}", open(e)),
    }
}

pub fn delete(e: &DeleteError) -> String {
    match e {
        DeleteError::NoSource => tr!("open-no-source").to_string(),
        DeleteError::NotInserted => tr!("open-not-inserted").to_string(),
        DeleteError::NotAllowed => tr!("delete-not-allowed").to_string(),
        DeleteError::Source(e) => source(e),
    }
}

pub fn folder(e: FolderError) -> &'static str {
    match e {
        FolderError::NotFound => tr!("library-error-no-folder"),
        FolderError::NotWhole => tr!("library-error-full-path"),
        FolderError::Name => tr!("library-error-name"),
        FolderError::HoldsDrives => tr!("library-error-choose-folder"),
        FolderError::NoCardId => tr!("library-error-no-id"),
    }
}

pub fn unbuilt(e: &SourceError) -> String {
    format!("{}: {}", e.name, source(&e.error))
}

/// Why a file couldn't be read: what its source said, if that is why.
pub fn io(e: &std::io::Error) -> String {
    match e.get_ref().and_then(|e| e.downcast_ref()) {
        Some(e) => source(e),
        None => e.to_string(),
    }
}

pub fn source(e: &fp_sources::Error) -> String {
    use fp_sources::Error as E;
    match e {
        E::Io(io) => tr!("error-io", error = io.to_string()),
        E::HttpStatus { status, url } => {
            tr!(
                "error-http-status",
                status = status.to_string(),
                url = url.as_str()
            )
        }
        E::Http { url, message } => tr!("error-http", url = url.as_str(), error = message.as_str()),
        E::Unreachable(server) => tr!("error-unreachable", server = server.as_str()),
        E::Silent { server, seconds } => {
            tr!(
                "error-silent",
                server = server.as_str(),
                seconds = seconds.to_string()
            )
        }
        E::Auth(server) => tr!("error-auth", server = server.as_str()),
        E::SignInRefused(server) => tr!("error-sign-in-refused", server = server.as_str()),
        E::SignedOut(server) => tr!("error-signed-out", server = server.as_str()),
        E::NotFound(what) => tr!("error-not-found", what = what.as_str()),
        E::NotInserted => tr!("error-not-inserted").to_string(),
        E::InvalidLocation { location, reason } => tr!(
            "error-invalid-location",
            location = location.as_str(),
            reason = reason.as_str()
        ),
        E::Parse { what, message } => {
            tr!(
                "error-parse",
                what = what.as_str(),
                error = message.as_str()
            )
        }
        E::Protected => tr!("error-protected").to_string(),
        E::Unsupported(what) | E::NeedsTranscode(what) => {
            tr!("error-unsupported", what = what.as_str())
        }
        E::Smb(message) => tr!("error-smb", error = message.as_str()),
        E::SmbUnavailable(message) => tr!("error-smb-unavailable", error = message.as_str()),
        E::Sftp(message) => tr!("error-sftp", error = message.as_str()),
        E::SftpUnavailable(message) => tr!("error-sftp-unavailable", error = message.as_str()),
        E::HostKeyChanged { server, .. } => tr!("error-new-host-key", server = server.as_str()),
        E::KeyPassphrase(file) => tr!("error-key-passphrase", file = file.as_str()),
        E::Nfs(message) => tr!("error-nfs", error = message.as_str()),
        E::NfsUnavailable(message) => tr!("error-nfs-unavailable", error = message.as_str()),
        E::AddOn { name, message } => format!("{name}: {message}"),
        E::AddOnMissing(name) => tr!("error-add-on-missing", name = name.as_str()),
        E::AddOnSlow(name) => tr!("error-add-on-slow", name = name.as_str()),
        E::AddOnGone => tr!("error-add-on-gone").to_string(),
        E::AddOnNothing(name) => tr!("error-add-on-nothing", name = name.as_str()),
        E::AddOnFile { file, reason } => tr!(
            "error-add-on-file",
            file = file.as_str(),
            error = reason.as_str()
        ),
        E::Config(message) => tr!("error-config", error = message.as_str()),
    }
}

pub fn media(e: &fp_media::Error) -> String {
    use fp_media::Error as E;
    match e {
        E::Ffmpeg {
            context, message, ..
        } => {
            tr!(
                "error-ffmpeg",
                context = context.to_string(),
                error = message.as_str()
            )
        }
        E::NoStream("video") => tr!("error-no-video").to_string(),
        E::NoStream("audio") => tr!("error-no-audio").to_string(),
        E::NoStream(kind) => tr!("error-no-stream", kind = kind.to_string()),
        E::Unsupported(what) | E::NoHardwareDecoder(what) => {
            tr!("error-unsupported", what = what.as_str())
        }
        E::HardwareMemory(said) | E::HardwareTaken(said) => said.clone(),
        E::Refused(e) => io(e),
        E::Disc(message) => tr!("error-disc", error = message.as_str()),
        E::HardwareBusy(message, _) => tr!("error-hardware-busy", error = message.as_str()),
        E::HardwareTooBig(message) => tr!("error-hardware-too-big", error = message.as_str()),
        E::Audio(message) => tr!("error-audio", error = message.as_str()),
        E::Io(io) => tr!("error-io", error = io.to_string()),
        E::Interrupted => tr!("error-interrupted").to_string(),
    }
}

/// Why a video that was playing ended.
pub fn stopped(e: &fp_media::Stopped) -> String {
    use fp_media::Stopped as S;
    match e {
        S::Reopening { at, error } => {
            tr!(
                "player-stopped-jump",
                time = crate::wording::fmt_time(*at),
                error = media(error)
            )
        }
        S::Reading(error) => tr!("player-stopped-reading", error = media(error)),
    }
}

pub fn library(e: &fp_library::Error) -> String {
    use fp_library::Error as E;
    match e {
        E::Io { path, source } => format!("{}: {source}", path.display()),
        E::Spawn(io) => tr!("error-io", error = io.to_string()),
        E::MediaNotFound(_) | E::PlaylistNotFound(_) => tr!("error-library-gone").to_string(),
        // Worded here already, by the prober.
        E::Probe(said) | E::Unreachable(said) => said.clone(),
        E::Cancelled => tr!("error-interrupted").to_string(),
        E::Sqlite(_) | E::Json(_) | E::Jpeg(_) | E::TooNew { .. } | E::InvalidArgument(_) => {
            tr!("error-library", error = e.to_string())
        }
    }
}

pub fn update(e: &fp_updater::Error) -> String {
    use fp_updater::Error as E;
    match e {
        E::Http { url, source } => {
            tr!("error-http", url = url.as_str(), error = source.to_string())
        }
        E::HttpStatus { url, status } => tr!(
            "error-http-status",
            status = status.to_string(),
            url = url.as_str()
        ),
        E::RateLimited { until } => rate_limited(*until),
        E::Io { path, source, .. } => format!("{}: {source}", path.display()),
        E::NoArtifact { version, .. } => {
            tr!("error-update-no-build", version = version.as_str())
        }
        E::Cancelled => tr!("error-interrupted").to_string(),
        E::InvalidManifest(_)
        | E::MalformedSignature(_)
        | E::SignatureMismatch
        | E::NoPublicKey
        | E::InvalidKey(_)
        | E::RejectedUrl { .. }
        | E::SizeMismatch { .. }
        | E::ChecksumMismatch { .. }
        | E::Zip(_)
        | E::UnsafeArchivePath(_)
        | E::UnsupportedArchiveEntry(_)
        | E::ArchiveTooLarge(_)
        | E::InvalidInstall(_)
        | E::VersionMismatch { .. }
        | E::NoPreviousVersion(_) => tr!("error-update", error = e.to_string()),
    }
}

/// GitHub turned away this network, until the local time it said.
fn rate_limited(until: Option<u64>) -> String {
    let time = until
        .and_then(|t| i64::try_from(t).ok())
        .filter(|&t| t > fp_core::time::unix_now())
        .map(crate::platform::clock::time_at)
        .filter(|time| !time.is_empty());
    match time {
        Some(time) => tr!("settings-update-rate-limited", time = time),
        None => tr!("settings-update-rate-limited-later").to_string(),
    }
}

pub fn haptics(e: &fp_haptics::Error) -> String {
    use fp_haptics::Error as E;
    match e {
        E::Io(io) => tr!("error-io", error = io.to_string()),
        E::Script(said) => tr!("error-parse", what = "funscript", error = said.as_str()),
        E::Json(json) => tr!("error-parse", what = "JSON", error = json.to_string()),
        E::NotConnected(what) => tr!("error-haptics-not-connected", what = what.as_str()),
        E::Unsupported(what) => tr!("error-unsupported", what = what.as_str()),
        E::Http(said) | E::WebSocket(said) | E::Protocol(said) | E::Timeout(said) => {
            tr!("error-haptics-connection", error = said.as_str())
        }
        E::Config(said) => tr!("error-haptics-config", error = said.as_str()),
    }
}

pub fn remote(e: &fp_remote::RemoteError) -> String {
    use fp_remote::RemoteError as E;
    match e {
        E::Bind { addr, source } => tr!(
            "error-remote-port",
            address = addr.to_string(),
            error = source.to_string()
        ),
        E::TokenFile { path, source } => format!("{}: {source}", path.display()),
        E::Io(io) => tr!("error-io", error = io.to_string()),
        E::Random(said) | E::Http(said) => said.clone(),
        E::AlreadyRunning(_) => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_that_does_not_open_says_why_and_whether_it_is_gone() {
        let not_found = || fp_sources::Error::NotFound("film.mp4".into());
        let gone = OpenError::Source(not_found());
        assert_eq!(open(&gone), source(&not_found()));
        assert!(gone.gone());
        // A location of no source in particular: others may still have it.
        assert!(!OpenError::AnySource(not_found()).gone());

        let deleted = |gone| OpenError::File {
            path: "/videos/film.mp4".into(),
            error: std::io::ErrorKind::NotFound.into(),
            gone,
        };
        assert!(open(&deleted(true)).starts_with("/videos/film.mp4: "));
        assert!(deleted(true).gone() && !deleted(false).gone());

        // What it is of goes in front.
        let refused = OpenError::Transcode(not_found()).of("Film (1080p)");
        assert_eq!(
            open(&refused),
            format!("Film (1080p): {}", source(&not_found()))
        );
        assert!(deleted(true).of("Film").gone() && !refused.gone());
    }

    #[test]
    fn a_read_that_fails_says_what_its_source_said() {
        let refused = || fp_sources::Error::Auth("nas".into());
        assert_eq!(io(&refused().into()), source(&refused()));
        let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
        assert_eq!(io(&full), full.to_string());
        // A transcode asked for from another time, in English for the log.
        let silent = || fp_sources::Error::Silent {
            server: "nas".into(),
            seconds: 10,
        };
        let transcode = fp_media::Error::Refused(silent().into());
        assert_eq!(media(&transcode), source(&silent()));
        assert_eq!(transcode.to_string(), silent().to_string());
        assert_ne!(media(&transcode), transcode.to_string());
    }

    #[test]
    fn a_rate_limit_says_when_it_ends_by_the_headsets_clock() {
        let limited = |until| update(&fp_updater::Error::RateLimited { until });
        let soon = fp_core::time::unix_now() + 600;
        let text = limited(Some(soon as u64));
        assert!(
            text.contains(&crate::platform::clock::time_at(soon)),
            "{text}"
        );
        let later = tr!("settings-update-rate-limited-later");
        assert_eq!(limited(None), later);
        assert_eq!(limited(Some(1)), later, "already over");
    }
}
