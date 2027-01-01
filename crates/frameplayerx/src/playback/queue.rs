//! Up next: the videos playing in turn, put there by Play all, a playlist
//! or by hand; a video opened on its own is alone in it, or followed by its
//! series' next episode. The next starts when one ends only with Autoplay
//! on.

use crate::playback::OpenRequest;
use fp_library::MediaRecord;
use fp_sources::SceneInfo;
use std::collections::HashSet;

#[derive(Default)]
pub struct Queue {
    pub items: Vec<OpenRequest>,
    /// The one playing (or last played).
    pub pos: usize,
    /// Counts changes.
    pub version: u64,
    /// It began with one video opened on its own: when that is an episode
    /// of a server's series, the series' next episode follows it, and so on.
    pub follows_series: bool,
    /// Each episode followed so far and the series' next episode put after
    /// it, by location.
    episodes: Vec<(String, String)>,
    /// Scenes, by URL, whose feed is being asked for their details, or was and
    /// has no picture of them: not to be asked again.
    asked: HashSet<String>,
}

impl Queue {
    /// The list Play all or a playlist starts, at `pos`.
    pub fn set(&mut self, items: Vec<OpenRequest>, pos: usize) {
        self.pos = pos.min(items.len().saturating_sub(1));
        self.follows_series = items.len() == 1;
        self.episodes.clear();
        self.asked.clear();
        self.items = items;
        self.version += 1;
    }

    /// Whether the series' next episode goes after the current one: it
    /// began on its own and nothing follows it yet.
    pub fn wants_next_episode(&self) -> bool {
        self.follows_series && self.pos + 1 == self.items.len()
    }

    /// Puts the series' next episode after the current one.
    pub fn add_next_episode(&mut self, req: OpenRequest) {
        if self.wants_next_episode() {
            let current = self.items[self.pos].location.clone();
            self.episodes.push((current, req.location.clone()));
            self.items.push(req);
            self.version += 1;
        }
    }

    /// The series' next episode, when it is the next in the list.
    pub fn next_episode(&self) -> Option<usize> {
        let next = self.pos + 1;
        let (current, after) = (self.items.get(self.pos)?, self.items.get(next)?);
        self.episodes
            .iter()
            .any(|(a, b)| *a == current.location && *b == after.location)
            .then_some(next)
    }

    pub fn clear(&mut self) {
        self.set(Vec::new(), 0);
    }

    /// Plays the one at `i` next: it becomes the current.
    pub fn jump(&mut self, i: usize) -> Option<&OpenRequest> {
        let req = self.items.get(i)?;
        self.pos = i;
        self.version += 1;
        Some(req)
    }

    /// Where the library's video `r` is in the list: at `row`, where its
    /// details were opened from, while it is still there, as one video can
    /// be in the list more than once.
    pub fn place_of(&self, r: &MediaRecord, row: Option<usize>) -> Option<usize> {
        let is = |i: &usize| {
            self.items.get(*i).is_some_and(|q| {
                q.disc_title == r.disc_title && fp_core::volume::stable(&q.location) == r.location
            })
        };
        row.filter(is).or_else(|| (0..self.items.len()).find(is))
    }

    /// The one `dir` steps from the current; past either end, round to
    /// the other when the list `loops`.
    pub fn neighbour(&self, dir: i32, loops: bool) -> Option<usize> {
        let n = self.items.len() as i32;
        let i = self.pos as i32 + dir;
        if (0..n).contains(&i) {
            Some(i as usize)
        } else {
            (loops && n > 1).then(|| i.rem_euclid(n) as usize)
        }
    }

    /// The one that starts when the current ends, with `autoplay` on: the
    /// next, or the first again after the last when it `loops` (the current
    /// itself when it is the only one).
    pub fn up_next(&self, autoplay: bool, loops: bool) -> Option<usize> {
        if !autoplay || self.items.is_empty() {
            return None;
        }
        let next = self.pos + 1;
        if next < self.items.len() {
            Some(next)
        } else {
            loops.then_some(0)
        }
    }

    /// Queues `req` right after the one playing (`next`) or at the end; a
    /// video opened alone (`playing`) joins the empty queue first.
    pub fn add(&mut self, req: OpenRequest, playing: &OpenRequest, next: bool) {
        if self.items.is_empty() {
            self.items.push(playing.clone());
            self.pos = 0;
        }
        let at = if next { self.pos + 1 } else { self.items.len() };
        self.items.insert(at, req);
        self.version += 1;
    }

