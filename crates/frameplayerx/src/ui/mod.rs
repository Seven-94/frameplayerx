//! The in-headset interface. The panels read the app's state and change only
//! the settings and what a page keeps for itself; anything else is returned
//! as an [`Action`] for the app to apply.

mod actions;
mod add_on_form;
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
pub mod path_picker;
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

pub use actions::{Action, Actions};
pub use add_on_form::Check as AddOnCheck;
pub use catalog::CatalogAction;
pub use controller_map::RemapSlot;
pub use delete_file::{DeleteAction, DeleteTarget, ServerCheck};
pub use diagnostics::ReportAction;
pub use downloads::DownloadAction;
pub use feeds::FeedAction;
pub use folders::{Browse, FolderAction, ServerKey};
use fp_library::MediaId;
pub use library::{FormatFilter, LibraryAction, LibraryGrid};
pub use player::{AdjustAction, PartMark, PlayerAction, TrackAction};
pub use playlists::{Picking, PlaylistAction};
pub use plex::PlexAction;
pub use profiles::ProfileAction;
pub use queue::QueueAction;
pub use settings::{RemoteAction, SettingsAction, SettingsTab, UpdateStatus};
pub use source_form::{QuickConnect, SourceForm, edit_form};
pub use source_pin::PinForm;
pub use sources::{SourceAction, SourcePage, SourceView};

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
    /// The VR controllers last seen.
    pub controllers: fp_xr::Controllers,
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
    /// Whose names a gamepad's and VR controllers' buttons go by.
    pub fn button_names(&self) -> crate::input::km_bindings::Names {
        crate::input::km_bindings::Names {
            pad: self.km.status.gamepad.unwrap_or_default(),
            controllers: self.controllers,
        }
    }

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
        self.details.queue_row = None;
    }

    /// Opens the details of video `id`, at `row` of Up next.
    pub fn open_queued_details(&mut self, id: MediaId, row: usize) {
        self.open_details(id);
        self.details.queue_row = Some(row);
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
    pub actions: &'a mut Actions,
    pub passthrough_available: bool,
    pub devices: &'a [fp_haptics::DeviceStatus],
    /// The headset's battery, where it has one.
    pub battery: Option<crate::platform::battery::Battery>,
    pub update: &'a UpdateStatus,
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_library::PlaylistId;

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
