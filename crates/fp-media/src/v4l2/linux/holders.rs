//! Which programs hold the decoder, and freeing it from Steam's browser.

use super::{Q10C, V4l2Decoder};
use crate::Error;
use crate::v4l2::admission::{Holder, browser_helper, refused};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long freeing the decoder from Steam's browser waits for a helper
/// process asked to end before killing it, and how long in all.
const FREE_KILL_AFTER: Duration = Duration::from_secs(1);
const FREE_GIVE_UP: Duration = Duration::from_secs(3);

/// A process with the driver's devices open: its `/proc` directory, and
/// how many times it has each open.
struct OnDriver {
    process: std::path::PathBuf,
    pid: libc::pid_t,
    decoder: u64,
    encoder: u64,
}

/// The other processes with `decoder` or `encoder` open, from `/proc`.
/// Another user's processes can't be read and are left out.
fn on_driver(decoder: &Path, encoder: &Path) -> Vec<OnDriver> {
    let me = std::process::id();
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    procs
        .flatten()
        .filter_map(|process| {
            let name = process.file_name();
            let name = name.to_str()?;
            if !name.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let pid: libc::pid_t = name.parse().ok()?;
            if u32::try_from(pid) == Ok(me) {
                return None;
            }
            let fds = std::fs::read_dir(process.path().join("fd")).ok()?;
            let (mut on_decoder, mut on_encoder) = (0, 0);
            for fd in fds.flatten() {
                match std::fs::read_link(fd.path()) {
                    Ok(target) if target == decoder => on_decoder += 1,
                    Ok(target) if target == encoder => on_encoder += 1,
                    _ => {}
                }
            }
            (on_decoder + on_encoder > 0).then(|| OnDriver {
                process: process.path(),
                pid,
                decoder: on_decoder,
                encoder: on_encoder,
            })
        })
        .collect()
}

/// The other programs with the driver's `decoder` or `encoder` open, from
/// `/proc`. Another user's processes can't be read and are left out.
pub(crate) fn session_holders(decoder: &Path, encoder: &Path) -> Vec<Holder> {
    let mut holders: Vec<Holder> = Vec::new();
    for p in on_driver(decoder, encoder) {
        let name = program_name(&p.process);
        let browser = if browser_helper(&name, &cmdline(&p.process)) {
            p.decoder + p.encoder
        } else {
            0
        };
        match holders.iter_mut().find(|h| h.name == name) {
            Some(h) => {
                h.decoder += p.decoder;
                h.encoder += p.encoder;
                h.browser += browser;
            }
            None => holders.push(Holder {
                name,
                decoder: p.decoder,
                encoder: p.encoder,
                browser,
            }),
        }
    }
    holders.sort_by(|a, b| a.name.cmp(&b.name));
    holders
}

/// How the process was run, its arguments ending in NULs; empty when it
/// can't be read.
pub(crate) fn cmdline(process: &Path) -> Vec<u8> {
    std::fs::read(process.join("cmdline")).unwrap_or_default()
}

/// The pids of Steam's browser's helper processes with `decoder` or
/// `encoder` open.
fn browser_helpers_on(decoder: &Path, encoder: &Path) -> Vec<libc::pid_t> {
    on_driver(decoder, encoder)
        .into_iter()
        .filter(|p| browser_helper(&program_name(&p.process), &cmdline(&p.process)))
        .map(|p| p.pid)
        .collect()
}

/// Whether `pid` is still running: gone from `/proc` or a zombie (`Z`,
/// `X`) once the kernel has closed its files and torn down its driver
/// sessions.
fn still_running(pid: libc::pid_t) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some((_, rest)) = stat.rsplit_once(')') else {
        return false;
    };
    !matches!(rest.trim_start().chars().next(), Some('Z' | 'X' | 'x'))
}

/// Sends `signal` to each of `pids`: how many it reached, and the last
/// error (another user's process, one already gone).
fn signal(pids: &[libc::pid_t], signal: libc::c_int) -> (usize, Option<std::io::Error>) {
    let (mut sent, mut error) = (0, None);
    for &pid in pids {
        // SAFETY: kill(2) takes plain integers and only sends a signal.
        if unsafe { libc::kill(pid, signal) } == 0 {
            sent += 1;
        } else {
            error = Some(std::io::Error::last_os_error());
        }
    }
    (sent, error)
}

/// See [`super::free_steam_browser_decoder`]. The decoder is the device
/// [`find_device`] tries first.
///
/// [`find_device`]: super::device::find_device
pub(crate) fn free_steam_browser_decoder() -> std::io::Result<usize> {
    let path =
        std::env::var("FRAMEPLAYERX_V4L2_DEVICE").unwrap_or_else(|_| "/dev/video-dec0".into());
    let Ok(decoder) = std::fs::canonicalize(path) else {
        return Ok(0);
    };
    let encoder = std::fs::canonicalize("/dev/video-enc0").unwrap_or_default();
    free_steam_browser_decoder_on(&decoder, &encoder)
}

