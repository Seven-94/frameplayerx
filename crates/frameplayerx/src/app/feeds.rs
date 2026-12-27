//! Scene feeds (HereSphere and DeoVR servers): their listings and scenes'
//! details, and the favourites and stars given back to them.

use super::{App, Job};
use crate::jobs::Jobs;
use crate::ui::{FeedAction, SourcePage, SourceView};
use fp_sources::FeedLibrary;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// What is being asked of feeds, and told to them.
#[derive(Default)]
pub(super) struct Feeds {
    /// Scenes waiting for their details, and how many are being fetched.
    waiting: VecDeque<Waiting>,
    fetching: usize,
    ratings: Arc<Ratings>,
}

struct Waiting {
    source: String,
    url: String,
    /// It is in Up next: wanted whatever page is open, where a card's
    /// details are only while its feed is.
    queued: bool,
}

impl Feeds {
    /// Fetches no more details of the feed that was open.
    pub(super) fn forget_waiting(&mut self) {
        self.waiting.retain(|w| w.queued);
    }
}

/// Stars on their way to a feed's server. Several presses in a row are
/// several jobs, any of which could get there last: they go one at a time,
/// each with the stars the scene was given most recently.
#[derive(Default)]
struct Ratings {
    waiting: Mutex<HashMap<String, u8>>,
    sending: Mutex<()>,
}

impl Ratings {
    fn waiting(&self) -> MutexGuard<'_, HashMap<String, u8>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hands `send` the scene's stars, unless an earlier call took them.
    fn send<E>(&self, url: &str, send: impl FnOnce(u8) -> Result<(), E>) -> Result<(), E> {
        let _one_at_a_time = self.sending.lock().unwrap_or_else(PoisonError::into_inner);
        let rating = self.waiting().remove(url);
        rating.map_or(Ok(()), send)
    }
}

impl App {
    pub(super) fn feed_action(&mut self, a: FeedAction) {
        match a {
            FeedAction::Load { source } => self.load_feed(source),
            FeedAction::Fill {
                source,
                urls,
                front,
            } => self.queue_feed_scenes(&source, urls, front),
            FeedAction::LoadScene { source, url } => self.load_feed_scene(source, url),
            FeedAction::SetFavorite { source, url, on } => {
                self.mark_feed_favorite(&source, url, on);
            }
            FeedAction::SetRating {
                source,
                url,
                rating,
            } => {
                if let Ok(Some(r)) = self.services.library.get_by_location(&url) {
                    self.save_rating(r.id, rating);
                }
                self.rate_feed(&source, url, rating);
            }
            FeedAction::SetVersion {
                source,
                url,
                version,
            } => {
                if let Some(feed) = self
                    .services
                    .opener
                    .source(&source)
                    .as_deref()
                    .and_then(|s| s.as_scene_feed())
                {
                    feed.set_version(&url, version.as_deref());
                }
            }
        }
    }

    /// Lists a feed's scenes: the last listing at once, then the server's,
    /// then (HereSphere) its scan.
    pub(super) fn load_feed(&mut self, source: String) {
        let Some(src) = self.services.opener.source(&source) else {
            return;
        };
        self.thumbs.clips.forget();
        let tx = self.jobs.sender();
        // Before the job, which can outlive a switch to another profile.
        let path = FeedLibrary::cache_path(&source);
        self.jobs.spawn("feed", move || {
            let listed = |result: Result<FeedLibrary, String>, cached| Job::FeedLibrary {
                source: source.clone(),
                result,
                cached,
            };
            // A DeoVR feed's root can take seconds.
            let saved = FeedLibrary::load(&path);
            if let Some(lib) = &saved {
                let _ = tx.send(listed(Ok(lib.clone()), true));
            }
            let Some(feed) = src.as_scene_feed() else {
                return listed(Err(tr!("source-not-scene-feed").into()), false);
            };
            let mut lib = match feed.library() {
                Ok(lib) => lib,
                Err(e) => return listed(Err(crate::errors::source(&e)), false),
            };
            let _ = tx.send(listed(Ok(lib.clone()), false));
            let scenes = feed.scan();
            if let Some(s) = &scenes {
                lib.merge_scan(s.clone());
            }
            if let Some(saved) = &saved {
                lib.keep_details(saved);
            }
            if let Err(e) = lib.save(&path) {
                log::warn!("saving the listing of {source}: {e}");
            }
            Job::FeedScan {
                source: source.clone(),
                scenes,
            }
        });
    }

    /// Queues feed scenes for their details: `front` (cards on screen)
    /// before those already waiting.
    pub(super) fn queue_feed_scenes(&mut self, source: &str, urls: Vec<String>, front: bool) {
        let items = urls.into_iter().map(|url| Waiting {
            source: source.to_string(),
            url,
            queued: false,
        });
        if front {
            for item in items.rev() {
                self.feeds.waiting.push_front(item);
            }
        } else {
            self.feeds.waiting.extend(items);
        }
        self.pump_feed();
    }

    /// Fetches the details of scenes in Up next, before what is waiting.
    pub(super) fn fetch_queued_scenes(&mut self, scenes: Vec<(String, String)>) {
        for (source, url) in scenes.into_iter().rev() {
            self.feeds.waiting.push_front(Waiting {
                source,
                url,
                queued: true,
            });
        }
        self.pump_feed();
    }

