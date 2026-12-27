//! Play all of a folder and those below it: the walk that finds its videos,
//! and playing what it found.

use super::{App, Job, MAIN};
use crate::playback::OpenRequest;
use crate::services::folder_playback::{self, Incomplete, ScanOptions};
use crate::ui::folders::PlayAllStatus;
use crate::ui::{Browse, QueueAction, Screen};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// What a walk found, and what it missed.
pub(super) type Found = Result<(Vec<OpenRequest>, Incomplete), String>;

pub(super) struct FolderPlayAll {
    source: String,
    location: Option<String>,
    /// The video opened from the folder, already playing, that what's found
    /// becomes Up next around; without it, what's found plays from the top.
    from: Option<String>,
    state: State,
    /// Locations of videos deleted since it started, left out of what it
    /// found.
    deleted: Vec<String>,
}

enum State {
    Scanning(Arc<AtomicBool>),
    /// Done, past a subfolder that couldn't be read.
    Partial {
        requests: Vec<OpenRequest>,
        /// The video limit, when the walk also reached it.
        limit: Option<usize>,
    },
}

impl FolderPlayAll {
    /// It plays the folder listed in `b`.
    pub(super) fn is_of(&self, b: &Browse) -> bool {
        b.source == self.source && b.location == self.location
    }

    /// `cancel` is the flag of its walk.
    fn is_walk(&self, cancel: &Arc<AtomicBool>) -> bool {
        matches!(&self.state, State::Scanning(active) if Arc::ptr_eq(active, cancel))
    }

    /// What its folder shows of it; none once cancelled.
    pub(super) fn status(&self) -> Option<PlayAllStatus> {
        match &self.state {
            State::Scanning(cancel) if !cancel.load(Ordering::Relaxed) => {
                Some(PlayAllStatus::Scanning)
            }
            State::Scanning(_) => None,
            State::Partial { requests, .. } => Some(PlayAllStatus::Partial {
                count: requests.len(),
            }),
        }
    }

    /// Leaves out the videos at `locations`, deleted since it started.
    pub(super) fn forget(&mut self, locations: &[String]) {
        if let State::Partial { requests, .. } = &mut self.state {
            requests.retain(|r| !locations.contains(&r.location));
        }
        self.deleted.extend_from_slice(locations);
    }
}

impl App {
    /// Walks the folder tree without blocking the browser. With `from`, that
    /// video plays straight away and Up next fills in around it once the
    /// walk is done.
    pub(super) fn folder_play_all(
        &mut self,
        source: String,
        location: Option<String>,
        sort: fp_sources::EntrySort,
        filter: String,
        from: Option<OpenRequest>,
    ) {
        if self.source_locked(&source) {
            self.ask_pin(&source);
            return;
        }
        let Some(src) = self.services.opener.source(&source) else {
            self.ui.toast(tr!("source-not-available"));
            return;
        };
        let from = from.map(|req| {
            let location = req.location.clone();
            self.apply(QueueAction::Play(req));
            location
        });
        if self
            .folder_play_all
            .as_ref()
            .is_some_and(|scan| matches!(scan.state, State::Scanning(_)))
        {
            // The video plays; Up next stays it alone rather than wait.
            if from.is_none() {
                self.ui.toast(tr!("folders-play-all-waiting"));
            }
            return;
        }
        let Some(b) = self.ui.sources.folder_mut().filter(|b| {
            b.source == source && b.location == location && !b.loading && b.error.is_none()
        }) else {
            return;
        };
        let entries = b.entries.clone();
        let max_videos = self.settings.play_all_limit(&source);
        let cancel = Arc::new(AtomicBool::new(false));
        let scan = FolderPlayAll {
            source: source.clone(),
            location: location.clone(),
            from,
            state: State::Scanning(cancel.clone()),
            deleted: Vec::new(),
        };
        let updates = self.jobs.sender();
        let job = self.jobs.try_spawn("folder-play-all", move || {
            let result = folder_playback::collect(
                src.as_ref(),
                location.as_deref(),
                entries,
                ScanOptions {
                    sort,
                    filter: &filter,
                    max_videos,
                },
                || cancel.load(Ordering::Relaxed),
                || {
                    let _ = updates.send(Job::FolderPlayAllLarge(cancel.clone()));
                },
            )
            .map_err(|e| crate::errors::source(&e))
            .map(|scan| {
                let requests: Vec<_> = scan
                    .videos
                    .into_iter()
                    .map(|entry| OpenRequest {
                        location: entry.location.clone(),
                        source_id: Some(source.clone()),
                        entry: Some(entry),
                        ..Default::default()
                    })
                    .collect();
                (requests, scan.incomplete)
            });
            Job::FolderPlayAll { cancel, result }
        });
        match job {
            Ok(()) => self.folder_play_all = Some(scan),
            Err(e) => {
                log::error!("cannot start folder scan: {e}");
                self.ui.toast(tr!("error-io", error = e.to_string()));
            }
        }
        self.panels[MAIN].request_repaint();
    }

    pub(super) fn cancel_folder_play_all(&mut self) {
        let Some(scan) = self.folder_play_all.as_ref() else {
            return;
        };
        if let State::Scanning(cancel) = &scan.state {
            // Keep the slot occupied until an in-flight listing returns so
            // repeated cancels and retries cannot pile up network requests.
            if cancel.swap(true, Ordering::Relaxed) {
                return;
            }
        } else {
            self.folder_play_all = None;
        }
        self.panels[MAIN].request_repaint();
    }