/// Ends only the helpers holding the driver when called: one Steam
/// starts again and that opens it again is left alone, as ending it
/// over and over could make Steam's browser give up on the GPU.
pub(crate) fn free_steam_browser_decoder_on(
    decoder: &Path,
    encoder: &Path,
) -> std::io::Result<usize> {
    let ending = browser_helpers_on(decoder, encoder);
    if ending.is_empty() {
        log::info!("freeing the hardware decoder: Steam's browser holds none of it");
        return Ok(0);
    }
    log::info!(
        "freeing the hardware decoder: ending Steam's browser helper process(es) {ending:?}"
    );
    if let (0, Some(e)) = signal(&ending, libc::SIGTERM) {
        return Err(e);
    }
    let start = Instant::now();
    let mut killed = false;
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let left: Vec<libc::pid_t> = ending
            .iter()
            .copied()
            .filter(|&pid| still_running(pid))
            .collect();
        if left.is_empty() {
            log::info!(
                "freeing the hardware decoder: let go after {} ms",
                start.elapsed().as_millis()
            );
            let again = browser_helpers_on(decoder, encoder);
            if !again.is_empty() {
                log::info!(
                    "freeing the hardware decoder: Steam's browser opened it again in \
                     {again:?}, left alone"
                );
            }
            return Ok(ending.len());
        }
        if !killed && start.elapsed() >= FREE_KILL_AFTER {
            // Still one of Steam's browser's helpers, not a process that
            // took over the number.
            let helpers: Vec<libc::pid_t> = left
                .iter()
                .copied()
                .filter(|pid| {
                    let process = Path::new("/proc").join(pid.to_string());
                    browser_helper(&program_name(&process), &cmdline(&process))
                })
                .collect();
            log::warn!("freeing the hardware decoder: killing {helpers:?}, still running");
            signal(&helpers, libc::SIGKILL);
            killed = true;
        }
        if start.elapsed() >= FREE_GIVE_UP {
            log::warn!("freeing the hardware decoder: {left:?} still hold it");
            return Err(std::io::Error::other(format!(
                "{} of Steam's browser's processes still hold it",
                left.len()
            )));
        }
    }
}

/// The executable's file name, else the process's own name for itself.
fn program_name(process: &Path) -> String {
    std::fs::read_link(process.join("exe"))
        .ok()
        .and_then(|exe| {
            let name = exe.file_name()?.to_string_lossy();
            Some(name.trim_end_matches(" (deleted)").to_string())
        })
        .or_else(|| std::fs::read_to_string(process.join("comm")).ok())
        .map(|name| name.trim().to_string())
        .unwrap_or_default()
}

impl V4l2Decoder {
    /// The other programs with the driver's decoder or encoder open.
    fn holders(&self) -> Vec<Holder> {
        session_holders(
            &std::fs::canonicalize(&self.device).unwrap_or_default(),
            &std::fs::canonicalize("/dev/video-enc0").unwrap_or_default(),
        )
    }

    /// The names of the other programs with the driver's decoder or
    /// encoder open now.
    pub(crate) fn other_programs(&self) -> Vec<String> {
        self.holders().into_iter().map(|h| h.name).collect()
    }

    /// Who else holds the driver when CAPTURE runs out of memory: a
    /// helper process of Steam's browser on the decoder holds buffers in
    /// the same address space, so ending it makes room.
    pub(crate) fn memory_holders(&self) -> crate::SessionHolders {
        let holders = self.holders();
        crate::SessionHolders {
            programs: holders.iter().map(|p| p.name.clone()).collect(),
            recording_blocks: false,
            nobody_else: false,
            browser_blocks: holders.iter().any(|p| p.browser > 0 && p.decoder > 0),
        }
    }

