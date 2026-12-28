//! The CAPTURE queue: allocating the buffers pictures are decoded into, and
//! reusing them when the stream's size changes.

use super::device::{err, fourcc_str, ioctl};
use super::{Capture, Export, Layout, Mapping, NEXT_SHARED, Q10C, V4l2Decoder};
use crate::v4l2::buffers::{AddStop, AddedCount, CaptureCount, CaptureNeeds, MAX_LENT, shareable};
use crate::v4l2::driver::adds_after_streamon;
use crate::v4l2::layout::{Nv12Layout, Q10cLayout, can_reuse_capture};
use crate::v4l2::sys::*;
use crate::{Error, Result};
use fp_ffmpeg_sys as ff;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// The wait before the second try at adding the first CAPTURE
/// buffer after `STREAMON` ([`AddedCount`]), when the first found no
/// memory. On SteamOS 0.5.10 the first adds succeeded on the first try
/// or after very few, tries made about 9 ms apart (40 failing ones took
/// 0.37 s): this is about ten of those, and a video's start spares it.
const FIRST_ADD_RETRY: Duration = Duration::from_millis(100);

/// How the CAPTURE line starts: the format, `buffers` of them and the
/// bytes they take, and whether they are `shared` with the GPU.
fn capture_line(f: &Format, layout: Layout, buffers: u32, shared: bool) -> String {
    let visible = layout.visible();
    format!(
        "V4L2 capture {} {}x{} (visible {}x{}, stride {}) x{buffers} buffers of {} bytes \
         ({} in all){}",
        fourcc_str(f.pixelformat()),
        f.width(),
        f.height(),
        visible.0,
        visible.1,
        layout.stride(),
        f.sizeimage(0),
        u64::from(buffers) * u64::from(f.sizeimage(0)),
        if shared { ", shared with the GPU" } else { "" }
    )
}

impl V4l2Decoder {
    fn g_fmt_capture(&self) -> Result<Format> {
        let mut f = Format::new(BUF_TYPE_CAPTURE_MPLANE);
        ioctl(&self.fd, VIDIOC_G_FMT, &mut f).map_err(|e| err("G_FMT capture", e))?;
        Ok(f)
    }

    fn min_capture_buffers(&self) -> u32 {
        let mut c = Control {
            id: CID_MIN_BUFFERS_FOR_CAPTURE,
            value: 0,
        };
        match ioctl(&self.fd, VIDIOC_G_CTRL, &mut c) {
            Ok(()) if c.value > 0 => c.value as u32,
            _ => 1,
        }
    }

    /// The visible size of CAPTURE format `f` (COMPOSE), else its size.
    pub(super) fn visible(&self, f: &Format) -> (u32, u32) {
        let mut s = Selection {
            type_: BUF_TYPE_CAPTURE,
            target: SEL_TGT_COMPOSE,
            ..Default::default()
        };
        match ioctl(&self.fd, VIDIOC_G_SELECTION, &mut s) {
            Ok(()) if s.width > 0 && s.height > 0 => (s.width, s.height),
            _ => (f.width(), f.height()),
        }
    }

    /// What the decoder keeps of CAPTURE buffers for format `f`.
    fn capture_needs(&self, f: &Format) -> CaptureNeeds {
        CaptureNeeds {
            codec: self.codec,
            control: self.min_capture_buffers(),
            dpb: self.dpb,
            references: self.pixelformat == Q10C,
            size: self.visible(f),
        }
    }

    /// The CAPTURE layout for format `f` (visible size from COMPOSE).
    pub(super) fn layout(&self, f: &Format) -> Result<Layout> {
        if f.pixelformat() != self.pixelformat || f.num_planes() != 1 {
            return Err(Error::Unsupported(format!(
                "V4L2 capture format {} with {} planes",
                fourcc_str(f.pixelformat()),
                f.num_planes()
            )));
        }
        let visible = self.visible(f);
        let (stride, size) = (f.bytesperline(0) as usize, f.sizeimage(0) as usize);
        let layout = if self.pixelformat == Q10C {
            Q10cLayout::new((f.width(), f.height()), stride, size, visible).map(Layout::Q10c)
        } else {
            Nv12Layout::new(stride, f.height(), visible, size).map(Layout::Nv12)
        };
        layout.ok_or_else(|| {
            Error::Unsupported(format!(
                "V4L2 capture layout {} {}x{} (visible {}x{}) stride {} size {}",
                fourcc_str(f.pixelformat()),
                f.width(),
                f.height(),
                visible.0,
                visible.1,
                f.bytesperline(0),
                f.sizeimage(0)
            ))
        })
    }

