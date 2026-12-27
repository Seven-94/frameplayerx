//! Browsing sources and their folders, and adding, changing and removing them.

use super::*;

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
    /// The media library.
    pub(crate) fn library(&self) -> &Library {
        &self.services.library
    }

    /// The downloads, and the sources they come from.
    pub(crate) fn downloads(
        &self,
    ) -> (
        &crate::services::downloads::Downloads,
        &crate::services::Opener,
    ) {
        (&self.services.downloads, &self.services.opener)
    }

    pub(crate) fn source_config(&self, id: &str) -> Option<&fp_sources::SourceConfig> {
        self.services.source_config(id)
    }

    pub(crate) fn source_name(&self, id: &str) -> String {
        self.services
            .source_config(id)
            .map(|c| c.name().to_string())
            .unwrap_or_else(|| id.to_string())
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
        b.location = location.clone();
        b.loading = true;
        b.error = None;
        b.new_key = None;
        let lib = self.services.library.clone();
        self.jobs.spawn("list", move || {
            let result = src.list(location.as_deref()).map(|mut e| {
                // Browsing can teach feeds and DLNA the stable IDs behind
                // legacy media URLs. Convert those rows before looking them up.
                if matches!(
                    src.kind(),
                    fp_sources::SourceKind::Dlna
                        | fp_sources::SourceKind::DeoVr
                        | fp_sources::SourceKind::HereSphere
                ) && let Err(error) = lib
                    .rewrite_source_locations(&source, |location| src.canonical_location(location))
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
    ) {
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
        match result {
            Ok(mut e) => {
                fp_sources::sort_entries_by(&mut e, self.settings.browse_sort);
                b.entries = e;
                b.error = None;
            }
            Err(e) => b.error = Some(e),
        }
    }

    /// Trusts `key` for SFTP source `source` in place of the one it had, and
    /// asks again for what is on screen.
    pub(super) fn trust_key(&mut self, source: String, key: String) {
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
                error = e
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

    /// Opens a source at its top in the browser its kind gets: the videos
    /// and folders of a library, on the headset or a share, a Jellyfin/Emby
    /// client, a feed's scenes, or folders. One with filters is as it was
    /// left (see [`ui::sources::State::keep`]).
    pub(super) fn open_source(&mut self, source: String) {
        self.ui.close_details_on(Screen::Sources);
        self.ui.sources.pin_form = None;
        self.ui.sources.form = None;
        self.ui.screen = Screen::Sources;
        self.ui.sources.leave();
        if source == crate::services::LOCAL_HUB {
            self.ui.sources.open = Some(SourceView {
                source,
                name: tr!("sources-local").into(),
                page: SourcePage::Local(Default::default()),
            });
            return;
        }
        if source == crate::services::DOWNLOADS_HUB {
            self.ui.sources.open = Some(SourceView {
                source,
                name: tr!("downloads").into(),
                page: SourcePage::Downloads(Default::default()),
            });
            return;
        }
        if self.source_locked(&source) {
            self.ask_pin(&source);
            return;
        }
        // Copied from another profile: this person signs in first.
        if let Some(cfg) = self
            .services
            .source_config(&source)
            .filter(|c| crate::profiles::needs_sign_in(c))
        {
            self.ui.sources.form = Some(ui::edit_form(cfg));
            self.ui.toast(tr!("profiles-sign-in", name = cfg.name()));
            return;
        }
        let Some((kind, library)) = self
            .services
            .source_config(&source)
            .map(|c| (c.kind(), c.is_library()))
        else {
            self.ui.toast(tr!("source-not-available"));
            return;
        };
        let name = self.source_name(&source);
        self.feeds.forget_waiting();
        let left = self.ui.sources.take_left(&source).map(|sv| sv.page);
        let view = |page| SourceView {
            source: source.clone(),
            name: name.clone(),
            page,
        };
        match kind {
            _ if library => {
                let mut l = match left {
                    Some(SourcePage::Library(l)) => l,
                    _ => ui::local::LibraryView::new(&source),
                };
                l.grid.results = None;
                self.ui.sources.open = Some(view(SourcePage::Library(l)));
                // New files show up without a restart.
                self.scan_source(&source, false, false);
            }
            fp_sources::SourceKind::MediaBrowser | fp_sources::SourceKind::Plex => {
                let mut j = match left {
                    Some(SourcePage::Catalog(j)) => j,
                    _ => ui::catalog::CatalogView::new(self.ui.sources.next_seq()),
                };
                let load = j.reload();
                self.ui.sources.open = Some(view(SourcePage::Catalog(j)));
                if let Some((seq, load)) = load {
                    self.apply(Action::Catalog { source, seq, load });
                }
            }
            fp_sources::SourceKind::DeoVr | fp_sources::SourceKind::HereSphere => {
                let mut f = match left {
                    Some(SourcePage::Feed(f)) => f,
                    _ => ui::feeds::FeedView::new(kind),
                };
                f.loading = true;
                self.ui.sources.open = Some(view(SourcePage::Feed(f)));
                self.apply(Action::FeedLoad { source });
            }
            _ => {
                self.ui.sources.open = Some(view(SourcePage::Folders(Browse {
                    source: source.clone(),
                    ..Default::default()
                })));
                self.browse(source, None);
            }
        }
    }

    /// Downloads, on source `source`'s downloads.
    pub(crate) fn open_downloads_of(&mut self, source: String) {
        self.open_source(crate::services::DOWNLOADS_HUB.into());
        let name = self.source_name(&source);
        if let Some(SourceView {
            page: SourcePage::Downloads(d),
            ..
        }) = self.ui.sources.open.as_mut()
        {
            d.source = Some((source, name));
        }
    }

    // ---- editing sources ----

    pub(super) fn add_source(
        &mut self,
        cfg: fp_sources::SourceConfig,
        play_all_limit: Option<usize>,
    ) {
        self.settings.set_play_all_limit(cfg.id(), play_all_limit);
        if !self.check_nfs_root(&cfg, false) {
            self.insert_source(cfg);
        }
    }

    /// `nfs://host/` is the server's export `/`: asked of the server first,
    /// as one without it is the whole server (`nfs://host`). Whether it was
    /// asked, for a source being added or, with `saved`, saved.
    fn check_nfs_root(&mut self, cfg: &fp_sources::SourceConfig, saved: bool) -> bool {
        let fp_sources::SourceConfig::Nfs(c) = cfg else {
            return false;
        };
        if c.export != "/" {
            return false;
        }
        let c = c.clone();
        self.jobs.spawn("nfs_root_export", move || {
            let r = fp_sources::nfs::exports_root(&c).map_err(|e| crate::errors::source(&e));
            Job::NfsRootChecked(Box::new(c), r, saved)
        });
        true
    }

    /// Adds or saves an NFS source for the export `/` once the server has
    /// said whether it has one; if not, the whole server instead. A server
    /// that can't be asked keeps the address as typed.
    pub(super) fn nfs_root_checked(
        &mut self,
        mut c: fp_sources::NfsConfig,
        exported: Result<bool, String>,
        saved: bool,
    ) {
        let whole = match exported {
            Ok(true) => false,
            Ok(false) => true,
            Err(e) => {
                log::info!("{}: exports not listed ({e}); adding the export /", c.host);
                false
            }
        };
        if whole {
            c.export.clear();
        }
        let cfg = fp_sources::SourceConfig::Nfs(c);
        if saved {
            if self.save_source(cfg.clone()) && whole {
                self.ui.toast(tr!(
                    "source-saved-nfs-server",
                    name = cfg.name(),
                    address = cfg.address()
                ));
            }
            return;
        }
        if self.insert_source(cfg.clone()) && whole {
            self.ui.toast(tr!(
                "source-added-nfs-server",
                name = cfg.name(),
                address = cfg.address()
            ));
        }
    }

    /// Adds `cfg` to the sources and opens it; true when it was added and
    /// saved.
    fn insert_source(&mut self, cfg: fp_sources::SourceConfig) -> bool {
        let mut list = self.services.source_configs.clone();
        list.push(cfg.clone());
        let change = self.services.set_sources(list);
        match change.errors.into_iter().find(|e| e.id == cfg.id()) {
            Some(e) => {
                self.settings.clear_play_all_limit(cfg.id());
                self.ui.toast(e.to_string());
                false
            }
            None => {
                let saved = change.save_error.is_none();
                self.ui.toast(match change.save_error {
                    Some(e) => tr!("source-added-unsaved", name = cfg.name(), error = e),
                    None => tr!("source-added", name = cfg.name()),
                });
                self.open_source(cfg.id().to_string());
                saved
            }
        }
    }

    pub(super) fn update_source(
        &mut self,
        cfg: fp_sources::SourceConfig,
        play_all_limit: Option<usize>,
    ) {
        let id = cfg.id().to_string();
        // The form only opens for unlocked sources, but a PIN could have
        // been set since.
        if self.source_locked(&id) {
            self.ask_pin(&id);
            return;
        }
        self.settings.set_play_all_limit(&id, play_all_limit);
        // The server was asked about `/` when the address became this one.
        let asked = match (self.source_config(&id), &cfg) {
            (Some(fp_sources::SourceConfig::Nfs(old)), fp_sources::SourceConfig::Nfs(new)) => {
                old.host == new.host && old.port == new.port && old.export == new.export
            }
            _ => false,
        };
        if asked || !self.check_nfs_root(&cfg, true) {
            self.save_source(cfg);
        }
    }

    /// Saves the edited `cfg` and opens it afresh; true when it was saved.
    fn save_source(&mut self, cfg: fp_sources::SourceConfig) -> bool {
        let id = cfg.id().to_string();
        let moved = match (self.source_config(&id), &cfg) {
            (
                Some(fp_sources::SourceConfig::Library(old)),
                fp_sources::SourceConfig::Library(new),
            ) => old.root() != new.root(),
            _ => false,
        };
        let scanning = self.stop_share_scan(&id);
        let before = self
            .source_config(&id)
            .filter(|c| c.share_library() == Some(true))
            .map(fp_sources::SourceConfig::address);
        let list = self
            .services
            .source_configs
            .iter()
            .map(|c| if c.id() == id { cfg.clone() } else { c.clone() })
            .collect();
        let change = self.services.set_sources(list);
        if moved {
            // Its next scan takes back the videos still in the new folder.
            let lib = &self.services.library;
            if let Err(e) = lib
                .forget_unwatched(&id)
                .and_then(|_| lib.detach_source(&id))
            {
                log::warn!("letting go of the videos of {id}: {e}");
            }
            self.scan_source(&id, false, false);
        }
        match cfg.share_library() {
            Some(true) if scanning || before.as_ref().is_none_or(|a| *a != cfg.address()) => {
                self.scan_source(&id, false, false);
            }
            // Nothing its folders show goes with the switch.
            Some(false) if before.is_some() => {
                if let Err(e) = self.services.library.forget_waiting(&id) {
                    log::warn!("letting go of the waiting videos of {id}: {e}");
                }
                self.ui.invalidate();
            }
            _ => {}
        }
        let saved = match change.errors.into_iter().find(|e| e.id == id) {
            Some(e) => {
                self.ui.toast(e.to_string());
                false
            }
            None => {
                let saved = change.save_error.is_none();
                self.ui.toast(match change.save_error {
                    Some(e) => tr!("source-changed-unsaved", name = cfg.name(), error = e),
                    None => tr!("source-saved", name = cfg.name()),
                });
                saved
            }
        };
        // Its browser and saved listing were made with the old details.
        self.close_source_view(&id);
        let _ = std::fs::remove_file(fp_sources::FeedLibrary::cache_path(&id));
        self.ui.home.rows = None;
        self.ui.delete_file.checks.clear();
        saved
    }

    pub(super) fn remove_source(&mut self, id: &str) {
        if self.source_locked(id) {
            self.ask_pin(id);
            return;
        }
        self.settings.source_pins.remove(id);
        self.settings.clear_play_all_limit(id);
        self.settings.set_queue_all(id, true);
        if self.settings.home_server.as_deref() == Some(id) {
            self.settings.home_server = None;
        }
        self.ui.sources.unlocked.remove(id);
        self.stop_share_scan(id);
        self.close_source_view(id);
        let _ = std::fs::remove_file(fp_sources::FeedLibrary::cache_path(id));
        // Its downloads are found while their videos still say whose they
        // are.
        let folders = self.services.downloads.release_source(id);
        // Its videos go with it, watched or not.
        match self.services.library.forget_source(id) {
            Ok(n) if n > 0 => log::info!("forgot the {n} videos of {id}"),
            Ok(_) => {}
            Err(e) => log::warn!("forgetting the videos of {id}: {e}"),
        }
        if !folders.is_empty() {
            self.jobs.spawn("remove-downloads", move || {
                crate::services::downloads::delete_folders(&folders);
                Job::Done
            });
        }
        self.ui.invalidate();
        self.ui.delete_file.checks.clear();
        let list = self
            .services
            .source_configs
            .iter()
            .filter(|c| c.id() != id)
            .cloned()
            .collect();
        if let Some(e) = self.services.set_sources(list).save_error {
            self.ui.toast(tr!("source-removed-unsaved", error = e));
        }
    }

    /// Leaves source `id`'s browser if it is open, and drops its rows on Home
    /// and what is kept of it.
    pub(super) fn close_source_view(&mut self, id: &str) {
        self.ui.home.server.take_if(|h| h.source == id);
        if self
            .ui
            .sources
            .open
            .as_ref()
            .is_some_and(|s| s.source == id)
        {
            self.ui.sources.open = None;
        }
        self.ui.sources.left.remove(id);
    }

    pub(super) fn discover_dlna(&mut self) {
        self.ui.sources.dlna_searching = true;
        self.jobs.spawn("dlna", || {
            Job::Dlna(
                fp_sources::discover(Duration::from_secs(3)).map_err(|e| crate::errors::source(&e)),
            )
        });
    }
}
