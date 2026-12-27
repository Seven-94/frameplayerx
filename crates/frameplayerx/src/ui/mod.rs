//! The in-headset interface. The panels read the app's state and change only
//! the settings and what a page keeps for itself; anything else is returned
//! as an [`Action`] for the app to apply.

pub mod catalog;
mod confirm;
pub mod controller_map;
pub mod crash;
pub mod delete_file;
pub mod depth;
pub mod diagnostics;
pub mod downloads;
pub mod feeds;
mod fields;
pub mod folders;
pub mod icons;
pub mod keyboard;
pub mod keyboard_layouts;
pub mod km_settings;
pub mod library;
pub mod local;
pub mod opening;
pub mod page;
pub mod perf;
pub mod player;
pub mod playlists;
pub mod plex;
pub mod premium;
pub mod profiles;
pub mod queue;
pub mod settings;
mod source_form;
mod source_pin;
pub mod sources;
pub mod subtitle_search;
pub mod subtitle_text;
pub mod theme;
pub mod thumbs;
pub mod whats_new;
pub mod widgets;

use crate::playback::OpenRequest;
use crate::settings::HapticDeviceConfig;
pub use controller_map::RemapSlot;
pub use delete_file::{DeleteTarget, ServerCheck};
pub use folders::{Browse, ServerKey};
use fp_core::format::VideoFormat;
use fp_library::{MediaId, PlaylistId};
use fp_sources::SourceConfig;
pub use library::{FormatFilter, LibraryGrid};
pub use player::PartMark;
pub use playlists::Picking;
pub use settings::{SettingsTab, UpdateStatus};
pub use source_form::{QuickConnect, SourceForm, edit_form};
pub use source_pin::PinForm;
pub use sources::{SourcePage, SourceView};

/// An HTTPS browser address. Debug omits query/fragment authorization data.
#[derive(Clone)]
pub struct WebAddress(String);

impl WebAddress {
    pub fn as_str(&self) -> &str {
        &self.0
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

impl std::fmt::Debug for WebAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WebAddress(..)")
    }
}