    /// First source change: choose the format, allocate, map and queue
    /// CAPTURE.
    pub(super) fn setup_capture(&mut self) -> Result<()> {
        let mut f = self.g_fmt_capture()?;
        if f.pixelformat() != self.pixelformat {
            f.set_pixelformat(self.pixelformat);
            ioctl(&self.fd, VIDIOC_S_FMT, &mut f).map_err(|e| err("S_FMT capture", e))?;
            f = self.g_fmt_capture()?;
        }
        let layout = self.layout(&f)?;
        let needs = self.capture_needs(&f);
        let share = self.share
            && crate::decode::shared_frames()
            && shareable(
                matches!(layout, Layout::Q10c(_)),
                matches!(
                    self.color.2,
                    ff::AVCOL_TRC_SMPTE2084 | ff::AVCOL_TRC_ARIB_STD_B67
                ),
            );
        let lend = if share { MAX_LENT } else { 0 };
        if adds_after_streamon(self.driver, f.sizeimage(0)) {
            return self.setup_capture_adding(&f, layout, needs, lend);
        }
        let mut asked = CaptureCount::ask(&needs, lend);
        let granted = loop {
            let mut r = RequestBuffers {
                count: asked,
                type_: BUF_TYPE_CAPTURE_MPLANE,
                memory: MEMORY_MMAP,
                ..Default::default()
            };
            match ioctl(&self.fd, VIDIOC_REQBUFS, &mut r) {
                Ok(()) if r.count > 0 => break r.count,
                Ok(()) => {
                    return Err(Error::Unsupported(
                        "V4L2 REQBUFS capture granted 0 buffers".into(),
                    ));
                }
                Err(e) if e.raw_os_error() == Some(libc::ENOMEM) => {
                    let Some(fewer) = CaptureCount::fewer(asked, needs.keep()) else {
                        return Err(err("REQBUFS capture", e));
                    };
                    log::warn!(
                        "V4L2 REQBUFS capture x{asked}: {e}; asking for {fewer}, \
                         fewer pictures lent"
                    );
                    asked = fewer;
                }
                Err(e) => return Err(err("REQBUFS capture", e)),
            }
        };
        // Too few fails here: the buffers go with the device session,
        // which `Decoder::fall_back` closes before opening the next
        // decoder.
        let count = CaptureCount {
            needs,
            lend,
            asked,
            granted,
        }
        .enough()?;
        let mut bufs = Vec::new();
        for i in 0..granted {
            bufs.push(self.map_capture(i).map_err(|(what, e)| err(what, e))?);
        }
        let exports = if share {
            self.export_buffers(granted).unwrap_or_else(|e| {
                log::warn!("V4L2: capture buffers not shared, pictures are copied: {e}");
                Vec::new()
            })
        } else {
            Vec::new()
        };
        let shared = !exports.is_empty();
        self.cap = Some(Capture {
            lent: vec![false; bufs.len()],
            bufs,
            allocated_for: (f.width(), f.height()),
            layout,
            held: None,
            set: NEXT_SHARED.fetch_add(1, Ordering::Relaxed),
            keep: count.keep(),
            exports,
        });
        for i in 0..granted {
            self.queue_capture(i)?;
        }
        let mut t = BUF_TYPE_CAPTURE_MPLANE as i32;
        ioctl(&self.fd, VIDIOC_STREAMON, &mut t).map_err(|e| err("STREAMON capture", e))?;
        let count = CaptureCount {
            lend: if shared { lend } else { 0 },
            ..count
        };
        // Fewer buffers than asked, or more the driver keeps: lending
        // and memory differ from what was planned.
        let level = if granted == asked {
            log::Level::Info
        } else {
            log::Level::Warn
        };
        log::log!(
            level,
            "{}; {count}",
            capture_line(&f, layout, granted, shared)
        );
        Ok(())
    }