    /// Takes out the one at `i`, unless it is the one playing.
    pub fn remove(&mut self, i: usize) {
        if i >= self.items.len() || i == self.pos {
            return;
        }
        self.items.remove(i);
        if i < self.pos {
            self.pos -= 1;
        }
        self.version += 1;
    }

    /// Moves the one at `from` to `to`; the one playing stays the current.
    pub fn move_item(&mut self, from: usize, to: usize) {
        if from >= self.items.len() || to >= self.items.len() || from == to {
            return;
        }
        let item = self.items.remove(from);
        self.items.insert(to, item);
        self.pos = if from == self.pos {
            to
        } else if from < self.pos && to >= self.pos {
            self.pos - 1
        } else if from > self.pos && to <= self.pos {
            self.pos + 1
        } else {
            self.pos
        };
        self.version += 1;
    }

    /// Keeps the current video first and shuffles every other entry, using
    /// the same seeded order as feeds. Playback and play-through stay as
    /// they are; another seed gives a new order.
    pub fn shuffle(&mut self, seed: u64) {
        if self.items.len() < 2 {
            return;
        }
        let current = self.items.remove(self.pos);
        self.items
            .sort_by_cached_key(|r| crate::playback::shuffle::key(seed, &r.location));
        self.items.insert(0, current);
        self.pos = 0;
        self.version += 1;
    }

    /// The video at `was` turned out to be `now`, its file renamed, moved or
    /// replaced: it is queued as that.
    pub fn follow(&mut self, was: &str, now: &OpenRequest) {
        for item in self.items.iter_mut().filter(|r| r.location == was) {
            *item = OpenRequest {
                start_at: item.start_at,
                disc_title: item.disc_title.take(),
                ..now.clone()
            };
            self.version += 1;
        }
        for (a, b) in &mut self.episodes {
            for location in [a, b] {
                if location == was {
                    *location = now.location.clone();
                }
            }
        }
    }

    /// Title `now` became the main one of the disc image at `image`, in place
    /// of `was`: what is queued stays the title it was.
    pub fn main_title_changed(&mut self, image: &str, was: &str, now: &str) {
        for item in self.items.iter_mut().filter(|r| r.location == image) {
            let title = match item.disc_title.as_deref() {
                None => Some(was.to_string()),
                Some(title) if title == now => None,
                Some(_) => continue,
            };
            *item = std::mem::take(item).for_disc_title(title);
            self.version += 1;
        }
    }

    /// Whether scene `url`'s feed is to be asked for its details: it isn't
    /// being asked already.
    pub fn ask(&mut self, url: &str) -> bool {
        self.asked.insert(url.to_string())
    }

    /// Takes scene `url`'s details, its picture among them, where it is
    /// queued: gives those places. `None`: its feed couldn't be asked.
    pub fn described(&mut self, url: &str, info: Option<&SceneInfo>) -> Vec<usize> {
        if info.is_none_or(|i| i.thumbnail_url.is_some()) {
            self.asked.remove(url);
        }
        let Some(info) = info else {
            return Vec::new();
        };
        let mut places = Vec::new();
        for (i, item) in self.items.iter_mut().enumerate() {
            if item.location == url
                && let Some(e) = &mut item.entry
            {
                info.apply_to(e);
                places.push(i);
            }
        }
        places
    }

    /// Keeps only the one playing.
    pub fn clear_rest(&mut self) {
        if let Some(current) = self.items.get(self.pos).cloned() {
            self.set(vec![current], 0);
        } else {
            self.clear();
        }
    }