    /// [`refused`], with who holds the driver, logging the driver's error.
    pub(super) fn busy(
        &self,
        admitted: Option<u32>,
        primer: Option<(u32, u32)>,
        e: &std::io::Error,
    ) -> Error {
        let holders = self.holders();
        let refused = refused(
            self.stream_size,
            self.pixelformat == Q10C,
            admitted,
            primer,
            &holders,
        );
        log::info!("V4L2 REQBUFS output: {e}; {refused}");
        refused
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_who_holds_the_devices_by_their_open_files() {
        let dir = std::env::temp_dir().join(format!("fpx-holders-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (decoder, encoder) = (dir.join("video22"), dir.join("video23"));
        std::fs::write(&decoder, b"").unwrap();
        std::fs::write(&encoder, b"").unwrap();
        let (decoder, encoder) = (
            std::fs::canonicalize(decoder).unwrap(),
            std::fs::canonicalize(encoder).unwrap(),
        );
        // This process's own files don't count; a child holds the stand-ins.
        let _own = std::fs::File::open(&decoder).unwrap();
        let script = format!(
            "exec 3<{0} 4<{0} 5<{1}; echo ready; exec sleep 30",
            decoder.display(),
            encoder.display()
        );
        let mut child = std::process::Command::new("sh")
            .args(["-c", &script])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.stdout.take().unwrap()),
            &mut ready,
        )
        .unwrap();
        let found = session_holders(&decoder, &encoder);
        child.kill().unwrap();
        child.wait().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].decoder, found[0].encoder), (2, 1));
        assert!(!found[0].name.is_empty());
    }

    /// A stand-in for Steam's browser in a folder of its own: files for the
    /// decoder and encoder, and a shell named `steamwebhelper`.
    fn fake_browser(
        tag: &str,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
    ) {
        let dir = std::env::temp_dir().join(format!("fpx-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (decoder, encoder) = (dir.join("video-dec0"), dir.join("video-enc0"));
        std::fs::write(&decoder, b"").unwrap();
        std::fs::write(&encoder, b"").unwrap();
        let bin = dir.join("steamwebhelper");
        // Not with `fs::copy`: a program another test starts meanwhile would
        // hold the copy open for a moment, and it couldn't be run.
        let copied = std::process::Command::new("cp")
            .arg("/bin/sh")
            .arg(&bin)
            .status()
            .unwrap();
        assert!(copied.success());
        (
            std::fs::canonicalize(&decoder).unwrap(),
            std::fs::canonicalize(&encoder).unwrap(),
            bin,
            dir,
        )
    }

    /// One of its processes holding `decoder` open: a helper (`--type=`) or
    /// the main process, and one that ignores being asked to end or not.
    fn browser_process(
        bin: &Path,
        decoder: &Path,
        helper: bool,
        ignores_term: bool,
    ) -> std::process::Child {
        let trap = if ignores_term { "trap '' TERM; " } else { "" };
        let script = format!("{trap}exec 3<{}; echo ready; read _", decoder.display());
        let mut cmd = std::process::Command::new(bin);
        cmd.args(["-c", &script, "steamwebhelper"]);
        if helper {
            cmd.arg("--type=gpu-process");
        }
        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.stdout.take().unwrap()),
            &mut ready,
        )
        .unwrap();
        child
    }

    #[test]
    fn freeing_ends_only_steam_browser_helpers_holding_the_decoder() {
        let (decoder, encoder, bin, dir) = fake_browser("free");
        let mut main_proc = browser_process(&bin, &decoder, false, false);
        let mut gpu_proc = browser_process(&bin, &decoder, true, false);

        let before = session_holders(&decoder, &encoder);
        assert_eq!(
            before,
            [Holder {
                name: "steamwebhelper".into(),
                decoder: 2,
                encoder: 0,
                browser: 1,
            }]
        );
        let ended = free_steam_browser_decoder_on(&decoder, &encoder).unwrap();
        assert_eq!(ended, 1);
        assert!(gpu_proc.wait().is_ok());
        // The main browser process is still running with its file open.
        assert!(main_proc.try_wait().unwrap().is_none());
        let after = session_holders(&decoder, &encoder);
        assert_eq!(after[0].decoder, 1);
        assert_eq!(after[0].browser, 0);

        main_proc.kill().unwrap();
        main_proc.wait().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn freeing_kills_a_helper_that_stays_but_leaves_one_started_meanwhile() {
        let (decoder, encoder, bin, dir) = fake_browser("free-again");
        let mut stubborn = browser_process(&bin, &decoder, true, true);
        // As Steam would start a helper again, one opens the decoder while
        // the first is being ended.
        let again = {
            let (bin, decoder) = (bin.clone(), decoder.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                browser_process(&bin, &decoder, true, false)
            })
        };
        let start = Instant::now();
        let ended = free_steam_browser_decoder_on(&decoder, &encoder).unwrap();
        assert_eq!(ended, 1);
        // Killed once asking it to end had been ignored for a second.
        assert!(start.elapsed() >= Duration::from_secs(1));
        assert!(stubborn.wait().is_ok());
        // The one started meanwhile still runs, holding the decoder.
        let mut again = again.join().unwrap();
        assert!(again.try_wait().unwrap().is_none());
        assert_eq!(session_holders(&decoder, &encoder)[0].browser, 1);

        again.kill().unwrap();
        again.wait().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
