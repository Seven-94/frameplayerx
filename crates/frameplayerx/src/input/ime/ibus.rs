//! An IBus of our own with one input method, and the D-Bus messages it takes
//! keys in.

use super::{Composing, Ended, Input, Method, Output, Result};
use crate::platform::dbus::Bus;
use crossbeam_channel::{Receiver, Sender, select};
use egui::Key;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use zbus::message::{Message, Type};
use zbus::{DynamicType, Variant};

/// Unused this long, the method's processes are ended; the next key starts
/// them again, which takes about half a second.
const IDLE: Duration = Duration::from_secs(300);
/// How long the processes may take to start, and a key to be answered.
const PATIENCE: Duration = Duration::from_secs(5);

/// Types what comes on `inputs` with `method` until nothing does.
pub(super) fn run(
    method: Method,
    inputs: &Receiver<(u64, Input)>,
    outputs: &Sender<(u64, Output)>,
) -> Result<Ended> {
    let started = Instant::now();
    let service = Service::start(method)?;
    let mut typist = Typist::new(
        method,
        Bus::connect(retry(|| UnixStream::connect(service.address()))?)?,
        outputs,
    )?;
    log::info!(
        "{method:?} input method started in {:.2} s",
        started.elapsed().as_secs_f32()
    );
    loop {
        // Characters may come a moment after their key was answered.
        let messages = typist.bus.messages.clone();
        select! {
            recv(inputs) -> input => match input {
                Ok((field, input)) => typist.take(field, input)?,
                Err(_) => return Ok(Ended::Dropped),
            },
            recv(messages) -> message => {
                typist.hear(&message?);
                typist.show();
            }
            default(IDLE) => return Ok(Ended::Unused),
        }
    }
}

/// X's number for a key, as IBus takes it.
fn keysym(key: Key) -> Option<u32> {
    Some(match key {
        Key::Space => 0x20,
        Key::Backspace => 0xff08,
        Key::Enter => 0xff0d,
        Key::ArrowLeft => 0xff51,
        Key::ArrowUp => 0xff52,
        Key::ArrowRight => 0xff53,
        Key::ArrowDown => 0xff54,
        Key::PageUp => 0xff55,
        Key::PageDown => 0xff56,
        _ => return None,
    })
}

const IBUS: &str = "org.freedesktop.IBus";
const CONFIG: &str = "org.freedesktop.IBus.Config";
const CONTEXT: &str = "org.freedesktop.IBus.InputContext";

/// One text field's worth of conversation with IBus.
struct Typist<'a> {
    method: Method,
    bus: Bus,
    /// The path of IBus's side of it.
    context: String,
    outputs: &'a Sender<(u64, Output)>,
    field: u64,
    heard: Heard,
    shown: Composing,
}

impl<'a> Typist<'a> {
    fn new(method: Method, bus: Bus, outputs: &'a Sender<(u64, Output)>) -> Result<Self> {
        let mut typist = Typist {
            method,
            bus,
            context: String::new(),
            outputs,
            field: 0,
            heard: Heard::default(),
            shown: Composing::default(),
        };
        typist.configure()?;
        let reply = typist.call(
            IBUS,
            "/org/freedesktop/IBus",
            IBUS,
            "CreateInputContext",
            &"frameplayerx",
        )?;
        let path: zbus::OwnedObjectPath = reply.body().deserialize()?;
        typist.context = path.to_string();
        // What is being composed, its sounds and the choices come as
        // signals, rather than in windows of IBus's.
        const PREEDIT: u32 = 1;
        const AUXILIARY: u32 = 1 << 1;
        const LOOKUP_TABLE: u32 = 1 << 2;
        const FOCUS: u32 = 1 << 3;
        typist.ask(
            "SetCapabilities",
            &(PREEDIT | AUXILIARY | LOOKUP_TABLE | FOCUS),
        )?;
        typist.ask("FocusIn", &())?;
        // Not SetEngine, which some versions refuse: they have one method
        // for all they serve.
        let path = "/org/freedesktop/IBus";
        typist.call(IBUS, path, IBUS, "SetGlobalEngine", &method.engine())?;
        if method == Method::Japanese {
            const ON: u32 = 1;
            typist.ask("PropertyActivate", &("InputMode.Hiragana", ON))?;
        }
        Ok(typist)
    }

