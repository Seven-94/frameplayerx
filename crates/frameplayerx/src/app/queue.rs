//! Playing videos one after another: Up next, and what is put there.

use super::App;
use crate::playback::{self, OpenRequest, Playback};
use crate::ui::{self, QueueAction, Screen};
use crate::wording::display_title;
use fp_sources::SceneInfo;

impl App {
    pub(super) fn queue_action(&mut self, a: QueueAction) {
        match a {
            // Up next is this video alone.
            QueueAction::Play(req) => {
                self.cancel_folder_play_all();
                self.queue.set(vec![req.clone()], 0);
                self.open_request(req);
            }
            QueueAction::PlayAll(list, pos) => self.play_all(list, pos),
            QueueAction::Add { req, next } => self.queue_video(req, next),
            QueueAction::Jump(i) => {
                if let Some(req) = self.queue.jump(i).cloned() {
                    self.show_browser = false;
                    self.open_request(req);
                }
            }
            QueueAction::Step(dir) => self.step_queue(dir),
            QueueAction::Remove(i) => self.queue.remove(i),
            QueueAction::Move(from, to) => self.queue.move_item(from, to),
            QueueAction::Shuffle => self.queue.shuffle(playback::shuffle::new_seed()),
            QueueAction::Clear => self.queue.clear_rest(),
            QueueAction::ToggleAutoplay => self.settings.autoplay = !self.settings.autoplay,
            QueueAction::ToggleLoop => {
                self.settings.loop_playlist = !self.settings.loop_playlist;
            }
            QueueAction::Show => {
                self.ui.screen = Screen::UpNext;
                self.ui.close_details_on(Screen::UpNext);
                self.ui.playlists.picking = None;
                self.show_browser = true;
                self.ui_visible = true;
            }
            QueueAction::PlayAfterCredits => {
                if let Some(i) = self.up_next_after_credits() {
                    self.play_queued(i);
                }
            }
            QueueAction::Describe(mut scenes) => {
                scenes.retain(|(_, url)| self.queue.ask(url));
                self.fetch_queued_scenes(scenes);
            }
        }
    }

    fn play_all(&mut self, list: Vec<OpenRequest>, pos: usize) {
        if let Some(req) = list.get(pos).cloned() {
            self.cancel_folder_play_all();
            self.queue.set(list, pos);
            self.open_request(req);
        }
    }

    /// Play next or Add to queue. With nothing playing, either plays it:
    /// Up next is on the control bar, so a queue started otherwise would
    /// go unseen.
    fn queue_video(&mut self, req: OpenRequest, next: bool) {
        let title = display_title(&req.shown_title());
        let Some(playing) = self.playback.as_ref().map(|p| p.request.clone()) else {
            self.queue.set(vec![req.clone()], 0);
            self.open_request(req);
            return;
        };
        self.queue.add(req, &playing, next);
        self.ui.toast(if next {
            tr!("toast-plays-next", title = title.as_str())
        } else {
            tr!("toast-added-up-next", title = title.as_str())
        });
    }

    /// What the last credits offer: the series' next episode, when it is
    /// next in Up next, unless this one, or part of it, repeats.
    pub(super) fn up_next_after_credits(&self) -> Option<usize> {
        let repeats =
            self.settings.loop_video || self.playback.as_ref().is_some_and(Playback::repeats_part);
        self.queue.next_episode().filter(|_| !repeats)
    }

    /// Next/previous video in the list the current one was opened from;
    /// round to the other end when Up next loops.
    pub(super) fn step_queue(&mut self, dir: i32) {
        if self.queue.items.len() < 2 {
            self.ui.toast(tr!("player-no-other-videos"));
            return;
        }
        match self.queue.neighbour(dir, self.settings.loop_playlist) {
            Some(i) => self.play_queued(i),
            None => self.ui.toast(if dir > 0 {
                tr!("player-last-video")
            } else {
                tr!("player-first-video")
            }),
        }
    }

    /// Plays the video at `i` in Up next, saying where it is in the list.
    pub(super) fn play_queued(&mut self, i: usize) {
        let Some(req) = self.queue.jump(i).cloned() else {
            return;
        };
        let (at, of) = (i + 1, self.queue.items.len());
        self.ui.toast(tr!("toast-queue-position", at = at, of = of));
        self.open_request(req);
    }

    /// Shows what a feed says of scene `url` in Up next; `None`: it couldn't
    /// be asked.
    pub(super) fn scene_described(&mut self, url: &str, info: Option<&SceneInfo>) {
        let places = self.queue.described(url, info);
        // The rows as they are, not all of them from the library again.
        if let Some((version, rows)) = &mut self.ui.up_next
            && *version == self.queue.version
        {
            for i in places {
                rows[i] = ui::queue::row(
                    &self.services.library,
                    self.settings.default_format,
                    &self.queue.items[i],
                );
            }
        }
    }
}
