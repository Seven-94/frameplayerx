//! Playing videos one after another: Up next, and what is put there.

use super::App;
use super::library::media_of;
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
            QueueAction::JumpFrom(i, start_at) => {
                if let Some(req) = self.queue.jump(i).cloned() {
                    self.show_browser = false;
                    self.open_request(OpenRequest { start_at, ..req });
                }
            }
            QueueAction::Details(i) => self.queued_details(i),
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

    /// Opens the details of the video at `i` in Up next, which gets a row in
    /// the library when it has none yet.
    fn queued_details(&mut self, i: usize) {
        let Some(req) = self.queue.items.get(i).filter(|r| !r.cast).cloned() else {
            return;
        };
        if self.asks_pin_for(&req) {
            return;
        }
        if let Some(id) = media_of(&self.services.library, &req) {
            self.ui.open_queued_details(id, i);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use fp_library::Library;

    #[test]
    fn a_queued_videos_details_open_on_up_next_unless_it_is_cast_or_locked() {
        let pin = crate::pin::hash(&std::process::id().to_string());
        let settings = Settings {
            check_updates: false,
            source_pins: [("nas".to_string(), pin)].into(),
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().unwrap());
        let req = |location: &str| OpenRequest {
            location: location.into(),
            ..Default::default()
        };
        let cast = OpenRequest {
            cast: true,
            ..req("https://phone/film.mp4")
        };
        let locked = OpenRequest {
            source_id: Some("nas".into()),
            ..req("smb://nas/film.mp4")
        };
        app.queue
            .set(vec![req("/v/a.mp4"), req("/v/b.mp4"), cast, locked], 0);
        app.queue_action(QueueAction::Show);

        // Never played: it gets a row in the library, but none in History.
        app.queue_action(QueueAction::Details(1));
        let id = app.ui.details_here().expect("its details");
        let library = app.services.library.clone();
        let video = library.get(id).unwrap().unwrap();
        assert_eq!(video.location, "/v/b.mp4");
        assert!(library.history(10).unwrap().is_empty());
        assert_eq!(
            app.queue.place_of(&video, app.ui.details.queue_row),
            Some(1)
        );
        assert_eq!(app.queue.pos, 0, "it isn't played");

        app.queue_action(QueueAction::Show);
        assert_eq!(app.ui.details_here(), None, "Up next opens at its list");
        app.queue_action(QueueAction::Details(2));
        assert_eq!(app.ui.details_here(), None);
        let rows = |location| library.get_by_location(location).unwrap();
        assert!(rows("https://phone/film.mp4").is_none());

        app.queue_action(QueueAction::Details(3));
        assert_eq!(app.ui.details_here(), None);
        assert!(app.ui.sources.pin_form.is_some(), "its PIN first");
        assert!(rows("smb://nas/film.mp4").is_none());
    }

    #[test]
    fn a_video_queued_twice_plays_from_the_row_its_details_came_from() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().unwrap());
        let req = |location: &str| OpenRequest {
            location: location.into(),
            ..Default::default()
        };
        let list = ["/v/a.mp4", "/v/b.mp4", "/v/c.mp4", "/v/a.mp4"];
        app.queue.set(list.map(req).to_vec(), 0);
        app.queue_action(QueueAction::Show);
        app.queue_action(QueueAction::Details(3));
        let id = app.ui.details_here().expect("its details");
        let video = app.services.library.get(id).unwrap().unwrap();
        assert_eq!(
            app.queue.place_of(&video, app.ui.details.queue_row),
            Some(3)
        );

        app.queue.remove(3);
        assert_eq!(
            app.queue.place_of(&video, app.ui.details.queue_row),
            Some(0)
        );
    }
}
