//! How drawing went, in the log every ten seconds: the time each frame took
//! on the processor and the GPU, the eye tracker, and the open video.

use crate::perf::GpuWindow;
use crate::playback::Playback;
use fp_render::Renderer;
use fp_xr::XrSession;
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(10);

pub struct FrameLog {
    since: Instant,
    /// Render-thread time per frame (after xrWaitFrame): over ~9 ms the
    /// compositor starts synthesising frames.
    pub cpu_ms: Vec<f32>,
    pub gpu: GpuWindow,
    /// Each frame's gaze angle from where the head faces, when eye tracking
    /// gave one, and how many of those it tracked and were set aside.
    gaze_deg: Vec<f32>,
    gaze_tracked: usize,
    gaze_set_aside: usize,
}

impl FrameLog {
    pub fn new() -> FrameLog {
        FrameLog {
            since: Instant::now(),
            cpu_ms: Vec::new(),
            gpu: GpuWindow::default(),
            gaze_deg: Vec::new(),
            gaze_tracked: 0,
            gaze_set_aside: 0,
        }
    }

    pub fn gaze(&mut self, degrees: f32, tracked: bool, set_aside: bool) {
        self.gaze_deg.push(degrees);
        self.gaze_tracked += tracked as usize;
        self.gaze_set_aside += set_aside as usize;
    }

    pub fn write_when_due(
        &mut self,
        session: &mut XrSession,
        renderer: &mut Renderer,
        playback: Option<&Playback>,
    ) {
        if self.since.elapsed() <= EVERY || self.cpu_ms.is_empty() {
            return;
        }
        self.cpu_ms.sort_by(f32::total_cmp);
        let at = |q: f32| self.cpu_ms[((self.cpu_ms.len() - 1) as f32 * q) as usize];
        let slow = self.cpu_ms.iter().filter(|&&t| t > 9.0).count();
        log::info!(
            "frame CPU ms: median {:.1}, 95% {:.1}, max {:.1}; {slow} of {} over 9 ms",
            at(0.5),
            at(0.95),
            at(1.0),
            self.cpu_ms.len()
        );
        if let Some(line) = self.gpu.take_line() {
            log::info!("{line}");
        }
        log::info!("eye pictures {}", renderer.take_eye_frames());
        let skipped = session.take_skipped();
        if skipped != fp_xr::session::Skipped::default() {
            log::info!(
                "frames skipped by SteamVR: {} it said not to draw, {} without a head pose",
                skipped.told,
                skipped.no_pose
            );
        }
        if let Some(line) = renderer.focus_line() {
            log::info!("{line}");
        }
        if !self.gaze_deg.is_empty() {
            self.gaze_deg.sort_by(f32::total_cmp);
            let at = |q: f32| self.gaze_deg[((self.gaze_deg.len() - 1) as f32 * q) as usize];
            let n = self.gaze_deg.len();
            log::info!(
                "eye gaze in {}% of frames, from where the head faces: median {:.0}°, 95% {:.0}°, max {:.0}°; tracked {}%, set aside {}%",
                100 * n / self.cpu_ms.len(),
                at(0.5),
                at(0.95),
                at(1.0),
                100 * self.gaze_tracked / n,
                100 * self.gaze_set_aside / n
            );
            self.gaze_deg.clear();
            (self.gaze_tracked, self.gaze_set_aside) = (0, 0);
        }
        if let Some(pb) = playback {
            let st = pb.player.stats();
            let hdr = renderer
                .hdr_scene()
                .map(|(t, peak)| format!(", {t:?} scene peak {peak:.0} nits"))
                .unwrap_or_default();
            log::info!(
                "video {} ({}): {} shown, {} dropped, {} stalls, {} queued{hdr}",
                st.video_decoder,
                if st.hardware { "hardware" } else { "software" },
                st.frames_shown,
                st.frames_dropped,
                st.stalls,
                st.video_queue
            );
        }
        self.cpu_ms.clear();
        self.since = Instant::now();
    }
}
