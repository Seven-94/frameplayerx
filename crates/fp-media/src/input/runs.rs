//! A stream in pieces (HLS), played run after run.
//!
//! FFmpeg reads one run at a time: pieces whose timestamps go on from each
//! other. Another is opened where they break off, as around an advert, and
//! for every skip, as FFmpeg's own skipping loses its place in MP4 pieces.
//! All packets are moved onto the clock of the first run.

use super::{Input, stream_failed};
use crate::decode::Packet;
use crate::info::dict_get;
use crate::{Error, Result};
use fp_core::ByteSource;
use fp_core::source::{Pieces, Run};
use fp_ffmpeg_sys as ff;
use std::collections::HashMap;
use std::ffi::{CString, c_int, c_void};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Packets read at most to find where a skip's picture starts: more than a
/// piece has.
const AHEAD: usize = 8192;

/// Marks a packet whose sound is encoded in another way than what came before,
/// in its `opaque`.
const ANEW: *mut c_void = std::ptr::dangling_mut();

/// Whether the sound in `pkt` begins a part of a stream that needs its decoder
/// renewed ([`crate::decode::Decoder::renew`]).
pub(crate) fn begins_anew(pkt: &Packet) -> bool {
    // SAFETY: a valid packet.
    unsafe { (*pkt.as_ptr()).opaque == ANEW }
}

pub(super) struct Runs {
    /// The run being read.
    playlist: Arc<dyn ByteSource>,
    /// What reads it, unless it is the first one, which the input itself does.
    other: Option<Other>,
    /// What to add to each clock's timestamps, in seconds.
    shifts: HashMap<u64, f64>,
    /// Where the picture read last ends, in seconds of the first clock.
    end: Option<f64>,
    /// The streams to read; all when not told.
    kept: Option<Vec<usize>>,
    /// Some run needs its decoders set up in another way than the first.
    varied: bool,
}

struct Other {
    input: Input,
    /// Each of its streams' ours.
    map: Vec<Option<usize>>,
    /// Seconds to add to its timestamps.
    shift: f64,
    /// Its streams whose decoder has had a packet of it.
    begun: Vec<usize>,
    /// Its sound may be encoded in another way than what was decoded last.
    anew: bool,
}

impl Runs {
    fn pieces(&self) -> Option<&dyn Pieces> {
        self.playlist.pieces()
    }

    /// Whether the stream can skip, which a live one can't.
    pub(super) fn seekable(&self) -> bool {
        self.pieces().is_some_and(|p| p.duration().is_some())
    }
}

/// When a packet shows, or is decoded if it doesn't say, in `input`'s seconds.
fn seconds(input: &Input, pkt: &Packet) -> Option<f64> {
    let &st = input.streams().get(pkt.stream_index())?;
    // SAFETY: a packet just read, of a stream of the open input.
    let (p, tb) = unsafe { (&*pkt.as_ptr(), crate::q2d((*st).time_base)) };
    let ts = if p.pts == ff::AV_NOPTS_VALUE {
        p.dts
    } else {
        p.pts
    };
    (ts != ff::AV_NOPTS_VALUE).then_some(ts as f64 * tb)
}

impl Input {
    /// Plays the stream whose first run `playlist` is, which this input has
    /// open.
    pub(super) fn start_runs(&mut self, playlist: Arc<dyn ByteSource>) {
        let Some(pieces) = playlist.pieces() else {
            return;
        };
        for i in 0..self.streams().len() {
            let (track, kind, _) = self.place(i);
            if kind == ff::AVMEDIA_TYPE_AUDIO
                && let Some(name) = pieces.track_name(track)
                && let Ok(name) = CString::new(name)
            {
                // SAFETY: a valid dictionary slot and NUL-terminated strings.
                unsafe {
                    let meta = &mut (*self.streams()[i]).metadata;
                    ff::av_dict_set(meta, c"title".as_ptr(), name.as_ptr(), 0);
                }
            }
        }
        let duration = pieces
            .duration()
            .map_or(ff::AV_NOPTS_VALUE, |d| (d * ff::AV_TIME_BASE as f64) as i64);
        // SAFETY: fmt is open; FFmpeg knows the first run's length only.
        unsafe { (*self.fmt).duration = duration };
        self.runs = Some(Box::new(Runs {
            shifts: HashMap::from([(pieces.clock(), 0.0)]),
            playlist: playlist.clone(),
            other: None,
            end: None,
            kept: None,
            varied: false,
        }));
    }

