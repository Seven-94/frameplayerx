//! FramePlayerX: a native VR video player for the Valve Steam Frame.
//!
//! `frameplayerx [FILE|URL]` runs in the headset through OpenXR.
//! `frameplayerx --preview OUT_DIR [--script FILE] [FILE|URL]` runs without a
//! headset, simulating the head and a controller, and saves screenshots;
//! used for automated UI tests.
//! `frameplayerx --decode-bench FILE` decodes without a headset and prints
//! the decoder and its frame rate.

// No console window beside the app's own; see `use_terminal`.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
mod app;
mod audio_outputs;
mod audio_track;
mod battery;
mod bindings;
mod card_clip;
#[cfg_attr(windows, path = "win/clipboard.rs")]
mod clipboard;
mod clock;
mod controls;
mod crash;
#[cfg(target_os = "linux")]
mod dbus;
mod downloads;
mod drives;
mod evdev;
mod file_tracks;
mod folder_playback;
mod follow;
mod gamepad;
mod gaze;
mod hands_free;
#[cfg(test)]
mod hls_tests;
mod image_cache;
mod ime;
mod jobs;
mod km_bindings;
mod libraries;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux;
mod logger;
mod loop_part;
mod mouse;
mod offline_plays;
#[cfg(target_arch = "x86_64")]
mod pc;
mod perf;
mod pin;
mod playback;
mod preview;
mod prober;
mod profiles;
mod queue;
mod running;
mod seektest;
mod services;
mod settings;
mod shuffle;
mod skips;
mod stabilize;
mod styled_subtitles;
mod subtitles;
mod trickplay;
mod ui;
mod watch;
mod whats_new;
#[cfg(windows)]
mod win;
mod world;

use app::{App, FrameInput, LayerDraw};
use fp_render::{Gpu, Renderer};
use fp_xr::{QuadSubmit, SessionEvent, XrContext, XrSession};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use linux::chips;
#[cfg(target_arch = "x86_64")]
use pc::{launcher, window};
use settings::Settings;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
#[cfg(windows)]
use win::chips;

type Error = Box<dyn std::error::Error>;

#[derive(Default)]
struct Args {
    preview: Option<PathBuf>,
    script: Option<PathBuf>,
    size: Option<u32>,
    exit_after: Option<f64>,
    info: Option<String>,
    bench: Option<String>,
    bench_opts: fp_media::bench::BenchOptions,
    seek_test: Option<String>,
    seek_opts: seektest::SeekTestOptions,
    verbose: bool,
    open: Option<String>,
}

const USAGE: &str = "usage: frameplayerx [--verbose] [--exit-after SECONDS] [FILE|URL]
       frameplayerx --preview OUT_DIR [--script FILE] [--size PIXELS] [FILE|URL]
       frameplayerx --info FILE      (print what FramePlayerX detects about a video)
       frameplayerx --decode-bench FILE [--frames N] [--sw] [--shared] [--seek SECONDS]
                   [--checksum N,N,...]  (decode only; print decoder and fps)
       frameplayerx --seek-test FILE|URL [--seeks N] [--step SECONDS] [--rounds N] [--sw]
                   [--play SECONDS] [--trace-reads] [--read-test SECONDS] [--read-ahead SECONDS]
                   (skip through a video headless; checks buffering and that
                   hardware decoders are given back, and measures reads)
       frameplayerx --version";

