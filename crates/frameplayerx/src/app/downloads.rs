//! Downloads asked for from the panels: starting, removing and retrying
//! them, and saying how they went.

use super::*;
use crate::ui::DownloadAction;
use crate::wording::display_title;

impl App {
    pub(super) fn download_action(&mut self, a: DownloadAction) {
        match a {
            DownloadAction::Check {
                source_id,
                location,
            } => self.check_download(source_id, location),
            DownloadAction::Start { reqs, title } => self.start_downloads(reqs, title),
            DownloadAction::Remove(ids) => self.remove_downloads(ids),
            DownloadAction::Retry(ids) => self.retry_downloads(&ids),
        }
    }

    pub(super) fn check_download(&mut self, source_id: String, location: String) {
        let opener = self.services.opener.clone();
        self.jobs.spawn("download-check", move || {
            let allowed = match opener.ask_download_allowed_in(&source_id, &location) {
                Ok(v) => Some(v),
                Err(e) => {
                    log::warn!("checking whether {location} may be downloaded: {e}");
                    None
                }
            };
            Job::DownloadCheck {
                source_id,
                location,
                allowed,
            }
        });
    }

    /// Notes downloads of these videos, `title` together, which the
    /// downloads then take in turn. Asks their server first, so not on the
    /// frame loop.
    pub(super) fn start_downloads(&mut self, reqs: Vec<OpenRequest>, title: String) {
        let library = self.services.library.clone();
        let opener = self.services.opener.clone();
        let downloads = self.services.downloads.clone();
        let root = crate::services::downloads::root_location(self.settings.download_to.as_ref());
        self.jobs.spawn("download", move || {
            let locations = reqs.iter().map(|r| r.location.clone()).collect();
            let result = add_downloads(reqs, |req| {
                let added = add_download(&library, &opener, &root, req)?;
                if added {
                    downloads.wake();
                }
                Ok(added)
            });
            Job::DownloadsAdded {
                locations,
                title,
                result,
            }
        });
    }

    pub(super) fn downloads_added(
        &mut self,
        locations: &[String],
        title: String,
        result: Result<(), String>,
    ) {
        self.ui.downloads.asked.retain(|l| !locations.contains(l));
        let title = display_title(&title);
        match result {
            Ok(()) => self
                .ui
                .toast(tr!("toast-download-started", title = title.as_str())),
            Err(e) => self.ui.toast(tr!(
                "toast-download-failed",
                title = title.as_str(),
                error = e
            )),
        }
        self.panels[MAIN].request_repaint();
    }

    pub(super) fn remove_downloads(&mut self, ids: Vec<fp_library::MediaId>) {
        let downloads = self.services.downloads.clone();
        self.jobs
            .spawn("download-remove", move || match downloads.remove(&ids) {
                Ok(()) => Job::Done,
                Err(e) => Job::Toast(tr!(
                    "download-remove-failed",
                    error = crate::errors::library(&e)
                )),
            });
    }

    pub(super) fn retry_downloads(&mut self, ids: &[fp_library::MediaId]) {
        for id in ids {
            if let Err(e) = self.services.library.retry_download(*id) {
                log::warn!("retrying the download of {id}: {e}");
            }
        }
        self.services.downloads.wake();
    }

    /// What the downloads say: one finished or failed. A locked source's
    /// videos aren't named.
    pub(super) fn poll_downloads(&mut self) {
        self.services
            .downloads
            .set_streaming(self.playback.as_ref().is_some_and(|p| p.streams));
        for event in self.services.downloads.take_events() {
            let (id, text) = match event {
                crate::services::downloads::Event::Finished { media_id, title } => (
                    media_id,
                    tr!("toast-downloaded", title = display_title(&title)),
                ),
                crate::services::downloads::Event::Failed {
                    media_id,
                    title,
                    error,
                } => (
                    media_id,
                    tr!(
                        "toast-download-failed",
                        title = display_title(&title),
                        error = error
                    ),
                ),
            };
            let hidden = self
                .services
                .library
                .get(id)
                .ok()
                .flatten()
                .is_some_and(|r| self.source_locked(&r.source_id));
            if !hidden {
                self.ui.toast(text);
            }
        }
        let generation = self.services.downloads.generation();
        if generation != self.downloads_seen {
            self.downloads_seen = generation;
            self.panels[MAIN].request_repaint();
        }
    }
}

/// Adds each of `reqs` by `add`, which says whether the server lets it be
/// downloaded. One it doesn't is left out; an error ends it, those before it
/// added.
fn add_downloads(
    reqs: Vec<OpenRequest>,
    mut add: impl FnMut(OpenRequest) -> Result<bool, String>,
) -> Result<(), String> {
    let mut any = false;
    for req in reqs {
        any |= add(req)?;
    }
    if any {
        Ok(())
    } else {
        Err(tr!("download-not-allowed").to_string())
    }
}

/// Finds or makes `req`'s video in the library and notes its download in a
/// new folder under `root`; `false` when its server doesn't let it be
/// downloaded.
fn add_download(
    library: &Library,
    opener: &crate::services::Opener,
    root: &str,
    req: OpenRequest,
) -> Result<bool, String> {
    let source_id = req
        .source_id
        .clone()
        .ok_or_else(|| tr!("source-not-available").to_string())?;
    let source = opener
        .source(&source_id)
        .ok_or_else(|| tr!("source-not-available").to_string())?;
    if crate::services::downloads::path_of(root).is_none() {
        return Err(tr!("open-not-inserted").to_string());
    }
    let entry = req.entry.clone().unwrap_or_else(|| {
        fp_core::source::Entry::new(
            req.shown_title(),
            req.location.clone(),
            fp_core::source::EntryKind::Video,
        )
    });
    // As playing it would: its details name it the way its library row does.
    let entry = source
        .details(&entry)
        .map_err(|e| crate::errors::source(&e))?;
    if !source
        .ask_download_allowed(&entry.location)
        .map_err(|e| crate::errors::source(&e))?
    {
        return Ok(false);
    }
    let record = match library
        .get_by_location(&entry.location)
        .map_err(|e| crate::errors::library(&e))?
    {
        Some(r) => r,
        None => {
            library
                .upsert_entry(&source_id, &entry)
                .map_err(|e| crate::errors::library(&e))?;
            library
                .get_by_location(&entry.location)
                .map_err(|e| crate::errors::library(&e))?
                .ok_or_else(|| tr!("source-not-available").to_string())?
        }
    };
    library
        .add_download(
            record.id,
            &crate::services::downloads::new_folder(root),
            "",
            entry.size,
        )
        .map_err(|e| crate::errors::library(&e))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_season_leaves_out_what_its_server_refuses_and_ends_at_an_error() {
        let ask = |names: &[&str]| {
            let mut added = Vec::new();
            let reqs = names
                .iter()
                .map(|n| OpenRequest {
                    location: (*n).into(),
                    ..Default::default()
                })
                .collect();
            let result = add_downloads(reqs, |req| match req.location.as_str() {
                "refused" => Ok(false),
                "lost" => Err("lost".to_string()),
                _ => {
                    added.push(req.location);
                    Ok(true)
                }
            });
            (added.join(" "), result)
        };
        assert_eq!(ask(&["1", "refused", "3"]), ("1 3".into(), Ok(())));
        assert_eq!(ask(&["1", "lost", "3"]), ("1".into(), Err("lost".into())));
        let (added, result) = ask(&["refused"]);
        assert!(added.is_empty() && result.is_err());
    }
}
