//! Media servers' pages (Jellyfin, Emby and Plex), and the marks given back
//! to them.

use super::{App, Job};
use crate::playback::OpenRequest;
use crate::services::catalog::{self, History, Load};
use crate::ui::{self, CatalogAction, Screen, SourcePage, SourceView};
use std::time::Duration;

impl App {
    pub(super) fn catalog_action(&mut self, a: CatalogAction) {
        match a {
            CatalogAction::Load { source, seq, load } => {
                self.catalog_job(source, seq, load, Duration::ZERO);
            }
            CatalogAction::PlayAll {
                source,
                query,
                from,
            } => self.catalog_play_all(source, query, from),
            CatalogAction::Mark {
                source,
                id,
                mark,
                on,
            } => self.mark_catalog(&source, id, mark, on),
            CatalogAction::SetVersion {
                source,
                location,
                version,
            } => {
                if let Some(mb) = self
                    .services
                    .opener
                    .source(&source)
                    .as_deref()
                    .and_then(|s| s.as_catalog())
                {
                    mb.set_version(&location, version.as_deref());
                }
            }
        }
    }

    /// Asks a media server for a catalog page, after `delay`.
    pub(super) fn catalog_job(&mut self, source: String, seq: u64, load: Load, delay: Duration) {
        let Some(src) = self.services.opener.source(&source) else {
            return;
        };
        let request_seq = self.ui.sources.next_seq();
        let Some(seq) = self
            .ui
            .catalog_views(&source)
            .find_map(|j| j.begin_request(seq, request_seq, &load))
        else {
            return;
        };
        let library = self.services.library.clone();
        let kept = self.settings.watch_history;
        self.jobs.spawn("catalog", move || {
            std::thread::sleep(delay);
            let result = match src.as_catalog() {
                Some(mb) => {
                    let history = History::of(&library, &source, mb, kept);
                    catalog::run(mb, history.as_ref(), &load)
                        .map_err(|e| catalog::failure(&load, &e))
                }
                None => Err(tr!("source-not-available").to_string()),
            };
            Job::Catalog {
                source,
                seq,
                result: Box::new(result),
            }
        });
    }

    /// Brings a catalog page, and the server's rows on Home, up to date after
    /// watching (marks, resume points and "next up" changed on the server).
    pub(super) fn refresh_source(&mut self) {
        // After the server has heard that playback stopped.
        const HEARD: Duration = Duration::from_millis(800);
        if self.ui.screen == Screen::Home
            && let Some(h) = &self.ui.home.server
            && let Some(p) = h.view.pages.first()
        {
            let (source, seq) = (h.source.clone(), p.seq);
            let load = Load::Front { retry: false };
            self.catalog_job(source, seq, load, HEARD);
        }
        let Some(SourceView {
            source,
            page: SourcePage::Catalog(j),
            ..
        }) = self.ui.sources.open.as_mut()
        else {
            return;
        };
        let source = source.clone();
        if let Some((seq, load)) = j.watched() {
            self.catalog_job(source, seq, load, HEARD);
        }
    }

    /// A server grid's Play all: the videos among the first of `query`,
    /// fetched, then played through.
    pub(super) fn catalog_play_all(
        &mut self,
        source: String,
        query: fp_sources::CatalogQuery,
        from: usize,
    ) {
        let Some(src) = self.services.opener.source(&source) else {
            self.ui.toast(tr!("source-not-available"));
            return;
        };
        let library = self.services.library.clone();
        let kept = self.settings.watch_history;
        self.jobs.spawn("catalog-play-all", move || {
            let result = match src.as_catalog() {
                Some(catalog) => catalog
                    .items(&query)
                    .map(|mut page| {
                        if let Some(history) = History::of(&library, &source, catalog, kept) {
                            page.items.iter_mut().for_each(|i| history.mark(i));
                        }
                        let reqs: Vec<_> = page
                            .items
                            .iter()
                            .filter(|i| i.kind.playable())
                            .map(|i| OpenRequest::of_item(&source, i, false))
                            .collect();
                        let from = from.min(reqs.len().saturating_sub(1));
                        (reqs, from)
                    })
                    .map_err(|e| crate::errors::source(&e)),
                None => Err(tr!("source-not-available").to_string()),
            };
            Job::PlayAll(result)
        });
    }

    /// Marks a catalog item as a favorite, or as watched, on the
    /// server.
    pub(super) fn mark_catalog(
        &mut self,
        source: &str,
        id: String,
        mark: ui::catalog::Mark,
        on: bool,
    ) {
        let Some(src) = self.services.opener.source(source) else {
            return;
        };
        let library = self.services.library.clone();
        let source = source.to_string();
        self.jobs.spawn("catalog-mark", move || {
            let Some(mb) = src.as_catalog() else {
                return Job::Toast(tr!("source-not-available").into());
            };
            if !mb.capabilities().history && mark == ui::catalog::Mark::Played {
                return match catalog::set_watched(&library, &source, mb, &id, on) {
                    Ok(()) => Job::Watched,
                    Err(e) => Job::Toast(e),
                };
            }
            let r = match mark {
                ui::catalog::Mark::Favorite => mb.set_favorite(&id, on),
                ui::catalog::Mark::Played => mb.set_played(&id, on),
            };
            match r {
                Ok(()) => Job::Done,
                Err(e) => Job::Toast(tr!("server-refused", error = crate::errors::source(&e))),
            }
        });
    }
}
