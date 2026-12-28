//! 3D from a flat 2D video: a depth model run on a few of its frames a
//! second, and each eye shown the picture shifted by it.
//!
//! A pass with the eye passes' own bindings (`fs_depth_input`) draws each
//! frame small. Read back, it goes to a thread that finds the cuts, has the
//! model (`fpdepth`, on the CPU, as the GPU has no time to spare) look at
//! some, moves its answer along with the picture for the others, and works out
//! where each eye reads every point from (`depth_map.rs`). The frames
//! drawn are ones still waiting to be shown, where the decoder's buffers can
//! be read; by the time one is shown its shifts are there, and the eye passes
//! read them as one more texture.

use crate::depth_map::{self, Apart, HEIGHT, Look, SHIFTS_HEIGHT, SHIFTS_WIDTH, Scene, WIDTH};
use crate::gpu::Gpu;
use crate::mem::{self, Buffer, Image};
use crate::params::SceneParams;
use crate::pipeline::{self, Depth, PipelineDesc, ShadingRate};
use crate::{Error, Result};
use ash::vk;
use fp_media::VideoFrame;
use gpu_allocator::MemoryLocation;
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The most frames drawn a second of video; of a faster one, the frames
/// between are shown with their neighbours' shifts.
const RATE: f64 = 61.0;
/// How often the model runs, seconds of video: every other frame of a film.
/// More often looks no steadier, and heats the headset.
const ANSWERS: f64 = 0.08;
/// A frame shown this long is a still one: paused, or stalled.
const STILL: f64 = 0.25;
/// A gap this long, seconds, is a skip.
const SKIP: f64 = 0.5;
/// Shifts made for a frame this far from the one shown, seconds, don't fit it.
const NEAR: f64 = 0.12;
/// Frames drawn whose shifts aren't back at a time.
const AT_ONCE: usize = 4;
/// Made shifts kept: the shown frame's and those of the ones waiting.
const KEPT: usize = 8;
/// How long the depth takes to grow when it starts, seconds; except this soon
/// after a cut, when nobody sees it start.
const GROW: f32 = 0.4;
const AFTER_CUT: f64 = 0.2;
/// Threads the model runs on.
const THREADS: c_int = 4;
/// Degrees at which the model runs half as often, and at which the picture
/// goes flat until it is cooler than that again: the headset switches itself
/// off not far above.
const WARM: i32 = 95;
const HOT: i32 = 102;
const FEEL_EVERY: Duration = Duration::from_secs(3);
const LOG_EVERY: Duration = Duration::from_secs(10);

const INPUT: vk::Format = vk::Format::R8G8B8A8_UNORM;
const SHIFTS: vk::Format = vk::Format::R16G16_SFLOAT;

/// A frame whose depth is wanted.
#[derive(Clone, Copy, Debug)]
struct Key {
    id: u64,
    pts: f64,
    apart: Apart,
    /// Counts the resets: what was asked for before one is dropped.
    epoch: u32,
}

/// A frame to draw for the model: one waiting to be shown, or the one shown.
pub(crate) struct Want {
    key: Key,
    pub ahead: Option<Arc<VideoFrame>>,
}

struct Job {
    key: Key,
    rgba: Vec<u8>,
}

struct Shifts {
    key: Key,
    /// Numbers the video's scenes, one after another.
    scene: u32,
    /// None while the model hasn't answered for anything of the scene.
    texels: Option<Vec<u32>>,
}

type Open = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    c_int,
    c_int,
    c_int,
    *mut c_char,
    c_int,
) -> *mut c_void;
type Run = unsafe extern "C" fn(*mut c_void, *const u8, *mut f32, *mut f32) -> c_int;
type Close = unsafe extern "C" fn(*mut c_void);

/// The library that runs the depth model.
const LIBRARY: &str = if cfg!(windows) {
    "fpdepth.dll"
} else {
    "libfpdepth.so"
};

/// Where the depth model and its library are: in `depth/` beside the player,
/// or on Windows right beside it, as an update can't move a folder there while
/// a library in it is loaded. For trying it out, elsewhere.
fn folder() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("FRAMEPLAYERX_DEPTH_DIR") {
        return Some(dir.into());
    }
    let player = std::env::current_exe().ok()?;
    let beside = player.parent()?;
    Some(if cfg!(windows) {
        beside.to_path_buf()
    } else {
        beside.join("depth")
    })
}

/// Whether this copy of the player has the depth model.
pub fn is_available() -> bool {
    static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HAS.get_or_init(|| folder().is_some_and(|d| d.join(LIBRARY).is_file()))
}

/// The depth model, opened.
struct Model {
    handle: *mut c_void,
    run: Run,
    close: Close,
}