    /// What tells stream `index` apart in every run: the track it is from (0
    /// for the picture's), its kind, and how many of that kind come before.
    fn place(&self, index: usize) -> (usize, ff::AVMediaType, usize) {
        let of = |st: *mut ff::AVStream| {
            // SAFETY: streams and their parameters are valid while open.
            let (kind, meta) = unsafe { ((*(*st).codecpar).codec_type, (*st).metadata) };
            // FFmpeg's place for the name a playlist gives a track.
            let track = dict_get(meta, "comment").and_then(|n| n.parse().ok());
            (track.unwrap_or(0), kind)
        };
        let own = of(self.streams()[index]);
        let before = &self.streams()[..index];
        let nth = before.iter().filter(|&&st| of(st) == own).count();
        (own.0, own.1, nth)
    }

    /// The stream that says where a run is: the picture's.
    fn leading(&self) -> Option<usize> {
        self.video
            .or_else(|| self.best_stream(ff::AVMEDIA_TYPE_VIDEO))
            .or_else(|| self.best_stream(ff::AVMEDIA_TYPE_AUDIO))
    }

    /// The tracks a run needs for the streams that are read.
    fn tracks(&self) -> Vec<usize> {
        let kept = self.runs.as_ref().and_then(|r| r.kept.clone());
        let mut tracks: Vec<usize> = kept
            .unwrap_or_else(|| (0..self.streams().len()).collect())
            .into_iter()
            .filter(|i| *i < self.streams().len())
            .map(|i| self.place(i).0)
            .collect();
        tracks.sort_unstable();
        tracks.dedup();
        tracks
    }

    /// Reads only the streams `kept`, in this run and the ones after it.
    pub(super) fn keep_in_runs(&mut self, kept: &[usize]) {
        if let Some(runs) = &mut self.runs {
            runs.kept = Some(kept.to_vec());
            if let Some(other) = &mut runs.other {
                other.read_only(kept);
            }
        }
    }

    /// The stream of ours that stream `index` of `other` goes on with, if
    /// its decoder can take it. In a transport stream, more may turn up as it
    /// is read.
    fn matched(&self, other: &mut Other, index: usize) -> Option<usize> {
        // SAFETY: streams and their parameters are valid while open.
        let codec = |st: *mut ff::AVStream| unsafe { (*(*st).codecpar).codec_id };
        for i in other.map.len()..other.input.streams().len() {
            let place = other.input.place(i);
            let ours = (0..self.streams().len())
                .find(|&o| self.place(o) == place)
                .filter(|&o| codec(self.streams()[o]) == codec(other.input.streams()[i]));
            other.map.push(ours);
        }
        other.map.get(index).copied().flatten()
    }

    /// Reads `run` from now on. Its picture starts at about `expected`, in
    /// seconds of the first clock.
    fn open_run(&mut self, run: Run, expected: f64) -> Result<()> {
        let leading = self.leading();
        let input = Input::open_format(run.playlist.clone(), "", self._interrupt.clone())?;
        let mut other = Other {
            input,
            map: Vec::new(),
            shift: 0.0,
            begun: Vec::new(),
            anew: false,
        };
        self.matched(&mut other, 0);
        if let Some(kept) = self.runs.as_ref().and_then(|r| r.kept.as_deref()) {
            other.read_only(kept);
        }
        let mut first = None;
        while first.is_none() && other.input.peeked.len() < AHEAD {
            let mut pkt = Packet::new();
            if !other.input.demux(pkt.as_ptr())? {
                break;
            }
            let ours = self.matched(&mut other, pkt.stream_index());
            if ours.is_some() && ours == leading {
                first = seconds(&other.input, &pkt);
            }
            other.input.peeked.push_back(pkt.take());
        }
        let first = first.ok_or_else(|| Error::Unsupported("a part without a picture".into()))?;
        let Some(runs) = &mut self.runs else {
            return Ok(());
        };
        // Lengths in a playlist are rounded, so a clock seen before says more
        // than they do, unless it has started over.
        let slack = 10.0 + run.start * 0.02;
        other.shift = match runs.shifts.get(&run.clock) {
            Some(&shift) if (first + shift - expected).abs() <= slack => shift,
            _ => expected - first,
        };
        runs.shifts.insert(run.clock, other.shift);
        other.anew = runs.shifts.len() > 1;
        runs.playlist = run.playlist;
        runs.other = Some(other);
        self.peeked.clear();
        Ok(())
    }

