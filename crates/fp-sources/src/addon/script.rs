//! Runs an add-on's script: QuickJS with nothing in reach but the functions
//! given to it here. Each call starts afresh, in its own runtime, so one
//! can't harm the next, and is stopped when it takes too long.

use super::Host;
use crate::http::HttpReply;
use base64::Engine;
use rquickjs::convert::List;
use rquickjs::function::Func;
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Function, Object, Runtime, Value};
use serde::Deserialize;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use url::Url;

const MEMORY: usize = 192 << 20;
const STACK: usize = 1 << 20;
/// The thread a script runs on has room for [`STACK`] and our own frames.
const THREAD_STACK: usize = 4 << 20;
/// How long a script may compute, waiting for answers aside.
const BUSY: Duration = Duration::from_secs(5);
/// Requests under way at once; the others wait their turn.
const AT_ONCE: usize = 8;
/// Requests in one call.
const MOST: usize = 500;
const MAX_REPLY: u64 = 16 << 20;
/// How long a site gets to answer when the script doesn't say.
const ANSWER: Duration = Duration::from_secs(15);
const REDIRECTS: usize = 5;

/// Why a call gave nothing.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Failure {
    /// The script's own words, or the engine's about it.
    Said(String),
    /// No answer in the time a call has.
    Slow,
    /// It computed for [`BUSY`] without end.
    Stuck,
}

/// Calls `function` of `script` with the JSON array `args`, and returns what
/// it gives as JSON; `None` when the script has no such function. `globals`
/// are put in its reach under their names.
pub(super) fn call(
    host: &Arc<Host>,
    script: &str,
    globals: &serde_json::Value,
    function: &str,
    args: &serde_json::Value,
    limit: Duration,
) -> Result<Option<String>, Failure> {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("add-on".into())
            .stack_size(THREAD_STACK)
            .spawn_scoped(s, || run(host, script, globals, function, args, limit))
            .map_err(|e| Failure::Said(e.to_string()))?
            .join()
            .unwrap_or_else(|_| Err(Failure::Said("the script engine failed".into())))
    })
}

/// Counts the time a script computes.
#[derive(Clone, Default)]
struct Clock {
    used: Rc<Cell<Duration>>,
    since: Rc<Cell<Option<Instant>>>,
    out: Rc<Cell<bool>>,
}

impl Clock {
    fn while_busy<T>(&self, f: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        self.since.set(Some(start));
        let out = f();
        self.since.set(None);
        self.used.set(self.used.get() + start.elapsed());
        out
    }

    /// Asked by the engine every so often: whether to stop.
    fn is_out(&self) -> bool {
        let now = self.since.get().map_or(Duration::ZERO, |s| s.elapsed());
        if self.used.get() + now > BUSY {
            self.out.set(true);
        }
        self.out.get()
    }
}

#[derive(Deserialize)]
struct Request {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    /// Seconds.
    timeout: Option<f64>,
}

impl Request {
    fn patience(&self) -> Duration {
        self.timeout
            .and_then(|t| Duration::try_from_secs_f64(t).ok())
            .map_or(ANSWER, |t| {
                t.clamp(Duration::from_millis(100), Duration::from_secs(60))
            })
    }
}

type Answer = Result<(String, HttpReply), String>;

/// The requests of one call.
struct Requests {
    host: Arc<Host>,
    waiting: VecDeque<(u32, Request)>,
    /// Those under way, by when their time is up.
    sent: HashMap<u32, (Instant, Duration)>,
    asked: usize,
    answers: Sender<(u32, Answer)>,
}

impl Requests {
    /// Takes a request on; why not, otherwise.
    fn ask(&mut self, id: u32, request: &str) -> Option<String> {
        let request: Request = match serde_json::from_str(request) {
            Ok(r) => r,
            Err(e) => return Some(e.to_string()),
        };
        let url = match Url::parse(&request.url) {
            Ok(url) => url,
            Err(e) => return Some(format!("not an address: {e}")),
        };
        if let Some(why) = self.host.reach.refuses(&url) {
            return Some(why);
        }
        self.asked += 1;
        if self.asked > MOST {
            return Some(format!("over {MOST} requests"));
        }
        self.waiting.push_back((id, request));
        None
    }

    fn send(&mut self) {
        while self.sent.len() < AT_ONCE
            && let Some((id, request)) = self.waiting.pop_front()
        {
            let patience = request.patience();
            self.sent.insert(id, (Instant::now() + patience, patience));
            let (host, answers) = (self.host.clone(), self.answers.clone());
            let started = std::thread::Builder::new()
                .name("add-on-fetch".into())
                .spawn(move || {
                    let _ = answers.send((id, fetch(&host, &request)));
                });
            if let Err(e) = started {
                let _ = self.answers.send((id, Err(e.to_string())));
            }
        }
    }

    /// Those whose time is up, with how long that was.
    fn late(&mut self) -> Vec<(u32, Duration)> {
        let now = Instant::now();
        let late: Vec<_> = self
            .sent
            .iter()
            .filter(|(_, (until, _))| *until <= now)
            .map(|(id, (_, patience))| (*id, *patience))
            .collect();
        for (id, _) in &late {
            self.sent.remove(id);
        }
        late
    }