fn parse_args() -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--preview" => a.preview = Some(it.next().ok_or("--preview needs a folder")?.into()),
            "--script" => a.script = Some(it.next().ok_or("--script needs a file")?.into()),
            "--size" => {
                a.size = Some(
                    it.next()
                        .and_then(|s| s.parse().ok())
                        .ok_or("--size needs a number")?,
                );
            }
            "--exit-after" => {
                a.exit_after = Some(
                    it.next()
                        .and_then(|s| s.parse().ok())
                        .ok_or("--exit-after needs seconds")?,
                );
            }
            "--info" => a.info = Some(it.next().ok_or("--info needs a file")?),
            "--decode-bench" => a.bench = Some(it.next().ok_or("--decode-bench needs a file")?),
            "--frames" => {
                a.bench_opts.frames = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or("--frames needs a number")?;
            }
            "--shared" => a.bench_opts.share = true,
            "--sw" => {
                a.bench_opts.hw = fp_media::HwDecode::Off;
                a.seek_opts.hw = fp_media::HwDecode::Off;
            }
            "--seek-test" => {
                a.seek_test = Some(it.next().ok_or("--seek-test needs a file or URL")?);
            }
            "--seeks" => {
                a.seek_opts.seeks = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or("--seeks needs a number")?;
            }
            "--step" => {
                a.seek_opts.step = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or("--step needs seconds")?;
            }
            "--rounds" => {
                a.seek_opts.rounds = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or("--rounds needs a number")?;
            }
            "--play" => {
                a.seek_opts.play = Some(
                    it.next()
                        .and_then(|s| s.parse().ok())
                        .ok_or("--play needs seconds")?,
                );
            }
            "--trace-reads" => a.seek_opts.trace_reads = true,
            "--read-ahead" => {
                a.seek_opts.read_ahead = Some(
                    it.next()
                        .and_then(|s| s.parse().ok())
                        .ok_or("--read-ahead needs seconds")?,
                );
            }
            "--read-test" => {
                a.seek_opts.read_test = Some(
                    it.next()
                        .and_then(|s| s.parse().ok())
                        .ok_or("--read-test needs seconds")?,
                );
            }
            "--seek" => {
                a.bench_opts.seek = Some(
                    it.next()
                        .and_then(|s| s.parse().ok())
                        .ok_or("--seek needs seconds")?,
                );
            }
            "--checksum" => {
                a.bench_opts.checksum = it
                    .next()
                    .ok_or("--checksum needs frame numbers")?
                    .split(',')
                    .filter_map(|s| s.trim().parse().ok())
                    .collect();
            }
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            chips::LIST => {
                std::process::exit(chips::print().is_err().into());
            }
            "-v" | "--verbose" => a.verbose = true,
            "--version" => {
                println!("FramePlayerX {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            s if s.starts_with('-') => return Err(format!("unknown option {s}\n{USAGE}")),
            s => a.open = Some(s.to_string()),
        }
    }
    Ok(a)
}

/// Absolute path for local files given on the command line.
fn location(arg: &str) -> String {
    if arg.contains("://") || arg.starts_with('/') {
        return arg.to_string();
    }
    std::env::current_dir()
        .ok()
        .and_then(|d| fp_core::local::location(&d.join(arg)))
        .unwrap_or_else(|| arg.to_string())
}

/// The open profile's app with its `library`, going on from `handover` when
/// another came before it.
fn make_app(
    settings: Settings,
    library: fp_library::Result<fp_library::Library>,
    handover: Option<app::Handover>,
) -> Result<App, Error> {
    match library {
        Ok(library) => Ok(match handover {
            Some(h) => App::handed(settings, library, h),
            None => App::new(settings, library),
        }),
        Err(e @ fp_library::Error::TooNew { .. }) => {
            log::warn!("{e}");
            Ok(App::outdated(settings, handover)?)
        }
        Err(e) => Err(e.into()),
    }
}

/// The first app: "Who's watching?" once there are two profiles or more, or
/// the only one has a PIN, else that one's.
fn first_app(settings: Settings) -> Result<App, Error> {
    let profiles = profiles::list();
    if profiles.len() > 1 || profiles.iter().any(|p| p.pin.is_some()) {
        return Ok(App::who_is_watching(settings, None)?);
    }
    let returning = fp_library::Library::exists_in(&fp_core::dirs::own_data_dir());
    let mut app = make_app(settings, fp_library::Library::open_default(), None)?;
    app.offer_whats_new(returning);
    Ok(app)
}