impl Model {
    fn open(dir: &Path) -> std::result::Result<Model, String> {
        let library = dir.join(LIBRARY);
        let path = |ext: &str| {
            let file = dir.join(format!("zipdepth_{WIDTH}x{HEIGHT}.ncnn.{ext}"));
            CString::new(file.to_string_lossy().as_bytes()).map_err(|e| e.to_string())
        };
        let (param, bin) = (path("param")?, path("bin")?);
        let mut why = [0 as c_char; 256];
        // SAFETY: the library is ours, built with these signatures
        // (fpdepth.h), and is never unloaded, so what is taken from it stays
        // valid.
        unsafe {
            let lib = libloading::Library::new(&library).map_err(|e| e.to_string())?;
            let lib = Box::leak(Box::new(lib));
            let open: Open = *lib.get(b"fpd_open").map_err(|e| e.to_string())?;
            let run: Run = *lib.get(b"fpd_run").map_err(|e| e.to_string())?;
            let close: Close = *lib.get(b"fpd_close").map_err(|e| e.to_string())?;
            let started = Instant::now();
            let handle = open(
                param.as_ptr(),
                bin.as_ptr(),
                WIDTH as c_int,
                HEIGHT as c_int,
                THREADS,
                why.as_mut_ptr(),
                why.len() as c_int,
            );
            if handle.is_null() {
                return Err(CStr::from_ptr(why.as_ptr()).to_string_lossy().into_owned());
            }
            log::info!(
                "3D from 2D: the depth model is ready in {:.1} s",
                started.elapsed().as_secs_f32()
            );
            Ok(Model { handle, run, close })
        }
    }

    /// The raw depth of `rgba` and how long it took, milliseconds.
    fn depth(&mut self, rgba: &[u8]) -> std::result::Result<(Vec<f32>, f32), c_int> {
        assert_eq!(rgba.len(), WIDTH * HEIGHT * 4);
        let mut out = vec![0.0f32; WIDTH * HEIGHT];
        let mut ms = 0.0;
        // SAFETY: the model reads and writes WIDTH x HEIGHT points, which both have.
        let r = unsafe { (self.run)(self.handle, rgba.as_ptr(), out.as_mut_ptr(), &mut ms) };
        if r == 0 { Ok((out, ms)) } else { Err(r) }
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        // SAFETY: opened by the same library and not used again.
        unsafe { (self.close)(self.handle) }
    }
}

/// The warmest of the headset's processor and GPU, degrees. A PC's may run
/// this hot all day, and it looks after itself.
fn temperature() -> Option<i32> {
    if fp_core::on_a_pc() {
        return None;
    }
    let zones = std::fs::read_dir("/sys/class/thermal").ok()?;
    zones
        .flatten()
        .filter_map(|z| {
            let kind = std::fs::read_to_string(z.path().join("type")).ok()?;
            (kind.starts_with("cpu") || kind.starts_with("gpu"))
                .then(|| std::fs::read_to_string(z.path().join("temp")).ok())
                .flatten()?
                .trim()
                .parse::<i32>()
                .ok()
        })
        .max()
        .map(|t| t / 1000)
}

/// What the engine's thread is told.
enum Event {
    Picture(Job),
    Answer(Answer),
    /// Nothing more is wanted, or the model failed.
    End,
}

/// What the model said of a frame of scene `scene`.
struct Answer {
    scene: u32,
    look: Arc<Look>,
    pts: f64,
    raw: Vec<f32>,
    ms: f32,
}

/// A frame for the model to look at.
struct Ask {
    scene: u32,
    look: Arc<Look>,
    pts: f64,
    rgba: Vec<u8>,
}

/// What the engine's thread says of itself.
#[derive(Default)]
struct State {
    warmth: AtomicI32,
    /// Too hot to go on for now.
    hot: AtomicBool,
    /// Since the last line in the log: the model's runs, and its time and
    /// that of the rest, microseconds.
    runs: AtomicI32,
    model_us: AtomicI32,
    rest_us: AtomicI32,
}

/// The thread the depth is made on, beside the model's own.
struct Engine {
    events: Sender<Event>,
    made: Receiver<Shifts>,
    state: Arc<State>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    fn start(dir: PathBuf) -> std::io::Result<Engine> {
        let (events, told) = channel();
        let (done, made) = channel();
        let state = Arc::new(State::default());
        let (answers, shared) = (events.clone(), state.clone());
        let thread = std::thread::Builder::new()
            .name("depth".into())
            .spawn(move || {
                // Before the threads it starts, which take after it.
                let on = keep_to_middle_cores();
                log::info!("3D from 2D: the depth model runs on cores {on:?}");
                std::thread::scope(|s| {
                    let (asks, asked) = channel::<Ask>();
                    s.spawn(move || {
                        match Model::open(&dir) {
                            Ok(model) => answer(model, &asked, &answers),
                            Err(e) => {
                                log::warn!("3D from 2D unavailable: {e} ({})", dir.display());
                            }
                        }
                        let _ = answers.send(Event::End);
                    });
                    follow(&told, &asks, &done, &shared);
                });
            })?;
        Ok(Engine {
            events,
            made,
            state,
            thread: Some(thread),
        })
    }

    /// Lets the thread end, waiting for it when `wait`.
    fn stop(mut self, wait: bool) {
        let _ = self.events.send(Event::End);
        if let Some(t) = self.thread.take().filter(|_| wait) {
            let _ = t.join();
        }
    }
}

/// Runs the model on what is asked, until nothing more can be.
fn answer(mut model: Model, asked: &Receiver<Ask>, answers: &Sender<Event>) {
    while let Ok(ask) = asked.recv() {
        let (raw, ms) = match model.depth(&ask.rgba) {
            Ok(d) => d,
            Err(e) => {
                log::warn!("3D from 2D stopped: the depth model failed ({e})");
                return;
            }
        };
        let answer = Answer {
            scene: ask.scene,
            look: ask.look,
            pts: ask.pts,
            raw,
            ms,
        };
        if answers.send(Event::Answer(answer)).is_err() {
            return;
        }
    }
}

