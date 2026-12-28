//! Dolby Vision's metadata, for the hardware decoders, which leave it out.

use crate::nal::NalReader;
use fp_ffmpeg_sys as ff;
use std::sync::Arc;

/// The RPUs of a Dolby Vision IPT-PQ-c2 stream's packets, by pts, put on
/// the frames of a decoder that doesn't (the hardware ones; FFmpeg's own
/// HEVC decoder does).
pub(super) struct Rpus {
    length_size: usize,
    by_pts: std::collections::BTreeMap<i64, Arc<[u8]>>,
}

/// Most RPUs kept for pictures still in the decoder, the earliest let go
/// first.
const MAX_RPUS: usize = 64;

impl Rpus {
    pub(super) fn of(par: &ff::AVCodecParameters, nal: Option<&NalReader>) -> Option<Rpus> {
        (par.codec_id == ff::AV_CODEC_ID_HEVC && crate::dovi::ipt_stream(par)).then(|| Rpus {
            length_size: nal.map_or(0, NalReader::length_size),
            by_pts: Default::default(),
        })
    }

    pub(super) fn sent(&mut self, pkt: &ff::AVPacket) {
        let pts = if pkt.pts == ff::AV_NOPTS_VALUE {
            pkt.dts
        } else {
            pkt.pts
        };
        if pts == ff::AV_NOPTS_VALUE || pkt.data.is_null() || pkt.size <= 0 {
            return;
        }
        // SAFETY: a packet's `size` bytes at `data`.
        let data = unsafe { std::slice::from_raw_parts(pkt.data, pkt.size as usize) };
        if let Some(rpu) = crate::dovi::rpu_in(crate::nal::units(data, self.length_size)) {
            self.by_pts.insert(pts, rpu.into());
            while self.by_pts.len() > MAX_RPUS {
                self.by_pts.pop_first();
            }
        }
    }

    /// Puts its RPU on a decoded frame without one, and marks a frame with
    /// an RPU IPT-PQ-c2, which a stream's colour fields needn't say.
    pub(super) fn attach(&mut self, f: *mut ff::AVFrame) {
        // SAFETY: a decoded frame.
        let (pts, has) = unsafe {
            (
                (*f).pts,
                !ff::av_frame_get_side_data(f, ff::AV_FRAME_DATA_DOVI_RPU_BUFFER).is_null(),
            )
        };
        // Pictures a seek leaves out leave theirs until MAX_RPUS pushes them
        // out: the times of a stream's frames needn't rise.
        let rpu = self.by_pts.remove(&pts).filter(|_| !has);
        // SAFETY: a frame of ours.
        unsafe {
            if let Some(rpu) = &rpu {
                crate::dovi::attach(f, rpu);
            }
            if has || rpu.is_some() {
                (*f).colorspace = ff::AVCOL_SPC_IPT_C2;
            }
        }
    }

    /// After a seek: those of packets sent before it.
    pub(super) fn forget(&mut self) {
        self.by_pts.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{Frame, Packet};

    /// A packet of length-prefixed NAL units, at `pts`.
    fn units_packet(nals: &[&[u8]], pts: i64) -> Packet {
        let data: Vec<u8> = nals
            .iter()
            .flat_map(|n| {
                (n.len() as u32)
                    .to_be_bytes()
                    .into_iter()
                    .chain(n.iter().copied())
            })
            .collect();
        let pkt = Packet::new();
        // SAFETY: a fresh packet given a buffer of data's size, filled.
        unsafe {
            let p = pkt.as_ptr();
            assert!(ff::av_new_packet(p, data.len() as i32) >= 0);
            std::ptr::copy_nonoverlapping(data.as_ptr(), (*p).data, data.len());
            (*p).pts = pts;
        }
        pkt
    }

    fn rpu_on(frame: &Frame) -> Option<Vec<u8>> {
        // SAFETY: a frame of ours.
        crate::dovi::rpu_of(unsafe { &*frame.as_ptr() }).map(|r| r.to_vec())
    }

    #[test]
    fn hardware_frames_get_the_rpu_of_their_packet() {
        let mut rpus = Rpus {
            length_size: 4,
            by_pts: Default::default(),
        };
        let slice = [0x02, 0x01, 0xaa];
        // An RPU of the second layer isn't the picture's.
        let second_layer = [0x7c, 0x09, 0x02];
        let send = |pts: i64, rpus: &mut Rpus| {
            let rpu = [0x7c, 0x01, pts as u8];
            let pkt = units_packet(&[&slice, &second_layer, &rpu], pts);
            // SAFETY: a packet of ours.
            rpus.sent(unsafe { &*pkt.as_ptr() });
        };
        for pts in [0, 2, 1, 3] {
            send(pts, &mut rpus);
        }
        let shown = |pts: i64, rpus: &mut Rpus| {
            let f = Frame::new();
            // SAFETY: a frame of ours.
            unsafe { (*f.as_ptr()).pts = pts };
            rpus.attach(f.as_ptr());
            rpu_on(&f)
        };
        // Whatever order the frames come out in.
        assert_eq!(shown(0, &mut rpus), Some(vec![0]));
        assert_eq!(shown(2, &mut rpus), Some(vec![2]));
        assert_eq!(shown(1, &mut rpus), Some(vec![1]));
        assert_eq!(rpus.by_pts.len(), 1);
        // A frame with its own keeps it.
        send(4, &mut rpus);
        let f = Frame::new();
        // SAFETY: a frame of ours.
        unsafe {
            (*f.as_ptr()).pts = 4;
            crate::dovi::attach(f.as_ptr(), &[7]);
        }
        rpus.attach(f.as_ptr());
        assert_eq!(rpu_on(&f), Some(vec![7]));
        // Those of frames never shown go, the earliest first.
        for pts in 10..100 {
            send(pts, &mut rpus);
        }
        assert_eq!(rpus.by_pts.len(), MAX_RPUS);
        assert_eq!(
            rpus.by_pts.first_key_value().map(|(&k, _)| k),
            Some(100 - MAX_RPUS as i64)
        );
    }
}