    /// Goes on with the run after this one; false when it is the last. One
    /// that can't be read is left out.
    fn next_run(&mut self) -> Result<bool> {
        let tracks = self.tracks();
        let Some(runs) = &self.runs else {
            return Ok(false);
        };
        let end = runs.end;
        let mut playlist = runs.playlist.clone();
        loop {
            let Some(run) = playlist.pieces().and_then(|p| p.after(&tracks)) else {
                return Ok(false);
            };
            playlist = run.playlist.clone();
            let expected = end.unwrap_or(self.origin + run.start);
            match self.open_run(run, expected) {
                Ok(()) => return Ok(true),
                Err(e) if self._interrupt.load(Ordering::Relaxed) => return Err(e),
                Err(e) => {
                    stream_failed(&*playlist)?;
                    log::warn!("leaving out a part of the stream: {e}");
                }
            }
        }
    }

    /// Goes to the last keyframe no later than `seconds`, or to the first
    /// one `after` it.
    pub(super) fn seek_runs(&mut self, seconds: f64, after: bool) -> Result<()> {
        let tracks = self.tracks();
        let run = self
            .runs
            .as_ref()
            .and_then(|r| r.pieces()?.at(seconds, &tracks))
            .ok_or_else(|| Error::Unsupported("skipping in a live stream".into()))?;
        let expected = self.origin + run.start;
        self.open_run(run, expected)?;
        if let Some(runs) = &mut self.runs {
            runs.end = None;
        }
        let target = self.origin + seconds.max(0.0);
        if !self.start_at_key(target, after) && after {
            self.next_run()?;
        }
        Ok(())
    }

    /// Drops what comes before the keyframe a skip to `target` wants. False
    /// when the run has none.
    fn start_at_key(&mut self, target: f64, after: bool) -> bool {
        let leading = self.leading();
        let Some(mut other) = self.runs.as_mut().and_then(|r| r.other.take()) else {
            return false;
        };
        let mut start = None;
        let mut i = 0;
        while i < AHEAD {
            if i == other.input.peeked.len() {
                let mut pkt = Packet::new();
                if !matches!(other.input.demux(pkt.as_ptr()), Ok(true)) {
                    break;
                }
                other.input.peeked.push_back(pkt.take());
            }
            let index = other.input.peeked[i].stream_index();
            let leads = self.matched(&mut other, index) == leading;
            let pkt = &other.input.peeked[i];
            if let Some(at) = seconds(&other.input, pkt).filter(|_| leads) {
                let at = at + other.shift;
                // SAFETY: a packet read before.
                let key = unsafe { (*pkt.as_ptr()).flags } & ff::AV_PKT_FLAG_KEY as c_int != 0;
                if key && (at > target) == after {
                    start = Some((i, at));
                }
                if at > target && (key || !after) {
                    break;
                }
            }
            i += 1;
        }
        if let Some((key, at)) = start {
            let packets = std::mem::take(&mut other.input.peeked);
            for (i, pkt) in packets.into_iter().enumerate() {
                let late = || {
                    other.map.get(pkt.stream_index()).copied().flatten() != leading
                        && seconds(&other.input, &pkt).is_some_and(|t| t + other.shift >= at)
                };
                if i >= key || late() {
                    other.input.peeked.push_back(pkt);
                }
            }
        } else if after {
            other.input.peeked.clear();
        }
        if let Some(runs) = &mut self.runs {
            runs.other = Some(other);
        }
        start.is_some()
    }