    /// Removes every item matching `remove` (including the current one if its
    /// underlying file was deleted), adjusting `pos` to stay valid. When the
    /// current one went, gives the one to play in its place: the next one
    /// left, or the first again after the last when the list `loops`.
    pub fn remove_where(
        &mut self,
        remove: impl FnMut(&OpenRequest) -> bool,
        loops: bool,
    ) -> Option<usize> {
        let gone: Vec<bool> = self.items.iter().map(remove).collect();
        let next = if gone.get(self.pos) == Some(&true) {
            (self.pos + 1..gone.len())
                .find(|&i| !gone[i])
                .or_else(|| (0..self.pos).find(|&i| loops && !gone[i]))
        } else {
            None
        };
        let old_len = self.items.len();
        let old_pos = self.pos;
        let mut new_items = Vec::with_capacity(old_len);
        let mut new_pos = None;
        let mut kept_before = 0usize;
        for (i, item) in self.items.drain(..).enumerate() {
            if gone[i] {
                continue;
            }
            if i == old_pos {
                new_pos = Some(new_items.len());
            } else if i < old_pos {
                kept_before += 1;
            }
            new_items.push(item);
        }
        if new_items.len() != old_len {
            self.version += 1;
        }
        self.items = new_items;
        self.pos = match new_pos {
            Some(p) => p,
            None => kept_before.min(self.items.len().saturating_sub(1)),
        };
        next.map(|i| gone[..i].iter().filter(|&&g| !g).count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(name: &str) -> OpenRequest {
        OpenRequest {
            location: format!("/v/{name}.mp4"),
            source_id: None,
            entry: None,
            title: None,
            start_at: None,
            ..Default::default()
        }
    }

    fn names(q: &Queue) -> Vec<String> {
        q.items
            .iter()
            .map(|r| {
                r.location
                    .trim_start_matches("/v/")
                    .trim_end_matches(".mp4")
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn a_discs_titles_each_have_their_own_place() {
        let library = fp_library::Library::open_in_memory().unwrap();
        let upsert = fp_library::MediaUpsert::new("/v/disc.mp4", "local");
        let id = library.upsert(&upsert).unwrap().id;
        let disc = library.get(id).unwrap().unwrap();
        let id = library.upsert_disc_title(&disc, "00801").unwrap().id;
        let extra = library.get(id).unwrap().unwrap();
        let mut q = Queue::default();
        let queued = OpenRequest {
            disc_title: Some("00801".into()),
            ..req("disc")
        };
        q.set(vec![req("other"), queued, req("disc")], 0);
        let place = |q: &Queue, r: &MediaRecord| q.place_of(r, None);
        assert_eq!((place(&q, &extra), place(&q, &disc)), (Some(1), Some(2)));
        q.remove(2);
        assert_eq!(place(&q, &disc), None);
    }

    #[test]
    fn what_is_queued_of_a_disc_stays_the_title_it_was() {
        let title = |title: Option<&str>| OpenRequest {
            disc_title: title.map(str::to_owned),
            ..req("disc")
        };
        let mut q = Queue::default();
        let queued = [None, Some("00800"), Some("00801")].map(title);
        q.set(queued.into_iter().chain([req("other")]).collect(), 0);
        q.main_title_changed("/v/disc.mp4", "00001", "00800");
        let titles: Vec<_> = q.items.iter().map(|r| r.disc_title.as_deref()).collect();
        assert_eq!(titles, [Some("00001"), None, Some("00801"), None]);
    }

    #[test]
    fn a_queued_scene_gets_the_picture_its_feed_has() {
        let scene = |url: &str| {
            let scene = fp_sources::FeedScene {
                url: url.into(),
                title: "Listed".into(),
                ..Default::default()
            };
            OpenRequest::of_scene("vr", &scene, None)
        };
        let mut q = Queue::default();
        q.set(vec![scene("a"), scene("b"), scene("a")], 0);
        let version = q.version;
        assert!(q.ask("a") && !q.ask("a"));
        let info = SceneInfo {
            title: "Described".into(),
            thumbnail_url: Some("http://vr/a.jpg".into()),
            ..Default::default()
        };
        assert_eq!(q.described("a", Some(&info)), [0, 2]);
        let shown = |q: &Queue, i: usize| {
            let e = q.items[i].entry.clone().unwrap();
            (e.name, e.thumbnail_url)
        };
        let described = ("Described".to_string(), info.thumbnail_url.clone());
        assert_eq!((shown(&q, 0), shown(&q, 2)), (described.clone(), described));
        assert_eq!(shown(&q, 1), ("Listed".to_string(), None));
        assert_eq!(q.version, version, "the order is the same");

        // Its server didn't answer: it is asked again.
        assert!(q.ask("b"));
        assert!(q.described("b", None).is_empty() && q.ask("b"));
        // The server has no picture of it: it isn't.
        assert_eq!(q.described("b", Some(&SceneInfo::default())), [1]);
        assert!(!q.ask("b"));
    }

    #[test]
    fn a_video_opened_alone_is_followed_by_its_next_episode_and_that_by_its() {
        let mut q = Queue::default();
        q.set(vec![req("e1")], 0);
        assert!(q.wants_next_episode());
        q.add_next_episode(req("e2"));
        assert!(!q.wants_next_episode(), "one already follows");
        assert_eq!(q.next_episode(), Some(1));
        q.jump(1);
        q.add_next_episode(req("e3"));
        assert_eq!(names(&q), ["e1", "e2", "e3"]);
        assert_eq!(q.next_episode(), Some(2));
        q.jump(0);
        assert_eq!(q.next_episode(), Some(1), "e2 still follows e1");
    }

    #[test]
    fn a_video_queued_by_hand_is_not_the_next_episode() {
        let mut q = Queue::default();
        q.set(vec![req("e1")], 0);
        q.add_next_episode(req("e2"));
        q.add(req("film"), &req("e1"), true);
        assert_eq!(names(&q), ["e1", "film", "e2"]);
        assert_eq!(q.next_episode(), None);
    }

    #[test]
    fn play_all_is_not_followed_by_episodes() {
        let mut q = Queue::default();
        q.set(vec![req("a"), req("b")], 1);
        q.add_next_episode(req("c"));
        assert_eq!(names(&q), ["a", "b"]);
        q.pos = 0;
        assert_eq!(q.next_episode(), None);
    }

    #[test]
    fn the_next_starts_only_with_autoplay() {
        let mut q = Queue::default();
        q.set(vec![req("a"), req("b")], 0);
        assert!(q.up_next(false, false).is_none(), "stops at the end");
        assert!(
            q.up_next(false, true).is_none(),
            "looping doesn't make it play on"
        );
        assert_eq!(q.up_next(true, false), Some(1), "autoplay does");
        q.pos = 1;
        assert!(q.up_next(true, false).is_none(), "the last one");
        assert_eq!(q.up_next(true, true), Some(0), "looping: the first again");
        q.set(vec![req("a")], 0);
        assert_eq!(q.up_next(true, true), Some(0), "the only one, again");
        q.clear();
        assert!(q.up_next(true, true).is_none());
    }

    #[test]
    fn stepping_goes_round_when_the_list_loops() {
        let mut q = Queue::default();
        q.set(vec![req("a"), req("b"), req("c")], 0);
        assert_eq!(q.neighbour(1, false), Some(1));
        assert_eq!(q.neighbour(-1, false), None);
        assert_eq!(q.neighbour(-1, true), Some(2));
        q.pos = 2;
        assert_eq!(q.neighbour(1, false), None);
        assert_eq!(q.neighbour(1, true), Some(0));
        q.set(vec![req("a")], 0);
        assert_eq!(q.neighbour(1, true), None, "no other video to step to");
    }

    #[test]
    fn a_video_found_elsewhere_keeps_its_place() {
        let mut q = Queue::default();
        q.set(vec![req("e1")], 0);
        q.add_next_episode(req("e2"));
        let version = q.version;
        q.follow("/v/e1.mp4", &req("better"));
        assert_eq!((names(&q), q.pos), (vec!["better".into(), "e2".into()], 0));
        assert_eq!(q.next_episode(), Some(1));
        assert!(q.version > version);
    }

    #[test]
    fn queuing_by_hand() {
        let mut q = Queue::default();
        // The video open now joins first.
        q.add(req("b"), &req("a"), false);
        assert_eq!((names(&q), q.pos), (vec!["a".into(), "b".into()], 0));
        q.add(req("c"), &req("a"), true);
        assert_eq!(names(&q), ["a", "c", "b"]);
    }

    #[test]
    fn editing_keeps_the_one_playing() {
        let mut q = Queue::default();
        q.set(["a", "b", "c", "d"].map(req).to_vec(), 1);
        q.remove(1);
        assert_eq!(names(&q), ["a", "b", "c", "d"], "not the one playing");
        q.remove(0);
        assert_eq!(
            (names(&q), q.pos),
            (vec!["b".into(), "c".into(), "d".into()], 0)
        );
        q.move_item(2, 0);
        assert_eq!(
            (names(&q), q.pos),
            (vec!["d".into(), "b".into(), "c".into()], 1)
        );
        q.move_item(1, 2);
        assert_eq!(
            (names(&q), q.pos),
            (vec!["d".into(), "c".into(), "b".into()], 2)
        );
        q.move_item(0, 2);
        assert_eq!(
            (names(&q), q.pos),
            (vec!["c".into(), "b".into(), "d".into()], 1)
        );
        q.clear_rest();
        assert_eq!((names(&q), q.pos), (vec!["b".into()], 0));
    }

    #[test]
    fn shuffling_keeps_every_entry_with_the_current_one_first() {
        let items: Vec<_> = (0..12).map(|i| req(&i.to_string())).collect();
        for pos in [0, 6, 11] {
            let mut q = Queue::default();
            q.set(items.clone(), pos);
            let current = q.items[pos].location.clone();
            let mut before = names(&q);
            let version = q.version;

            q.shuffle(7);

            assert_eq!(q.pos, 0);
            assert_eq!(q.items[q.pos].location, current);
            assert_eq!(q.version, version + 1, "refresh the cached rows");
            let mut after = names(&q);
            before.sort();
            after.sort();
            assert_eq!(after, before, "each queued entry stays exactly once");
        }
    }

    #[test]
    fn a_shuffle_is_stable_for_its_seed_and_can_be_shuffled_again() {
        let items: Vec<_> = (0..20).map(|i| req(&i.to_string())).collect();
        let mut q = Queue::default();
        q.set(items.clone(), 8);
        let mut original_tail = names(&q);
        original_tail.remove(8);
        q.shuffle(7);
        let first = names(&q);
        assert_ne!(first[1..], original_tail, "the other entries change order");

        q.shuffle(7);
        assert_eq!(names(&q), first, "the same seed keeps the same order");

        // A location's shuffle key does not depend on the previous order.
        let mut reversed = items;
        reversed.reverse();
        q.set(reversed, 11);
        q.shuffle(7);
        assert_eq!(names(&q), first);

        q.shuffle(9);
        assert_eq!(q.items[q.pos].location, "/v/8.mp4");
        assert_ne!(names(&q), first, "a fresh seed gives a new order");
    }

    #[test]
    fn shuffling_preserves_distinct_requests_for_the_same_location() {
        use crate::playback::Quality;
        use fp_core::source::{Entry, EntryKind};

        let items: Vec<_> = ["before", "playing", "after"]
            .into_iter()
            .enumerate()
            .map(|(i, title)| OpenRequest {
                source_id: Some(format!("source-{i}")),
                entry: Some(Entry::new(title, "/v/same.mp4", EntryKind::Video)),
                title: Some(title.into()),
                start_at: Some(i as f64 * 10.0),
                quality: Quality::Transcode(format!("quality-{i}")),
                transcode: Some(format!("target-{i}")),
                ..req("same")
            })
            .collect();
        let mut q = Queue::default();
        q.set(items.clone(), 1);

        q.shuffle(7);

        assert_eq!(q.items.len(), items.len());
        assert_eq!(q.pos, 0);
        assert_eq!(q.items[q.pos].title.as_deref(), Some("playing"));
        for expected in &items {
            let actual = q
                .items
                .iter()
                .find(|r| r.title == expected.title)
                .expect("each distinct request remains");
            assert_eq!(actual.location, expected.location);
            assert_eq!(actual.source_id, expected.source_id);
            assert_eq!(actual.entry, expected.entry);
            assert_eq!(actual.start_at, expected.start_at);
            assert_eq!(actual.quality, expected.quality);
            assert_eq!(actual.transcode, expected.transcode);
        }
    }

    #[test]
    fn shuffling_an_empty_or_single_entry_queue_changes_nothing() {
        let mut q = Queue::default();
        q.shuffle(7);
        assert!(q.items.is_empty());
        assert_eq!((q.pos, q.version), (0, 0));

        q.set(vec![req("only")], 0);
        let version = q.version;
        q.shuffle(7);
        assert_eq!(names(&q), ["only"]);
        assert_eq!((q.pos, q.version), (0, version));
    }

    #[test]
    fn shuffling_two_entries_keeps_the_other_one_next() {
        for (pos, expected) in [(0, ["a", "b"]), (1, ["b", "a"])] {
            let mut q = Queue::default();
            q.set(["a", "b"].map(req).to_vec(), pos);

            q.shuffle(7);

            assert_eq!(q.pos, 0);
            assert_eq!(names(&q), expected);
            assert_eq!(q.up_next(true, false), Some(1));
        }
    }

    #[test]
    fn a_shuffled_queue_plays_and_loops_in_its_new_order() {
        let mut q = Queue::default();
        q.set(["a", "b", "c", "d", "e"].map(req).to_vec(), 3);
        q.shuffle(7);
        let order = names(&q);
        assert_eq!(order[0], "d");
        assert_eq!(q.up_next(false, true), None, "not without autoplay");
        assert_eq!(q.up_next(true, true), Some(1));
        assert_eq!(q.neighbour(-1, false), None);
        assert_eq!(q.neighbour(-1, true), Some(4));

        for (i, expected) in order.iter().enumerate().skip(1) {
            assert_eq!(q.up_next(true, false), Some(i));
            assert_eq!(q.neighbour(1, false), Some(i));
            q.jump(i).expect("the next shuffled entry");
            assert_eq!(&names(&q)[q.pos], expected);
        }
        assert_eq!(q.up_next(true, false), None);
        assert_eq!(q.up_next(true, true), Some(0));
        assert_eq!(q.neighbour(1, true), Some(0));
    }

    #[test]
    fn a_shuffled_queue_can_still_be_edited() {
        let mut q = Queue::default();
        q.set(["a", "b", "c", "d"].map(req).to_vec(), 2);
        q.shuffle(7);
        q.add(req("next"), &req("c"), true);
        assert_eq!(names(&q)[1], "next");
        assert_eq!(q.up_next(true, false), Some(1));

        q.move_item(0, 2);
        q.remove(0);
        assert_eq!(q.items[q.pos].location, "/v/c.mp4");
        q.clear_rest();
        assert_eq!((names(&q), q.pos), (vec!["c".into()], 0));
    }

    #[test]
    fn remove_where_drops_matches_and_keeps_pos_valid() {
        let mut q = Queue::default();
        q.set(["a", "b", "c", "d"].map(req).to_vec(), 1);
        let version = q.version;
        q.remove_where(|r| r.location == "/v/a.mp4", false);
        assert_eq!(
            (names(&q), q.pos),
            (vec!["b".into(), "c".into(), "d".into()], 0)
        );
        assert!(q.version > version);
        q.remove_where(|r| r.location == "/v/b.mp4", false);
        assert_eq!((names(&q), q.pos), (vec!["c".into(), "d".into()], 0));
        q.remove_where(|r| r.location == "/v/d.mp4", false);
        assert_eq!((names(&q), q.pos), (vec!["c".into()], 0));
        let version = q.version;
        q.remove_where(|r| r.location == "/v/missing.mp4", false);
        assert_eq!(q.version, version, "nothing changed");
        q.remove_where(|r| r.location == "/v/c.mp4", false);
        assert!(q.items.is_empty());
        assert_eq!(q.pos, 0);
    }

    #[test]
    fn deleting_the_one_playing_gives_the_next_left() {
        let is = |names: &'static [&str]| {
            move |r: &OpenRequest| names.iter().any(|n| r.location == format!("/v/{n}.mp4"))
        };
        let mut q = Queue::default();
        q.set(["a", "b", "c", "d"].map(req).to_vec(), 1);
        // The next goes too: the same file, queued twice.
        assert_eq!(q.remove_where(is(&["b", "c"]), false), Some(1));
        assert_eq!(names(&q), ["a", "d"]);
        assert_eq!(q.items[1].location, "/v/d.mp4");

        q.jump(1);
        assert_eq!(q.remove_where(is(&["d"]), false), None, "the last");
        q.set(["a", "b", "c"].map(req).to_vec(), 2);
        assert_eq!(
            q.remove_where(is(&["a", "c"]), true),
            Some(0),
            "round to the first left when the list loops"
        );
        assert_eq!(names(&q), ["b"]);

        q.set(["a", "b", "c"].map(req).to_vec(), 0);
        assert_eq!(
            q.remove_where(is(&["b"]), true),
            None,
            "another one deleted"
        );
        assert_eq!((names(&q), q.pos), (vec!["a".into(), "c".into()], 0));
        q.set(vec![req("a")], 0);
        assert_eq!(q.remove_where(is(&["a"]), true), None, "alone");
    }
}
