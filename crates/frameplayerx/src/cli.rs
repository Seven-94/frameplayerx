//! The command line.

use crate::headless::seektest;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use crate::platform::linux::chips;
use std::path::PathBuf;

#[derive(Default)]
pub struct Args {
    pub preview: Option<PathBuf>,
    pub script: Option<PathBuf>,
    pub size: Option<u32>,
    pub exit_after: Option<f64>,
    pub info: Option<String>,
    pub bench: Option<String>,
    pub bench_opts: fp_media::bench::BenchOptions,
    pub seek_test: Option<String>,
    pub seek_opts: seektest::SeekTestOptions,
    pub verbose: bool,
    pub open: Option<String>,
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

pub fn parse_args() -> Result<Args, String> {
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
pub fn location(arg: &str) -> String {
    if let Some(file) = fp_sources::urlutil::file_location(arg) {
        return file;
    }
    if arg.contains("://") || arg.starts_with('/') {
        return arg.to_string();
    }
    std::env::current_dir()
        .ok()
        .and_then(|d| fp_core::local::location(&d.join(arg)))
        .unwrap_or_else(|| arg.to_string())
}

/// Writes to the terminal the app was started from, if any, which Windows
/// doesn't give a program with a window.
#[cfg(windows)]
pub fn use_terminal() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: a plain call, which fails without a terminal.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}
