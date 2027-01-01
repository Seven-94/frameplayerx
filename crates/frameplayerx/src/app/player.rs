//! The open video: playing it, its bookmarks, and closing it.

use super::{App, MAIN};
use crate::playback::{OpenRequest, Playback};
use crate::ui::{PartMark, PlayerAction};
use fp_media::PlayerState;

impl App {
    pub(super) fn player_action(&mut self, a: PlayerAction) {
        match a {
            PlayerAction::TogglePause => self.toggle_pause(),
            PlayerAction::Seek(t) => {
                if let Some(p) = self.player() {
                    p.seek(t, true);
                }
            }
            PlayerAction::SeekRelative(d) => {
                if let Some(p) = self.player() {
                    if p.can_seek() {
                        p.seek_relative(d);
                    } else {
                        self.ui.toast(tr!("player-no-skipping"));
                    }
                }
            }
            PlayerAction::StepFrame(forward) => {
                if let Some(p) = self.player() {
                    p.step_frame(forward);
                }
            }
            PlayerAction::SetSpeed(s) => {
                if let Some(p) = self.player() {
                    p.set_speed(s.clamp(0.25, 3.0));
                }
            }
            PlayerAction::SetVolume(v) => {
                if let Some(p) = self.player() {
                    p.set_volume(v);
                }
                self.settings.volume = v;
            }
            PlayerAction::ToggleLoop => self.settings.loop_video = !self.settings.loop_video,
            PlayerAction::LoopPart(mark) => {
                if let Some(p) = &mut self.playback {
                    let t = p.player.position();
                    match mark {
                        PartMark::Start => p.part.mark_start(t),
                        PartMark::End => p.part.mark_end(t, p.player.seeks()),
                        PartMark::Clear => p.part.clear(),
                    }
                }
            }
            PlayerAction::AddBookmark => self.add_bookmark(),
            PlayerAction::RemoveBookmark(i) => self.remove_bookmark(i),
            PlayerAction::HideSkip => {
                if let Some(p) = &mut self.playback {
                    p.skips.hide();
                }
            }
            PlayerAction::RetryHardwareDecoder => self.retry_hardware_decoder(),
            PlayerAction::FreeDecoder => self.free_decoder(),
            PlayerAction::Close => self.close_playback(),
        }
    }

    /// The open video's player.
    pub(super) fn player(&self) -> Option<&fp_media::Player> {
        self.playback.as_ref().map(|p| &p.player)
    }

    fn toggle_pause(&self) {
        if let Some(p) = self.player() {
            if p.state() == PlayerState::Ended {
                p.seek(0.0, false);
                p.play();
            } else {
                p.toggle_pause();
            }
        }
    }

    /// Plays the video that ended again from the start, as Loop video does;
    /// it counts as watched to the end first.
    pub(super) fn play_again(&mut self) {
        let req = {
            let Some(p) = &mut self.playback else {
                return;
            };
            p.save_progress(&self.services.library, true);
            if p.player.can_seek() {
                p.player.seek(0.0, false);
                p.player.play();
                return;
            }
            // A server that can't start transcoding at a time is asked
            // again from the beginning.
            OpenRequest {
                start_at: Some(0.0),
                ..p.request.clone()
            }
        };
        self.reopen_as(req);
    }

    fn add_bookmark(&mut self) {
        let Some(p) = &mut self.playback else { return };
        let kept = p.record_id.is_some();
        match p.add_bookmark(&self.services.library) {
            Ok(true) if kept => self.ui.toast(tr!("toast-bookmark-added")),
            Ok(true) => self.ui.toast(tr!("toast-bookmark-not-kept")),
            Ok(false) => self.ui.toast(tr!("toast-bookmark-exists")),
            Err(e) => self.not_saved(
                "the bookmark",
                |e| tr!("error-save-bookmark", error = e),
                &e,
            ),
        }
    }

    fn remove_bookmark(&mut self, index: usize) {
        let Some(p) = &mut self.playback else { return };
        if let Err(e) = p.remove_bookmark(index, &self.services.library) {
            log::warn!("removing a bookmark: {e}");
            self.ui.toast(tr!(
                "error-remove-bookmark",
                error = crate::errors::library(&e)
            ));
        }
        self.ui.invalidate();
    }

    /// Closes `p`, and shows on its row in the folder listed, which isn't
    /// listed again, how far it got, as its server or the watch history
    /// now has it: neither keeps a play with the history off or paused and
    /// no server, and a video once watched stays watched.
    pub(super) fn close_video(&mut self, p: Playback) {
        let location = p.request.location.clone();
        // A folder's file is its disc's main title.
        let kept = (p.reports_watching() || p.kept_in_history()) && p.request.disc_title.is_none();
        let (at, length) = (p.player.position(), p.player.duration());
        let ended = p.player.state() == PlayerState::Ended;
        p.close(&self.services.library);
        let Some(e) = self
            .ui
            .sources
            .folder_mut()
            .filter(|_| kept)
            .and_then(|b| b.entries.iter_mut().find(|e| e.location == location))
        else {
            return;
        };
        if ended || (length > 0.0 && at >= length * fp_library::WATCHED_FRACTION) {
            e.progress = Some(0.0);
            e.played = true;
        } else if length > 0.0 {
            e.progress = Some((at / length).clamp(0.0, 1.0) as f32);
        }
        self.panels[MAIN].request_repaint();
    }

    /// Closes the video, and drops one still opening.
    pub(super) fn close_playback(&mut self) {
        self.cancel_folder_play_all();
        self.close_subtitle_search();
        if let Some(p) = self.playback.take() {
            self.close_video(p);
        }
        if self.ui.opening.title.take().is_some() {
            self.opening.drop_it();
            self.cast.stop_opening();
        }
        if let Some(h) = self.services.haptics() {
            h.clear();
        }
        self.show_browser = true;
        self.ui_visible = true;
        self.ui.invalidate();
        self.refresh_source();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::tests::Clip;
    use crate::settings::Settings;

    #[test]
    fn a_bookmark_that_wont_be_kept_says_so() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let clip = Clip::new("camera_clip.mp4");
        let mut app = App::new(settings, clip.library.clone());
        app.playback = Some(clip.play());
        app.add_bookmark();
        assert_eq!(app.ui.current_toast(), Some(tr!("toast-bookmark-added")));

        // Not from a source.
        let mut other = clip.play();
        other.record_id = None;
        other.markers.clear();
        app.playback = Some(other);
        app.add_bookmark();
        assert_eq!(app.ui.current_toast(), Some(tr!("toast-bookmark-not-kept")));
        assert_eq!(app.playback.as_ref().unwrap().markers.len(), 1);
    }
}