/// Something the UI asks the app to do.
#[derive(Clone, Debug)]
pub enum Action {
    /// Opens profile `index` of [`profiles::State::all`] with its PIN, if it
    /// has one.
    OpenProfile {
        index: usize,
        pin: String,
    },
    /// Closes the open profile for "Who's watching?".
    SwitchProfile,
    /// Adds the profile of the form, or saves the changes to one.
    SaveProfile(Box<profiles::ProfileForm>),
    /// Deletes a profile, by id, with all it has: with its PIN, where that
    /// is asked for ([`crate::profiles::asks_pin`]).
    DeleteProfile {
        id: String,
        pin: String,
    },
    /// Fetches the pictures of the open profile's media server accounts, to
    /// choose from ([`profiles::State::account_pictures`]).
    AccountPictures,
    /// Plays this video alone.
    Open(OpenRequest),
    /// Makes the list Up next and plays it from `.1` (Play all, a playlist).
    PlayAll(Vec<OpenRequest>, usize),
    /// Lists the current folder and its subfolders before starting playback;
    /// with `from`, plays that video at once and makes what's found Up next
    /// around it.
    FolderPlayAll {
        source: String,
        location: Option<String>,
        sort: fp_sources::EntrySort,
        filter: String,
        from: Option<OpenRequest>,
    },
    CancelFolderPlayAll,
    PlayFoundFolderVideos,
    /// A server grid's Play all when its first videos aren't all loaded:
    /// fetches them by `query`, then plays them as Play all does, from the
    /// one at `from` among them.
    CatalogPlayAll {
        source: String,
        query: fp_sources::CatalogQuery,
        from: usize,
    },
    /// Queues a video right after the one playing (`next`) or at the end.
    Queue {
        req: OpenRequest,
        next: bool,
    },
    /// Plays the one at this place in Up next.
    QueueJump(usize),
    /// Plays the previous (-1) or next (1) video in Up next.
    StepQueue(i32),
    QueueRemove(usize),
    QueueMove(usize, usize),
    /// Shuffles Up next, keeping the current video first.
    QueueShuffle,
    /// Keeps only the video playing in Up next.
    QueueClear,
    /// Shows Up next in the browse panel over the video.
    ShowUpNext,
    /// Adds videos to a playlist, or to a new one named `name`.
    AddToPlaylist {
        playlist: Option<PlaylistId>,
        name: String,
        reqs: Vec<OpenRequest>,
    },
    RenamePlaylist(PlaylistId, String),
    DeletePlaylist(PlaylistId),
    /// Takes out the entry at this position.
    PlaylistRemove(PlaylistId, usize),
    PlaylistMove(PlaylistId, usize, usize),
    TogglePause,
    Seek(f64),
    SeekRelative(f64),
    /// Pauses on the next frame, or the one before.
    StepFrame(bool),
    SetSpeed(f64),
    SetVolume(f32),
    /// Plays the sound through this output (`None` = the one the headset
    /// uses), the playing video's too.
    SetAudioOutput(Option<crate::platform::audio_outputs::AudioOutput>),
    ClosePlayback,
    /// Override the format of the playing video (`None` = detected).
    SetFormat(Option<VideoFormat>),
    SaveView,
    /// Gives the playing video these adjustments, to be saved with Save.
    Adjust(Box<fp_core::ViewSettings>),
    /// The Passthrough tab changed this video's chroma key: saved at once.
    /// `picked`: its colour, by hand.
    SaveKey {
        picked: bool,
    },
    ResetView,
    /// Saves the playing video's adjustments as a new preset.
    SavePreset,
    /// Sets this preset's adjustments on the playing video.
    ApplyPreset(usize),
    AddBookmark,
    /// Removes the viewer's bookmark at this index in the playback's markers.
    RemoveBookmark(usize),
    /// Marks the part of the video that repeats, where it plays now.
    LoopPart(PartMark),
    /// Plays this video stream of the file from where it is, and keeps it as
    /// this video's pick.
    SelectVideo(usize),
    /// Plays this audio stream, and keeps it as this video's pick.
    SelectAudio(usize),
    SelectSourceAudio(String),
    SelectSourceSubtitles(Option<String>),
    /// Shows these subtitles, and keeps them as this video's pick.
    SelectSubtitles(crate::playback::subtitles::Pick),
    /// Moves the playing audio or the subtitles showing by this many
    /// milliseconds (later when positive), or back without a step.
    Timing(crate::playback::TrackKind, Option<i32>),
    SubtitleSearch(subtitle_search::Action),
    /// Plays the file as it is, or transcoded by the server, from where it
    /// is.
    SelectQuality(crate::playback::Quality),
    /// Puts a flat screen, the control bar, the adjust panel and the browse
    /// panel back where they start.
    ResetPlacement,
    SetFavorite(MediaId, bool),
    SetRating(MediaId, u8),
    SetUserFormat(MediaId, Option<VideoFormat>),
    RemoveFromHistory(MediaId),
    /// Scans a library now; `force` makes its thumbnails again.
    Rescan {
        source: String,
        force: bool,
    },
    /// Tries a library's videos that couldn't be read again.
    RetryFailed(String),
    ClearHistory,
    /// Stops keeping a watch history, deleting what it holds.
    TurnOffHistory,
    /// Deletes the server pictures kept on the headset.
    ClearImageCache,
    AddSource(SourceConfig, Option<usize>),
    /// Saves an edited source (the same id).
    UpdateSource(SourceConfig, Option<usize>),
    RemoveSource(String),
    /// Unlock a source with its PIN (the form says when it is wrong).
    UnlockSource {
        source: String,
        pin: String,
    },
    /// Lock a source with a PIN again.
    LockSource(String),
    /// Give a source a PIN, or take it away (`None`).
    SetSourcePin {
        source: String,
        pin: Option<String>,
    },
    /// Opens a source at its top, in the browser its kind gets.
    OpenSource(String),
    /// Lists a folder of a source.
    Browse {
        source: String,
        location: Option<String>,
    },
    /// Trusts this key for an SFTP source in place of the one it had.
    TrustKey {
        source: String,
        key: String,
    },
    /// Loads a server catalog page; the answer goes to the page
    /// that asked (`seq`).
    Catalog {
        source: String,
        seq: u64,
        load: crate::services::catalog::Load,
    },
    /// Marks a catalog item as a favourite, or as watched, on the
    /// server.
    CatalogMark {
        source: String,
        id: String,
        mark: catalog::Mark,
        on: bool,
    },
    /// Plays a catalog video from one of its versions (a media
    /// source id) from now on; `None` from the tallest that fits.
    CatalogVersion {
        source: String,
        location: String,
        version: Option<String>,
    },
    /// Reads a DeoVR feed's or HereSphere API's groups and scenes.
    FeedLoad {
        source: String,
    },
    /// Fetches feed scenes' details: `front` (cards on screen) before those
    /// already waiting.
    FeedFill {
        source: String,
        urls: Vec<String>,
        front: bool,
    },
    /// Fetches everything about one scene, for its details page.
    FeedScene {
        source: String,
        url: String,
    },
    /// Marks or unmarks a feed scene as a favourite on the server.
    FeedFavorite {
        source: String,
        url: String,
        on: bool,
    },
    /// Gives a feed scene stars on the server, or takes them away (0).
    FeedRating {
        source: String,
        url: String,
        rating: u8,
    },
    /// Plays a feed scene from this file wherever it is opened (`None`:
    /// the tallest that fits).
    FeedVersion {
        source: String,
        url: String,
        version: Option<String>,
    },
    /// Asks a file's server whether it may be deleted.
    CheckDelete {
        source_id: Option<String>,
        location: String,
    },
    /// Asks a video's server whether it may be downloaded.
    CheckDownload {
        source_id: String,
        location: String,
    },
    /// Downloads a video to where Settings › General › Download to says.
    Download {
        req: OpenRequest,
        title: String,
    },
    /// Stops a download, or deletes a finished one; the video stays.
    RemoveDownload(MediaId),
    /// Tries a failed download again.
    RetryDownload(MediaId),
    /// Deletes a file for good (Delete file was pressed twice).
    DeleteFile(DeleteTarget),
    DiscoverDlna,
    /// Request a Quick Connect code from a Jellyfin/Emby server.
    QuickConnectInitiate {
        address: String,
        insecure_tls: bool,
    },
    /// Poll for Quick Connect authorization.
    QuickConnectPoll {
        address: String,
        secret: String,
        insecure_tls: bool,
    },
    PlexLinkStart,
    PlexLinkPoll {
        generation: u64,
        pin: fp_sources::plex::auth::PlexPin,
    },
    PlexConnect(fp_sources::PlexConfig),
    /// Lists the servers of member `user` of the linked account's Plex
    /// Home, signing in with their PIN.
    PlexHomeUser {
        user: usize,
        pin: String,
    },
    AddDevice(HapticDeviceConfig),
    RemoveDevice(usize),
    ReconnectDevices,
    /// Unpairs every phone from the web remote.
    RegenerateToken,
    /// Whether the new device that wants to cast may.
    AnswerCast(fp_remote::CastAnswer),
    /// Every device that casts has to be allowed again.
    ForgetCastDevices,
    /// Whether casting apps can find the headset easily, for a while.
    MakeDiscoverable(bool),
    /// Pairing again after wrong codes stopped it.
    NewPairingCode,
    CheckUpdates,
    InstallUpdate,
    /// Opens an HTTPS address in Steam's browser.
    OpenWebPage(WebAddress),
    /// Send the crash report the start offered, or don't.
    SendCrashReport,
    DismissCrashReport,
    CloseWhatsNew,
    /// Settings › About › Send diagnostics, and its page's Send and close.
    OpenDiagnostics,
    SendDiagnostics,
    CloseDiagnostics,
    Recenter,
    TogglePassthrough,
    /// Settings › General › Screen follows you.
    ToggleFollow,
    /// Hands-free navigation, from its key at the top of the library.
    ToggleHandsFree,
    /// The video playing starts again when it ends.
    ToggleLoopVideo,
    /// Up next plays through.
    ToggleAutoplay,
    /// Up next starts again from the first video after the last.
    ToggleLoopPlaylist,
    /// Show the library/browser panel (during playback).
    ShowBrowser(bool),
    /// Hide the player controls (the trigger on empty space brings them
    /// back).
    HideControls,
    /// Bring the player controls back.
    ShowControls,
    /// Plays what Up next offers in the last credits.
    PlayUpNext,
    /// Hides Skip intro, Skip credits or Up next until its part is over.
    HideSkip,
    /// Opens the video playing again from where it is, to try the hardware
    /// decoder once more after it failed to start.
    RetryHardwareDecoder,
    /// Ends Steam's browser helpers holding the hardware decoder and reopens
    /// the video.
    FreeDecoder,
    Quit,
    /// Quit and start again, to run an installed update.
    Restart,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Home,
    /// Everything watched, searchable and sortable.
    History,
    Sources,
    Settings,
    /// Your playlists, and one of them.
    Playlists,
    /// The queue, opened from the control bar.
    UpNext,
}