/// The app for `change`, after `app`, which shuts down: what is the
/// headset's goes on, nothing of the profile that was open.
pub(crate) fn next_app(
    mut app: App,
    renderer: &mut Renderer,
    change: app::ProfileChange,
) -> Result<App, Error> {
    renderer.wait_idle();
    app.release_panels(renderer);
    let handover = Some(app.hand_over());
    app.leave();
    let who = |handover| {
        fp_core::dirs::set_profile(None);
        App::who_is_watching(Settings::load(&Settings::headset_path()), handover)
    };
    Ok(match change {
        app::ProfileChange::Who => {
            log::info!("who's watching");
            who(handover)?
        }
        app::ProfileChange::Open(p) => {
            profiles::open(&p);
            log::info!("opening a profile");
            let returning = fp_library::Library::exists_in(&fp_core::dirs::own_data_dir());
            match fp_library::Library::open_default() {
                // The others may still open.
                Err(e) if !matches!(e, fp_library::Error::TooNew { .. }) => {
                    log::error!("the profile's library: {e}");
                    let mut app = who(handover)?;
                    app.profile_unopened(&p, &e);
                    app
                }
                library => {
                    let mut app = make_app(Settings::load_open(), library, handover)?;
                    app.offer_whats_new(returning);
                    app
                }
            }
        }
    })
}

/// Writes to the terminal the app was started from, if any, which Windows
/// doesn't give a program with a window.
#[cfg(windows)]
fn use_terminal() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: a plain call, which fails without a terminal.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

fn main() {
    #[cfg(windows)]
    use_terminal();
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let headless = args.preview.is_some()
        || args.bench.is_some()
        || args.seek_test.is_some()
        || args.info.is_some();
    // Before the log, which would take the open copy's log from it.
    let running = if headless {
        None
    } else {
        match running::start(&fp_core::dirs::data_dir()) {
            running::Start::Run(r) => Some(r),
            running::Start::AlreadyOpen => {
                eprintln!("FramePlayerX is already open");
                #[cfg(target_arch = "x86_64")]
                if fp_core::on_a_pc() {
                    window::show_other();
                }
                return;
            }
        }
    };
    logger::init(args.verbose);
    fp_media::init_logging();
    log::info!("FramePlayerX {} starting", env!("CARGO_PKG_VERSION"));
    if let Some(w) = running.as_ref().and_then(|r| r.warning.as_ref()) {
        log::warn!("{w}");
    }
    let _renderer = (args.bench.is_some() || args.seek_test.is_some())
        .then(allow_hardware_headless)
        .flatten();
    if let Some(f) = &args.bench {
        std::process::exit(match bench(f, &args.bench_opts) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        });
    }
    if let Some(l) = &args.seek_test {
        std::process::exit(match seektest::run(&location(l), &args.seek_opts) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        });
    }
    if let Some(f) = &args.info {
        std::process::exit(match info(f) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        });
    }
    let r = match &args.preview {
        Some(dir) => preview::run(&args, dir),
        None => run_xr(&args, running),
    };
    if let Err(e) = r {
        log::error!("{e}");
        eprintln!("FramePlayerX: {e}");
        #[cfg(target_arch = "x86_64")]
        if !headless && fp_core::on_a_pc() {
            window::tell(&format!("{}\n\n{e}", tr!("window-failed")));
        }
        std::process::exit(1);
    }
}

/// Lets the hardware decoder do what `renderer` can show, on its GPU.
fn allow_hardware(renderer: &Renderer) {
    #[cfg(windows)]
    fp_media::set_decoder_gpu(renderer.gpu().luid);
    #[cfg(target_arch = "x86_64")]
    fp_media::set_decoder_device(renderer.gpu().decoder.as_ref());
    // Only the Frame's decoder writes 10 bits in a format of its own.
    fp_media::set_hevc_10bit_hardware(renderer.shows_q10c() || fp_core::on_a_pc());
    fp_media::set_shared_frames(renderer.reads_decoder_buffers());
}

/// For the headless decode tools: decodes in hardware what a renderer on this
/// GPU could show, as playback would, while the renderer lives.
fn allow_hardware_headless() -> Option<Renderer> {
    let gpu = Gpu::headless().ok()?;
    let renderer = Renderer::new(Arc::new(gpu), ash::vk::Format::R8G8B8A8_SRGB).ok()?;
    allow_hardware(&renderer);
    Some(renderer)
}

