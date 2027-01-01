//! HLS: a video sent as a playlist of small pieces.
//!
//! A main playlist names the qualities the video comes in and the sound
//! tracks beside them; each has a playlist of its own that lists its pieces,
//! and a live one grows as it is read again. FFmpeg reads them, but has no
//! network: what it is given are playlists rewritten here, with one quality
//! left and a short name for each piece, and it asks for the pieces by name.
//! They are fetched, and decrypted, on threads of their own, the next one
//! while the last is read.

use crate::http::HttpClient;
use crate::urlutil::{is_http_url, resolve};
use crate::{Error, Result};
use aes::Aes128;
use cbc::cipher::array::Array;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit};
use fp_core::source::{ByteSource, MemorySource, NetCounters, Pieces, Run};
use fp_core::sync::lock;
use std::collections::HashMap;
use std::fmt::Write;
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

/// The longest playlist read: hours of pieces with long signed addresses.
pub(crate) const MAX_PLAYLIST: u64 = 32 << 20;
/// The longest piece kept in memory.
const MAX_PIECE: u64 = 512 << 20;
const MAX_INIT: u64 = 8 << 20;
/// Qualities tried before giving up, best first, as a playlist may name one
/// that is gone.
const TRIES: usize = 3;
/// Sound tracks offered, as FFmpeg starts every one to learn what it is.
const MAX_AUDIO: usize = 12;
/// How long a piece is asked for again while the network is down.
const PATIENCE: Duration = Duration::from_secs(60);
/// Pieces in a row the server refuses before the stream has failed.
const REFUSALS: u32 = 3;
/// FFmpeg's scheme for names it may open, and the start of ours.
const NAME: &str = "file:";

/// Whether `start` begins a playlist: HLS, or a plain list of addresses.
pub(crate) fn is_playlist(start: &[u8]) -> bool {
    let start = start.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(start);
    start.starts_with(b"#EXTM3U")
}

/// The attributes of a tag: `KEY=VALUE` separated by commas, which a quoted
/// value may hold too.
fn attributes(mut list: &str) -> HashMap<&str, &str> {
    let mut all = HashMap::new();
    while let Some((key, rest)) = list.split_once('=') {
        let (value, rest) = match rest.strip_prefix('"') {
            Some(quoted) => {
                let (value, rest) = quoted.split_once('"').unwrap_or((quoted, ""));
                (value, rest.split_once(',').map_or("", |(_, rest)| rest))
            }
            None => rest.split_once(',').unwrap_or((rest, "")),
        };
        all.insert(key.trim(), value.trim());
        list = rest;
    }
    all
}

/// The address a playlist at `base` gives. It comes from the web, so it may
/// not lead to a file.
fn address(base: &str, uri: &str) -> Result<String> {
    let url = resolve(base, uri)?;
    if is_http_url(&url) {
        Ok(url)
    } else {
        Err(Error::invalid(&url, "not a web address"))
    }
}

/// One quality of a video.
#[derive(Clone, Debug, PartialEq)]
struct Variant {
    url: String,
    bandwidth: u64,
    pixels: u64,
    fps: f64,
    codecs: String,
    /// The group of sound tracks that go with it, unless it has its own.
    audio: Option<String>,
}

impl Variant {
    fn read(base: &str, attrs: &HashMap<&str, &str>, uri: &str) -> Result<Variant> {
        let number = |key: &str| attrs.get(key).and_then(|v| v.parse().ok());
        Ok(Variant {
            url: address(base, uri)?,
            bandwidth: number("BANDWIDTH").unwrap_or(0.0) as u64,
            pixels: attrs
                .get("RESOLUTION")
                .and_then(|r| r.split_once(['x', 'X']))
                .and_then(|(w, h)| Some(w.parse::<u64>().ok()? * h.parse::<u64>().ok()?))
                .unwrap_or(0),
            fps: number("FRAME-RATE").unwrap_or(0.0),
            codecs: attrs.get("CODECS").copied().unwrap_or("").to_lowercase(),
            audio: attrs.get("AUDIO").map(|a| (*a).to_owned()),
        })
    }

    /// Only sound, by the codecs it names.
    fn sound_only(&self) -> bool {
        const SOUND: [&str; 7] = ["mp4a", "ac-3", "ec-3", "ac-4", "opus", "flac", "alac"];
        self.pixels == 0
            && !self.codecs.is_empty()
            && self
                .codecs
                .split(',')
                .all(|c| SOUND.iter().any(|s| c.trim().starts_with(s)))
    }
}

/// A sound track beside the picture's playlist.
#[derive(Clone, Debug, PartialEq)]
struct Audio {
    group: String,
    name: String,
    language: String,
    default: bool,
    /// None for the one inside the picture's own pieces.
    url: Option<String>,
}

/// A main playlist.
#[derive(Debug, Default)]
struct Main {
    /// Best first.
    variants: Vec<Variant>,
    audio: Vec<Audio>,
}

impl Main {
    /// Reads `text`; `None` when it lists pieces itself.
    fn parse(base: &str, text: &str) -> Option<Main> {
        let mut main = Main::default();
        let mut variant = None;
        let mut names_variants = false;
        for line in text.lines().map(str::trim) {
            if let Some(list) = line.strip_prefix("#EXT-X-STREAM-INF:") {
                names_variants = true;
                variant = Some(attributes(list));
            } else if let Some(list) = line.strip_prefix("#EXT-X-MEDIA:") {
                let attrs = attributes(list);
                let of = |key: &str| attrs.get(key).copied().unwrap_or("").replace('"', "");
                if attrs.get("TYPE") == Some(&"AUDIO") {
                    let url = match attrs.get("URI") {
                        Some(uri) => match address(base, uri) {
                            Ok(url) => Some(url),
                            Err(e) => {
                                log::warn!("HLS: leaving out a sound track: {e}");
                                continue;
                            }
                        },
                        None => None,
                    };
                    main.audio.push(Audio {
                        group: of("GROUP-ID"),
                        name: of("NAME"),
                        language: of("LANGUAGE"),
                        default: attrs.get("DEFAULT") == Some(&"YES"),
                        url,
                    });
                }
            } else if !line.is_empty()
                && !line.starts_with('#')
                && let Some(attrs) = variant.take()
            {
                match Variant::read(base, &attrs, line) {
                    Ok(v) => main.variants.push(v),
                    Err(e) => log::warn!("HLS: leaving out a quality: {e}"),
                }
            }
        }
        if main.variants.iter().any(|v| !v.sound_only()) {
            main.variants.retain(|v| !v.sound_only());
        }
        main.variants.sort_by(|a, b| {
            (b.pixels.cmp(&a.pixels))
                .then(b.fps.total_cmp(&a.fps))
                .then(b.bandwidth.cmp(&a.bandwidth))
        });
        names_variants.then_some(main)
    }

