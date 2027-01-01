//! Add-ons: a script in a zip, against a server on this machine.
#![cfg(feature = "add-ons")]

mod common;

use common::{Req, TestServer, resp, serve_bytes};
use fp_core::format::StereoLayout;
use fp_core::source::{Entry, EntryKind, Version};
use fp_sources::addon::{self, AddOnSource};
use fp_sources::{
    AddOnConfig, CatalogControls, CatalogItem, CatalogKind, CatalogQuery, Error, Source, location,
};
use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, Instant};

fn manifest(more: &Value) -> String {
    let mut m = json!({
        "format": 1,
        "id": "org.example.films",
        "name": "Films",
        "settings": [{"id": "server", "type": "address", "label": "Server"}],
    });
    m.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    m.to_string()
}

fn zip(path: &Path, top: &str, files: &[(&str, &str)]) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, text) in files {
        zip.start_file(
            format!("{top}{name}"),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

struct Added {
    source: AddOnSource,
    folder: tempfile::TempDir,
}

/// A source of an add-on with `script`, told of `server`.
fn add(server: &str, more: &Value, script: &str) -> Added {
    let folder = tempfile::tempdir().unwrap();
    let files = [
        ("addon.json", manifest(more).as_str()),
        ("source.js", script),
    ]
    .map(|(n, t)| (n, t.to_string()));
    zip(
        &folder.path().join("films.zip"),
        "films-1.0/",
        &files.each_ref().map(|(n, t)| (*n, t.as_str())),
    );
    let config = AddOnConfig {
        id: "a1".into(),
        name: "My films".into(),
        add_on: "org.example.films".into(),
        settings: json!({"server": server}).as_object().unwrap().clone(),
        play_first: None,
        parallel_downloads: true,
    };
    Added {
        source: AddOnSource::with_folder(&config, folder.path()),
        folder,
    }
}

fn message(e: &Error) -> &str {
    match e {
        Error::AddOn { message, .. } => message,
        other => panic!("{other:?}"),
    }
}

fn names(entries: &[Entry]) -> Vec<&str> {
    entries.iter().map(|e| e.name.as_str()).collect()
}

fn data() -> Vec<u8> {
    (0..300_000u32).map(|i| (i % 251) as u8).collect()
}

fn read(source: &dyn Source, at: &str) -> Vec<u8> {
    let file = source.open(at).unwrap();
    let mut out = vec![0; data().len()];
    let mut n = 0;
    while let read @ 1.. = file.read_at(n as u64, &mut out[n..]).unwrap() {
        n += read;
    }
    out.truncate(n);
    out
}

const FILMS: &str = r#"
const get = async (path) => {
  const answer = await fetch(new_url(path), { headers: { "X-Key": "k" } });
  if (!answer.ok) throw new Error(`${path}: ${answer.status}`);
  return answer.json();
};
const new_url = (path) => settings.server.replace(/\/$/, "") + path;

async function list(folder) {
  const films = await get(`/list/${folder ?? "top"}`);
  return { items: films, notice: folder ? null : "One shelf\nis closed" };
}
async function play(id) {
  const film = await get(`/film/${id}`);
  return { url: new_url(film.file), headers: { Referer: "https://films.example/" }, ...film.more };
}
async function search(text) {
  return [{ id: 7, title: `Found ${text}` }];
}
"#;

fn films() -> TestServer {
    TestServer::start(|r: &Req| {
        match r.path() {
        "/list/top" => resp(
            200,
            json!([
                {"id": "shelf/2", "title": "Zoo", "folder": true, "picture": "https://films.example/zoo.jpg",
                 "note": "4 films"},
                {"id": 5, "title": "  A\n film ", "length": 90, "size": 1000, "date": "2024-05-01T00:00:00Z",
                 "file": "A film_180_sbs.mp4"},
                {"title": "Without an id"},
            ])
            .to_string(),
            &[],
        ),
        "/list/shelf/2" => resp(200, "[]", &[]),
        "/film/5" => resp(
            200,
            json!({"file": "/video.mp4", "more": {
                "title": "A film, whole", "length": 95, "picture": "https://films.example/film.jpg",
                "description": " What it\t is about.\n\nAnd more. ",
                "subtitles": [{"url": format!("http://{}/en.srt", r.header("host").unwrap()),
                               "name": "English", "language": "en"}],
            }})
            .to_string(),
            &[],
        ),
        "/video.mp4" if r.header("referer") == Some("https://films.example/") => {
            serve_bytes(r, &data(), true)
        }
        "/en.srt" => resp(200, "1\n00:00:01,000 --> 00:00:02,000\nHello\n", &[]),
        _ => resp(404, "", &[]),
    }
    })
}

#[test]
fn lists_and_plays_what_its_script_says() {
    let server = films();
    let a = add(&server.base, &json!({"search": true}), FILMS);
    let s = &a.source;
    assert_eq!(s.search_location("x"), None, "not read yet");

    let top = s.list(None).unwrap();
    assert_eq!(names(&top), ["Zoo", "A film"]);
    assert_eq!(s.notice(None).as_deref(), Some("One shelf is closed"));
    let (shelf, film) = (&top[0], &top[1]);
    assert_eq!(shelf.kind, EntryKind::Directory);
    assert_eq!(shelf.description.as_deref(), Some("4 films"));
    let picture = location::decode(shelf.thumbnail_url.as_deref().unwrap()).unwrap();
    assert_eq!(picture.key, "https://films.example/zoo.jpg");
    assert_eq!((film.duration, film.size), (Some(90.0), Some(1000)));
    assert_eq!(film.modified, Some(1_714_521_600));
    assert!(film.format.is_some());
    assert!(fp_core::source::location_names_no_file(&film.location));
    assert_eq!(s.download_allowed(&film.location), Some(false));
    assert!(!s.kind().offers_downloads());

    assert!(s.list(Some(&shelf.location)).unwrap().is_empty());
    assert_eq!(s.notice(Some(&shelf.location)), None);
    let asked = server.requests();
    assert!(asked.iter().all(|r| r.header("x-key") == Some("k")));

    let whole = s.details(film).unwrap();
    assert_eq!(whole.name, "A film, whole");
    assert_eq!(whole.duration, Some(95.0));
    assert_eq!(whole.location, film.location);
    assert!(film.thumbnail_url.is_none() && whole.thumbnail_url.is_some());
    let about = whole.description.as_deref();
    assert_eq!(about, Some("What it is about.\n\nAnd more."));
    assert_eq!(read(s, &whole.location), data());
    let subtitles = s.sidecars(&whole).unwrap().subtitles;
    assert_eq!(subtitles[0].language.as_deref(), Some("en"));
    assert!(read(s, &subtitles[0].location).starts_with(b"1\n00:00:01"));
    let asks = server.requests();
    assert_eq!(asks.iter().filter(|r| r.path() == "/film/5").count(), 1);

    let found = s.search_location(" sea ").unwrap();
    assert_eq!(names(&s.list(Some(&found)).unwrap()), ["Found sea"]);
    s.check().unwrap();
}

#[test]
fn stays_and_says_so_without_its_add_on() {
    let a = add("", &json!({}), "const list = () => [];");
    let s = &a.source;
    assert!(s.list(None).unwrap().is_empty());
    std::fs::remove_file(a.folder.path().join("films.zip")).unwrap();
    assert!(matches!(s.list(None), Err(Error::AddOnMissing(name)) if name == "My films"));
    // Put back as a folder, as while it is being written.
    let dir = a.folder.path().join("films");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("addon.json"), manifest(&json!({}))).unwrap();
    std::fs::write(
        dir.join("source.js"),
        "const list = () => [{id: 1, title: 'New'}]",
    )
    .unwrap();
    assert_eq!(names(&s.list(None).unwrap()), ["New"]);
}

#[test]
fn an_address_that_stopped_working_is_asked_for_again() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    // Not even the first one it gives.
    static WORKS: AtomicUsize = AtomicUsize::new(2);
    let server = TestServer::start(|r: &Req| match r.path() {
        "/ask" => resp(
            200,
            (ASKED.fetch_add(1, Ordering::SeqCst) + 1).to_string(),
            &[],
        ),
        path if path == format!("/v/{}", WORKS.load(Ordering::SeqCst)) => {
            serve_bytes(r, &data(), true)
        }
        _ => resp(403, "", &[]),
    });
    let script = r"const list = () => [{id: 1, title: 'V'}];
        const play = async () => {
          const n = await (await fetch(settings.server + 'ask')).text();
          return settings.server + 'v/' + n;
        }";
    let a = add(&server.base, &json!({}), script);
    let video = a.source.list(None).unwrap().remove(0).location;
    assert_eq!(read(&a.source, &video), data());
    assert_eq!(read(&a.source, &video), data());
    assert_eq!(ASKED.load(Ordering::SeqCst), 2);
    WORKS.store(3, Ordering::SeqCst);
    assert_eq!(read(&a.source, &video), data());
    assert_eq!(ASKED.load(Ordering::SeqCst), 3);
    // Without its path, which can hold a key.
    WORKS.store(9, Ordering::SeqCst);
    let Err(e) = a.source.open(&video) else {
        panic!("it opened");
    };
    assert!(matches!(&e, Error::Auth(at) if *at == server.base), "{e:?}");
}

