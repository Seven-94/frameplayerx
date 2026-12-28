//! HLS streams played from a server, as casting apps have them.
//!
//! The test film is 12 s at 10 pictures a second, each second brighter than
//! the one before, in pieces of 4 s. An advert of 4 s, one bright picture with
//! timestamps and a size of its own, comes after 8 s.

use crate::playback::watch::Reports;
use crate::playback::{OpenRequest, open};
use crate::services::Opener;
use crate::settings::Settings;
use fp_library::Library;
use fp_media::thumb::{Clip, Crop, Grabber, Rgba};
use fp_media::{Player, PlayerConfig, PlayerState};
use fp_sources::http::HttpClient;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A playlist whose pieces after the first aren't there.
const REFUSED: &str = "#EXTM3U
#EXT-X-TARGETDURATION:4
#EXTINF:4,
t0.ts
#EXTINF:4,
gone1.ts
#EXTINF:4,
gone2.ts
#EXTINF:4,
gone3.ts
#EXTINF:4,
gone4.ts
#EXT-X-ENDLIST
";

/// The stream's files on a server, whose playlist `live.m3u8` grows with each
/// request.
struct Server {
    url: String,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::<Mutex<Vec<String>>>::default();
        let log = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let log = log.clone();
                std::thread::spawn(move || answer(stream, &log));
            }
        });
        Server { url, asked }
    }

    fn open(&self, name: &str) -> Arc<dyn fp_core::ByteSource> {
        let client = HttpClient::new(Default::default(), None);
        client.open_video(&format!("{}/{name}", self.url)).unwrap()
    }

    /// What was asked for since the last call.
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

fn answer(mut stream: TcpStream, log: &Mutex<Vec<String>>) {
    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
    let Some(Ok(request)) = lines.next() else {
        return;
    };
    let headers: Vec<_> = lines
        .map_while(Result::ok)
        .take_while(|l| !l.is_empty())
        .collect();
    let name = request.split(' ').nth(1).unwrap().trim_start_matches('/');
    let before = {
        let mut log = log.lock().unwrap();
        log.push(name.to_owned());
        log.iter().filter(|n| *n == name).count() - 1
    };
    if name == "converted.mp4" {
        return convert(&mut stream, &headers);
    }
    if name == "empty.mkv" {
        return send_nothing(&mut stream);
    }
    let body = if name == "live.m3u8" {
        Some(live(before).into_bytes())
    } else if name == "refused.m3u8" {
        Some(REFUSED.into())
    } else {
        let file = name.split('?').next().unwrap();
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../fp-media/tests/data/hls/");
        std::fs::read(format!("{dir}{file}")).ok()
    };
    let status = if body.is_some() {
        "200 OK"
    } else {
        "404 Not Found"
    };
    let body = body.unwrap_or_default();
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(&body);
}

/// A film as an app sends it that converts it as it plays.
fn convert(stream: &mut TcpStream, headers: &[String]) {
    let film = include_bytes!("../../../fp-media/tests/data/h264_long_gop.mp4");
    let start = headers
        .iter()
        .find_map(|h| {
            h.to_lowercase()
                .strip_prefix("range: bytes=")?
                .split_once('-')?
                .0
                .parse()
                .ok()
        })
        .unwrap_or(0);
    let (len, end) = (film.len(), film.len() - 1);
    let _ = write!(
        stream,
        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{len}\r\n\
         contentFeatures.dlna.org: DLNA.ORG_OP=01;DLNA.ORG_CI=1\r\nConnection: close\r\n\r\n",
        len - start
    );
    let _ = stream.write_all(&film[start..]);
}

/// What an app sends whose conversion fails: a Matroska file's first bytes,
/// then zeros without end.
fn send_nothing(stream: &mut TcpStream) {
    let _ = write!(
        stream,
        "HTTP/1.1 206 Partial Content\r\nContent-Length: {0}\r\nContent-Range: bytes 0-{1}/{0}\r\n\
         contentFeatures.dlna.org: DLNA.ORG_OP=01;DLNA.ORG_CI=1\r\nConnection: close\r\n\r\n",
        1_u64 << 40,
        (1_u64 << 40) - 1
    );
    let mut head = b"\x1a\x45\xdf\xa3\x8b\x42\x82\x88matroska".to_vec();
    head.extend(b"\x18\x53\x80\x67\x01\xff\xff\xff\xff\xff\xff\xff");
    let _ = stream.write_all(&head);
    while stream.write_all(&[0; 64 << 10]).is_ok() {}
}