    /// Leaving the list or locking its source also abandons the request,
    /// unless it's for a video already playing, which leaves the list.
    pub(super) fn check_folder_play_all(&mut self) {
        if let Some(scan) = &self.folder_play_all
            && scan.status().is_some()
            && ((scan.from.is_none()
                && ((self.playback.is_some() && (!self.show_browser || !self.ui_visible))
                    || self.ui.screen != Screen::Sources
                    || self.ui.playlists.picking.is_some()
                    // A refresh lists the folder anew; what was found was before.
                    || !self.ui.sources.folder_mut().is_some_and(|b| scan.is_of(b) && !b.loading)))
                || self.source_locked(&scan.source))
        {
            self.cancel_folder_play_all();
        }
    }

    pub(super) fn folder_play_all_large(&mut self, cancel: &Arc<AtomicBool>) {
        if !cancel.load(Ordering::Relaxed)
            && self
                .folder_play_all
                .as_ref()
                .is_some_and(|scan| scan.is_walk(cancel))
        {
            self.ui.toast(tr!(
                "folders-play-all-unlimited-toast",
                count = crate::settings::DEFAULT_PLAY_ALL_LIMIT
            ));
            self.panels[MAIN].request_repaint();
        }
    }

    pub(super) fn folder_play_all_done(&mut self, cancel: &Arc<AtomicBool>, result: Found) {
        let Some(scan) = self.folder_play_all.as_mut() else {
            return;
        };
        if !scan.is_walk(cancel) {
            return;
        }
        self.panels[MAIN].request_repaint();
        let result = result.map(|(mut requests, incomplete)| {
            requests.retain(|r| !scan.deleted.contains(&r.location));
            (requests, incomplete)
        });
        if let Some(from) = scan.from.take() {
            self.folder_play_all = None;
            if !cancel.load(Ordering::Relaxed) {
                match result {
                    Ok((reqs, incomplete)) => {
                        self.queue_found_around(reqs, &from, incomplete.limit_reached);
                    }
                    Err(e) => self.ui.toast(e),
                }
            }
            return;
        }
        // Past a subfolder that couldn't be read, it asks before playing.
        let result = match result {
            Ok((requests, incomplete))
                if incomplete.unavailable && !cancel.load(Ordering::Relaxed) =>
            {
                scan.state = State::Partial {
                    requests,
                    limit: incomplete.limit_reached,
                };
                return;
            }
            other => other,
        };
        self.folder_play_all = None;
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        match result {
            Ok((reqs, incomplete)) if !reqs.is_empty() => {
                self.play_found(reqs, incomplete.limit_reached);
            }
            Ok(_) => self.ui.toast(tr!("toast-nothing-to-play")),
            Err(e) => self.ui.toast(e),
        }
    }

    /// Makes what a walk found Up next around `from`.
    fn queue_found_around(&mut self, requests: Vec<OpenRequest>, from: &str, limit: Option<usize>) {
        let open = self.playback.is_some() || self.ui.opening.title.is_some();
        if let Some(pos) = found_around(open, &self.queue.items, &requests, from) {
            self.queue.set(requests, pos);
            if let Some(limit) = limit {
                self.ui
                    .toast(tr!("folders-play-all-limited-toast", limit = limit));
            }
        }
    }

    /// Plays what a walk found, saying when its video limit cut it short.
    fn play_found(&mut self, requests: Vec<OpenRequest>, limit: Option<usize>) {
        self.apply(QueueAction::PlayAll(requests, 0));
        if let Some(limit) = limit {
            self.ui
                .toast(tr!("folders-play-all-limited-toast", limit = limit));
        }
    }

    pub(super) fn play_found_folder_videos(&mut self) {
        self.check_folder_play_all();
        if let Some(FolderPlayAll {
            state: State::Partial { requests, limit },
            ..
        }) = self.folder_play_all.as_mut()
        {
            let (requests, limit) = (std::mem::take(requests), *limit);
            self.cancel_folder_play_all();
            self.play_found(requests, limit);
        }
    }
}

/// Where `from` is in what a walk found, when that should become Up next:
/// `from` still playing and alone in Up next, so a change made meanwhile
/// stands.
fn found_around(
    open: bool,
    up_next: &[OpenRequest],
    found: &[OpenRequest],
    from: &str,
) -> Option<usize> {
    let alone = matches!(up_next, [only] if only.location == from);
    if !open || !alone {
        return None;
    }
    found.iter().position(|r| r.location == from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(location: &str) -> OpenRequest {
        OpenRequest {
            location: location.into(),
            ..Default::default()
        }
    }

    #[test]
    fn what_a_walk_found_goes_round_the_video_only_while_it_plays_alone() {
        let found = [req("a"), req("b"), req("sub/c")];
        let alone = [req("b")];
        // Playing, or still opening: the walk often ends first.
        assert_eq!(found_around(true, &alone, &found, "b"), Some(1));
        // Closed, another video opened, or Up next changed, meanwhile.
        assert_eq!(found_around(false, &alone, &found, "b"), None);
        assert_eq!(found_around(true, &[req("a")], &found, "b"), None);
        let added = [req("b"), req("elsewhere")];
        assert_eq!(found_around(true, &added, &found, "b"), None);
        // Deleted while the walk ran.
        assert_eq!(found_around(true, &alone, &found[..1], "b"), None);
    }
}