#[test]
fn a_video_is_read_where_its_address_sends_on_to() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SENT: AtomicUsize = AtomicUsize::new(0);
    let film: Vec<u8> = (0..12 << 20).map(|i| (i >> 12) as u8).collect();
    let served = film.clone();
    let server = TestServer::start(move |r: &Req| match r.path() {
        "/film" => {
            let n = SENT.fetch_add(1, Ordering::SeqCst) + 1;
            resp(302, "", &[("Location", &format!("/at/{n}"))])
        }
        // Each place works for a few parts.
        path if path == format!("/at/{}", SENT.load(Ordering::SeqCst)) => {
            serve_bytes(r, &served, true)
        }
        _ => resp(410, "", &[]),
    });
    let script =
        "const list = () => [{id: 1, title: 'V'}]; const play = () => settings.server + 'film';";
    let a = add(&server.base, &json!({}), script);
    let video = a.source.list(None).unwrap().remove(0).location;
    let file = a.source.open(&video).unwrap();
    let part = |at: usize| {
        let mut buf = vec![0; 1000];
        assert_eq!(file.read_at(at as u64, &mut buf).unwrap(), 1000);
        assert!(buf == film[at..at + 1000], "{at}");
    };
    part(3 << 20);
    let sent = SENT.load(Ordering::SeqCst);
    part(6 << 20);
    part(9 << 20);
    assert_eq!(SENT.load(Ordering::SeqCst), sent, "asked again");
    // That place is gone: its own address knows another.
    SENT.fetch_add(1, Ordering::SeqCst);
    part(11 << 20);
}

