//! The decoded pictures: lent to the player in their buffers, or copied out.

use super::device::{err, ioctl};
use super::{Capture, Dequeued, Layout, STALL, V4l2Decoder};
use crate::v4l2::buffers::{MAX_BROKEN_PICTURES, MAX_UNANSWERED, stalled};
use crate::v4l2::sys::*;
use crate::v4l2::timestamps::Timestamps;
use crate::{Error, Result};
use fp_ffmpeg_sys as ff;
use std::os::fd::AsRawFd;
use std::time::Instant;

impl V4l2Decoder {
    /// Queues the lent buffers whose frames were dropped since.
    pub(super) fn take_returns(&mut self) -> Result<()> {
        let back = std::mem::take(
            &mut *self
                .returns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for (set, index) in back {
            let i = index as usize;
            let ours = self.cap.as_mut().is_some_and(|c| {
                let ours = c.set == set && c.lent.get(i) == Some(&true);
                if ours {
                    c.lent[i] = false;
                }
                ours
            });
            if ours {
                self.queue_capture(index)?;
            }
        }
        Ok(())
    }

    /// Hands the picture in CAPTURE buffer `index` over as a shared
    /// frame, the buffer lent until the frame is dropped.
    pub(crate) fn lend(
        &mut self,
        index: u32,
        frame: *mut ff::AVFrame,
        pts: i64,
        duration: i64,
    ) -> Result<()> {
        let Some(cap) = self.cap.as_mut() else {
            return Err(Error::Unsupported("V4L2: no capture buffers".into()));
        };
        let i = index as usize;
        let (Some(export), Some(mapping)) = (cap.exports.get(i), cap.bufs.get(i)) else {
            return Err(Error::Unsupported("V4L2: no such capture buffer".into()));
        };
        if cap.layout.end() > mapping.len {
            return Err(Error::Unsupported(
                "V4L2: picture exceeds its buffer".into(),
            ));
        }
        let (layout, stride, rows, uv_offset) = match cap.layout {
            Layout::Nv12(l) => (
                crate::PixelLayout::Nv12,
                l.stride,
                (l.uv_offset / l.stride) as u32,
                l.uv_offset,
            ),
            Layout::Q10c(l) => (crate::PixelLayout::Q10c, l.stride, l.rows, l.uv_offset),
        };
        let picture = crate::SharedPicture {
            fd: export.fd.as_raw_fd(),
            len: mapping.len,
            stride: stride as u32,
            rows,
            uv_offset,
            buffer: export.id,
            set: cap.set,
            #[cfg(target_arch = "x86_64")]
            image: 0,
        };
        let (export, returns, set) = (export.clone(), self.returns.clone(), cap.set);
        let release = move || {
            // The descriptor stays open until here.
            drop(export);
            returns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((set, index));
        };
        cap.lent[i] = true;
        let lent = Box::new(crate::frame::Lent {
            picture,
            layout,
            release: Some(Box::new(release)),
        });
        // SAFETY: frame is a valid AVFrame we refill; set_shared takes
        // over `lent`, giving the buffer back if it fails.
        unsafe {
            ff::av_frame_unref(frame);
            let f = &mut *frame;
            crate::frame::set_shared(f, lent, cap.layout.visible())?;
            f.pts = pts;
            f.best_effort_timestamp = pts;
            f.duration = duration;
            (f.color_range, f.colorspace, f.color_trc, f.color_primaries) = self.color;
        }
        Ok(())
    }

    pub(super) fn queue_capture(&self, index: u32) -> Result<()> {
        let Some(cap) = &self.cap else {
            return Ok(());
        };
        let mut planes = [Plane {
            length: cap.bufs[index as usize].len as u32,
            ..Default::default()
        }];
        let mut b = Buffer::new(BUF_TYPE_CAPTURE_MPLANE, index, &mut planes);
        ioctl(&self.fd, VIDIOC_QBUF, &mut b).map_err(|e| err("QBUF capture", e))
    }

    pub(super) fn dequeue_capture(&self) -> Result<Option<Dequeued>> {
        if self.cap.is_none() {
            return Ok(None);
        }
        let mut planes = [Plane::default(); 1];
        let mut b = Buffer::new(BUF_TYPE_CAPTURE_MPLANE, 0, &mut planes);
        match ioctl(&self.fd, VIDIOC_DQBUF, &mut b) {
            Ok(()) => Ok(Some(Dequeued {
                index: b.index,
                id: Timestamps::from_timeval(b.timestamp[0], b.timestamp[1]),
                bytesused: planes[0].bytesused as usize,
                flags: b.flags,
            })),
            Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => Ok(None),
            // After LAST, until decoding resumes.
            Err(e) if e.raw_os_error() == Some(libc::EPIPE) => Ok(None),
            Err(e) => Err(err("DQBUF capture", e)),
        }
    }

    /// Copies a decoded picture into a pooled `AVFrame`: NV12 with its
    /// two planes stacked, or the whole Q10C buffer.
    fn export(
        &mut self,
        index: u32,
        frame: *mut ff::AVFrame,
        pts: i64,
        duration: i64,
    ) -> Result<()> {
        let Some(cap) = &self.cap else {
            return Err(Error::Unsupported("V4L2: no capture buffers".into()));
        };
        let layout = cap.layout;
        let src = &cap.bufs[index as usize];
        if layout.end() > src.len {
            return Err(Error::Unsupported(
                "V4L2: picture exceeds its buffer".into(),
            ));
        }
        let size = match layout {
            Layout::Nv12(l) => l.copy_size(),
            Layout::Q10c(l) => l.size,
        };
        // SAFETY: pool buffers hold `size` bytes; the source mapping holds
        // layout.end() bytes; frame is a valid AVFrame we refill.
        unsafe {
            if self.pool.is_null() || self.pool_size != size {
                ff::av_buffer_pool_uninit(&mut self.pool);
                self.pool = ff::av_buffer_pool_init(size + 64, None);
                self.pool_size = size;
            }
            let buf = ff::av_buffer_pool_get(self.pool);
            if buf.is_null() {
                return Err(Error::HardwareMemory(
                    "V4L2: out of memory for a frame".into(),
                ));
            }
            let dst = (*buf).data;
            ff::av_frame_unref(frame);
            let f = &mut *frame;
            match layout {
                Layout::Nv12(l) => {
                    let y_len = l.stride * l.height as usize;
                    let uv_len = l.stride * l.height.div_ceil(2) as usize;
                    std::ptr::copy_nonoverlapping(src.ptr, dst, y_len);
                    std::ptr::copy_nonoverlapping(src.ptr.add(l.uv_offset), dst.add(y_len), uv_len);
                    f.buf[0] = buf;
                    f.data[0] = dst;
                    f.data[1] = dst.add(y_len);
                    f.linesize[0] = l.stride as i32;
                    f.linesize[1] = l.stride as i32;
                    f.format = ff::AV_PIX_FMT_NV12;
                    f.width = l.width as i32;
                    f.height = l.height as i32;
                }
                Layout::Q10c(l) => {
                    std::ptr::copy_nonoverlapping(src.ptr, dst, l.size);
                    // The pool's buffers are 64 bytes longer.
                    (*buf).size = l.size;
                    crate::frame::set_q10c(
                        f,
                        buf,
                        l.stride as u32,
                        l.rows,
                        l.uv_offset,
                        (l.width, l.height),
                    );
                }
            }
            f.pts = pts;
            f.best_effort_timestamp = pts;
            f.duration = duration;
            (f.color_range, f.colorspace, f.color_trc, f.color_primaries) = self.color;
        }
        Ok(())
    }

    /// Receives a frame. `Ok(None)`: send more input. `Ok(Some(false))`:
    /// fully drained after end of stream. Pictures `keep` refuses (by
    /// pts and duration) go back to the decoder without being copied.
    pub(crate) fn receive(
        &mut self,
        frame: *mut ff::AVFrame,
        keep: impl Fn(i64, i64) -> bool,
    ) -> Result<Option<bool>> {
        let mut idle_since: Option<Instant> = None;
        loop {
            if self.finished {
                return Ok(Some(false));
            }
            if self.last_seen {
                // The LAST buffer (its picture, if any, went out already).
                self.last_seen = false;
                // Pick up a source change signalled with it.
                self.dequeue_events()?;
                if self.stop_sent && !self.drc_pending {
                    self.finished = true;
                    return Ok(Some(false));
                }
                self.change_resolution()?;
                continue;
            }
            self.take_returns()?;
            self.pump_output()?;
            self.dequeue_events()?;
            if let Some(d) = self.dequeue_capture()? {
                idle_since = None;
                self.unanswered = 0;
                let last = d.flags & BUF_FLAG_LAST != 0;
                // Broken pictures keep coming, so the stall check never
                // fires: count them, but not the primer's or those from
                // before a seek.
                if self.ts.get(d.id).is_some() {
                    if d.flags & BUF_FLAG_ERROR != 0 {
                        self.broken_in_a_row += 1;
                    } else if d.bytesused > 0 {
                        self.broken_in_a_row = 0;
                    }
                }
                let timing = self.ts.get(d.id).filter(|&(pts, duration)| {
                    d.bytesused > 0
                        && d.flags & BUF_FLAG_ERROR == 0
                        && self
                            .pts_floor
                            .is_none_or(|floor| pts == ff::AV_NOPTS_VALUE || pts >= floor)
                        && keep(pts, duration)
                });
                // Lent with its frame while the driver keeps enough
                // queued; else copied out, as when frames aren't shared.
                // Never the LAST buffer, which is held.
                let lend = timing.is_some()
                    && !last
                    && crate::decode::shared_frames()
                    && self.cap.as_ref().is_some_and(Capture::can_lend);
                let result = timing.map(|(pts, dur)| {
                    if lend {
                        self.lend(d.index, frame, pts, dur)
                    } else {
                        self.export(d.index, frame, pts, dur)
                    }
                });
                if last {
                    // Held until decoding resumes.
                    if let Some(c) = self.cap.as_mut() {
                        c.held = Some(d.index);
                    }
                    self.last_seen = true;
                } else if !self
                    .cap
                    .as_ref()
                    .is_some_and(|c| c.lent.get(d.index as usize) == Some(&true))
                {
                    // Copied, or a lend that failed before the buffer
                    // went out.
                    self.queue_capture(d.index)?;
                }
                if self.pictures_broken() {
                    return Err(Error::Unsupported(format!(
                        "V4L2 decoder flagged {MAX_BROKEN_PICTURES} pictures in a row as broken"
                    )));
                }
                match result {
                    Some(r) => {
                        r?;
                        self.frames += 1;
                        self.shared_frames += lend as u64;
                        return Ok(Some(true));
                    }
                    None => continue,
                }
            }
            // Nothing decoded yet. Return for more input unless the
            // bitstream queue is full, we are draining, or the decoder
            // took plenty and gave nothing back.
            let waiting = !self.pending.is_empty()
                || self.eos_input
                || self.drc_pending
                || self.unanswered >= MAX_UNANSWERED;
            if !waiting {
                return Ok(None);
            }
            if self.interrupted() {
                return Ok(None);
            }
            let since = *idle_since.get_or_insert_with(Instant::now);
            if since.elapsed() > STALL {
                if self.eos_input {
                    log::warn!("V4L2: no end-of-stream marker from the decoder");
                    self.finished = true;
                    return Ok(Some(false));
                }
                self.stalled = true;
                return Err(stalled(
                    STALL.as_secs(),
                    self.pending.len(),
                    self.unanswered,
                    (
                        self.out_bufs.len() - self.out_free.len(),
                        self.out_bufs.len(),
                    ),
                    self.cap
                        .as_ref()
                        .map(|c| (c.bufs.len(), c.lent(), c.held.is_some(), c.keep)),
                ));
            }
            self.wait(50);
        }
    }
}
