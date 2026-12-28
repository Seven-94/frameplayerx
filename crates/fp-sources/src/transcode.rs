//! Transcoding: a server encoding a video live as it streams it. Nothing
//! is there until the player asks: Jellyfin and Emby encode to the size
//! asked; DeoVR feeds and HereSphere APIs name the addresses their server
//! encodes from when one is requested.
//!
//! What comes back is one stream with no size and no byte ranges. It starts
//! at the time asked, and a seek asks the server to start encoding again
//! from another time, when it takes one ([`TranscodeTarget::seekable`]).

use fp_core::source::ByteSource;
use fp_core::sync::lock;
use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::{Arc, Mutex};

/// What a server can transcode a video to when asked: a picture height at
/// a data rate, and for a feed the address it encodes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscodeTarget {
    /// What [`crate::Source::open_transcode`] takes back.
    pub id: String,
    /// "1440p".
    pub label: String,
    /// Picture height in pixels, when known.
    pub height: Option<u32>,
    /// The picture's bits a second, when known.
    pub bitrate: Option<u64>,
    /// Of the targets this tall, the one that Automatic asks for.
    pub automatic: bool,
    /// The server starts encoding at a time asked, so it seeks.
    pub seekable: bool,
}

/// Picture heights offered below a video's own.
const HEIGHTS: [u32; 6] = [2880, 2160, 1440, 1080, 720, 480];

/// The sizes and data rates a media server transcodes to. Rates are in
/// kbit/s.
pub(crate) struct Server {
    /// The list in the server's own app: heights, each with its rates,
    /// highest first. Sizes under 480p are left out, as are rates at which
    /// the server makes the picture smaller than its row says.
    list: &'static [(u32, &'static [u64])],
    /// The least rate at which the server keeps a picture wider than so many
    /// pixels, widest first (measured: Jellyfin 12.4, Emby 4.11, Plex 1.43).
    keeps: &'static [(u32, u64)],
    /// It keeps the picture's size too at a rate no lower than the file's.
    keeps_at_file_rate: bool,
    /// The most it sends.
    most: Option<u64>,
}

/// The list Jellyfin's app had up to 10.9; its newer one has rates only.
pub(crate) const JELLYFIN: Server = Server {
    list: &[
        (2160, &[120_000, 80_000]),
        (1080, &[60_000, 40_000, 20_000, 15_000, 10_000]),
        (720, &[8_000, 6_000, 4_000]),
        (480, &[3_000, 1_500]),
    ],
    keeps: &[
        (3840, 50_100),
        (2560, 28_100),
        (1920, 13_600),
        (1280, 6_100),
        (960, 3_100),
    ],
    keeps_at_file_rate: true,
    most: None,
};

pub(crate) const EMBY: Server = Server {
    list: &[
        (
            2160,
            &[
                200_000, 160_000, 140_000, 120_000, 100_000, 80_000, 60_000, 40_000,
            ],
        ),
        (
            1080,
            &[
                60_000, 50_000, 40_000, 30_000, 25_000, 20_000, 15_000, 12_000, 10_000, 8_000,
                6_000, 5_000, 4_000,
            ],
        ),
        (720, &[4_000, 3_000]),
        (480, &[1_000]),
    ],
    keeps: &[(1920, 35_500), (1280, 4_000), (854, 3_000)],
    keeps_at_file_rate: false,
    most: None,
};

pub(crate) const PLEX: Server = Server {
    list: &[
        (1080, &[20_000, 12_000, 10_000, 8_000]),
        (720, &[4_000, 3_000]),
        (480, &[1_500]),
    ],
    keeps: &[(1920, 20_000), (1280, 6_000), (854, 3_000)],
    keeps_at_file_rate: false,
    most: Some(20_000),
};

/// One size and data rate a media server is offered to transcode to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub width: u32,
    pub height: u32,
    /// Bits a second.
    pub bitrate: u64,
    /// See [`TranscodeTarget::automatic`].
    pub automatic: bool,
}

impl Choice {
    /// How wide a server's own app has the picture at this height, where the
    /// video is as wide as that.
    pub(crate) fn usual_width(&self) -> u32 {
        self.width.min(self.height * 16 / 9)
    }
}

