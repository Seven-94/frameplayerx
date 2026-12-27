//! Cards and USB drives being put in and taken out.

use super::App;
use crate::jobs::Jobs;
use crate::platform::drives;
use crate::services::REMOVABLE_SOURCE;
use fp_core::volume::Volume;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const CHECK_EVERY: Duration = Duration::from_secs(3);

pub(super) struct Drives {
    /// Those seen at the last check, and when that was.
    mounted: Vec<Volume>,
    checked: Option<Instant>,
    /// Those FramePlayerX has tried to mount since they were put in.
    tried: Vec<String>,
    /// How mounting a device went.
    mounting: Jobs<(String, Result<PathBuf, String>)>,
}

enum Change {
    In(Volume),
    Out,
}

impl Drives {
    pub(super) fn new() -> Self {
        Self {
            mounted: drives::removable_mounts(),
            checked: None,
            tried: Vec::new(),
            mounting: Jobs::new(),
        }
    }

    /// Mounts cards and drives SteamOS leaves unmounted (exFAT/FAT/NTFS
    /// microSD cards, any USB drive), once each time they are put in.
    fn mount(&mut self) {
        let unmounted = drives::unmounted_drives();
        // Forget drives that were taken out (or mounted), so they are tried
        // again when put in again.
        self.tried
            .retain(|d| unmounted.iter().any(|u| &u.device == d));
        for d in unmounted {
            if self.tried.contains(&d.device) {
                continue;
            }
            log::info!("mounting /dev/{} ({})", d.device, d.fs_type);
            self.tried.push(d.device.clone());
            self.mounting.spawn("mount", move || {
                let r = drives::mount_drive(&d);
                (d.device, r)
            });
        }
    }

    /// What has changed since the last check, looking now and then.
    fn check(&mut self) -> Option<Change> {
        if self.checked.is_some_and(|at| at.elapsed() < CHECK_EVERY) {
            return None;
        }
        self.checked = Some(Instant::now());
        self.mount();
        let now = drives::refresh_mounts();
        if now == self.mounted {
            return None;
        }
        let new = now.iter().find(|m| !self.mounted.contains(m)).cloned();
        self.mounted = now;
        Some(new.map_or(Change::Out, Change::In))
    }
}

impl App {
    /// Notices microSD cards and USB drives being put in or taken out.
    pub(super) fn check_drives(&mut self) {
        for (device, mounted) in self.drives.mounting.poll() {
            match mounted {
                // The check below announces the new drive.
                Ok(p) => log::info!("mounted /dev/{device} at {}", p.display()),
                Err(e) => {
                    log::warn!("mounting /dev/{device}: {e}");
                    self.ui.toast(tr!("drive-mount-failed", error = e));
                }
            }
        }
        match self.drives.check() {
            None => return,
            Some(Change::In(m)) => {
                let name = m.name();
                log::info!("drive mounted: {}", m.mount.display());
                self.ui.toast(tr!("drive-found", name = name.as_str()));
                self.scan_libraries(|l| l.card.is_some(), false, false);
            }
            Some(Change::Out) => log::info!("a drive was removed"),
        }
        self.ui.invalidate();
        if let Some(b) = self
            .ui
            .sources
            .folder_mut()
            .filter(|b| b.source == REMOVABLE_SOURCE)
        {
            let loc = b.location.clone();
            self.browse(REMOVABLE_SOURCE.into(), loc);
        }
    }
}