    /// Sets the Chinese methods up, through the part of IBus that keeps
    /// their settings, which takes a moment to come up. The Japanese one
    /// reads its own from a file (see [`Service::start`]).
    fn configure(&mut self) -> Result<()> {
        let section = match self.method {
            Method::Pinyin => "engine/pinyin",
            Method::Zhuyin => "engine/bopomofo",
            Method::Japanese => return Ok(()),
        };
        let simplified = self.method == Method::Pinyin;
        let page = self.method.page() as i32;
        // IBus drops what is sent to it before then.
        let started = Instant::now();
        while !self.running(CONFIG)? {
            if started.elapsed() > PATIENCE {
                return Err("IBus's settings didn't come up".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        for (name, value) in [
            ("InitSimplifiedChinese", Variant::Bool(simplified)),
            ("LookupTablePageSize", Variant::I32(page)),
        ] {
            let path = "/org/freedesktop/IBus/Config";
            let body = (section, name, &value);
            self.call(CONFIG, path, CONFIG, "SetValue", &body)?;
        }
        Ok(())
    }

    /// Whether a part of IBus has come up.
    fn running(&mut self, name: &str) -> Result<bool> {
        let (bus, path) = ("org.freedesktop.DBus", "/org/freedesktop/DBus");
        let reply = self.call(bus, path, bus, "NameHasOwner", &name)?;
        Ok(reply.body().deserialize()?)
    }

    /// Types one input and says what came of it.
    fn take(&mut self, field: u64, input: Input) -> Result<()> {
        if field != self.field {
            self.ask("Reset", &())?;
            self.heard = Heard::default();
            self.shown = Composing::default();
            self.field = field;
        }
        match input {
            Input::Letter(c) => {
                if !self.press(c as u32)? {
                    self.say(Output::Text(c.to_string()));
                }
            }
            Input::Key(key) => {
                let used = match keysym(key) {
                    Some(sym) => self.press(sym)?,
                    None => false,
                };
                if !used && key == Key::Space {
                    self.say(Output::Text(" ".into()));
                } else if !used {
                    self.say(Output::Key(key));
                }
            }
            Input::Text(text) => {
                self.finish()?;
                self.say(Output::Text(text));
            }
            Input::Pick(choice) => {
                // Zhuyin's keys are the digits too, until Down goes to the
                // choices.
                if self.method == Method::Zhuyin {
                    self.press_key(Key::ArrowDown)?;
                }
                if let Some(digit) = char::from_digit(choice as u32 + 1, 10) {
                    self.press(digit as u32)?;
                }
            }
            Input::Page { next } => {
                self.press_key(if next { Key::PageDown } else { Key::PageUp })?;
            }
            Input::Finish => self.finish()?,
            Input::Cancel => {
                const ESCAPE: u32 = 0xff1b;
                self.press(ESCAPE)?;
            }
        }
        self.show();
        Ok(())
    }

    /// Types what is being composed: the first choice in Chinese, where
    /// Enter would type the sounds.
    fn finish(&mut self) -> Result<()> {
        if self.heard.composing() {
            self.press_key(match self.method {
                Method::Pinyin | Method::Zhuyin => Key::Space,
                Method::Japanese => Key::Enter,
            })?;
        }
        Ok(())
    }

    fn press_key(&mut self, key: Key) -> Result<bool> {
        keysym(key).map_or(Ok(false), |sym| self.press(sym))
    }

    /// Presses and lets go of a key; whether the method had a use for it.
    fn press(&mut self, sym: u32) -> Result<bool> {
        const RELEASED: u32 = 1 << 30;
        let reply = self.ask("ProcessKeyEvent", &(sym, 0u32, 0u32))?;
        self.ask("ProcessKeyEvent", &(sym, 0u32, RELEASED))?;
        Ok(reply.body().deserialize()?)
    }

    fn ask(
        &mut self,
        method: &str,
        body: &(impl serde::Serialize + DynamicType),
    ) -> Result<Message> {
        let context = self.context.clone();
        self.call(IBUS, &context, CONTEXT, method, body)
    }

    /// Calls a method and waits for its answer, hearing the signals that
    /// come before it.
    fn call(
        &mut self,
        to: &str,
        path: &str,
        interface: &str,
        method: &str,
        body: &(impl serde::Serialize + DynamicType),
    ) -> Result<Message> {
        let call = Message::method_call(path, method)
            .destination(to)
            .interface(interface)
            .build(body)?;
        let serial = call.primary_header().serial_num();
        self.bus.send(&call)?;
        let deadline = Instant::now() + PATIENCE;
        loop {
            let message = self
                .bus
                .messages
                .recv_deadline(deadline)
                .map_err(|_| format!("{method}: no answer"))?;
            if message.header().reply_serial() != Some(serial) {
                self.hear(&message);
            } else if message.message_type() == Type::Error {
                return Err(format!("{method}: {message}").into());
            } else {
                return Ok(message);
            }
        }
    }

    /// Takes in one of IBus's signals.
    fn hear(&mut self, message: &Message) {
        let Some(signal) = Signal::read(message) else {
            return;
        };
        if let Some(text) = self.heard.take(signal) {
            self.say(Output::Text(text));
        }
    }

    /// Says what is being composed, if that changed.
    fn show(&mut self) {
        let now = self.heard.shown(self.method);
        if now != self.shown {
            self.shown = now.clone();
            self.say(Output::Composing(now));
        }
    }

    fn say(&self, output: Output) {
        let _ = self.outputs.send((self.field, output));
    }
}

/// The choices as IBus sends them: with some methods every page up to the
/// one shown, with others the whole list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Table {
    page: usize,
    cursor: usize,
    choices: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Signal {
    Commit(String),
    Preedit(String),
    Auxiliary(String),
    Table(Table),
}

impl Signal {
    fn read(message: &Message) -> Option<Signal> {
        if message.message_type() != Type::Signal {
            return None;
        }
        let header = message.header();
        let body = message.body();
        Some(match header.member()?.as_str() {
            "CommitText" => Signal::Commit(text(&body.deserialize().ok()?)?),
            "UpdatePreeditText" => {
                let (v, _cursor, visible): (Variant<'_>, u32, bool) = body.deserialize().ok()?;
                Signal::Preedit(text(&v).filter(|_| visible).unwrap_or_default())
            }
            "HidePreeditText" => Signal::Preedit(String::new()),
            "UpdateAuxiliaryText" => {
                let (v, visible): (Variant<'_>, bool) = body.deserialize().ok()?;
                Signal::Auxiliary(text(&v).filter(|_| visible).unwrap_or_default())
            }
            "HideAuxiliaryText" => Signal::Auxiliary(String::new()),
            "UpdateLookupTable" => {
                let (v, visible): (Variant<'_>, bool) = body.deserialize().ok()?;
                Signal::Table(table(&v).filter(|_| visible).unwrap_or_default())
            }
            "HideLookupTable" => Signal::Table(Table::default()),
            _ => return None,
        })
    }
}

/// The fields of one of IBus's objects, its name and attachments left out.
fn fields<'v, 'a>(value: &'v Variant<'a>, name: &str) -> Option<&'v [Variant<'a>]> {
    match value {
        Variant::Variant(inner) => fields(inner, name),
        Variant::Structure(s) => match s.fields() {
            [Variant::Str(n), _, fields @ ..] if n.as_str() == name => Some(fields),
            _ => None,
        },
        _ => None,
    }
}

fn text(value: &Variant<'_>) -> Option<String> {
    match fields(value, "IBusText")?.first()? {
        Variant::Str(s) => Some(s.to_string()),
        _ => None,
    }
}

fn table(value: &Variant<'_>) -> Option<Table> {
    let fields = fields(value, "IBusLookupTable")?;
    let (Variant::U32(page), Variant::U32(cursor)) = (fields.first()?, fields.get(1)?) else {
        return None;
    };
    // Between them: whether the cursor shows, whether it goes round, and
    // which way the list runs.
    let Variant::Array(choices) = fields.get(5)? else {
        return None;
    };
    Some(Table {
        page: *page as usize,
        cursor: *cursor as usize,
        choices: choices.inner().iter().filter_map(text).collect(),
    })
}

/// What IBus last said of what is being composed.
#[derive(Debug, Default)]
struct Heard {
    preedit: String,
    auxiliary: String,
    table: Table,
}

impl Heard {
    /// Takes in a signal; the text it types, if it does.
    fn take(&mut self, signal: Signal) -> Option<String> {
        match signal {
            Signal::Commit(text) => return Some(text).filter(|t| !t.is_empty()),
            Signal::Preedit(text) => self.preedit = text,
            Signal::Auxiliary(text) => self.auxiliary = text,
            Signal::Table(table) => self.table = table,
        }
        None
    }

    fn composing(&self) -> bool {
        !self.preedit.is_empty()
    }

    fn shown(&self, method: Method) -> Composing {
        if !self.composing() {
            return Composing::default();
        }
        let typed = match method {
            // The sounds, a `|` where the cursor is; the preedit is the
            // first choice.
            Method::Pinyin | Method::Zhuyin => self.auxiliary.replace('|', "").replace(',', " "),
            Method::Japanese => self.preedit.clone(),
        };
        let Table {
            page,
            cursor,
            choices,
        } = &self.table;
        let page = (*page).max(1);
        let first = cursor / page * page;
        let last = (first + page).min(choices.len());
        Composing {
            typed: typed.trim().to_string(),
            choices: choices.get(first..last).unwrap_or_default().to_vec(),
            chosen: cursor % page,
            earlier: first > 0,
            // A full page may be all the method has sent so far.
            more: last < choices.len() || last == first + page,
        }
    }
}

/// Tries something a process that is starting has to be up for.
fn retry<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let started = Instant::now();
    loop {
        match attempt() {
            Err(_) if started.elapsed() < PATIENCE => {
                std::thread::sleep(Duration::from_millis(5));
            }
            done => return done,
        }
    }
}

/// What the folders of [`Service`]s start with, then the app's process ID.
const FOLDER: &str = "frameplayerx-ime-";

/// Removes the folders of an app that closed or crashed before it could.
fn clear_left_behind(runtime: &Path) {
    for entry in std::fs::read_dir(runtime).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let pid = name
            .to_str()
            .and_then(|n| n.strip_prefix(FOLDER)?.split('-').next()?.parse().ok());
        if pid.is_some_and(|pid: u32| !Path::new("/proc").join(pid.to_string()).exists()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// IBus and the bus it needs, with a folder of their own for settings and
/// sockets. They end with this, or with the app if it crashes.
struct Service {
    dir: PathBuf,
    processes: Vec<Child>,
}

impl Service {
    fn start(method: Method) -> Result<Service> {
        // Never the folder of one still ending.
        static STARTED: AtomicU32 = AtomicU32::new(0);
        let nth = STARTED.fetch_add(1, Ordering::Relaxed);
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty());
        let runtime = runtime.map_or_else(fp_core::dirs::cache_dir, PathBuf::from);
        clear_left_behind(&runtime);
        let dir = runtime.join(format!("{FOLDER}{}-{nth}", std::process::id()));
        let mut private = std::fs::DirBuilder::new();
        private.recursive(true).mode(0o700);
        let settings = dir.join("config/glib-2.0/settings");
        private.create(&settings)?;
        std::fs::write(
            settings.join("keyfile"),
            format!(
                "[org/freedesktop/ibus/engine/anthy/common]\n\
                 input-mode=0\n\
                 show-lut-on-convert=true\n\
                 behavior-on-select-candidate=1\n\
                 half-width-space=true\n\
                 half-width-number=true\n\
                 page-size={}\n",
                method.page()
            ),
        )?;
        let mut service = Service {
            dir,
            processes: Vec::new(),
        };
        let bus = service.dir.join("bus");
        let address = format!("--address=unix:path={}", bus.display());
        service.run(
            "dbus-daemon",
            &[
                "--session",
                "--nofork",
                "--nopidfile",
                "--nosyslog",
                &address,
            ],
        )?;
        // IBus keeps its settings through it.
        retry(|| UnixStream::connect(&bus))?;
        let address = format!("--address=unix:path={}", service.address().display());
        service.run(
            "ibus-daemon",
            &["--panel=disable", "--emoji-extension=disable", &address],
        )?;
        Ok(service)
    }

    /// Where IBus listens.
    fn address(&self) -> PathBuf {
        self.dir.join("ibus")
    }

    /// Starts one of them, with nothing of the app's surroundings: Steam
    /// points programs it starts at libraries of its own.
    fn run(&mut self, program: &str, args: &[&str]) -> io::Result<()> {
        let dir = |name: &str| self.dir.join(name);
        let bus = format!("unix:path={}", dir("bus").display());
        let mut command = Command::new(Path::new("/usr/bin").join(program));
        command
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .env("HOME", &self.dir)
            .env("XDG_CONFIG_HOME", dir("config"))
            .env("XDG_CACHE_HOME", dir("cache"))
            .env("XDG_DATA_HOME", dir("data"))
            .env("XDG_RUNTIME_DIR", &self.dir)
            .env("GSETTINGS_BACKEND", "keyfile")
            .env("DBUS_SESSION_BUS_ADDRESS", bus)
            .env("IBUS_ADDRESS_FILE", dir("address"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: prctl is async-signal-safe and only marks the new process.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        self.processes.push(command.spawn()?);
        Ok(())
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // IBus first, which ends its methods as it goes.
        for process in self.processes.iter_mut().rev() {
            // SAFETY: the process is ours and not waited for yet, so its ID
            // is still its own.
            unsafe { libc::kill(process.id() as libc::pid_t, libc::SIGTERM) };
            let asked = Instant::now();
            while matches!(process.try_wait(), Ok(None)) {
                if asked.elapsed() > Duration::from_secs(1) {
                    let _ = process.kill();
                    let _ = process.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::super::Ime;
    use super::*;
    use std::collections::HashMap;
    use zbus::Structure;

    fn object<'a>(name: &'a str, fields: Vec<Variant<'a>>) -> Variant<'a> {
        let mut s = Structure::builder()
            .add_field(name)
            .add_field(HashMap::<String, Variant<'_>>::new());
        for field in fields {
            s = s.append_field(field);
        }
        Variant::Structure(s.build().unwrap())
    }

    fn ibus_text(text: &str) -> Variant<'_> {
        let none = object(
            "IBusAttrList",
            vec![Variant::new(Vec::<Variant<'_>>::new())],
        );
        object(
            "IBusText",
            vec![Variant::new(text), Variant::Variant(Box::new(none))],
        )
    }

    fn ibus_table<'a>(page: u32, cursor: u32, choices: &[&'a str]) -> Variant<'a> {
        let choices: Vec<Variant<'_>> = choices.iter().map(|c| ibus_text(c)).collect();
        object(
            "IBusLookupTable",
            vec![
                Variant::new(page),
                Variant::new(cursor),
                Variant::new(true),
                Variant::new(false),
                Variant::new(0i32),
                Variant::new(choices),
                Variant::new(Vec::<Variant<'_>>::new()),
            ],
        )
    }

    fn signal(name: &str, body: &(impl serde::Serialize + DynamicType)) -> Option<Signal> {
        let message = Message::signal("/context", CONTEXT, name)
            .build(body)
            .unwrap();
        Signal::read(&message)
    }

    #[test]
    fn signals_are_read_as_ibus_sends_them() {
        assert_eq!(
            signal("CommitText", &(ibus_text("你好"),)),
            Some(Signal::Commit("你好".into()))
        );
        assert_eq!(
            signal("UpdatePreeditText", &(ibus_text("にほん"), 3u32, true)),
            Some(Signal::Preedit("にほん".into()))
        );
        // Sent along with its text, but not to be shown.
        assert_eq!(
            signal("UpdateAuxiliaryText", &(ibus_text("ni|"), false)),
            Some(Signal::Auxiliary(String::new()))
        );
        assert_eq!(
            signal(
                "UpdateLookupTable",
                &(ibus_table(5, 1, &["日本", "二本"]), true)
            ),
            Some(Signal::Table(Table {
                page: 5,
                cursor: 1,
                choices: vec!["日本".into(), "二本".into()],
            }))
        );
        assert_eq!(signal("RegisterProperties", &(ibus_text("x"),)), None);
    }

    fn heard(preedit: &str, auxiliary: &str, table: (usize, usize, &[&str])) -> Heard {
        Heard {
            preedit: preedit.into(),
            auxiliary: auxiliary.into(),
            table: Table {
                page: table.0,
                cursor: table.1,
                choices: table.2.iter().map(|c| (*c).to_string()).collect(),
            },
        }
    }

    #[test]
    fn the_page_the_cursor_is_on_is_shown() {
        let all = ["一", "二", "三", "四", "五"];
        let shown = heard("一", "yi|", (2, 3, &all)).shown(Method::Pinyin);
        assert_eq!(shown.typed, "yi");
        assert_eq!(shown.choices, ["三", "四"]);
        assert_eq!(shown.chosen, 1);
        assert!(shown.earlier && shown.more);
        let last = heard("一", "yi|", (2, 4, &all)).shown(Method::Pinyin);
        assert_eq!(last.choices, ["五"]);
        assert!(last.earlier && !last.more);
    }

    #[test]
    fn chinese_shows_the_sounds_and_japanese_the_kana() {
        let zhuyin = heard("你好", "ㄋㄧˇ,ㄏㄠˇ|", (8, 0, &["你好"]));
        assert_eq!(zhuyin.shown(Method::Zhuyin).typed, "ㄋㄧˇ ㄏㄠˇ");
        let japanese = heard("にほん", "", (5, 0, &[])).shown(Method::Japanese);
        assert_eq!(japanese.typed, "にほん");
        assert!(japanese.choices.is_empty() && !japanese.more);
        // The sounds stay behind once the characters are typed.
        let done = heard("", "ㄋㄧˇ|", (8, 0, &[]));
        assert_eq!(done.shown(Method::Zhuyin), Composing::default());
    }

    #[test]
    fn only_folders_of_apps_that_are_gone_are_cleared() {
        let me = std::process::id();
        let dir = std::env::temp_dir().join(format!("fp-ime-{me}"));
        // Past the highest ID Linux gives out.
        let gone = dir.join(format!("{FOLDER}4194305-0"));
        let (ours, other) = (dir.join(format!("{FOLDER}{me}-0")), dir.join("pulse"));
        for d in [&gone, &ours, &other] {
            std::fs::create_dir_all(d.join("config")).unwrap();
        }
        clear_left_behind(&dir);
        assert!(!gone.exists() && ours.exists() && other.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Types `inputs` with the real method and returns the text that came
    /// out; none where this system doesn't have it.
    fn typed(method: Method, inputs: &[Input]) -> Option<String> {
        if !method.available() {
            eprintln!("no {method:?} input method here: skipped");
            return None;
        }
        let ime = Ime::start(method);
        for input in inputs {
            assert!(ime.send(input.clone()));
        }
        assert!(ime.send(Input::Finish));
        assert!(ime.send(Input::Key(Key::Escape)));
        let mut text = String::new();
        loop {
            match ime.outputs.recv_timeout(PATIENCE * 2).unwrap().1 {
                Output::Text(t) => text += &t,
                Output::Key(Key::Escape) => return Some(text),
                Output::Failed(e) => panic!("{e}"),
                Output::Key(_) | Output::Composing(_) => {}
            }
        }
    }

    fn letters(text: &str) -> Vec<Input> {
        text.chars().map(Input::Letter).collect()
    }

    #[test]
    #[ignore = "types with this system's input methods, which remember it in ~/.anthy"]
    fn the_systems_methods_type() {
        if let Some(text) = typed(Method::Pinyin, &letters("nihao")) {
            assert_eq!(text, "你好");
        }
        // Text typed as it is comes after what was being composed.
        let mut inputs = letters("dianying");
        inputs.push(Input::Text("!".into()));
        if let Some(text) = typed(Method::Pinyin, &inputs) {
            assert_eq!(text, "电影!");
        }
        if let Some(text) = typed(Method::Zhuyin, &letters("2u04u/3")) {
            assert_eq!(text, "電影");
        }
        // The third choice for one syllable.
        let mut inputs = letters("2u04");
        inputs.push(Input::Pick(2));
        if let Some(text) = typed(Method::Zhuyin, &inputs) {
            assert_eq!(text, "電");
        }
        // Digits and spaces as wide as titles have them.
        let mut inputs = letters("toukyou2");
        inputs.extend([Input::Key(Key::Enter), Input::Key(Key::Space)]);
        if let Some(text) = typed(Method::Japanese, &inputs) {
            assert_eq!(text, "とうきょう2 ");
        }
        // A space with nothing being composed.
        let mut inputs = letters("nihao");
        inputs.extend([Input::Key(Key::Space), Input::Key(Key::Space)]);
        if let Some(text) = typed(Method::Pinyin, &inputs) {
            assert_eq!(text, "你好 ");
        }
        // Cancelled, nothing is left of it.
        let mut inputs = letters("nihao");
        inputs.push(Input::Cancel);
        if let Some(text) = typed(Method::Pinyin, &inputs) {
            assert_eq!(text, "");
        }
        // Zhuyin's keys are the digits too: Down goes to its choices.
        let mut inputs = letters("2u04");
        inputs.extend([Input::Key(Key::ArrowDown), Input::Letter('3')]);
        if let Some(text) = typed(Method::Zhuyin, &inputs) {
            assert_eq!(text, "電");
        }
        // Backspace takes back a sound, then belongs to the field.
        let mut inputs = letters("nin");
        inputs.extend([Input::Key(Key::Backspace), Input::Key(Key::Space)]);
        if let Some(text) = typed(Method::Pinyin, &inputs) {
            assert_eq!(text, "你");
        }
    }
}
