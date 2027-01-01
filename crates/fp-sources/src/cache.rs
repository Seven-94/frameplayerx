//! Block cache with background read-ahead, shared by the HTTP and SMB
//! readers.
//!
//! The demuxer reads 32-256 KiB at a time, mostly sequentially, with
//! occasional seeks (often to the end of an MP4 for its `moov` atom). Each
//! network round trip is expensive, so reads are served from fixed-size
//! blocks (1 MiB by default) kept in a small LRU. When access is sequential
//! the next block is fetched on a background thread so playback never waits
//! on the network for data it was always going to need.
//!
//! One block at a time spends most of a slow-responding server's time on
//! round trips, so a fetcher that can stream a range gets one growing request
//! once the reader has kept going in order. The body is cut into blocks as it
//! arrives, and its socket is left unread while the cache is full, which slows
//! the server through TCP and keeps memory at the size of the cache.

use fp_core::sync::lock;
use fp_core::{ByteSource, NetCounters};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::Instant;

/// Blocks read in order before requests start to grow. Opening a video jumps
/// around, and a probe or thumbnail stops early, so those stay one block at a
/// time.
const GROW_AFTER: u64 = 4;
/// Blocks left behind the reader when a long request fills the cache: a
/// demuxer sometimes steps back a little.
const KEEP_BEHIND: usize = 2;
/// Requests at once for a source with parallel downloads on, or an SMB share.
const PARALLEL_REQUESTS: usize = 4;
/// Most blocks in each of those: short, so a skip leaves little behind.
const PARALLEL_BLOCKS: u64 = 4;
/// Requests to finish before a source that backed off tries one more at once.
const STEP_UP_AFTER: u32 = 16;
/// Blocks the reader moves on with no read aside before the place read aside
/// is let go: where a file's index was read once (an MP4 with its index at the
/// end) rather than a stream read alongside.
const ASIDE_IDLE_BLOCKS: u64 = 8;
/// How long a reader waits on a block before checking that something is
/// still fetching it.
const ORPHAN_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// Fetches byte ranges from the underlying file.
pub(crate) trait RangeFetch: Send + Sync + 'static {
    /// Reads up to `len` bytes at `offset`. Returns fewer bytes only at end
    /// of file, and an empty vector past it.
    fn fetch(&self, offset: u64, len: usize) -> io::Result<Vec<u8>>;
    /// Total size, when known.
    fn size(&self) -> Option<u64>;
    /// Redacted description for logs.
    fn describe(&self) -> String;
    /// True when ranges must be fetched in increasing order (a server
    /// without range support streamed sequentially): read-ahead is then
    /// disabled because it could skip past data the reader still needs.
    fn sequential_only(&self) -> bool {
        false
    }
    /// True when [`Self::open_range`] works. The size must be known, or a
    /// short body can't be told from the end of the file.
    fn long_ranges(&self) -> bool {
        false
    }
    /// True when several requests may run at once, if asked for
    /// ([`CacheOptions::parallel_requests`]): one block each without
    /// [`Self::long_ranges`].
    fn overlaps(&self) -> bool {
        self.long_ranges()
    }
    /// Starts one request for `len` bytes at `offset`, read as they arrive.
    fn open_range(&self, _offset: u64, _len: u64) -> io::Result<RangeBody> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// A request started by [`RangeFetch::open_range`].
pub(crate) struct RangeBody {
    pub reader: Box<dyn Read + Send>,
    /// Bytes the server will send: fewer than asked if it caps its ranges.
    pub len: u64,
}

/// Tuning of the block cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheOptions {
    /// Bytes per block. Default 1 MiB.
    pub block_size: usize,
    /// Blocks kept in memory. Default 8 (8 MiB per open file). At least 3
    /// are always kept so a read-ahead block is not evicted before use.
    pub max_blocks: usize,
    /// Fetch ahead in the background when reads are sequential.
    pub read_ahead: bool,
    /// Most blocks one request may ask for. Default 64.
    pub longest_request: usize,
    /// Requests at once once a video is playing. Default 1, one growing
    /// request. More can be much faster on a server that gives each connection
    /// little, and slower on one that has to seek, so a source's owner chooses.
    pub parallel_requests: usize,
}

impl CacheOptions {
    /// The options for a source with its parallel downloads switch `on`.
    pub fn for_downloads(on: bool) -> CacheOptions {
        CacheOptions {
            parallel_requests: if on { PARALLEL_REQUESTS } else { 1 },
            ..CacheOptions::default()
        }
    }

    /// The options for a source with no long requests that takes several at
    /// once, in the file's order. One block at a time leaves the connection
    /// idle for each request's round trip: over the Frame's Wi-Fi an SMB
    /// share gave 29 MB/s that way, and 40 with four at once.
    pub fn overlapping() -> CacheOptions {
        CacheOptions::for_downloads(true)
    }
}

impl Default for CacheOptions {
    fn default() -> Self {
        CacheOptions {
            block_size: 1 << 20,
            max_blocks: 8,
            read_ahead: true,
            longest_request: 64,
            parallel_requests: 1,
        }
    }
}

/// Counters for one open file, mainly for tests and diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Blocks fetched for a reader that was waiting.
    pub fetches: u64,
    /// Blocks fetched by the read-ahead thread.
    pub read_aheads: u64,
    /// Requests for more than one block.
    pub long_requests: u64,
    /// Block lookups served from memory (including blocks a reader waited
    /// on while the read-ahead thread was fetching them).
    pub hits: u64,
}

enum Slot {
    Ready { data: Arc<Vec<u8>>, used: u64 },
    Loading,
}

struct State {
    blocks: HashMap<u64, Slot>,
    tick: u64,
    last_block: Option<u64>,
    stats: CacheStats,
    /// Whether the block last asked for carried on from the one before.
    in_order: bool,
    /// Blocks moved through in order since the last jump.
    run: u64,
    /// Counts jumps, so a request can tell it has been left behind.
    jumps: u64,
    /// The block held for read-ahead, released when the reader jumps.
    reserved: Option<u64>,
    /// A long request is running, even one a jump has left behind.
    streaming: bool,
    /// The block the current long request delivers next.
    frontier: Option<u64>,
    /// Most blocks a request may ask for: lowered by servers that cap their
    /// ranges or keep failing long ones.
    longest: u64,
    closing: bool,
    /// Blocks held for parallel requests, released when the reader jumps.
    held: HashSet<u64>,
    /// Parallel requests running, even ones a jump has left behind.
    in_flight: usize,
    /// How many may run at once now, lowered when requests fail.
    parallel_now: usize,
    /// Requests finished since that was last changed.
    parallel_ok: u32,
    /// Where a second stream of reads is, apart from the one read ahead for:
    /// the sound of a video that stores it apart from the pictures (see
    /// [`Inner::note_position`]).
    aside: Option<u64>,
    /// Where the reader was before its last jump, and its run there, until
    /// it settles where it jumped to.
    left: Option<(u64, u64)>,
    /// The reader moved on a block where it is read ahead for since the
    /// stream read aside last did.
    moved: bool,
    /// Blocks the reader moved on since the last read aside.
    aside_idle: u64,
    /// Blocks a waiting reader fetched itself because nothing was bringing
    /// them (see [`ORPHAN_WAIT`]): a safety net that should never be needed.
    rescues: u64,
}

struct Inner<F: RangeFetch> {
    fetcher: F,
    block_size: u64,
    max_blocks: usize,
    read_ahead: bool,
    state: Mutex<State>,
    loaded: Condvar,
    /// Wakes a long request waiting for the reader to make room.
    wake: Condvar,
    ahead: Mutex<Option<Sender<Job>>>,
    parallel: usize,
    pool: Mutex<Option<Sender<Job>>>,
    net: Arc<NetCounters>,
}

/// Work for a read-ahead thread.
struct Job {
    start: u64,
    blocks: u64,
    jumps: u64,
    parallel: bool,
}

/// How reading a long request's body ended.
enum LongEnd {
    /// The last block is published and the request's state cleared.
    Finished,
    /// A jump or the source closing ended it.
    Stopped,
    /// It broke off.
    Failed,
    /// It broke off after sitting unread: servers may do that, so it doesn't
    /// count against long requests.
    ClosedWhilePaused,
}

/// Why a long request stops early.
enum Leave {
    LeftBehind,
    Closing,
}

/// A [`ByteSource`] reading through the block cache.
pub(crate) struct CachedSource<F: RangeFetch> {
    inner: Arc<Inner<F>>,
}

impl<F: RangeFetch> CachedSource<F> {
    #[cfg(test)]
    pub(crate) fn new(fetcher: F, opts: &CacheOptions) -> Self {
        Self::counted(fetcher, opts, Arc::default())
    }

    /// With counters the fetcher shares, to count what only it sees.
    pub(crate) fn counted(fetcher: F, opts: &CacheOptions, net: Arc<NetCounters>) -> Self {
        let parallel = opts.parallel_requests.max(1);
        let room_for_parallel = if parallel > 1 {
            parallel * PARALLEL_BLOCKS as usize + KEEP_BEHIND
        } else {
            0
        };
        CachedSource {
            inner: Arc::new(Inner {
                fetcher,
                block_size: opts.block_size.max(4096) as u64,
                max_blocks: opts.max_blocks.max(3).max(room_for_parallel),
                read_ahead: opts.read_ahead,
                state: Mutex::new(State {
                    blocks: HashMap::new(),
                    tick: 0,
                    last_block: None,
                    stats: CacheStats::default(),
                    in_order: false,
                    run: 0,
                    jumps: 0,
                    reserved: None,
                    streaming: false,
                    frontier: None,
                    longest: opts.longest_request.max(1) as u64,
                    closing: false,
                    held: HashSet::new(),
                    in_flight: 0,
                    parallel_now: parallel,
                    parallel_ok: 0,
                    aside: None,
                    left: None,
                    moved: false,
                    aside_idle: 0,
                    rescues: 0,
                }),
                loaded: Condvar::new(),
                wake: Condvar::new(),
                ahead: Mutex::new(None),
                parallel,
                pool: Mutex::new(None),
                net,
            }),
        }
    }

    /// Puts an already fetched block in the cache (the HTTP probe request
    /// returns block 0 with the size).
    pub(crate) fn seed(&self, index: u64, data: Vec<u8>) {
        let mut st = lock(&self.inner.state);
        self.inner.insert_ready(&mut st, index, Arc::new(data));
    }

    pub(crate) fn fetcher(&self) -> &F {
        &self.inner.fetcher
    }

    pub(crate) fn stats(&self) -> CacheStats {
        lock(&self.inner.state).stats
    }

    pub(crate) fn block_size(&self) -> u64 {
        self.inner.block_size
    }
}

impl<F: RangeFetch> Drop for CachedSource<F> {
    /// Tells a long request to stop. Nothing here waits for it: a blocked
    /// read ends by itself, at worst after the read timeout.
    fn drop(&mut self) {
        lock(&self.inner.state).closing = true;
        self.inner.wake.notify_all();
    }
}

/// Blocks to ask for after `run` blocks read in order: one at first, then
/// doubling, never more than has been read already.
fn request_blocks(run: u64, longest: u64) -> u64 {
    if run < GROW_AFTER {
        return 1;
    }
    (1u64 << (run - 2).ilog2()).min(longest)
}

/// Blocks ready and not reached yet, up to the block a long request delivers
/// next. Others further on are left over from before a jump.
fn unread(st: &State, frontier: u64) -> usize {
    let reader = st.last_block.unwrap_or(0);
    st.blocks
        .iter()
        .filter(|(i, s)| **i > reader && **i < frontier && matches!(s, Slot::Ready { .. }))
        .count()
}