#[test]
fn only_reaches_its_sites() {
    let other = TestServer::start(|_: &Req| resp(200, "[]", &[]));
    let away = other.url("/away");
    let server = TestServer::start(move |r: &Req| match r.path() {
        "/away" => resp(302, "", &[("Location", &away)]),
        "/here" => resp(302, "", &[("Location", "/there")]),
        "/there" => resp(
            200,
            format!("[{{\"id\": 1, \"title\": \"{}\"}}]", r.method),
            &[],
        ),
        "/round" => resp(302, "", &[("Location", "/round")]),
        _ => resp(404, "", &[]),
    });
    let script = "const list = async (f) => (await fetch(f ?? settings.server + 'here')).json();";
    let a = add(&server.base, &json!({}), script);
    let list = |at: &str| {
        a.source
            .list(Some(&location::encode("a1", "add-on-folder", at)))
    };
    assert_eq!(names(&a.source.list(None).unwrap()), ["GET"]);
    for (at, why) in [
        (other.url("/"), "isn't one of the add-on's sites"),
        (
            "http://192.168.1.1/".into(),
            "isn't one of the add-on's sites",
        ),
        ("file:///etc/passwd".into(), "only http and https"),
        ("nonsense".into(), "not an address"),
        // Which may be anywhere but in the home network.
        (server.url("/away"), "its address isn't one it may be at"),
        (server.url("/round"), "too often"),
    ] {
        let e = list(&at).unwrap_err();
        assert!(message(&e).contains(why), "{at}: {e}");
    }
    assert!(other.requests().is_empty());
}

#[test]
fn a_site_it_is_sent_on_to_gets_no_sign_in() {
    let files = TestServer::start(|_: &Req| resp(200, "[]", &[]));
    let to = files.url("/list");
    let server = TestServer::start(move |_: &Req| resp(302, "", &[("Location", &to)]));
    let script = "const list = async () => (await fetch(settings.server, { headers: {
        Authorization: 'secret', cookie: 'secret', Accept: 'text/json' } })).json();";
    let site = files.base.trim_start_matches("http://");
    let a = add(&server.base, &json!({"sites": [site]}), script);
    assert!(a.source.list(None).unwrap().is_empty());
    assert_eq!(server.requests()[0].header("authorization"), Some("secret"));
    let asked = &files.requests()[0];
    assert_eq!(asked.header("accept"), Some("text/json"));
    assert_eq!(
        (asked.header("authorization"), asked.header("cookie")),
        (None, None)
    );
}

#[test]
fn a_script_has_nothing_but_what_it_is_given() {
    let script = r"
        let calls = 0;
        const list = (what) => {
          calls += 1;
          if (what === 'deep') { const f = () => f() + 1; return f(); }
          if (what === 'big') { const all = []; for (;;) all.push(new Array(1e6).fill(1)); }
          if (what === 'never') return new Promise(() => {});
          if (what === 'thrown') throw new Error('see https://films.example/key/list');
          if (what === 'nothing') return undefined;
          const had = ['require', 'process', 'std', 'os', 'XMLHttpRequest', 'Deno', 'scriptArgs']
            .filter((n) => typeof globalThis[n] !== 'undefined');
          cache.set('n', (cache.get('n') ?? 0) + 1, 60);
          cache.set('gone', 1, 0);
          return [had.length, calls, cache.get('n'), String(cache.get('gone')), btoa(atob('aGk='))]
            .map((title, id) => ({ id, title }));
        };";
    let a = add("", &json!({}), script);
    let list = |at: &str| {
        a.source
            .list(Some(&location::encode("a1", "add-on-folder", at)))
    };
    assert_eq!(
        names(&list("a").unwrap()),
        ["0", "1", "1", "undefined", "aGk="]
    );
    // Nothing stays from the call before but what is in the cache.
    assert_eq!(names(&list("a").unwrap())[..3], ["0", "1", "2"]);
    for (at, why) in [
        ("deep", "stack"),
        ("big", "memory"),
        ("never", "without an answer"),
        ("thrown", "see https://films.example"),
        ("nothing", "gave no list"),
    ] {
        let e = list(at).unwrap_err();
        assert!(message(&e).contains(why), "{at}: {e}");
        assert!(!message(&e).contains("key"), "{e}");
    }
    let e = a.source.open(&location::encode("a1", "add-on-id", "1"));
    assert!(message(&e.err().unwrap()).contains("no play"));
}

#[test]
fn an_endless_script_is_stopped() {
    let a = add(
        "",
        &json!({}),
        "const list = async () => { for (;;) await null; };",
    );
    let started = Instant::now();
    assert!(matches!(a.source.list(None), Err(Error::AddOnSlow(_))));
    assert!(started.elapsed() < Duration::from_secs(9));
}

#[test]
fn a_silent_server_costs_only_its_own_answer() {
    // Of many connections at once, `TestServer` can leave some unanswered.
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut connection in server.incoming().flatten() {
            std::thread::spawn(move || {
                let mut lines = BufReader::new(&connection).lines().map_while(Result::ok);
                let asked = lines.next().unwrap_or_default();
                lines.take_while(|l| !l.is_empty()).for_each(drop);
                if asked.contains("/slow") {
                    std::thread::sleep(Duration::from_secs(7));
                }
                let answer = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                let _ = connection.write_all(answer.as_bytes());
            });
        }
    });
    let script = r"const list = async () => {
          const asked = ['slow', ...Array(30).keys()].map(async (p) => {
            const answer = await fetch(settings.server + p, { timeout: 2 });
            return { id: p, title: await answer.text() };
          });
          const all = await Promise.allSettled(asked);
          const failed = all.filter((a) => a.status === 'rejected');
          return {
            items: all.filter((a) => a.status === 'fulfilled').map((a) => a.value),
            notice: `${failed.length} failed: ${failed.map((f) => f.reason.message)}`,
          };
        };";
    let a = add(&base, &json!({}), script);
    let started = Instant::now();
    let items = a.source.list(None).unwrap();
    assert_eq!(items.len(), 30, "{:?}", a.source.notice(None));
    assert!(started.elapsed() < Duration::from_secs(6));
    let notice = a.source.notice(None).unwrap();
    assert!(notice.starts_with("1 failed: "), "{notice}");
}

