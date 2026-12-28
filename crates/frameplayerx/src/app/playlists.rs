//! Changes to playlists.

use super::App;
use super::library::media_of;
use crate::playback::OpenRequest;
use crate::ui::PlaylistAction;
use fp_library::PlaylistId;

impl App {
    pub(super) fn playlist_action(&mut self, a: PlaylistAction) {
        match a {
            PlaylistAction::AddVideos {
                playlist,
                name,
                reqs,
            } => self.add_to_playlist(playlist, &name, &reqs),
            PlaylistAction::Rename(id, name) => {
                let r = self.services.library.rename_playlist(id, &name);
                self.library_changed("the name", |e| tr!("error-save-name", error = e), r);
            }
            PlaylistAction::Delete(id) => {
                let r = self.services.library.delete_playlist(id);
                if self.ui.playlists.open == Some(id) {
                    self.ui.playlists.open = None;
                }
                self.library_changed("the change", |e| tr!("error-save-change", error = e), r);
            }
            PlaylistAction::RemoveVideo(id, at) => {
                let r = self.services.library.remove_from_playlist(id, at);
                self.library_changed("the change", |e| tr!("error-save-change", error = e), r);
            }
            PlaylistAction::MoveVideo(id, from, to) => {
                let r = self.services.library.move_playlist_item(id, from, to);
                self.library_changed("the change", |e| tr!("error-save-change", error = e), r);
            }
        }
    }

    /// Adds videos to playlist `id`, or to a new one called `name`. Videos
    /// not in the library yet get a row, as opening them does.
    fn add_to_playlist(&mut self, id: Option<PlaylistId>, name: &str, reqs: &[OpenRequest]) {
        let lib = &self.services.library;
        let media: Vec<_> = reqs.iter().filter_map(|r| media_of(lib, r)).collect();
        let result = match id {
            Some(id) => Ok(id),
            None => lib.create_playlist(name),
        }
        .and_then(|id| lib.add_to_playlist(id, &media).map(|_| id));
        match result {
            Ok(id) => {
                let name = lib
                    .playlist(id)
                    .ok()
                    .flatten()
                    .map(|p| p.name)
                    .unwrap_or_default();
                self.ui.toast(match media.len() {
                    0 => tr!("toast-playlist-made", name = name.as_str()),
                    n => tr!("toast-playlist-added", count = n, name = name.as_str()),
                });
                self.ui.playlists.picking = None;
                self.ui.playlists.name.clear();
                self.ui.invalidate();
            }
            Err(e) => self.ui.toast(tr!(
                "error-add-to-playlist",
                error = crate::errors::library(&e)
            )),
        }
    }
}