    /// CAPTURE set up for buffers over [`SMALL_SLOT`] on the mainline
    /// driver ([`adds_after_streamon`]): `REQBUFS` for the driver's
    /// minimum, those mapped, exported when shared and queued, then
    /// `STREAMON`, then one buffer at a time added
    /// ([`V4l2Decoder::add_capture`]) up to the count wanted, stopping
    /// at the first that fails ([`AddedCount`]). A failed `STREAMON`
    /// leaves the session unusable, so it isn't tried again: its error
    /// ("Cannot allocate memory" when the decoder's room is taken) sends
    /// the video to software, and the player reads "memory" as the
    /// decoder being busy (`slow_decode_notice`).
    ///
    /// [`SMALL_SLOT`]: crate::v4l2::driver::SMALL_SLOT
    fn setup_capture_adding(
        &mut self,
        f: &Format,
        layout: Layout,
        needs: CaptureNeeds,
        lend: u32,
    ) -> Result<()> {
        let mut r = RequestBuffers {
            count: needs.control,
            type_: BUF_TYPE_CAPTURE_MPLANE,
            memory: MEMORY_MMAP,
            ..Default::default()
        };
        ioctl(&self.fd, VIDIOC_REQBUFS, &mut r).map_err(|e| err("REQBUFS capture", e))?;
        if r.count == 0 {
            return Err(Error::Unsupported(
                "V4L2 REQBUFS capture granted 0 buffers".into(),
            ));
        }
        let mut count = AddedCount {
            needs,
            lend,
            started: r.count,
            added: 0,
            stop: AddStop::Wanted,
        };
        let mut bufs = Vec::new();
        for i in 0..count.started {
            bufs.push(self.map_capture(i).map_err(|(what, e)| err(what, e))?);
        }
        let exports = if lend > 0 {
            self.export_buffers(count.started).unwrap_or_else(|e| {
                log::warn!("V4L2: capture buffers not shared, pictures are copied: {e}");
                Vec::new()
            })
        } else {
            Vec::new()
        };
        let shared = !exports.is_empty();
        if !shared {
            count.lend = 0;
        }
        self.cap = Some(Capture {
            lent: vec![false; bufs.len()],
            bufs,
            allocated_for: (f.width(), f.height()),
            layout,
            held: None,
            set: NEXT_SHARED.fetch_add(1, Ordering::Relaxed),
            // Buffers added later change what may be lent, not this.
            keep: count.keep(),
            exports,
        });
        for i in 0..count.started {
            self.queue_capture(i)?;
        }
        let wanted = count.wanted();
        log::info!(
            "V4L2 capture {} {}x{}: STREAMON with {} buffers of {} bytes (driver minimum {}), \
             then up to {} more added",
            fourcc_str(f.pixelformat()),
            f.width(),
            f.height(),
            count.started,
            f.sizeimage(0),
            needs.control,
            wanted.saturating_sub(count.started)
        );
        let mut t = BUF_TYPE_CAPTURE_MPLANE as i32;
        ioctl(&self.fd, VIDIOC_STREAMON, &mut t).map_err(|e| err("STREAMON capture", e))?;
        let mut retried = false;
        while count.buffers() < wanted {
            match self.add_capture(f) {
                Ok(()) => count.added += 1,
                // The adds take the room the first set of working
                // buffers held. Whether that set can still be there at
                // the first add was not seen, so that one gets a second
                // try.
                Err(AddStop::NoMemory) if count.added == 0 && !retried => {
                    retried = true;
                    log::info!(
                        "V4L2 CREATE_BUFS capture: no memory right after STREAMON; trying \
                         once more in {} ms",
                        FIRST_ADD_RETRY.as_millis()
                    );
                    std::thread::sleep(FIRST_ADD_RETRY);
                }
                Err(stop) => {
                    count.stop = stop;
                    break;
                }
            }
        }
        let count = count.enough()?;
        // Fewer buffers than wanted because an add found no memory is
        // how the adds end on this driver for 8K files reordering 3, so
        // that is info like all wanted; only a failed add, a REQBUFS
        // count other than the minimum asked for, or nothing to lend
        // while sharing warns (AddedCount::level).
        log::log!(
            count.level(),
            "{}; {count}",
            capture_line(f, layout, count.buffers(), shared)
        );
        Ok(())
    }

