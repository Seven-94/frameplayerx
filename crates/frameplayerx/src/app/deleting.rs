//! Deleting a video's file: asking its server whether it may be, and taking
//! it out of everything that showed it.

use super::{App, Job, MAIN, feeds};
use crate::playback;
use crate::ui::{self, Browse, DeleteAction, SourcePage};
use crate::wording::display_title;
use std::time::Duration;

impl App {
    pub(super) fn delete_action(&mut self, a: DeleteAction) {
        match a {
            DeleteAction::Check {
                source_id,
                location,
            } => self.check_delete(source_id, location),
            DeleteAction::Delete(target) => self.delete_file(target),
        }
    }

    pub(super) fn check_delete(&mut self, source_id: Option<String>, location: String) {
        let opener = self.services.opener.clone();
        self.jobs.spawn("delete-check", move || {
            let allowed = match opener.ask_delete_allowed_in(source_id.as_deref(), &location) {
                Ok(v) => Some(v),
                Err(e) => {
                    log::warn!("checking delete permission for {location}: {e}");
                    None
                }
            };
            Job::DeleteCheck {
                source_id,
                location,
                allowed,
            }
        });
    }

    pub(super) fn delete_file(&mut self, target: ui::DeleteTarget) {
        if self.ui.delete_file.under_way.is_some() {
            return;
        }
        self.ui.delete_file.under_way = Some(target.location.clone());
        let keys = self.deleted_location_keys(target.source_id.as_deref(), &target.location);
        let wait_playback = self
            .playback
            .as_ref()
            .is_some_and(|p| keys.contains(&p.request.location));
        if wait_playback {
            self.close_playback();
        }
        let opener = self.services.opener.clone();
        self.jobs.spawn("delete-file", move || {
            if wait_playback {
                let _ = playback::wait_closed(Duration::from_secs(5));
            }
            let result = opener
                .delete_in(target.source_id.as_deref(), &target.location)
                .map_err(|e| {
                    log::warn!("delete failed: {e}");
                    crate::errors::delete(&e)
                });
            Job::Deleted {
                target,
                playing: wait_playback,
                result,
            }
        });
    }

    pub(super) fn deleted(
        &mut self,
        target: ui::DeleteTarget,
        playing: bool,
        result: Result<(), String>,
    ) {
        self.ui.delete_file.under_way = None;
        self.panels[MAIN].request_repaint();
        if let Err(e) = result {
            self.ui.toast(tr!("delete-failed", error = e.as_str()));
            return;
        }
        let ui::DeleteTarget {
            title,
            location,
            source_id,
            catalog_item_id,
        } = target;
        let keys = self.deleted_location_keys(source_id.as_deref(), &location);
        self.ui.delete_file.checks.clear();

        if self
            .playback
            .as_ref()
            .is_some_and(|p| keys.contains(&p.request.location))
        {
            self.close_playback();
        }
        let next = self
            .queue
            .remove_where(|r| keys.contains(&r.location), self.settings.loop_playlist);
        self.ui
            .playlists
            .picking
            .take_if(|p| p.reqs.iter().any(|r| keys.contains(&r.location)));
        if let Some(scan) = &mut self.folder_play_all {
            scan.forget(&keys);
        }
        for key in &keys {
            self.forget_deleted(key);
        }
        self.remove_from_pages(&keys, source_id.as_deref(), catalog_item_id.as_deref());

        self.ui.invalidate();
        let shown = display_title(&title);
        self.ui.toast(tr!("toast-deleted", title = shown.as_str()));
        self.panels[MAIN].request_repaint();
        // Up next goes on, unless another video was opened meanwhile.
        if playing
            && self.playback.is_none()
            && self.ui.opening.title.is_none()
            && let Some(req) = next.and_then(|i| self.queue.jump(i).cloned())
        {
            self.open_request(req);
        }
    }

    /// Location aliases (raw path, `volume://` stable URI, canonical URI) that
    /// may refer to the deleted item across queue, library, playback and pages.
    fn deleted_location_keys(&self, source_id: Option<&str>, location: &str) -> Vec<String> {
        let mut keys = Vec::new();
        let mut push = |s: &str| {
            if !s.is_empty() && !keys.iter().any(|k| k == s) {
                keys.push(s.to_string());
            }
        };
        push(location);
        let stable = fp_core::volume::stable(location);
        push(stable.as_ref());
        if let Some(resolved) = fp_core::volume::resolve(location) {
            push(&resolved);
        }
        if let Some(stripped) = location.strip_prefix("file://") {
            push(stripped);
            push(fp_core::volume::stable(stripped).as_ref());
        }
        let owner = fp_sources::location_owner(location).or_else(|| source_id.map(str::to_owned));
        if let Some(src) = owner
            .as_deref()
            .and_then(|id| self.services.opener.source(id))
        {
            if let Some(c) = src.canonical_location(location) {
                push(&c);
            }
            if let Some(resolved) = fp_core::volume::resolve(location)
                && let Some(c) = src.canonical_location(&resolved)
            {
                push(&c);
            }
        }
        keys
    }

