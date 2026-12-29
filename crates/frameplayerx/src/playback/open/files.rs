//! The files beside a video: subtitles, haptic scripts and the subtitles
//! downloaded for it.

use super::Context;
use super::video::Video;
use crate::playback::subtitles::Pick;
use crate::playback::{OpenRequest, local_subtitle_original, local_video_path, subtitle_signature};
use crate::services::Opener;
use fp_core::source::{Entry, SubtitleFile};
use fp_haptics::{Axis, Script};
use fp_library::{MediaRecord, OriginalSubtitleSignature, PickedSubtitles, UserSubtitle};
use fp_sources::Source;
use fp_sources::sidecar::subtitle_file;
use fp_sources::urlutil::last_segment;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) struct Files {
    /// Where its haptic scripts are.
    pub scripts: Vec<String>,
    /// The files beside it, then those downloaded for it.
    pub subtitles: Vec<SubtitleFile>,
    /// The places in [`Self::subtitles`] of those it may start with: not a
    /// download that is gone or was made for another version of the video, nor
    /// what is beside a disc image, for a title that isn't its main one.
    pub eligible: Vec<usize>,
    pub downloaded: Vec<UserSubtitle>,
    /// Tells the video a subtitle was downloaded for from another version.
    pub signature: OriginalSubtitleSignature,
}

impl Files {
    pub fn find(
        req: &OpenRequest,
        video: &Video,
        record: Option<&MediaRecord>,
        cx: Context,
    ) -> Files {
        // The files beside a disc image are timed to its main title.
        let main = req.disc_title.is_none();
        let haptics = cx.settings.haptics_enabled && main;
        let (scripts, mut subtitles) = match &video.download {
            Some(d) => (
                (d.script_locations().into_iter())
                    .filter(|_| haptics)
                    .collect(),
                d.subtitle_files(),
            ),
            None => sidecars(
                &video.location,
                &video.name,
                video.entry.as_ref(),
                record,
                video.source.clone(),
                haptics,
            ),
        };
        let downloaded = record.map_or_else(Vec::new, |r| {
            cx.library.user_subtitles(r.id).unwrap_or_else(|err| {
                log::warn!("reading subtitle downloads: {err}");
                Vec::new()
            })
        });
        let signature = signature(video, record, &downloaded);
        let picked = record.and_then(|r| r.tracks.subtitles.as_ref());
        let by_hand =
            |f: &SubtitleFile| matches!(picked, Some(PickedSubtitles::File(l)) if *l == f.location);
        let mut eligible: Vec<usize> = (0..subtitles.len())
            .filter(|&i| main || by_hand(&subtitles[i]))
            .collect();
        for attachment in &downloaded {
            let file = attachment.as_file();
            let present = cx.opener.open(&file.location).is_ok();
            let changed = (attachment.original_signature.as_ref())
                .is_some_and(|known| known.differs_from(&signature));
            if present && !changed {
                eligible.push(subtitles.len());
            }
            subtitles.push(file);
        }
        Files {
            scripts,
            subtitles,
            eligible,
            downloaded,
            signature,
        }
    }

    /// The subtitles it may start with, in the order of [`Self::eligible`].
    pub fn starting(&self) -> Vec<SubtitleFile> {
        let at = |&i: &usize| self.subtitles[i].clone();
        self.eligible.iter().map(at).collect()
    }

    /// `pick` out of [`Self::starting`], by its place in [`Self::subtitles`].
    pub fn place(&self, pick: Pick) -> Pick {
        match pick {
            Pick::File(i) => Pick::File(self.eligible[i]),
            pick => pick,
        }
    }
}

/// What tells this version of the video from others, with the file's hash
/// when a subtitle in `downloaded` was found by one.
fn signature(
    video: &Video,
    record: Option<&MediaRecord>,
    downloaded: &[UserSubtitle],
) -> OriginalSubtitleSignature {
    let entry = video.entry.as_ref();
    let mut signature = subtitle_signature(
        &video.location,
        entry
            .and_then(|e| e.size)
            .or_else(|| record.and_then(|r| r.size)),
        entry
            .and_then(|e| e.modified)
            .or_else(|| record.and_then(|r| r.mtime)),
    );
    let hashed = |s: &UserSubtitle| {
        let known = s.original_signature.as_ref();
        known.is_some_and(|known| known.moviehash.is_some())
    };
    if downloaded.iter().any(hashed)
        && let Some(file) = local_subtitle_original(&video.location)
        && let Ok(Some(hash)) = fp_sources::media_identity::movie_hash(
            &file,
            Instant::now() + Duration::from_secs(1),
            || false,
        )
    {
        signature.moviehash = Some(hash.hash);
    }
    signature
}

/// Haptic script locations (with `with_scripts`) and subtitle files for the
/// video `name`: from its library record, its entry, then the source's
/// sidecar files (or the video's folder on the headset or a card, when opened
/// without a source); scripts of a local file not otherwise found are also
/// looked for in the Interactive folder.
pub(super) fn sidecars(
    location: &str,
    name: &str,
    entry: Option<&Entry>,
    record: Option<&MediaRecord>,
    source: Option<Arc<dyn Source>>,
    with_scripts: bool,
) -> (Vec<String>, Vec<SubtitleFile>) {
    let mut scripts: Vec<String> = record.map(|r| r.scripts.clone()).unwrap_or_default();
    let mut subs = Vec::new();
    let mut folder_checked = false;
    if let Some(e) = entry {
        scripts.extend(e.scripts.iter().cloned());
        match source.and_then(|src| src.sidecars(e).ok()) {
            Some(side) => {
                folder_checked = true;
                scripts.extend(side.scripts.into_iter().map(|s| s.location));
                subs.extend(side.subtitles);
            }
            None => subs.extend(fp_sources::Sidecars::from_entry(e).subtitles),
        }
    }
    if !folder_checked
        && local_video_path(location).is_some()
        && let Ok(side) = fp_sources::LocalSource::sidecars_at(location)
    {
        scripts.extend(side.scripts.into_iter().map(|s| s.location));
        subs.extend(side.subtitles);
    }
    // The record knows only where its files are; their names tell the rest.
    if let Some(r) = record {
        subs.extend(r.subtitles.iter().map(|l| subtitle_file(l, name)));
    }
    if !with_scripts {
        scripts.clear();
    } else if scripts.is_empty()
        && let Some(path) = local_video_path(location)
    {
        let dirs = vec![fp_core::dirs::interactive_dir()];
        scripts = fp_haptics::funscript::find_scripts(&path, &dirs)
            .into_iter()
            .map(|(_, p)| p.display().to_string())
            .collect();
    }
    let mut seen_scripts = std::collections::HashSet::new();
    scripts.retain(|s| seen_scripts.insert(s.clone()));
    let mut seen = std::collections::HashSet::new();
    subs.retain(|s| seen.insert(s.location.clone()));
    (scripts, subs)
}

pub(super) fn load_scripts(
    opener: &Opener,
    source_id: Option<&str>,
    locations: &[String],
) -> Vec<(Axis, Script)> {
    let read = |loc: &str| -> Result<_, Box<dyn std::error::Error>> {
        let bytes = opener.fetch_in(source_id, loc, 64 << 20)?;
        Ok(fp_haptics::funscript::parse_script_file(
            &last_segment(loc),
            &bytes,
        )?)
    };
    let mut scripts = Vec::new();
    for loc in locations {
        match read(loc) {
            Ok(mut s) => scripts.append(&mut s),
            Err(e) => log::warn!("script {loc}: {e}"),
        }
    }
    scripts
}
