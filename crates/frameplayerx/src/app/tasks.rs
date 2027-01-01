//! Background work's results, handed to what asked for them.

use super::*;
use crate::services::OpenError;
use crate::ui::QueueAction;

pub(super) type PlexLink = Option<(
    fp_sources::plex::auth::PlexCredentials,
    Vec<fp_sources::plex::auth::PlexResource>,
    Vec<fp_sources::plex::auth::PlexHomeUser>,
)>;

/// A Plex Home member's sign-in and servers, or what went wrong, and
/// whether that was their PIN.
pub(super) type PlexSwitch = Result<
    (
        fp_sources::plex::auth::PlexCredentials,
        Vec<fp_sources::plex::auth::PlexResource>,
    ),
    (String, bool),
>;

pub(super) enum Job {
    Opened(u64, Box<Result<Opened, OpenError>>),
    Listed {
        source: String,
        location: Option<String>,
        result: Result<Vec<fp_core::source::Entry>, String>,
        new_key: Option<ui::ServerKey>,
        notice: Option<String>,
    },
    /// How far scanning library or share `source` got.
    ScanStatus {
        source: String,
        status: String,
    },
    /// Library `source` scanned; `told`: someone asked, so say how it went.
    ScanDone {
        source: String,
        result: Result<fp_library::ScanReport, String>,
        told: bool,
    },
    /// Share `source` scanned, or why not to its end, with the key its SFTP
    /// server shows in place of the trusted one; `stop`: the scan's flag to
    /// give up. `told` as for [`Job::ScanDone`].
    ShareScanned {
        source: String,
        stop: Arc<AtomicBool>,
        result: Result<fp_library::ScanReport, (String, Option<ui::ServerKey>)>,
        told: bool,
    },
    Catalog {
        source: String,
        seq: u64,
        result: Box<Result<crate::services::catalog::Loaded, String>>,
    },
    /// What was marked as watched is in this device's history.
    Watched,
    /// The videos a server grid's Play all fetched, for Up next, played
    /// from the one at `.1`.
    PlayAll(Result<(Vec<OpenRequest>, usize), String>),
    /// The next episode of the series of the video opened `seq`th, if it
    /// has one, for Up next.
    NextEpisode(u64, Option<Box<OpenRequest>>),
    /// A folder tree's queue, identified by the cancellation flag of its scan.
    FolderPlayAll {
        cancel: Arc<AtomicBool>,
        result: folder_play_all::Found,
    },
    FolderPlayAllLarge(Arc<AtomicBool>),
    /// A scene feed's listing; `cached`: the one saved last time, shown
    /// while the server answers.
    FeedLibrary {
        source: String,
        result: Result<fp_sources::FeedLibrary, String>,
        cached: bool,
    },
    /// A HereSphere scan, after its listing (`None`: the server has none).
    FeedScan {
        source: String,
        scenes: Option<Vec<fp_sources::FeedScene>>,
    },
    /// A scene's details: for its page (`full`, with media) or a card.
    FeedScene {
        source: String,
        url: String,
        full: bool,
        result: Box<Result<fp_sources::SceneInfo, String>>,
    },
    /// Whether a file may be deleted, as its server answered; `None` when
    /// it couldn't be asked.
    DeleteCheck {
        source_id: Option<String>,
        location: String,
        allowed: Option<bool>,
    },
    /// A file deleted, or why it couldn't be; `playing` when it was the
    /// video playing, closed for the delete.
    Deleted {
        target: ui::DeleteTarget,
        playing: bool,
        result: Result<(), String>,
    },
    /// Whether a video may be downloaded, as its server answered; `None`
    /// when it couldn't be asked.
    DownloadCheck {
        source_id: String,
        location: String,
        allowed: Option<bool>,
    },
    /// Downloads noted, for the downloads to take in turn, or why not.
    DownloadsAdded {
        locations: Vec<String>,
        title: String,
        result: Result<(), String>,
    },
    Toast(String),
    /// Nothing to show (a server took a change).
    Done,
    Dlna(Result<Vec<fp_sources::DlnaDevice>, String>),
    /// A device connected, with the haptics generation it was started in.
    Device(
        crate::settings::HapticDeviceConfig,
        u64,
        fp_haptics::Result<Box<dyn fp_haptics::Device>>,
    ),
    /// Whether an add-on's source can work, for the form that asked.
    AddOnChecked(u64, fp_sources::SourceConfig, Result<(), String>),
    /// The answer to pairing code request number `.0`.
    QuickConnectInitiated(u64, Result<fp_sources::QuickConnectState, String>),
    /// The answer to a poll with secret `.0`.
    QuickConnectPolled(String, fp_sources::Result<Option<(String, String)>>),
    /// Whether the server of an NFS source being added, or saved when
    /// `.2`, exports `/`.
    NfsRootChecked(Box<fp_sources::NfsConfig>, Result<bool, String>, bool),
    PlexInitiated(u64, Result<fp_sources::plex::auth::PlexPin, String>),
    PlexPolled(u64, Box<Result<PlexLink, String>>),
    PlexHomeSwitched(u64, usize, Box<PlexSwitch>),
    /// A media server account's picture to choose from, if it has one.
    AccountPicture(Option<ui::profiles::AccountPicture>),
    /// A source's account picture for a profile (`None` for the first).
    ProfilePicture {
        profile: Option<String>,
        source: String,
        name: String,
        result: Result<Option<Vec<u8>>, String>,
    },
    PlexConnected(u64, Box<Result<fp_sources::PlexConfig, String>>),
    /// The last run crashed: the report the user may send.
    CrashReport(Box<crate::crash::Report>),
    CrashSent(Result<(), String>),
    DiagnosticsGathered(Box<crate::crash::Diagnostics>),
    /// Sent, with the number the relay gave it.
    DiagnosticsSent(Result<Option<u64>, String>),
    /// Steam was asked to open a web page.
    WebPageOpened(Result<(), String>),
    /// Steam's browser helpers holding the hardware decoder were ended, or
    /// why they couldn't be.
    DecoderFreed(Result<usize, String>),
    SubtitleSearch(Box<subtitle_search::Job>),
    /// A subtitle file read for a particular playback and selection.
    Subtitles {
        seq: u64,
        selection: u64,
        search: Option<u64>,
        location: String,
        result: Result<fp_media::subtitle::Subtitles, String>,
    },
}