/// A live stream's playlist when asked for again the `nth` time: a new piece
/// each time, the oldest gone.
fn live(nth: usize) -> String {
    let pieces = ["t0.ts", "t1.ts", "t2.ts"];
    let last = (nth + 1).min(pieces.len());
    let first = last.saturating_sub(2);
    let mut text = format!(
        "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{}\n",
        first + 7
    );
    for (i, piece) in pieces.iter().enumerate().take(last).skip(first) {
        if i == 1 {
            text += "#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n#EXTINF:1,\nt1.enc\n";
            text += "#EXT-X-KEY:METHOD=NONE\n";
        } else {
            text += &format!("#EXTINF:1,\n{piece}\n");
        }
    }
    if last == pieces.len() {
        text += "#EXT-X-ENDLIST\n";
    }
    text
}

/// How bright the picture at `seconds` of the film is, 0 to 255; with the
/// advert in it or not.
fn brightness(seconds: f64, advert: bool) -> f64 {
    let luma = match seconds.floor() {
        8.0..12.0 if advert => 230.0,
        s @ 12.0.. if advert => 40.0 + 12.0 * (s - 4.0),
        s => 40.0 + 12.0 * s,
    };
    (luma - 16.0) * 255.0 / 219.0
}

fn shows(picture: &Rgba, seconds: f64, advert: bool) -> bool {
    let middle = picture.pixels.len() / 8 * 4 + picture.width as usize / 2 * 4;
    (f64::from(picture.pixels[middle]) - brightness(seconds, advert)).abs() < 5.0
}

/// Plays all of `name`, picture by picture.
fn plays_through(name: &str, pictures: u32, advert: bool) {
    let server = Server::start();
    let mut clip = Clip::open(server.open(name), name, Arc::default()).unwrap();
    let mut shown = 0;
    // The sound begins a little before the picture.
    let mut first = None;
    while let Some(at) = clip.advance().unwrap() {
        let first = *first.get_or_insert(at);
        let into = f64::from(shown) / 10.0;
        let due = first + into;
        assert!((0.0..0.25).contains(&first), "{name}: starts at {first}");
        assert!((at - due).abs() < 0.005, "{name}: {at} instead of {due}");
        let picture = clip.picture(32, 32, Crop::Full).unwrap();
        assert!(shows(&picture, into + 0.01, advert), "{name}: at {due}");
        shown += 1;
    }
    assert_eq!(shown, pictures, "{name}");
}

#[test]
fn streams_play_through_an_advert() {
    plays_through("main.m3u8", 160, true);
    // Sound and picture in the same pieces, one of them encrypted.
    plays_through("whole.m3u8", 160, true);
}

#[test]
fn a_live_stream_grows_as_it_plays() {
    plays_through("live.m3u8", 120, false);
}

#[test]
fn a_skip_lands_in_the_right_piece() {
    for name in ["main.m3u8", "whole.m3u8"] {
        let server = Server::start();
        let stop = Arc::new(AtomicBool::new(false));
        let mut grabber = Grabber::open(server.open(name), name, stop).unwrap();
        assert_eq!(grabber.info().duration, 16.0, "{name}");
        for at in [5.5, 13.5, 9.5, 0.5, 15.5, 7.5] {
            let picture = grabber.grab(at, 32, 32, Crop::Full).unwrap();
            assert!(shows(&picture, at, true), "{name}: at {at}");
        }
    }
}