impl Server {
    /// What a `width` x `height` video can be transcoded to, tallest first:
    /// at each height the rates in the server's own list, but none the file
    /// (`file`, bits a second) or the tallest picture doesn't reach; where
    /// that leaves none, the one that suits the picture.
    pub(crate) fn choices(
        &self,
        width: u32,
        height: u32,
        fps: f64,
        file: Option<u64>,
    ) -> Vec<Choice> {
        let file = file.filter(|b| *b > 0);
        let mut highest = None;
        let mut all = Vec::new();
        for h in heights_below(height) {
            let w = (f64::from(width) * f64::from(h) / f64::from(height.max(1)) / 2.0).round();
            let mut choice = Choice {
                width: (w as u32 * 2).max(2),
                height: h,
                bitrate: 0,
                automatic: false,
            };
            let clean = bitrate(choice.width, h, fps, file.map(|b| (b, height)))
                .max(self.keeps(choice.usual_width(), file))
                .min(self.most.map_or(u64::MAX, |kbit| kbit * 1000));
            let mut rates: Vec<u64> = self
                .rates(h)
                .iter()
                .map(|kbit| kbit * 1000)
                .filter(|r| file.is_none_or(|f| *r < f) && highest.is_none_or(|t| *r <= t))
                .collect();
            if rates.is_empty() {
                rates.push(clean);
            }
            highest = highest.or(rates.first().copied());
            let automatic = rates.iter().rposition(|r| *r >= clean).unwrap_or(0);
            all.extend(rates.into_iter().enumerate().map(|(i, bitrate)| {
                choice.bitrate = bitrate;
                choice.automatic = i == automatic;
                choice
            }));
        }
        all
    }

    /// The rates in the server's own list for a picture `height` tall, or for
    /// the next usual height up from it.
    fn rates(&self, height: u32) -> &'static [u64] {
        let usual = HEIGHTS.into_iter().rev().find(|h| *h >= height);
        self.list
            .iter()
            .find(|(h, _)| Some(*h) == usual)
            .map_or(&[], |(_, rates)| rates)
    }

    /// The least bits a second at which a picture `width` wide keeps its size.
    fn keeps(&self, width: u32, file: Option<u64>) -> u64 {
        let least = self
            .keeps
            .iter()
            .find(|(over, _)| width > *over)
            .map_or(0, |(_, kbit)| kbit * 1000);
        match file {
            Some(b) if self.keeps_at_file_rate => least.min(b),
            _ => least,
        }
    }
}

/// The codec a track of so many channels is asked for in. No server encodes
/// more than 5.1 to AAC (measured: Jellyfin 12.4, Emby 4.11, Plex 1.43); the
/// first and the last encode 7.1 to Opus.
pub(crate) fn audio_codec(channels: u32) -> &'static str {
    if channels >= 8 { "opus" } else { "aac" }
}

/// The heights a picture `height` pixels tall can be transcoded to: its
/// own, then [`HEIGHTS`] below it.
pub(crate) fn heights_below(height: u32) -> Vec<u32> {
    std::iter::once(height)
        .chain(HEIGHTS.into_iter().filter(|h| *h < height))
        .collect()
}

/// Bits a second asked for a `width` x `height` picture at `fps`: about
/// what an H.264 encode of that size needs to look clean, and no more than
/// `file` (the file's own bitrate and height, when known) shrunk with the
/// picture's area, so each step down also needs a slower network.
pub(crate) fn bitrate(width: u32, height: u32, fps: f64, file: Option<(u64, u32)>) -> u64 {
    let fps = if fps > 0.0 { fps.min(60.0) } else { 30.0 };
    let clean = width as f64 * height as f64 * fps * 0.12;
    let scaled = file
        .filter(|(b, h)| *b > 0 && *h > 0)
        .map_or(f64::MAX, |(b, h)| {
            b as f64 * (height as f64 / h as f64).powi(2)
        });
    (clean.min(scaled) as u64).clamp(2_000_000, 120_000_000)
}

