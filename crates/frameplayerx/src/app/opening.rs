//! Opening videos off the frame loop, and opening the one playing again
//! from where it is for another quality, track or decoder.

use super::{App, Job};
use crate::playback::{self, Kept, OpenRequest, Opened, Playback, Quality};
use std::time::{Duration, Instant};

/// How long a video may take to open before the app gives up on it. A
/// server that never sends a frame (a live transcode it can't keep up with)
/// would otherwise leave "Opening …" up for good.
const OPEN_TIMEOUT: Duration = Duration::from_secs(45);

/// How long Free decoder automatically waits to do so again. Steam's browser
/// stops using the GPU once its GPU process has ended three times, and
/// forgets one every five minutes (Chromium's `gpu_process_host.cc`).
const FREE_DECODER_REST: Duration = Duration::from_secs(6 * 60);

/// The video being opened, or opened last.
pub(super) struct Opening {
    /// Counts the videos asked for: one that opens after another was, or
    /// after the app gave up on it, is closed.
    seq: u64,
    pub(super) asked: Instant,
    /// It replaces one watched with the controls hidden, so they stay
    /// hidden.
    pub(super) hidden: bool,
    then: Then,
}

/// What is different about a video once it opens again as it played.
#[derive(Default)]
struct Then {
    kept: Option<Kept>,
    /// The audio and subtitles picker stays open.
    tracks_open: bool,
    /// It was to try the hardware decoder once more: says so if it now
    /// plays in hardware.
    retried_decoder: bool,
    /// It followed Free decoder: says how that went, and doesn't offer it
    /// again if the video still fell back.
    freed_decoder: bool,
}

impl Opening {
    pub(super) fn new() -> Self {
        Self {
            seq: 0,
            asked: Instant::now(),
            hidden: false,
            then: Then::default(),
        }
    }

    /// Which of the videos asked for is the latest: tells the one open from
    /// those before it.
    pub(super) fn seq(&self) -> u64 {
        self.seq
    }

    fn begin(&mut self, hidden: bool, then: Then) -> u64 {
        *self = Self {
            seq: self.seq + 1,
            asked: Instant::now(),
            hidden,
            then,
        };
        self.seq
    }

    /// Nobody waits for the video opening any more.
    pub(super) fn drop_it(&mut self) {
        self.seq += 1;
        self.then = Then::default();
    }
}

impl App {
    pub(super) fn open_request(&mut self, req: OpenRequest) {
        self.open_then(req, Then::default());
    }

    fn open_then(&mut self, mut req: OpenRequest, then: Then) {
        // A file on a card goes by the card's ID, as the library has it.
        req.location = fp_core::volume::stable(&req.location).into_owned();
        if let Some(e) = req.entry.as_mut() {
            e.location = fp_core::volume::stable(&e.location).into_owned();
        }
        self.cast_opens(&mut req);
        if let Some(source) = self.locked_source_of(&req) {
            let name = self.source_name(&source);
            self.ui.toast(tr!("source-is-locked", name = name));
            self.ask_pin(&source);
            self.cast_opened(false);
            return;
        }
        self.close_subtitle_search();
        // A second Next while the first video still opens keeps the controls
        // hidden too.
        let hidden = !self.ui_visible
            && (self.playback.is_some()
                || (self.opening.hidden && self.ui.opening.title.is_some()));
        // Close the current video first: it holds a hardware decoder session,
        // and with Steam holding others the new video could not get one, fell
        // back to software and stuttered ("Hardware decoder busy"). It
        // closes on a thread of its own; the open job waits for it.
        if let Some(p) = self.playback.take() {
            self.close_video(p);
            if let Some(h) = self.services.haptics() {
                h.clear();
            }
            self.ui.invalidate();
        }
        let seq = self.opening.begin(hidden, then);
        let lib = self.services.library.clone();
        let opener = self.services.opener.clone();
        let settings = self.settings.clone();
        let reports = self.services.watch.clone();
        self.ui.opening.title = Some(req.shown_title());
        self.ui.opening.error = None;
        self.services.set_worker_busy(true);
        self.jobs.spawn("open", move || {
            let opened = playback::open(req, &opener, &lib, &settings, &reports);
            Job::Opened(seq, Box::new(opened))
        });
    }