fn follow(told: &Receiver<Event>, asks: &Sender<Ask>, done: &Sender<Shifts>, state: &State) {
    let mut follower = Follower::default();
    let mut felt: Option<Instant> = None;
    loop {
        if felt.is_none_or(|t| t.elapsed() >= FEEL_EVERY) {
            felt = Some(Instant::now());
            let warmth = temperature().unwrap_or(0);
            let was = state.hot.load(Ordering::Relaxed);
            let hot = warmth >= if was { WARM } else { HOT };
            if hot != was {
                log::info!(
                    "3D from 2D: {warmth}°C, so it {}",
                    if hot { "stops" } else { "goes on" }
                );
            }
            state.warmth.store(warmth, Ordering::Relaxed);
            state.hot.store(hot, Ordering::Relaxed);
            follower.every = ANSWERS * if warmth >= WARM { 2.0 } else { 1.0 };
        }
        let event = match told.recv_timeout(FEEL_EVERY) {
            Ok(e) => e,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let started = Instant::now();
        let ready = match event {
            Event::Picture(job) => follower.picture(job),
            Event::Answer(a) => {
                state.runs.fetch_add(1, Ordering::Relaxed);
                state
                    .model_us
                    .fetch_add((a.ms * 1000.0) as i32, Ordering::Relaxed);
                follower.answer(&a)
            }
            Event::End => return,
        };
        let us = started.elapsed().as_micros() as i32;
        state.rest_us.fetch_add(us, Ordering::Relaxed);
        if ready.into_iter().any(|s| done.send(s).is_err()) {
            return;
        }
        if let Some(ask) = follower.ask()
            && asks.send(ask).is_err()
        {
            return;
        }
    }
}

/// A frame of the scene seen lately.
struct Seen {
    key: Key,
    look: Arc<Look>,
    made: bool,
}

/// Follows the video from picture to picture and scene to scene.
struct Follower {
    /// The least time between the model's answers, seconds of video.
    every: f64,
    epoch: u32,
    number: u32,
    scene: Scene,
    seen: VecDeque<Seen>,
    /// The frame for the model to look at next, and whether it is at one.
    next: Option<Ask>,
    busy: bool,
    asked: Option<f64>,
}

impl Default for Follower {
    fn default() -> Self {
        Follower {
            every: ANSWERS,
            epoch: 0,
            number: 0,
            scene: Scene::default(),
            seen: VecDeque::new(),
            next: None,
            busy: false,
            asked: None,
        }
    }
}

impl Follower {
    fn shifts(&self, key: Key, look: &Arc<Look>) -> Shifts {
        let depth = self.scene.depth(look);
        Shifts {
            key,
            scene: self.number,
            texels: depth.map(|d| depth_map::shifts(&depth_map::grow(&d), key.apart)),
        }
    }

    /// Takes in the picture of a frame: its shifts, or its scene alone where
    /// the model hasn't answered yet.
    fn picture(&mut self, job: Job) -> Vec<Shifts> {
        let Job { key, rgba } = job;
        if key.epoch != self.epoch {
            self.epoch = key.epoch;
            self.seen.clear();
        }
        // Wanted again, deeper or less deep.
        if let Some(i) = self.seen.iter().position(|s| s.key.id == key.id) {
            self.seen[i].key = key;
            return vec![self.shifts(key, &self.seen[i].look)];
        }
        let look = Arc::new(Look::new(&rgba));
        let goes_on = self
            .seen
            .back()
            .is_some_and(|last| (key.pts - last.key.pts).abs() < SKIP && !last.look.cut_to(&look));
        if !goes_on {
            self.number += 1;
            self.scene = Scene::default();
            self.seen.clear();
            (self.next, self.asked) = (None, None);
        }
        // A scene's first picture isn't dropped for a later one.
        let first = self.next.is_some() && self.seen.iter().all(|s| !s.made);
        if !first
            && self
                .asked
                .is_none_or(|at| (key.pts - at).abs() >= self.every * 0.95)
        {
            self.asked = Some(key.pts);
            self.next = Some(Ask {
                scene: self.number,
                look: look.clone(),
                pts: key.pts,
                rgba,
            });
        }
        let shifts = self.shifts(key, &look);
        self.seen.push_back(Seen {
            key,
            look,
            made: shifts.texels.is_some(),
        });
        if self.seen.len() > KEPT {
            self.seen.pop_front();
        }
        vec![shifts]
    }

    /// Takes in what the model said, and makes the shifts of the frames that
    /// waited for it.
    fn answer(&mut self, a: &Answer) -> Vec<Shifts> {
        self.busy = false;
        if a.scene != self.number {
            return Vec::new();
        }
        self.scene.learn(&a.raw, &a.look, a.pts);
        let waited: Vec<usize> = (0..self.seen.len())
            .rev()
            .filter(|&i| !self.seen[i].made)
            .collect();
        waited
            .into_iter()
            .map(|i| {
                self.seen[i].made = true;
                self.shifts(self.seen[i].key, &self.seen[i].look)
            })
            .collect()
    }

    /// What the model is to look at now.
    fn ask(&mut self) -> Option<Ask> {
        let ask = self.next.take_if(|_| !self.busy)?;
        self.busy = true;
        Some(ask)
    }
}

/// Keeps this thread, and those it starts, on the processor's cores between
/// its slowest, where one late part holds up the rest, and its fastest, which
/// is left to the headset's drawing; and behind the player's own threads. The
/// cores, none where they are all alike.
#[cfg(target_os = "linux")]
fn keep_to_middle_cores() -> Vec<usize> {
    let speeds: Vec<(usize, u32)> = (0..libc::CPU_SETSIZE as usize)
        .map_while(|c| {
            let file = format!("/sys/devices/system/cpu/cpu{c}/cpu_capacity");
            Some((c, std::fs::read_to_string(file).ok()?.trim().parse().ok()?))
        })
        .collect();
    let of = |pick: fn(u32, u32) -> u32| speeds.iter().map(|(_, s)| *s).reduce(pick);
    let (Some(slowest), Some(fastest)) = (of(u32::min), of(u32::max)) else {
        return Vec::new();
    };
    let cores: Vec<usize> = speeds
        .iter()
        .filter(|(_, s)| (slowest + 1..fastest).contains(s))
        .map(|(c, _)| *c)
        .collect();
    // SAFETY: plain calls on this thread, with a set of our own.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 4);
        if cores.len() >= THREADS as usize {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            for &c in &cores {
                libc::CPU_SET(c, &mut set);
            }
            if libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &set) == 0 {
                return cores;
            }
        }
    }
    Vec::new()
}

