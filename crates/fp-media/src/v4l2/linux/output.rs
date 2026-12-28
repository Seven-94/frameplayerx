//! The OUTPUT queue: declaring the stream's size, and queueing its packets.

use super::device::{err, fourcc_str, ioctl};
use super::{Mapping, NV12, Q10C, V4l2Decoder};
use crate::decode::Packet;
use crate::v4l2::admission::{HEIGHT_STEP, MIN_DECLARED_HEIGHT, capped_height, primer_matches};
use crate::v4l2::bitstream::{
    Codec, av1_has_sequence_header, av1_leading_td_len, hvcc_copy_after_own, packet_data,
};
use crate::v4l2::buffers::{OUTPUT_BUFFERS, larger_dpb};
use crate::v4l2::driver::{
    SMALL_SLOT, clamps_overdeclared_dpb, declared_start_size, dpb6_comv_size, start_buffers_hold,
};
use crate::v4l2::layout::q10c_size;
use crate::v4l2::sys::*;
use crate::v4l2::timestamps::Timestamps;
use crate::{Error, Result};
use fp_ffmpeg_sys as ff;

impl V4l2Decoder {
    /// S_FMT + REQBUFS on the OUTPUT queue with the declared size.
    fn try_output(&self, width: u32, height: u32) -> std::io::Result<u32> {
        self.declare_output(width, height)?;
        self.request_output()
    }

    /// S_FMT on the OUTPUT queue with the declared size: the bytes of
    /// the bitstream buffers the driver gives it (`sizeimage`). Nothing
    /// is allocated yet.
    fn declare_output(&self, width: u32, height: u32) -> std::io::Result<u32> {
        let mut f = Format::new(BUF_TYPE_OUTPUT_MPLANE);
        f.set_size(width, height);
        f.set_pixelformat(self.codec.fourcc());
        f.set_field(FIELD_NONE);
        f.set_num_planes(1);
        ioctl(&self.fd, VIDIOC_S_FMT, &mut f)?;
        Ok(f.sizeimage(0))
    }

    /// REQBUFS on the OUTPUT queue for the size declared last: how many
    /// buffers it gave.
    fn request_output(&self) -> std::io::Result<u32> {
        let mut r = RequestBuffers {
            count: OUTPUT_BUFFERS,
            type_: BUF_TYPE_OUTPUT_MPLANE,
            memory: MEMORY_MMAP,
            ..Default::default()
        };
        ioctl(&self.fd, VIDIOC_REQBUFS, &mut r)?;
        Ok(r.count)
    }

    /// The OUTPUT queue declared [`DECLARED_START_SIZE`] and its buffers
    /// allocated, for a stream [`declared_start_size`] picks: how many
    /// buffers there are. `None`, with nothing allocated, for every
    /// other stream, and when that size gets smaller
    /// bitstream buffers than the stream's own or a step fails: the
    /// stream's own size is then declared, as for every other stream.
    ///
    /// [`DECLARED_START_SIZE`]: crate::v4l2::driver::DECLARED_START_SIZE
    fn output_at_start_size(&self) -> Option<u32> {
        let (w, h) = self.stream_size;
        let q10c = self.pixelformat == Q10C;
        let (sw, sh) =
            declared_start_size(self.driver, self.codec, q10c, self.stream_size, self.dpb)?;
        let about = if q10c {
            format!(
                "V4L2 {w}x{h} {} on the mainline driver: CAPTURE buffers of {} bytes \
                 foreseen, over {} MiB",
                fourcc_str(self.pixelformat),
                q10c_size(self.stream_size),
                SMALL_SLOT >> 20
            )
        } else if self.codec == Codec::Av1 {
            format!(
                "V4L2 {w}x{h} {} AV1 on the mainline driver: PARTIAL working buffer of {} \
                 bytes foreseen, over {} MiB",
                fourcc_str(self.pixelformat),
                q10c_size(self.stream_size),
                SMALL_SLOT >> 20
            )
        } else {
            format!(
                "V4L2 {w}x{h} {} on the mainline driver: COMV working buffer of {} bytes \
                 foreseen at DPB 6, over {} MiB",
                fourcc_str(self.pixelformat),
                dpb6_comv_size(self.stream_size),
                (4 * SMALL_SLOT) >> 20
            )
        };
        let sizes = self
            .declare_output(w, h)
            .and_then(|own| Ok((own, self.declare_output(sw, sh)?)));
        let (own, at_start) = match sizes {
            Ok(sizes) => sizes,
            Err(e) => {
                log::warn!("{about}; S_FMT output: {e}: declaring {w}x{h}");
                return None;
            }
        };
        if !start_buffers_hold(own, at_start) {
            log::warn!(
                "{about}, but {sw}x{sh} gets bitstream buffers of {at_start} bytes, \
                 {w}x{h} {own}: declaring {w}x{h}"
            );
            return None;
        }
        match self.request_output() {
            Ok(count) => {
                log::info!(
                    "{about}: declaring {sw}x{sh} on OUTPUT for the start (bitstream buffers \
                     of {at_start} bytes, {own} at {w}x{h}), the stream's size to come \
                     with its source change"
                );
                Some(count)
            }
            Err(e) => {
                log::warn!("{about}; REQBUFS output at {sw}x{sh}: {e}: declaring {w}x{h}");
                None
            }
        }
    }