    fn next_late(&self) -> Option<Instant> {
        self.sent.values().map(|(until, _)| *until).min()
    }
}

/// Sends `request`, and follows where it is sent on to: a site may have its
/// files at another, though not in the home network ([`ForScript`]).
///
/// [`ForScript`]: super::reach::ForScript
fn fetch(host: &Host, request: &Request) -> Answer {
    let mut url = Url::parse(&request.url).map_err(|e| e.to_string())?;
    let mut method = request.method.as_str();
    let mut body = request.body.as_deref().map(str::as_bytes);
    // The transport's own.
    const OURS: [&str; 5] = [
        "host",
        "connection",
        "content-length",
        "transfer-encoding",
        "accept-encoding",
    ];
    let mut headers: Vec<(&str, &str)> = request
        .headers
        .iter()
        .filter(|(n, _)| !OURS.iter().any(|o| n.eq_ignore_ascii_case(o)))
        .map(|(n, v)| (n.as_str(), v.as_str()))
        .collect();
    for _ in 0..=REDIRECTS {
        let reply = host
            .script_client
            .request_no_status_retry(method, url.as_str(), &headers, body, MAX_REPLY)
            .map_err(|e| said(&e, &url))?;
        let next = matches!(reply.status, 301 | 302 | 303 | 307 | 308)
            .then(|| reply.header("location"))
            .flatten()
            .and_then(|to| url.join(to).ok());
        let Some(next) = next else {
            return Ok((url.to_string(), reply));
        };
        if !matches!(next.scheme(), "http" | "https") {
            return Err(format!("{} sent it on to an app", server_of(&url)));
        }
        if next.origin() != url.origin() {
            headers.retain(|(n, _)| {
                !n.eq_ignore_ascii_case("authorization") && !n.eq_ignore_ascii_case("cookie")
            });
        }
        if reply.status == 303 || (matches!(reply.status, 301 | 302) && method == "POST") {
            method = "GET";
            body = None;
        }
        url = next;
    }
    Err(format!("{} sent it on too often", server_of(&url)))
}

/// The server of `url`: a path or query can hold a key.
pub(super) fn server_of(url: &Url) -> String {
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    format!("{}{port}", url.host_str().unwrap_or_default())
}

/// What went wrong with `url`, without more of it than its server.
fn said(e: &crate::Error, url: &Url) -> String {
    let server = server_of(url);
    match e {
        crate::Error::Unreachable(_) => format!("no connection to {server}"),
        crate::Error::Silent { .. } => format!("no answer from {server}"),
        crate::Error::Http { message, .. } => format!("{server}: {message}"),
        _ => format!("{server} couldn't be read"),
    }
}

fn run(
    host: &Arc<Host>,
    script: &str,
    globals: &serde_json::Value,
    function: &str,
    args: &serde_json::Value,
    limit: Duration,
) -> Result<Option<String>, Failure> {
    let until = Instant::now() + limit;
    let clock = Clock::default();
    let engine = |e: rquickjs::Error| Failure::Said(e.to_string());
    let runtime = Runtime::new().map_err(engine)?;
    runtime.set_memory_limit(MEMORY);
    runtime.set_max_stack_size(STACK);
    let asks = clock.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || asks.is_out())));
    let context = Context::full(&runtime).map_err(engine)?;
    let (answers, answered) = mpsc::channel();
    let requests = Rc::new(RefCell::new(Requests {
        host: host.clone(),
        waiting: VecDeque::new(),
        sent: HashMap::new(),
        asked: 0,
        answers,
    }));
    context.with(|ctx| {
        let failed = |e: CaughtError| match clock.out.get() {
            true => Failure::Stuck,
            false => Failure::Said(message(&e)),
        };
        let ours: Object = clock
            .while_busy(|| prepare(&ctx, host, &requests, globals))
            .catch(&ctx)
            .map_err(failed)?;
        let function: Option<Function> = clock
            .while_busy(|| {
                ctx.eval::<(), _>(script)?;
                // `const list = ...` is no property of the global object.
                ctx.eval(format!(
                    "typeof {function} === \"function\" ? {function} : undefined"
                ))
            })
            .catch(&ctx)
            .map_err(failed)?;
        let Some(function) = function else {
            return Ok(None);
        };
        let (start, answer, done): (Function, Function, Function) =
            (|| Ok((ours.get("call")?, ours.get("answer")?, ours.get("done")?)))()
                .map_err(engine)?;
        clock
            .while_busy(|| start.call::<_, ()>((function, args.to_string())))
            .catch(&ctx)
            .map_err(failed)?;
        // Only a job that nothing waits for throws here, or one that has no
        // memory left to say so.
        let mut thrown = None;
        loop {
            while let Err(e) = clock.while_busy(|| ctx.drain_jobs()) {
                if clock.out.get() {
                    return Err(Failure::Stuck);
                }
                thrown = Some(e);
            }
            if clock.out.get() {
                return Err(Failure::Stuck);
            }
            let result: Option<List<(bool, String, String)>> = done.call(()).map_err(engine)?;
            match result {
                Some(List((true, value, _))) => return Ok(Some(value)),
                Some(List((false, said, stack))) => {
                    log::warn!("add-on {}: {said} {}", host.name, stack.trim());
                    return Err(Failure::Said(said));
                }
                None => {}
            }
            requests.borrow_mut().send();
            let Some(next_late) = requests.borrow().next_late() else {
                let why = thrown
                    .and_then(|e| e.into_value(&ctx).ok()?.into_exception()?.message())
                    .unwrap_or_else(|| "the script ended without an answer".into());
                return Err(Failure::Said(why));
            };
            let wait = until
                .min(next_late)
                .saturating_duration_since(Instant::now());
            let mut come: Vec<(u32, Answer)> = match answered.recv_timeout(wait) {
                Ok(first) => std::iter::once(first).chain(answered.try_iter()).collect(),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => Vec::new(),
            };
            if Instant::now() >= until {
                return Err(Failure::Slow);
            }
            {
                let mut requests = requests.borrow_mut();
                // One that comes after its time was given up on.
                come.retain(|(id, _)| requests.sent.remove(id).is_some());
                come.extend(requests.late().into_iter().map(|(id, patience)| {
                    (
                        id,
                        Err(format!("no answer in {} s", patience.as_secs().max(1))),
                    )
                }));
            }
            for (id, reply) in come {
                clock
                    .while_busy(|| match reply {
                        Ok((url, r)) => {
                            let headers = serde_json::json!(r.headers).to_string();
                            let body = String::from_utf8(r.body).unwrap_or_else(|e| {
                                String::from_utf8_lossy(e.as_bytes()).into_owned()
                            });
                            answer.call::<_, ()>((id, r.status, url, headers, body, ""))
                        }
                        Err(e) => answer.call((id, 0, "", "[]", "", e)),
                    })
                    .catch(&ctx)
                    .map_err(failed)?;
            }
        }
    })
}