#[test]
fn a_file_that_isnt_an_add_on_says_why() {
    let folder = tempfile::tempdir().unwrap();
    let at = folder.path().join("bad.zip");
    let good = manifest(&json!({}));
    let id = manifest(&json!({"id": "Bad id"}));
    let newer = manifest(&json!({"format": 2, "settings": "something else"}));
    let site = manifest(&json!({"sites": ["localhost"]}));
    let twice = json!({"id": "a", "type": "text", "label": "A"});
    let twice = manifest(&json!({"settings": [twice, twice]}));
    for (files, why) in [
        (vec![("readme.txt", "hi")], "no addon.json"),
        (vec![("addon.json", good.as_str())], "source.js"),
        (vec![("addon.json", "{"), ("source.js", "")], "addon.json"),
        (vec![("addon.json", &id), ("source.js", "")], "the id"),
        (vec![("addon.json", &newer), ("source.js", "")], "format 2"),
        (vec![("addon.json", &site), ("source.js", "")], "port"),
        (
            vec![("addon.json", &twice), ("source.js", "")],
            "two settings",
        ),
        (
            vec![
                ("addon.json", &good),
                ("source.js", ""),
                ("translations/de.json", "{\"a\": 1}"),
            ],
            "translations/de.json: ",
        ),
    ] {
        zip(&at, "", &files);
        let e = addon::Package::read(&at).unwrap_err();
        assert!(
            matches!(&e, Error::AddOnFile { file, reason } if file == "bad.zip" && reason.contains(why)),
            "{e}"
        );
    }
    std::fs::write(&at, "not a zip").unwrap();
    let (found, errors) = addon::installed(folder.path());
    assert_eq!((found.len(), errors.len()), (0, 1));
}

#[test]
fn installing_replaces_the_version_before() {
    let from = tempfile::tempdir().unwrap();
    let into = tempfile::tempdir().unwrap();
    let folder = into.path().join("add-ons");
    for version in ["1.0", "1.1"] {
        let at = from.path().join(format!("films-{version}.zip"));
        let manifest = manifest(&json!({"version": version}));
        zip(&at, "", &[("addon.json", &manifest), ("source.js", "")]);
        let put = addon::install(&at, &folder).unwrap();
        assert_eq!(put.manifest.version, version);
    }
    let (found, errors) = addon::installed(&folder);
    assert!(errors.is_empty());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].manifest.version, "1.1");
    // One already there is left alone.
    addon::install(&folder.join("org.example.films.zip"), &folder).unwrap();
}