    fn free_output(&self) {
        let mut r = RequestBuffers {
            count: 0,
            type_: BUF_TYPE_OUTPUT_MPLANE,
            memory: MEMORY_MMAP,
            ..Default::default()
        };
        let _ = ioctl(&self.fd, VIDIOC_REQBUFS, &mut r);
    }

    pub(super) fn setup_output(&mut self) -> Result<()> {
        let (w, h) = self.stream_size;
        let declared = self
            .output_at_start_size()
            .map_or_else(|| self.try_output(w, h), Ok);
        let count = match declared {
            Ok(n) => n,
            Err(e) if e.raw_os_error() == Some(libc::ENOMEM) => {
                // The admission check: find the largest height admitted
                // beside the sessions open, then declare that and open
                // CAPTURE through the primer, if one fits (NV12 only,
                // see the module docs).
                let mut fits = |cand: u32| {
                    let ok = self.try_output(w, cand).is_ok();
                    if ok {
                        self.free_output();
                    }
                    ok
                };
                let admitted = capped_height(h, MIN_DECLARED_HEIGHT.min(h), &mut fits);
                let primer = self
                    .codec
                    .primer()
                    .map(|(_, size)| size)
                    .filter(|size| self.pixelformat == NV12 && primer_matches((w, h), *size));
                // No primer for this stream, or not even it is admitted.
                let Some(capped) =
                    admitted.filter(|&c| primer.is_some_and(|p| c + HEIGHT_STEP > p.1))
                else {
                    return Err(self.busy(admitted, primer, &e));
                };
                log::info!(
                    "V4L2 {w}x{h} refused by the driver's admission check ({e}); \
                     declaring {w}x{capped} and priming"
                );
                self.primed = true;
                self.try_output(w, capped)
                    .map_err(|e| err("REQBUFS output (lowered)", e))?
            }
            Err(e) => return Err(err("REQBUFS output", e)),
        };
        for i in 0..count {
            let mut planes = [Plane::default(); 1];
            let mut b = Buffer::new(BUF_TYPE_OUTPUT_MPLANE, i, &mut planes);
            ioctl(&self.fd, VIDIOC_QUERYBUF, &mut b).map_err(|e| err("QUERYBUF output", e))?;
            let m = Mapping::new(
                &self.fd,
                planes[0].length as usize,
                planes[0].m as u32,
                true,
            )
            .map_err(|e| err("mmap output", e))?;
            self.out_bufs.push(m);
            self.out_free.push(i);
        }
        self.out_free.reverse();
        Ok(())
    }

