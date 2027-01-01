//! The video being opened, as its source has it, and what the library knows
//! of it.

use super::Context;
use crate::playback::request::OpenRequest;
use crate::services::OpenError;
use crate::settings::Settings;
use fp_core::source::{Entry, EntryKind, Version};
use fp_library::{Download, Library, MediaId, MediaRecord, PickedTracks};
use fp_sources::Source;
use fp_sources::urlutil::last_segment;
use std::sync::Arc;

/// The video as its source has it.
pub(super) struct Video {
    /// The file name its address ends in, if it names one.
    pub name: String,
    /// What messages call it: a Plex location names no file.
    pub label: String,
    pub location: String,
    pub source: Option<Arc<dyn Source>>,
    pub entry: Option<Entry>,
    /// Its download, which it plays from at once: its server, which may be
    /// out of reach, is asked nothing first.
    pub download: Option<Download>,
}

impl Video {
    pub fn find(req: &OpenRequest, cx: Context) -> Result<Video, OpenError> {
        let name = last_segment(&req.location);
        let source = (req.source_id.as_deref()).and_then(|id| cx.opener.source(id));
        let (entry, download) = match downloaded(cx.library, source.as_deref(), &req.location) {
            Some((location, download)) => {
                log::info!("{location}: playing its download");
                let mut e = (req.entry.clone()).unwrap_or_else(|| plain_entry(req, &name));
                e.location = location;
                (Some(e), Some(download))
            }
            None => (details(req, source.as_deref(), &name, cx.library)?, None),
        };
        if let Some(entry) = &entry
            && fp_sources::is_source_location(&entry.location)
        {
            let owner = fp_sources::location_owner(&entry.location).ok_or(OpenError::NoSource)?;
            if req.source_id.as_deref() != Some(owner.as_str()) {
                return Err(OpenError::NoSource);
            }
        }
        let location = (entry.as_ref()).map_or(&req.location, |e| &e.location);
        let label = match &entry {
            _ if !name.is_empty() => name.clone(),
            Some(e) => e.name.clone(),
            None => req.shown_title(),
        };
        Ok(Video {
            location: location.clone(),
            name,
            label,
            source,
            entry,
            download,
        })
    }

    /// Its server, for what is asked of it before the video plays.
    pub fn server(&self) -> Option<&Arc<dyn Source>> {
        self.source.as_ref().filter(|_| self.download.is_none())
    }

    pub fn as_entry(&self) -> Entry {
        self.entry.clone().unwrap_or_else(|| {
            Entry::new(self.name.clone(), self.location.clone(), EntryKind::Video)
        })
    }
}

/// An entry for a video opened from the library or home, called what the
/// library calls it until its source says more.
fn plain_entry(req: &OpenRequest, name: &str) -> Entry {
    let title = req.title.clone().unwrap_or_else(|| name.to_string());
    Entry::new(title, req.location.clone(), EntryKind::Video)
}

/// The video as its source describes it: a feed gives the stream's address and
/// metadata only here, and a server the subtitle files and chapters of one
/// opened from the library or home.
fn details(
    req: &OpenRequest,
    source: Option<&dyn Source>,
    name: &str,
    library: &Library,
) -> Result<Option<Entry>, OpenError> {
    let Some(source) = source else {
        return Ok(req.entry.clone());
    };
    let mut entry = match &req.entry {
        Some(e) => e.clone(),
        None if fp_sources::is_source_location(&req.location)
            || source.canonical_location(&req.location).is_some()
            || source.as_catalog().is_some() =>
        {
            plain_entry(req, name)
        }
        None => return Ok(None),
    };
    if entry.version.is_none() {
        entry.version = version_before(library, source, &entry.location);
    }
    match source.details(&entry) {
        Ok(e) => Ok(Some(e)),
        // Only its source can open it.
        Err(e) if fp_sources::is_source_location(&entry.location) => Err(OpenError::Source(e)),
        Err(_) => Ok(req.entry.clone()),
    }
}

/// Which of its versions a video played from last, or else what another
/// episode of its series did, for a source that leaves it to be kept here.
fn version_before(library: &Library, source: &dyn Source, location: &str) -> Option<Version> {
    let catalog = source.as_catalog().filter(|c| !c.capabilities().history)?;
    let location = source.canonical_location(location)?;
    let mut watched = library.watched_of(source.id()).ok()?;
    watched.retain(|r| r.version.is_some());
    if let Some(own) = watched.iter().find(|r| r.location == location) {
        return own.version.clone().map(Version::Again);
    }
    let series = catalog.series_of(&location)?;
    let of_series = |r: &MediaRecord| catalog.series_of(&r.location).as_ref() == Some(&series);
    let last = watched.into_iter().find(of_series)?;
    last.version.map(Version::Like)
}