    /// The next packet of the stream, whichever run it is in.
    pub(super) fn read_runs(&mut self, pkt: *mut ff::AVPacket) -> Result<bool> {
        let leading = self.leading();
        loop {
            let other = self.runs.as_mut().and_then(|r| r.other.take());
            let more = match other {
                None => self.read_file(pkt)?,
                Some(mut other) => {
                    let more = other.input.read_file(pkt);
                    let ours = matches!(more, Ok(true)) && self.adopt(&mut other, pkt);
                    if let Some(runs) = &mut self.runs {
                        runs.other = Some(other);
                    }
                    let more = more?;
                    if more && !ours {
                        // SAFETY: a packet just read, ours to change.
                        unsafe { ff::av_packet_unref(pkt) };
                        continue;
                    }
                    more
                }
            };
            if !more {
                if self.next_run()? {
                    continue;
                }
                return Ok(false);
            }
            // SAFETY: a packet just read, of a stream of this input.
            let (index, ts, duration) = unsafe {
                let p = &*pkt;
                (p.stream_index as usize, p.pts, p.duration.max(0))
            };
            if Some(index) == leading && ts != ff::AV_NOPTS_VALUE {
                // SAFETY: as above.
                let tb = unsafe { crate::q2d((*self.streams()[index]).time_base) };
                let end = (ts + duration) as f64 * tb;
                if let Some(runs) = &mut self.runs {
                    runs.end = Some(runs.end.map_or(end, |e| e.max(end)));
                }
            }
            return Ok(true);
        }
    }

    /// Makes a packet of `other` one of the stream of ours it goes on with.
    /// False when there is none.
    fn adopt(&mut self, other: &mut Other, pkt: *mut ff::AVPacket) -> bool {
        // SAFETY: a packet just read, ours to change.
        let p = unsafe { &mut *pkt };
        let index = p.stream_index as usize;
        let Some(ours) = self.matched(other, index) else {
            return false;
        };
        let (from, to) = (other.input.streams()[index], self.streams()[ours]);
        // SAFETY: streams are valid while their inputs are open.
        let (from_tb, to_tb) = unsafe { ((*from).time_base, (*to).time_base) };
        let by = (other.shift / crate::q2d(to_tb)).round() as i64;
        // SAFETY: plain arithmetic.
        let rescaled = |t: i64| unsafe { ff::av_rescale_q(t, from_tb, to_tb) };
        for ts in [&mut p.pts, &mut p.dts] {
            if *ts != ff::AV_NOPTS_VALUE {
                *ts = rescaled(*ts) + by;
            }
        }
        p.duration = rescaled(p.duration);
        p.stream_index = ours as c_int;
        if !other.begun.contains(&index) {
            other.begun.push(index);
            if other.anew {
                p.opaque = ANEW;
            }
            // SAFETY: as above; the parameters are valid with their streams.
            let (new, first) = unsafe {
                (
                    crate::mvc::extradata(&*(*from).codecpar),
                    crate::mvc::extradata(&*(*to).codecpar),
                )
            };
            if let Some(runs) = &mut self.runs
                && !new.is_empty()
            {
                runs.varied |= new != first;
                if runs.varied {
                    // SAFETY: FFmpeg gives room for as many bytes as asked, or
                    // null.
                    unsafe {
                        let kind = ff::AV_PKT_DATA_NEW_EXTRADATA;
                        let room = ff::av_packet_new_side_data(pkt, kind, new.len());
                        if !room.is_null() {
                            std::ptr::copy_nonoverlapping(new.as_ptr(), room, new.len());
                        }
                    }
                }
            }
        }
        true
    }
}

impl Other {
    /// Reads only the streams that go on with those of ours in `kept`.
    fn read_only(&mut self, kept: &[usize]) {
        let own: Vec<usize> = (0..self.map.len())
            .filter(|&i| self.map[i].is_some_and(|ours| kept.contains(&ours)))
            .collect();
        self.input.read_only(&own);
    }
}
