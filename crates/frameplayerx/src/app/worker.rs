//! What the metadata worker, which reads the library's videos and makes
//! their thumbnails, has come up with.

use super::{App, MAIN};

impl App {
    /// Shows what the metadata worker made. A toast says so once when it has
    /// several videos to go through, not again when it goes on after playback.
    pub(super) fn poll_worker(&mut self) {
        let Some(rx) = &self.services.worker_events else {
            return;
        };
        let playing = self.playback.is_some() || self.ui.opening.title.is_some();
        for ev in rx.try_iter() {
            use fp_library::WorkerEvent as E;
            let (done, total) = match ev {
                E::Processed {
                    id,
                    done,
                    total,
                    thumbnail,
                    ..
                } => {
                    // Made again under the same name (another format, a
                    // changed file): the old picture must not stay.
                    if thumbnail
                        && let Ok(Some(r)) = self.services.library.get(id)
                        && let Some(p) = r.thumbnail
                    {
                        self.thumbs.forget(&p.display().to_string());
                    }
                    (done, total)
                }
                E::Failed { done, total, .. } => (done, total),
                E::ResumeThumbnail { .. } | E::ResumeThumbnailsDeleted(_) => {
                    self.ui.invalidate();
                    continue;
                }
                E::ThumbnailsMoved(_) => {
                    self.ui.invalidate();
                    self.thumbs.retry_failed();
                    continue;
                }
                E::Idle { processed, failed } => {
                    if processed + failed > 0 {
                        self.ui.invalidate();
                        self.thumbs.retry_failed();
                    }
                    if !playing {
                        self.worker_told = false;
                    }
                    continue;
                }
                E::Error(e) => {
                    log::warn!("metadata worker: {e}");
                    continue;
                }
                E::Started { .. } | E::Stopped => continue,
            };
            // Another message, such as a scan's, is read first.
            let free = self.ui.current_toast().is_none() && self.ui.opening.error.is_none();
            if !self.worker_told && !playing && free && done < total {
                self.worker_told = true;
                self.ui.toast(if self.settings.make_thumbnails {
                    tr!("toast-thumbnails", count = total)
                } else {
                    tr!("toast-reading-videos", count = total)
                });
                self.panels[MAIN].request_repaint();
            }
            if done % 12 == 0 || done == total {
                self.ui.invalidate();
                self.thumbs.retry_failed();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use fp_library::Library;

    #[test]
    fn thumbnails_are_announced_once_after_other_messages() {
        use fp_library::WorkerEvent as E;
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let library = Library::open_in_memory().expect("in-memory library");
        let mut app = App::new(settings, library);
        let (tx, rx) = std::sync::mpsc::channel();
        app.services.worker_events = Some(rx);
        // The toast after one more event, gone by the next. Told by its count
        // alone: other tests load languages meanwhile.
        let said = |app: &mut App, e: E| {
            tx.send(e).unwrap();
            app.poll_worker();
            let text = app.ui.toast.take().map(|(text, _)| text);
            text.map(|t| {
                if t.contains("40") {
                    "40 videos"
                } else {
                    "other"
                }
            })
        };
        let made = |done, total| E::Processed {
            id: fp_library::MediaId(1),
            done,
            total,
            thumbnail: true,
            warning: None,
        };
        let idle = || E::Idle {
            processed: 1,
            failed: 0,
        };
        let announced = Some("40 videos");

        assert_eq!(said(&mut app, made(1, 1)), None, "a single video");
        said(&mut app, idle());

        app.ui.toast("Films scanned");
        assert_eq!(said(&mut app, made(1, 40)), Some("other"));
        assert_eq!(said(&mut app, made(2, 40)), announced);
        assert_eq!(said(&mut app, made(3, 40)), None, "once");

        // A video opened meanwhile holds the worker off.
        app.ui.opening.title = Some("Film".into());
        said(&mut app, idle());
        app.ui.opening.title = None;
        assert_eq!(said(&mut app, made(1, 37)), None, "it goes on");

        said(&mut app, idle());
        assert_eq!(said(&mut app, made(1, 40)), announced, "more videos later");
    }
}