#[cfg(not(target_os = "linux"))]
fn keep_to_middle_cores() -> Vec<usize> {
    Vec::new()
}

/// What happened since the last line in the log.
#[derive(Default)]
struct Tally {
    since: Option<Instant>,
    /// Pictures whose shifts, or scene, came back, and how long after they
    /// were drawn, seconds.
    back: u32,
    took: f64,
    /// Video frames first shown with shifts of their own, a neighbour's and
    /// none.
    own: u32,
    near: u32,
    none: u32,
}

impl Tally {
    fn log(&mut self, now: Instant, state: &State) {
        let since = *self.since.get_or_insert(now);
        let secs = now.saturating_duration_since(since);
        if secs < LOG_EVERY {
            return;
        }
        let secs = secs.as_secs_f32();
        let take = |v: &AtomicI32| v.swap(0, Ordering::Relaxed) as f32;
        let (runs, model, rest) = (
            take(&state.runs),
            take(&state.model_us) / 1000.0,
            take(&state.rest_us) / 1000.0,
        );
        let warmth = match state.warmth.load(Ordering::Relaxed) {
            0 => String::new(),
            t => format!("; {t}°C"),
        };
        log::info!(
            "3D from 2D: model {:.1} a second, {:.1} ms each; {:.1} pictures a second, \
             {:.1} ms each, back after {:.0} ms; video frames with their own shifts {}, \
             a neighbour's {}, none {}{warmth}",
            runs / secs,
            model / runs.max(1.0),
            self.back as f32 / secs,
            rest / self.back.max(1) as f32,
            self.took / f64::from(self.back.max(1)) * 1000.0,
            self.own,
            self.near,
            self.none,
        );
        *self = Tally {
            since: Some(now),
            ..Default::default()
        };
    }
}

#[derive(Clone, Copy)]
struct Showing {
    id: u64,
    pts: f64,
    since: Instant,
}

pub(crate) struct Depth3d {
    dir: Option<PathBuf>,
    strength: f32,
    /// How wide the whole picture is and how far away, metres.
    width: f32,
    distance: f32,
    engine: Option<Engine>,
    pass: Option<Pass>,
    failed: bool,
    epoch: u32,
    upcoming: Vec<Arc<VideoFrame>>,
    showing: Option<Showing>,
    /// What was asked for lately, newest last, and how much isn't back.
    asked: VecDeque<(Key, Instant)>,
    waiting: usize,
    /// The scene shown, and when it was cut to.
    scene: Option<u32>,
    cut: Option<Instant>,
    /// Shifts by when they were made.
    made: VecDeque<(u64, Shifts)>,
    count: u64,
    /// The shifts the eye passes read this frame, and how much of them.
    current: Option<u64>,
    amount: f32,
    stepped: Option<Instant>,
    tally: Tally,
}

impl Default for Depth3d {
    fn default() -> Self {
        Depth3d {
            dir: folder(),
            strength: 0.0,
            width: 6.0,
            distance: 4.0,
            engine: None,
            pass: None,
            failed: false,
            epoch: 0,
            upcoming: Vec::new(),
            showing: None,
            asked: VecDeque::new(),
            waiting: 0,
            scene: None,
            cut: None,
            made: VecDeque::new(),
            count: 0,
            current: None,
            amount: 0.0,
            stepped: None,
            tally: Tally::default(),
        }
    }
}

impl Depth3d {
    /// The frames waiting to be shown after this one that can be read already,
    /// soonest first.
    pub fn set_upcoming(&mut self, frames: Vec<Arc<VideoFrame>>) {
        self.upcoming = frames;
    }

