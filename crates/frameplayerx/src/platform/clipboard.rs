//! Copying and pasting in text fields, with the headset's other apps too.
//!
//! SteamOS runs Steam, its browser included, on one X display and the apps
//! Steam starts on another, each with a clipboard of its own. So a paste
//! takes whatever was copied last on any of them, and what is copied here is
//! offered on all.
//!
//! An X clipboard holds no text: the app that copied it hands it over when
//! asked, which a thread here does for as long as FramePlayerX runs. Another
//! app's text is read only when something is pasted.

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt, CreateWindowAux, EventMask, PropMode, SELECTION_NOTIFY_EVENT,
    SelectionNotifyEvent, SelectionRequestEvent, Timestamp, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// How long another app has to hand over what was copied in it.
const PATIENCE: Duration = Duration::from_millis(500);
/// A paste stops after this many characters: the fields hold addresses and
/// passwords, and laying out a whole copied page would hold up the picture.
const LONGEST: usize = 10_000;
/// Where X servers listen, a socket for each display.
const SOCKETS: &str = "/tmp/.X11-unix";

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        TIMESTAMP,
        UTF8_STRING,
        PLAIN_TEXT: b"text/plain;charset=utf-8",
        FRAMEPLAYERX_PASTE,
        FRAMEPLAYERX_TIME,
    }
}

enum Ask {
    Copy(String),
    Paste,
}

/// The clipboard; its thread starts the first time it is used.
#[derive(Default)]
pub struct Clipboard {
    worker: Option<Worker>,
}

struct Worker {
    asks: Sender<Ask>,
    /// A byte here wakes the thread, and closing it ends it.
    wake: UnixStream,
    pasted: Receiver<Option<String>>,
}

impl Clipboard {
    pub fn copy(&mut self, text: String) {
        self.ask(Ask::Copy(text));
    }

    /// Asks for the text copied last, which comes from [`Self::pasted`].
    pub fn paste(&mut self) {
        self.ask(Ask::Paste);
    }

    /// The text a paste has brought, or `Some(None)` when there was none.
    pub fn pasted(&self) -> Option<Option<String>> {
        self.worker.as_ref()?.pasted.try_recv().ok()
    }

    fn ask(&mut self, ask: Ask) {
        if self.worker.is_none() {
            // Tests leave the clipboard of whoever runs them alone.
            let displays = if cfg!(test) { Vec::new } else { displays };
            match Worker::start(displays) {
                Ok(worker) => self.worker = Some(worker),
                Err(e) => log::warn!("clipboard: {e}"),
            }
        }
        let sent = self.worker.as_mut().map(|w| w.ask(ask));
        if sent == Some(false) {
            self.worker = None;
        }
    }
}

impl Worker {
    /// `displays` says which displays there are, asked again at each use.
    fn start(displays: fn() -> Vec<u16>) -> io::Result<Worker> {
        let (asks, asked) = unbounded();
        let (answers, pasted) = unbounded();
        let (wake, woken) = UnixStream::pair()?;
        std::thread::Builder::new()
            .name("fp-clipboard".into())
            .spawn(move || run(displays, &asked, woken, &answers))?;
        Ok(Worker { asks, wake, pasted })
    }

    fn ask(&mut self, ask: Ask) -> bool {
        self.asks.send(ask).is_ok() && self.wake.write_all(&[0]).is_ok()
    }
}

/// The X displays of the user running the app: its own first, then the
/// others that are theirs, as Steam's is.
fn displays() -> Vec<u16> {
    let own = std::env::var("DISPLAY")
        .ok()
        .and_then(|d| local_display(&d));
    let me = std::fs::metadata("/proc/self").map(|m| m.uid()).ok();
    let mut others: Vec<u16> = std::fs::read_dir(SOCKETS)
        .into_iter()
        .flatten()
        .flatten()
        // Anyone can put a socket there, and would be handed what is copied.
        .filter(|s| me.is_some() && s.metadata().map(|m| m.uid()).ok() == me)
        .filter_map(|s| s.file_name().to_str()?.strip_prefix('X')?.parse().ok())
        .filter(|n| Some(*n) != own)
        .collect();
    others.sort_unstable();
    own.into_iter().chain(others).collect()
}

/// The number of a display on this machine: 1 for `:1` or `:1.0`.
fn local_display(name: &str) -> Option<u16> {
    let number = name.strip_prefix(':')?;
    number.split('.').next()?.parse().ok()
}