#[test]
fn an_add_on_speaks_the_languages_it_has_texts_in() {
    let texts = json!({
        "name": "%name%",
        "settings": [
            {"id": "a", "type": "text", "label": "%a%", "help": "100%", "hint": "%a%"},
            {"id": "b", "type": "choice", "label": "%", "options": [{"value": "%a%", "label": "%a%"}]},
        ],
    });
    let manifest = manifest(&texts);
    let script = r#"
        const list = () => [t("found", { n: 3, of: "{n}" }), t("a"), t("none"), t("found")]
          .map((title, id) => ({ id, title }));
    "#;
    let files = [
        ("addon.json", manifest.as_str()),
        ("source.js", script),
        (
            "translations/en.json",
            r#"{"name": "Films", "a": "Any", "found": "{n} of {of}, {who}"}"#,
        ),
        // No other test may see the language this one sets.
        (
            "translations/it.json",
            "\u{feff}{\"name\": \"Film\", \"found\": \"{of}: {n}\"}",
        ),
        ("translations/README.md", "Thanks!"),
    ];
    let zipped = tempfile::tempdir().unwrap();
    zip(&zipped.path().join("films.zip"), "films-1.0/", &files);
    let written = tempfile::tempdir().unwrap();
    let at = written.path().join("films");
    std::fs::create_dir_all(at.join("translations")).unwrap();
    for (name, text) in files {
        std::fs::write(at.join(name), text).unwrap();
    }
    addon::set_language("it");
    let config = AddOnConfig {
        id: "a1".into(),
        name: "Films".into(),
        add_on: "org.example.films".into(),
        settings: Map::new(),
        play_first: None,
        parallel_downloads: false,
    };
    for folder in [zipped.path(), written.path()] {
        let (found, errors) = addon::installed(folder);
        assert!(errors.is_empty(), "{errors:?}");
        let m = &found[0].manifest;
        assert_eq!((m.name.get("it"), m.name.get("fr")), ("Film", "Films"));
        let [a, b] = m.settings.as_slice() else {
            panic!()
        };
        let shown = [&a.label, a.help.as_ref().unwrap(), a.hint.as_ref().unwrap()];
        assert_eq!(shown.map(|t| t.get("it")), ["Any", "100%", "Any"]);
        assert_eq!(b.label.get("it"), "%");
        assert_eq!(b.options[0].value, "%a%");
        assert_eq!(b.options[0].label.get("it"), "Any");

        let source = AddOnSource::with_folder(&config, folder);
        let said = source.list(None).unwrap();
        assert_eq!(names(&said), ["{n}: 3", "Any", "none", "{of}: {n}"]);
    }

    // A text changed while it is being written counts at once.
    let source = AddOnSource::with_folder(&config, written.path());
    assert_eq!(source.list(None).unwrap()[1].name, "Any");
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(at.join("translations/it.json"), r#"{"a": "Tutti"}"#).unwrap();
    assert_eq!(source.list(None).unwrap()[1].name, "Tutti");

    // One in a single language is shown in that, whichever it is.
    std::fs::remove_file(at.join("translations/en.json")).unwrap();
    let m = addon::Package::read(&at).unwrap().manifest;
    assert_eq!(
        (m.name.get("fr"), m.settings[0].label.get("fr")),
        ("name", "Tutti")
    );
}

#[test]
fn settings_reach_the_script_whole() {
    let asks = json!({"settings": [
        {"id": "servers", "type": "address", "many": true, "label": "Servers"},
        {"id": "sort", "type": "choice", "label": "Sort",
         "options": ["new", {"value": "old", "label": "Oldest"}]},
        {"id": "all", "type": "switch", "label": "All", "default": true},
    ]});
    let a = add(
        "",
        &asks,
        "const list = () => [{id: 1, title: JSON.stringify(settings)}];",
    );
    let mut config = AddOnConfig {
        id: "a1".into(),
        name: "S".into(),
        add_on: "org.example.films".into(),
        settings: json!({
            "servers": ["films.example/x", " ", "app://b.example/y", "nas:80"],
            "sort": "a choice from before",
        })
        .as_object()
        .unwrap()
        .clone(),
        play_first: None,
        parallel_downloads: false,
    };
    let said = |config: &AddOnConfig| -> Value {
        let source = AddOnSource::with_folder(config, a.folder.path());
        serde_json::from_str(&source.list(None).unwrap()[0].name).unwrap()
    };
    assert_eq!(
        said(&config),
        json!({
            "servers": ["https://films.example/x", "https://b.example/y", "http://nas/"],
            "sort": "new",
            "all": true,
        })
    );
    config.settings = json!({"sort": "old", "all": false})
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(
        said(&config),
        json!({"servers": [], "sort": "old", "all": false})
    );
    assert!(
        !format!("{config:?}").contains("old"),
        "settings can be secret"
    );
}

const SHOWS: &str = r#"
const says = (what) => fetch(`${settings.server}asked/${what}`);
const lists = async () => ({
  items: [
    { id: "new", title: "New films", genres: ["Drama", "Comedy"], search: true },
    { id: "all", title: "Everything" },
    { id: "none" },
  ],
  notice: "One is closed",
});
const film = (n) => ({ id: `f${n}`, kind: "film", title: `Film ${n}`, year: 2000 + n });
async function items({ list, genre, search, from }) {
  await says(`items-${list}-${genre ?? ""}-${search ?? ""}-${from ?? 0}`);
  if (list === "new") return [{ ...film(1), title: `${genre ?? "Any"} ${search ?? "film"}` }];
  // Three to a page, the last of one the first of the next.
  const at = from ?? 0;
  return { items: [film(at), film(at + 1), film(at + 2)], next: at < 6 ? at + 2 : 6 };
}
const search = async (text) => ({
  items: [film(1), { id: "s", kind: "series", title: `Show ${text}` }, film(1), { id: "v", title: "Clip" }],
  notice: text,
});
async function item(id) {
  await says(`item-${id}`);
  if (id === "f1") {
    return { ...film(1), length: 5400, rating: 8.1, age: "12", genres: ["Drama"], plot: "It\nends.",
             people: [{ name: "Ann", role: "Director" }, "Bo"], poster: "https://films.example/1.jpg" };
  }
  return {
    id: "s", kind: "series", title: "Show", picture: "https://films.example/s.jpg",
    episodes: [
      { id: "x", season: 0, episode: 1, title: "Extra" },
      { id: "s2e1", season: 2, episode: 1, title: "Back" },
      { id: "s1e2", season: 1, episode: 2 },
      { id: "s1e1", season: 1, episode: 1, title: "Start", date: "2020-01-01" },
      { id: "s2e2", season: 2, episode: 2, title: "Not out yet", date: "2999-01-01" },
    ],
  };
}
"#;

fn media(script: &str) -> (TestServer, Added) {
    let server = TestServer::start(|r: &Req| match r.path() {
        p if p.starts_with("/film") => serve_bytes(r, &data(), true),
        _ => resp(200, "", &[]),
    });
    let more = json!({"kind": "media", "search": true, "versions": script.contains("versions")});
    let added = add(&server.url(""), &more, script);
    (server, added)
}

fn of(items: &[CatalogItem]) -> Vec<&str> {
    items.iter().map(|i| i.name.as_str()).collect()
}

#[test]
fn a_media_add_on_is_browsed_as_a_server_is() {
    let (server, a) = media(SHOWS);
    a.source.check().unwrap();
    let films = a.source.as_catalog().unwrap();
    let home = films.home().unwrap();
    assert_eq!(of(&home.lists), ["New films", "Everything"]);
    assert_eq!(home.notice.as_deref(), Some("One is closed"));
    let can = films.capabilities();
    assert!(can.search && !can.history && !can.versions && !can.favorites);

    // The first list is all there on one page, and narrows.
    let query = CatalogQuery::children(&home.lists[0]);
    let page = films.items(&query).unwrap();
    assert_eq!((of(&page.items), page.more), (vec!["Any film"], false));
    let can = films.controls(&query);
    assert!(can.search && can.filters && can.one_genre && !can.sorts);
    let genres = films.facets(&query).unwrap().genres;
    assert_eq!(genres, ["Drama", "Comedy"]);
    let narrowed = CatalogQuery {
        genres,
        search: " cats ".into(),
        ..query
    };
    assert_eq!(of(&films.items(&narrowed).unwrap().items), ["Drama cats"]);

    // The other goes on, and is asked for only what isn't there yet.
    let query = CatalogQuery::children(&home.lists[1]);
    assert_eq!(
        films.controls(&query),
        CatalogControls {
            search: false,
            filters: false,
            one_genre: true,
            sorts: false,
        }
    );
    let part = |start, limit| {
        let query = CatalogQuery {
            start,
            limit,
            ..query.clone()
        };
        let page = films.items(&query).unwrap();
        let first = page.items.first().map(|i| i.name.clone());
        (
            first.unwrap_or_default(),
            page.items.len(),
            page.total,
            page.more,
        )
    };
    assert_eq!(part(0, 2), ("Film 0".into(), 2, 3, true));
    assert_eq!(part(0, 3), ("Film 0".into(), 3, 3, true));
    assert_eq!(part(3, 3), ("Film 3".into(), 3, 7, true));
    // Its last page points to itself.
    assert_eq!(part(6, 60), ("Film 6".into(), 3, 9, false));
    let asked = |what: &str| {
        let all = server.requests();
        all.iter().filter(|r| r.path().contains(what)).count()
    };
    assert_eq!(asked("items-all"), 4);
    films.forget();
    assert_eq!(part(0, 3).1, 3);
    assert_eq!(asked("items-all"), 5);
    // What a list can do is known all the same.
    assert!(
        films
            .controls(&CatalogQuery::children(&home.lists[0]))
            .search
    );

    let found = films.search("me", 50).unwrap();
    let found: Vec<_> = found.iter().map(|(s, i)| (*s, of(i))).collect();
    assert_eq!(
        found,
        [
            ("Movies", vec!["Film 1"]),
            ("Shows", vec!["Show me"]),
            ("Videos", vec!["Clip"])
        ]
    );
    assert_eq!(films.search_notice("me").as_deref(), Some("me"));
    assert_eq!(films.search_notice("you"), None);
}

#[test]
fn a_media_add_ons_series_has_its_seasons() {
    let (server, a) = media(SHOWS);
    let films = a.source.as_catalog().unwrap();
    let found = films.search("", 50).unwrap();
    let film = films.item(&found[0].1[0].id).unwrap();
    assert_eq!(film.kind, CatalogKind::Movie);
    assert_eq!((film.year, film.runtime), (Some(2001), Some(5400.0)));
    assert_eq!(film.overview.as_deref(), Some("It\nends."));
    assert_eq!(
        film.people,
        [
            ("Ann".into(), "Director".into()),
            ("Bo".into(), String::new())
        ]
    );
    assert!(film.poster.is_some_and(|p| p.starts_with("source://")));

    let show = &found[1].1[0];
    // Several at once share one answer.
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| films.item(&show.id).unwrap());
        }
    });
    let seasons = films.seasons(&show.id).unwrap();
    let numbers: Vec<_> = seasons.iter().map(|s| (s.index, s.child_count)).collect();
    assert_eq!(
        numbers,
        [(Some(1), Some(2)), (Some(2), Some(1)), (Some(0), Some(1))]
    );
    let first = films.episodes(&show.id, Some(&seasons[0].id)).unwrap();
    let titles: Vec<_> = first.iter().map(CatalogItem::full_title).collect();
    assert_eq!(titles, ["Show S1:E1 · Start", "Show S1:E2"]);
    assert_eq!(first[0].landscape, films.item(&show.id).unwrap().landscape);
    let all = films.episodes(&show.id, None).unwrap();
    assert_eq!(of(&all), ["Start", "", "Back", "Extra"], "one isn't out");
    let asked = server.requests();
    let shows = asked.iter().filter(|r| r.path().ends_with("item-s"));
    assert_eq!(shows.count(), 1);

    // On from the last of a season.
    let next = fp_sources::catalog::next_episode(films, &first[1].id).unwrap();
    assert_eq!(next.unwrap().name, "Back");
    let at = &first[0].location;
    assert_eq!(films.id_of(at).as_deref(), Some(first[0].id.as_str()));
    assert_eq!(films.series_of(at).as_deref(), Some(show.id.as_str()));
    assert_eq!(films.series_of(&show.location), None);
    assert_eq!(films.item(&first[0].id).unwrap(), first[0]);
}