/// What the interface keeps for itself: what shows, and each page's state.
#[derive(Default)]
pub struct UiState {
    pub screen: Screen,
    pub home: library::Home,
    pub history: library::History,
    pub details: library::Details,
    pub playlists: playlists::State,
    /// Up next as last shown, with the queue's version it was made from.
    pub up_next: Option<(u64, Vec<queue::Row>)>,
    pub sources: sources::State,
    pub downloads: downloads::State,
    pub delete_file: delete_file::State,
    pub profiles: profiles::State,
    pub settings_page: settings::State,
    pub controller: controller_map::State,
    pub km: km_settings::State,
    pub bar: player::Bar,
    pub adjust: player::Adjust,
    pub tracks: player::Tracks,
    pub subtitle_search: Option<subtitle_search::Search>,
    pub subtitle_account: subtitle_search::Account,
    pub keyboard: keyboard::Keyboard,
    pub opening: opening::Opening,
    pub toast: Option<(String, std::time::Instant)>,
    /// This version can't use the library a newer one keeps: there is only
    /// the page asking to update.
    pub outdated: bool,
    /// The last run crashed: asks whether to send a report.
    pub crash: Option<crash::CrashPrompt>,
    /// The first start after an upgrade: what changed since the version
    /// run before.
    pub whats_new: Option<crate::whats_new::WhatsNew>,
    /// Send diagnostics, from Settings › About.
    pub diagnostics: Option<diagnostics::Form>,
}