    /// One more CAPTURE buffer after CAPTURE `STREAMON`: made with
    /// `VIDIOC_CREATE_BUFS` for format `f`, mapped, exported when the
    /// others are, and queued. It joins the others only once queued: a
    /// buffer that fails a step is never counted, queued or lent, and
    /// its memory stays allocated, unused, until CAPTURE is freed. So
    /// lending stays all or none, and an add that fails costs only the
    /// buffers it would have lent.
    fn add_capture(&mut self, f: &Format) -> std::result::Result<(), AddStop> {
        let failed = |what: &str, e: std::io::Error| AddStop::Failed(format!("{what}: {e}"));
        let mut c = CreateBuffers::new(1, f);
        match ioctl(&self.fd, VIDIOC_CREATE_BUFS, &mut c) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(libc::ENOMEM) => return Err(AddStop::NoMemory),
            Err(e) => return Err(failed("CREATE_BUFS capture", e)),
        }
        let Some(cap) = self.cap.as_ref() else {
            return Err(AddStop::Failed("no capture buffers".into()));
        };
        let (next, shared) = (cap.bufs.len(), !cap.exports.is_empty());
        // The buffer's index is its place in `Capture`'s lists.
        if c.count == 0 || c.index as usize != next {
            return Err(AddStop::Failed(format!(
                "CREATE_BUFS capture made {} at index {}, wanted 1 at {next}",
                c.count, c.index
            )));
        }
        let mapping = self
            .map_capture(c.index)
            .map_err(|(what, e)| failed(what, e))?;
        let export = if shared {
            Some(
                self.export_buffer(c.index)
                    .map_err(|e| failed("EXPBUF capture", e))?,
            )
        } else {
            None
        };
        let mut planes = [Plane {
            length: mapping.len as u32,
            ..Default::default()
        }];
        let mut b = Buffer::new(BUF_TYPE_CAPTURE_MPLANE, c.index, &mut planes);
        ioctl(&self.fd, VIDIOC_QBUF, &mut b).map_err(|e| failed("QBUF capture", e))?;
        if let Some(cap) = self.cap.as_mut() {
            cap.bufs.push(mapping);
            cap.lent.push(false);
            cap.exports.extend(export);
        }
        Ok(())
    }

    /// CAPTURE buffer `index` mapped (`QUERYBUF`, `mmap`); on failure,
    /// the step that failed and its error.
    fn map_capture(
        &self,
        index: u32,
    ) -> std::result::Result<Mapping, (&'static str, std::io::Error)> {
        let mut planes = [Plane::default(); 1];
        let mut b = Buffer::new(BUF_TYPE_CAPTURE_MPLANE, index, &mut planes);
        ioctl(&self.fd, VIDIOC_QUERYBUF, &mut b).map_err(|e| ("QUERYBUF capture", e))?;
        Mapping::new(
            &self.fd,
            planes[0].length as usize,
            planes[0].m as u32,
            false,
        )
        .map_err(|e| ("mmap capture", e))
    }

    /// Exports the `count` CAPTURE buffers as DMA-BUFs, all or none.
    fn export_buffers(&self, count: u32) -> std::io::Result<Vec<Arc<Export>>> {
        (0..count).map(|index| self.export_buffer(index)).collect()
    }

    /// Exports CAPTURE buffer `index` as a DMA-BUF.
    fn export_buffer(&self, index: u32) -> std::io::Result<Arc<Export>> {
        let mut x = ExportBuffer {
            type_: BUF_TYPE_CAPTURE_MPLANE,
            index,
            flags: (libc::O_RDWR | libc::O_CLOEXEC) as u32,
            ..Default::default()
        };
        ioctl(&self.fd, VIDIOC_EXPBUF, &mut x)?;
        Ok(Arc::new(Export {
            // SAFETY: a new descriptor the driver gave us.
            fd: unsafe { OwnedFd::from_raw_fd(x.fd) },
            id: NEXT_SHARED.fetch_add(1, Ordering::Relaxed),
        }))
    }

    /// Resumes decoding after a LAST buffer (resolution change or drain).
    pub(super) fn resume(&mut self) -> Result<()> {
        let mut c = DecoderCmd {
            cmd: DEC_CMD_START,
            ..Default::default()
        };
        ioctl(&self.fd, VIDIOC_DECODER_CMD, &mut c).map_err(|e| err("START", e))?;
        if let Some(i) = self.cap.as_mut().and_then(|c| c.held.take()) {
            self.queue_capture(i)?;
        }
        Ok(())
    }

    /// The LAST buffer of a resolution change: reuse the buffers when
    /// they fit (no admission check), else reallocate. Either way what
    /// the decoder keeps is counted again, from the new format and the
    /// stream's SPS as it is now.
    pub(super) fn change_resolution(&mut self) -> Result<()> {
        self.drc_pending = false;
        let f = self.g_fmt_capture()?;
        let needs = self.capture_needs(&f);
        // What the decoder keeps, and the fewest buffers to resume on:
        // for buffers set up the mainline driver's way, the stream's
        // reorder count plus one, and at least the driver's minimum.
        let (keep, fewest) = if adds_after_streamon(self.driver, f.sizeimage(0)) {
            let keep = needs.keep_reordered();
            (keep, keep.max(needs.control))
        } else {
            (needs.keep(), needs.keep())
        };
        let (allocated_for, count, smallest, kept, shared) = self
            .cap
            .as_ref()
            .map(|c| {
                (
                    c.allocated_for,
                    c.bufs.len() as u32,
                    c.bufs.iter().map(|m| m.len).min().unwrap_or(0),
                    c.keep,
                    !c.exports.is_empty(),
                )
            })
            .unwrap_or(((0, 0), 0, 0, 0, false));
        let need = f.sizeimage(0) as usize;
        let new_format = (f.width(), f.height());
        if f.pixelformat() == self.pixelformat
            && can_reuse_capture(allocated_for, count, smallest, new_format, fewest, need)
        {
            let layout = self.layout(&f)?;
            if layout.end() <= smallest {
                // The same coded size: what the driver raised the count
                // to for it still holds.
                let keep = keep.max(kept);
                let (w, h) = layout.visible();
                log::info!(
                    "V4L2 stream now {w}x{h}: reusing {count} capture buffers ({needs}): \
                     the decoder keeps {keep}, up to {} lent",
                    if shared {
                        count.saturating_sub(keep)
                    } else {
                        0
                    }
                );
                if let Some(c) = self.cap.as_mut() {
                    c.layout = layout;
                    c.keep = keep;
                }
                return self.resume();
            }
        }
        log::info!(
            "V4L2 stream now {}x{} {}: reallocating capture ({count} x {smallest} bytes, \
             need {fewest} x {need})",
            f.width(),
            f.height(),
            fourcc_str(f.pixelformat())
        );
        let mut t = BUF_TYPE_CAPTURE_MPLANE as i32;
        ioctl(&self.fd, VIDIOC_STREAMOFF, &mut t).map_err(|e| err("STREAMOFF capture", e))?;
        self.cap = None; // unmaps
        let mut r = RequestBuffers {
            count: 0,
            type_: BUF_TYPE_CAPTURE_MPLANE,
            memory: MEMORY_MMAP,
            ..Default::default()
        };
        ioctl(&self.fd, VIDIOC_REQBUFS, &mut r).map_err(|e| err("REQBUFS capture 0", e))?;
        self.primed = false;
        self.setup_capture()
    }
}
