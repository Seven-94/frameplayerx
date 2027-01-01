//! Browsing the folders of a source.

use super::{App, Job};
use crate::ui::{self, Browse, FolderAction, SourcePage, SourceView};

/// The key an SFTP server shows in place of the one trusted for it, if that
/// is what is wrong.
pub(super) fn new_key(e: &fp_sources::Error) -> Option<ui::ServerKey> {
    match e {
        fp_sources::Error::HostKeyChanged {
            key, fingerprint, ..
        } => Some(ui::ServerKey {
            key: key.clone(),
            fingerprint: fingerprint.clone(),
        }),
        _ => None,
    }
}

impl App {
    pub(super) fn folder_action(&mut self, a: FolderAction) {
        match a {
            FolderAction::Browse { source, location } => self.browse(source, location),
            FolderAction::PlayAll {
                source,
                location,
                sort,
                filter,
                from,
            } => self.folder_play_all(source, location, sort, filter, from.map(|req| *req)),
            FolderAction::CancelPlayAll => self.cancel_folder_play_all(),
            FolderAction::PlayFound => self.play_found_folder_videos(),
            FolderAction::TrustKey { source, key } => self.trust_key(source, key),
        }
    }

    pub fn browse(&mut self, source: String, location: Option<String>) {
        if self.source_locked(&source) {
            self.ask_pin(&source);
            return;
        }
        let Some(src) = self.services.opener.source(&source) else {
            self.ui.toast(tr!("source-not-available"));
            return;
        };
        self.cancel_folder_play_all();
        // Into the listing on screen, else a folder page of its own.
        if !self
            .ui
            .sources
            .folder_mut()
            .is_some_and(|b| b.source == source)
        {
            self.ui.sources.open = Some(SourceView {
                source: source.clone(),
                name: src.name().to_string(),
                page: SourcePage::Folders(Browse {
                    source: source.clone(),
                    ..Default::default()
                }),
            });
        }
        let Some(b) = self.ui.sources.folder_mut() else {
            return;
        };
        b.add_on = src.kind() == fp_sources::SourceKind::AddOn;
        b.location = location.clone();
        b.loading = true;
        b.error = None;
        b.new_key = None;
        let lib = self.services.library.clone();
        let picking = self.ui.sources.picker().map(|p| p.what);
        self.jobs.spawn("list", move || {
            let result = src.list(location.as_deref()).map(|mut e| {
                if let Some(what) = picking {
                    what.sift(&mut e);
                    return e;
                }
                // Rows saved without the identities this listing taught the
                // source get them before they are looked up.
                if src.learns_locations()
                    && let Err(error) = lib.rewrite_source_locations(&source, |location| {
                        src.canonical_location(location)
                    })
                {
                    log::warn!("cannot update saved media locations for source {source}: {error}");
                }
                // The library's pictures for these videos: where one was
                // left off, or a thumbnail made for one the server has none
                // for.
                for entry in e
                    .iter_mut()
                    .filter(|e| e.kind == fp_core::source::EntryKind::Video)
                {
                    let Ok(Some(r)) = lib.get_by_location(&entry.location) else {
                        continue;
                    };
                    if (r.partly_watched() || entry.thumbnail_url.is_none())
                        && let Some(p) = r.picture()
                    {
                        entry.thumbnail_url = Some(p);
                    }
                    // How far this headset got, where the source keeps none.
                    if entry.progress.is_none() {
                        entry.progress = r.progress().map(|p| p as f32);
                        entry.played = r.play_count > 0;
                    }
                }
                e
            });
            let new_key = result.as_ref().err().and_then(new_key);
            let notice = src.notice(location.as_deref());
            let result = result.map_err(|e| {
                let removable = source == crate::services::REMOVABLE_SOURCE;
                match e {
                    fp_sources::Error::NotInserted => tr!("source-not-inserted").to_string(),
                    _ if removable && crate::platform::drives::removable_mounts().is_empty() => {
                        tr!("source-no-drives").to_string()
                    }
                    e => crate::errors::source(&e),
                }
            });
            Job::Listed {
                source,
                location,
                result,
                new_key,
                notice,
            }
        });
    }

    /// A folder listing, for the folder on screen if it is still that one.
    pub(super) fn listed(
        &mut self,
        source: &str,
        location: Option<&str>,
        result: Result<Vec<fp_core::source::Entry>, String>,
        new_key: Option<ui::ServerKey>,
        notice: Option<String>,
    ) {
        // Choosing a folder has no other order to pick.
        let sort = match self.ui.sources.picker() {
            Some(_) => fp_sources::EntrySort::Name,
            None => self.settings.browse_sort,
        };
        let Some(b) = self
            .ui
            .sources
            .folder_mut()
            .filter(|b| b.source == source && b.location.as_deref() == location)
        else {
            return;
        };
        b.loading = false;
        b.new_key = new_key;
        b.notice = notice.filter(|_| result.is_ok());
        match result {
            Ok(mut e) => {
                if b.add_on {
                    b.list(e);
                } else {
                    fp_sources::sort_entries_by(&mut e, sort);
                    b.entries = e;
                }
                b.error = None;
            }
            Err(e) => b.error = Some(e),
        }
    }

    /// Trusts `key` for SFTP source `source` in place of the one it had, and
    /// asks again for what is on screen.
    fn trust_key(&mut self, source: String, key: String) {
        if self.source_locked(&source) {
            self.ask_pin(&source);
            return;
        }
        let mut list = self.services.source_configs.clone();
        let Some(fp_sources::SourceConfig::Sftp(c)) = list.iter_mut().find(|c| c.id() == source)
        else {
            return;
        };
        c.host_key = Some(key);
        let name = c.name.clone();
        log::info!("trusting another key for {source}");
        let change = self.services.set_sources(list);
        if let Some(e) = change.save_error {
            self.ui.toast(tr!(
                "source-changed-unsaved",
                name = name.as_str(),
                error = crate::errors::source(&e)
            ));
        }
        let library = self
            .source_config(&source)
            .is_some_and(fp_sources::SourceConfig::is_library);
        if library {
            self.scan_source(&source, false, false);
        }
        let folder = self.ui.sources.folder_mut().filter(|b| b.source == source);
        if !library || folder.is_some() {
            let location = folder.and_then(|b| b.location.clone());
            self.browse(source, location);
        }
    }
}