    /// The sound tracks of `variant`, the one meant to play first.
    fn audio_of(&self, variant: &Variant) -> Vec<Audio> {
        let mut audio: Vec<Audio> = self
            .audio
            .iter()
            .filter(|a| Some(&a.group) == variant.audio.as_ref())
            .cloned()
            .collect();
        audio.sort_by_key(|a| !a.default);
        audio.truncate(MAX_AUDIO);
        audio
    }
}

/// Where a piece is, and how to decrypt it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Part {
    url: String,
    /// The bytes of the file that are it: from, and how many.
    range: Option<(u64, u64)>,
    key: Option<Key>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    url: String,
    iv: [u8; 16],
}

/// The `length[@offset]` of a byte range, which goes on from `after` when it
/// doesn't say where it starts.
fn byte_range(range: &str, after: u64) -> Option<(u64, u64)> {
    let (len, from) = match range.trim().split_once('@') {
        Some((len, from)) => (len, from.parse().ok()?),
        None => (range.trim(), after),
    };
    Some((from, len.parse().ok()?))
}

/// A number a playlist counts on from, kept where that can't overflow.
fn number(n: &str) -> u64 {
    n.trim().parse().unwrap_or(0).min(1 << 53)
}

fn iv(hex: &str) -> Option<[u8; 16]> {
    let hex = hex.strip_prefix("0x").or_else(|| hex.strip_prefix("0X"))?;
    u128::from_str_radix(hex, 16).ok().map(u128::to_be_bytes)
}

/// One piece of a playlist.
#[derive(Clone, Debug)]
struct Entry {
    part: Part,
    seconds: f64,
    /// Where in the video it starts, seconds, counted by the playlist.
    start: f64,
    /// Goes up where the timestamps break off ([`Run::clock`]).
    clock: u64,
    /// What comes before it in an MP4 stream, of [`Listing::inits`].
    init: Option<usize>,
}

/// A playlist of pieces.
#[derive(Debug, Default)]
struct Listing {
    /// The number of the first piece; the rest count on from it.
    first: u64,
    entries: Vec<Entry>,
    inits: Vec<Part>,
    /// The longest piece, in the playlist's words.
    longest: String,
    /// It has all its pieces, rather than growing.
    ended: bool,
}

/// The pieces of a playlist that a [`Run`] has.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    from: u64,
    /// Only those of this clock.
    clock: Option<u64>,
    /// Only those before this one.
    until: Option<u64>,
}