fn run(
    displays: fn() -> Vec<u16>,
    asked: &Receiver<Ask>,
    mut woken: UnixStream,
    answers: &Sender<Option<String>>,
) {
    let mut open: Vec<Display> = Vec::new();
    // Kept for a system with no X display at all.
    let mut copied: Option<Rc<str>> = None;
    loop {
        loop {
            let ask = match asked.try_recv() {
                Ok(ask) => ask,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            };
            connect(&mut open, &displays());
            match ask {
                Ask::Copy(text) => {
                    let text: Rc<str> = text.into();
                    each(&mut open, |d| d.copy(&text));
                    copied = Some(text);
                }
                Ask::Paste => {
                    let text = newest(&mut open, copied.as_deref());
                    if answers.send(text).is_err() {
                        return;
                    }
                }
            }
        }
        each(&mut open, Display::serve);
        let streams = std::iter::once(woken.as_raw_fd()).chain(open.iter().map(Display::fd));
        if let Err(e) = wait(streams, None) {
            log::warn!("clipboard: {e}");
            return;
        }
        if !drain(&mut woken) {
            return;
        }
    }
}

/// Connects to those of `wanted` that aren't open yet.
fn connect(open: &mut Vec<Display>, wanted: &[u16]) {
    for &number in wanted {
        if open.iter().any(|d| d.number == number) {
            continue;
        }
        match Display::open(number) {
            Ok(display) => open.push(display),
            Err(e) => log::debug!("clipboard of display {number}: {e}"),
        }
    }
}

/// Runs `f` for each display, leaving out from then on one that is gone.
fn each<T>(open: &mut Vec<Display>, mut f: impl FnMut(&mut Display) -> Result<T>) -> Vec<T> {
    let mut results = Vec::new();
    open.retain_mut(|d| match f(d) {
        Ok(result) => {
            results.push(result);
            true
        }
        Err(e) => {
            log::debug!("clipboard of display {}: {e}", d.number);
            false
        }
    });
    results
}

/// The text copied last: another app's before `copied`, ours, as each took a
/// clipboard from us that we had offered it on; of several, the newest.
fn newest(open: &mut Vec<Display>, copied: Option<&str>) -> Option<String> {
    let clips = each(open, Display::read);
    let ours = clips.is_empty() || clips.iter().any(|c| matches!(c, Clip::Ours));
    let mut theirs: Option<(Option<Timestamp>, String)> = None;
    for clip in clips {
        let Clip::Theirs { since, text } = clip else {
            continue;
        };
        if theirs.as_ref().is_none_or(|t| later(since, t.0)) {
            theirs = Some((since, text));
        }
    }
    let text = match theirs {
        Some((_, text)) => text,
        None => copied.filter(|_| ours)?.to_string(),
    };
    // Copying a line often takes its end along.
    let text: String = text
        .trim_matches(['\r', '\n', '\0'])
        .chars()
        .take(LONGEST)
        .collect();
    (!text.is_empty()).then_some(text)
}

/// Whether the copy made at `a` is newer than the one at `b`. Every X server
/// goes by the system's clock in milliseconds, which starts over after 49
/// days. A copy that doesn't say when it was made counts as older.
fn later(a: Option<Timestamp>, b: Option<Timestamp>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => (a.wrapping_sub(b) as i32) > 0,
        (a, b) => a.is_some() && b.is_none(),
    }
}

/// What a display's clipboard has.
enum Clip {
    /// What was copied here.
    Ours,
    Theirs {
        since: Option<Timestamp>,
        text: String,
    },
    /// Nothing, or no text.
    Nothing,
}

struct Display {
    number: u16,
    conn: RustConnection,
    /// Never shown: it owns the clipboard and takes what is pasted.
    window: Window,
    atoms: Atoms,
    /// What was copied here, and when, while this clipboard has it.
    ours: Option<(Timestamp, Rc<str>)>,
}