impl<F: RangeFetch> Inner<F> {
    /// Blocks a long request may keep ahead of the reader.
    fn room(&self) -> usize {
        self.max_blocks - KEEP_BEHIND
    }

    fn insert_ready(&self, st: &mut State, index: u64, data: Arc<Vec<u8>>) {
        st.tick += 1;
        let used = st.tick;
        st.blocks.insert(index, Slot::Ready { data, used });
        // The blocks of a second stream read aside: its last and the one
        // before, where its reads often start. They are kept on top of the
        // cache, so they never push out what was read ahead.
        let aside = st.aside.filter(|_| self.read_ahead);
        let is_aside = |i: u64| aside.is_some_and(|a| i == a || i + 1 == a);
        let ready = st
            .blocks
            .iter()
            .filter(|(i, s)| matches!(s, Slot::Ready { .. }) && !is_aside(**i))
            .count();
        let limit = self.max_blocks;
        if ready > limit {
            let reader = st.last_block.unwrap_or(0);
            let near = limit as u64;
            let victim = st
                .blocks
                .iter()
                .filter(|(i, _)| **i != index)
                .filter_map(|(i, s)| match s {
                    // The block being read and those about to be go last, however long ago
                    // it landed.
                    Slot::Ready { .. } if is_aside(*i) => None,
                    Slot::Ready { used, .. } => {
                        Some((*i >= reader && *i - reader <= near, *used, *i))
                    }
                    Slot::Loading => None,
                })
                .min()
                .map(|(_, _, i)| i);
            if let Some(v) = victim {
                st.blocks.remove(&v);
            }
        }
    }

    /// Records where the reader went. A jump ends the run and releases what
    /// was held for the old position, before the reader could wait on it.
    ///
    /// A video whose sound is stored apart from its pictures (an MP4 not
    /// interleaved) has the demuxer step between the two for every packet,
    /// and taking each step for a jump would throw away the read-ahead each
    /// time. So a jump the reader comes straight back from marks where it
    /// went as a second stream, and reads there (or a block on) are then
    /// aside: they change nothing. Returns whether this read was aside.
    fn note_position(&self, st: &mut State, index: u64) -> bool {
        let last = st.last_block;
        // A demuxer that steps between two places starts each read where its
        // packet does, often in the block before the one its last read there
        // ended in: still the same place.
        let near = |at: u64| index + 1 == at || index == at || index == at + 1;
        if last.is_some_and(|l| index + 1 == l) {
            return false;
        }
        let in_order = last.is_some_and(|l| {
            index == l
                || index == l + 1
                || st.frontier.is_some_and(|f| index > l && index <= f)
                || (index > l && st.held.contains(&index))
        });
        if !in_order {
            if let Some(a) = st.aside
                && near(a)
            {
                st.aside = Some(index.max(a));
                st.aside_idle = 0;
                if index == a + 1 {
                    if !st.moved {
                        self.swap_streams(st, index);
                        return false;
                    }
                    st.moved = false;
                }
                return true;
            }
            if let Some((before, run)) = st.left
                && near(before)
            {
                // Back from a step aside: carry on where it was.
                st.aside = last;
                st.aside_idle = 0;
                st.left = None;
                st.run = run + index.saturating_sub(before);
                st.in_order = true;
                st.last_block = Some(index.max(before));
                return false;
            }
        }
        if in_order {
            let on = index - last.unwrap_or(index);
            st.moved |= on > 0;
            if st.aside.is_some() {
                st.aside_idle += on;
                if st.aside_idle > ASIDE_IDLE_BLOCKS {
                    st.aside = None;
                }
            }
            st.run += index - last.unwrap_or(index);
            if st.run >= GROW_AFTER {
                st.left = None;
            }
        } else {
            // A skip leaves both places: what was read aside is learnt again
            // where the reader lands.
            st.aside = None;
            st.left = last.map(|l| (l, st.run));
            st.run = 0;
            st.jumps += 1;
            st.frontier = None;
            self.release_reserved(st);
            self.release_held(st);
        }
        st.in_order = in_order;
        st.last_block = Some(index);
        if st.streaming {
            self.wake.notify_all();
        }
        false
    }

    /// The stream read aside moved on a block while the one read ahead for
    /// stayed put: it is the one that needs reading ahead (the pictures,
    /// when the sound was found first). What was fetched ahead of the other
    /// is let go, as on a jump, but the run carries on.
    fn swap_streams(&self, st: &mut State, index: u64) {
        st.aside = st.last_block;
        st.aside_idle = 0;
        st.last_block = Some(index);
        st.left = None;
        st.moved = false;
        st.in_order = true;
        st.run = st.run.max(GROW_AFTER);
        st.jumps += 1;
        st.frontier = None;
        self.release_reserved(st);
        self.release_held(st);
        if st.streaming {
            self.wake.notify_all();
        }
    }

    fn release_reserved(&self, st: &mut State) {
        if let Some(r) = st.reserved.take()
            && matches!(st.blocks.get(&r), Some(Slot::Loading))
        {
            st.blocks.remove(&r);
            self.loaded.notify_all();
        }
    }

    fn release_held(&self, st: &mut State) {
        let held: Vec<u64> = st.held.drain().collect();
        for i in held {
            if matches!(st.blocks.get(&i), Some(Slot::Loading)) {
                st.blocks.remove(&i);
            }
        }
        self.loaded.notify_all();
    }

    /// Returns block `index`, fetching it (or waiting for the read-ahead
    /// thread to finish fetching it) when needed.
    fn block(&self, index: u64) -> io::Result<Arc<Vec<u8>>> {
        let mut st = lock(&self.state);
        loop {
            st.tick += 1;
            let tick = st.tick;
            match st.blocks.get_mut(&index) {
                Some(Slot::Ready { data, used }) => {
                    *used = tick;
                    let data = data.clone();
                    st.stats.hits += 1;
                    return Ok(data);
                }
                Some(Slot::Loading) => {
                    let (next, timeout) = self
                        .loaded
                        .wait_timeout(st, ORPHAN_WAIT)
                        .unwrap_or_else(PoisonError::into_inner);
                    st = next;
                    // Nothing that could still bring the block is running:
                    // fetch it here. Fetching twice costs a block; waiting
                    // on nothing would hang playback.
                    if timeout.timed_out()
                        && st.in_flight == 0
                        && !st.streaming
                        && st.reserved != Some(index)
                        && !st.held.contains(&index)
                        && matches!(st.blocks.get(&index), Some(Slot::Loading))
                    {
                        log::debug!(
                            "{}: block {index} was left loading with no request for it; fetching it",
                            self.fetcher.describe()
                        );
                        st.rescues += 1;
                        break;
                    }
                }
                None => break,
            }
        }
        st.blocks.insert(index, Slot::Loading);
        st.stats.fetches += 1;
        drop(st);
        self.load(index)
    }

    /// Fetches a block already marked `Loading` and publishes the result.
    fn load(&self, index: u64) -> io::Result<Arc<Vec<u8>>> {
        let result = self
            .fetcher
            .fetch(index * self.block_size, self.block_size as usize);
        let mut st = lock(&self.state);
        if st.reserved == Some(index) {
            st.reserved = None;
        }
        let out = match result {
            Ok(data) => {
                self.net
                    .bytes
                    .fetch_add(data.len() as u64, Ordering::Relaxed);
                let data = Arc::new(data);
                self.insert_ready(&mut st, index, data.clone());
                Ok(data)
            }
            Err(e) => {
                self.net.retries.fetch_add(1, Ordering::Relaxed);
                st.blocks.remove(&index);
                Err(e)
            }
        };
        drop(st);
        self.loaded.notify_all();
        out
    }

    /// What to fetch next for a reader on block `index`, reserved so a reader
    /// that gets there first waits for it instead of fetching it too.
    fn next_job(&self, st: &mut State, index: u64) -> Option<Job> {
        if !st.in_order || st.streaming {
            return None;
        }
        let bs = self.block_size;
        let longest = if self.fetcher.long_ranges() {
            st.longest
        } else {
            1
        };
        let want = request_blocks(st.run, longest);
        let mut next = index + 1;
        if want > 1 {
            while matches!(st.blocks.get(&next), Some(Slot::Ready { .. })) {
                next += 1;
            }
            if unread(st, next) >= self.room() {
                return None;
            }
        }
        let size = self.fetcher.size();
        if size.is_some_and(|s| next * bs >= s) || st.blocks.contains_key(&next) {
            return None;
        }
        let blocks = size.map_or(want, |s| want.min((s - next * bs).div_ceil(bs)));
        // A worker only runs the newest job, so a block still held for an
        // earlier one would stay loading with nothing to fetch it.
        self.release_reserved(st);
        st.blocks.insert(next, Slot::Loading);
        st.reserved = Some(next);
        if blocks > 1 {
            st.streaming = true;
            st.frontier = Some(next);
        }
        Some(Job {
            start: next,
            blocks,
            jumps: st.jumps,
            parallel: false,
        })
    }

    /// Whether requests run in parallel for the reader now: after a jump,
    /// only once it has read on as far as when a video opens. A skip in a
    /// file with no index looks for its place with many small reads all over
    /// it, and reading ahead of each made it take twice as long.
    fn runs_parallel(&self, st: &State) -> bool {
        self.parallel_on() && st.run >= GROW_AFTER
    }

    fn parallel_on(&self) -> bool {
        self.parallel > 1 && self.read_ahead && self.fetcher.overlaps() && self.net.playing()
    }

    /// The parallel requests to start for a reader on block `index`, once the
    /// video is playing: each small at first and growing as reads go on, as
    /// many as may run, up to as far ahead as the cache holds. Their blocks are
    /// held so a reader that gets there first waits for them.
    fn parallel_jobs(&self, st: &mut State, index: u64) -> Vec<Job> {
        let mut jobs = Vec::new();
        if !self.runs_parallel(st) {
            return jobs;
        }
        let longest = if self.fetcher.long_ranges() {
            st.longest.min(PARALLEL_BLOCKS)
        } else {
            1
        };
        let want = request_blocks(st.run, longest);
        let size = self.fetcher.size().unwrap_or(0);
        let room = self.room() as u64;
        let free = |st: &State, i: u64| {
            i * self.block_size < size && i - index <= room && !st.blocks.contains_key(&i)
        };
        let mut next = index + 1;
        while st.in_flight < st.parallel_now {
            while st.blocks.contains_key(&next) {
                next += 1;
            }
            // Waiting for room for all of it: filling the cache a block at a
            // time would turn every request into a one-block request.
            if !free(st, next) || next + want - 1 - index > room {
                break;
            }
            let mut blocks = 1;
            while blocks < want && free(st, next + blocks) {
                blocks += 1;
            }
            for i in next..next + blocks {
                st.blocks.insert(i, Slot::Loading);
                st.held.insert(i);
            }
            st.in_flight += 1;
            jobs.push(Job {
                start: next,
                blocks,
                jumps: st.jumps,
                parallel: true,
            });
            next += blocks;
        }
        jobs
    }