    /// Whether it is on, which holds the frames that wait.
    pub fn is_on(&self) -> bool {
        self.engine.is_some()
    }

    /// Forgets the depth made, for another video.
    pub fn reset(&mut self) {
        self.epoch += 1;
        self.asked.clear();
        self.waiting = 0;
        self.made.clear();
        (self.scene, self.cut) = (None, None);
        self.showing = None;
        self.current = None;
        self.amount = 0.0;
        if let Some(pass) = &mut self.pass {
            for s in &mut pass.slots {
                s.pending = None;
            }
        }
    }

    pub fn turn_off(&mut self) {
        if let Some(e) = self.engine.take() {
            e.stop(false);
            self.reset();
        }
        self.upcoming.clear();
        self.stepped = None;
    }

    fn apart(&self) -> Apart {
        Apart::new(self.strength, self.width, self.distance)
    }

    /// Hands the picture drawn in `slot` to the model, once its fence has
    /// signalled.
    pub fn read(&mut self, slot: usize) {
        let Some((key, rgba)) = self.pass.as_mut().and_then(|p| p.take(slot)) else {
            return;
        };
        let sent = self
            .engine
            .as_ref()
            .is_some_and(|e| e.events.send(Event::Picture(Job { key, rgba })).is_ok());
        if !sent {
            self.waiting = self.waiting.saturating_sub(1);
        }
    }