    /// Takes the video at `location` out of the library, with its pictures
    /// and its download, and a disc's other titles.
    fn forget_deleted(&mut self, location: &str) {
        self.thumbs.forget(location);
        let library = &self.services.library;
        let mut rows = library.disc_titles(location).unwrap_or_default();
        rows.extend(library.get_by_location(location).ok().flatten());
        for rec in rows {
            self.forget_row(&rec);
        }
    }

    fn forget_row(&mut self, rec: &fp_library::MediaRecord) {
        if let Some(pic) = rec.picture() {
            self.thumbs.forget(&pic);
        }
        for p in [&rec.thumbnail, &rec.resume_thumbnail]
            .into_iter()
            .flatten()
        {
            self.thumbs.forget(&p.to_string_lossy());
        }
        if let Some(url) = &rec.thumbnail_url {
            self.thumbs.forget(url);
        }
        self.ui.details.open.take_if(|(_, id)| *id == rec.id);
        self.ui.details.format_drawer.take_if(|id| *id == rec.id);
        // Its download goes with it, found before its row is gone.
        if let Some(folder) = self.services.downloads.release(rec.id) {
            self.jobs.spawn("download-delete", move || {
                crate::services::downloads::delete_folders(&[folder]);
                Job::Done
            });
        }
        if let Err(e) = self.services.library.remove_media(rec.id) {
            log::warn!("removing deleted media {} from library: {e}", rec.location);
        }
    }

    /// Takes the video known by `keys`, of `source`, out of the source open
    /// and those kept as they were left, and the server's rows on Home.
    fn remove_from_pages(&mut self, keys: &[String], source: Option<&str>, item: Option<&str>) {
        let mut feed_saved = false;
        let thumbs = &mut self.thumbs;
        for sv in self
            .ui
            .sources
            .open
            .iter_mut()
            .chain(self.ui.sources.left.values_mut())
        {
            // A media server's item ids are its own: another server can
            // have the same one.
            let own_source = source == Some(sv.source.as_str());
            let folder = match &mut sv.page {
                SourcePage::Folders(b) => Some(b),
                SourcePage::Local(l) => l.folder.as_mut(),
                SourcePage::Library(l) => l.folder.as_mut(),
                SourcePage::Catalog(j) => {
                    for thumb in j.remove_item(item.filter(|_| own_source), keys) {
                        thumbs.forget(&thumb);
                    }
                    j.folder_mut()
                }
                SourcePage::Feed(f) => {
                    let (changed, forgotten) = f.remove_scene(keys);
                    for thumb in forgotten {
                        thumbs.forget(&thumb);
                    }
                    if changed && let Some(source) = source {
                        f.unsaved = 0;
                        feed_saved = true;
                        feeds::save_listing(&self.jobs, source, f.library());
                    }
                    None
                }
                // Its rows are read again with the downloads' generation.
                SourcePage::Downloads(_) => None,
            };
            if let Some(b) = folder {
                remove_from_browse(b, keys, thumbs);
            }
        }
        if let Some(h) = self.ui.home.server.as_mut() {
            let item = item.filter(|_| source == Some(h.source.as_str()));
            for thumb in h.view.remove_item(item, keys) {
                thumbs.forget(&thumb);
            }
        }
        // A feed opens from its saved listing, so a video deleted elsewhere
        // leaves that too.
        if !feed_saved
            && let Some(source) = source
            && self
                .services
                .opener
                .source(source)
                .is_some_and(|s| s.as_scene_feed().is_some())
        {
            feeds::remove_from_saved(&self.jobs, source, keys.to_vec());
        }
    }
}

fn remove_from_browse(b: &mut Browse, keys: &[String], thumbs: &mut ui::thumbs::Thumbs) {
    b.entries.retain(|e| {
        if keys.contains(&e.location) {
            if let Some(t) = &e.thumbnail_url {
                thumbs.forget(t);
            }
            false
        } else {
            true
        }
    });
}