    /// Runs one parallel request. If it ends early, its blocks go back to
    /// whatever reads them next.
    fn run_parallel(&self, job: Job) {
        let end = if self.stop_reason(&job).is_some() {
            LongEnd::Stopped
        } else if job.blocks == 1 {
            lock(&self.state).stats.read_aheads += 1;
            match self.load(job.start) {
                Ok(_) => LongEnd::Finished,
                Err(e) => {
                    self.log_failed(&job, &e);
                    LongEnd::Failed
                }
            }
        } else {
            lock(&self.state).stats.long_requests += 1;
            let body = self
                .fetcher
                .open_range(job.start * self.block_size, job.blocks * self.block_size);
            let end = match body {
                Ok(body) => self.read_long(&job, body),
                Err(e) => {
                    self.log_failed(&job, &e);
                    LongEnd::Failed
                }
            };
            self.count_failure(&end);
            end
        };
        // The next request starts now rather than when the reader moves: it may
        // be waiting on an earlier block while later ones finish. After a
        // failure, it's left to the reader, or a dead server would be retried
        // for as long as nobody reads.
        let carry_on = !matches!(end, LongEnd::Failed);
        self.finish_parallel(&job, end);
        if carry_on {
            let more = {
                let mut st = lock(&self.state);
                if st.closing {
                    Vec::new()
                } else {
                    let at = st.last_block.unwrap_or(0);
                    self.parallel_jobs(&mut st, at)
                }
            };
            self.queue_parallel(more);
        }
    }

    /// Hands requests to the threads running them.
    fn queue_parallel(&self, jobs: Vec<Job>) {
        let refused: Vec<Job> = {
            let pool = lock(&self.pool);
            jobs.into_iter()
                .filter_map(|job| match pool.as_ref() {
                    Some(tx) => tx.send(job).err().map(|e| e.0),
                    None => Some(job),
                })
                .collect()
        };
        for job in refused {
            self.finish_parallel(&job, LongEnd::Stopped);
        }
    }

