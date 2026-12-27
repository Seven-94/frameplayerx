//! Newer versions of FramePlayerX: looking for one, downloading and
//! installing it, and What's New once it runs.

use super::App;
use crate::jobs::Jobs;
use crate::ui::UpdateStatus;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const THIS_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What is known of a newer version, and its download. It is the headset's,
/// not a profile's: it goes on from one profile's app to the next's.
#[derive(Default)]
pub(super) struct Updates {
    pub(super) status: UpdateStatus,
    found: Option<fp_updater::Update>,
    jobs: Jobs<News>,
    /// Counts checks, so one for a channel the user has since left is
    /// dropped.
    check: u64,
    /// The check made at start, which says when it finds a newer version,
    /// and what it says, waiting for the library panel to show.
    start_check: Option<u64>,
    notice: Option<String>,
}

enum News {
    /// The result of check number `.0`.
    Checked(u64, UpdateStatus, Option<Box<fp_updater::Update>>),
    /// Download and install progress.
    Install(UpdateStatus),
    OldCleared,
}

impl Updates {
    /// Nothing is under way or done, so a start looks for a newer version.
    pub(super) fn wants_check(&self) -> bool {
        matches!(self.status, UpdateStatus::Unknown | UpdateStatus::Failed(_))
    }

    pub(super) fn check(&mut self, channel: fp_updater::Channel) {
        self.status = UpdateStatus::Checking;
        self.found = None;
        self.check += 1;
        let seq = self.check;
        self.jobs.spawn("update-check", move || {
            match fp_updater::check_channel(THIS_VERSION, channel) {
                Ok(Some(u)) => News::Checked(
                    seq,
                    UpdateStatus::Available {
                        version: u.version.to_string(),
                        notes: u.notes.clone(),
                    },
                    Some(Box::new(u)),
                ),
                Ok(None) => News::Checked(seq, UpdateStatus::UpToDate, None),
                Err(fp_updater::Error::RateLimited { until }) => {
                    News::Checked(seq, UpdateStatus::Failed(rate_limited(until)), None)
                }
                Err(e) => News::Checked(seq, UpdateStatus::Failed(e.to_string()), None),
            }
        });
    }

    /// The same, with a notice of what it finds.
    pub(super) fn check_at_start(&mut self, channel: fp_updater::Channel) {
        self.check(channel);
        self.start_check = Some(self.check);
    }

    pub(super) fn install(&mut self) {
        let Some(u) = self.found.clone() else { return };
        let tx = self.jobs.sender();
        self.status = UpdateStatus::Downloading {
            done: 0,
            total: u.artifact.size,
        };
        self.jobs.spawn("update-install", move || {
            let mut last = Instant::now();
            let progress = |done, total| {
                if last.elapsed() > Duration::from_millis(250) {
                    last = Instant::now();
                    let _ = tx.send(News::Install(UpdateStatus::Downloading { done, total }));
                }
            };
            News::Install(match download_and_install(&u, progress) {
                Ok(version) => UpdateStatus::Installed { version },
                Err(e) => UpdateStatus::Failed(e),
            })
        });
    }

    /// Deletes the downloaded updates that are installed by now.
    pub(super) fn clear_old(&self) {
        let Ok(current) = fp_updater::Version::parse(THIS_VERSION) else {
            return;
        };
        self.jobs.spawn("update-cleanup", move || {
            match fp_updater::clear_downloads(&updates_dir(), &current) {
                Ok(0) => {}
                Ok(freed) => log::info!("updates: {} MB of old downloads deleted", freed >> 20),
                Err(e) => log::warn!("updates: old downloads stay: {e}"),
            }
            News::OldCleared
        });
    }

    /// Takes in what the checks and downloads have come up with.
    pub(super) fn poll(&mut self) {
        for news in self.jobs.poll() {
            match news {
                News::Checked(seq, status, found) if seq == self.check => {
                    if let UpdateStatus::Available { version, .. } = &status
                        && self.start_check == Some(seq)
                    {
                        self.notice = Some(tr!("update-notice", version = version.as_str()));
                    }
                    self.found = found.map(|u| *u);
                    self.status = status;
                }
                News::Install(status) => self.status = status,
                News::Checked(..) | News::OldCleared => {}
            }
        }
    }