impl App {
    /// Takes in finished background work and the metadata worker's progress.
    pub(super) fn poll_jobs(&mut self) {
        self.check_folder_play_all();
        self.services.poll_source_updates();
        for job in self.jobs.poll() {
            self.on_job(job);
        }
        self.updates.poll();
        self.poll_worker();
        self.poll_downloads();
    }

    fn on_job(&mut self, job: Job) {
        match job {
            Job::Opened(seq, r) => self.opened(seq, *r),
            Job::Listed {
                source,
                location,
                result,
                new_key,
                notice,
            } => self.listed(&source, location.as_deref(), result, new_key, notice),
            Job::ScanStatus { source, status } => {
                if let Some(s) = self.ui.sources.scans.get_mut(&source) {
                    *s = status;
                }
                // Listing a share can take a while: what is found shows.
                if self.share_scans.contains_key(&source)
                    && let Some(l) = self.ui.sources.library_page(&source)
                {
                    l.grid.results = None;
                }
            }
            Job::ScanDone {
                source,
                result,
                told,
            } => self.scanned(&source, result, told),
            Job::ShareScanned {
                source,
                stop,
                result,
                told,
            } => self.share_scanned(&source, &stop, result, told),
            Job::Catalog {
                source,
                seq,
                result,
            } => {
                if let Some(j) = self.ui.catalog_views(&source).find(|j| j.awaits(seq)) {
                    j.loaded(seq, *result);
                }
            }
            Job::Watched => {
                self.ui.invalidate();
                self.refresh_source();
            }
            Job::NextEpisode(seq, req) => {
                if let Some(req) = req.filter(|_| seq == self.opening.seq()) {
                    self.queue.add_next_episode(*req);
                }
            }
            Job::PlayAll(result) => match result {
                Ok((reqs, from)) if !reqs.is_empty() => {
                    self.apply(QueueAction::PlayAll(reqs, from));
                }
                Ok(_) => self.ui.toast(tr!("toast-nothing-to-play")),
                Err(e) => self.ui.toast(e),
            },
            Job::FolderPlayAll { cancel, result } => {
                self.folder_play_all_done(&cancel, result);
            }
            Job::FolderPlayAllLarge(cancel) => self.folder_play_all_large(&cancel),
            Job::FeedLibrary {
                source,
                result,
                cached,
            } => {
                if let Some(f) = self.ui.sources.feed_page(&source) {
                    f.loaded(result, cached);
                }
            }
            Job::FeedScan { source, scenes } => {
                if let Some(f) = self.ui.sources.feed_page(&source) {
                    f.scanned(scenes);
                }
            }
            Job::FeedScene {
                source,
                url,
                full,
                result,
            } => self.feed_scene_loaded(&source, &url, full, *result),
            Job::DeleteCheck {
                source_id,
                location,
                allowed,
            } => {
                let check = match allowed {
                    Some(allowed) => ui::ServerCheck::Answered(allowed),
                    None => ui::ServerCheck::Failed(Instant::now()),
                };
                self.ui
                    .delete_file
                    .checks
                    .insert((source_id, location), check);
                self.panels[MAIN].request_repaint();
            }
            Job::Deleted {
                target,
                playing,
                result,
            } => self.deleted(target, playing, result),
            Job::DownloadCheck {
                source_id,
                location,
                allowed,
            } => {
                let check = match allowed {
                    Some(allowed) => ui::ServerCheck::Answered(allowed),
                    None => ui::ServerCheck::Failed(Instant::now()),
                };
                self.ui
                    .downloads
                    .checks
                    .insert((source_id, location), check);
                self.panels[MAIN].request_repaint();
            }
            Job::DownloadsAdded {
                locations,
                title,
                result,
            } => self.downloads_added(&locations, title, result),
            Job::Toast(t) => self.ui.toast(t),
            Job::Done | Job::WebPageOpened(Ok(())) => {}
            Job::SubtitleSearch(job) => self.subtitle_search_finished(*job),
            Job::Subtitles {
                seq,
                selection,
                search,
                location,
                result,
            } => self.subtitle_file_finished(seq, selection, search, location, result),
            Job::Dlna(r) => {
                self.ui.sources.dlna_searching = false;
                match r {
                    Ok(d) => self.ui.sources.dlna_found = d,
                    Err(e) => self.ui.toast(tr!("dlna-search-failed", error = e)),
                }
            }
            Job::Device(cfg, generation, r) => self.device_connected(cfg, generation, r),
            Job::AddOnChecked(seq, cfg, r) => self.add_on_checked(seq, cfg, r),
            Job::QuickConnectInitiated(seq, r) => self.quick_connect_code(seq, r),
            Job::QuickConnectPolled(secret, r) => self.quick_connect_answer(&secret, r),
            Job::NfsRootChecked(c, r, saved) => self.nfs_root_checked(*c, r, saved),
            Job::PlexInitiated(generation, result) => self.plex_initiated(generation, result),
            Job::PlexPolled(generation, result) => self.plex_polled(generation, *result),
            Job::ProfilePicture {
                profile,
                source,
                name,
                result,
            } => self.profile_picture(profile, &source, &name, result),
            Job::AccountPicture(picture) => self.account_picture(picture),
            Job::PlexHomeSwitched(generation, user, result) => {
                self.plex_home_switched(generation, user, *result);
            }
            Job::PlexConnected(generation, result) => self.plex_connected(generation, *result),
            Job::CrashReport(report) => {
                self.ui.crash = Some(ui::crash::CrashPrompt::new(*report));
                self.show_browser = true;
                self.ui_visible = true;
            }
            Job::CrashSent(Ok(())) => {
                self.ui.crash = None;
                self.ui.toast(tr!("crash-sent"));
            }
            Job::CrashSent(Err(e)) => {
                if let Some(c) = &mut self.ui.crash {
                    c.sending = false;
                    c.error = Some(e);
                }
            }
            Job::DiagnosticsGathered(d) => self.diagnostics_gathered(*d),
            Job::DiagnosticsSent(r) => self.diagnostics_sent(r),
            Job::WebPageOpened(Err(e)) => {
                log::warn!("opening a web page: {e}");
                self.ui.toast(tr!("error-open-page", error = e));
            }
            Job::DecoderFreed(r) => self.decoder_freed(r),
        }
    }
}