/// Prints container, streams and the detected VR format, and decodes the
/// first frame, without needing a headset or GPU.
fn info(file: &str) -> Result<(), Error> {
    let path = std::path::Path::new(file);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let src = || -> Result<Arc<dyn fp_core::ByteSource>, Error> {
        Ok(Arc::new(fp_core::source::FileSource::open(path)?))
    };
    let i = fp_media::thumb::probe(src()?, &name, Default::default())?;
    println!("{name}: {} · {:.1} s", i.container, i.duration);
    for s in &i.streams {
        let lang = s
            .language
            .as_deref()
            .map(|l| format!(" [{l}]"))
            .unwrap_or_default();
        match s.kind {
            fp_media::info::StreamKind::Video => {
                println!(
                    "  #{} video {} {}x{}{} {:.3} fps {}-bit {} ({}) {:?}{lang}",
                    s.index,
                    s.codec,
                    s.width,
                    s.height,
                    if s.interlaced { " interlaced" } else { "" },
                    s.fps,
                    s.bit_depth,
                    s.chroma(),
                    s.pixel_format,
                    s.transfer
                );
            }
            fp_media::info::StreamKind::Audio => println!(
                "  #{} audio {} {} Hz {} ch{}{lang}",
                s.index,
                s.codec,
                s.sample_rate,
                s.channels,
                if s.ambisonic { " ambisonic" } else { "" }
            ),
            _ => println!("  #{} {:?} {}{lang}", s.index, s.kind, s.codec),
        }
    }
    let (w, h) = i
        .video_stream()
        .map(fp_media::StreamInfo::display_size)
        .unwrap_or((0, 0));
    let d = fp_core::format::resolve(None, i.hints, &name, w, h);
    println!("  format: {} ({})", d.format.label(), d.evidence.label());
    let f = fp_media::thumb::decode_first_frame(src()?, &name)?;
    println!(
        "  first frame: {}x{} {:?} decoded",
        f.width, f.height, f.layout
    );
    Ok(())
}

/// Decodes a file as the player would, without a headset or GPU, and prints
/// the decoder used and its rate.
fn bench(file: &str, opts: &fp_media::bench::BenchOptions) -> Result<(), Error> {
    let path = std::path::Path::new(file);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let src: Arc<dyn fp_core::ByteSource> = Arc::new(fp_core::source::FileSource::open(path)?);
    let r = fp_media::bench::decode_bench(src, &name, opts)?;
    println!(
        "{name}: {}x{} {:?} via {} ({})",
        r.width,
        r.height,
        r.layout,
        r.decoder,
        if r.hardware { "hardware" } else { "software" }
    );
    let line = |label: &str, run: &fp_media::bench::BenchRun| {
        println!(
            "  {label}: {} frames, first after {:.3} s, {:.2} fps (pts {:.3?}..{:.3?})",
            run.frames, run.first_frame_secs, run.fps, run.first_pts, run.last_pts
        );
    };
    line("decode", &r.run);
    if let Some(s) = &r.after_seek {
        line("after seek", s);
    }
    for (i, pts, sum) in &r.checksums {
        println!("  frame {i} pts {pts:.3}: yuv fnv {sum:016x}");
    }
    Ok(())
}

/// Quad layer keys of the two pointer rays (panels use their index).
const RAY_LAYER: u64 = 100;
const RAY_PX: [u32; 2] = [64, 8];

/// The pointer ray's picture: light blue, soft across its width, fainter
/// for the hand that isn't pointing. Premultiplied, as the compositor
/// expects.
fn ray_picture(active: bool) -> Vec<u8> {
    let peak = if active { 0.85 } else { 0.35 };
    let across = [0.12, 0.5, 0.9, 1.0, 1.0, 0.9, 0.5, 0.12];
    let mut px = Vec::with_capacity((RAY_PX[0] * RAY_PX[1] * 4) as usize);
    for a in across {
        let a = a * peak;
        for _ in 0..RAY_PX[0] {
            px.extend([140.0 * a, 190.0 * a, 255.0 * a, 255.0 * a].map(|c: f32| c.round() as u8));
        }
    }
    px
}

/// Quad layer key and size of the pointer's dot.
const DOT_LAYER: u64 = 102;
const DOT_PX: u32 = 32;