const VERSIONS: &str = r#"
const item = (id) => ({ id, kind: "film", title: "A film", picture: "https://films.example/f.jpg" });
const STREAMS = {
  one: [["a", "4k"], ["b", "hd"], ["c"]],
  two: [["d", "hd"], ["e", "4k"]],
  none: [],
  shut: [],
};
const versions = async (id) => {
  await fetch(`${settings.server}versions/${id}`);
  return {
    items: STREAMS[id].map(([v, group]) => ({ id: v, group, title: `Stream ${v}`, note: "1\n2", size: 1e9 })),
    notice: id === "shut" ? "They are asleep" : undefined,
  };
};
const play = (id, version) => {
  if (!STREAMS[id].some(([v]) => v === version)) return null;
  return { url: `${settings.server}film/${id}/${version}`, title: "file.name", file: `${version}_180_sbs.mp4` };
};
"#;

/// What plays of film `id` when `want` is asked for, by its address.
fn plays(source: &AddOnSource, id: &str, want: Option<Version>) -> Result<String, Error> {
    let id = json!({ "item": id }).to_string();
    let mut e = Entry::new(
        "Its title",
        source.as_catalog().unwrap().item(&id)?.location,
        EntryKind::Video,
    );
    e.version = want;
    let e = source.details(&e)?;
    assert_eq!(e.name, "Its title");
    assert_eq!(e.format.map(|f| f.stereo), Some(StereoLayout::SideBySide));
    let Some(Version::Again(said)) = &e.version else {
        panic!("{:?}", e.version)
    };
    assert_eq!(read(source, &e.location), data());
    let said: Value = serde_json::from_str(said).unwrap();
    Ok(said["id"].as_str().unwrap().to_string())
}