impl Display {
    fn open(number: u16) -> Result<Display> {
        // Over its socket alone, never the network.
        let (conn, screen) = RustConnection::connect(Some(&format!("unix/:{number}")))?;
        let atoms = Atoms::new(&conn)?.reply()?;
        let window = conn.generate_id()?;
        conn.create_window(
            0,
            window,
            conn.setup().roots[screen].root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?
        .check()?;
        Ok(Display {
            number,
            conn,
            window,
            atoms,
            ours: None,
        })
    }

    fn fd(&self) -> i32 {
        self.conn.stream().as_raw_fd()
    }

    /// Takes this clipboard, to hand out `text`.
    fn copy(&mut self, text: &Rc<str>) -> Result<()> {
        // A change to a property of ours tells the server's time.
        self.conn.change_property8(
            PropMode::APPEND,
            self.window,
            self.atoms.FRAMEPLAYERX_TIME,
            AtomEnum::STRING,
            &[],
        )?;
        let changed = self.atoms.FRAMEPLAYERX_TIME;
        let now = self.await_event(|e| match e {
            Event::PropertyNotify(e) if e.atom == changed => Some(e.time),
            _ => None,
        })?;
        let now = now.ok_or("no answer")?;
        self.conn
            .set_selection_owner(self.window, self.atoms.CLIPBOARD, now)?;
        self.ours = (self.owner()? == self.window).then(|| (now, text.clone()));
        Ok(())
    }

    fn owner(&self) -> Result<Window> {
        let owner = self.conn.get_selection_owner(self.atoms.CLIPBOARD)?;
        Ok(owner.reply()?.owner)
    }

    fn read(&mut self) -> Result<Clip> {
        let owner = self.owner()?;
        if owner == self.window {
            return Ok(Clip::Ours);
        }
        if owner == x11rb::NONE {
            return Ok(Clip::Nothing);
        }
        let mut text = None;
        for target in [self.atoms.UTF8_STRING, self.atoms.PLAIN_TEXT] {
            text = self.convert(target)?.filter(|p| p.0 == 8);
            if text.is_some() {
                break;
            }
        }
        let Some((_, text)) = text else {
            return Ok(Clip::Nothing);
        };
        let since = self.convert(self.atoms.TIMESTAMP)?;
        Ok(Clip::Theirs {
            since: since
                .filter(|p| p.0 == 32)
                .and_then(|p| p.1.try_into().ok())
                .map(Timestamp::from_ne_bytes),
            text: String::from_utf8_lossy(&text).into_owned(),
        })
    }

    /// Asks the clipboard's owner for `target`: how many bits a value has,
    /// and the values, or None when it hasn't got that or doesn't answer.
    /// Something huge comes in parts, and is left.
    fn convert(&mut self, target: u32) -> Result<Option<(u8, Vec<u8>)>> {
        let property = self.atoms.FRAMEPLAYERX_PASTE;
        self.conn.convert_selection(
            self.window,
            self.atoms.CLIPBOARD,
            target,
            property,
            x11rb::CURRENT_TIME,
        )?;
        let given = self.await_event(|e| match e {
            Event::SelectionNotify(e) if e.target == target => Some(e.property),
            _ => None,
        })?;
        if given.is_none_or(|p| p == x11rb::NONE) {
            return Ok(None);
        }
        // Counted in fours of bytes, the most a character takes.
        let most = LONGEST as u32;
        let value = self
            .conn
            .get_property(true, self.window, property, AtomEnum::ANY, 0, most)?;
        let value = value.reply()?;
        Ok(Some((value.format, value.value)))
    }

    /// Waits for the event `wanted` picks, answering other apps meanwhile;
    /// None when it takes too long.
    fn await_event<T>(&mut self, wanted: impl Fn(&Event) -> Option<T>) -> Result<Option<T>> {
        let until = Instant::now() + PATIENCE;
        self.conn.flush()?;
        loop {
            while let Some(event) = self.conn.poll_for_event()? {
                if let Some(found) = wanted(&event) {
                    return Ok(Some(found));
                }
                self.handle(&event)?;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            wait([self.fd()], Some(left))?;
        }
    }

    /// Answers what has come in.
    fn serve(&mut self) -> Result<()> {
        while let Some(event) = self.conn.poll_for_event()? {
            self.handle(&event)?;
        }
        self.conn.flush()?;
        Ok(())
    }

    fn handle(&mut self, event: &Event) -> Result<()> {
        match event {
            Event::SelectionRequest(request) => self.hand_over(request)?,
            // Copied elsewhere on this display.
            Event::SelectionClear(e) if e.selection == self.atoms.CLIPBOARD => self.ours = None,
            _ => {}
        }
        Ok(())
    }

    /// Gives another app what was copied here, in the form it asks for.
    fn hand_over(&self, request: &SelectionRequestEvent) -> Result<()> {
        let atoms = &self.atoms;
        let (to, target) = (request.requestor, request.target);
        // Older apps leave the property out.
        let property = match request.property {
            x11rb::NONE => target,
            property => property,
        };
        let replace = PropMode::REPLACE;
        let mut given = true;
        match &self.ours {
            Some((_, text)) if target == atoms.UTF8_STRING || target == atoms.PLAIN_TEXT => {
                self.conn
                    .change_property8(replace, to, property, target, text.as_bytes())?;
            }
            Some((since, _)) if target == atoms.TIMESTAMP => {
                self.conn
                    .change_property32(replace, to, property, AtomEnum::INTEGER, &[*since])?;
            }
            Some(_) if target == atoms.TARGETS => {
                let targets = [
                    atoms.TARGETS,
                    atoms.TIMESTAMP,
                    atoms.UTF8_STRING,
                    atoms.PLAIN_TEXT,
                ];
                self.conn
                    .change_property32(replace, to, property, AtomEnum::ATOM, &targets)?;
            }
            _ => given = false,
        }
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: to,
            selection: request.selection,
            target,
            property: if given { property } else { x11rb::NONE },
        };
        self.conn
            .send_event(false, to, EventMask::NO_EVENT, notify)?;
        self.conn.flush()?;
        Ok(())
    }
}

/// Sleeps until one of `streams` has something to read, or `most` has passed.
fn wait(streams: impl IntoIterator<Item = i32>, most: Option<Duration>) -> io::Result<()> {
    let mut fds: Vec<libc::pollfd> = streams
        .into_iter()
        .map(|fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    let ms = most.map_or(-1, |m| m.as_millis() as libc::c_int + 1);
    // SAFETY: `fds` is an array of that many pollfds, alive through the call.
    let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
    if ready < 0 {
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
    Ok(())
}

/// Takes the bytes that woke the thread; false once the app has let go of it.
fn drain(woken: &mut UnixStream) -> bool {
    let mut bytes = [0; 16];
    let _ = woken.set_nonblocking(true);
    match woken.read(&mut bytes) {
        Ok(read) => read > 0,
        Err(e) => e.kind() == io::ErrorKind::WouldBlock,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `ask` brings.
    fn paste(worker: &mut Worker) -> Option<String> {
        assert!(worker.ask(Ask::Paste));
        let pasted = worker.pasted.recv_timeout(Duration::from_secs(5));
        pasted.expect("an answer")
    }

    #[test]
    fn only_displays_on_this_machine_count() {
        assert_eq!(local_display(":0"), Some(0));
        assert_eq!(local_display(":1.0"), Some(1));
        assert_eq!(local_display("nas:0"), None);
        assert_eq!(local_display(""), None);
    }

    #[test]
    fn the_newer_copy_wins_across_the_clock_starting_over() {
        assert!(later(Some(20), Some(10)));
        assert!(!later(Some(10), Some(20)));
        assert!(!later(Some(10), Some(10)));
        assert!(later(Some(5), Some(u32::MAX - 5)));
        assert!(later(Some(1), None));
        assert!(!later(None, Some(1)));
        assert!(!later(None, None));
    }

    /// Without a display it still copies from one field to another.
    #[test]
    fn copies_and_pastes_within_the_app_without_a_display() {
        let mut worker = Worker::start(Vec::new).unwrap();
        assert_eq!(paste(&mut worker), None);
        assert!(worker.ask(Ask::Copy("smb://nas/films\n".into())));
        assert_eq!(paste(&mut worker).as_deref(), Some("smb://nas/films"));
        assert!(worker.ask(Ask::Copy("é".repeat(LONGEST + 5))));
        let cut = paste(&mut worker).unwrap();
        assert_eq!(cut.chars().count(), LONGEST);
        assert!(worker.ask(Ask::Copy("\n".into())));
        assert_eq!(paste(&mut worker), None);
    }

    /// On the headset, whose clipboards it writes to: Steam's display, the
    /// one apps get, and what is copied on either.
    #[test]
    #[ignore = "writes to the clipboard of every display"]
    fn pastes_the_newest_copy_of_every_display() {
        let numbers = displays();
        assert!(numbers.len() > 1, "one display: {numbers:?}");
        // Two apps, each on every display, as Steam's browser and a game are.
        let mut app = Worker::start(displays).unwrap();
        let mut other = Vec::new();
        connect(&mut other, &numbers);
        assert_eq!(other.len(), numbers.len());
        let serve = |other: &mut Vec<Display>, app: &mut Worker| {
            assert!(app.ask(Ask::Paste));
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                each(other, Display::serve);
                if let Ok(pasted) = app.pasted.recv_timeout(Duration::from_millis(5)) {
                    return pasted;
                }
                assert!(Instant::now() < until, "no answer");
            }
        };
        for (i, number) in numbers.iter().enumerate() {
            let text: Rc<str> = format!("copied on {number}, héllo 日本").into();
            other[i].copy(&text).unwrap();
            let pasted = serve(&mut other, &mut app);
            assert_eq!(pasted.as_deref(), Some(&*text));
        }
        // The first display again: newer now than the other's.
        std::thread::sleep(Duration::from_millis(20));
        other[0].copy(&"again".into()).unwrap();
        assert_eq!(serve(&mut other, &mut app).as_deref(), Some("again"));

        // Copied here, it is on every display.
        assert!(app.ask(Ask::Copy("from the app".into())));
        assert_eq!(serve(&mut other, &mut app).as_deref(), Some("from the app"));
        for clip in each(&mut other, Display::read) {
            let Clip::Theirs { since, text } = clip else {
                panic!("not offered");
            };
            assert_eq!(text, "from the app");
            assert!(since.is_some());
        }
        // Then copied elsewhere, on one of them.
        other[0].copy(&"newer".into()).unwrap();
        assert_eq!(serve(&mut other, &mut app).as_deref(), Some("newer"));
    }
}