    /// Copies `data` into a free OUTPUT buffer and queues it.
    pub(super) fn queue_bitstream(&mut self, data: &[u8], id: u64) -> Result<()> {
        let Some(index) = self.out_free.pop() else {
            return Err(Error::HardwareTaken("V4L2: no free output buffer".into()));
        };
        let m = &self.out_bufs[index as usize];
        if data.len() > m.len {
            return Err(Error::Unsupported(format!(
                "V4L2: packet of {} bytes exceeds the {} byte bitstream buffer",
                data.len(),
                m.len
            )));
        }
        // SAFETY: the buffer is mapped writable for m.len bytes and is
        // not queued (owned by us until QBUF).
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), m.ptr, data.len()) };
        let mut planes = [Plane {
            bytesused: data.len() as u32,
            length: m.len as u32,
            ..Default::default()
        }];
        let mut b = Buffer::new(BUF_TYPE_OUTPUT_MPLANE, index, &mut planes);
        let (sec, usec) = Timestamps::to_timeval(id);
        b.timestamp = [sec, usec];
        if let Err(e) = ioctl(&self.fd, VIDIOC_QBUF, &mut b) {
            self.out_free.push(index);
            return Err(err("QBUF output", e));
        }
        self.unanswered += 1;
        Ok(())
    }

    /// Reclaims consumed OUTPUT buffers and queues pending packets.
    pub(super) fn pump_output(&mut self) -> Result<()> {
        loop {
            let mut planes = [Plane::default(); 1];
            let mut b = Buffer::new(BUF_TYPE_OUTPUT_MPLANE, 0, &mut planes);
            match ioctl(&self.fd, VIDIOC_DQBUF, &mut b) {
                Ok(()) => self.out_free.push(b.index),
                Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => break,
                Err(e) if e.raw_os_error() == Some(libc::EPIPE) => break,
                Err(e) => return Err(err("DQBUF output", e)),
            }
        }
        while !self.out_free.is_empty() {
            let Some((pkt, id)) = self.pending.pop_front() else {
                break;
            };
            // SAFETY: a valid filtered packet.
            let data = unsafe {
                let p = &*pkt.as_ptr();
                std::slice::from_raw_parts(p.data, p.size.max(0) as usize)
            };
            self.queue_bitstream(data, id)?;
        }
        if self.eos_input && self.pending.is_empty() && !self.stop_sent {
            let mut c = DecoderCmd {
                cmd: DEC_CMD_STOP,
                ..Default::default()
            };
            ioctl(&self.fd, VIDIOC_DECODER_CMD, &mut c).map_err(|e| err("STOP", e))?;
            self.stop_sent = true;
        }
        Ok(())
    }

    /// Moves everything the bitstream filter has ready into `pending`.
    fn drain_bsf(&mut self) -> Result<()> {
        let clamp_dpb = clamps_overdeclared_dpb(
            self.driver,
            self.codec,
            self.pixelformat == Q10C,
            self.stream_size,
        );
        let Self {
            bsf,
            in_band_parameter_sets,
            clamped_dpb,
            arm_floor,
            pts_floor,
            ts,
            pending,
            ..
        } = self;
        let Some(bsf) = bsf.as_mut() else {
            return Ok(());
        };
        let sets = bsf.hvcc_parameter_sets().to_vec();
        let r = bsf.drain(|out| {
            // SAFETY: a valid packet from the filter.
            let (pts, dts, duration, size) = unsafe {
                let p = &*out.as_ptr();
                (p.pts, p.dts, p.duration, p.size)
            };
            if size <= 0 {
                // V4L2 would read an empty OUTPUT buffer as a full one.
                return Ok(());
            }
            if !sets.is_empty() {
                // SAFETY: the filter's packet holds size bytes at data.
                let moved = unsafe {
                    let p = &*out.as_ptr();
                    hvcc_copy_after_own(std::slice::from_raw_parts(p.data, size as usize), &sets)
                };
                if let Some(range) = moved {
                    // SAFETY: a writable packet holds size bytes at data.
                    unsafe {
                        crate::check(
                            ff::av_packet_make_writable(out.as_ptr()),
                            "packet writable",
                        )?;
                        let p = &*out.as_ptr();
                        std::slice::from_raw_parts_mut(p.data, size as usize)[range]
                            .rotate_right(sets.len());
                    }
                    if !*in_band_parameter_sets {
                        *in_band_parameter_sets = true;
                        log::info!(
                            "V4L2: IRAP pictures carry parameter sets unlike the hvcC's; theirs go last"
                        );
                    }
                }
            }
            // SAFETY: the filter's packet holds size bytes at data.
            let overdeclared = clamp_dpb
                && unsafe {
                    let p = &*out.as_ptr();
                    crate::nal::hevc_packet_has_overdeclared_dpb(std::slice::from_raw_parts(
                        p.data,
                        size as usize,
                    ))
                };
            if overdeclared {
                // SAFETY: a writable packet holds size bytes at data.
                unsafe {
                    crate::check(
                        ff::av_packet_make_writable(out.as_ptr()),
                        "packet writable",
                    )?;
                    let p = &*out.as_ptr();
                    crate::nal::clamp_hevc_packet_dpb(std::slice::from_raw_parts_mut(
                        p.data,
                        size as usize,
                    ));
                }
                if !*clamped_dpb {
                    *clamped_dpb = true;
                    log::info!(
                        "V4L2: lowered the SPS's over-declared DPB of 6 to 5 \
                         (sps_max_dec_pic_buffering_minus1 5 with no latency bound)"
                    );
                }
            }
            // The SPS the device is about to read, in band or the
            // extradata's copy, for sizing CAPTURE at its source change.
            // SAFETY: the filter's packet holds size bytes at data.
            let sent = unsafe {
                let p = &*out.as_ptr();
                crate::nal::packet_dpb(
                    self.codec == Codec::Hevc,
                    std::slice::from_raw_parts(p.data, size as usize),
                )
            };
            // A smaller one changes nothing, and isn't logged: SPSs
            // come again with every IRAP picture.
            if let Some(dpb) = larger_dpb(self.dpb, sent) {
                if let Some(was) = self.dpb {
                    log::info!(
                        "V4L2: an SPS in the stream declares a DPB of {} with {} reordered, \
                         the largest yet (was {} with {})",
                        dpb.pictures,
                        dpb.reorder,
                        was.pictures,
                        was.reorder
                    );
                }
                self.dpb = Some(dpb);
            }
            let pts = if pts == ff::AV_NOPTS_VALUE { dts } else { pts };
            if *arm_floor {
                *arm_floor = false;
                *pts_floor = (pts != ff::AV_NOPTS_VALUE).then_some(pts);
            }
            let id = ts.insert(pts, duration);
            pending.push_back((out, id));
            Ok(())
        });
        if let Err(e) = r {
            pending.clear();
            return Err(e);
        }
        Ok(())
    }

    /// Moves one packet straight into `pending`, for codecs that need no
    /// bitstream filter (AV1 OBU temporal units). If the first packet (or a
    /// keyframe) carries no sequence header OBU and `av1C` extradata gave
    /// one, it is prepended.
    fn queue_raw_packet(&mut self, pkt: *const ff::AVPacket) -> Result<()> {
        // SAFETY: `pkt` is a valid packet for the duration of the call.
        let (pts, dts, duration, flags, data) = unsafe {
            let p = &*pkt;
            (p.pts, p.dts, p.duration, p.flags, packet_data(pkt))
        };
        if data.is_empty() {
            // V4L2 would read an empty OUTPUT buffer as a full one.
            return Ok(());
        }
        let prepend = !self.av1_config_obus.is_empty()
            && (!self.sent_any_packet || flags & ff::AV_PKT_FLAG_KEY as i32 != 0)
            && !av1_has_sequence_header(data);
        let out = Packet::new();
        if prepend {
            let td = av1_leading_td_len(data);
            let total = self.av1_config_obus.len() + data.len();
            let total_i32 = i32::try_from(total)
                .map_err(|_| Error::Unsupported("V4L2: AV1 packet too large".into()))?;
            // SAFETY: allocates a fresh packet of `total` bytes and writes
            // any leading temporal delimiter, then `av1_config_obus`, then
            // the rest of `data`.
            unsafe {
                crate::check(ff::av_new_packet(out.as_ptr(), total_i32), "av1 packet")?;
                let dst = (*out.as_ptr()).data;
                if td > 0 {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), dst, td);
                }
                std::ptr::copy_nonoverlapping(
                    self.av1_config_obus.as_ptr(),
                    dst.add(td),
                    self.av1_config_obus.len(),
                );
                std::ptr::copy_nonoverlapping(
                    data.as_ptr().add(td),
                    dst.add(td + self.av1_config_obus.len()),
                    data.len() - td,
                );
                let p = &mut *out.as_ptr();
                (p.pts, p.dts, p.duration, p.flags) = (pts, dts, duration, flags);
            }
        } else {
            // SAFETY: adds a reference to the caller's packet.
            unsafe {
                crate::check(ff::av_packet_ref(out.as_ptr(), pkt), "packet ref")?;
            }
        }
        self.sent_any_packet = true;
        let pts = if pts == ff::AV_NOPTS_VALUE { dts } else { pts };
        if self.arm_floor {
            self.arm_floor = false;
            self.pts_floor = (pts != ff::AV_NOPTS_VALUE).then_some(pts);
        }
        let id = self.ts.insert(pts, duration);
        self.pending.push_back((out, id));
        Ok(())
    }

    /// Sends a packet, or end of stream when `pkt` is null. Returns false
    /// when the decoder is full: receive frames, then send it again.
    pub(crate) fn send(&mut self, pkt: *const ff::AVPacket) -> Result<bool> {
        self.take_returns()?;
        self.pump_output()?;
        if !self.pending.is_empty() {
            return Ok(false);
        }
        if pkt.is_null() {
            if !self.eos_input {
                if let Some(bsf) = self.bsf.as_mut() {
                    let _ = bsf.send(std::ptr::null());
                    self.drain_bsf()?;
                }
                self.eos_input = true;
            }
            self.pump_output()?;
            return Ok(true);
        }
        if self.eos_input {
            return Ok(true); // after EOS until a flush
        }
        if let Some(bsf) = self.bsf.as_mut() {
            bsf.send(pkt)?;
            self.drain_bsf()?;
        } else {
            self.queue_raw_packet(pkt)?;
        }
        self.pump_output()?;
        Ok(true)
    }
}