    /// Fetches waiting feed scenes' details, a few at a time.
    fn pump_feed(&mut self) {
        const WORKERS: usize = 6;
        let open = match self.ui.sources.open.as_ref() {
            Some(SourceView {
                source,
                page: SourcePage::Feed(_),
                ..
            }) => Some(source.clone()),
            _ => None,
        };
        while self.feeds.fetching < WORKERS {
            let Some(w) = self.feeds.waiting.pop_front() else {
                break;
            };
            if !w.queued && open.as_ref() != Some(&w.source) {
                continue;
            }
            let Waiting { source, url, .. } = w;
            let Some(src) = self.services.opener.source(&source) else {
                continue;
            };
            self.feeds.fetching += 1;
            self.jobs.spawn("feed-scene", move || {
                let result = scene_details(src.as_ref(), &url, false);
                Job::FeedScene {
                    source,
                    url,
                    full: false,
                    result: Box::new(result),
                }
            });
        }
    }

    /// Fetches everything about one scene, for its page.
    pub(super) fn load_feed_scene(&mut self, source: String, url: String) {
        let Some(src) = self.services.opener.source(&source) else {
            return;
        };
        self.jobs.spawn("feed-scene", move || {
            let result = scene_details(src.as_ref(), &url, true);
            Job::FeedScene {
                source,
                url,
                full: true,
                result: Box::new(result),
            }
        });
    }

    /// A scene's details, for its page (`full`) or its card.
    pub(super) fn feed_scene_loaded(
        &mut self,
        source: &str,
        url: &str,
        full: bool,
        result: Result<fp_sources::SceneInfo, String>,
    ) {
        if !full {
            self.feeds.fetching = self.feeds.fetching.saturating_sub(1);
        }
        self.scene_described(url, result.as_ref().ok());
        if let Some(f) = self.ui.sources.feed_page(source) {
            f.scene_loaded(url, result, full);
        }
        self.pump_feed();
        // A batch of details done: kept with the listing, so a search finds
        // their tags next time too.
        if self.feeds.fetching == 0
            && self.feeds.waiting.is_empty()
            && let Some(f) = self.ui.sources.feed_page(source).filter(|f| f.unsaved > 0)
        {
            f.unsaved = 0;
            save_listing(&self.jobs, source, f.library());
        }
    }

    /// Marks a HereSphere scene as a favourite on the server, or unmarks it.
    pub(super) fn mark_feed_favorite(&mut self, source: &str, url: String, on: bool) {
        let Some(src) = self.services.opener.source(source) else {
            return;
        };
        self.jobs.spawn("feed-favorite", move || {
            let Some(feed) = src.as_scene_feed() else {
                return Job::Toast(tr!("source-not-feed").into());
            };
            match feed.set_favorite(&url, on) {
                Ok(()) => Job::Done,
                Err(e) => Job::Toast(tr!("server-refused", error = crate::errors::source(&e))),
            }
        });
    }

    /// Gives a scene's stars to its server, when that is one that takes them.
    pub(super) fn rate_feed(&mut self, source: &str, url: String, rating: u8) {
        let Some(src) = self.services.opener.source(source).filter(|s| {
            s.as_scene_feed()
                .is_some_and(fp_sources::SceneFeed::takes_ratings)
        }) else {
            return;
        };
        let ratings = self.feeds.ratings.clone();
        ratings.waiting().insert(url.clone(), rating);
        self.jobs.spawn("feed-rating", move || {
            let Some(feed) = src.as_scene_feed() else {
                return Job::Done;
            };
            let given = ratings.send(&url, |rating| {
                if feed.scene(&url, false)?.write_rating {
                    feed.set_rating(&url, rating)
                } else {
                    Ok(())
                }
            });
            match given {
                Ok(()) => Job::Done,
                Err(e) => Job::Toast(tr!("server-refused", error = crate::errors::source(&e))),
            }
        });
    }
}

pub(super) fn save_listing(jobs: &Jobs<Job>, source: &str, lib: FeedLibrary) {
    // Before the job, which can outlive a switch to another profile.
    let path = FeedLibrary::cache_path(source);
    let source = source.to_string();
    jobs.spawn("feed-save", move || {
        if let Err(e) = lib.save(&path) {
            log::warn!("saving the listing of {source}: {e}");
        }
        Job::Done
    });
}

/// Takes the scenes known by `keys` out of a feed's saved listing.
pub(super) fn remove_from_saved(jobs: &Jobs<Job>, source: &str, keys: Vec<String>) {
    let path = FeedLibrary::cache_path(source);
    let source = source.to_string();
    jobs.spawn("feed-save", move || {
        if let Some(mut lib) = FeedLibrary::load(&path)
            && lib.remove(&keys)
            && let Err(e) = lib.save(&path)
        {
            log::warn!("saving the listing of {source}: {e}");
        }
        Job::Done
    });
}

/// A feed scene's details (`full`: with its media sources, for its page).
/// Blocking: call from a job thread.
fn scene_details(
    src: &dyn fp_sources::Source,
    url: &str,
    full: bool,
) -> Result<fp_sources::SceneInfo, String> {
    let feed = src.as_scene_feed().ok_or(tr!("source-not-scene-feed"))?;
    feed.scene(url, full).map_err(|e| crate::errors::source(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_gets_the_last_stars_given_and_only_once() {
        let ratings = Ratings::default();
        let mut sent = Vec::new();
        for n in [1, 2, 3] {
            ratings.waiting().insert("a".into(), n);
        }
        ratings.waiting().insert("b".into(), 5);
        // One job for each press.
        for url in ["a", "a", "b", "a"] {
            let send = |n| {
                sent.push((url, n));
                Ok::<_, ()>(())
            };
            ratings.send(url, send).unwrap();
        }
        assert_eq!(sent, [("a", 3), ("b", 5)]);
    }
}
