//! An FFmpeg `AVIOContext` that reads from a [`ByteSource`].

use crate::{Error, Result};
use fp_core::ByteSource;
use fp_ffmpeg_sys as ff;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const BUFFER_SIZE: usize = 256 * 1024;
const SEEK_SET: c_int = 0;
const SEEK_CUR: c_int = 1;
const SEEK_END: c_int = 2;

struct State {
    src: Arc<dyn ByteSource>,
    pos: u64,
    interrupt: Arc<AtomicBool>,
}

/// Owns an `AVIOContext` and the Rust state behind it.
pub struct IoContext {
    ctx: *mut ff::AVIOContext,
    state: *mut State,
}

// SAFETY: the context is only used by one thread at a time (the demuxer that
// owns it); the ByteSource behind it is Send + Sync.
unsafe impl Send for IoContext {}

impl IoContext {
    pub fn new(src: Arc<dyn ByteSource>, interrupt: Arc<AtomicBool>) -> Result<IoContext> {
        let streamed = src.streamed();
        let state = Box::into_raw(Box::new(State {
            src,
            pos: 0,
            interrupt,
        }));
        // SAFETY: buffer ownership passes to the AVIOContext, freed in Drop.
        unsafe {
            let buf = ff::av_malloc(BUFFER_SIZE) as *mut u8;
            if buf.is_null() {
                drop(Box::from_raw(state));
                return Err(Error::Unsupported("out of memory".into()));
            }
            let ctx = ff::avio_alloc_context(
                buf,
                BUFFER_SIZE as c_int,
                0,
                state as *mut c_void,
                Some(read_cb),
                None,
                Some(seek_cb),
            );
            if ctx.is_null() {
                ff::av_free(buf as *mut c_void);
                drop(Box::from_raw(state));
                return Err(Error::Unsupported("avio_alloc_context failed".into()));
            }
            if streamed {
                (*ctx).seekable = 0;
            }
            Ok(IoContext { ctx, state })
        }
    }

    /// Hands the context to FFmpeg, which gives it back to [`close_piece`].
    fn into_raw(self) -> *mut ff::AVIOContext {
        std::mem::ManuallyDrop::new(self).ctx
    }

    pub fn as_ptr(&self) -> *mut ff::AVIOContext {
        self.ctx
    }

    /// The source this context reads.
    pub(crate) fn source(&self) -> Arc<dyn ByteSource> {
        // SAFETY: the state lives until Drop. FFmpeg's callbacks only borrow
        // it during calls into the demuxer, and the demuxer's thread is here.
        unsafe { (*self.state).src.clone() }
    }
}

impl Drop for IoContext {
    fn drop(&mut self) {
        // SAFETY: ctx and state were created in new() and are freed once.
        unsafe {
            if !self.ctx.is_null() {
                ff::av_freep(&mut (*self.ctx).buffer as *mut *mut u8 as *mut c_void);
                ff::avio_context_free(&mut self.ctx);
            }
            drop(Box::from_raw(self.state));
        }
    }
}

/// What opens the pieces of a stream that comes in pieces, as FFmpeg's `hls`
/// demuxer asks for them: the format context's `opaque`.
pub(crate) struct PieceOpener {
    pub(crate) playlist: Arc<dyn ByteSource>,
    pub(crate) interrupt: Arc<AtomicBool>,
}

impl PieceOpener {
    fn open(&self, name: &CStr) -> std::result::Result<IoContext, c_int> {
        let name = name.to_string_lossy();
        let pieces = self.playlist.pieces().ok_or(ff::averror(38))?; // ENOSYS
        let piece = pieces
            .open(&name, self.interrupt.clone())
            .inspect_err(|e| log::warn!("opening {name}: {e}"))
            .map_err(|_| ff::averror(5))?; // EIO
        IoContext::new(piece, self.interrupt.clone()).map_err(|_| ff::averror(12)) // ENOMEM
    }
}

/// `AVFormatContext::io_open` of a stream in pieces.
pub(crate) unsafe extern "C" fn open_piece(
    s: *mut ff::AVFormatContext,
    pb: *mut *mut ff::AVIOContext,
    url: *const c_char,
    _flags: c_int,
    _options: *mut *mut ff::AVDictionary,
) -> c_int {
    // SAFETY: `opaque` is the PieceOpener the input keeps until it closes the
    // context, and FFmpeg passes a string and where to put the result.
    unsafe {
        let opener = &*((*s).opaque as *const PieceOpener);
        match opener.open(CStr::from_ptr(url)) {
            Ok(io) => {
                *pb = io.into_raw();
                0
            }
            Err(code) => code,
        }
    }
}

/// `AVFormatContext::io_close2` of a stream in pieces.
pub(crate) unsafe extern "C" fn close_piece(
    _: *mut ff::AVFormatContext,
    pb: *mut ff::AVIOContext,
) -> c_int {
    // SAFETY: FFmpeg gives back a context `open_piece` made, once.
    drop(unsafe {
        IoContext {
            ctx: pb,
            state: (*pb).opaque as *mut State,
        }
    });
    0
}

unsafe extern "C" fn read_cb(opaque: *mut c_void, buf: *mut u8, size: c_int) -> c_int {
    // SAFETY: opaque is the State pointer passed to avio_alloc_context.
    let st = unsafe { &mut *(opaque as *mut State) };
    if st.interrupt.load(Ordering::Relaxed) {
        return ff::AVERROR_EXIT_;
    }
    // SAFETY: FFmpeg gives us a writable buffer of `size` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(buf, size.max(0) as usize) };
    match st.src.read_at(st.pos, out) {
        Ok(0) => ff::AVERROR_EOF_,
        Ok(n) => {
            st.pos += n as u64;
            n as c_int
        }
        Err(_) if st.interrupt.load(Ordering::Relaxed) => ff::AVERROR_EXIT_,
        Err(e) => {
            log::warn!("read {} at {}: {e}", st.src.describe(), st.pos);
            ff::averror(5) // EIO
        }
    }
}

unsafe extern "C" fn seek_cb(opaque: *mut c_void, offset: i64, whence: c_int) -> i64 {
    // SAFETY: opaque is our State pointer.
    let st = unsafe { &mut *(opaque as *mut State) };
    let size = st.src.size();
    if whence & ff::AVSEEK_SIZE as c_int != 0 {
        return size.map(|s| s as i64).unwrap_or(-1);
    }
    let base = match whence & !(ff::AVSEEK_FORCE as c_int) {
        SEEK_SET => 0i64,
        SEEK_CUR => st.pos as i64,
        SEEK_END => match size {
            Some(s) => s as i64,
            None => return -1,
        },
        _ => return -1,
    };
    let target = base.saturating_add(offset);
    if target < 0 {
        return -1;
    }
    st.pos = target as u64;
    target
}
