//! Changes to the library's videos and the watch history.

use super::App;
use crate::playback::OpenRequest;
use crate::ui::LibraryAction;
use fp_library::{Library, MediaId};

impl App {
    pub(super) fn library_action(&mut self, a: LibraryAction) {
        match a {
            LibraryAction::SetFavorite(id, f) => {
                let r = self.services.library.set_favorite(id, f);
                self.library_changed("the favorite", |e| tr!("error-save-favorite", error = e), r);
            }
            LibraryAction::SetRating(id, rating) => {
                self.save_rating(id, rating);
                if let Ok(Some(r)) = self.services.library.get(id) {
                    self.rate_feed(&r.source_id, r.location, rating);
                }
            }
            LibraryAction::SetFormat(id, f) => {
                let r = self.services.library.set_user_format(id, f);
                self.library_changed("the format", |e| tr!("error-save-format", error = e), r);
                // Its pictures show the part of the frame the format picks.
                self.services.wake_worker();
            }
            LibraryAction::RemoveFromHistory(id) => {
                let r = self.services.library.remove_from_history(id);
                self.library_changed("the change", |e| tr!("error-save-change", error = e), r);
                // Its frame where it was left off goes.
                self.services.wake_worker();
            }
            LibraryAction::ClearHistory => self.clear_history(),
            LibraryAction::TurnOffHistory => {
                self.settings.watch_history = false;
                self.clear_history();
            }
        }
    }

    fn clear_history(&mut self) {
        match self.services.library.clear_history() {
            Ok(()) => self.ui.toast(tr!("toast-history-cleared")),
            Err(e) => self.ui.toast(tr!(
                "error-clear-history",
                error = crate::errors::library(&e)
            )),
        }
        self.ui.invalidate();
        // The frames where videos were left off go.
        self.services.wake_worker();
    }

    pub(super) fn save_rating(&mut self, id: MediaId, rating: u8) {
        if let Some(p) = self.playback.as_mut().filter(|p| p.record_id == Some(id)) {
            p.rating = rating;
        }
        let r = self.services.library.set_rating(id, rating);
        self.library_changed("the rating", |e| tr!("error-save-rating", error = e), r);
    }

    /// After a change to the library: re-query what shows it, and say so
    /// if it could not be saved.
    /// `failed` says so with the error, `what` in the log.
    pub(super) fn library_changed(
        &mut self,
        what: &str,
        failed: fn(&str) -> String,
        r: fp_library::Result<()>,
    ) {
        if let Err(e) = r {
            self.not_saved(what, failed, &e);
        }
        self.ui.invalidate();
    }

    /// Tells the user a change to the library could not be saved.
    pub(super) fn not_saved(
        &mut self,
        what: &str,
        failed: fn(&str) -> String,
        e: &fp_library::Error,
    ) {
        log::warn!("saving {what}: {e}");
        self.ui.toast(failed(&crate::errors::library(e)));
    }
}

/// The library's video for `req`, given a row from its entry when it has
/// none yet, as opening it does.
pub(super) fn media_of(lib: &Library, req: &OpenRequest) -> Option<MediaId> {
    let source_id = req.bound_source_id().ok()?;
    let location = fp_core::volume::stable(&req.location).into_owned();
    if let Ok(Some(r)) = lib.get_by_location(&req.library_location(&location)) {
        return Some(r.id);
    }
    if let Some(title) = &req.disc_title {
        let image = OpenRequest {
            disc_title: None,
            ..req.clone()
        };
        let image = lib.get(media_of(lib, &image)?).ok().flatten()?;
        return lib.upsert_disc_title(&image, title).ok().map(|o| o.id);
    }
    let mut e = req.entry.clone().unwrap_or_else(|| {
        fp_core::Entry::new(req.shown_title(), &location, fp_core::EntryKind::Video)
    });
    e.location = location;
    lib.upsert_entry(source_id.as_deref().unwrap_or(""), &e)
        .inspect_err(|err| log::warn!("adding {} to the library: {err}", e.location))
        .ok()
        .map(|o| o.id)
}
