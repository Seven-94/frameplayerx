//! Carrying out what is asked for: by the interface, by the controllers and
//! by the remotes.

use super::*;

impl App {
    pub(crate) fn apply(&mut self, a: impl Into<Action>) {
        self.carry_out(a.into());
    }

    /// Each page's own actions are carried out in the file for what they are
    /// about.
    fn carry_out(&mut self, a: Action) {
        match a {
            Action::Profile(a) => self.profile_action(a),
            Action::Queue(a) => self.queue_action(*a),
            Action::Folder(a) => self.folder_action(a),
            Action::Playlist(a) => self.playlist_action(a),
            Action::Player(a) => self.player_action(a),
            Action::Adjust(a) => self.adjust_action(a),
            Action::Track(a) => self.track_action(a),
            Action::Library(a) => self.library_action(a),
            Action::Source(a) => self.source_action(a),
            Action::Plex(a) => self.plex_action(a),
            Action::Catalog(a) => self.catalog_action(a),
            Action::Feed(a) => self.feed_action(a),
            Action::Download(a) => self.download_action(a),
            Action::Delete(a) => self.delete_action(a),
            Action::Settings(a) => self.settings_action(a),
            Action::Remote(a) => self.remote_action(a),
            Action::Report(a) => self.report_action(a),
            Action::SubtitleSearch(a) => self.subtitle_search_action(a),
            Action::OpenWebPage(address) => self.open_web_page(address.as_str()),
            Action::CloseWhatsNew => self.close_whats_new(),
            Action::Recenter => self.recenter(),
            Action::ResetPlacement => self.reset_placement(),
            Action::TogglePassthrough => self.settings.passthrough = !self.settings.passthrough,
            Action::ToggleFollow => self.settings.follow = !self.settings.follow,
            Action::ToggleHandsFree => {
                self.settings.hands_free = !self.settings.hands_free;
                self.ui.toast(if self.settings.hands_free {
                    tr!("toast-hands-free-on")
                } else {
                    tr!("toast-hands-free-off")
                });
            }
            Action::ShowBrowser(show) => {
                self.show_browser = show;
                if show {
                    self.ui.invalidate();
                    self.refresh_source();
                }
            }
            Action::HideControls => {
                self.ui_visible = false;
                self.show_browser = false;
            }
            Action::ShowControls => {
                self.ui_visible = true;
                self.activity.note();
            }
            Action::Quit => self.quit = true,
            Action::Restart => {
                self.quit = true;
                self.restart = true;
            }
        }
    }

    /// Opens `address` in Steam's browser, which shows over the app: the
    /// headset has no other browser to hand it to. A PC has its own.
    fn open_web_page(&mut self, address: &str) {
        if !address.starts_with("https://") || address.chars().any(char::is_control) {
            return;
        }
        let address = address.to_string();
        self.jobs.spawn("open-web-page", move || {
            Job::WebPageOpened(crate::platform::web_page::open(&address))
        });
    }
}