    fn count_failure(&self, end: &LongEnd) {
        if matches!(end, LongEnd::Failed) {
            self.net.retries.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn log_failed(&self, job: &Job, e: &io::Error) {
        log::debug!(
            "request at block {} failed for {}: {e}",
            job.start,
            self.fetcher.describe()
        );
    }

    /// Releases what a parallel request still holds, and backs off after a
    /// failure: fewer at once and shorter, stepping back up slowly.
    fn finish_parallel(&self, job: &Job, end: LongEnd) {
        let mut st = lock(&self.state);
        st.in_flight -= 1;
        if st.jumps == job.jumps {
            for i in job.start..job.start + job.blocks {
                if st.held.remove(&i) && matches!(st.blocks.get(&i), Some(Slot::Loading)) {
                    st.blocks.remove(&i);
                }
            }
            match end {
                LongEnd::Failed => {
                    st.parallel_now = (st.parallel_now / 2).max(1);
                    st.parallel_ok = 0;
                    if job.blocks > 1 {
                        st.longest = st.longest.min((job.blocks / 2).max(1));
                    }
                }
                LongEnd::Finished => {
                    st.parallel_ok += 1;
                    if st.parallel_ok >= STEP_UP_AFTER {
                        st.parallel_ok = 0;
                        st.parallel_now = (st.parallel_now + 1).min(self.parallel);
                    }
                }
                LongEnd::Stopped | LongEnd::ClosedWhilePaused => {}
            }
        }
        drop(st);
        self.loaded.notify_all();
    }

    /// Gives up a job that never ran. A jump since then has already released
    /// its block.
    fn abandon(&self, job: &Job) {
        let mut st = lock(&self.state);
        if st.jumps == job.jumps && st.reserved == Some(job.start) {
            self.release_reserved(&mut st);
        }
        if job.blocks > 1 {
            st.streaming = false;
            if st.jumps == job.jumps {
                st.frontier = None;
            }
        }
    }

    /// Fetches one block reserved for read-ahead (see [`Self::next_job`]).
    fn read_ahead(&self, job: Job) {
        {
            let mut st = lock(&self.state);
            if st.jumps != job.jumps {
                return;
            }
            st.stats.read_aheads += 1;
        }
        if let Err(e) = self.load(job.start) {
            log::debug!(
                "read-ahead of block {} failed for {}: {e}",
                job.start,
                self.fetcher.describe()
            );
        }
    }

    /// Runs one long request. If it ends early, whatever is reading next
    /// fetches the next unfetched block and requests carry on from there.
    fn stream_ahead(&self, job: Job) {
        let body = self
            .fetcher
            .open_range(job.start * self.block_size, job.blocks * self.block_size);
        lock(&self.state).stats.long_requests += 1;
        let end = match body {
            Ok(body) => self.read_long(&job, body),
            Err(e) => {
                log::debug!(
                    "long request at block {} failed for {}: {e}",
                    job.start,
                    self.fetcher.describe()
                );
                LongEnd::Failed
            }
        };
        self.count_failure(&end);
        if matches!(end, LongEnd::Finished) {
            return;
        }
        let mut st = lock(&self.state);
        st.streaming = false;
        if st.jumps == job.jumps {
            st.frontier = None;
            self.release_reserved(&mut st);
            if matches!(end, LongEnd::Failed) {
                st.longest = (job.blocks / 2).max(1);
            }
        }
    }

    /// Cuts a long request's body into blocks, publishing each as it lands.
    fn read_long(&self, job: &Job, body: RangeBody) -> LongEnd {
        let bs = self.block_size;
        let RangeBody { mut reader, len } = body;
        let to_eof = self
            .fetcher
            .size()
            .is_some_and(|s| job.start * bs + len >= s);
        let whole = if to_eof { len.div_ceil(bs) } else { len / bs };
        if !to_eof && len < job.blocks * bs {
            let mut st = lock(&self.state);
            st.longest = st.longest.min(whole.max(1));
        }
        if whole == 0 {
            return LongEnd::Failed;
        }
        let last = job.start + whole - 1;
        let mut left = len;
        let mut paused = false;
        for index in job.start..=last {
            // Parallel requests only start with room for all their blocks.
            let stop = if job.parallel {
                self.stop_reason(job)
            } else {
                self.wait_for_room(job, index, &mut paused)
            };
            if let Some(why) = stop {
                return Self::leave(reader, left, bs, why);
            }
            let mut data = vec![0u8; left.min(bs) as usize];
            let mut got = 0;
            while got < data.len() {
                match reader.read(&mut data[got..]) {
                    Ok(0) => return Self::broke_off(paused),
                    Ok(n) => {
                        self.net.bytes.fetch_add(n as u64, Ordering::Relaxed);
                        got += n;
                        left -= n as u64;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => {
                        log::debug!(
                            "long request broke off at block {index} for {}: {e}",
                            self.fetcher.describe()
                        );
                        return Self::broke_off(paused);
                    }
                }
                if let Some(why) = self.stop_reason(job) {
                    return Self::leave(reader, left, bs, why);
                }
            }
            self.publish(job, index, last, data);
            paused = false;
        }
        if left == 0 {
            // Reaching the end of the body returns its connection to the pool.
            let _ = reader.read(&mut [0u8; 1]);
        }
        LongEnd::Finished
    }

    fn broke_off(paused: bool) -> LongEnd {
        if paused {
            LongEnd::ClosedWhilePaused
        } else {
            LongEnd::Failed
        }
    }

    /// Ends a request something has stopped. Dropping its body closes its
    /// connection, so one within a block of its end is finished instead and
    /// the connection goes back to the pool.
    fn leave(mut reader: Box<dyn Read + Send>, left: u64, bs: u64, why: Leave) -> LongEnd {
        if matches!(why, Leave::LeftBehind) && left <= bs {
            let _ = io::copy(&mut reader, &mut io::sink());
        }
        LongEnd::Stopped
    }

    fn stop_reason(&self, job: &Job) -> Option<Leave> {
        let st = lock(&self.state);
        if st.closing {
            Some(Leave::Closing)
        } else if st.jumps != job.jumps {
            Some(Leave::LeftBehind)
        } else {
            None
        }
    }

    /// Waits while the blocks ahead of the reader fill the cache, leaving the
    /// socket unread. Returns why to stop, if the request should.
    fn wait_for_room(&self, job: &Job, index: u64, paused: &mut bool) -> Option<Leave> {
        let mut st = lock(&self.state);
        loop {
            if st.closing {
                return Some(Leave::Closing);
            }
            if st.jumps != job.jumps {
                return Some(Leave::LeftBehind);
            }
            if unread(&st, index) < self.room() {
                return None;
            }
            *paused = true;
            st = self.wake.wait(st).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Publishes a block of a long request and holds the next one. The last
    /// block also ends the request's state, in the same step, so a reader
    /// woken by it can start the next request straight away.
    fn publish(&self, job: &Job, index: u64, last: u64, data: Vec<u8>) {
        let mut st = lock(&self.state);
        st.stats.read_aheads += 1;
        self.insert_ready(&mut st, index, Arc::new(data));
        if job.parallel {
            if st.jumps == job.jumps {
                st.held.remove(&index);
            }
        } else if index == last {
            st.streaming = false;
        }
        if !job.parallel && st.jumps == job.jumps {
            st.reserved = None;
            st.frontier = None;
            if index < last {
                let next = index + 1;
                let state = &mut *st;
                state.frontier = Some(next);
                if let Entry::Vacant(slot) = state.blocks.entry(next) {
                    slot.insert(Slot::Loading);
                    state.reserved = Some(next);
                }
            }
        }
        drop(st);
        self.loaded.notify_all();
    }
}

fn read_ahead_worker<F: RangeFetch>(weak: Weak<Inner<F>>, rx: Receiver<Job>) {
    while let Ok(mut job) = rx.recv() {
        let Some(inner) = weak.upgrade() else { break };
        // After a seek only the newest request matters.
        while let Ok(newer) = rx.try_recv() {
            inner.abandon(&job);
            job = newer;
        }
        if job.blocks > 1 {
            inner.stream_ahead(job);
        } else {
            inner.read_ahead(job);
        }
    }
}

fn parallel_worker<F: RangeFetch>(weak: Weak<Inner<F>>, rx: Arc<Mutex<Receiver<Job>>>) {
    loop {
        let job = lock(&rx).recv();
        let Ok(job) = job else { break };
        let Some(inner) = weak.upgrade() else { break };
        inner.run_parallel(job);
    }
}

impl<F: RangeFetch> CachedSource<F> {
    /// Records where the reader is going. With parallel downloads on, requests
    /// for what follows start now, not once it has the block it is at.
    /// Returns whether this read jumped, and whether it was a read aside
    /// that leaves the read-ahead where it is.
    fn note_position(&self, index: u64) -> (bool, bool) {
        let (jobs, jumped, aside) = {
            let mut st = lock(&self.inner.state);
            if self.inner.note_position(&mut st, index) {
                (Vec::new(), false, true)
            } else {
                let jobs = self.inner.parallel_jobs(&mut st, index);
                (jobs, !st.in_order, false)
            }
        };
        self.send_parallel(jobs);
        (jumped, aside)
    }

    fn send_parallel(&self, jobs: Vec<Job>) {
        if jobs.is_empty() {
            return;
        }
        let inner = &self.inner;
        {
            let mut pool = lock(&inner.pool);
            if pool.is_none() {
                let (tx, rx) = mpsc::channel();
                let rx = Arc::new(Mutex::new(rx));
                for _ in 0..inner.parallel {
                    let (weak, rx) = (Arc::downgrade(inner), rx.clone());
                    match std::thread::Builder::new()
                        .name("fp-read-ahead".into())
                        .spawn(move || parallel_worker(weak, rx))
                    {
                        Ok(_) => *pool = Some(tx.clone()),
                        Err(e) => log::warn!("cannot start read-ahead thread: {e}"),
                    }
                }
            }
        }
        inner.queue_parallel(jobs);
    }

    /// Starts fetching ahead of block `index` when access looks sequential.
    fn note_access(&self, index: u64) {
        let inner = &self.inner;
        if !inner.read_ahead || inner.fetcher.sequential_only() {
            return;
        }
        let mut st = lock(&inner.state);
        if inner.runs_parallel(&st) {
            let jobs = inner.parallel_jobs(&mut st, index);
            drop(st);
            self.send_parallel(jobs);
            return;
        }
        let job = inner.next_job(&mut st, index);
        drop(st);
        let Some(job) = job else {
            return;
        };
        let mut ahead = lock(&inner.ahead);
        if ahead.is_none() {
            let (tx, rx) = mpsc::channel();
            let weak = Arc::downgrade(inner);
            match std::thread::Builder::new()
                .name("fp-read-ahead".into())
                .spawn(move || read_ahead_worker(weak, rx))
            {
                Ok(_) => *ahead = Some(tx),
                Err(e) => log::warn!("cannot start read-ahead thread: {e}"),
            }
        }
        let refused = match ahead.as_ref() {
            Some(tx) => tx.send(job).err().map(|e| e.0),
            None => Some(job),
        };
        drop(ahead);
        if let Some(job) = refused {
            inner.abandon(&job);
        }
    }
}

impl<F: RangeFetch> ByteSource for CachedSource<F> {
    fn remote(&self) -> bool {
        true
    }

    fn efficient_random_access(&self) -> bool {
        !self.inner.fetcher.sequential_only()
    }

    fn net(&self) -> Option<Arc<NetCounters>> {
        Some(self.inner.net.clone())
    }

    fn size(&self) -> Option<u64> {
        self.inner.fetcher.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let size = self.size();
        let bs = self.inner.block_size;
        let mut done = 0usize;
        while done < buf.len() {
            let pos = offset + done as u64;
            if size.is_some_and(|s| pos >= s) {
                break;
            }
            let index = pos / bs;
            let (jumped, aside) = self.note_position(index);
            let first_read = (jumped && self.inner.net.take_first_read()).then(Instant::now);
            let block = match self.inner.block(index) {
                Ok(b) => b,
                // Return what we have; the caller will ask again.
                Err(_) if done > 0 => break,
                Err(e) => return Err(e),
            };
            if let Some(at) = first_read {
                self.inner.net.set_first_read(at.elapsed());
            }
            if !aside {
                self.note_access(index);
            }
            let within = (pos - index * bs) as usize;
            if within >= block.len() {
                break; // past the end of a short (final) block
            }
            let n = (block.len() - within).min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&block[within..within + n]);
            done += n;
            if (block.len() as u64) < bs {
                break; // a short block is the last one
            }
        }
        Ok(done)
    }

    fn describe(&self) -> String {
        self.inner.fetcher.describe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    struct Mem {
        data: Vec<u8>,
        calls: Arc<AtomicUsize>,
        fail_at: Option<u64>,
        sequential: bool,
    }

    impl RangeFetch for Mem {
        fn fetch(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_at == Some(offset) {
                return Err(io::Error::other("boom"));
            }
            let start = (offset as usize).min(self.data.len());
            let end = (start + len).min(self.data.len());
            Ok(self.data[start..end].to_vec())
        }
        fn size(&self) -> Option<u64> {
            Some(self.data.len() as u64)
        }
        fn describe(&self) -> String {
            "mem".into()
        }
        fn sequential_only(&self) -> bool {
            self.sequential
        }
    }

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 % 251) as u8).collect()
    }

    fn source(n: usize, opts: CacheOptions) -> (CachedSource<Mem>, Arc<AtomicUsize>, Vec<u8>) {
        let d = data(n);
        let calls = Arc::new(AtomicUsize::new(0));
        let mem = Mem {
            data: d.clone(),
            calls: calls.clone(),
            fail_at: None,
            sequential: false,
        };
        (CachedSource::new(mem, &opts), calls, d)
    }

    fn opts(block: usize, blocks: usize, ahead: bool) -> CacheOptions {
        CacheOptions {
            block_size: block,
            max_blocks: blocks,
            read_ahead: ahead,
            ..CacheOptions::default()
        }
    }

    #[test]
    fn reads_across_blocks_and_eof() {
        let (s, _, d) = source(10_000, opts(4096, 4, false));
        let mut buf = vec![0u8; 5000];
        assert_eq!(s.read_at(3000, &mut buf).unwrap(), 5000);
        assert_eq!(buf, d[3000..8000]);
        assert_eq!(s.read_at(9000, &mut buf).unwrap(), 1000);
        assert_eq!(buf[..1000], d[9000..]);
        assert_eq!(s.read_at(10_000, &mut buf).unwrap(), 0);
        assert_eq!(s.read_at(50_000, &mut buf).unwrap(), 0);
        assert_eq!(s.read_at(0, &mut []).unwrap(), 0);
    }

    #[test]
    fn caches_blocks_and_evicts_lru() {
        let (s, calls, _) = source(64 * 1024, opts(4096, 3, false));
        let mut buf = [0u8; 100];
        for _ in 0..5 {
            s.read_at(10, &mut buf).unwrap();
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        s.read_at(5000, &mut buf).unwrap(); // block 1
        s.read_at(9000, &mut buf).unwrap(); // block 2
        s.read_at(10, &mut buf).unwrap(); // block 0 again: hit, now most recent
        s.read_at(13_000, &mut buf).unwrap(); // block 3 evicts block 1
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        s.read_at(10, &mut buf).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        s.read_at(5000, &mut buf).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 5);
        let st = s.stats();
        assert_eq!(st.fetches, 5);
        assert!(st.hits >= 6);
    }

    #[test]
    fn sequential_reads_trigger_read_ahead() {
        let (s, _, d) = source(64 * 1024, opts(4096, 8, true));
        let mut buf = vec![0u8; 1024];
        let mut pos = 0u64;
        while pos < 8192 {
            let n = s.read_at(pos, &mut buf).unwrap();
            assert_eq!(buf[..n], d[pos as usize..pos as usize + n]);
            pos += n as u64;
        }
        // Block 2 is fetched in the background; wait for it.
        let deadline = Instant::now() + Duration::from_secs(5);
        while s.stats().read_aheads == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(s.stats().read_aheads >= 1);
        let before = s.stats().fetches;
        s.read_at(8192, &mut buf).unwrap();
        assert_eq!(s.stats().fetches, before, "block 2 came from read-ahead");
        assert_eq!(buf[..], d[8192..9216]);
    }

    #[test]
    fn a_reader_ahead_of_the_read_ahead_waits_for_it() {
        // Repeated: the reader has to get there before the thread runs.
        for _ in 0..50 {
            let (s, _, d) = source(64 * 1024, opts(4096, 8, true));
            let mut buf = vec![0u8; 2048];
            s.read_at(0, &mut buf).unwrap();
            s.read_at(2048, &mut buf).unwrap();
            s.read_at(4096, &mut buf).unwrap();
            assert_eq!(buf[..], d[4096..6144]);
            let st = s.stats();
            assert_eq!(st.fetches, 1, "only block 0 by a reader: {st:?}");
        }
    }

    #[test]
    fn random_access_does_not_read_ahead() {
        let (s, _, _) = source(64 * 1024, opts(4096, 8, true));
        let mut buf = [0u8; 16];
        for off in [0u64, 40_000, 9000, 60_000, 20_000] {
            s.read_at(off, &mut buf).unwrap();
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(s.stats().read_aheads, 0);
    }

    #[test]
    fn sequential_only_fetchers_never_read_ahead() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mem = Mem {
            data: data(32 * 1024),
            calls: calls.clone(),
            fail_at: None,
            sequential: true,
        };
        let s = CachedSource::new(mem, &opts(4096, 4, true));
        let mut buf = [0u8; 4096];
        for i in 0..4 {
            s.read_at(i * 4096, &mut buf).unwrap();
        }
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(s.stats().read_aheads, 0);
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn errors_propagate_and_partial_reads_succeed() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mem = Mem {
            data: data(16 * 1024),
            calls,
            fail_at: Some(4096),
            sequential: false,
        };
        let s = CachedSource::new(mem, &opts(4096, 4, false));
        let mut buf = vec![0u8; 6000];
        // First block succeeds, second fails: a short read, not an error.
        assert_eq!(s.read_at(0, &mut buf).unwrap(), 4096);
        assert!(s.read_at(5000, &mut buf).is_err());
    }

    #[test]
    fn seeded_block_is_served_without_fetch() {
        let (s, calls, d) = source(10_000, opts(4096, 4, false));
        s.seed(0, d[..4096].to_vec());
        let mut buf = [0u8; 10];
        s.read_at(5, &mut buf).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(buf, d[5..15]);
    }

    #[test]
    fn concurrent_readers_share_fetches() {
        let (s, calls, d) = source(256 * 1024, opts(16 * 1024, 32, false));
        let s = Arc::new(s);
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let s = s.clone();
                let d = d.clone();
                std::thread::spawn(move || {
                    let mut buf = vec![0u8; 3000];
                    for i in 0..50u64 {
                        let off = (i * 5003 + t * 17) % 250_000;
                        let n = s.read_at(off, &mut buf).unwrap();
                        assert_eq!(buf[..n], d[off as usize..off as usize + n]);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        // 16 blocks in the file, each fetched exactly once.
        assert!(calls.load(Ordering::SeqCst) <= 16);
    }

    #[test]
    fn drop_stops_read_ahead_thread() {
        let (s, _, _) = source(64 * 1024, opts(4096, 8, true));
        let mut buf = [0u8; 4096];
        s.read_at(0, &mut buf).unwrap();
        s.read_at(4096, &mut buf).unwrap();
        let weak = Arc::downgrade(&s.inner);
        drop(s);
        let deadline = Instant::now() + Duration::from_secs(5);
        while weak.upgrade().is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(weak.upgrade().is_none());
    }

    const BLOCK: u64 = 4096;

    /// What a [`Long`] fetcher's requests did.
    struct Wire {
        /// Every request, as (offset, length asked for).
        requests: Mutex<Vec<(u64, u64)>>,
        /// Bytes long bodies have sent.
        sent: AtomicUsize,
        /// Long bodies dropped before their end.
        dropped: AtomicUsize,
        /// A long body sends nothing from this offset until it's raised.
        hold: Mutex<u64>,
        raised: Condvar,
        /// A long body breaks off on reaching this offset, once: with an
        /// error, or by just ending.
        break_at: Mutex<Option<(u64, bool)>>,
        /// Requests running now, and the most at once.
        active: AtomicUsize,
        peak: AtomicUsize,
        /// Time each read of a request takes.
        pace_ms: AtomicUsize,
        /// Bytes single fetches have sent.
        fetched: AtomicUsize,
    }

    impl Wire {
        fn enter(&self) {
            let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
        }

        fn leave(&self) {
            self.active.fetch_sub(1, Ordering::SeqCst);
        }

        fn pace(&self) {
            let ms = self.pace_ms.load(Ordering::SeqCst) as u64;
            if ms > 0 {
                std::thread::sleep(Duration::from_millis(ms));
            }
        }

        fn requests(&self) -> Vec<(u64, u64)> {
            lock(&self.requests).clone()
        }

        fn hold_at(&self, offset: u64) {
            *lock(&self.hold) = offset;
            self.raised.notify_all();
        }
    }

    struct Long {
        data: Arc<Vec<u8>>,
        wire: Arc<Wire>,
        /// Most bytes one long request sends.
        cap: Option<u64>,
        long: bool,
        refuse_long: bool,
    }

    impl RangeFetch for Long {
        fn fetch(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            lock(&self.wire.requests).push((offset, len as u64));
            self.wire.enter();
            self.wire.pace();
            self.wire.leave();
            let start = (offset as usize).min(self.data.len());
            let end = (start + len).min(self.data.len());
            self.wire.fetched.fetch_add(end - start, Ordering::SeqCst);
            Ok(self.data[start..end].to_vec())
        }
        fn size(&self) -> Option<u64> {
            Some(self.data.len() as u64)
        }
        fn describe(&self) -> String {
            "long".into()
        }
        fn long_ranges(&self) -> bool {
            self.long
        }
        fn overlaps(&self) -> bool {
            true
        }
        fn open_range(&self, offset: u64, len: u64) -> io::Result<RangeBody> {
            lock(&self.wire.requests).push((offset, len));
            if self.refuse_long {
                return Err(io::ErrorKind::ConnectionRefused.into());
            }
            let rest = self.data.len() as u64 - offset;
            let len = self.cap.map_or(len, |c| len.min(c)).min(rest);
            self.wire.enter();
            Ok(RangeBody {
                reader: Box::new(Body {
                    data: self.data.clone(),
                    pos: offset,
                    end: offset + len,
                    wire: self.wire.clone(),
                }),
                len,
            })
        }
    }

    struct Body {
        data: Arc<Vec<u8>>,
        pos: u64,
        end: u64,
        wire: Arc<Wire>,
    }

    impl Read for Body {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pos == self.end {
                return Ok(0);
            }
            self.wire.pace();
            let mut hold = lock(&self.wire.hold);
            while self.pos >= *hold {
                hold = self
                    .wire
                    .raised
                    .wait(hold)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            let mut stop = self.end.min(*hold);
            drop(hold);
            let mut breaking = lock(&self.wire.break_at);
            if let Some((at, error)) = *breaking {
                if self.pos >= at {
                    *breaking = None;
                    return if error {
                        Err(io::ErrorKind::ConnectionReset.into())
                    } else {
                        Ok(0)
                    };
                }
                stop = stop.min(at);
            }
            drop(breaking);
            let n = buf.len().min(1024).min((stop - self.pos) as usize);
            buf[..n].copy_from_slice(&self.data[self.pos as usize..][..n]);
            self.pos += n as u64;
            self.wire.sent.fetch_add(n, Ordering::SeqCst);
            Ok(n)
        }
    }

    impl Drop for Body {
        fn drop(&mut self) {
            self.wire.leave();
            if self.pos < self.end {
                self.wire.dropped.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    type LongParts = (Arc<CachedSource<Long>>, Arc<Wire>, Arc<Vec<u8>>);

    fn new_wire() -> Arc<Wire> {
        Arc::new(Wire {
            requests: Mutex::default(),
            sent: AtomicUsize::new(0),
            dropped: AtomicUsize::new(0),
            hold: Mutex::new(u64::MAX),
            raised: Condvar::new(),
            break_at: Mutex::new(None),
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            pace_ms: AtomicUsize::new(0),
            fetched: AtomicUsize::new(0),
        })
    }

    fn long_with(bytes: u64, cap: Option<u64>, long: bool, refuse_long: bool) -> LongParts {
        let d = Arc::new(data(bytes as usize));
        let wire = new_wire();
        let fetcher = Long {
            data: d.clone(),
            wire: wire.clone(),
            cap,
            long,
            refuse_long,
        };
        let s = CachedSource::new(fetcher, &opts(BLOCK as usize, 8, true));
        (Arc::new(s), wire, d)
    }

    fn long_source(blocks: u64) -> LongParts {
        long_with(blocks * BLOCK, None, true, false)
    }

    /// Reads `from..to` a piece at a time like a demuxer, on a thread of its
    /// own so a read that hangs fails the test.
    fn read_range(s: &Arc<CachedSource<Long>>, from: u64, to: u64) -> Vec<u8> {
        let s = s.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let mut buf = [0u8; 1024];
            while from + (out.len() as u64) < to {
                let want = (to - from - out.len() as u64).min(buf.len() as u64) as usize;
                let n = s
                    .read_at(from + out.len() as u64, &mut buf[..want])
                    .unwrap();
                assert_ne!(n, 0, "end of file before {to}");
                out.extend_from_slice(&buf[..n]);
            }
            let _ = tx.send(out);
        });
        rx.recv_timeout(Duration::from_secs(10))
            .expect("the read is stuck")
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "never happened: {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Time for a long request to fill the cache and stop reading.
    fn let_it_settle() {
        std::thread::sleep(Duration::from_millis(60));
    }

    /// Reads on until a long request runs at least `past` blocks beyond
    /// where it would wait for the reader, and returns the next block to read.
    fn read_until_mid_request(s: &Arc<CachedSource<Long>>, wire: &Wire, past: u64) -> u64 {
        let mut next = 30;
        read_range(s, 0, next * BLOCK);
        loop {
            let_it_settle();
            let (offset, len) = *wire.requests().last().unwrap();
            if (offset + len) / BLOCK > next + 6 + past {
                return next;
            }
            read_range(s, next * BLOCK, (next + 1) * BLOCK);
            next += 1;
        }
    }

    #[test]
    fn request_sizes_follow_the_table() {
        for (run, want) in [
            (0, 1),
            (3, 1),
            (4, 2),
            (5, 2),
            (6, 4),
            (9, 4),
            (10, 8),
            (18, 16),
            (34, 32),
            (65, 32),
            (66, 64),
            (1000, 64),
        ] {
            assert_eq!(request_blocks(run, 64), want, "after {run} blocks");
        }
        assert_eq!(request_blocks(1000, 16), 16);
        assert_eq!(request_blocks(1000, 1), 1);
    }

    #[test]
    fn requests_grow_as_reads_go_on_and_restart_after_a_jump() {
        let (s, wire, d) = long_source(300);
        assert!(read_range(&s, 0, 200 * BLOCK) == d[..200 * BLOCK as usize]);
        let requests = wire.requests();
        assert!(requests[..5].iter().all(|r| r.1 == BLOCK), "{requests:?}");
        assert_eq!(requests[5], (5 * BLOCK, 2 * BLOCK), "{requests:?}");
        for pair in requests.windows(2) {
            assert_eq!(
                pair[0].0 + pair[0].1,
                pair[1].0,
                "gap or repeat: {requests:?}"
            );
            assert!(pair[0].1 <= pair[1].1, "shrank: {requests:?}");
        }
        assert!(
            requests.iter().all(|r| r.1 <= r.0.max(BLOCK)),
            "{requests:?}"
        );
        assert_eq!(requests.iter().map(|r| r.1).max(), Some(64 * BLOCK));

        let_it_settle();
        let before = wire.requests().len();
        assert!(
            read_range(&s, 280 * BLOCK, 284 * BLOCK)
                == d[280 * BLOCK as usize..284 * BLOCK as usize]
        );
        let after = wire.requests();
        assert_eq!(after[before], (280 * BLOCK, BLOCK));
        assert!(after[before..].iter().all(|r| r.1 == BLOCK), "{after:?}");
    }

    #[test]
    fn a_waiting_reader_gets_a_block_before_its_request_finishes() {
        let (s, wire, d) = long_source(40);
        wire.hold_at(6 * BLOCK);
        assert!(read_range(&s, 0, 6 * BLOCK) == d[..6 * BLOCK as usize]);
        assert!(wire.requests().contains(&(5 * BLOCK, 2 * BLOCK)));
        assert_eq!(wire.sent.load(Ordering::SeqCst), BLOCK as usize);
        wire.hold_at(u64::MAX);
    }

    #[test]
    fn a_jump_drops_a_long_request_and_never_waits_on_it() {
        let (s, wire, d) = long_source(400);
        let next = read_until_mid_request(&s, &wire, 3);
        assert_eq!(wire.dropped.load(Ordering::SeqCst), 0);
        let far = 390 * BLOCK;
        assert!(read_range(&s, far, far + 100) == d[far as usize..far as usize + 100]);
        wait_until("the request is dropped", || {
            wire.dropped.load(Ordering::SeqCst) == 1
        });
        let back = (next + 6) * BLOCK;
        assert!(read_range(&s, back, back + 100) == d[back as usize..back as usize + 100]);

        // A request stuck waiting for its server doesn't hold the reader.
        let (s, wire, d) = long_source(40);
        wire.hold_at(6 * BLOCK);
        read_range(&s, 0, 6 * BLOCK);
        wait_until("the request is waiting on block 6", || {
            matches!(lock(&s.inner.state).blocks.get(&6), Some(Slot::Loading))
        });
        let far = 30 * BLOCK;
        assert!(read_range(&s, far, far + 100) == d[far as usize..far as usize + 100]);
        let held = 6 * BLOCK;
        assert!(read_range(&s, held, held + 100) == d[held as usize..held as usize + 100]);
        wire.hold_at(u64::MAX);
    }

    #[test]
    fn a_request_nearly_done_finishes_instead_of_dropping() {
        let (s, wire, _) = long_source(400);
        let mut next = read_until_mid_request(&s, &wire, 3);
        let (offset, len) = *wire.requests().last().unwrap();
        let end = (offset + len) / BLOCK;
        // A reader on block r leaves the request waiting on block r + 7.
        while next + 7 < end {
            read_range(&s, next * BLOCK, (next + 1) * BLOCK);
            next += 1;
        }
        let_it_settle();
        let far = 395 * BLOCK;
        read_range(&s, far, far + 100);
        wait_until("the last block is read", || !lock(&s.inner.state).streaming);
        assert_eq!(wire.dropped.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_paused_reader_holds_no_more_than_the_cache_then_resumes() {
        let (s, wire, d) = long_source(120);
        read_range(&s, 0, 30 * BLOCK);
        let_it_settle();
        let sent = wire.sent.load(Ordering::SeqCst) as u64;
        assert!(
            sent <= 36 * BLOCK,
            "{sent} bytes while the reader is on block 29"
        );
        let ready = lock(&s.inner.state)
            .blocks
            .values()
            .filter(|b| matches!(b, Slot::Ready { .. }))
            .count();
        assert!(ready <= 8, "{ready} blocks in memory");
        let_it_settle();
        assert_eq!(
            wire.sent.load(Ordering::SeqCst) as u64,
            sent,
            "kept reading"
        );

        assert!(read_range(&s, 30 * BLOCK, 120 * BLOCK) == d[30 * BLOCK as usize..]);
        let requests = wire.requests();
        for pair in requests.windows(2) {
            assert_eq!(pair[0].0 + pair[0].1, pair[1].0, "refetched: {requests:?}");
        }
    }

    #[test]
    fn a_server_closing_a_paused_request_costs_no_error() {
        for error in [true, false] {
            let (s, wire, d) = long_source(400);
            let next = read_until_mid_request(&s, &wire, 3);
            // The request is waiting on block next + 6.
            *lock(&wire.break_at) = Some(((next + 6) * BLOCK, error));
            assert!(
                read_range(&s, next * BLOCK, 400 * BLOCK) == d[next as usize * BLOCK as usize..]
            );
            assert_eq!(lock(&s.inner.state).longest, 64);
            assert!(wire.requests().last().unwrap().1 > BLOCK);
        }
    }

    #[test]
    fn a_body_failing_midway_resumes_and_every_byte_matches() {
        for error in [true, false] {
            let (s, wire, d) = long_source(120);
            let at = 11 * BLOCK + 100;
            *lock(&wire.break_at) = Some((at, error));
            assert!(
                read_range(&s, 0, 120 * BLOCK) == *d,
                "short data taken as the file's"
            );
            let requests = wire.requests();
            let block = 11 * BLOCK;
            let asked_for = |r: &&(u64, u64)| r.0 <= block && block < r.0 + r.1;
            assert!(
                requests.iter().filter(asked_for).count() >= 2,
                "the block that failed is fetched again from its start: {requests:?}"
            );
            assert!(requests.last().unwrap().0 > block);
        }
    }

    #[test]
    fn a_fetcher_that_refuses_long_requests_falls_back_to_blocks() {
        let (s, wire, d) = long_with(60 * BLOCK, None, true, true);
        assert!(read_range(&s, 0, 60 * BLOCK) == *d);
        assert_eq!(s.stats().long_requests, 1);
        let requests = wire.requests();
        assert_eq!(requests.iter().filter(|r| r.1 > BLOCK).count(), 1);
    }

    #[test]
    fn a_cap_stops_requests_growing_and_the_file_is_read_in_full() {
        let (s, wire, d) = long_with(100 * BLOCK, Some(3 * BLOCK + 100), true, false);
        assert!(read_range(&s, 0, 100 * BLOCK) == *d);
        let requests = wire.requests();
        let last = requests.iter().rev().take(5);
        assert!(last.clone().all(|r| r.1 <= 3 * BLOCK), "{requests:?}");

        // Under one block, long requests can't work: back to single blocks.
        let (s, wire, d) = long_with(100 * BLOCK, Some(1024), true, false);
        assert!(read_range(&s, 0, 100 * BLOCK) == *d);
        assert_eq!(s.stats().long_requests, 1, "{:?}", wire.requests());
    }

    #[test]
    fn a_short_last_block_in_a_long_request_is_the_end_of_the_file() {
        let bytes = 100 * BLOCK + 700;
        let (s, _, d) = long_with(bytes, None, true, false);
        assert!(read_range(&s, 0, bytes) == *d);
        let mut buf = [0u8; 16];
        assert_eq!(s.read_at(bytes, &mut buf).unwrap(), 0);
        assert!(s.stats().long_requests > 0);
    }

    #[test]
    fn two_alternating_readers_read_ahead_for_one_and_aside_for_the_other() {
        let (s, wire, d) = long_source(400);
        for i in 0..60u64 {
            for base in [0, 300 * BLOCK] {
                let at = base + i * 2048;
                assert!(read_range(&s, at, at + 2048) == d[at as usize..at as usize + 2048]);
            }
        }
        // The second reads aside, a block at a time, each block once.
        let second: Vec<_> = wire
            .requests()
            .into_iter()
            .filter(|r| r.0 >= 300 * BLOCK)
            .collect();
        assert!(second.iter().all(|r| r.1 == BLOCK), "{second:?}");
        let mut starts: Vec<_> = second.iter().map(|r| r.0).collect();
        starts.dedup();
        assert_eq!(starts.len(), second.len(), "{second:?}");
        assert!(lock(&s.inner.state).jumps <= 2);
    }

    #[test]
    fn a_fetcher_without_long_requests_stays_one_block_ahead() {
        let (s, wire, d) = long_with(60 * BLOCK, None, false, false);
        for block in 0..50 {
            let at = block * BLOCK;
            assert!(read_range(&s, at, at + BLOCK) == d[at as usize..(at + BLOCK) as usize]);
            let requested = wire.requests().iter().map(|r| r.0).max().unwrap();
            assert!(requested <= (block + 1) * BLOCK, "ahead of block {block}");
        }
        assert!(wire.requests().iter().all(|r| r.1 == BLOCK));
        assert_eq!(s.stats().long_requests, 0);
    }

    /// Hands back the source itself once `read_range`'s threads have let go.
    fn only_owner(s: Arc<CachedSource<Long>>) -> CachedSource<Long> {
        wait_until("the reader lets go", || Arc::strong_count(&s) == 1);
        Arc::try_unwrap(s).ok().unwrap()
    }

    #[test]
    fn closing_never_waits_for_a_long_request() {
        // Waiting for room: it ends at once.
        let (s, _, _) = long_source(120);
        read_range(&s, 0, 30 * BLOCK);
        let_it_settle();
        let s = only_owner(s);
        let weak = Arc::downgrade(&s.inner);
        drop(s);
        wait_until("the paused request ends", || weak.upgrade().is_none());

        // Blocked on a silent server: closing returns anyway, and the request
        // ends when the socket does.
        let (s, wire, _) = long_source(120);
        wire.hold_at(6 * BLOCK);
        read_range(&s, 0, 6 * BLOCK);
        let s = only_owner(s);
        let weak = Arc::downgrade(&s.inner);
        let t = Instant::now();
        drop(s);
        assert!(
            t.elapsed() < Duration::from_millis(100),
            "{:?}",
            t.elapsed()
        );
        assert!(weak.upgrade().is_some(), "still blocked on its socket");
        wire.hold_at(u64::MAX);
        wait_until("the request ends", || weak.upgrade().is_none());
        assert_eq!(wire.dropped.load(Ordering::SeqCst), 1);
    }

    /// `s` as a file open in the player.
    fn playing(s: CachedSource<Long>) -> Arc<CachedSource<Long>> {
        s.inner.net.set_playing();
        Arc::new(s)
    }

    fn parallel_source(bytes: u64, cap: Option<u64>, refuse_long: bool) -> LongParts {
        let d = Arc::new(data(bytes as usize));
        let wire = new_wire();
        let fetcher = Long {
            data: d.clone(),
            wire: wire.clone(),
            cap,
            long: true,
            refuse_long,
        };
        let options = CacheOptions {
            block_size: BLOCK as usize,
            ..CacheOptions::for_downloads(true)
        };
        (playing(CachedSource::new(fetcher, &options)), wire, d)
    }

    #[test]
    fn sound_stored_apart_from_the_pictures_leaves_the_read_ahead_alone() {
        let (s, wire, d) = parallel_source(400 * BLOCK, None, false);
        let video = 200 * BLOCK;
        let sound = 5 * BLOCK;
        let mut buf = [0u8; 300];
        // The demuxer steps over for a little sound for every block of
        // pictures from the start, slowly moving on through it.
        for step in 0..60u64 {
            let at = video + step * BLOCK;
            assert!(read_range(&s, at, at + BLOCK) == d[at as usize..(at + BLOCK) as usize]);
            let a = sound + step * 200;
            assert_eq!(s.read_at(a, &mut buf).unwrap(), buf.len());
            assert!(buf[..] == d[a as usize..a as usize + buf.len()]);
        }
        let st = lock(&s.inner.state);
        // Once to find the sound, and back.
        assert!(st.jumps <= 3, "{} jumps", st.jumps);
        assert!(st.run >= 55, "run {}", st.run);
        drop(st);
        let long = wire.requests().iter().filter(|r| r.1 > BLOCK).count();
        assert!(
            long >= 4,
            "the pictures are read ahead: {:?}",
            wire.requests()
        );
        // The sound being read stays in memory.
        let again = wire.requests().iter().filter(|r| r.0 == sound).count();
        assert_eq!(again, 1, "{:?}", wire.requests());
    }

    /// What replaying `reads` (offset, length) against a cache with
    /// `block`-byte blocks took: bytes of the file read, bytes over the wire,
    /// and jumps. Fails if a read waits 10 s.
    fn replay(reads: &[(u64, usize)], block: u64) -> (u64, u64, u64) {
        let size = reads.iter().map(|r| r.0 + r.1 as u64).max().unwrap() + 64 * block;
        let wire = new_wire();
        let fetcher = Long {
            data: Arc::new(vec![7u8; size as usize]),
            wire: wire.clone(),
            cap: None,
            long: true,
            refuse_long: false,
        };
        let options = CacheOptions {
            block_size: block as usize,
            ..CacheOptions::for_downloads(true)
        };
        let s = playing(CachedSource::new(fetcher, &options));
        let done = Arc::new(AtomicUsize::new(0));
        let reader = {
            let (s, done, reads) = (s.clone(), done.clone(), reads.to_vec());
            std::thread::spawn(move || {
                let mut seen = HashSet::new();
                let mut buf = vec![0u8; reads.iter().map(|r| r.1).max().unwrap()];
                for (off, len) in &reads {
                    let n = s.read_at(*off, &mut buf[..*len]).unwrap();
                    for g in off / 1024..=(off + n as u64 - 1) / 1024 {
                        seen.insert(g);
                    }
                    done.fetch_add(1, Ordering::SeqCst);
                }
                seen.len() as u64 * 1024
            })
        };
        let mut last = (0, Instant::now());
        while !reader.is_finished() {
            std::thread::sleep(Duration::from_millis(20));
            let n = done.load(Ordering::SeqCst);
            if n != last.0 {
                last = (n, Instant::now());
            } else if last.1.elapsed() > Duration::from_secs(10) {
                let st = lock(&s.inner.state);
                panic!(
                    "stuck at read {n} {:?}: last {:?} aside {:?} left {:?} in flight {} held {:?}",
                    reads[n], st.last_block, st.aside, st.left, st.in_flight, st.held
                );
            }
        }
        let file = reader.join().unwrap();
        wait_until("requests finish", || {
            let st = lock(&s.inner.state);
            st.in_flight == 0 && !st.streaming
        });
        let wire_bytes =
            wire.sent.load(Ordering::SeqCst) as u64 + wire.fetched.load(Ordering::SeqCst) as u64;
        let st = lock(&s.inner.state);
        // The rescue of a block left loading is only a safety net: a replay
        // that needs it has found a block that nothing was fetching.
        assert_eq!(
            st.rescues, 0,
            "blocks left loading with nothing fetching them"
        );
        (file, wire_bytes, st.jumps)
    }

    /// Reads as FFmpeg makes them in an MP4 whose sound is stored apart
    /// from its pictures, scaled down from a trace of an 8K video (1 MiB
    /// blocks, 256 KiB reads): the sound found first, then for each picture
    /// a read there and one of the sound, each starting at its packet.
    fn stepping_reads(steps: u64) -> Vec<(u64, usize)> {
        let (sound, video) = (2 * BLOCK + 100, 160 * BLOCK);
        let read = BLOCK as usize / 4;
        let mut reads: Vec<(u64, usize)> = (0..8).map(|i| (sound + i * 4, read)).collect();
        for step in 0..steps {
            reads.push((video + step * 540, read));
            reads.push((sound + 32 + step * 4, read));
        }
        reads
    }

    #[test]
    fn a_demuxer_stepping_between_sound_and_pictures_fetches_each_byte_once() {
        let (file, wire, jumps) = replay(&stepping_reads(2000), BLOCK);
        assert!(jumps <= 4, "{jumps} jumps");
        // What the read-ahead holds past the last read is all that comes
        // over twice or for nothing.
        let ahead = (PARALLEL_REQUESTS * PARALLEL_BLOCKS as usize + 2 * KEEP_BEHIND) as u64 * BLOCK;
        assert!(
            wire <= file + ahead,
            "{wire} bytes over the wire for {file} read"
        );
    }

    #[test]
    fn coming_back_from_the_sound_lets_go_of_the_block_held_there() {
        let (s, _, _) = long_source(400);
        let mut st = lock(&s.inner.state);
        let (pictures, sound) = (200, 5);
        s.inner.note_position(&mut st, pictures);
        // Two reads of the sound hold its next block for read-ahead.
        s.inner.note_position(&mut st, sound);
        s.inner.note_position(&mut st, sound);
        assert!(s.inner.next_job(&mut st, sound).is_some());
        s.inner.note_position(&mut st, pictures);
        assert!(s.inner.next_job(&mut st, pictures).is_some());
        let loading: Vec<u64> = st
            .blocks
            .iter()
            .filter(|(_, b)| matches!(b, Slot::Loading))
            .map(|(i, _)| *i)
            .collect();
        assert_eq!(loading, [pictures + 1]);
    }

    #[test]
    fn holding_a_block_for_read_ahead_lets_go_of_the_one_held_before() {
        let (s, _, _) = long_source(400);
        let mut st = lock(&s.inner.state);
        s.inner.note_position(&mut st, 112);
        // A step aside, then back to the block before: 112 is held.
        s.inner.note_position(&mut st, 5);
        s.inner.note_position(&mut st, 111);
        assert!(s.inner.next_job(&mut st, 111).is_some());
        // The reader goes on past it, and 114 is held instead.
        s.inner.note_position(&mut st, 113);
        assert!(s.inner.next_job(&mut st, 113).is_some());
        let loading: Vec<u64> = st
            .blocks
            .iter()
            .filter(|(_, b)| matches!(b, Slot::Loading))
            .map(|(i, _)| *i)
            .collect();
        assert_eq!(loading, [114]);
    }

    #[test]
    fn pictures_moving_on_while_the_sound_stays_put_take_over_the_read_ahead() {
        let (s, _, _) = long_source(400);
        let mut st = lock(&s.inner.state);
        let (sound, pictures) = (5, 200);
        // The sound is found first, so the pictures are the ones read aside.
        for index in [sound, pictures, sound] {
            assert!(!s.inner.note_position(&mut st, index));
        }
        assert_eq!((st.last_block, st.aside), (Some(sound), Some(pictures)));
        assert!(!s.inner.note_position(&mut st, pictures + 1));
        assert_eq!((st.last_block, st.aside), (Some(pictures + 1), Some(sound)));
        let job = s.inner.next_job(&mut st, pictures + 1).unwrap();
        assert_eq!(job.start, pictures + 2);
        assert!(job.blocks > 1, "read ahead in long requests straight away");
    }

    #[test]
    fn a_full_cache_keeps_the_blocks_of_the_sound_read_aside() {
        let (s, _, _) = long_source(400);
        let mut st = lock(&s.inner.state);
        let (sound, pictures) = (5, 200);
        let mut read = |index: u64| {
            s.inner.note_position(&mut st, index);
            if !st.blocks.contains_key(&index) {
                s.inner.insert_ready(&mut st, index, Arc::default());
            }
        };
        // The sound's reads start in one block and end in the next.
        for index in [pictures, sound - 1, sound, pictures] {
            read(index);
        }
        // As far as the pictures go before the sound is let go.
        for index in pictures + 1..=pictures + ASIDE_IDLE_BLOCKS {
            read(index);
        }
        let mut kept: Vec<u64> = st.blocks.keys().copied().collect();
        kept.sort_unstable();
        let first = pictures + ASIDE_IDLE_BLOCKS + 1 - s.inner.max_blocks as u64;
        let mut want = vec![sound - 1, sound];
        want.extend(first..=pictures + ASIDE_IDLE_BLOCKS);
        assert_eq!(kept, want);
    }

    /// Replays a `--trace-reads` log named by FPX_TRACE with 1 MiB blocks.
    #[test]
    #[ignore]
    fn replay_a_read_trace() {
        let Ok(path) = std::env::var("FPX_TRACE") else {
            return;
        };
        let reads: Vec<(u64, usize)> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter_map(|l| {
                let at = l.split(" at ").nth(1)?;
                let mut w = at.split_whitespace();
                let off: u64 = w.next()?.parse().ok()?;
                w.next()?;
                let len: usize = w.next()?.parse().ok()?;
                Some((off, len))
            })
            .collect();
        let (file, wire, jumps) = replay(&reads, 1 << 20);
        println!(
            "{} reads, {jumps} jumps: file {} MiB, wire {} MiB ({:.2} per byte)",
            reads.len(),
            file >> 20,
            wire >> 20,
            wire as f64 / file as f64
        );
    }

    #[test]
    fn pictures_found_after_the_sound_take_over_the_read_ahead() {
        let (s, wire, d) = parallel_source(400 * BLOCK, None, false);
        // With answers at once, a busy machine's reader outruns the requests.
        wire.pace_ms.store(1, Ordering::SeqCst);
        let sound = 5 * BLOCK;
        let check = |at: u64, len: usize| {
            let mut b = vec![0u8; len];
            assert_eq!(s.read_at(at, &mut b).unwrap(), len);
            assert!(b[..] == d[at as usize..at as usize + len]);
        };
        // The sound first, enough to be read ahead for.
        for i in 0..6 * 4 {
            check(sound + i * BLOCK / 4, BLOCK as usize / 4);
        }
        // Then, as the demuxer reads: a quarter block of pictures and a
        // little sound, the sound hardly moving on.
        let video = 200 * BLOCK;
        for step in 0..30 * 4u64 {
            check(video + step * BLOCK / 4, BLOCK as usize / 4);
            check(sound + 6 * BLOCK + step * 10, 300);
        }
        let st = lock(&s.inner.state);
        assert!(
            st.last_block.is_some_and(|l| l >= 200),
            "{:?}",
            st.last_block
        );
        drop(st);
        let long = wire
            .requests()
            .iter()
            .filter(|r| r.0 >= video && r.1 > BLOCK)
            .count();
        assert!(
            long >= 3,
            "the pictures are read ahead: {:?}",
            wire.requests()
        );
    }

    #[test]
    fn reads_that_start_back_in_the_block_before_stay_in_place() {
        // As FFmpeg reads such a file: each step over refills its buffer
        // from the packet, so a read starts in the block before the one the
        // last read there ended in.
        let (s, _, d) = parallel_source(400 * BLOCK, None, false);
        let check = |at: u64| {
            let mut b = vec![0u8; BLOCK as usize];
            assert_eq!(s.read_at(at, &mut b).unwrap(), b.len());
            assert!(b[..] == d[at as usize..][..b.len()]);
        };
        let (sound, video) = (5 * BLOCK + BLOCK / 2, 200 * BLOCK);
        for step in 0..120u64 {
            check(video + step * BLOCK / 2);
            check(sound + step * 20);
        }
        let st = lock(&s.inner.state);
        assert!(st.jumps <= 4, "{} jumps", st.jumps);
        assert!(
            st.last_block.is_some_and(|l| l >= 200),
            "{:?}",
            st.last_block
        );
    }

    #[test]
    fn a_demuxer_stepping_between_sound_and_pictures_never_hangs() {
        // As the demuxer reads such a file: a quarter block of pictures,
        // then a quarter block from where the sound is, which moves on only
        // a little each time, with the pictures now and then skipping on.
        let (s, wire, d) = parallel_source(3000 * BLOCK, None, false);
        wire.pace_ms.store(1, Ordering::SeqCst);
        let (mut video, mut sound) = (500 * BLOCK, 3 * BLOCK + 300);
        let q = BLOCK / 4;
        for step in 0..2000u64 {
            assert!(read_range(&s, video, video + q) == d[video as usize..][..q as usize]);
            assert!(read_range(&s, sound, sound + q) == d[sound as usize..][..q as usize]);
            video += q + if step % 37 == 0 { 3 * BLOCK } else { 0 };
            sound += 9;
        }
    }

    #[test]
    fn a_block_left_loading_with_nothing_fetching_it_is_fetched_by_its_reader() {
        let (s, _, d) = parallel_source(100 * BLOCK, None, false);
        lock(&s.inner.state).blocks.insert(40, Slot::Loading);
        let at = 40 * BLOCK;
        assert!(read_range(&s, at, at + BLOCK) == d[at as usize..][..BLOCK as usize]);
        assert_eq!(lock(&s.inner.state).rescues, 1, "counted as a rescue");
    }

    #[test]
    fn an_index_at_the_end_is_let_go_once_playback_moves_on() {
        // An MP4 with its index at the end: the start, the index, then the
        // pictures from the start.
        let (s, wire, d) = parallel_source(400 * BLOCK, None, false);
        read_range(&s, 0, 100);
        let end = 398 * BLOCK;
        assert!(read_range(&s, end, end + 2 * BLOCK) == d[end as usize..][..2 * BLOCK as usize]);
        let asked_at_end = |w: &Wire| w.requests().iter().filter(|r| r.0 >= end).count();
        let before = asked_at_end(&wire);
        assert!(read_range(&s, 0, 40 * BLOCK) == d[..40 * BLOCK as usize]);
        let st = lock(&s.inner.state);
        assert!(st.aside.is_none(), "the index is let go: {:?}", st.aside);
        assert!(st.held.iter().all(|i| *i > 30), "{:?}", st.held);
        drop(st);
        assert_eq!(
            asked_at_end(&wire),
            before,
            "nothing more is fetched at the end"
        );
    }

    #[test]
    fn a_skip_lets_go_of_the_sound_and_learns_it_again_where_it_lands() {
        let (s, _, d) = parallel_source(800 * BLOCK, None, false);
        let check = |at: u64, len: u64| {
            assert!(read_range(&s, at, at + len) == d[at as usize..][..len as usize]);
        };
        let (sound, video) = (5 * BLOCK, 200 * BLOCK);
        for step in 0..40u64 {
            check(video + step * BLOCK / 2, BLOCK);
            check(sound + step * 20, 300);
        }
        assert_eq!(lock(&s.inner.state).aside, Some(5));
        // A skip: the pictures and the sound both move on.
        let (sound, video) = (60 * BLOCK, 600 * BLOCK);
        check(video, BLOCK);
        {
            let st = lock(&s.inner.state);
            assert!(st.aside.is_none(), "the old sound is let go");
            assert!(st.held.iter().all(|i| *i >= 600), "{:?}", st.held);
        }
        for step in 0..40u64 {
            check(sound + step * 20, 300);
            check(video + (step + 1) * BLOCK / 2, BLOCK);
        }
        let st = lock(&s.inner.state);
        assert_eq!(st.aside, Some(60));
        assert!(
            st.last_block.is_some_and(|l| l >= 600),
            "{:?}",
            st.last_block
        );
        assert!(st.held.iter().all(|i| *i >= 600), "{:?}", st.held);
    }

    #[test]
    fn a_skip_while_playing_still_moves_the_read_ahead() {
        let (s, _, d) = parallel_source(400 * BLOCK, None, false);
        read_range(&s, 0, 30 * BLOCK);
        let far = 300 * BLOCK;
        assert!(read_range(&s, far, far + 20 * BLOCK) == d[far as usize..][..20 * BLOCK as usize]);
        let st = lock(&s.inner.state);
        assert_eq!(st.last_block, Some(319));
        assert!(st.aside.is_none() && st.left.is_none());
    }

    #[test]
    fn parallel_downloads_are_off_unless_chosen() {
        assert_eq!(CacheOptions::default().parallel_requests, 1);
        assert_eq!(CacheOptions::for_downloads(false), CacheOptions::default());
        assert!(CacheOptions::for_downloads(true).parallel_requests > 1);
    }

    /// A source with no long requests that takes several at once (SMB), not
    /// playing yet.
    fn overlapping(bytes: u64) -> (CachedSource<Long>, Arc<Wire>, Arc<Vec<u8>>) {
        let d = Arc::new(data(bytes as usize));
        let wire = new_wire();
        let fetcher = Long {
            data: d.clone(),
            wire: wire.clone(),
            cap: None,
            long: false,
            refuse_long: true,
        };
        let options = CacheOptions {
            block_size: BLOCK as usize,
            ..CacheOptions::overlapping()
        };
        (CachedSource::new(fetcher, &options), wire, d)
    }

    fn overlapping_source(bytes: u64) -> LongParts {
        let (s, wire, d) = overlapping(bytes);
        (playing(s), wire, d)
    }

    #[test]
    fn overlapping_requests_bring_every_byte_once_up_to_four_blocks_at_once() {
        let (s, wire, d) = overlapping_source(200 * BLOCK);
        wire.pace_ms.store(1, Ordering::SeqCst);
        assert!(read_range(&s, 0, 200 * BLOCK) == *d);
        let peak = wire.peak.load(Ordering::SeqCst);
        assert!((3..=5).contains(&peak), "{peak} at once");
        let mut requests = wire.requests();
        requests.sort_unstable();
        let once: Vec<_> = (0..200).map(|b| (b * BLOCK, BLOCK)).collect();
        assert!(requests == once, "{requests:?}");
        assert_eq!(s.stats().long_requests, 0);
    }

    #[test]
    fn a_thumbnail_is_read_one_block_at_a_time_and_no_further_than_it_needs() {
        let (s, wire, d) = overlapping(200 * BLOCK);
        let s = Arc::new(s);
        wire.pace_ms.store(1, Ordering::SeqCst);
        for at in [0, 100, 50] {
            let (from, to) = (at * BLOCK, (at + 12) * BLOCK);
            assert!(read_range(&s, from, to) == d[from as usize..to as usize]);
        }
        let_it_settle();
        assert!(wire.peak.load(Ordering::SeqCst) <= 2);
        let requests = wire.requests().len();
        assert!(requests <= 3 * 13, "{requests} blocks for 36");
    }

    #[test]
    fn overlapping_requests_start_once_playing_and_soon_after_a_skip() {
        let (s, wire, d) = overlapping_source(200 * BLOCK);
        assert!(read_range(&s, 0, 3 * BLOCK) == d[..3 * BLOCK as usize]);
        let_it_settle();
        let requests = wire.requests();
        assert!(requests.len() <= 4, "opening: {requests:?}");
        read_range(&s, 3 * BLOCK, 20 * BLOCK);
        let (far, to) = (150 * BLOCK, 154 * BLOCK + 100);
        assert!(read_range(&s, far, to) == d[far as usize..to as usize]);
        wait_until("what follows the skip is fetched", || {
            let requests = wire.requests();
            (155..=158).all(|b| requests.contains(&(b * BLOCK, BLOCK)))
        });
    }

    #[test]
    fn overlapping_requests_follow_the_pictures_past_sound_stored_apart() {
        let (s, wire, d) = overlapping_source(400 * BLOCK);
        wire.pace_ms.store(1, Ordering::SeqCst);
        let (video, sound) = (200 * BLOCK, 5 * BLOCK);
        let mut buf = [0u8; 300];
        for step in 0..60u64 {
            let at = video + step * BLOCK;
            assert!(read_range(&s, at, at + BLOCK) == d[at as usize..(at + BLOCK) as usize]);
            let a = sound + step * 200;
            assert_eq!(s.read_at(a, &mut buf).unwrap(), buf.len());
            assert!(buf[..] == d[a as usize..a as usize + buf.len()]);
        }
        let jumps = lock(&s.inner.state).jumps;
        assert!(jumps <= 3, "{jumps} jumps");
        let peak = wire.peak.load(Ordering::SeqCst);
        assert!(peak >= 3, "{peak} at once");
    }

    #[test]
    fn with_parallel_on_opening_stays_one_block_at_a_time() {
        let (s, wire, d) = parallel_source(200 * BLOCK, None, false);
        assert!(read_range(&s, 0, 3 * BLOCK) == d[..3 * BLOCK as usize]);
        let_it_settle();
        let requests = wire.requests();
        assert!(requests.iter().all(|r| r.1 == BLOCK), "{requests:?}");
        assert!(requests.len() <= 4, "{requests:?}");
        assert_eq!(s.stats().long_requests, 0);
        assert!(wire.peak.load(Ordering::SeqCst) <= 2);
    }

    #[test]
    fn with_parallel_on_a_jump_before_playing_stays_one_block_at_a_time() {
        let (s, wire, _) = parallel_source(200 * BLOCK, None, false);
        read_range(&s, 0, 3 * BLOCK);
        read_range(&s, 100 * BLOCK, 103 * BLOCK);
        let_it_settle();
        let requests = wire.requests();
        assert!(requests.iter().all(|r| r.1 == BLOCK), "{requests:?}");
        assert!(wire.peak.load(Ordering::SeqCst) <= 2);
    }

    #[test]
    fn parallel_downloads_read_every_byte_up_to_four_at_once() {
        let (s, wire, d) = parallel_source(200 * BLOCK, None, false);
        wire.pace_ms.store(1, Ordering::SeqCst);
        assert!(read_range(&s, 0, 200 * BLOCK) == *d);
        let peak = wire.peak.load(Ordering::SeqCst);
        assert!((3..=5).contains(&peak), "{peak} at once");
        let requests = wire.requests();
        assert!(
            requests.iter().all(|r| r.1 <= PARALLEL_BLOCKS * BLOCK),
            "{requests:?}"
        );
        assert!(s.stats().long_requests > 0);
    }

    #[test]
    fn a_skip_goes_parallel_once_it_reads_on() {
        let (s, wire, d) = parallel_source(200 * BLOCK, None, false);
        read_range(&s, 0, 20 * BLOCK);
        let (far, to) = (150 * BLOCK, 154 * BLOCK + 100);
        assert!(read_range(&s, far, to) == d[far as usize..to as usize]);
        wait_until("what follows the skip is fetched", || {
            let requests = wire.requests();
            (155..=158).all(|b| {
                requests
                    .iter()
                    .any(|r| (r.0..r.0 + r.1).contains(&(b * BLOCK)))
            })
        });
    }

    #[test]
    fn looking_for_a_place_in_a_file_without_an_index_reads_little_ahead() {
        for (s, wire, d) in [
            parallel_source(400 * BLOCK, None, false),
            overlapping_source(400 * BLOCK),
        ] {
            read_range(&s, 0, 20 * BLOCK);
            let_it_settle();
            let before = wire.requests().len();
            // Every other read runs on into the next block.
            let places = [200, 100, 300, 150, 250, 225, 240, 230];
            for (i, b) in places.into_iter().enumerate() {
                let at = b * BLOCK + if i % 2 == 0 { 7 } else { BLOCK - 400 };
                assert!(read_range(&s, at, at + 900) == d[at as usize..at as usize + 900]);
                let_it_settle();
            }
            let requests = wire.requests()[before..].to_vec();
            assert!(requests.iter().all(|r| r.1 == BLOCK), "{requests:?}");
            assert!(requests.len() <= 2 * places.len(), "{requests:?}");
        }
    }

    #[test]
    fn a_jump_never_waits_on_parallel_requests() {
        let (s, wire, d) = parallel_source(200 * BLOCK, None, false);
        wire.hold_at(25 * BLOCK);
        read_range(&s, 0, 25 * BLOCK);
        wait_until("a request waits on the server", || {
            lock(&s.inner.state).in_flight > 0 && wire.active.load(Ordering::SeqCst) > 0
        });
        let far = 150 * BLOCK;
        assert!(read_range(&s, far, far + 100) == d[far as usize..far as usize + 100]);
        let held = 26 * BLOCK;
        assert!(read_range(&s, held, held + 100) == d[held as usize..held as usize + 100]);
        wire.hold_at(u64::MAX);
        wait_until("the old requests end", || {
            lock(&s.inner.state).in_flight == 0
        });
    }

    #[test]
    fn a_paused_reader_holds_no_more_than_the_parallel_cache() {
        let (s, wire, d) = parallel_source(120 * BLOCK, None, false);
        read_range(&s, 0, 30 * BLOCK);
        let_it_settle();
        let sent = wire.sent.load(Ordering::SeqCst) as u64;
        assert!(
            sent <= 46 * BLOCK,
            "{sent} bytes while the reader is on block 29"
        );
        let st = lock(&s.inner.state);
        assert_eq!(st.in_flight, 0, "stops at the edge of the cache");
        let ready = st
            .blocks
            .values()
            .filter(|b| matches!(b, Slot::Ready { .. }))
            .count();
        assert!(ready <= s.inner.max_blocks, "{ready} blocks in memory");
        drop(st);
        assert!(read_range(&s, 30 * BLOCK, 120 * BLOCK) == d[30 * BLOCK as usize..]);
    }

    #[test]
    fn failing_parallel_requests_back_off_and_every_byte_still_arrives() {
        let (s, _, d) = parallel_source(60 * BLOCK, None, true);
        assert!(read_range(&s, 0, 60 * BLOCK) == *d);
        assert_eq!(lock(&s.inner.state).longest, 1, "back to single blocks");

        for error in [true, false] {
            let (s, wire, d) = parallel_source(120 * BLOCK, None, false);
            *lock(&wire.break_at) = Some((11 * BLOCK + 100, error));
            assert!(
                read_range(&s, 0, 120 * BLOCK) == *d,
                "short data taken as the file's"
            );
        }
    }

    #[test]
    fn a_capped_server_is_read_in_full_with_parallel_on() {
        let (s, wire, d) = parallel_source(100 * BLOCK, Some(3 * BLOCK + 100), false);
        assert!(read_range(&s, 0, 100 * BLOCK) == *d);
        let requests = wire.requests();
        let last = requests.iter().rev().take(5);
        assert!(last.clone().all(|r| r.1 <= 3 * BLOCK), "{requests:?}");

        let (s, _, d) = parallel_source(100 * BLOCK, Some(1024), false);
        assert!(read_range(&s, 0, 100 * BLOCK) == *d);
        assert_eq!(lock(&s.inner.state).longest, 1);
    }

    #[test]
    fn a_short_last_block_with_parallel_on_is_the_end_of_the_file() {
        let bytes = 100 * BLOCK + 700;
        let (s, _, d) = parallel_source(bytes, None, false);
        assert!(read_range(&s, 0, bytes) == *d);
        let mut buf = [0u8; 16];
        assert_eq!(s.read_at(bytes, &mut buf).unwrap(), 0);
    }

    #[test]
    fn a_full_cache_doesnt_shrink_parallel_requests() {
        let (s, wire, d) = parallel_source(120 * BLOCK, None, false);
        read_range(&s, 0, 20 * BLOCK);
        let before = {
            let_it_settle();
            wire.requests().len()
        };
        // A reader slower than the requests, as during playback.
        for block in 20..100 {
            let at = block * BLOCK;
            assert!(read_range(&s, at, at + BLOCK) == d[at as usize..(at + BLOCK) as usize]);
            std::thread::sleep(Duration::from_millis(2));
        }
        let requests = wire.requests();
        assert!(
            requests[before..]
                .iter()
                .all(|r| r.1 == PARALLEL_BLOCKS * BLOCK),
            "{:?}",
            &requests[before..]
        );
    }

    #[test]
    fn the_counters_say_what_arrived_what_failed_and_what_a_skip_waited_for() {
        let (s, wire, _) = long_with(100 * BLOCK, None, true, false);
        let net = s.net().unwrap();
        read_range(&s, 0, 20 * BLOCK);
        assert!(net.bytes.load(Ordering::Relaxed) >= 20 * BLOCK);
        assert_eq!(net.retries.load(Ordering::Relaxed), 0);
        assert_eq!(net.first_read(), None, "only a skip is timed");

        net.expect_first_read();
        read_range(&s, 20 * BLOCK, 21 * BLOCK);
        assert_eq!(net.first_read(), None, "reading on isn't the skip's read");
        read_range(&s, 50 * BLOCK, 51 * BLOCK);
        assert!(net.first_read().is_some());

        *lock(&wire.break_at) = Some((60 * BLOCK + 100, true));
        read_range(&s, 51 * BLOCK, 90 * BLOCK);
        wait_until("the broken request is counted", || {
            net.retries.load(Ordering::Relaxed) > 0
        });
    }

    #[test]
    fn closing_never_waits_for_parallel_requests() {
        let (s, wire, _) = parallel_source(200 * BLOCK, None, false);
        wire.hold_at(25 * BLOCK);
        read_range(&s, 0, 20 * BLOCK);
        let_it_settle();
        let s = only_owner(s);
        let weak = Arc::downgrade(&s.inner);
        let t = Instant::now();
        drop(s);
        assert!(
            t.elapsed() < Duration::from_millis(100),
            "{:?}",
            t.elapsed()
        );
        wire.hold_at(u64::MAX);
        wait_until("the requests end", || weak.upgrade().is_none());
    }
}