/// Plays until `done`, for 10 s at most.
fn play_until(p: &Player, what: &str, done: impl Fn(&Player) -> bool) {
    let began = Instant::now();
    while !done(p) {
        assert!(p.error().is_none(), "{what}: {:?}", p.error());
        assert!(began.elapsed() < Duration::from_secs(10), "{what}");
        p.current_frame();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn player(server: &Server, name: &str) -> Player {
    let config = PlayerConfig {
        audio: fp_media::audio::output::Backend::Null,
        hw_decode: fp_media::HwDecode::Off,
        ..Default::default()
    };
    Player::open(server.open(name), name, config, |_| {
        fp_media::Tracks::default()
    })
    .unwrap()
}

#[test]
fn only_the_sound_that_plays_is_fetched() {
    let server = Server::start();
    let p = player(&server, "main.m3u8");
    let tracks: Vec<_> = p
        .info()
        .audio_streams()
        .map(|s| (s.index, s.title.clone(), s.language.clone()))
        .collect();
    let named = |i: usize| (tracks[i].1.as_deref(), tracks[i].2.as_deref());
    assert_eq!(named(0), (Some("English"), Some("en")));
    assert_eq!(named(1), (Some("Kommentar"), Some("de")));
    assert!(p.can_seek());
    play_until(&p, "the start", |p| p.position() > 0.3);

    server.asked();
    p.seek(13.0, true);
    play_until(&p, "after a skip", |p| {
        p.state() == PlayerState::Playing && p.position() > 13.3
    });
    let sound = |server: &Server| {
        let mut asked = server.asked();
        asked.retain(|n| n.starts_with('a') && !n.starts_with("adv"));
        asked
    };
    assert_eq!(sound(&server), ["a2.m4s", "a3.m4s"], "one track's");

    p.select_audio(tracks[1].0);
    play_until(&p, "with the other track", |p| {
        p.state() == PlayerState::Ended
    });
    assert!(p.error().is_none());
}

#[test]
fn pieces_the_server_refuses_end_in_an_error() {
    let server = Server::start();
    let p = player(&server, "refused.m3u8");
    let began = Instant::now();
    while p.error().is_none() {
        assert!(p.state() != PlayerState::Ended, "ended without a word");
        // The player goes on trying for 10 s.
        assert!(began.elapsed() < Duration::from_secs(20), "no error");
        p.current_frame();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(p.position() > 1.0, "what came first played");
    let mut asked = server.asked();
    asked.retain(|n| n.starts_with("gone"));
    assert_eq!(asked, ["gone1.ts", "gone2.ts", "gone3.ts"]);
}

#[test]
fn a_live_stream_cannot_skip() {
    let server = Server::start();
    let p = player(&server, "live.m3u8");
    assert!(!p.can_seek());
    assert_eq!(p.duration(), 0.0);
    play_until(&p, "the start", |p| p.position() > 0.3);
    p.seek(8.0, true);
    play_until(&p, "after a skip that does nothing", |p| p.position() > 0.6);
    assert!(p.position() < 3.0);
}

/// The user's sources take any web address for a file of theirs.
#[test]
fn a_cast_stream_plays_whatever_sources_there_are() {
    let opener = Opener::new();
    for kind in ["webdav", "heresphere"] {
        let config = serde_json::json!({
            "type": kind, "id": kind, "name": kind, "url": "http://127.0.0.1:9/videos/"
        });
        let config = serde_json::from_value(config).unwrap();
        opener.insert_source(fp_sources::build(&config).unwrap().into());
    }
    let library = Library::open_in_memory().unwrap();
    let settings = Settings {
        hardware_decoding: false,
        haptics_enabled: false,
        ..Default::default()
    };
    let server = Server::start();
    for (name, skips) in [("main.m3u8", true), ("live.m3u8", false)] {
        let request = OpenRequest {
            location: format!("{}/{name}", server.url),
            paused: true,
            cast: true,
            ..Default::default()
        };
        let playback = open(request, &opener, &library, &settings, &Reports::start())
            .unwrap_or_else(|e| panic!("{name}: {e:?}"))
            .playback;
        assert_eq!(playback.player.can_seek(), skips, "{name}");
        playback.close(&library);
        let asked = server.asked();
        assert_eq!(asked.iter().filter(|n| *n == name).count(), 1, "{name}");
    }
}

#[test]
fn a_cast_nobody_waits_for_is_not_read_on() {
    let library = Library::open_in_memory().unwrap();
    let settings = Settings {
        hardware_decoding: false,
        haptics_enabled: false,
        ..Default::default()
    };
    let server = Server::start();
    let request = OpenRequest {
        location: format!("{}/empty.mkv", server.url),
        cast: true,
        ..Default::default()
    };
    let stop = request.stop.clone();
    let opening = std::thread::spawn(move || {
        let opener = Opener::new();
        open(request, &opener, &library, &settings, &Reports::start()).map(|_| ())
    });
    std::thread::sleep(Duration::from_millis(700));
    assert!(!opening.is_finished(), "it goes on looking for a video");
    stop.store(true, Ordering::Relaxed);
    let since = Instant::now();
    assert!(opening.join().unwrap().is_err());
    assert!(since.elapsed() < Duration::from_secs(5));
}

/// Another reader would make the app convert it a second time.
#[test]
fn a_cast_that_is_converted_as_it_plays_has_one_reader() {
    let library = Library::open_in_memory().unwrap();
    let settings = Settings {
        hardware_decoding: false,
        haptics_enabled: false,
        ..Default::default()
    };
    let server = Server::start();
    let request = OpenRequest {
        location: format!("{}/converted.mp4", server.url),
        cast: true,
        ..Default::default()
    };
    let playback = open(
        request,
        &Opener::new(),
        &library,
        &settings,
        &Reports::start(),
    )
    .unwrap()
    .playback;
    assert!(playback.one_reader && playback.player.can_seek());
    play_until(&playback.player, "the start", |p| p.position() > 0.5);
    playback.close(&library);
    let asked = server.asked();
    assert!(asked.len() <= 2, "{asked:?}");
}