/// The pointer's dot: white in a faint dark ring, as panels draw it (5 of
/// its 7 points of radius white). Premultiplied.
fn dot_picture() -> Vec<u8> {
    let r_out = DOT_PX as f32 / 2.0;
    let r_in = r_out * 5.0 / 7.0;
    let mut px = Vec::with_capacity((DOT_PX * DOT_PX * 4) as usize);
    for y in 0..DOT_PX {
        for x in 0..DOT_PX {
            let d = (x as f32 + 0.5 - r_out).hypot(y as f32 + 0.5 - r_out);
            let ring = (r_out - d + 0.5).clamp(0.0, 1.0) * 110.0 / 255.0;
            let white = (r_in - d + 0.5).clamp(0.0, 1.0);
            let alpha = white + ring * (1.0 - white);
            let c = (255.0 * white).round() as u8;
            px.extend([c, c, c, (255.0 * alpha).round() as u8]);
        }
    }
    px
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
            std::process::exit(0);
        });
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

/// Set for the copy [`run_xr`] starts when it restarts.
const RESTARTED: &str = "FRAMEPLAYERX_RESTARTED";

/// Whether SteamVR may be asked for its headset yet.
///
/// Linux's library starts a server of its own when SteamVR isn't running, is
/// refused for want of a headset, and ends that server seconds later. The
/// SteamVR that Steam starts meanwhile uses the same one and ends with it. So
/// it has to have a headset first: only then does its compositor run.
#[cfg(all(target_arch = "x86_64", not(windows)))]
fn may_ask_steamvr() -> bool {
    !fp_core::on_a_pc() || linux::is_running("vrcompositor")
}

/// Windows' library looks for a running SteamVR itself, and the headset's is
/// always there.
#[cfg(not(all(target_arch = "x86_64", not(windows))))]
fn may_ask_steamvr() -> bool {
    true
}

/// Whether to go on waiting for SteamVR and a headset. `seen`: when SteamVR
/// was last running; `start` starts it the first time.
#[cfg(target_arch = "x86_64")]
fn wait_for_headset(seen: &mut Option<Instant>, start: impl FnOnce() -> bool) -> bool {
    /// How long SteamVR may take to start, or start again. On Linux Steam
    /// starts it, and may have to start first.
    const START: Duration = Duration::from_secs(if cfg!(windows) { 60 } else { 120 });
    const AGAIN: Duration = Duration::from_secs(2);
    if !fp_core::on_a_pc() {
        return false;
    }
    #[cfg(windows)]
    let running = win::system::is_running("vrserver.exe");
    #[cfg(not(windows))]
    let running = linux::is_running("vrserver");
    if running {
        window::show(window::Doing::Waiting);
        *seen = Some(Instant::now());
    } else {
        window::show(window::Doing::Starting);
        if seen.is_none() && !start() {
            return false;
        }
        if seen.get_or_insert_with(Instant::now).elapsed() > START {
            log::warn!("SteamVR isn't running");
            return false;
        }
    }
    let from = Instant::now();
    while from.elapsed() < AGAIN && !window::closed() {
        std::thread::sleep(Duration::from_millis(50));
    }
    !window::closed()
}

/// The app runs in the headset itself, which is always there.
#[cfg(not(target_arch = "x86_64"))]
fn wait_for_headset(_: &mut Option<Instant>, _: impl FnOnce() -> bool) -> bool {
    false
}

/// Opens the window, and has the viewer pick what to run on where the PC has
/// several graphics chips: those, and the one picked. `None` when they
/// closed it.
#[cfg(target_arch = "x86_64")]
fn open_window(settings: &mut Settings) -> Option<(Vec<chips::Chip>, Option<usize>)> {
    let chips = chips::to_pick_from();
    if chips.is_empty() {
        window::open();
        return Some((chips, None));
    }
    let last = settings.graphics_chip.as_ref();
    let last = chips.iter().position(|c| Some(&c.id) == last);
    let names = chips.iter().map(|c| c.name.clone()).collect();
    launcher::show(names, last.unwrap_or(0));
    if !window::open() {
        return Some((chips, last));
    }
    let picked = launcher::wait(window::closed)?;
    window::redraw();
    settings.graphics_chip = Some(chips[picked].id.clone());
    if let Err(e) = settings.save(&Settings::headset_path()) {
        log::warn!("saving settings: {e}");
    }
    Some((chips, Some(picked)))
}

/// Starts SteamVR on a PC, on the graphics chip picked if there was one to
/// pick.
#[cfg(target_arch = "x86_64")]
fn start_steamvr(chips: &[chips::Chip], picked: Option<usize>) -> bool {
    match picked {
        #[cfg(windows)]
        Some(n) => chips::start_steamvr(&chips[n]),
        #[cfg(not(windows))]
        Some(n) => chips::start_steamvr(&chips[n], chips, || !window::closed()),
        None => fp_xr::start_steamvr(),
    }
}