    /// A video finished opening; one asked for before the latest is closed.
    pub(super) fn opened(&mut self, seq: u64, r: Result<Opened, String>) {
        if let Ok(o) = &r {
            for was in &o.were {
                self.queue.follow(was, &o.playback.request);
            }
        }
        if seq != self.opening.seq {
            if let Ok(o) = r {
                o.playback.close(&self.services.library);
            }
            return;
        }
        self.ui.opening.title = None;
        let then = std::mem::take(&mut self.opening.then);
        match r {
            // Its source was locked while it opened.
            Ok(o) if self.locked_source_of(&o.playback.request).is_some() => {
                o.playback.close(&self.services.library);
                self.cast_opened(false);
            }
            Ok(mut o) => {
                if then.retried_decoder && o.playback.player.stats().hardware {
                    self.ui.toast(tr!("toast-decoder-started"));
                }
                if then.freed_decoder {
                    o.playback.after_free_decoder = true;
                    if o.playback.player.stats().hardware {
                        self.ui.toast(tr!("toast-decoder-freed-playing"));
                    } else {
                        o.playback
                            .suppress_free_decoder(self.settings.hardware_decoding);
                        self.ui.toast(tr!("toast-decoder-not-freed"));
                    }
                }
                if let Some(old) = self.playback.take() {
                    self.close_video(old);
                }
                if let Some(h) = self.services.haptics() {
                    h.load(o.scripts);
                }
                self.playback = Some(o.playback);
                self.perf.new_video();
                if let Some(p) = &mut self.playback {
                    p.place_flat(self.placement.offsets.main[0]);
                    if let Some(kept) = then.kept {
                        p.keep(kept);
                    }
                }
                self.ui.opening.error = None;
                self.ui.adjust.open = false;
                self.ui.tracks.open = then.tracks_open;
                // An earlier open or autoplay can complete during a scan.
                // Keep the scan controls visible.
                self.show_browser = self
                    .folder_play_all
                    .as_ref()
                    .is_some_and(|scan| scan.status().is_some());
                if !self.opening.hidden {
                    self.ui_visible = true;
                }
                if self.headset_off {
                    self.pause_unwatched();
                }
                self.cast_opened(true);
                self.activity.note();
                self.subs.new_video();
                self.ui.invalidate();
                self.find_next_episode();
                self.note_what_plays();
            }
            Err(e) => {
                log::warn!("open failed: {e}");
                self.cast_opened(false);
                self.ui.opening.error = Some(e);
            }
        }
    }

    /// Gives up on a video that has been opening for [`OPEN_TIMEOUT`]: says
    /// so, and closes it if it opens after all (its answer is stale then).
    pub(super) fn give_up_slow_open(&mut self) {
        if self.ui.opening.title.is_none() || self.opening.asked.elapsed() < OPEN_TIMEOUT {
            return;
        }
        let title = self.ui.opening.title.take().unwrap_or_default();
        log::warn!(
            "gave up opening {} after {} s",
            if self.cast.opening {
                "a cast video"
            } else {
                &title
            },
            OPEN_TIMEOUT.as_secs()
        );
        self.opening.drop_it();
        self.cast.stop_opening();
        self.cast_opened(false);
        let seconds = OPEN_TIMEOUT.as_secs();
        self.ui.opening.error = Some(tr!(
            "open-timeout",
            title = title.as_str(),
            seconds = seconds
        ));
        self.ui.invalidate();
    }

    /// Notes what the video now open is known by wherever its file goes,
    /// while the file is surely there.
    fn note_what_plays(&self) {
        let Some((id, p)) = self
            .playback
            .as_ref()
            .filter(|p| !p.downloaded)
            .and_then(|p| Some((p.record_id?, p)))
        else {
            return;
        };
        let (opener, library) = (self.services.opener.clone(), self.services.library.clone());
        let entry = p.request.entry.clone();
        self.jobs.spawn("note", move || {
            crate::services::prober::background();
            crate::services::follow::note(&opener, &library, id, entry.as_ref());
            Job::Done
        });
    }

    /// Asks the server for the series' next episode after an episode
    /// opened on its own, or reached from one, for Up next.
    fn find_next_episode(&mut self) {
        let Some(p) = self
            .playback
            .as_ref()
            .filter(|_| self.queue.wants_next_episode())
        else {
            return;
        };
        let Some(source_id) = p.request.source_id.clone() else {
            return;
        };
        let Some(src) = self.services.opener.source(&source_id) else {
            return;
        };
        let location = p.request.location.clone();
        let seq = self.opening.seq;
        self.jobs.spawn("next-episode", move || {
            let next = src.as_catalog().and_then(|catalog| {
                let id = catalog.id_of(&location)?;
                fp_sources::catalog::next_episode(catalog, &id)
                    .inspect_err(|e| log::info!("next episode after {id}: {e}"))
                    .ok()
                    .flatten()
            });
            Job::NextEpisode(
                seq,
                next.map(|item| Box::new(OpenRequest::of_item(&source_id, &item, false))),
            )
        });
    }

    /// Opens the video playing again from where it is.
    pub(super) fn reopen(&mut self) {
        self.reopen_from_here(Then::default());
    }

    fn reopen_from_here(&mut self, then: Then) {
        let Some(p) = &self.playback else {
            return;
        };
        let req = OpenRequest {
            picked: p.picked.clone(),
            ..p.request_from_here()
        };
        self.reopen_then(req, then);
    }