impl UiState {
    /// Tab `s` pressed: back where it was left, or to its top when it is
    /// the tab showing. What was being done rather than where (choosing a
    /// playlist, typing a PIN) closes either way.
    pub fn press_tab(&mut self, s: Screen) {
        self.playlists.picking = None;
        self.sources.pin_form = None;
        self.diagnostics = None;
        self.km.listening = None;
        if self.screen == s {
            self.close_details_on(s);
            match s {
                Screen::Playlists => self.playlists.leave(),
                Screen::Sources => {
                    self.sources.leave();
                    self.sources.form = None;
                }
                _ => {}
            }
        }
        self.screen = s;
        // Read afresh, as they may have changed meanwhile.
        match s {
            Screen::Home => self.home.refresh(),
            Screen::Playlists => self.playlists.refresh(),
            _ => {}
        }
    }

    /// The video whose details page shows on the tab showing.
    pub fn details_here(&self) -> Option<MediaId> {
        self.details
            .open
            .filter(|(on, _)| *on == self.screen)
            .map(|(_, id)| id)
    }

    /// Opens video `id`'s details page on the tab showing.
    pub fn open_details(&mut self, id: MediaId) {
        self.details.open = Some((self.screen, id));
    }

    /// Closes the details page open on tab `s`, if any.
    pub fn close_details_on(&mut self, s: Screen) {
        self.details.open = self.details.open.filter(|(on, _)| *on != s);
    }

