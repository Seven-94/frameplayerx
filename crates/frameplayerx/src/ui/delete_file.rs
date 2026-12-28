//! Deleting a video's file, wherever its page offers it.

use super::confirm::Confirm;
use super::{UiState, View, icons, widgets};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Deleting files.
#[derive(Clone, Debug)]
pub enum DeleteAction {
    /// Asks a file's server whether it may be deleted.
    Check {
        source_id: Option<String>,
        location: String,
    },
    /// Deletes a file for good (Delete file was pressed twice).
    Delete(DeleteTarget),
}

#[derive(Default)]
pub struct State {
    /// Delete file, by the file's location.
    asking: Confirm<String>,
    /// The file being deleted.
    pub under_way: Option<String>,
    /// Whether files may be deleted, as their servers answered.
    pub checks: HashMap<(Option<String>, String), ServerCheck>,
}

/// A file Delete file deletes.
#[derive(Clone, Debug)]
pub struct DeleteTarget {
    /// The video's name, for the toast.
    pub title: String,
    pub location: String,
    pub source_id: Option<String>,
    /// The item's id, when it is on a media server's pages.
    pub catalog_item_id: Option<String>,
}

/// What a server said about deleting or downloading a file.
#[derive(Clone, Copy, Debug)]
pub enum ServerCheck {
    Asking,
    Answered(bool),
    /// It couldn't be asked, at this time: it is asked again after
    /// [`CHECK_RETRY`].
    Failed(Instant),
}

/// How long a check that couldn't reach its server waits before it asks
/// again.
pub(super) const CHECK_RETRY: Duration = Duration::from_secs(30);

/// Returns whether `location` in `source_id` can be deleted right now, queueing
/// a single background check when the source must ask its server first.
pub(super) fn can_delete_entry(v: &mut View<'_>, source_id: Option<&str>, location: &str) -> bool {
    if let Some(allowed) = v.services.opener.delete_allowed_in(source_id, location) {
        return allowed;
    }
    let key = (source_id.map(str::to_owned), location.to_string());
    match v.state.delete_file.checks.get(&key) {
        Some(ServerCheck::Answered(allowed)) => *allowed,
        Some(ServerCheck::Asking) => false,
        Some(ServerCheck::Failed(at)) if at.elapsed() < CHECK_RETRY => false,
        _ => {
            v.state.delete_file.checks.insert(key, ServerCheck::Asking);
            v.actions.push(DeleteAction::Check {
                source_id: source_id.map(str::to_owned),
                location: location.to_string(),
            });
            false
        }
    }
}

/// Delete file for the file at `location`, which asks again: pressed once
/// it turns red as "Delete for good?" for 4 seconds. Whether it was pressed
/// again, so the file is to be deleted.
pub(super) fn delete_button(ui: &mut egui::Ui, state: &mut UiState, location: &str) -> bool {
    use widgets::Kind;
    if state.delete_file.under_way.as_deref() == Some(location) {
        ui.add_enabled_ui(false, |ui| {
            widgets::button(
                ui,
                Some(icons::TRASH),
                tr!("delete-deleting"),
                Kind::Secondary,
            )
        });
        return false;
    }
    state.delete_file.asking.button(
        ui,
        location.to_string(),
        tr!("delete-file"),
        tr!("delete-file-confirm"),
        |ui, label, kind| widgets::button(ui, Some(icons::TRASH), label, kind),
    )
}