    /// Gets the shifts for the video frame `shown` ready for the eye passes
    /// of `slot`, `strength` (0 to 2) deep. True when [`Self::view`] is
    /// another than before.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        slot: usize,
        slots: usize,
        layouts: (vk::PipelineLayout, Option<vk::PipelineLayout>),
        strength: f32,
        shown: (u64, f64),
        now: Instant,
    ) -> bool {
        self.strength = strength;
        if self.failed {
            return false;
        }
        if self.engine.is_none()
            && let Err(e) = self.start(gpu, layouts, slots)
        {
            log::warn!("3D from 2D unavailable: {e}");
            self.failed = true;
            return false;
        }
        self.collect();
        let (id, pts) = shown;
        let new = self.showing.is_none_or(|s| s.id != id);
        if new {
            self.showing = Some(Showing {
                id,
                pts,
                since: now,
            });
        }
        // Its own, else the nearest of its scene.
        let own = self.made.iter().find(|(_, s)| s.key.id == id);
        let scene = own.map(|(_, s)| s.scene);
        let fits = own.filter(|(_, s)| s.texels.is_some()).or_else(|| {
            let off = |s: &Shifts| (s.key.pts - pts).abs();
            self.made
                .iter()
                .filter(|(_, s)| {
                    s.texels.is_some() && off(s) < NEAR && scene.is_none_or(|n| s.scene == n)
                })
                .min_by(|(_, a), (_, b)| off(a).total_cmp(&off(b)))
        });
        if new {
            match fits {
                Some((_, s)) if s.key.id == id => self.tally.own += 1,
                Some(_) => self.tally.near += 1,
                None => self.tally.none += 1,
            }
        }
        self.current = fits.map(|(n, _)| *n);
        if let Some(scene) = scene
            && self.scene.replace(scene).is_some_and(|was| was != scene)
        {
            self.cut = Some(now);
        }
        let since = |t: Instant| now.saturating_duration_since(t).as_secs_f64();
        let dt = self.stepped.replace(now).map_or(0.0, since) as f32;
        let just_cut = self.cut.is_some_and(|t| since(t) < AFTER_CUT);
        let hot = self
            .engine
            .as_ref()
            .is_some_and(|e| e.state.hot.load(Ordering::Relaxed));
        self.amount = match self.current {
            _ if hot => (self.amount - dt / GROW).max(0.0),
            Some(_) if just_cut => 1.0,
            Some(_) => (self.amount + dt / GROW).min(1.0),
            // A gap too short to notice doesn't start it over.
            None => (self.amount - dt / GROW).max(0.0),
        };
        if let Some(e) = &self.engine {
            self.tally.log(now, &e.state);
        }
        let Some(pass) = self.pass.as_mut() else {
            return false;
        };
        let texels = self
            .current
            .and_then(|n| self.made.iter().find(|(m, _)| *m == n))
            .and_then(|(n, s)| Some((*n, s.texels.as_deref()?)));
        texels.is_some_and(|(n, texels)| pass.upload(gpu, cmd, slot, n, texels))
    }

    fn start(
        &mut self,
        gpu: &Gpu,
        layouts: (vk::PipelineLayout, Option<vk::PipelineLayout>),
        slots: usize,
    ) -> Result<()> {
        if self.pass.is_none() {
            self.pass = Some(Pass::new(gpu, layouts, slots)?);
        }
        let dir = self
            .dir
            .clone()
            .ok_or_else(|| Error::Unsupported("no folder for the depth model".into()))?;
        let engine =
            Engine::start(dir).map_err(|e| Error::Unsupported(format!("no depth thread: {e}")))?;
        self.engine = Some(engine);
        Ok(())
    }

    /// Takes in the shifts made since the last time.
    fn collect(&mut self) {
        loop {
            let Some(engine) = self.engine.as_ref() else {
                return;
            };
            match engine.made.try_recv() {
                Ok(s) => {
                    // A frame comes back twice when its scene had no depth yet.
                    let again = self.made.iter().any(|(_, m)| {
                        m.key.id == s.key.id && m.key.apart == s.key.apart && m.texels.is_none()
                    });
                    if s.key.epoch != self.epoch {
                        continue;
                    }
                    if !again {
                        self.waiting = self.waiting.saturating_sub(1);
                        let asked = self.asked.iter().rev().find(|(k, _)| k.id == s.key.id);
                        self.tally.back += 1;
                        self.tally.took += asked.map_or(0.0, |(_, at)| at.elapsed().as_secs_f64());
                    }
                    self.count += 1;
                    self.made.retain(|(_, m)| m.key.id != s.key.id);
                    self.made.push_back((self.count, s));
                    if self.made.len() > KEPT {
                        self.made.pop_front();
                    }
                }
                Err(TryRecvError::Empty) => return,
                // It has said why.
                Err(TryRecvError::Disconnected) => {
                    self.turn_off();
                    self.failed = true;
                    return;
                }
            }
        }
    }

    /// Gives `p` the depth's part of the eye passes.
    /// `distance` is how far its screen is from the eyes, metres.
    pub fn apply(&mut self, p: &mut SceneParams, distance: f32) {
        self.distance = distance.clamp(0.3, 40.0);
        self.width = p.screen.x * p.fill.x / (1.0 - 2.0 * p.crop.x).max(0.1);
        if let Some(n) = self.current {
            p.depth3d.x = self.amount;
            // Other shifts are another picture (`Shows::differs`).
            p.depth3d.y = (n % 65_536) as f32;
        }
    }

    /// The frame to draw for the model now, if there is one: each in turn,
    /// soonest first, as cuts and movement are found from one to the next.
    pub fn due(&self, now: Instant) -> Option<Want> {
        let engine = self.engine.as_ref()?;
        let showing = self.showing?;
        let rests = engine.state.hot.load(Ordering::Relaxed) && self.amount == 0.0;
        if self.waiting >= AT_ONCE || rests {
            return None;
        }
        let apart = self.apart();
        let want = |id, pts, ahead| Want {
            key: Key {
                id,
                pts,
                apart,
                epoch: self.epoch,
            },
            ahead,
        };
        let same = |k: &Key, id| k.id == id && k.apart.close_to(apart);
        let covered = |id, pts: f64| {
            self.asked
                .iter()
                .any(|(k, _)| same(k, id) || (k.id != id && (k.pts - pts).abs() < 0.95 / RATE))
        };
        let on_screen = now.saturating_duration_since(showing.since).as_secs_f64();
        if on_screen > STILL {
            let asked = self.asked.iter().any(|(k, _)| same(k, showing.id));
            return (!asked).then(|| want(showing.id, showing.pts, None));
        }
        if self.upcoming.is_empty() {
            let covered = covered(showing.id, showing.pts);
            return (!covered).then(|| want(showing.id, showing.pts, None));
        }
        let f = self.upcoming.iter().find(|f| !covered(f.id, f.pts))?;
        Some(want(f.id, f.pts, Some(f.clone())))
    }

    /// Draws `want` into `slot` for the model, `bind` binding the pipeline it
    /// is given with that frame's descriptors.
    pub fn record(
        &mut self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        slot: usize,
        want: &Want,
        tp10: bool,
        bind: impl FnOnce(vk::Pipeline),
    ) {
        let Some(pass) = self.pass.as_mut() else {
            return;
        };
        if pass.record(gpu, cmd, slot, want.key, tp10, bind) {
            self.waiting += 1;
            self.asked.push_back((want.key, Instant::now()));
            if self.asked.len() > 32 {
                self.asked.pop_front();
            }
        }
    }

    /// The shifts `slot`'s eye passes read, once there have been any.
    pub fn view(&self, slot: usize) -> Option<vk::ImageView> {
        let s = self.pass.as_ref()?.slots.get(slot)?;
        s.holds.map(|_| s.shifts.level0)
    }

    pub fn destroy(&mut self, gpu: &Gpu) {
        if let Some(e) = self.engine.take() {
            e.stop(true);
        }
        if let Some(mut p) = self.pass.take() {
            p.destroy(gpu);
        }
    }
}

struct PassSlot {
    target: Image,
    readback: Buffer,
    pending: Option<Key>,
    shifts: Image,
    staging: Buffer,
    /// Which shifts are in it.
    holds: Option<u64>,
}

/// Draws the model's pictures and holds the shifts, for each frame slot.
struct Pass {
    planar: vk::Pipeline,
    tp10: vk::Pipeline,
    slots: Vec<PassSlot>,
}

impl Pass {
    fn new(
        gpu: &Gpu,
        layouts: (vk::PipelineLayout, Option<vk::PipelineLayout>),
        slots: usize,
    ) -> Result<Pass> {
        let mut pass = Pass {
            planar: vk::Pipeline::null(),
            tp10: vk::Pipeline::null(),
            slots: Vec::new(),
        };
        if let Err(e) = pass.create(gpu, layouts, slots) {
            pass.destroy(gpu);
            return Err(e);
        }
        Ok(pass)
    }

