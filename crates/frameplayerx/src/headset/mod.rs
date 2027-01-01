//! The app in the headset: the session with OpenXR, and the loop that shows
//! each frame.

mod frame_log;
mod layers;

use crate::app::{self, FrameInput};
use crate::cli::{Args, location};
use crate::input::gaze;
#[cfg(target_arch = "x86_64")]
use crate::platform::pc::window;
use crate::platform::{running, steamvr};
use crate::settings::Settings;
use crate::{Error, playback};
use fp_core::display::Display;
use fp_render::{Gpu, Renderer};
use fp_xr::{SessionEvent, XrContext, XrSession};
use frame_log::FrameLog;
use layers::QuadLayers;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Lets the hardware decoder do what `renderer` can show, on its GPU.
pub fn allow_hardware(renderer: &Renderer) {
    #[cfg(windows)]
    fp_media::set_decoder_gpu(renderer.gpu().luid);
    #[cfg(target_arch = "x86_64")]
    fp_media::set_decoder_device(renderer.gpu().decoder.as_ref());
    // Only the Frame's decoder writes 10 bits in a format of its own.
    fp_media::set_hevc_10bit_hardware(renderer.shows_q10c() || fp_core::on_a_pc());
    fp_media::set_shared_frames(renderer.reads_decoder_buffers());
}

/// How long shutdown may take once the session has ended.
const EXIT_WITHIN: Duration = Duration::from_secs(5);

/// Ends the process if shutdown has not finished within `limit`. Progress
/// and settings are saved first; what is left (network teardown, threads
/// in a read) is not worth a process that never exits, which SteamVR shows
/// as a frozen app until it is killed.
fn exit_watchdog(limit: Duration) {
    let _ = std::thread::Builder::new()
        .name("fp-exit".into())
        .spawn(move || {
            std::thread::sleep(limit);
            log::warn!("shutdown took over {} s; exiting", limit.as_secs());
            exit_now();
        });
}

/// Ends the process at once. `exit` would first run the libraries' exit
/// handlers, which can tear down what threads still at work are using.
fn exit_now() -> ! {
    #[cfg(unix)]
    // SAFETY: _exit only ends the process.
    unsafe {
        libc::_exit(0);
    }
    // Windows ends the other threads before it runs those.
    #[cfg(not(unix))]
    std::process::exit(0);
}

/// Goes on as the same process, so Steam keeps it as the running game.
#[cfg(unix)]
fn restart_as(launcher: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    Err(std::process::Command::new(launcher)
        .env(RESTARTED, "1")
        .exec())
}

/// Windows can't replace a process, so this one starts another and ends.
#[cfg(windows)]
fn restart_as(launcher: &std::path::Path) -> std::io::Result<()> {
    std::process::Command::new(launcher)
        .env(RESTARTED, "1")
        .spawn()
        .map(drop)
}

/// Set for the copy [`run`] starts when it restarts.
const RESTARTED: &str = "FRAMEPLAYERX_RESTARTED";

/// SteamVR gave a PC no headset. The window says what to check.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct NoSteamVr(fp_xr::Error);

/// The OpenXR runtime, once it has a headset. `start` starts SteamVR on a PC
/// where it isn't running. `None` when the viewer closed the window instead
/// of waiting.
fn connect(start: impl Fn() -> bool) -> Result<Option<Arc<XrContext>>, Error> {
    // After a restart SteamVR may still be closing the previous session:
    // keep trying for a while instead of quitting.
    let attempts = if std::env::var_os(RESTARTED).is_some() {
        20
    } else {
        1
    };
    let mut tries = 0;
    let mut seen = None;
    loop {
        tries += 1;
        match XrContext::new("FramePlayerX", steamvr::may_ask_steamvr, || {
            steamvr::wait_for_headset(&mut seen, &start)
        }) {
            Ok(c) => return Ok(Some(Arc::new(c))),
            #[cfg(target_arch = "x86_64")]
            Err(_) if window::closed() => return Ok(None),
            Err(e) if tries < attempts => {
                log::info!("OpenXR not ready yet ({e}); retrying");
                std::thread::sleep(Duration::from_secs(1));
            }
            Err(e) if fp_core::on_a_pc() => {
                return Err(NoSteamVr(e).into());
            }
            Err(e) => {
                return Err(format!("{e}\nIs SteamVR running? FramePlayerX needs an OpenXR runtime (the Steam Frame provides one).").into());
            }
        }
    }
}