    /// The newer version the check at start found, to be said once.
    pub(super) fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }
}

impl App {
    /// On start: what's new since the version run before, if this one is
    /// newer. `returning` is false on the first start, which has nothing
    /// to compare with. Nothing to show records this version at once.
    pub(crate) fn offer_whats_new(&mut self, returning: bool) {
        let Ok(current) = fp_updater::Version::parse(THIS_VERSION) else {
            return;
        };
        let seen = self.settings.seen_version.as_deref();
        let seen = seen.and_then(|s| fp_updater::Version::parse(s).ok());
        if seen
            .as_ref()
            .is_some_and(|s| current.cmp_precedence(s).is_le())
        {
            return;
        }
        self.ui.whats_new = returning
            .then(|| crate::whats_new::since(seen.as_ref(), &current))
            .flatten();
        if self.ui.whats_new.is_none() {
            self.settings.seen_version = Some(current.to_string());
        }
    }

    /// What's New was read: the next start compares with this version.
    pub(super) fn close_whats_new(&mut self) {
        if let Some(w) = self.ui.whats_new.take() {
            self.settings.seen_version = Some(w.to);
        }
    }
}

/// The version installed, or why it couldn't be.
fn download_and_install(
    u: &fp_updater::Update,
    progress: impl FnMut(u64, u64),
) -> Result<String, String> {
    let install = updatable_dir()?;
    let dir = updates_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let cancel = AtomicBool::new(false);
    let zip = fp_updater::download(u, &dir, progress, &cancel).map_err(|e| e.to_string())?;
    fp_updater::install::install_expecting(&zip, &install, &u.version)
        .map(|v| v.to_string())
        .map_err(|e| e.to_string())
}

/// Where updates are downloaded to.
fn updates_dir() -> std::path::PathBuf {
    fp_core::dirs::data_dir().join("updates")
}

/// The app's folder, unless it was unpacked where the app keeps its library:
/// an update would move that aside with the version before, and the next one
/// delete it. On Windows updates move single files.
fn updatable_dir() -> Result<std::path::PathBuf, String> {
    use fp_core::dirs::{cache_dir, config_dir, data_dir};
    let install = fp_updater::current_install_dir().map_err(|e| e.to_string())?;
    if !cfg!(windows) && is_one_of(&install, &[config_dir(), data_dir(), cache_dir()]) {
        let folder = install.display().to_string();
        return Err(tr!("settings-update-in-library", folder = folder));
    }
    Ok(install)
}

/// Whether `dir` is one of `others`, by whatever path.
fn is_one_of(dir: &std::path::Path, others: &[std::path::PathBuf]) -> bool {
    let real = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    others.iter().any(|other| real(other) == real(dir))
}

/// Why an update check couldn't be made: GitHub turned away this network,
/// until the local time it said.
fn rate_limited(until: Option<u64>) -> String {
    let time = until
        .and_then(|t| i64::try_from(t).ok())
        .filter(|&t| t > fp_core::time::unix_now())
        .map(crate::platform::clock::time_at)
        .filter(|time| !time.is_empty());
    match time {
        Some(time) => tr!("settings-update-rate-limited", time = time),
        None => tr!("settings-update-rate-limited-later").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_librarys_folder_is_known_by_whatever_path() {
        let dir = std::env::temp_dir().join(format!("fp-own-folder-{}", std::process::id()));
        let library = dir.join("frameplayerx");
        std::fs::create_dir_all(&library).unwrap();
        let own = [dir.join("missing"), library.clone()];
        assert!(is_one_of(&library, &own));
        assert!(is_one_of(&library.join("..").join("frameplayerx"), &own));
        assert!(!is_one_of(&dir, &own));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rate_limit_says_when_it_ends_by_the_headsets_clock() {
        let soon = fp_core::time::unix_now() + 600;
        let text = rate_limited(Some(soon as u64));
        assert!(
            text.contains(&crate::platform::clock::time_at(soon)),
            "{text}"
        );
        let later = tr!("settings-update-rate-limited-later");
        assert_eq!(rate_limited(None), later);
        assert_eq!(rate_limited(Some(1)), later, "already over");
    }
}