    fn create(
        &mut self,
        gpu: &Gpu,
        (planar, tp10): (vk::PipelineLayout, Option<vk::PipelineLayout>),
        slots: usize,
    ) -> Result<()> {
        let make = |layout, tp10: bool| {
            pipeline::create(
                gpu,
                &PipelineDesc {
                    spv: if tp10 {
                        crate::SCENE_TP10_SPV
                    } else {
                        crate::SCENE_SPV
                    },
                    fragment: c"fs_depth_input",
                    layout,
                    color_format: INPUT,
                    depth: Depth::None,
                    vertex_stride: 0,
                    instance_stride: 0,
                    attributes: &[],
                    blend: false,
                    descriptor_buffer: tp10,
                    shading_rate: ShadingRate::Unused,
                },
            )
        };
        self.planar = make(planar, false)?;
        if let Some(layout) = tp10 {
            self.tp10 = make(layout, true)?;
        }
        let (w, h) = (WIDTH as u32, HEIGHT as u32);
        for _ in 0..slots {
            // Dropped half made only when out of memory, which ends the try.
            self.slots.push(PassSlot {
                target: Image::new(
                    gpu,
                    w,
                    h,
                    &[INPUT],
                    vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
                    1,
                    "depth input",
                )?,
                readback: Buffer::new(
                    gpu,
                    u64::from(w * h * 4),
                    vk::BufferUsageFlags::TRANSFER_DST,
                    MemoryLocation::GpuToCpu,
                    "depth input readback",
                )?,
                pending: None,
                shifts: Image::new(
                    gpu,
                    SHIFTS_WIDTH as u32,
                    SHIFTS_HEIGHT as u32,
                    &[SHIFTS],
                    vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
                    1,
                    "depth shifts",
                )?,
                staging: Buffer::new(
                    gpu,
                    (SHIFTS_WIDTH * SHIFTS_HEIGHT * 4) as u64,
                    vk::BufferUsageFlags::TRANSFER_SRC,
                    MemoryLocation::CpuToGpu,
                    "depth shifts upload",
                )?,
                holds: None,
            });
        }
        Ok(())
    }

    /// Copies shifts number `n` into `slot`, unless it holds them. True when
    /// they are its first.
    fn upload(
        &mut self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        slot: usize,
        n: u64,
        texels: &[u32],
    ) -> bool {
        let Some(s) = self.slots.get_mut(slot) else {
            return false;
        };
        if s.holds == Some(n) {
            return false;
        }
        let bytes: &[u8] = bytemuck::cast_slice(texels);
        s.staging.bytes()[..bytes.len()].copy_from_slice(bytes);
        let image = s.shifts.image;
        mem::barrier(
            gpu,
            cmd,
            image,
            mem::range(0, 1),
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            mem::TOP,
            mem::TRANSFER_WRITE,
        );
        // SAFETY: the slot's last submission has finished, and the buffer
        // holds the whole image.
        unsafe {
            gpu.device.cmd_copy_buffer_to_image(
                cmd,
                s.staging.buffer,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[whole(s.shifts.extent)],
            );
        }
        mem::barrier(
            gpu,
            cmd,
            image,
            mem::range(0, 1),
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            mem::TRANSFER_WRITE,
            mem::SHADER_READ,
        );
        s.holds.replace(n).is_none()
    }

    fn record(
        &mut self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        slot: usize,
        key: Key,
        tp10: bool,
        bind: impl FnOnce(vk::Pipeline),
    ) -> bool {
        let pipeline = if tp10 { self.tp10 } else { self.planar };
        let Some(s) = self.slots.get_mut(slot) else {
            return false;
        };
        if pipeline == vk::Pipeline::null() {
            return false;
        }
        let image = &s.target;
        mem::barrier(
            gpu,
            cmd,
            image.image,
            mem::range(0, 1),
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            mem::TOP,
            mem::COLOR_WRITE,
        );
        let attachment = [vk::RenderingAttachmentInfo::default()
            .image_view(image.level0)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::DONT_CARE)
            .store_op(vk::AttachmentStoreOp::STORE)];
        let area = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: image.extent,
        };
        let d = &gpu.device;
        // SAFETY: recording into the slot's command buffer, whose last
        // submission has finished; `bind`'s descriptors name planes readable
        // by the fragment shader.
        unsafe {
            d.cmd_begin_rendering(
                cmd,
                &vk::RenderingInfo::default()
                    .render_area(area)
                    .layer_count(1)
                    .color_attachments(&attachment),
            );
            d.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport {
                    width: image.extent.width as f32,
                    height: image.extent.height as f32,
                    max_depth: 1.0,
                    ..Default::default()
                }],
            );
            d.cmd_set_scissor(cmd, 0, &[area]);
            bind(pipeline);
            d.cmd_draw(cmd, 3, 1, 0, 0);
            d.cmd_end_rendering(cmd);
        }
        mem::barrier(
            gpu,
            cmd,
            image.image,
            mem::range(0, 1),
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            mem::COLOR_WRITE,
            mem::TRANSFER_READ,
        );
        let to_host = [vk::BufferMemoryBarrier2::default()
            .buffer(s.readback.buffer)
            .size(vk::WHOLE_SIZE)
            .src_stage_mask(mem::TRANSFER_WRITE.0)
            .src_access_mask(mem::TRANSFER_WRITE.1)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)];
        // SAFETY: the image is ready to copy and the buffer holds all of it.
        unsafe {
            d.cmd_copy_image_to_buffer(
                cmd,
                image.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                s.readback.buffer,
                &[whole(image.extent)],
            );
            d.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&to_host),
            );
        }
        s.pending = Some(key);
        true
    }

    fn take(&mut self, slot: usize) -> Option<(Key, Vec<u8>)> {
        let s = self.slots.get_mut(slot)?;
        let key = s.pending.take()?;
        let bytes = s.readback.bytes().get(..WIDTH * HEIGHT * 4)?;
        Some((key, bytes.to_vec()))
    }

    fn destroy(&mut self, gpu: &Gpu) {
        for mut s in self.slots.drain(..) {
            s.target.destroy(gpu);
            s.readback.destroy(gpu);
            s.shifts.destroy(gpu);
            s.staging.destroy(gpu);
        }
        // SAFETY: not in use (the renderer waits for the device), or never
        // used; nulls are ignored.
        unsafe {
            gpu.device.destroy_pipeline(self.planar, None);
            gpu.device.destroy_pipeline(self.tp10, None);
        }
    }
}