/// Facts for Settings › About, and for diagnostics.
fn about(ctx: &XrContext, gpu: &Gpu, session: &XrSession) -> Vec<(String, String)> {
    vec![
        ("OpenXR runtime".into(), ctx.runtime.clone()),
        ("Headset".into(), ctx.system_name.clone()),
        (
            "GPU".into(),
            format!("{} ({})", gpu.device_name, gpu.driver),
        ),
        (
            "Passthrough for apps".into(),
            if session.supports_passthrough_blend() {
                "yes (WebXR immersive-ar possible)"
            } else {
                "no (VR only)"
            }
            .into(),
        ),
        (
            "Controllers".into(),
            session
                .bindings()
                .iter()
                .map(|b| b.name)
                .collect::<Vec<_>>()
                .join(", "),
        ),
    ]
}

/// Changes the display's settings to `want`, from what they were `before`.
fn show_with(
    want: Display,
    before: Option<Display>,
    session: &mut XrSession,
    renderer: &mut Renderer,
) {
    // On a PC it is set in SteamVR.
    if !fp_core::on_a_pc() && before.map(|d| d.refresh_rate) != Some(want.refresh_rate) {
        session.set_refresh_rate(want.refresh_rate);
    }
    if let Err(e) = session.set_eye_resolution(want.eye_resolution) {
        log::warn!("eye pictures {} across: {e}", want.eye_resolution);
    }
    renderer.set_foveation(want.foveation);
    renderer.set_anti_shimmer(want.anti_shimmer);
}

