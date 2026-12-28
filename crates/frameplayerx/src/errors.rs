//! What went wrong, in the interface's language: what `services/` answers with
//! an error of its own, and the source and media crates' errors. Each words
//! itself in English for the log; what a server, a file or a library said
//! inside one is kept as it was said.

use crate::services::libraries::FolderError;
use crate::services::{DeleteError, OpenError};

pub fn open(e: &OpenError) -> String {
    match e {
        OpenError::NoSource => tr!("open-no-source").to_string(),
        OpenError::NotInserted => tr!("open-not-inserted").to_string(),
        OpenError::File { path, error, .. } => format!("{path}: {error}"),
        OpenError::Read(e) => e.to_string(),
        OpenError::TooLarge(limit) => tr!("error-too-large", mb = (*limit >> 20)),
        OpenError::Source(e) | OpenError::AnySource(e) => source(e),
        OpenError::Transcode(said) => said.clone(),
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
        E::Unsupported(what) => tr!("error-unsupported", what = what.as_str()),
        E::Disc(message) => tr!("error-disc", error = message.as_str()),
        E::HardwareBusy(message, _) => tr!("error-hardware-busy", error = message.as_str()),
        E::HardwareTooBig(message) => tr!("error-hardware-too-big", error = message.as_str()),
        E::Audio(message) => tr!("error-audio", error = message.as_str()),
        E::Io(io) => tr!("error-io", error = io.to_string()),
        E::Interrupted => tr!("error-interrupted").to_string(),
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
        let refused = OpenError::Transcode("HTTP 500".into()).of("Film (1080p)");
        assert_eq!(open(&refused), "Film (1080p): HTTP 500");
        assert!(deleted(true).of("Film").gone() && !refused.gone());
    }
}
