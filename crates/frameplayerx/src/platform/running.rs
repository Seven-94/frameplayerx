//! One copy of FramePlayerX at a time. Copies from different installs share
//! their settings and library, and SteamVR closes the one that is open as
//! soon as another creates a session, so a copy looks here before it touches
//! SteamVR.
//!
//! The open copy holds a lock on a file. One started meanwhile writes to a
//! file, and the open one empties it to answer that it stays.

use std::fs::{File, TryLockError};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long the open copy may take to answer, or to close if it is doing
/// that, before it counts as frozen.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// The file the open copy locks.
const LOCK: &str = "running.lock";
/// The file one started meanwhile writes to: the same, but Windows lets
/// nobody else write to a locked file.
const ASKS: &str = if cfg!(windows) { "running.asked" } else { LOCK };
/// How often the open copy looks whether another was started.
const LOOK_EVERY: Duration = Duration::from_millis(250);

/// What a new copy is to do.
pub enum Start {
    Run(Running),
    /// Quit: another is open, and says so in the headset.
    AlreadyOpen,
}

/// Held by the open copy until it has saved.
pub struct Running {
    /// The locked file, and the one other copies write to.
    files: Option<(File, File)>,
    look_at: Instant,
    /// Why this copy runs without knowing that it is the only one, for the
    /// log.
    pub warning: Option<String>,
}

impl Running {
    fn new(files: Option<(File, File)>, warning: Option<String>) -> Running {
        Running {
            files,
            look_at: Instant::now(),
            warning,
        }
    }

    /// Whether another copy was started since the last call. It has its
    /// answer then, and quits.
    pub fn another_started(&mut self) -> bool {
        let Some((_, asks)) = &self.files else {
            return false;
        };
        if Instant::now() < self.look_at {
            return false;
        }
        self.look_at = Instant::now() + LOOK_EVERY;
        asks.metadata().is_ok_and(|m| m.len() > 0) && asks.set_len(0).is_ok()
    }
}

/// Takes the lock in the data folder `dir`, waiting for a copy that is
/// closing. One that doesn't answer is frozen, which is no reason not to
/// start: SteamVR closes it.
pub fn start(dir: &Path) -> Start {
    start_within(dir, ANSWER_WITHIN)
}

fn start_within(dir: &Path, limit: Duration) -> Start {
    let without_lock = |why: String| Start::Run(Running::new(None, Some(why)));
    let open = |name| {
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(name))
    };
    let files = std::fs::create_dir_all(dir).and_then(|()| Ok((open(LOCK)?, open(ASKS)?)));
    let (lock, mut asks) = match files {
        Ok(files) => files,
        Err(e) => return without_lock(format!("cannot tell whether another copy is open: {e}")),
    };
    let since = Instant::now();
    let mut asked = false;
    loop {
        match lock.try_lock() {
            Ok(()) => {
                // Left by a copy that asked one that was closing.
                let _ = asks.set_len(0);
                return Start::Run(Running::new(Some((lock, asks)), None));
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => {
                return without_lock(format!("cannot tell whether another copy is open: {e}"));
            }
        }
        if !asked {
            asked = asks.write_all(b"?").is_ok();
        } else if asks.metadata().is_ok_and(|m| m.len() == 0) {
            return Start::AlreadyOpen;
        }
        if since.elapsed() >= limit {
            return without_lock("the copy that is open doesn't answer; starting anyway".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("fp-running-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn run(dir: &Path, limit: Duration) -> Running {
        match start_within(dir, limit) {
            Start::Run(r) => r,
            Start::AlreadyOpen => panic!("turned away"),
        }
    }

    #[test]
    fn a_second_copy_is_turned_away_and_the_open_one_told() {
        let dir = data_dir("told");
        let mut open = run(&dir, Duration::ZERO);
        assert!(open.warning.is_none());
        assert!(!open.another_started());
        let second = std::thread::spawn({
            let dir = dir.clone();
            move || start_within(&dir, Duration::from_secs(20))
        });
        let since = Instant::now();
        while !open.another_started() {
            assert!(since.elapsed() < Duration::from_secs(15), "never told");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(second.join().unwrap(), Start::AlreadyOpen));
        std::thread::sleep(LOOK_EVERY);
        assert!(!open.another_started(), "told once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_copy_started_while_another_closes_waits_for_it() {
        let dir = data_dir("closing");
        let closing = run(&dir, Duration::ZERO);
        let second = std::thread::spawn({
            let dir = dir.clone();
            move || run(&dir, Duration::from_secs(20))
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(!second.is_finished());
        drop(closing);
        let mut second = second.join().unwrap();
        assert!(second.warning.is_none());
        assert!(!second.another_started(), "its own question is no other's");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_frozen_copy_keeps_no_other_from_starting() {
        let dir = data_dir("frozen");
        let _frozen = run(&dir, Duration::ZERO);
        assert!(run(&dir, Duration::from_millis(120)).warning.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