/// The targets not above a source's maximum height (those of unknown
/// height too); when every one is taller, those of the smallest.
pub(crate) fn within(max_height: Option<u32>, all: Vec<TranscodeTarget>) -> Vec<TranscodeTarget> {
    let Some(max) = max_height else {
        return all;
    };
    let max = if all.iter().any(|t| t.height.is_none_or(|h| h <= max)) {
        max
    } else {
        all.iter().filter_map(|t| t.height).min().unwrap_or(max)
    };
    all.into_iter()
        .filter(|t| t.height.is_none_or(|h| h <= max))
        .collect()
}

/// "1440p".
pub(crate) fn height_label(height: Option<u32>) -> String {
    height.map_or_else(|| "Transcode".to_string(), |h| format!("{h}p"))
}

/// How far back a transcode can be read again: FFmpeg looks back a little
/// while it works out the streams.
const KEPT: usize = 16 << 20;

/// How far ahead a read may skip, reading through what lies between.
const SKIP: u64 = 256 << 20;

/// A server's transcoding stream as the player reads it: front to back as
/// the server encodes it, a read returning what has come (a slow server, or a
/// picture that compresses to little, sends a block's worth only after
/// many seconds), the last [`KEPT`] bytes kept to read again. It has no
/// size, even when the server sends an estimate: FFmpeg would read the
/// end of the stream for its length, and a transcode can't jump there.
/// `stop` runs once when it is dropped, on a thread of its own: it tells
/// the server to stop encoding, which Emby otherwise carries on with to the
/// end of the video.
pub(crate) struct Streamed {
    what: String,
    /// A stream from the web rather than a server's transcode: it may come
    /// faster than it plays.
    web: bool,
    read: Mutex<Reading>,
    stop: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

struct Reading {
    body: Box<dyn Read + Send>,
    /// Bytes read from the body so far.
    pos: u64,
    /// The last of them, from `pos - kept.len()` on.
    kept: VecDeque<u8>,
}

impl Streamed {
    pub(crate) fn wrap(
        body: Box<dyn Read + Send>,
        what: String,
        stop: Option<Box<dyn FnOnce() + Send>>,
    ) -> Arc<dyn ByteSource> {
        Streamed::source(body, format!("transcode {what}"), stop, false)
    }

    /// What a web address sends without saying how long it is.
    pub(crate) fn web(body: Box<dyn Read + Send>, what: String) -> Arc<dyn ByteSource> {
        Streamed::source(body, what, None, true)
    }

    fn source(
        body: Box<dyn Read + Send>,
        what: String,
        stop: Option<Box<dyn FnOnce() + Send>>,
        web: bool,
    ) -> Arc<dyn ByteSource> {
        Arc::new(Streamed {
            what,
            web,
            read: Mutex::new(Reading {
                body,
                pos: 0,
                kept: VecDeque::new(),
            }),
            stop: Mutex::new(stop),
        })
    }
}

impl Reading {
    /// Reads what the body has next (at most `buf.len()`), keeping it.
    fn next(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = loop {
            match self.body.read(buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                r => break r?,
            }
        };
        self.pos += n as u64;
        self.kept.extend(&buf[..n]);
        let over = self.kept.len().saturating_sub(KEPT);
        self.kept.drain(..over);
        Ok(n)
    }
}

impl ByteSource for Streamed {
    fn size(&self) -> Option<u64> {
        None
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut r = lock(&self.read);
        let from = r.pos - r.kept.len() as u64;
        if offset < from {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{}: can't go back to byte {offset}", self.what),
            ));
        }
        if offset < r.pos {
            let at = (offset - from) as usize;
            let n = buf.len().min(r.kept.len() - at);
            for (b, k) in buf[..n].iter_mut().zip(r.kept.range(at..)) {
                *b = *k;
            }
            return Ok(n);
        }
        if offset - r.pos > SKIP {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{}: can't skip to byte {offset}", self.what),
            ));
        }
        // Forward: what lies between is read through (and kept).
        let mut skip = vec![0; 256 << 10];
        while r.pos < offset {
            let want = skip.len().min((offset - r.pos) as usize);
            if r.next(&mut skip[..want])? == 0 {
                return Ok(0);
            }
        }
        r.next(buf)
    }

    fn describe(&self) -> String {
        self.what.clone()
    }

    fn streamed(&self) -> bool {
        true
    }

    fn remote(&self) -> bool {
        self.web
    }
}

