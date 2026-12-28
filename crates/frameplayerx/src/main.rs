//! FramePlayerX: a native VR video player for the Valve Steam Frame.
//!
//! `frameplayerx [FILE|URL]` runs in the headset through OpenXR.
//! `frameplayerx --preview OUT_DIR [--script FILE] [FILE|URL]` runs without a
//! headset, simulating the head and a controller, and saves screenshots;
//! used for automated UI tests.
//! `frameplayerx --decode-bench FILE` decodes without a headset and prints
//! the decoder and its frame rate.

// No console window beside the app's own; see [`cli::use_terminal`].
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
mod app;
mod cli;
mod crash;
mod errors;
mod headless;
mod headset;
mod input;
mod jobs;
#[cfg(test)]
mod layers;
mod logger;
mod perf;
mod pin;
mod platform;
mod playback;
mod profiles;
mod services;
mod settings;
mod ui;
mod whats_new;
mod wording;
mod world;

use headless::{preview, seektest};
#[cfg(target_arch = "x86_64")]
use platform::pc::window;
use platform::running;

type Error = Box<dyn std::error::Error>;

fn main() {
    #[cfg(windows)]
    cli::use_terminal();
    let args = match cli::parse_args() {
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
        .then(headless::allow_hardware)
        .flatten();
    let tool = if let Some(file) = &args.bench {
        Some(headless::bench(file, &args.bench_opts))
    } else if let Some(video) = &args.seek_test {
        Some(seektest::run(&cli::location(video), &args.seek_opts).map_err(Error::from))
    } else {
        args.info.as_ref().map(|file| headless::info(file))
    };
    if let Some(done) = tool {
        std::process::exit(match done {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        });
    }
    let r = match &args.preview {
        Some(dir) => preview::run(&args, dir),
        None => headset::run(&args, running),
    };
    if let Err(e) = r {
        log::error!("{e}");
        eprintln!("FramePlayerX: {e}");
        #[cfg(target_arch = "x86_64")]
        if !headless && fp_core::on_a_pc() {
            let mut said = tr!("window-failed").to_string();
            if e.is::<headset::NoSteamVr>() {
                said = format!("{said}\n\n{}", tr!("window-no-steamvr"));
            }
            window::tell(&format!("{said}\n\n{e}"));
        }
        std::process::exit(1);
    }
}