impl Listing {
    /// Reads the playlist at `base`.
    fn parse(base: &str, text: &str) -> Result<Listing> {
        let mut l = Listing::default();
        let mut seconds = None;
        let mut start = 0.0;
        let mut clock = 0;
        let mut key: Option<(String, Option<[u8; 16]>)> = None;
        // A piece's number stands in for an IV its key leaves out.
        let sealed = |key: &Option<(String, Option<[u8; 16]>)>, seq: u64| {
            key.as_ref().map(|(url, iv)| Key {
                url: url.clone(),
                iv: iv.unwrap_or(u128::from(seq).to_be_bytes()),
            })
        };
        let mut init = None;
        let mut range: Option<&str> = None;
        let mut range_end = 0;
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let seq = l.first + l.entries.len() as u64;
            if !line.starts_with('#') {
                let Some(seconds) = seconds.take() else {
                    continue;
                };
                let bytes = range.take().and_then(|r| byte_range(r, range_end));
                range_end = bytes.map_or(0, |(from, len)| from.saturating_add(len));
                l.entries.push(Entry {
                    part: Part {
                        url: address(base, line)?,
                        range: bytes,
                        key: sealed(&key, seq),
                    },
                    seconds,
                    start,
                    clock,
                    init,
                });
                start += seconds;
            } else if let Some(info) = line.strip_prefix("#EXTINF:") {
                let length = info.split(',').next().and_then(|n| n.trim().parse().ok());
                let length = length.filter(|l: &f64| l.is_finite()).unwrap_or(0.0);
                seconds = Some(length.clamp(0.0, 86_400.0));
            } else if let Some(r) = line.strip_prefix("#EXT-X-BYTERANGE:") {
                range = Some(r);
            } else if let Some(n) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
                if l.entries.is_empty() {
                    l.first = number(n);
                }
            } else if let Some(n) = line.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:") {
                if l.entries.is_empty() {
                    clock = number(n);
                }
            } else if line == "#EXT-X-DISCONTINUITY" {
                clock += 1;
            } else if let Some(list) = line.strip_prefix("#EXT-X-KEY:") {
                let attrs = attributes(list);
                key = match (attrs.get("METHOD").copied(), attrs.get("URI")) {
                    (Some("NONE"), _) => None,
                    (Some("AES-128"), Some(uri))
                        if attrs.get("KEYFORMAT").is_none_or(|f| *f == "identity") =>
                    {
                        Some((address(base, uri)?, attrs.get("IV").and_then(|v| iv(v))))
                    }
                    _ => return Err(Error::Protected),
                };
            } else if let Some(list) = line.strip_prefix("#EXT-X-MAP:") {
                let attrs = attributes(list);
                let Some(uri) = attrs.get("URI") else {
                    continue;
                };
                let part = Part {
                    url: address(base, uri)?,
                    range: attrs.get("BYTERANGE").and_then(|r| byte_range(r, 0)),
                    key: sealed(&key, seq),
                };
                // Some name it again after every break.
                let known = l.inits.iter().position(|p| *p == part);
                init = known.or_else(|| {
                    l.inits.push(part);
                    Some(l.inits.len() - 1)
                });
            } else if let Some(n) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
                l.longest = n.trim().chars().filter(char::is_ascii_digit).collect();
            } else if line.starts_with("#EXT-X-ENDLIST") || line == "#EXT-X-PLAYLIST-TYPE:VOD" {
                l.ended = true;
            }
        }
        if l.entries.is_empty() && l.ended {
            return Err(Error::parse("an HLS playlist", "it lists nothing"));
        }
        Ok(l)
    }

    fn get(&self, seq: u64) -> Option<&Entry> {
        self.entries
            .get(usize::try_from(seq.checked_sub(self.first)?).ok()?)
    }

    /// The pieces, with their numbers.
    fn numbered(&self) -> impl Iterator<Item = (u64, &Entry)> {
        (self.first..).zip(&self.entries)
    }

    /// The piece that shows at `seconds`.
    fn at(&self, seconds: f64) -> Option<(u64, &Entry)> {
        let i = self.entries.partition_point(|e| e.start <= seconds);
        let i = i.saturating_sub(1);
        Some((self.first + i as u64, self.entries.get(i)?))
    }

    fn duration(&self) -> f64 {
        self.entries.last().map_or(0.0, |e| e.start + e.seconds)
    }

    /// The piece a live stream starts at: the newest ones may not be there
    /// yet, and what plays must not run out.
    fn live_start(&self) -> u64 {
        self.first + self.entries.len().saturating_sub(3) as u64
    }

    /// Keeps the clocks of `before`, when the playlist is read again: a server
    /// may forget to count the ones gone from it.
    fn follow(&mut self, before: &Listing) {
        let known = self
            .numbered()
            .find_map(|(seq, e)| Some((e.clock, before.get(seq)?.clock)));
        if let Some((now, was)) = known {
            for e in &mut self.entries {
                e.clock = (e.clock + was).saturating_sub(now);
            }
        }
    }

    /// The playlist FFmpeg reads for `span`, as number `list`.
    fn text(&self, list: usize, span: Span) -> String {
        let mut text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:{}\n", self.longest);
        let mut init = None;
        let mut started = false;
        let mut over = self.ended;
        for (seq, e) in self.numbered().filter(|(seq, _)| *seq >= span.from) {
            if span.clock.is_some_and(|c| c != e.clock) || span.until.is_some_and(|u| seq >= u) {
                over = true;
                break;
            }
            if !std::mem::replace(&mut started, true) {
                let _ = writeln!(text, "#EXT-X-MEDIA-SEQUENCE:{seq}");
            }
            if e.init != init {
                init = e.init;
                if let Some(i) = init {
                    let _ = writeln!(text, "#EXT-X-MAP:URI=\"{NAME}{list}.init{i}\"");
                }
            }
            let _ = writeln!(text, "#EXTINF:{:.6},\n{NAME}{list}.{seq}", e.seconds);
        }
        if !started {
            let _ = writeln!(text, "#EXT-X-MEDIA-SEQUENCE:{}", span.from);
        }
        if over {
            text.push_str("#EXT-X-ENDLIST\n");
        }
        text
    }
}

/// Bytes of a piece as they arrive.
#[derive(Default)]
struct Fetch {
    got: Mutex<Got>,
    news: Condvar,
    unwanted: AtomicBool,
}

#[derive(Default)]
struct Got {
    bytes: Vec<u8>,
    end: Option<std::result::Result<(), String>>,
}

impl Fetch {
    fn finished(&self) -> bool {
        matches!(lock(&self.got).end, Some(Ok(())))
    }

    fn finish(&self, end: std::result::Result<(), String>) {
        lock(&self.got).end = Some(end);
        self.news.notify_all();
    }
}

/// A piece somebody wants, which stops being fetched once dropped.
struct Piece(Arc<Fetch>);

impl Drop for Piece {
    fn drop(&mut self) {
        self.0.unwanted.store(true, Ordering::Release);
    }
}

/// A piece as FFmpeg reads it.
struct Reader {
    piece: Piece,
    stop: Arc<AtomicBool>,
}