#[test]
fn a_click_opens_the_page_unless_the_first_stream_is_to_play() {
    let opens = |versions: bool, starts: bool, play_first: Option<bool>| {
        let more = json!({"kind": "media", "versions": versions, "playFirst": starts});
        let a = add("", &more, "const lists = () => [];");
        let config = AddOnConfig {
            id: "a1".into(),
            name: "Films".into(),
            add_on: "org.example.films".into(),
            settings: Map::new(),
            play_first,
            parallel_downloads: false,
        };
        let source = AddOnSource::with_folder(&config, a.folder.path());
        source.check().unwrap();
        let caps = source.as_catalog().unwrap().capabilities();
        assert_eq!(caps.versions, versions);
        caps.opens_page
    };
    assert!(opens(true, false, None));
    assert!(!opens(true, false, Some(true)));
    // What the add-on starts with counts until it is changed.
    assert!(!opens(true, true, None));
    assert!(opens(true, true, Some(false)));
    assert!(!opens(false, false, None));
}

#[test]
fn a_film_plays_from_the_version_asked_for_or_the_nearest() {
    let (server, a) = media(VERSIONS);
    let films = a.source.as_catalog().unwrap();
    let one = json!({"item": "one"}).to_string();
    let found = films.versions(&one).unwrap().versions;
    assert_eq!(found[0].name, "Stream a");
    assert_eq!(found[0].note.as_deref(), Some("1\n2"));
    assert_eq!(found[0].size, Some(1_000_000_000));
    let said = |i: usize| found[i].id.clone();

    assert_eq!(plays(&a.source, "one", None).unwrap(), "a", "the first");
    let b = plays(&a.source, "one", Some(Version::This(said(1))));
    assert_eq!(b.unwrap(), "b");
    // Without a word it stays with that one.
    assert_eq!(plays(&a.source, "one", None).unwrap(), "b");
    let c = plays(&a.source, "one", Some(Version::Again(said(2))));
    assert_eq!(c.unwrap(), "c");
    let asked = server.requests();
    let asked = asked.iter().filter(|r| r.path() == "/versions/one");
    assert_eq!(asked.count(), 1);

    // Another film goes by the kind, or takes the first.
    for (like, plays_from) in [(0, "e"), (1, "d"), (2, "d")] {
        let two = plays(&a.source, "two", Some(Version::Like(said(like))));
        assert_eq!(two.unwrap(), plays_from);
    }
    let gone = r#"{"id":"z","group":"hd"}"#.to_string();
    let near = plays(&a.source, "one", Some(Version::Again(gone.clone())));
    assert_eq!(near.unwrap(), "b");
    let gone = plays(&a.source, "one", Some(Version::This(gone)));
    assert!(matches!(gone, Err(Error::AddOnGone)));

    assert!(matches!(
        plays(&a.source, "none", None),
        Err(Error::AddOnNothing(_))
    ));
    let shut = plays(&a.source, "shut", None).unwrap_err();
    assert_eq!(message(&shut), "They are asleep");
}

#[test]
fn a_film_without_versions_just_plays() {
    let script = "const item = (id) => ({ id, title: 'Clip' });
        const play = (id, version) => `${settings.server}film/${id}/${version}`;";
    let (server, a) = media(script);
    let films = a.source.as_catalog().unwrap();
    assert!(!films.capabilities().versions);
    let clip = films.item(&json!({"item": "7"}).to_string()).unwrap();
    assert_eq!(clip.kind, CatalogKind::Video);
    let e = a.source.details(&clip.to_entry()).unwrap();
    assert_eq!(e.version, None);
    assert_eq!(read(&a.source, &e.location), data());
    assert_eq!(server.requests()[0].path(), "/film/7/undefined");
}