/// What the library knows of the video.
pub(super) struct Known<'a> {
    pub record: Option<MediaRecord>,
    /// Where it was before its file was renamed, moved or replaced.
    pub were: Vec<String>,
    /// The tracks picked for it.
    pub picked: PickedTracks,
    /// Where it starts, seconds.
    pub start_at: f64,
    /// Its row, when that was made for this open.
    pub new: Option<NewRow<'a>>,
    /// The title the viewer made its disc's main one.
    pub main_title: Option<String>,
}

impl<'a> Known<'a> {
    /// Its row in the library, made for a remote video that has none and
    /// brought up to date for one that has. `was`: the video whose file it
    /// was found to be.
    pub fn find(req: &OpenRequest, video: &Video, was: Option<MediaId>, cx: Context<'a>) -> Self {
        let library = cx.library;
        let row_at = |location: &str| {
            let location = req.library_location(location);
            library.get_by_location(&location).ok().flatten()
        };
        // A colliding legacy record is kept during migration rather than losing
        // its user data. Opening that history row must retain its own record ID.
        let mut record = (!req.cast && !fp_sources::is_source_location(&req.location))
            .then(|| row_at(&req.location))
            .flatten()
            .filter(|r| req.source_id.as_deref() == Some(r.source_id.as_str()))
            .or_else(|| (!req.cast).then(|| row_at(&video.location)).flatten());
        let mut new = None;
        let new_row = |r: &MediaRecord| NewRow {
            library,
            id: r.id,
            location: r.library_location().into_owned(),
            kept: false,
        };
        if let Some(title) = &req.disc_title {
            if record.is_none() && !req.cast {
                record = disc_title_row(library, req, video, title);
                new = record.as_ref().map(new_row);
            }
        } else if let (Some(e), Some(sid)) = (&video.entry, &req.source_id) {
            match &record {
                None => {
                    if library.upsert_entry(sid, e).is_ok() {
                        record = row_at(&video.location);
                        new = record.as_ref().map(new_row);
                    }
                }
                // What its own source says now, as titles are kept current; a
                // video another source has (a library's) is left to it. A
                // download's server wasn't asked.
                Some(r) if &r.source_id == sid && video.download.is_none() => {
                    update_details(library, r.id, sid, e);
                    record = library.get(r.id).ok().flatten();
                }
                Some(_) => {}
            }
        }
        // As its source said now: a live video starts where it is.
        let live = match (&video.entry, &record) {
            (Some(e), Some(r))
                if video.download.is_none()
                    && req.source_id.as_deref() == Some(r.source_id.as_str())
                    && r.live != e.live =>
            {
                Some((r.id, e.live))
            }
            _ => None,
        };
        if let Some((id, live)) = live {
            match library.set_live(id, live) {
                Ok(()) => record = library.get(id).ok().flatten(),
                Err(e) => log::warn!("keeping whether it is live: {e}"),
            }
        }
        let were = match &record {
            Some(r) if video.download.is_none() => {
                crate::services::follow::take_over(cx.opener, library, r, video.entry.as_ref(), was)
            }
            _ => Vec::new(),
        };
        if !were.is_empty() {
            // It is that other video's now.
            if let Some(new) = new.take() {
                new.keep();
            }
            record = record.and_then(|r| library.get(r.id).ok().flatten());
        }
        let main_title = match &req.disc_title {
            None => record.as_ref().and_then(|r| r.main_title.clone()),
            Some(_) if req.cast => None,
            Some(_) => disc_row(library, req, video).and_then(|r| r.main_title),
        };
        Known {
            main_title,
            start_at: start_at(req, video, record.as_ref(), !were.is_empty(), cx),
            picked: (record.as_ref()).map_or_else(|| req.picked.clone(), |r| r.tracks.clone()),
            record,
            were,
            new,
        }
    }
}

/// The row of the disc image `video`.
fn disc_row(library: &Library, req: &OpenRequest, video: &Video) -> Option<MediaRecord> {
    [&req.location, &video.location]
        .into_iter()
        .find_map(|l| library.get_by_location(l).ok().flatten())
}

/// A row for title `title` of the disc image `video`, when the image has one:
/// without it nothing of the image is kept either.
fn disc_title_row(
    library: &Library,
    req: &OpenRequest,
    video: &Video,
    title: &str,
) -> Option<MediaRecord> {
    let image = disc_row(library, req, video)?;
    let row = library
        .upsert_disc_title(&image, title)
        .inspect_err(|e| log::warn!("adding title {title} of {}: {e}", image.location))
        .ok()?;
    library.get(row.id).ok().flatten()
}