    /// Library changed: re-query on the next paint.
    pub fn invalidate(&mut self) {
        self.history.grid.results = None;
        self.home.rows = None;
        self.playlists.refresh();
        self.up_next = None;
        self.downloads.refresh();
        match self.sources.open.as_mut().map(|s| &mut s.page) {
            Some(SourcePage::Library(l)) => l.grid.results = None,
            Some(SourcePage::Downloads(d)) => d.reload(),
            _ => {}
        }
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), std::time::Instant::now()));
    }

    /// What the last toast says, until it has been up for 6 seconds.
    pub fn current_toast(&self) -> Option<&str> {
        self.toast
            .as_ref()
            .filter(|(_, t)| t.elapsed().as_secs_f32() < 6.0)
            .map(|(s, _)| s.as_str())
    }

    /// A toast with more to read: it stays 5 seconds longer.
    pub fn long_toast(&mut self, text: impl Into<String>) {
        let from = std::time::Instant::now() + std::time::Duration::from_secs(5);
        self.toast = Some((text.into(), from));
    }

    /// Shows `view` under Sources, in place of what was open there.
    pub fn open_source_view(&mut self, view: SourceView) {
        self.close_details_on(Screen::Sources);
        self.sources.pin_form = None;
        self.sources.form = None;
        self.screen = Screen::Sources;
        self.sources.open = Some(view);
    }

    /// The pages of server `source`, under Sources and on Home.
    pub fn catalog_views(
        &mut self,
        source: &str,
    ) -> impl Iterator<Item = &mut catalog::CatalogView> {
        let opened = match &mut self.sources.open {
            Some(SourceView {
                source: s,
                page: SourcePage::Catalog(j),
                ..
            }) if s == source => Some(j),
            _ => None,
        };
        let home = self
            .home
            .server
            .as_mut()
            .filter(|h| h.source == source)
            .map(|h| &mut h.view);
        opened.into_iter().chain(home)
    }
}