/// The sites the examples in `docs/add-ons` ask, on one server, each below its
/// own name.
fn sites() -> TestServer {
    TestServer::start(|r: &Req| {
        let here = format!("http://{}", r.header("host").unwrap());
        let asked = |what: &str| r.url.contains(what);
        let video = |id: &str, name: &str| {
            json!({
                "uuid": id, "name": name, "duration": 464, "previewPath": "/p.jpg",
                "publishedAt": "2019-06-26T10:00:00.000Z", "originallyPublishedAt": null,
                "channel": {"name": "films", "displayName": "Open films"},
                "category": {"id": null, "label": "Unknown"}, "description": "It is spring.",
            })
        };
        let file = |id: u32, height: u32| {
            json!({"id": id, "resolution": {"id": height, "label": format!("{height}p")},
                   "size": data().len(), "fileUrl": format!("{here}/file")})
        };
        let said = match r.path().trim_start_matches('/') {
            "images-api.nasa.gov/search" if asked("q=Space%20station") => {
                json!({"collection": {"items": [{
                    "data": [{"nasa_id": "a 1", "title": "Aurora", "date_created": "2025-01-13T00:00:00Z"}],
                    "links": [{"href": format!("{here}/a~thumb.jpg")},
                              {"href": format!("{here}/a~medium.jpg")}],
                }]}})
            }
            "images-api.nasa.gov/asset/a%201" => json!({"collection": {"items": [
                {"href": format!("{here}/a~orig.mp4")}, {"href": format!("{here}/file~large.mp4")},
                {"href": format!("{here}/a.srt")},
            ]}}),
            "file" | "file~large.mp4" => return serve_bytes(r, &data(), true),
            "api/v1/config" => json!({"serverVersion": "8.0"}),
            "api/v1/videos" => json!({"total": 1, "data": [video("s", "Spring")]}),
            "api/v1/search/videos" if asked("search=spr") => {
                json!({"total": 1, "data": [video("s", "Spring")]})
            }
            "api/v1/video-channels/films/videos" if asked("start=0") => {
                json!({"total": 31, "data": [video("s", "Spring")]})
            }
            "api/v1/video-channels/films/videos" => {
                json!({"total": 31, "data": [video("h", "Heard")]})
            }
            "api/v1/videos/s" => {
                let mut said = video("s", "Spring");
                let mut sound = file(3, 0);
                sound["hasVideo"] = json!(false);
                said["files"] = json!([file(1, 480), file(2, 1080), sound]);
                said["streamingPlaylists"] = json!([]);
                said
            }
            "api/v1/videos/h" => {
                let mut said = video("h", "Heard");
                let mut silent = file(4, 720);
                silent["hasAudio"] = json!(false);
                said["files"] = json!([]);
                said["streamingPlaylists"] =
                    json!([{"playlistUrl": format!("{here}/m.m3u8"), "files": [silent]}]);
                said
            }
            "api/v1/videos/s/captions" => json!({"data": [
                {"language": {"id": "de", "label": "German"}, "captionPath": "/de.vtt"},
            ]}),
            _ => return resp(404, "", &[]),
        };
        resp(200, said.to_string(), &[])
    })
}

/// A source of the example `id`, which finds everything on `server`.
fn example(server: &TestServer, id: &str, settings: &Value) -> Added {
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/add-ons")
        .join(id);
    let text = |name: &str| std::fs::read_to_string(from.join(name)).unwrap();
    let mut manifest: Value = serde_json::from_str(&text("addon.json")).unwrap();
    manifest["sites"] = json!([server.base.replace("http://", "")]);
    let script = text("source.js")
        .replace("https://images", &format!("{}/images", server.base))
        .replace("\"https:\"", "\"http:\"");
    let folder = tempfile::tempdir().unwrap();
    let mut files = vec![
        ("addon.json".to_string(), manifest.to_string()),
        ("source.js".into(), script),
    ];
    let translations = std::fs::read_dir(from.join("translations"));
    let keys = |json: &str| -> Vec<String> {
        let texts: Map<String, Value> = serde_json::from_str(json).unwrap();
        texts.keys().cloned().collect()
    };
    for file in translations.into_iter().flatten().flatten() {
        let name = format!("translations/{}", file.file_name().to_str().unwrap());
        let json = text(&name);
        assert_eq!(keys(&json), keys(&text("translations/en.json")), "{name}");
        files.push((name, json));
    }
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (&**n, &**t)).collect();
    zip(&folder.path().join("example.zip"), "", &files);
    let config = AddOnConfig {
        id: "e1".into(),
        name: "Example".into(),
        add_on: id.into(),
        settings: settings.as_object().unwrap().clone(),
        play_first: None,
        parallel_downloads: false,
    };
    Added {
        source: AddOnSource::with_folder(&config, folder.path()),
        folder,
    }
}

#[test]
fn the_example_browsed_by_folder_works() {
    let server = sites();
    let a = example(&server, "nasa", &json!({}));
    let topics = a.source.list(None).unwrap();
    let station = topics.iter().find(|t| t.name == "Space station").unwrap();
    let videos = a.source.list(Some(&station.location)).unwrap();
    assert_eq!(names(&videos), ["Aurora"]);
    let e = a.source.details(&videos[0]).unwrap();
    assert_eq!(e.subtitles.len(), 1);
    assert_eq!(read(&a.source, &e.location), data());
}

#[test]
fn the_example_browsed_as_a_server_works() {
    let server = sites();
    let typed = format!("{}/videos/browse", server.base);
    let a = example(&server, "peertube", &json!({"server": typed}));
    a.source.check().unwrap();
    let films = a.source.as_catalog().unwrap();
    let home = films.home().unwrap();
    assert_eq!(of(&home.lists), ["New", "Most watched", "Open films"]);
    let page = films.items(&CatalogQuery::children(&home.lists[2]));
    assert_eq!(of(&page.unwrap().items), ["Spring", "Heard"]);
    let found = films.search("spr", 10).unwrap().remove(0).1;

    let spring = films.item(&found[0].id).unwrap();
    assert_eq!(spring.overview.as_deref(), Some("It is spring."));
    assert_eq!((spring.year, spring.genres.len()), (Some(2019), 0));
    let versions = |id: &str| -> Vec<String> {
        let found = films.versions(id).unwrap().versions;
        found.into_iter().map(|v| v.name).collect()
    };
    assert_eq!(versions(&spring.id), ["1080p", "480p"]);
    let e = a.source.details(&spring.to_entry()).unwrap();
    assert_eq!(e.subtitles[0].name, "German");
    assert_eq!(read(&a.source, &e.location), data());
    // Its files have no sound, so only the stream is offered.
    let page = films.items(&CatalogQuery::children(&home.lists[2]));
    assert_eq!(versions(&page.unwrap().items[1].id), ["HLS"]);

    let other = example(
        &server,
        "peertube",
        &json!({"server": "http://127.0.0.1:9"}),
    );
    let nowhere = other.source.check().unwrap_err();
    assert!(message(&nowhere).starts_with("There is no PeerTube server"));
}