    /// Opens the video playing again as `req`, going on as the viewer has it
    /// ([`Kept`]).
    pub(super) fn reopen_as(&mut self, req: OpenRequest) {
        self.reopen_then(req, Then::default());
    }

    /// [`Self::reopen_as`], with the audio and subtitles picker open.
    pub(super) fn reopen_with_tracks(&mut self, req: OpenRequest) {
        self.reopen_then(
            req,
            Then {
                tracks_open: true,
                ..Then::default()
            },
        );
    }

    fn reopen_then(&mut self, req: OpenRequest, then: Then) {
        let kept = self.playback.as_ref().map(Playback::kept);
        self.open_then(req, Then { kept, ..then });
    }

    /// Plays video stream `stream` of the file from where it is, and keeps
    /// it as this video's pick. The file opens again for it: another track
    /// can have another codec, size and 3D format.
    pub(super) fn play_video_track(&mut self, stream: usize) {
        let Some(p) = &mut self.playback else {
            return;
        };
        if p.transcoding.is_some() || p.player.info().video == Some(stream) {
            return;
        }
        p.picked.video = Some(stream);
        p.save_tracks(&self.services.library);
        self.reopen();
    }

    pub(super) fn play_source_track(
        &mut self,
        audio: Option<String>,
        subtitle: Option<Option<String>>,
    ) {
        let Some(p) = &mut self.playback else { return };
        if p.transcoding.is_none() || p.source_tracks.is_empty() {
            return;
        }
        // Kept for when this video next opens, as a pick in the player is.
        if let Some(id) = &audio {
            p.picked.audio = p
                .source_tracks
                .iter()
                .find(|t| !t.subtitle && t.id == *id)
                .and_then(|t| t.index);
        }
        if let Some(subtitle) = &subtitle {
            self.subtitle_search.selection += 1;
            p.picked.subtitles =
                playback::picked_source_subtitles(subtitle.as_deref(), &p.source_tracks);
        }
        p.save_tracks(&self.services.library);
        let mut req = p.request_from_here();
        if let Some(audio) = audio {
            req.source_audio = Some(audio);
        }
        if let Some(subtitle) = subtitle {
            req.source_subtitle = Some(subtitle.unwrap_or_else(|| "0".into()));
        }
        self.reopen_as(req);
    }

    /// Opens the video playing again from where it is, as `quality`.
    pub(super) fn play_quality(&mut self, quality: Quality) {
        let Some(p) = &self.playback else {
            return;
        };
        let transcode = match &quality {
            Quality::Transcode(id) => Some(id.clone()),
            _ => None,
        };
        if p.request.quality == quality && p.request.transcode == transcode {
            return;
        }
        let req = OpenRequest {
            quality,
            transcode,
            ..p.request_from_here()
        };
        self.reopen_as(req);
    }

    /// Opens the video playing again from where it is, to try the hardware
    /// decoder once more after it failed to start.
    pub(super) fn retry_hardware_decoder(&mut self) {
        self.reopen_from_here(Then {
            retried_decoder: true,
            ..Then::default()
        });
    }

    /// Ends Steam's browser helpers holding the hardware decoder off the
    /// frame loop, then reopens the video in hardware.
    pub(super) fn free_decoder(&mut self) {
        if self.ui.bar.freeing_decoder {
            return;
        }
        self.ui.bar.freeing_decoder = true;
        self.decoder_freed_at = Some(Instant::now());
        self.repaint_all();
        self.jobs.spawn("free-decoder", || {
            Job::DecoderFreed(fp_media::free_steam_browser_decoder().map_err(|e| e.to_string()))
        });
    }

    /// With Free decoder automatically on, does so as soon as the button
    /// shows, unless the helpers were ended moments ago: then it stays, to
    /// be pressed.
    pub(super) fn free_decoder_unasked(&mut self) {
        let lately = self
            .decoder_freed_at
            .is_some_and(|at| at.elapsed() < FREE_DECODER_REST);
        if self.settings.free_decoder
            && self
                .playback
                .as_mut()
                .is_some_and(Playback::take_free_offer)
            && !lately
        {
            self.free_decoder();
        }
    }

    pub(super) fn decoder_freed(&mut self, result: Result<usize, String>) {
        self.ui.bar.freeing_decoder = false;
        self.repaint_all();
        match result {
            Ok(_) => {
                if self
                    .playback
                    .as_ref()
                    .is_some_and(|p| !p.player.stats().hardware)
                {
                    self.reopen_from_here(Then {
                        freed_decoder: true,
                        ..Then::default()
                    });
                } else if self.ui.opening.title.is_none() {
                    self.ui.toast(tr!("toast-decoder-freed"));
                }
            }
            Err(e) => {
                log::warn!("freeing the hardware decoder: {e}");
                if let Some(p) = &mut self.playback {
                    p.suppress_free_decoder(self.settings.hardware_decoding);
                }
                self.ui.toast(tr!("toast-decoder-not-freed"));
            }
        }
    }
}