/// Everything a panel's UI may read or change.
pub struct View<'a> {
    pub state: &'a mut UiState,
    pub queue: &'a crate::playback::queue::Queue,
    pub folder_play_all: Option<folders::PlayAllStatus>,
    pub settings: &'a mut crate::settings::Settings,
    pub services: &'a crate::services::Services,
    pub thumbs: &'a mut thumbs::Thumbs,
    pub playback: Option<&'a crate::playback::Playback>,
    pub actions: &'a mut Vec<Action>,
    pub passthrough_available: bool,
    pub devices: &'a [fp_haptics::DeviceStatus],
    /// The headset's battery, where it has one.
    pub battery: Option<crate::platform::battery::Battery>,
    pub update: &'a UpdateStatus,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_with_filters_is_kept_as_it_was_left_and_folders_are_not() {
        let mut f = feeds::FeedView::new(fp_sources::SourceKind::HereSphere);
        f.search = "beach".into();
        f.scripted_only = true;
        f.filters_open = true;
        f.scanning = true;
        f.requested.insert("http://vr/1".into());
        f.details = Some(feeds::Details {
            url: "http://vr/1".into(),
            info: None,
            loading: true,
            error: None,
        });
        let mut s = UiState {
            screen: Screen::Sources,
            ..Default::default()
        };
        s.sources.open = Some(SourceView {
            source: "vr".into(),
            name: "VR".into(),
            page: SourcePage::Feed(f),
        });
        // From a scene's page, over the whole trail at once.
        s.press_tab(Screen::Sources);
        assert!(s.sources.open.is_none());
        let Some(SourcePage::Feed(f)) = s.sources.take_left("vr").map(|sv| sv.page) else {
            panic!("not kept")
        };
        assert!(f.search == "beach" && f.scripted_only);
        assert!(f.details.is_none() && !f.filters_open, "at its top");
        assert!(!f.scanning && f.requested.is_empty(), "asked for again");
        assert!(s.sources.take_left("vr").is_none());

        // Folders open at their top.
        s.sources.open = Some(SourceView {
            source: "nas".into(),
            name: "NAS".into(),
            page: SourcePage::Folders(Browse::default()),
        });
        assert!(s.sources.back().is_none());
        assert!(s.sources.open.is_none() && s.sources.take_left("nas").is_none());
    }

    #[test]
    fn a_servers_answers_go_to_the_page_that_asked_on_home_or_under_sources() {
        use crate::services::catalog::{Load, Loaded};
        use catalog::{Body, CatalogView};
        let mut s = UiState {
            home: library::Home {
                server: Some(library::HomeServer {
                    source: "jf".into(),
                    view: CatalogView::new(1),
                    stale: false,
                }),
                rows: None,
            },
            ..Default::default()
        };
        s.open_source_view(SourceView {
            source: "jf".into(),
            name: "Jellyfin".into(),
            page: SourcePage::Catalog(CatalogView::new(2)),
        });
        let mut ask = |seq, request, load| {
            s.catalog_views("jf")
                .find_map(|j| j.begin_request(seq, request, &load))
        };
        assert_eq!(ask(1, 3, Load::Front { retry: false }), Some(3));
        assert_eq!(ask(2, 4, Load::Home), Some(4));
        let answer = Loaded::Home(fp_sources::CatalogHome::default());
        let page = s.catalog_views("jf").find(|j| j.awaits(3)).unwrap();
        page.loaded(3, Ok(answer));
        let answered =
            |j: &CatalogView| matches!(&j.pages[0].body, Body::Home { home, .. } if home.is_some());
        assert_eq!(
            s.catalog_views("jf")
                .map(|j| answered(j))
                .collect::<Vec<_>>(),
            [false, true],
            "Home's alone"
        );
        assert_eq!(s.catalog_views("plex").count(), 0);

        // Its rows stay until newer ones come.
        s.press_tab(Screen::Home);
        let home = s.home.server.as_ref().unwrap();
        assert!(home.stale && answered(&home.view));
    }

    #[test]
    fn tabs_keep_their_place_and_pressed_again_go_to_their_top() {
        let mut s = UiState {
            screen: Screen::Sources,
            ..Default::default()
        };
        s.sources.open = Some(SourceView {
            source: "nas".into(),
            name: "NAS".into(),
            page: SourcePage::Folders(Browse::default()),
        });
        s.sources.pin_form = Some(PinForm::default());
        s.press_tab(Screen::Settings);
        assert!(s.sources.pin_form.is_none(), "a PIN being typed closes");
        s.press_tab(Screen::Sources);
        assert!(s.sources.open.is_some(), "back in the source");
        s.press_tab(Screen::Sources);
        assert!(s.sources.open.is_none(), "the list of sources");

        s.press_tab(Screen::History);
        s.open_details(MediaId(7));
        s.press_tab(Screen::Home);
        assert_eq!(s.details_here(), None, "History's, not Home's");
        s.press_tab(Screen::History);
        assert_eq!(s.details_here(), Some(MediaId(7)));
        s.press_tab(Screen::History);
        assert_eq!(s.details.open, None);

        s.press_tab(Screen::Playlists);
        s.playlists.open = Some(PlaylistId(3));
        s.press_tab(Screen::Home);
        s.press_tab(Screen::Playlists);
        assert_eq!(s.playlists.open, Some(PlaylistId(3)));
        s.press_tab(Screen::Playlists);
        assert_eq!(s.playlists.open, None);
    }
}
