//! The format a video plays in.

use crate::settings::Settings;
use fp_core::format::{self, ContainerHints, DetectedFormat, Evidence, VideoFormat};
use fp_core::source::Entry;
use fp_media::StreamInfo;

/// The format to play the video in, and the one detected without the
/// user's override: user override > container metadata > declared by the
/// source > file name > the picture, as seen before > aspect ratio > the
/// default chosen in Settings. What was seen is of the file's own video
/// track, not of `other_video`.
pub(super) fn detect_format(
    name: &str,
    info: &fp_media::MediaInfo,
    entry: Option<&Entry>,
    record: Option<&fp_library::MediaRecord>,
    other_video: bool,
    settings: &Settings,
) -> (DetectedFormat, DetectedFormat) {
    let (w, h) = info
        .video_stream()
        .map(StreamInfo::display_size)
        .unwrap_or((0, 0));
    let user = record.and_then(|r| r.user_format);
    let declared = declared_format(entry, record);
    let told = entry.map(|e| e.view).unwrap_or_default();
    let mut masked = told.masked;
    let mut hints = if info.hints.projection.is_some() || info.hints.stereo.is_some() {
        declared.map_or(info.hints, |f| info.hints.with_projection_of(&f))
    } else if let Some(f) = declared {
        masked |= f.alpha_packed;
        ContainerHints {
            projection: Some(f.projection),
            stereo: Some(f.stereo),
            eyes_swapped: f.eyes_swapped,
        }
    } else {
        info.hints
    };
    // The server was told of eyes the file has the wrong way round.
    hints.eyes_swapped |= told.eyes_swapped && hints.stereo.is_some_and(|s| s.is_stereo());
    let seen = record
        .map(|r| r.detected)
        .filter(|d| d.evidence == Evidence::Picture && !other_video);
    let unidentified = |mut d: DetectedFormat| {
        if let Some(seen) = seen.filter(|s| s.evidence < d.evidence) {
            return seen;
        }
        if d.evidence == Evidence::Default {
            d.format = settings.default_format;
        }
        d.format.alpha_packed |= masked && d.evidence != Evidence::User;
        d
    };
    let resolved = unidentified(format::resolve(user, hints, name, w, h));
    let detected = unidentified(format::resolve(None, hints, name, w, h));
    log::info!(
        "format {}{} ({}), {w}x{h}",
        resolved.format.label(),
        if resolved.format.alpha_packed {
            " with mask"
        } else {
            ""
        },
        resolved.evidence.label()
    );
    (resolved, detected)
}

/// The format a source declared for a video: on the browse entry, or, when
/// opened from the library or home (no entry), as saved in its record. A
/// DeoVR scene's `_LR_ALPHA.json` name alone makes a flat screen of a
/// fisheye passthrough video: mask in the corners, no height or forward.
pub(super) fn declared_format(
    entry: Option<&Entry>,
    record: Option<&fp_library::MediaRecord>,
) -> Option<VideoFormat> {
    entry.and_then(|e| e.format).or_else(|| {
        record
            .filter(|r| r.detected.evidence == Evidence::Metadata)
            .map(|r| r.detected.format)
    })
}