fn run_xr(args: &Args, mut running: Option<running::Running>) -> Result<(), Error> {
    // After a restart SteamVR may still be closing the previous session:
    // keep trying for a while instead of quitting.
    let attempts = if std::env::var_os(RESTARTED).is_some() {
        20
    } else {
        1
    };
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
        i18n::set_language(&settings.interface_language());
    }
    #[cfg(windows)]
    let put_back = chips::PutBack::new();
    #[cfg(target_arch = "x86_64")]
    let (chips, picked) = match fp_core::on_a_pc().then(|| open_window(&mut settings)) {
        Some(Some(picked)) => picked,
        Some(None) => return Ok(()),
        None => Default::default(),
    };
    #[cfg(target_arch = "x86_64")]
    let start = || start_steamvr(&chips, picked);
    #[cfg(not(target_arch = "x86_64"))]
    let start = || false;
    let mut tries = 0;
    let mut seen = None;
    let ctx = loop {
        tries += 1;
        match XrContext::new("FramePlayerX", may_ask_steamvr, || {
            wait_for_headset(&mut seen, start)
        }) {
            Ok(c) => break Arc::new(c),
            #[cfg(target_arch = "x86_64")]
            Err(_) if window::closed() => return Ok(()),
            Err(e) if tries < attempts => {
                log::info!("OpenXR not ready yet ({e}); retrying");
                std::thread::sleep(Duration::from_secs(1));
            }
            Err(e) if fp_core::on_a_pc() => {
                return Err(format!("{}\n\n{e}", tr!("window-no-steamvr")).into());
            }
            Err(e) => {
                return Err(format!("{e}\nIs SteamVR running? FramePlayerX needs an OpenXR runtime (the Steam Frame provides one).").into());
            }
        }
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
    let mut app = first_app(settings)?;
    app.enable_evdev();
    app.set_about(vec![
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
    ]);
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
    // Render-thread time per frame (after xrWaitFrame), logged every 10 s:
    // over ~9 ms the compositor starts synthesising frames.
    let mut frame_ms: Vec<f32> = Vec::new();
    let mut gpu_ms = perf::GpuWindow::default();
    let mut last_frame_ms = None;
    let mut timing_since = Instant::now();
    // The display settings in use.
    let mut display: Option<fp_core::display::Display> = None;
    // Each frame's gaze angle from where the head faces, when eye tracking
    // gave one, and how many of those it tracked and were set aside.
    let mut gaze_deg: Vec<f32> = Vec::new();
    let (mut gaze_tracked, mut gaze_set_aside) = (0usize, 0usize);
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
    // Panel picture each quad layer holds: (panel, paint version).
    let mut copied: std::collections::HashMap<u64, (fp_render::PanelId, u64)> =
        std::collections::HashMap::new();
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
        let dt = last.elapsed().as_secs_f32().min(0.1);
        last = Instant::now();
        let read = input.gaze.map(|(_, q)| q * glam::Vec3::NEG_Z);
        let ahead = frame.head.map(|(_, q)| q * glam::Vec3::NEG_Z);
        // What foveated rendering and comfort focus follow (see `gaze`).
        let gaze = gaze_check.check(read, ahead, dt);
        if let (Some(read), Some(ahead)) = (read, ahead) {
            gaze_deg.push(read.angle_between(ahead).to_degrees());
            gaze_tracked += input.gaze_tracked as usize;
            gaze_set_aside += gaze.is_none() as usize;
        }
        renderer.begin_frame()?;
        session.release_quads(|frame| renderer.finished(frame))?;
        gpu_ms.push(renderer.gpu_times());
        let out = app.frame(
            &mut renderer,
            FrameInput {
                time: start.elapsed().as_secs_f64(),
                dt,
                head: frame.head,
                head_aim: frame.head_aim,
                hands: input.hands,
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
            for l in &out.layers {
                match *l {
                    LayerDraw::Panel {
                        key,
                        panel,
                        px,
                        pose,
                        size,
                    } => {
                        let version = renderer.panel_version(panel);
                        if version == 0 {
                            continue;
                        }
                        // Only a changed picture is copied; the compositor
                        // keeps showing the last one.
                        let changed = copied.get(&key) != Some(&(panel, version))
                            || !session.quad_layer_ready(key);
                        if changed && !session.quad_layer_busy(key) {
                            let image =
                                session.quad_layer_image(key, px[0], px[1], renderer.frame())?;
                            renderer.copy_panel_to(panel, image)?;
                            copied.insert(key, (panel, version));
                        }
                        let (_, rot, pos) = pose.to_scale_rotation_translation();
                        submits.push(QuadSubmit {
                            key,
                            pose: (pos, rot),
                            size,
                        });
                    }
                    LayerDraw::Ray { active, pose, size } => {
                        let key = RAY_LAYER + active as u64;
                        session.static_quad_layer(key, RAY_PX[0], RAY_PX[1], |image| {
                            renderer
                                .upload_rgba(image, RAY_PX[0], RAY_PX[1], &ray_picture(active))
                                .map_err(|e| e.to_string())
                        })?;
                        submits.push(QuadSubmit { key, pose, size });
                    }
                    LayerDraw::Dot { pose, size } => {
                        session.static_quad_layer(DOT_LAYER, DOT_PX, DOT_PX, |image| {
                            renderer
                                .upload_rgba(image, DOT_PX, DOT_PX, &dot_picture())
                                .map_err(|e| e.to_string())
                        })?;
                        submits.push(QuadSubmit {
                            key: DOT_LAYER,
                            pose,
                            size,
                        });
                    }
                }
            }
        }
        renderer.end_frame()?;
        session.set_passthrough(out.passthrough);
        for (hand, amp, ms) in out.buzz {
            session.buzz(hand, amp, ms);
        }
        let ms = work.elapsed().as_secs_f32() * 1000.0;
        frame_ms.push(ms);
        last_frame_ms = Some(ms);
        if session.quads_awaited(&submits) {
            renderer.wait_finished()?;
            session.release_quads(|frame| renderer.finished(frame))?;
        }
        session.end_frame(frame, &submits)?;
        if let Some(change) = app.take_profile_change() {
            app = next_app(app, &mut renderer, change)?;
            copied.clear();
        }
        let want = app.settings.display;
        if display != Some(want) {
            // On a PC it is set in SteamVR.
            if !fp_core::on_a_pc() && display.map(|d| d.refresh_rate) != Some(want.refresh_rate) {
                session.set_refresh_rate(want.refresh_rate);
            }
            if let Err(e) = session.set_eye_resolution(want.eye_resolution) {
                log::warn!("eye pictures {} across: {e}", want.eye_resolution);
            }
            renderer.set_foveation(want.foveation);
            renderer.set_anti_shimmer(want.anti_shimmer);
            display = Some(want);
        }
        if timing_since.elapsed() > Duration::from_secs(10) && !frame_ms.is_empty() {
            frame_ms.sort_by(f32::total_cmp);
            let at = |q: f32| frame_ms[((frame_ms.len() - 1) as f32 * q) as usize];
            let slow = frame_ms.iter().filter(|&&t| t > 9.0).count();
            log::info!(
                "frame CPU ms: median {:.1}, 95% {:.1}, max {:.1}; {slow} of {} over 9 ms",
                at(0.5),
                at(0.95),
                at(1.0),
                frame_ms.len()
            );
            if let Some(line) = gpu_ms.take_line() {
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
            if !gaze_deg.is_empty() {
                gaze_deg.sort_by(f32::total_cmp);
                let at = |q: f32| gaze_deg[((gaze_deg.len() - 1) as f32 * q) as usize];
                let n = gaze_deg.len();
                log::info!(
                    "eye gaze in {}% of frames, from where the head faces: median {:.0}°, 95% {:.0}°, max {:.0}°; tracked {}%, set aside {}%",
                    100 * n / frame_ms.len(),
                    at(0.5),
                    at(0.95),
                    at(1.0),
                    100 * gaze_tracked / n,
                    100 * gaze_set_aside / n
                );
                gaze_deg.clear();
                (gaze_tracked, gaze_set_aside) = (0, 0);
            }
            if let Some(pb) = &app.playback {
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
            frame_ms.clear();
            timing_since = Instant::now();
        }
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
