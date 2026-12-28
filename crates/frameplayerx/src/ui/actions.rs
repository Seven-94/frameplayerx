//! What the interface asks the app to do.

use super::subtitle_search::SubtitleSearchAction;
use super::{
    AdjustAction, CatalogAction, DeleteAction, DownloadAction, FeedAction, FolderAction,
    LibraryAction, PlayerAction, PlaylistAction, PlexAction, ProfileAction, QueueAction,
    RemoteAction, ReportAction, SettingsAction, SourceAction, TrackAction,
};

/// Something the interface asks for: a page's own actions, which are beside
/// its state, or one of the whole app.
#[derive(Clone, Debug)]
pub enum Action {
    Profile(ProfileAction),
    Queue(Box<QueueAction>),
    Folder(FolderAction),
    Playlist(PlaylistAction),
    Player(PlayerAction),
    Adjust(AdjustAction),
    Track(TrackAction),
    Library(LibraryAction),
    Source(SourceAction),
    Plex(PlexAction),
    Catalog(CatalogAction),
    Feed(FeedAction),
    Download(DownloadAction),
    Delete(DeleteAction),
    Settings(SettingsAction),
    Remote(RemoteAction),
    Report(ReportAction),
    SubtitleSearch(SubtitleSearchAction),
    /// Opens an HTTPS address in Steam's browser.
    OpenWebPage(WebAddress),
    CloseWhatsNew,
    Recenter,
    /// Puts a flat screen, the control bar, the adjust panel and the browse
    /// panel back where they start.
    ResetPlacement,
    TogglePassthrough,
    /// Settings › General › Screen follows you.
    ToggleFollow,
    /// Hands-free navigation, from its key at the top of the library.
    ToggleHandsFree,
    /// Show the library/browser panel (during playback).
    ShowBrowser(bool),
    /// Hide the player controls (the trigger on empty space brings them
    /// back).
    HideControls,
    /// Bring the player controls back.
    ShowControls,
    Quit,
    /// Quit and start again, to run an installed update.
    Restart,
}

/// Makes a page's action an [`Action`].
macro_rules! actions_of {
    ($($page:ident($action:ty)),* $(,)?) => {
        $(impl From<$action> for Action {
            fn from(a: $action) -> Action {
                Action::$page(a.into())
            }
        })*
    };
}

actions_of! {
    Profile(ProfileAction),
    Queue(QueueAction),
    Folder(FolderAction),
    Playlist(PlaylistAction),
    Player(PlayerAction),
    Adjust(AdjustAction),
    Track(TrackAction),
    Library(LibraryAction),
    Source(SourceAction),
    Plex(PlexAction),
    Catalog(CatalogAction),
    Feed(FeedAction),
    Download(DownloadAction),
    Delete(DeleteAction),
    Settings(SettingsAction),
    Remote(RemoteAction),
    Report(ReportAction),
    SubtitleSearch(SubtitleSearchAction),
}

/// What was asked for while the panels were drawn, in order.
#[derive(Default)]
pub struct Actions(pub(super) Vec<Action>);

impl Actions {
    pub fn push(&mut self, a: impl Into<Action>) {
        self.0.push(a.into());
    }
}

impl Extend<Action> for Actions {
    fn extend<T: IntoIterator<Item = Action>>(&mut self, asked: T) {
        self.0.extend(asked);
    }
}

impl IntoIterator for Actions {
    type Item = Action;
    type IntoIter = std::vec::IntoIter<Action>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// An HTTPS browser address. Debug omits query/fragment authorization data.
#[derive(Clone)]
pub struct WebAddress(String);

impl WebAddress {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for WebAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WebAddress(..)")
    }
}

impl From<String> for WebAddress {
    fn from(value: String) -> Self {
        Self(if value.starts_with("https://") {
            value
        } else {
            format!("https://{value}")
        })
    }
}

impl From<&str> for WebAddress {
    fn from(value: &str) -> Self {
        value.to_string().into()
    }
}