impl Drop for Streamed {
    fn drop(&mut self) {
        if let Some(stop) = lock(&self.stop).take()
            && let Err(e) = std::thread::Builder::new()
                .name("transcode-stop".into())
                .spawn(stop)
        {
            log::warn!("stopping a transcode: {e}");
        }
    }
}

/// `url` with the query parameter `key` set to `value` (replaced when it is
/// there, else added).
pub(crate) fn with_query(url: &str, key: &str, value: &str) -> String {
    let (base, fragment) = match url.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (url, None),
    };
    let (path, query) = base.split_once('?').unwrap_or((base, ""));
    let mut parts: Vec<&str> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .filter(|p| {
            let name = p.split_once('=').map_or(*p, |(n, _)| n);
            !name.eq_ignore_ascii_case(key)
        })
        .collect();
    let set = format!("{key}={value}");
    parts.push(&set);
    let mut out = format!("{path}?{}", parts.join("&"));
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn query_parameters_are_set_once() {
        assert_eq!(with_query("http://s/v", "start", "5"), "http://s/v?start=5");
        assert_eq!(
            with_query("http://s/v?a=1&Start=2#x", "start", "5"),
            "http://s/v?a=1&start=5#x"
        );
    }

    #[test]
    fn heights_go_down_from_the_videos_own() {
        assert_eq!(
            heights_below(3840),
            [3840, 2880, 2160, 1440, 1080, 720, 480]
        );
        assert_eq!(heights_below(1080), [1080, 720, 480]);
        assert_eq!(heights_below(480), [480]);
    }

    /// `server`'s choices as "1080p 20", Automatic's of each height marked.
    fn listed(server: &Server, size: (u32, u32), fps: f64, file_mbit: u64) -> Vec<String> {
        server
            .choices(size.0, size.1, fps, Some(file_mbit * 1_000_000))
            .iter()
            .map(|c| {
                let mark = if c.automatic { "*" } else { "" };
                format!("{}p {}{mark}", c.height, c.bitrate as f64 / 1e6)
            })
            .collect()
    }

    #[test]
    fn a_film_has_the_list_of_the_servers_own_app() {
        assert_eq!(
            listed(&JELLYFIN, (3840, 2160), 24.0, 100),
            [
                "2160p 80*",
                "1440p 13.6*",
                "1080p 60",
                "1080p 40",
                "1080p 20",
                "1080p 15",
                "1080p 10*",
                "720p 8",
                "720p 6",
                "720p 4*",
                "480p 3*",
                "480p 1.5",
            ]
        );
        assert_eq!(
            listed(&PLEX, (3840, 2160), 24.0, 60),
            [
                "2160p 20*",
                "1440p 20*",
                "1080p 20",
                "1080p 12",
                "1080p 10",
                "1080p 8*",
                "720p 4",
                "720p 3*",
                "480p 1.5*",
            ]
        );
        // Rates the file itself doesn't have are of no use.
        assert_eq!(
            listed(&EMBY, (1920, 800), 24.0, 9),
            [
                "800p 8", "800p 6", "800p 5*", "800p 4", "720p 4*", "720p 3", "480p 1*",
            ]
        );
    }

    #[test]
    fn a_large_vr_picture_gets_what_the_server_needs_to_keep_its_size() {
        let tall = |server: &Server, size, mbit| {
            let mut all = listed(server, size, 30.0, mbit);
            all.retain(|c| !["1080p", "720p", "480p"].contains(&c.split(' ').next().unwrap()));
            all
        };
        let vr = (5760, 2880);
        assert_eq!(
            tall(&JELLYFIN, vr, 90),
            ["2880p 59.71968*", "2160p 33.59232*", "1440p 14.92992*"]
        );
        assert_eq!(
            tall(&EMBY, vr, 90),
            ["2880p 59.71968*", "2160p 40*", "1440p 35.5*"]
        );
        // The file's own rate is enough for Jellyfin, but not for Emby.
        assert_eq!(
            tall(&JELLYFIN, vr, 20),
            ["2880p 20*", "2160p 20*", "1440p 13.6*"]
        );
        assert_eq!(
            tall(&EMBY, vr, 20),
            ["2880p 35.5*", "2160p 35.5*", "1440p 35.5*"]
        );
        assert_eq!(tall(&PLEX, vr, 90), ["2880p 20*", "2160p 20*", "1440p 20*"]);
    }

    #[test]
    fn the_maximum_height_caps_transcodes() {
        let t = |h: Option<u32>| TranscodeTarget {
            id: format!("{h:?}"),
            label: height_label(h),
            height: h,
            bitrate: None,
            automatic: true,
            seekable: true,
        };
        let all = vec![t(Some(2160)), t(Some(1080)), t(None), t(Some(720))];
        let ids = |v: Vec<TranscodeTarget>| v.into_iter().map(|t| t.label).collect::<Vec<_>>();
        assert_eq!(
            ids(within(None, all.clone())),
            ["2160p", "1080p", "Transcode", "720p"]
        );
        assert_eq!(
            ids(within(Some(1440), all.clone())),
            ["1080p", "Transcode", "720p"]
        );
        let twice = vec![t(Some(2160)), t(Some(1080)), t(Some(1080))];
        assert_eq!(ids(within(Some(480), twice)), ["1080p", "1080p"]);
    }

    #[test]
    fn bitrates_follow_the_picture() {
        assert_eq!(bitrate(1920, 1080, 30.0, None), 7_464_960);
        assert_eq!(bitrate(4320, 2160, 30.0, None), 33_592_320);
        assert_eq!(bitrate(7680, 3840, 60.0, None), 120_000_000);
        assert_eq!(bitrate(320, 240, 0.0, None), 2_000_000);
        // A 60 Mbit/s 8K file: a quarter of the picture, a quarter of that.
        assert_eq!(
            bitrate(3840, 1920, 30.0, Some((60_000_000, 3840))),
            15_000_000
        );
        assert_eq!(
            bitrate(1920, 1080, 30.0, Some((40_000_000, 1080))),
            7_464_960
        );
    }

    /// A server's body that sends `chunk` bytes at a time.
    struct Trickle {
        data: Vec<u8>,
        at: usize,
        chunk: usize,
    }

    impl Read for Trickle {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.chunk).min(self.data.len() - self.at);
            buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    #[test]
    fn a_transcode_reads_what_has_come_and_stops_when_dropped() {
        let data: Vec<u8> = (0..KEPT + 100_000).map(|i| (i % 251) as u8).collect();
        let stopped = Arc::new(AtomicBool::new(false));
        let s = {
            let stopped = stopped.clone();
            let body = Trickle {
                data: data.clone(),
                at: 0,
                chunk: 1000,
            };
            Streamed::wrap(
                Box::new(body),
                "test".into(),
                Some(Box::new(move || stopped.store(true, Ordering::Release))),
            )
        };
        assert_eq!(s.size(), None);
        assert!(s.streamed());
        let mut buf = vec![0; 64 << 10];
        // What has come, not a full buffer.
        assert_eq!(s.read_at(0, &mut buf).unwrap(), 1000);
        // Back again, from what is kept.
        assert_eq!(s.read_at(10, &mut buf[..5]).unwrap(), 5);
        assert_eq!(buf[..5], data[10..15]);
        // Ahead, reading through.
        let at = KEPT as u64 + 50_000;
        assert_eq!(s.read_at(at, &mut buf).unwrap(), 1000);
        assert_eq!(buf[..1000], data[at as usize..at as usize + 1000]);
        // The start is gone now.
        assert!(s.read_at(0, &mut buf).is_err());
        assert!(s.read_at(at + SKIP + 2000, &mut buf).is_err());
        drop(s);
        let t = std::time::Instant::now();
        while !stopped.load(Ordering::Acquire) && t.elapsed().as_secs() < 5 {
            std::thread::yield_now();
        }
        assert!(stopped.load(Ordering::Acquire));
    }
}
