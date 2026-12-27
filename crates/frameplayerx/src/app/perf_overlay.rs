//! The performance overlay: its panel, its sampler and what it shows.

use super::{FrameInput, panel};
use crate::perf::{Monitor, Readings, VideoNote};
use crate::playback::Playback;
use crate::settings::{Settings, UI_SCALES};
use crate::ui;
use crate::world::Panel;
use fp_media::PlayerState;
use fp_render::Renderer;
use std::time::Instant;

const PERF_WIDTH_M: f32 = 0.47;

pub(super) struct PerfOverlay {
    pub(super) panel: Panel,
    /// The sampler and the readings, while it shows.
    monitor: Option<Monitor>,
    readings: Option<Readings>,
    shown: ui::perf::Overlay,
}

impl PerfOverlay {
    pub(super) fn new() -> Self {
        Self {
            panel: perf_panel(),
            monitor: None,
            readings: None,
            shown: Default::default(),
        }
    }

    /// Another video opened: its counts start again.
    pub(super) fn new_video(&mut self) {
        if let Some(r) = &mut self.readings {
            r.new_video();
        }
    }

    /// The performance overlay while Settings › General turns it on, with new
    /// readings once a second. It paints what it last read, so painting for
    /// any other reason can't change a number.
    pub(super) fn update(
        &mut self,
        playback: Option<&Playback>,
        settings: &Settings,
        renderer: &mut Renderer,
        input: &FrameInput,
    ) {
        if !settings.perf_overlay {
            self.panel.visible = false;
            self.monitor = None;
            self.readings = None;
            return;
        }
        let sample = self.monitor.get_or_insert_with(Monitor::start).latest();
        let readings = self.readings.get_or_insert_with(Default::default);
        readings.frame(input.frame_ms, input.display_hz);
        let now = Instant::now();
        if readings.note_due(now) {
            let open = playback.map(|p| (p, p.player.stats(), p.player.net()));
            let note = open.as_ref().map(|(p, st, net)| VideoNote {
                serial: st.serial,
                playing: p.player.state() == PlayerState::Playing,
                shown: st.frames_shown,
                stutter: st.frames_dropped + st.stalls,
                net: net.as_ref().map(|n| {
                    (
                        n.bytes.load(std::sync::atomic::Ordering::Relaxed),
                        n.retries.load(std::sync::atomic::Ordering::Relaxed),
                    )
                }),
            });
            if readings.note(now, note) {
                let hardware = settings.hardware_decoding;
                self.shown = ui::perf::Overlay {
                    drawn: readings.drawn(),
                    display_hz: input.display_hz,
                    frame_ms: readings.frame_ms(),
                    video: open.as_ref().and_then(|(p, st, net)| {
                        perf_video(p, st, net.is_some(), readings, hardware)
                    }),
                    sample,
                };
                self.panel.request_repaint();
            }
        }
        self.panel.visible = true;
        if !self.panel.needs_paint() {
            return;
        }
        let shown = &self.shown;
        let mut card = None;
        let painted = self.panel.paint(renderer, input.time, |ctx| {
            card = Some(ui::perf::overlay(ctx, shown));
        });
        if let Err(e) = painted {
            log::error!("performance overlay: {e}");
        }
        self.panel.solid = card;
    }
}

/// Fine enough for the largest interface size, like the control bar.
fn perf_panel() -> Panel {
    let finest = *UI_SCALES.end();
    let px = ui::perf::PANEL_PTS.map(|n| (n as f32 * finest).round() as u32);
    let mut perf = panel(px, PERF_WIDTH_M, finest).growing();
    perf.display_only = true;
    perf
}

/// The overlay's rows for the open video; none without a picture.
fn perf_video(
    p: &Playback,
    st: &fp_media::Stats,
    on_network: bool,
    readings: &Readings,
    hardware_decoding: bool,
) -> Option<ui::perf::Video> {
    use ui::perf::VideoState;
    let v = p.player.info().video_stream()?;
    let (decoder, _) = ui::player::stream_info_labels(v, st, hardware_decoding);
    let state = match p.player.state() {
        PlayerState::Playing => VideoState::Playing(readings.video_fps()),
        PlayerState::Paused => VideoState::Paused,
        PlayerState::Buffering => VideoState::Buffering,
        PlayerState::Ended | PlayerState::Failed => VideoState::Ended,
    };
    let mb_s = readings.mb_per_s();
    Some(ui::perf::Video {
        state,
        film_fps: v.fps as f32,
        dropped: st.frames_dropped,
        stalls: st.stalls,
        stuttered: readings.stuttered(),
        decoder,
        buffer: (st.read_ahead.0 as f32, st.read_ahead.1 as f32),
        read_to_end: st.read_to_end,
        network: on_network.then(|| ui::perf::Network {
            mb_s,
            idle: (st.read_enough || st.read_to_end) && mb_s.is_none_or(|m| m < 0.05),
            retries: readings.retries(),
            retried: readings.retried(),
        }),
        last_jump: st.last_jump.map(|j| ui::perf::LastJump {
            skip: j.skip,
            picture_s: j.picture.as_secs_f32(),
            first_read_s: j.first_read.map(|d| d.as_secs_f32()),
        }),
    })
}