/// Runs the app in the headset until it quits.
pub fn run(args: &Args, mut running: Option<running::Running>) -> Result<(), Error> {
    // Found now: installing an update moves the running copy's folder aside.
    let launcher = fp_updater::current_install_dir()
        .map(|d| {
            d.join(if cfg!(windows) {
                "frameplayerx.exe"
            } else {
                "frameplayerx.sh"
            })
        })
        .ok()
        .filter(|l| l.is_file());
    #[cfg_attr(not(target_arch = "x86_64"), allow(unused_mut))]
    let mut settings = Settings::load(&Settings::path());
    #[cfg(target_arch = "x86_64")]
    if fp_core::on_a_pc() {
        crate::i18n::set_language(&settings.interface_language());
    }
    #[cfg(windows)]
    let put_back = crate::platform::win::chips::PutBack::new();
    #[cfg(target_arch = "x86_64")]
    let (chips, picked) = match fp_core::on_a_pc().then(|| steamvr::open_window(&mut settings)) {
        Some(Some(picked)) => picked,
        Some(None) => return Ok(()),
        None => Default::default(),
    };
    #[cfg(target_arch = "x86_64")]
    let start = || steamvr::start_steamvr(&chips, picked);
    #[cfg(not(target_arch = "x86_64"))]
    let start = || false;
    let Some(ctx) = connect(start)? else {
        return Ok(());
    };
    log::info!("OpenXR runtime {} on {}", ctx.runtime, ctx.system_name);
    let gpu = Arc::new(Gpu::new(&ctx.creator(), "FramePlayerX")?);
    log::info!("GPU {} ({})", gpu.device_name, gpu.driver);
    let mut session = XrSession::new(ctx.clone(), gpu.clone(), settings.display.eye_resolution)?;
    log::info!(
        "eye buffers {:?} {:?}; controller bindings {:?}",
        session.extent,
        session.format,
        session.bindings()
    );
    let mut renderer = Renderer::new(gpu.clone(), session.format)?;
    allow_hardware(&renderer);
    let mut app = app::first_app(settings)?;
    app.enable_evdev();
    app.set_about(about(&ctx, &gpu, &session));
    if let Some(o) = &args.open {
        app.open(playback::OpenRequest {
            location: location(o),
            ..Default::default()
        });
    }
    #[cfg(target_arch = "x86_64")]
    window::show(window::Doing::Running);
    let start = Instant::now();
    let mut last = Instant::now();
    let (mut quitting, mut restarting) = (false, false);
    let (mut frames, mut video_frames) = (0u64, 0u64);
    let mut last_frame_ms = None;
    // The display settings in use.
    let mut display: Option<Display> = None;
    let mut timings = FrameLog::new();
    let mut gaze_check = gaze::GazeCheck::default();
    let layers = session.supports_quad_layers();
    log::info!(
        "UI as compositor quad layers: {}",
        if layers {
            "yes"
        } else {
            "no (drawn into the eyes)"
        }
    );
    let mut quads = QuadLayers::default();
    let recommended = session.recommended_width()?;
    loop {
        // Once quitting, a copy started meanwhile waits for this one to close.
        if !quitting
            && let Some(r) = &mut running
            && r.another_started()
        {
            log::info!("another copy was started and quit again");
            app.another_copy_started();
        }
        #[cfg(target_arch = "x86_64")]
        if window::closed() && !quitting {
            quitting = true;
            // Without the headset on there is no session to end first.
            if !session.is_running() {
                break;
            }
            session.request_exit();
        }
        match session.poll()? {
            SessionEvent::Exit => break,
            SessionEvent::None => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            SessionEvent::Running => {}
        }
        session.close_dashboard_at_launch();
        let mut frame = session.begin_frame()?;
        let recentred = session.recentred_by(frame.state.predicted_display_time);
        let work = Instant::now();
        let input = session.input(frame.state.predicted_display_time);
        // On the Steam Frame itself they are always its own.
        let controllers = input.controllers.filter(|_| fp_core::on_a_pc());
        let on_a_frame = !fp_core::on_a_pc() || fp_xr::is_a_frame(controllers, &ctx.system_name);
        let dt = last.elapsed().as_secs_f32().min(0.1);
        last = Instant::now();
        let read = input.gaze.map(|(_, q)| q * glam::Vec3::NEG_Z);
        let ahead = frame.head.map(|(_, q)| q * glam::Vec3::NEG_Z);
        // What foveated rendering and comfort focus follow (see `gaze`).
        let gaze = gaze_check.check(read, ahead, dt);
        if let (Some(read), Some(ahead)) = (read, ahead) {
            let angle = read.angle_between(ahead).to_degrees();
            timings.gaze(angle, input.gaze_tracked, gaze.is_none());
        }
        renderer.begin_frame()?;
        session.release_quads(|frame| renderer.finished(frame))?;
        timings.gpu.push(renderer.gpu_times());
        let mut out = app.frame(
            &mut renderer,
            FrameInput {
                time: start.elapsed().as_secs_f64(),
                dt,
                head: frame.head,
                head_aim: frame.head_aim,
                hands: input.hands,
                controllers,
                passthrough_available: session.supports_passthrough_blend(),
                layers,
                frame_ms: last_frame_ms,
                display_hz: Some(frame.state.predicted_display_period.as_nanos())
                    .filter(|&ns| ns > 0)
                    .map(|ns| 1e9 / ns as f32),
                recentred,
                unfocused: !session.is_focused(),
                headset_off: session.taken_off(),
                floor: session.floor(),
            },
        );
        frames += 1;
        video_frames += out.frame.is_some() as u64;
        if let Err(e) = renderer.set_video(out.frame.as_ref()) {
            log::warn!("set_video: {e}");
            let _ = renderer.set_video(None);
        }
        renderer.set_upcoming(std::mem::take(&mut out.upcoming));
        let mut submits = Vec::new();
        if let Some(eyes) = frame.eyes {
            renderer.set_gaze(gaze);
            if renderer.prepare(session.extent, &eyes, &out.video, &out.quads)?
                && session.can_reuse_eyes()
            {
                renderer.reuse_eyes();
            } else {
                let targets = session.acquire_eyes(&mut frame)?;
                renderer.record_eyes(&targets)?;
            }
            submits = quads.submit(&out.layers, &mut session, &mut renderer)?;
        }
        renderer.end_frame()?;
        session.set_passthrough(out.passthrough);
        for (hand, amp, ms) in out.buzz {
            session.buzz(hand, amp, ms);
        }
        let ms = work.elapsed().as_secs_f32() * 1000.0;
        timings.cpu_ms.push(ms);
        last_frame_ms = Some(ms);
        if session.quads_awaited(&submits) {
            renderer.wait_finished()?;
            session.release_quads(|frame| renderer.finished(frame))?;
        }
        session.end_frame(frame, &submits)?;
        if let Some(change) = app.take_profile_change() {
            app = app::next_app(app, &mut renderer, change)?;
            quads.forget_panels();
        }
        let mut want = app.settings.display;
        want.eye_resolution = want.across(on_a_frame, recommended);
        if display != Some(want) {
            show_with(want, display, &mut session, &mut renderer);
            display = Some(want);
        }
        timings.write_when_due(&mut session, &mut renderer, app.playback.as_ref());
        let timed_out = args
            .exit_after
            .is_some_and(|t| start.elapsed().as_secs_f64() > t);
        if (out.quit || timed_out) && !quitting {
            quitting = true;
            restarting = out.restart;
            session.request_exit();
        }
    }
    log::info!("{frames} frames, {video_frames} with video");
    #[cfg(windows)]
    drop(put_back);
    exit_watchdog(EXIT_WITHIN);
    let restart = launcher.filter(|_| restarting);
    if quitting && restart.is_none() {
        // SteamVR leaves its dashboard closed after an app quits itself.
        ctx.show_steamvr_dashboard();
    }
    renderer.wait_idle();
    app.shutdown();
    #[cfg(target_arch = "x86_64")]
    window::close();
    // All is saved: another copy may start.
    drop(running);
    drop(renderer);
    drop(session);
    drop(gpu);
    drop(ctx);
    if let Some(l) = restart {
        log::info!("restarting");
        if let Err(e) = restart_as(&l) {
            log::warn!("{}: {e}", l.display());
        }
    }
    log::info!("bye");
    Ok(())
}