/// A row made for a video that is opening. Dropped before the video is open,
/// it is taken out again, so nothing invisible is left behind.
pub(super) struct NewRow<'a> {
    library: &'a Library,
    id: MediaId,
    location: String,
    kept: bool,
}

impl NewRow<'_> {
    pub fn keep(mut self) {
        self.kept = true;
    }
}

impl Drop for NewRow<'_> {
    fn drop(&mut self) {
        if !self.kept
            && let Err(e) = self.library.remove_media(self.id)
        {
            log::warn!("forgetting {}: {e}", self.location);
        }
    }
}

fn update_details(library: &Library, id: MediaId, source: &str, entry: &Entry) {
    if let Ok(u) = fp_library::MediaUpsert::from_entry(source, entry)
        && let Err(e) = library.update_details(
            id,
            &fp_library::SourceDetails {
                title: Some(u.title.as_str()).filter(|t| !t.is_empty()),
                description: u.description.as_deref(),
                thumbnail_url: u.thumbnail_url.as_deref(),
                tags: u.tags.as_deref(),
            },
        )
    {
        log::warn!("updating the details of {}: {e}", entry.location);
    }
}

/// Where the video starts: where it was asked to, else where it was left. A
/// live one starts where it is now, so at 0, which asks for no skip.
/// `moved`: it took over from the video its file was before.
fn start_at(
    req: &OpenRequest,
    video: &Video,
    record: Option<&MediaRecord>,
    moved: bool,
    cx: Context,
) -> f64 {
    if video.entry.as_ref().is_some_and(|e| e.live) || record.is_some_and(|r| r.live) {
        return 0.0;
    }
    if let Some(at) = req.start_at {
        return at;
    }
    // Watched offline last time, the headset's resume point is the newer.
    let played_offline = record.is_some_and(|r| cx.library.played_offline(r.id).unwrap_or(false));
    let server = (video.entry.as_ref())
        .and_then(|e| e.resume)
        // To the server, one that takes over from another is new.
        .filter(|at| !played_offline && (!moved || *at > 0.0));
    resume_point(server, record.map(|r| r.resume_position), cx.settings).unwrap_or(0.0)
}

/// The finished download of the video at `location`, under the location
/// its library row has, while its file is there to read.
fn downloaded(
    library: &Library,
    source: Option<&dyn Source>,
    location: &str,
) -> Option<(String, Download)> {
    let canonical = source.and_then(|s| s.canonical_location(location));
    [Some(location.to_string()), canonical]
        .into_iter()
        .flatten()
        .find_map(|l| {
            let d = library.finished_download(&l).ok().flatten()?;
            let path = crate::services::downloads::path_of(&d.video_location())?;
            path.is_file().then_some((l, d))
        })
}

/// Where a video starts when its request doesn't say: its server's resume
/// point, which knows where it was left on any device, else the library's
/// (`local`), which knows only this headset and is kept only with the watch
/// history on. Neither with resuming off, or within a second of the start.
pub(super) fn resume_point(
    server: Option<f64>,
    local: Option<f64>,
    settings: &Settings,
) -> Option<f64> {
    server
        .or(local.filter(|_| settings.watch_history))
        .filter(|p| settings.resume && *p > 1.0)
}

#[cfg(all(test, feature = "add-ons"))]
mod tests {
    use super::*;
    use crate::services::catalog::tests::{films, item, watch};
    use fp_sources::CatalogItem;

    #[test]
    fn an_episode_starts_from_what_the_last_one_did() {
        let (_folder, source, library) = films();
        let [one, two] = ["e11", "e12"].map(|id| item(&source, id));
        let film = item(&source, "f");
        let before = |i: &CatalogItem| version_before(&library, &source, &i.location);
        assert_eq!(before(&one), None);
        library
            .set_version(watch(&library, &one, 20.0), "4K")
            .unwrap();
        assert_eq!(before(&one), Some(Version::Again("4K".into())));
        assert_eq!(before(&two), Some(Version::Like("4K".into())));
        library
            .set_version(watch(&library, &two, 20.0), "HD")
            .unwrap();
        assert_eq!(before(&two), Some(Version::Again("HD".into())));
        assert_eq!(
            before(&item(&source, "e21")),
            Some(Version::Like("HD".into()))
        );
        assert_eq!(before(&film), None);
    }
}
