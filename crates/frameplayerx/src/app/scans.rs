//! Scanning the libraries, on folders and on shares.

use super::folders::new_key;
use super::{App, Job};
use crate::services::folder_playback::{ScanError, scan_share};
use crate::ui;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

impl App {
    /// Scans library `source` now, saying how it went; `force` makes its
    /// thumbnails again.
    pub(super) fn rescan(&mut self, source: &str, force: bool) {
        let Some(cfg) = self.source_config(source).filter(|c| c.is_library()) else {
            return;
        };
        if let fp_sources::SourceConfig::Library(l) = cfg
            && !crate::services::libraries::present(l)
        {
            let card = l.card.as_ref().map_or("", |c| c.label.as_str());
            self.ui
                .toast(tr!("scan-insert-card", card = card, name = l.name.as_str()));
            return;
        }
        if self.ui.sources.scans.contains_key(source) {
            self.ui.toast(tr!("scan-busy", name = cfg.name()));
            return;
        }
        self.scan_source(source, force, true);
    }

    /// Scans the libraries `which` picks whose folder can be reached now,
    /// each on its own (so a card that is out never marks videos missing),
    /// unless it is being scanned already. `force` makes thumbnails again;
    /// `told` says how it went.
    pub(super) fn scan_libraries(
        &mut self,
        which: impl Fn(&fp_sources::LibraryConfig) -> bool,
        force: bool,
        told: bool,
    ) {
        let targets: Vec<_> = self
            .services
            .source_configs
            .iter()
            .filter_map(|c| match c {
                fp_sources::SourceConfig::Library(l) => Some(l),
                _ => None,
            })
            .filter(|l| which(l) && !self.ui.sources.scans.contains_key(&l.id))
            .filter_map(|l| crate::services::libraries::scan_target(l).map(|t| (l.id.clone(), t)))
            .collect();
        for (source, (root, location_root)) in targets {
            let lib = self.services.library.clone();
            let tx = self.jobs.sender();
            self.ui
                .sources
                .scans
                .insert(source.clone(), tr!("scan-starting").into());
            self.jobs.spawn("scan", move || {
                let opts = fp_library::ScanOptions {
                    force,
                    location_root,
                    ..Default::default()
                };
                let mut last = Instant::now();
                let result = lib
                    .scan_folder(&root, &source, &opts, |p| {
                        if last.elapsed() > Duration::from_millis(300) {
                            last = Instant::now();
                            let _ = tx.send(Job::ScanStatus {
                                source: source.clone(),
                                status: tr!("scan-progress", count = p.videos_found),
                            });
                        }
                    })
                    .map_err(|e| {
                        log::warn!("scanning {source}: {e}");
                        crate::errors::library(&e)
                    });
                Job::ScanDone {
                    source,
                    result,
                    told,
                }
            });
        }
    }

    /// Scans source `source` if it is a library, unless it is being scanned
    /// already; `force` and `told` as for [`Self::scan_libraries`].
    pub(super) fn scan_source(&mut self, source: &str, force: bool, told: bool) {
        match self.source_config(source) {
            Some(fp_sources::SourceConfig::Library(_)) => {
                self.scan_libraries(|l| l.id == source, force, told);
            }
            Some(c) if c.is_library() => self.scan_share(source, force, told),
            _ => {}
        }
    }

    /// Scans a share that is a library. Only when the viewer opens it or asks
    /// for it: listing it wakes a server that sleeps, and tries a sign-in it
    /// refused once more.
    fn scan_share(&mut self, source: &str, force: bool, told: bool) {
        if self.ui.sources.scans.contains_key(source) {
            return;
        }
        let Some(src) = self.services.opener.source(source) else {
            return;
        };
        if let Some(l) = self.ui.sources.library_page(source) {
            l.error = None;
            l.new_key = None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.share_scans.insert(source.to_string(), stop.clone());
        self.ui
            .sources
            .scans
            .insert(source.to_string(), tr!("scan-starting").into());
        let source = source.to_string();
        let lib = self.services.library.clone();
        let tx = self.jobs.sender();
        self.jobs.spawn("scan-share", move || {
            let stopped = || stop.load(Ordering::Acquire);
            let mut last = Instant::now();
            let found = |count: usize| {
                if last.elapsed() > Duration::from_secs(1) && !stopped() {
                    last = Instant::now();
                    let _ = tx.send(Job::ScanStatus {
                        source: source.clone(),
                        status: tr!("scan-progress", count = count),
                    });
                }
            };
            let result = scan_share(src.as_ref(), &lib, force, stopped, found);
            Job::ShareScanned {
                result: result.map_err(|e| match e {
                    ScanError::Source(e) => {
                        log::warn!("scanning {source}: {e}");
                        (crate::errors::source(&e), new_key(&e))
                    }
                    ScanError::Library(e) => {
                        log::warn!("scanning {source}: {e}");
                        (crate::errors::library(&e), None)
                    }
                }),
                source,
                stop,
                told,
            }
        });
    }

    /// Gives up on the scan of share `source`; whether there was one.
    pub(super) fn stop_share_scan(&mut self, source: &str) -> bool {
        let Some(stop) = self.share_scans.remove(source) else {
            return false;
        };
        stop.store(true, Ordering::Release);
        self.ui.sources.scans.remove(source);
        true
    }

    pub(super) fn share_scanned(
        &mut self,
        source: &str,
        stop: &AtomicBool,
        result: Result<fp_library::ScanReport, (String, Option<ui::ServerKey>)>,
        told: bool,
    ) {
        if stop.load(Ordering::Acquire) {
            // It may have written more since it was told to stop.
            let lib = &self.services.library;
            let forgotten = match self.source_config(source) {
                None => lib.forget_source(source),
                Some(c) if !c.is_library() => lib.forget_waiting(source),
                Some(_) => Ok(0),
            };
            if let Err(e) = forgotten {
                log::warn!("letting go of the videos of {source}: {e}");
            }
            return;
        }
        self.share_scans.remove(source);
        // The page says what went wrong for as long as it is open.
        let mut told = told;
        let result = result.map_err(|(error, new_key)| {
            if let Some(l) = self.ui.sources.library_page(source) {
                l.error = Some(error.clone());
                l.new_key = new_key;
                told = false;
            }
            error
        });
        self.scanned(source, result, told);
    }

    pub(super) fn scanned(
        &mut self,
        source: &str,
        result: Result<fp_library::ScanReport, String>,
        told: bool,
    ) {
        self.ui.sources.scans.remove(source);
        if self.source_config(source).is_none() {
            // Removed while it was scanned.
            let _ = self.services.library.forget_source(source);
            return;
        }
        let name = self.source_name(source);
        match result {
            Ok(r) => {
                log::info!(
                    "scanned {name}: {} new, {} missing, {} unreadable",
                    r.added,
                    r.missing,
                    r.errors.len()
                );
                let msg = tr!(
                    "scan-done",
                    name = name.as_str(),
                    added = r.added,
                    missing = r.missing
                );
                if told {
                    self.ui.toast(msg);
                }
            }
            Err(e) => {
                if told {
                    self.ui
                        .toast(tr!("scan-failed", name = name.as_str(), error = e.as_str()));
                }
            }
        }
        self.ui.invalidate();
        self.services.wake_worker();
    }
}