impl ByteSource for Reader {
    fn size(&self) -> Option<u64> {
        let got = lock(&self.piece.0.got);
        matches!(got.end, Some(Ok(()))).then_some(got.bytes.len() as u64)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut got = lock(&self.piece.0.got);
        loop {
            if let Some(rest) = got.bytes.get(offset as usize..).filter(|r| !r.is_empty()) {
                let n = rest.len().min(buf.len());
                buf[..n].copy_from_slice(&rest[..n]);
                return Ok(n);
            }
            match &got.end {
                Some(Ok(())) => return Ok(0),
                Some(Err(e)) => return Err(io::Error::other(e.clone())),
                None if self.stop.load(Ordering::Relaxed) => {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                None => {}
            }
            got = self
                .piece
                .0
                .news
                .wait_timeout(got, Duration::from_millis(100))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    fn describe(&self) -> String {
        "a piece of an HLS stream".into()
    }
}

/// Decrypts a piece as it arrives (AES-128 in CBC mode, PKCS#7 padding).
struct Decrypt {
    cbc: cbc::Decryptor<Aes128>,
    /// What is not a whole block yet, and the last block, whose padding goes
    /// if it is the end.
    held: Vec<u8>,
}

impl Decrypt {
    fn new(key: &[u8; 16], iv: &[u8; 16]) -> Decrypt {
        Decrypt {
            cbc: cbc::Decryptor::new(&(*key).into(), &(*iv).into()),
            held: Vec::new(),
        }
    }

    fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.held.extend_from_slice(bytes);
        let whole = self.held.len().saturating_sub(1) / 16 * 16;
        let rest = self.held.split_off(whole);
        let mut out = std::mem::replace(&mut self.held, rest);
        self.cbc
            .decrypt_blocks(Array::slice_as_chunks_mut(&mut out).0);
        out
    }

    fn end(mut self) -> std::result::Result<Vec<u8>, String> {
        if self.held.is_empty() {
            return Ok(Vec::new());
        }
        let (blocks, rest) = Array::slice_as_chunks_mut(&mut self.held);
        if !rest.is_empty() {
            return Err("an encrypted piece was cut short".into());
        }
        self.cbc.decrypt_blocks(blocks);
        let padding = usize::from(self.held.last().copied().unwrap_or(0));
        // Some packagers leave the padding out.
        if (1..=16).contains(&padding) && self.held.ends_with(&vec![padding as u8; padding]) {
            self.held.truncate(self.held.len() - padding);
        }
        Ok(self.held)
    }
}

/// One playlist of pieces, as it is being read.
struct List {
    url: String,
    /// What a sound track is called.
    name: String,
    language: String,
    default: bool,
    now: Mutex<Reading>,
}

struct Reading {
    listing: Listing,
    /// The listing hasn't been given to FFmpeg yet.
    fresh: bool,
    /// The piece FFmpeg reads.
    open: Option<(u64, Arc<Fetch>)>,
    /// The one fetched ahead of it.
    next: Option<(u64, Piece)>,
}

struct Stream {
    client: HttpClient,
    /// The picture's, then the sound tracks'.
    lists: Vec<List>,
    /// What the sound inside the picture's pieces is called.
    own_sound: Option<Audio>,
    bandwidth: u64,
    keys: Mutex<HashMap<String, [u8; 16]>>,
    inits: Mutex<HashMap<Part, Vec<u8>>>,
    net: Arc<NetCounters>,
    /// Pieces refused in a row.
    refused: AtomicU32,
    failure: Mutex<Option<String>>,
}

impl Stream {
    fn fetch_listing(client: &HttpClient, url: &str) -> Result<Listing> {
        let (at, text) = fetch_playlist(client, url)?;
        Listing::parse(&at, &text)
    }

    /// Fetches a piece of playlist `list` on a thread of its own.
    fn start(self: &Arc<Self>, list: usize, part: Part) -> Piece {
        let fetch = Arc::new(Fetch::default());
        let (to, stream) = (fetch.clone(), Arc::downgrade(self));
        let spawned = std::thread::Builder::new()
            .name("hls".into())
            .spawn(move || {
                let end = Stream::fetch(&stream, &part, &to);
                to.finish(end);
                if let Some(stream) = stream.upgrade() {
                    stream.read_ahead(list);
                }
            });
        if let Err(e) = spawned {
            fetch.finish(Err(e.to_string()));
        }
        Piece(fetch)
    }

    /// Fetches the piece after the one FFmpeg reads, once that one is here.
    fn read_ahead(self: &Arc<Self>, list: usize) {
        let mut now = lock(&self.lists[list].now);
        let Some((seq, open)) = &now.open else {
            return;
        };
        let next = seq + 1;
        if !open.finished() || now.next.as_ref().is_some_and(|(n, _)| *n == next) {
            return;
        }
        if let Some(part) = now.listing.get(next).map(|e| e.part.clone()) {
            now.next = Some((next, self.start(list, part)));
        }
    }

    /// Fetches piece `seq` of playlist `list`, which FFmpeg is about to ask
    /// for, unless it is here.
    fn begin(self: &Arc<Self>, list: usize, seq: u64) {
        let mut now = lock(&self.lists[list].now);
        let was = now.open.take();
        if now.next.as_ref().is_some_and(|(n, _)| *n == seq) {
            return;
        }
        now.next = match was {
            Some((n, fetch)) if n == seq && fetch.finished() => Some((seq, Piece(fetch))),
            was => {
                // What FFmpeg was reading is of no use any more.
                drop(was.map(|(_, fetch)| Piece(fetch)));
                let part = now.listing.get(seq).map(|e| e.part.clone());
                part.map(|part| (seq, self.start(list, part)))
            }
        };
    }

    /// Fetches `part` into `to`. A connection that breaks is made again, and
    /// goes on where it stopped.
    fn fetch(stream: &Weak<Self>, part: &Part, to: &Fetch) -> std::result::Result<(), String> {
        let gone = || "closed".to_string();
        let (client, net, mut decrypt) = {
            let s = stream.upgrade().ok_or_else(gone)?;
            let decrypt = match &part.key {
                Some(key) => Some(Decrypt::new(
                    &s.key(&key.url).map_err(|e| s.note_refusal(&e))?,
                    &key.iv,
                )),
                None => None,
            };
            (s.client.clone(), s.net.clone(), decrypt)
        };
        let (from, len) = part.range.unzip();
        let from = from.unwrap_or(0);
        let mut read = 0;
        let mut progress = Instant::now();
        let mut chunk = vec![0; 64 << 10];
        loop {
            let left = len.map(|l| l.saturating_sub(read));
            let start = read;
            let broke = match client.get_part(&part.url, from.saturating_add(read), left) {
                Ok((mut body, total)) => loop {
                    if to.unwanted.load(Ordering::Acquire) {
                        return Err(gone());
                    }
                    match body.read(&mut chunk) {
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(e) => break e.to_string(),
                        Ok(0) if total.is_some_and(|t| read - start < t) => {
                            break "the server broke off".into();
                        }
                        Ok(0) => {
                            if let Some(d) = decrypt {
                                lock(&to.got).bytes.extend(d.end()?);
                            }
                            if let Some(s) = stream.upgrade() {
                                s.refused.store(0, Ordering::Relaxed);
                            }
                            return Ok(());
                        }
                        Ok(n) => {
                            net.bytes.fetch_add(n as u64, Ordering::Relaxed);
                            read += n as u64;
                            progress = Instant::now();
                            if read > MAX_PIECE {
                                return Err("a piece is too large".into());
                            }
                            let mut got = lock(&to.got);
                            match &mut decrypt {
                                Some(d) => got.bytes.extend(d.push(&chunk[..n])),
                                None => got.bytes.extend_from_slice(&chunk[..n]),
                            }
                            drop(got);
                            to.news.notify_all();
                        }
                    }
                },
                Err(e @ (Error::Http { .. } | Error::Io(_) | Error::HttpStatus { .. })) => {
                    e.to_string()
                }
                Err(e) => {
                    let s = stream.upgrade().ok_or_else(gone)?;
                    return Err(s.note_refusal(&e));
                }
            };
            net.retries.fetch_add(1, Ordering::Relaxed);
            if progress.elapsed() > PATIENCE {
                if let Some(s) = stream.upgrade() {
                    lock(&s.failure).get_or_insert(broke.clone());
                }
                return Err(broke);
            }
            log::debug!("HLS: a piece again from byte {read}: {broke}");
            std::thread::sleep(Duration::from_millis(500));
            if to.unwanted.load(Ordering::Acquire) {
                return Err(gone());
            }
        }
    }

    /// A piece the server refuses is left out; some in a row, and the stream
    /// has failed (its addresses are often good for a few hours only).
    fn note_refusal(&self, e: &Error) -> String {
        let e = e.to_string();
        if self.refused.fetch_add(1, Ordering::Relaxed) + 1 >= REFUSALS {
            lock(&self.failure).get_or_insert(e.clone());
        }
        e
    }

    fn key(&self, url: &str) -> Result<[u8; 16]> {
        if let Some(key) = lock(&self.keys).get(url) {
            return Ok(*key);
        }
        let bytes = self.client.get_bytes(url, 64)?;
        let key = <[u8; 16]>::try_from(&*bytes)
            .map_err(|_| Error::parse("an HLS key", format!("{} bytes", bytes.len())))?;
        lock(&self.keys).insert(url.to_owned(), key);
        Ok(key)
    }

    /// An MP4 stream's first bytes, asked for again after every skip.
    fn init(&self, part: &Part) -> Result<Vec<u8>> {
        if let Some(bytes) = lock(&self.inits).get(part) {
            return Ok(bytes.clone());
        }
        let (from, len) = part.range.unzip();
        let (body, _) = self.client.get_part(&part.url, from.unwrap_or(0), len)?;
        let mut bytes = Vec::new();
        body.take(MAX_INIT).read_to_end(&mut bytes)?;
        if let Some(key) = &part.key {
            let mut d = Decrypt::new(&self.key(&key.url)?, &key.iv);
            let mut clear = d.push(&bytes);
            clear.extend(d.end().map_err(|e| Error::parse("an HLS stream", e))?);
            bytes = clear;
        }
        lock(&self.inits).insert(part.clone(), bytes.clone());
        Ok(bytes)
    }

    fn open(
        self: &Arc<Self>,
        name: &str,
        stop: Arc<AtomicBool>,
        spans: &[Option<Span>],
    ) -> io::Result<Arc<dyn ByteSource>> {
        let missing =
            || io::Error::new(io::ErrorKind::NotFound, format!("no {name} in the stream"));
        if let Some(e) = lock(&self.failure).clone() {
            return Err(io::Error::other(e));
        }
        let name = name.strip_prefix(NAME).ok_or_else(missing)?;
        let (number, piece) = match name.split_once('.') {
            Some((n, piece)) => (n, Some(piece)),
            None => (name, None),
        };
        let number: usize = number.parse().map_err(|_| missing())?;
        let list = self.lists.get(number).ok_or_else(missing)?;
        let Some(piece) = piece else {
            let span = spans.get(number).copied().flatten().ok_or_else(missing)?;
            // Asked for again, it is a live one, which has grown.
            let grows = {
                let mut now = lock(&list.now);
                !std::mem::take(&mut now.fresh) && !now.listing.ended
            };
            if grows {
                let mut listing = Stream::fetch_listing(&self.client, &list.url)?;
                let mut now = lock(&list.now);
                listing.follow(&now.listing);
                now.listing = listing;
                drop(now);
                self.read_ahead(number);
            }
            let text = lock(&list.now).listing.text(number, span);
            return Ok(Arc::new(MemorySource(text.into_bytes())));
        };
        if let Some(n) = piece.strip_prefix("init") {
            let init = n
                .parse::<usize>()
                .ok()
                .and_then(|n| lock(&list.now).listing.inits.get(n).cloned())
                .ok_or_else(missing)?;
            return Ok(Arc::new(MemorySource(self.init(&init)?)));
        }
        let seq: u64 = piece.parse().map_err(|_| missing())?;
        let piece = {
            let mut now = lock(&list.now);
            let piece = match now.next.take() {
                Some((n, piece)) if n == seq => piece,
                _ => {
                    let entry = now.listing.get(seq).ok_or_else(missing)?;
                    self.start(number, entry.part.clone())
                }
            };
            now.open = Some((seq, piece.0.clone()));
            piece
        };
        self.read_ahead(number);
        Ok(Arc::new(Reader { piece, stop }))
    }

    /// The pieces of sound track `list` that go with a run of the picture's:
    /// those of clock `clock`, from the piece at `start` seconds on, or in a
    /// live stream from about as far before its end. `end` is where the run
    /// ends, seconds.
    fn sound_span(&self, list: usize, clock: u64, start: Option<f64>, end: Option<f64>) -> Span {
        let now = lock(&self.lists[list].now);
        let l = &now.listing;
        let from = match start {
            Some(start) => l.at(start + 0.001).map_or(l.first, |(seq, _)| seq),
            None => l.live_start(),
        };
        // Where it doesn't say that its clock changes, the time tells.
        let counted = l.entries.iter().any(|e| e.clock == clock);
        if !counted {
            let until = end.and_then(|end| l.at(end + 0.001)).map(|(seq, _)| seq);
            return Span {
                from,
                clock: None,
                until: until.filter(|u| *u > from),
            };
        }
        let mut own = l.numbered().filter(|(_, e)| e.clock == clock);
        let first = own.next().map_or(from, |(seq, _)| seq);
        let last = own.last().map_or(first, |(seq, _)| seq);
        Span {
            from: from.clamp(first, last),
            clock: Some(clock),
            until: None,
        }
    }

    /// The run that starts with piece `seq` of the picture, with the sound
    /// tracks `tracks`.
    fn run(self: &Arc<Self>, seq: u64, tracks: &[usize]) -> Option<(HlsStream, f64)> {
        let (clock, start, end, live) = {
            let now = lock(&self.lists[0].now);
            let l = &now.listing;
            let e = l.get(seq)?;
            let after = l.numbered().find(|(n, o)| *n > seq && o.clock != e.clock);
            (e.clock, e.start, after.map(|(_, o)| o.start), !l.ended)
        };
        let mut spans = vec![None; self.lists.len()];
        spans[0] = Some(Span {
            from: seq,
            clock: Some(clock),
            until: None,
        });
        for &t in tracks {
            if t > 0 && t < spans.len() {
                spans[t] = Some(self.sound_span(t, clock, (!live).then_some(start), end));
            }
        }
        // FFmpeg starts them one after another, so they are fetched together.
        for (list, span) in spans.iter().enumerate() {
            if let Some(span) = span {
                self.begin(list, span.from);
            }
        }
        let mut main = String::from("#EXTM3U\n");
        let mut sound = |n: usize, language: &str, default: bool, own: bool| {
            let _ = write!(
                main,
                "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"{n}\",LANGUAGE=\"{language}\",DEFAULT={}",
                if default { "YES" } else { "NO" }
            );
            if !own {
                let _ = write!(main, ",URI=\"{NAME}{n}\"");
            }
            main.push('\n');
        };
        if let Some(a) = &self.own_sound {
            sound(0, &a.language, a.default, true);
        }
        for (n, l) in self.lists.iter().enumerate().skip(1) {
            if spans[n].is_some() {
                sound(n, &l.language, l.default, false);
            }
        }
        let _ = writeln!(
            main,
            "#EXT-X-STREAM-INF:BANDWIDTH={},AUDIO=\"a\"\n{NAME}0",
            self.bandwidth
        );
        let run = HlsStream {
            main: main.into_bytes(),
            spans,
            clock,
            stream: self.clone(),
        };
        Some((run, start))
    }
}

/// One run of an HLS stream: the main playlist FFmpeg is given, and what it
/// names.
pub(crate) struct HlsStream {
    main: Vec<u8>,
    /// The pieces of each playlist that are in it.
    spans: Vec<Option<Span>>,
    clock: u64,
    stream: Arc<Stream>,
}

impl HlsStream {
    /// Opens the stream whose playlist at `url` says `text`, in the best
    /// quality it names.
    pub(crate) fn open(client: &HttpClient, url: &str, text: &str) -> Result<Arc<dyn ByteSource>> {
        let picture = |url: &str, listing| List {
            url: url.to_owned(),
            name: String::new(),
            language: String::new(),
            default: false,
            now: Mutex::new(Reading::new(listing)),
        };
        let mut lists = Vec::new();
        let mut bandwidth = 0;
        let mut own_sound = None;
        if let Some(main) = Main::parse(url, text) {
            let mut last = Error::parse("an HLS playlist", "it names no video");
            for v in main.variants.iter().take(TRIES) {
                match Stream::fetch_listing(client, &v.url) {
                    Ok(listing) => {
                        bandwidth = v.bandwidth;
                        lists.push(picture(&v.url, listing));
                        let (own, beside) =
                            main.audio_of(v).into_iter().partition(|a| a.url.is_none());
                        own_sound = Vec::into_iter(own).next();
                        lists.extend(fetch_audio(client, beside));
                        break;
                    }
                    Err(e) => {
                        log::warn!("HLS: a quality can't play: {e}");
                        last = e;
                    }
                }
            }
            if lists.is_empty() {
                return Err(last);
            }
        } else {
            lists.push(picture(url, Listing::parse(url, text)?));
        }
        let (start, live) = {
            let now = lock(&lists[0].now);
            let l = &now.listing;
            (if l.ended { l.first } else { l.live_start() }, !l.ended)
        };
        log::info!(
            "HLS: {}{} kbit/s, {} sound tracks beside the picture",
            if live { "live, " } else { "" },
            bandwidth / 1000,
            lists.len() - 1
        );
        let tracks: Vec<usize> = (1..lists.len()).collect();
        let stream = Arc::new(Stream {
            client: client.clone(),
            lists,
            own_sound,
            bandwidth,
            keys: Mutex::default(),
            inits: Mutex::default(),
            net: Arc::default(),
            refused: AtomicU32::new(0),
            failure: Mutex::default(),
        });
        let (run, _) = stream
            .run(start, &tracks)
            .ok_or_else(|| Error::parse("an HLS playlist", "it lists nothing yet"))?;
        Ok(Arc::new(run))
    }
}

impl Reading {
    fn new(listing: Listing) -> Reading {
        Reading {
            listing,
            fresh: true,
            open: None,
            next: None,
        }
    }
}

/// A playlist's text, after the address it came from.
type Playlist = (String, String);

/// The playlist at `url`, which a redirect may lead elsewhere.
fn fetch_playlist(client: &HttpClient, url: &str) -> Result<Playlist> {
    let (at, text) = client.get_page(url, MAX_PLAYLIST)?;
    if is_playlist(&text) {
        Ok((at, String::from_utf8_lossy(&text).into_owned()))
    } else {
        Err(Error::parse(client.shown(url), "it isn't an HLS playlist"))
    }
}

/// The playlists of the sound tracks `audio`, fetched all at once.
fn fetch_audio(client: &HttpClient, audio: Vec<Audio>) -> Vec<List> {
    std::thread::scope(|s| {
        let asked: Vec<_> = audio
            .into_iter()
            .filter_map(|a| {
                let url = a.url.clone()?;
                let from = url.clone();
                let fetched = s.spawn(move || Stream::fetch_listing(client, &from));
                Some((a, url, fetched))
            })
            .collect();
        asked
            .into_iter()
            .filter_map(|(a, url, fetched)| {
                let listing = fetched
                    .join()
                    .ok()?
                    .inspect_err(|e| log::warn!("HLS: leaving out a sound track: {e}"))
                    .ok()?;
                Some(List {
                    url,
                    name: a.name,
                    language: a.language,
                    default: a.default,
                    now: Mutex::new(Reading::new(listing)),
                })
            })
            .collect()
    })
}

impl ByteSource for HlsStream {
    fn size(&self) -> Option<u64> {
        Some(self.main.len() as u64)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let rest = self.main.get(offset as usize..).unwrap_or(&[]);
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }

    fn describe(&self) -> String {
        format!(
            "HLS {}",
            self.stream.client.shown(&self.stream.lists[0].url)
        )
    }

    fn remote(&self) -> bool {
        true
    }

    fn net(&self) -> Option<Arc<NetCounters>> {
        Some(self.stream.net.clone())
    }

    fn pieces(&self) -> Option<&dyn Pieces> {
        Some(self)
    }
}

impl Pieces for HlsStream {
    fn open(&self, name: &str, stop: Arc<AtomicBool>) -> io::Result<Arc<dyn ByteSource>> {
        self.stream.open(name, stop, &self.spans)
    }

    fn failure(&self) -> Option<String> {
        lock(&self.stream.failure).clone()
    }

    fn duration(&self) -> Option<f64> {
        let now = lock(&self.stream.lists[0].now);
        now.listing.ended.then(|| now.listing.duration())
    }

    fn clock(&self) -> u64 {
        self.clock
    }

    fn track_name(&self, track: usize) -> Option<String> {
        let name = match track {
            0 => &self.stream.own_sound.as_ref()?.name,
            n => &self.stream.lists.get(n)?.name,
        };
        Some(name.clone()).filter(|n| !n.is_empty())
    }

    fn at(&self, seconds: f64, tracks: &[usize]) -> Option<Run> {
        let seq = {
            let now = lock(&self.stream.lists[0].now);
            now.listing.ended.then(|| now.listing.at(seconds))??.0
        };
        let (run, start) = self.stream.run(seq, tracks)?;
        Some(Run {
            clock: run.clock,
            playlist: Arc::new(run),
            start,
        })
    }

    fn after(&self, tracks: &[usize]) -> Option<Run> {
        let from = self.spans[0]?.from;
        let seq = {
            let now = lock(&self.stream.lists[0].now);
            let mut later = now.listing.numbered();
            later
                .find(|(seq, e)| *seq > from && e.clock != self.clock)?
                .0
        };
        let (run, start) = self.stream.run(seq, tracks)?;
        Some(Run {
            clock: run.clock,
            playlist: Arc::new(run),
            start,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::{BlockModeEncrypt, block_padding::Pkcs7};

    const AT: &str = "https://v.example/a/b/list.m3u8?t=1";

    fn listing(lines: &str) -> Listing {
        Listing::parse(AT, &format!("#EXTM3U\n{lines}")).unwrap()
    }

    #[test]
    fn the_best_quality_comes_first_with_its_sound() {
        let main = Main::parse(
            AT,
            r#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="low",NAME="Low",URI="low.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="high",NAME="Notes, spoken",LANGUAGE="en",URI="/notes.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="high",NAME="Main",LANGUAGE="en",DEFAULT=YES
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="high",NAME="A file",URI="file:///etc/passwd"
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="s",NAME="English",URI="s.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=9000000,CODECS="mp4a.40.2"
sound.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1280x720,CODECS="avc1.64,mp4a.40.2",AUDIO="low"
720.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080,FRAME-RATE=30,AUDIO="high"
1080.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=1920x1080,FRAME-RATE=60.000,AUDIO="high"
https://cdn.example/1080p60.m3u8
"#,
        )
        .unwrap();
        let urls: Vec<_> = main.variants.iter().map(|v| v.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://cdn.example/1080p60.m3u8",
                "https://v.example/a/b/1080.m3u8",
                "https://v.example/a/b/720.m3u8",
            ]
        );
        let sound = main.audio_of(&main.variants[0]);
        let sound: Vec<_> = sound
            .iter()
            .map(|a| (a.name.as_str(), a.url.as_deref()))
            .collect();
        assert_eq!(
            sound,
            [
                ("Main", None),
                ("Notes, spoken", Some("https://v.example/notes.m3u8")),
            ]
        );
        assert!(Main::parse(AT, "#EXTM3U\n#EXTINF:4,\na.ts\n").is_none());
    }

    #[test]
    fn only_sound_plays_when_there_is_nothing_else() {
        let text = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=9,CODECS=\"mp4a.40.2\"\nsound.m3u8\n";
        assert_eq!(Main::parse(AT, text).unwrap().variants.len(), 1);
    }

    #[test]
    fn pieces_are_parts_of_files_with_their_keys() {
        let l = listing(
            r#"#EXT-X-MEDIA-SEQUENCE:20
#EXT-X-MAP:URI="film.mp4",BYTERANGE="800@0"
#EXTINF:6.5,A title, with a comma
#EXT-X-BYTERANGE:1000@800
film.mp4
#EXTINF:5,
#EXT-X-BYTERANGE:500
film.mp4
#EXT-X-KEY:METHOD=AES-128,URI="k?n=1"
#EXTINF:4,
c.ts
#EXT-X-KEY:METHOD=AES-128,URI="k?n=2",IV=0x0000000000000000000000000000ABCD
#EXTINF:4,
d.ts
#EXT-X-KEY:METHOD=NONE
#EXTINF:4,
e.ts
#EXT-X-ENDLIST
"#,
        );
        assert!(l.ended);
        assert_eq!(l.duration(), 23.5);
        let range = |seq| l.get(seq).unwrap().part.range;
        assert_eq!(range(20), Some((800, 1000)));
        assert_eq!(range(21), Some((1800, 500)));
        assert_eq!(range(22), None);
        let key = |seq| {
            let key = l.get(seq).unwrap().part.key.clone()?;
            Some((key.url, u128::from_be_bytes(key.iv)))
        };
        assert_eq!(key(21), None);
        let at = |n| format!("https://v.example/a/b/k?n={n}");
        assert_eq!(key(22), Some((at(1), 22)), "its number is the IV");
        assert_eq!(key(23), Some((at(2), 0xabcd)));
        assert_eq!(key(24), None);
        assert!(l.get(25).is_none() && l.get(19).is_none());
        assert_eq!(l.at(-1.0).unwrap().0, 20);
        assert_eq!(l.at(11.4).unwrap().0, 21);
        assert_eq!(l.at(11.5).unwrap().0, 22);
        assert_eq!(l.at(1e9).unwrap().0, 24);
    }

    #[test]
    fn a_stream_only_its_own_app_can_decrypt_says_so() {
        for method in [
            r#"METHOD=SAMPLE-AES,URI="skd://key""#,
            r#"METHOD=AES-128,URI="https://k/1",KEYFORMAT="com.apple.streamingkeydelivery""#,
        ] {
            let text = format!("#EXTM3U\n#EXT-X-KEY:{method}\n#EXTINF:4,\na.ts\n");
            assert!(matches!(Listing::parse(AT, &text), Err(Error::Protected)));
        }
    }

    #[test]
    fn a_playlist_names_nothing_but_web_addresses() {
        for uri in ["file:///etc/passwd", "smb://nas/a.ts", "data:text/plain,a"] {
            let text = format!("#EXTM3U\n#EXTINF:4,\n{uri}\n");
            assert!(Listing::parse(AT, &text).is_err(), "{uri}");
            assert!(address(AT, uri).is_err(), "{uri}");
        }
    }

    const FILM_AND_ADVERT: &str = "#EXT-X-MEDIA-SEQUENCE:5
#EXT-X-DISCONTINUITY-SEQUENCE:2
#EXT-X-TARGETDURATION:4
#EXT-X-MAP:URI=\"film.mp4\"
#EXTINF:4,
f0.m4s
#EXTINF:4,
f1.m4s
#EXT-X-DISCONTINUITY
#EXT-X-MAP:URI=\"advert.mp4\"
#EXTINF:3,
a0.m4s
#EXT-X-DISCONTINUITY
#EXT-X-MAP:URI=\"film.mp4\"
#EXTINF:4,
f2.m4s
";

    #[test]
    fn a_run_ends_where_the_timestamps_break_off() {
        let l = listing(FILM_AND_ADVERT);
        let clocks: Vec<_> = l.entries.iter().map(|e| (e.start, e.clock)).collect();
        assert_eq!(clocks, [(0.0, 2), (4.0, 2), (8.0, 3), (11.0, 4)]);
        assert_eq!(l.inits.len(), 2, "the film's is the same again");
        let run = |from, clock| {
            let span = Span {
                from,
                clock: Some(clock),
                until: None,
            };
            l.text(1, span)
        };
        assert_eq!(
            run(6, 2),
            "#EXTM3U
#EXT-X-TARGETDURATION:4
#EXT-X-MEDIA-SEQUENCE:6
#EXT-X-MAP:URI=\"file:1.init0\"
#EXTINF:4.000000,
file:1.6
#EXT-X-ENDLIST
"
        );
        // More may come of the last one.
        assert!(!run(8, 4).contains("ENDLIST"));
    }

    #[test]
    fn a_live_playlist_keeps_its_clocks_as_pieces_go() {
        let was = listing(FILM_AND_ADVERT);
        assert_eq!(was.live_start(), 6);
        // The first two are gone, and it doesn't say how many breaks were.
        let mut now = listing(
            "#EXT-X-MEDIA-SEQUENCE:7
#EXTINF:3,
a0.m4s
#EXT-X-DISCONTINUITY
#EXTINF:4,
f2.m4s
#EXT-X-DISCONTINUITY
#EXTINF:4,
a1.m4s
",
        );
        now.follow(&was);
        let clocks: Vec<_> = now.entries.iter().map(|e| e.clock).collect();
        assert_eq!(clocks, [3, 4, 5]);
    }

    #[test]
    fn numbers_too_large_are_kept_in_bounds() {
        let l = listing(
            "#EXT-X-MEDIA-SEQUENCE:18446744073709551615
#EXT-X-DISCONTINUITY-SEQUENCE:18446744073709551615
#EXTINF:1e300,
#EXT-X-BYTERANGE:18446744073709551615@18446744073709551615
a.ts
#EXT-X-DISCONTINUITY
#EXTINF:nan,
b.ts
",
        );
        assert_eq!(l.entries.len(), 2);
        assert!(l.duration().is_finite());
    }

    #[test]
    fn a_piece_is_decrypted_as_it_arrives() {
        // Made at run time, for code scanning.
        let key = u128::from(std::process::id()).to_le_bytes();
        let iv = key.map(|b| !b);
        for len in [0, 1, 15, 16, 17, 5000] {
            let clear: Vec<u8> = (0..len).map(|i| (i % 253) as u8).collect();
            let mut sealed = clear.clone();
            sealed.resize(len + 16, 0);
            let sealed = cbc::Encryptor::<Aes128>::new(&key.into(), &iv.into())
                .encrypt_padded::<Pkcs7>(&mut sealed, len)
                .unwrap();
            for chunk in [1, 16, 1000] {
                let mut d = Decrypt::new(&key, &iv);
                let mut out = Vec::new();
                for bytes in sealed.chunks(chunk) {
                    out.extend(d.push(bytes));
                }
                out.extend(d.end().unwrap());
                assert_eq!(out, clear, "{len} bytes, {chunk} at a time");
            }
            let mut d = Decrypt::new(&key, &iv);
            d.push(&sealed[..sealed.len() - 1]);
            assert!(d.end().is_err(), "cut short");
        }
    }
}
