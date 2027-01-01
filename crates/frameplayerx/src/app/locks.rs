//! Sources with a PIN: asking for it, and hiding what is theirs meanwhile.

use super::App;
use crate::playback::OpenRequest;
use crate::ui::{self, Screen};
use fp_library::Library;

impl App {
    /// Whether source `id` has a PIN and is not unlocked.
    pub(super) fn source_locked(&self, id: &str) -> bool {
        crate::pin::locked(&self.settings.source_pins, &self.ui.sources.unlocked, id)
    }

    /// Asks for the PIN of a locked source.
    pub(super) fn ask_pin(&mut self, source: &str) {
        self.ui.sources.open = None;
        self.ui.screen = Screen::Sources;
        self.show_browser = true;
        self.ui_visible = true;
        self.ui.sources.pin_form = Some(ui::PinForm {
            source: source.to_string(),
            name: self.source_name(source),
            ..Default::default()
        });
    }

    /// Asks for the PIN of the source a video belongs to when that is locked;
    /// whether it did.
    pub(super) fn asks_pin_for(&mut self, req: &OpenRequest) -> bool {
        let Some(source) = self.locked_source_of(req) else {
            return false;
        };
        let name = self.source_name(&source);
        self.ui.toast(tr!("source-is-locked", name = name));
        self.ask_pin(&source);
        true
    }

    /// The locked source a video belongs to, if any: the one it was opened
    /// from, else the one its library entry came from.
    pub(super) fn locked_source_of(&self, req: &OpenRequest) -> Option<String> {
        if self.settings.source_pins.is_empty() {
            return None;
        }
        let source = request_source(&self.services.library, req)?;
        self.source_locked(&source).then_some(source)
    }

    /// What locked sources hide: their videos.
    fn locked_hidden(&self) -> fp_library::Hidden {
        fp_library::Hidden {
            sources: crate::pin::locked_ids(&self.settings.source_pins, &self.ui.sources.unlocked),
        }
    }

    /// Leaves locked sources' videos out of the library's listings (and the
    /// remotes'); nothing changes while no source has a PIN.
    pub(super) fn sync_locks(&mut self) {
        if self.settings.source_pins.is_empty() && self.services.library.hidden().is_empty() {
            return;
        }
        let hidden = self.locked_hidden();
        if hidden != self.services.library.hidden() {
            self.services.library.set_hidden(hidden);
            self.ui.invalidate();
            self.ui.delete_file.checks.clear();
            // Locking a source stops its video.
            if self
                .playback
                .as_ref()
                .is_some_and(|p| self.locked_source_of(&p.request).is_some())
            {
                self.close_playback();
            }
        }
    }

    pub(super) fn unlock_source(&mut self, source: String, pin: &str) {
        let right = self
            .settings
            .source_pins
            .get(&source)
            .is_some_and(|h| crate::pin::verify(h, pin));
        if right {
            let downloads = self.ui.sources.pin_form.take().is_some_and(|f| f.downloads);
            self.ui.sources.unlocked.insert(source.clone());
            self.sync_locks();
            if downloads {
                self.open_downloads_of(source);
            } else {
                self.open_source(source);
            }
        } else if let Some(f) = self.ui.sources.pin_form.as_mut() {
            f.pin.clear();
            f.wrong = true;
        }
    }

    pub(super) fn lock_source(&mut self, id: &str) {
        self.ui.sources.unlocked.remove(id);
        self.close_source_view(id);
        if self
            .playback
            .as_ref()
            .is_some_and(|p| self.locked_source_of(&p.request).is_some())
        {
            self.close_subtitle_search();
        }
        let name = self.source_name(id);
        self.ui.toast(tr!("source-locked-toast", name = name));
    }

    /// Gives a source a PIN, or takes it away (`None`).
    pub(super) fn set_source_pin(&mut self, source: &str, pin: Option<String>) {
        // Changing it needs the source open, as the PIN form only offers it
        // then.
        if self.source_locked(source) {
            self.ask_pin(source);
            return;
        }
        self.ui.sources.pin_form = None;
        let name = self.source_name(source);
        match pin {
            Some(pin) if crate::pin::valid(&pin) => {
                self.settings
                    .source_pins
                    .insert(source.to_string(), crate::pin::hash(&pin));
                self.ui.sources.unlocked.remove(source);
                self.close_source_view(source);
                // Locked now: its details are not for showing.
                let editing =
                    |f: &ui::SourceForm| f.editing.as_ref().is_some_and(|c| c.id() == source);
                if self.ui.sources.form.as_ref().is_some_and(editing) {
                    self.ui.sources.form = None;
                }
                self.ui.toast(tr!("source-pin-set", name = name.as_str()));
            }
            Some(_) => {}
            None => {
                self.settings.source_pins.remove(source);
                self.ui.sources.unlocked.remove(source);
                self.ui
                    .toast(tr!("source-pin-removed", name = name.as_str()));
            }
        }
    }
}

fn request_source(library: &Library, req: &OpenRequest) -> Option<String> {
    fp_sources::location_owner(&req.location)
        .or_else(|| req.source_id.clone())
        .or_else(|| {
            library
                .get_by_location(&req.library_location(&req.location))
                .ok()
                .flatten()
                .map(|r| r.source_id)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unindexed_owned_resource_keeps_its_source_pin() {
        let library = Library::open_in_memory().unwrap();
        let mut req = OpenRequest {
            location: fp_sources::location::encode("private", "http", "movie.mp4"),
            ..Default::default()
        };
        let pins = std::collections::BTreeMap::from([("private".into(), "a stored hash".into())]);
        let unlocked = std::collections::HashSet::new();
        let source = request_source(&library, &req).unwrap();
        assert_eq!(source, "private");
        assert!(crate::pin::locked(&pins, &unlocked, &source));
        req.source_id = Some("public".into());
        assert_eq!(request_source(&library, &req).as_deref(), Some("private"));
    }
}