/// All of a one-layer image `extent` big, packed.
fn whole(extent: vk::Extent2D) -> vk::BufferImageCopy {
    vk::BufferImageCopy::default()
        .image_subresource(
            vk::ImageSubresourceLayers::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .layer_count(1),
        )
        .image_extent(vk::Extent3D {
            width: extent.width,
            height: extent.height,
            depth: 1,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const APART: Apart = Apart {
        near: 0.02,
        far: 0.01,
    };

    /// The frame `id` at 60 fps of the scene with `seed`'s picture.
    fn frame(id: u64, seed: f32) -> Job {
        let rgba = (0..WIDTH * HEIGHT)
            .flat_map(|i| {
                let (x, y) = ((i % WIDTH) as f32, (i / WIDTH) as f32);
                let v = (x * 0.05 + seed).sin() * (y * 0.07 + 2.0 * seed).cos();
                [(128.0 + 100.0 * v) as u8; 4]
            })
            .collect();
        Job {
            key: Key {
                id,
                pts: id as f64 / 60.0,
                apart: APART,
                epoch: 0,
            },
            rgba,
        }
    }

    fn answer_to(ask: Ask) -> Answer {
        Answer {
            scene: ask.scene,
            look: ask.look,
            pts: ask.pts,
            raw: (0..WIDTH * HEIGHT).map(|i| (i % WIDTH) as f32).collect(),
            ms: 40.0,
        }
    }

    fn with_depth(made: &[Shifts]) -> Vec<(u64, bool)> {
        made.iter()
            .map(|s| (s.key.id, s.texels.is_some()))
            .collect()
    }

    #[test]
    fn the_model_is_asked_about_some_frames_and_all_get_shifts() {
        let mut f = Follower::default();
        assert_eq!(with_depth(&f.picture(frame(0, 1.0))), [(0, false)]);
        let ask = f.ask().unwrap();
        // Those that come while it is at the first get theirs after it.
        assert_eq!(with_depth(&f.picture(frame(1, 1.0))), [(1, false)]);
        assert!(f.ask().is_none());
        assert_eq!(
            with_depth(&f.answer(&answer_to(ask))),
            [(1, true), (0, true)]
        );
        let mut asked = Vec::new();
        for id in 2..=20 {
            assert_eq!(with_depth(&f.picture(frame(id, 1.0))), [(id, true)]);
            if let Some(ask) = f.ask() {
                asked.push(id);
                assert!(f.answer(&answer_to(ask)).is_empty());
            }
        }
        assert_eq!(asked, [5, 10, 15, 20]);
    }

    #[test]
    fn a_new_scene_never_gets_the_depth_of_the_one_before() {
        let mut f = Follower::default();
        let first = f.picture(frame(0, 1.0))[0].scene;
        let old = f.ask().unwrap();
        let cut = f.picture(frame(1, 4.0));
        assert_eq!(with_depth(&cut), [(1, false)]);
        assert_ne!(cut[0].scene, first);
        // The model answers for the scene that is over, then for this one.
        assert!(f.ask().is_none());
        assert!(f.answer(&answer_to(old)).is_empty());
        assert_eq!(with_depth(&f.picture(frame(2, 4.0))), [(2, false)]);
        let ask = f.ask().unwrap();
        assert!((ask.pts - 1.0 / 60.0).abs() < 1e-9, "its first frame");
        assert_eq!(
            with_depth(&f.answer(&answer_to(ask))),
            [(2, true), (1, true)]
        );
    }

    #[test]
    fn a_frame_wanted_deeper_is_made_again_without_the_model() {
        let mut f = Follower::default();
        f.picture(frame(0, 1.0));
        let ask = f.ask().unwrap();
        f.answer(&answer_to(ask));
        let mut again = frame(0, 1.0);
        again.key.apart.near *= 2.0;
        let made = f.picture(again);
        assert_eq!(made[0].key.apart.near, 2.0 * APART.near);
        assert!(made[0].texels.is_some() && f.ask().is_none());
    }
}