/// Puts `globals` and the functions a script may use in its reach; returns
/// our side of them.
fn prepare<'js>(
    ctx: &Ctx<'js>,
    host: &Arc<Host>,
    requests: &Rc<RefCell<Requests>>,
    globals: &serde_json::Value,
) -> rquickjs::Result<Object<'js>> {
    let side = Object::new(ctx.clone())?;
    let asked = requests.clone();
    side.set(
        "send",
        Func::from(move |id: u32, request: String| asked.borrow_mut().ask(id, &request)),
    )?;
    let name = host.name.clone();
    side.set(
        "log",
        Func::from(move |said: String| {
            let said: String = said.chars().take(2000).collect();
            log::info!("add-on {name}: {said}");
        }),
    )?;
    let cache = host.clone();
    side.set("recall", Func::from(move |key: String| cache.recall(&key)))?;
    let cache = host.clone();
    side.set(
        "keep",
        Func::from(move |key: String, value: String, seconds: f64| {
            cache.keep(key, value, seconds);
        }),
    )?;
    let texts = host.clone();
    side.set("text", Func::from(move |key: String| texts.text(&key)))?;
    side.set("atob", Func::from(atob))?;
    side.set("btoa", Func::from(btoa))?;
    let prelude: Function = ctx.eval(include_str!("prelude.js"))?;
    let ours = prelude.call((side,))?;
    if let Some(globals) = globals.as_object() {
        for (name, value) in globals {
            let value: Value = ctx.json_parse(value.to_string())?;
            ctx.globals().set(name.as_str(), value)?;
        }
    }
    Ok(ours)
}

/// The browser's two, on text of characters up to U+00FF: whether it could,
/// and the text or why not.
fn atob(text: String) -> List<(bool, String)> {
    let text: String = text.split_ascii_whitespace().collect();
    let text = text.trim_end_matches('=');
    List(
        match base64::engine::general_purpose::STANDARD_NO_PAD.decode(text) {
            Ok(bytes) => (true, bytes.into_iter().map(char::from).collect()),
            Err(e) => (false, format!("atob: {e}")),
        },
    )
}

fn btoa(text: String) -> List<(bool, String)> {
    let bytes: Result<Vec<u8>, _> = text.chars().map(u8::try_from).collect();
    List(match bytes {
        Ok(bytes) => (
            true,
            base64::engine::general_purpose::STANDARD.encode(bytes),
        ),
        Err(_) => (false, "btoa: a character above U+00FF".into()),
    })
}

fn message(e: &CaughtError) -> String {
    match e {
        CaughtError::Exception(e) => {
            let at = e.stack().unwrap_or_default();
            let at = at.lines().next().map(str::trim).unwrap_or_default();
            let said = e.message().unwrap_or_default();
            match at.is_empty() {
                true => said,
                false => format!("{said} ({at})"),
            }
        }
        other => other.to_string().trim().to_string(),
    }
}
