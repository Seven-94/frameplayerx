//! Dolby Vision pictures in IPT-PQ-c2 (profiles 5 and 20, the 3D films of
//! streaming services among them), which only look right once their RPU
//! (an H.265 NAL unit of type 62 with each picture) has reshaped them and
//! turned them into BT.2020: [`Dovi`] is what the renderer needs of it.
//!
//! An RPU is read on its own. One that leans on an earlier one's mapping or
//! colour metadata (`use_prev_vdr_rpu_flag`, compressed metadata) gives
//! nothing, nor does a dual-layer stream's (its enhancement layer isn't
//! decoded): the picture shows as it is.

use crate::mvc::Bad;
use crate::mvc::bits::{Reader, unescape};
use fp_ffmpeg_sys as ff;

/// The most pieces a reshaping curve has.
pub const MAX_PIECES: usize = 8;

/// One piece of a reshaping curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Piece {
    /// `c0 + c1·s + c2·s²` of the component itself.
    Poly([f32; 3]),
    /// Multivariate multiple regression of all three components, of
    /// `order` 1 to 3: a constant, then per order the weights of Y, Cb, Cr
    /// and of Y·Cb, Y·Cr, Cb·Cr, Y·Cb·Cr, each raised to that order.
    Mmr {
        order: u32,
        constant: f32,
        coefs: [[f32; 7]; 3],
    },
}

/// A component's reshaping: its pivots, as sample code ÷ 2^bit depth, and
/// the piece between each pair.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Curve {
    pub pivots: Vec<f32>,
    pub pieces: Vec<Piece>,
}

/// The HPE LMS of BT.2020 to linear BT.2020 RGB, which Dolby Vision always
/// ends in (as libplacebo has it).
pub const HPE_LMS_TO_RGB: [[f64; 3]; 3] = [
    [
        3.064_396_767_855_625,
        -2.165_961_226_711_146,
        0.101_557_414_886_903_6,
    ],
    [
        -0.656_131_305_402_615_5,
        1.785_569_412_983_412,
        -0.129_439_510_301_470_4,
    ],
    [
        0.017_360_633_500_538_49,
        -0.047_244_531_564_539_94,
        1.029_889_469_975_770_5,
    ],
];

/// What turns a picture's samples into BT.2020: each component reshaped
/// ([`Curve`]), the result less `offset` times `ycc_to_lms` (PQ-coded LMS),
/// and that, made linear, times `lms` (to the HPE LMS of BT.2020).
#[derive(Clone, Debug, PartialEq)]
pub struct Dovi {
    pub curves: [Curve; 3],
    pub ycc_to_lms: [[f32; 3]; 3],
    pub offset: [f32; 3],
    pub lms: [[f32; 3]; 3],
}

impl Curve {
    /// Component sample `s` reshaped, `sig` the pixel's three samples (each
    /// clamped to its curve's pivots), all as code ÷ 2^bit depth.
    fn reshape(&self, s: f32, sig: [f32; 3]) -> f32 {
        let inner = self.pivots.get(1..self.pivots.len().saturating_sub(1));
        let piece = inner.map_or(0, |p| p.iter().filter(|&&p| s >= p).count());
        let out = match self.pieces.get(piece) {
            Some(Piece::Poly([c0, c1, c2])) => (c2 * s + c1) * s + c0,
            Some(&Piece::Mmr {
                order,
                constant,
                coefs,
            }) => {
                let [y, cb, cr] = sig;
                let x1 = [y * cb, y * cr, cb * cr, y * cb * cr];
                let (mut p, mut x) = (sig, x1);
                let mut out = constant;
                for w in coefs.iter().take(order as usize) {
                    out += (0..3).map(|i| w[i] * p[i]).sum::<f32>();
                    out += (0..4).map(|i| w[3 + i] * x[i]).sum::<f32>();
                    p = [0, 1, 2].map(|i| p[i] * sig[i]);
                    x = [0, 1, 2, 3].map(|i| x[i] * x1[i]);
                }
                out
            }
            None => s,
        };
        out.clamp(0.0, 1.0)
    }

    fn clamp(&self, s: f32) -> f32 {
        match (self.pivots.first(), self.pivots.last()) {
            (Some(&lo), Some(&hi)) => s.clamp(lo, hi),
            _ => s,
        }
    }
}

impl Dovi {
    /// The linear LMS to linear BT.2020 RGB matrix: [`HPE_LMS_TO_RGB`]
    /// times `lms`.
    pub fn lms_to_rgb(&self) -> [[f32; 3]; 3] {
        HPE_LMS_TO_RGB.map(|hpe| {
            [0, 1, 2].map(|j| {
                (0..3)
                    .map(|k| hpe[k] * f64::from(self.lms[k][j]))
                    .sum::<f64>() as f32
            })
        })
    }

    /// A pixel's samples (code ÷ 2^bit depth) as BT.2020 R'G'B' in PQ, as
    /// the renderer shows them (`dovi.wgsl` there).
    pub fn pq_rgb(&self, ycc: [f32; 3]) -> [f32; 3] {
        let sig = [0, 1, 2].map(|c| self.curves[c].clamp(ycc[c]));
        let ipt = [0, 1, 2].map(|c| self.curves[c].reshape(sig[c], sig));
        let ipt = [0, 1, 2].map(|c| ipt[c] - self.offset[c]);
        let lms = rows(&self.ycc_to_lms, ipt).map(pq_eotf);
        rows(&self.lms_to_rgb(), lms).map(pq_oetf)
    }
}

fn rows(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2])
}

const M1: f32 = 2610.0 / 16384.0;
const M2: f32 = 2523.0 / 4096.0 * 128.0;
const C1: f32 = 3424.0 / 4096.0;
const C2: f32 = 2413.0 / 4096.0 * 32.0;
const C3: f32 = 2392.0 / 4096.0 * 32.0;

/// PQ to linear light, 1.0 being 10,000 nits.
fn pq_eotf(e: f32) -> f32 {
    let p = e.max(0.0).powf(1.0 / M2);
    ((p - C1).max(0.0) / (C2 - C3 * p)).powf(1.0 / M1)
}

fn pq_oetf(l: f32) -> f32 {
    let y = l.max(0.0).powf(M1);
    ((C1 + C2 * y) / (1.0 + C3 * y)).powf(M2)
}

type R<T> = Result<T, Bad>;

fn broken<T>(why: &'static str) -> R<T> {
    Err(Bad::Broken(why))
}

/// A coefficient: fixed point with `denom` fractional bits, or (`float`)
/// an IEEE single.
fn coef(r: &mut Reader, denom: u32, float: bool, signed: bool) -> R<f32> {
    if float {
        return Ok(f32::from_bits(r.u(32)?));
    }
    let int = if signed {
        r.se()? as f64
    } else {
        f64::from(r.ue()?)
    };
    let frac = f64::from(r.u(denom)?) / (1u64 << denom) as f64;
    Ok((int + frac) as f32)
}

/// Reads an RPU NAL unit's payload (escaped, after its two-byte header).
pub fn parse(payload: &[u8]) -> Option<Dovi> {
    match read(payload) {
        Ok(d) => Some(d),
        Err(e) => {
            log::debug!("Dolby Vision RPU: {e:?}");
            None
        }
    }
}

fn read(payload: &[u8]) -> R<Dovi> {
    let rpu = unescape(payload);
    let Some((&25, rest)) = rpu.split_first() else {
        return broken("RPU without its prefix");
    };
    let end = rest
        .iter()
        .rposition(|&b| b != 0)
        .ok_or(Bad::Broken("empty RPU"))?;
    if rest[end] != 0x80 {
        return broken("RPU without its end");
    }
    let mut r = Reader::new(&rest[..=end], 0);
    if r.u(6)? != 2 {
        return broken("RPU type");
    }
    let format = r.u(11)?;
    let profile = r.u(4)?;
    r.u(4)?;
    if !r.flag()? {
        return broken("RPU without sequence info");
    }
    r.flag()?;
    let (denom, float) = match r.u(2)? {
        0 => {
            let d = r.ue()?;
            if !(13..=32).contains(&d) {
                return broken("coefficient precision");
            }
            (d, false)
        }
        1 => (32, true),
        _ => return broken("coefficient type"),
    };
    r.u(2)?;
    r.flag()?;
    if format & 0x700 != 0 {
        return broken("RPU format");
    }
    let bl_bits = r.ue()? + 8;
    let el_bits = (r.ue()? & 0xff) + 8;
    r.ue()?;
    if bl_bits > 16 || el_bits > 16 {
        return broken("bit depth");
    }
    r.flag()?;
    let dm_compression = r.u(3)?;
    r.flag()?;
    let disable_residual = r.flag()?;
    let dm_present = r.flag()?;
    if r.flag()? {
        return broken("RPU leaning on an earlier one");
    }
    if dm_compression != 0 || !dm_present {
        return broken("RPU without its colour metadata");
    }
    let nlq = !disable_residual;
    r.ue()?;
    r.ue()?;
    r.ue()?;
    let mut pivots: [Vec<f32>; 3] = Default::default();
    for p in &mut pivots {
        let n = r.ue()? + 2;
        if n as usize > MAX_PIECES + 1 {
            return broken("pivot count");
        }
        let mut at = 0u32;
        for _ in 0..n {
            at += r.u(bl_bits)?;
            p.push(at.min(u32::from(u16::MAX)) as f32 / (1u32 << bl_bits) as f32);
        }
    }
    let mut nlq_method = 0;
    if nlq {
        nlq_method = r.u(3)?;
        r.u(bl_bits)?;
        r.u(bl_bits)?;
    }
    r.ue()?;
    r.ue()?;
    let mut curves: [Curve; 3] = Default::default();
    for (c, pivots) in curves.iter_mut().zip(pivots) {
        for _ in 1..pivots.len() {
            let piece = match r.ue()? {
                0 => {
                    let order = r.ue()? + 1;
                    if order > 2 {
                        return broken("polynomial order");
                    }
                    if order == 1 && r.flag()? {
                        return broken("linear interpolation");
                    }
                    let mut k = [0.0; 3];
                    for v in k.iter_mut().take(order as usize + 1) {
                        *v = coef(&mut r, denom, float, true)?;
                    }
                    Piece::Poly(k)
                }
                1 => {
                    let order = r.u(2)? + 1;
                    if order > 3 {
                        return broken("MMR order");
                    }
                    let constant = coef(&mut r, denom, float, true)?;
                    let mut coefs = [[0.0; 7]; 3];
                    for row in coefs.iter_mut().take(order as usize) {
                        for v in row.iter_mut() {
                            *v = coef(&mut r, denom, float, true)?;
                        }
                    }
                    Piece::Mmr {
                        order,
                        constant,
                        coefs,
                    }
                }
                _ => return broken("mapping method"),
            };
            c.pieces.push(piece);
        }
        c.pivots = pivots;
    }
    if nlq {
        // A dual-layer stream's: read past (its enhancement layer isn't
        // decoded, so the picture can't be composed as it should be).
        for _ in 0..3 {
            r.u(el_bits)?;
            coef(&mut r, denom, float, false)?;
            if nlq_method == 0 {
                coef(&mut r, denom, float, false)?;
                coef(&mut r, denom, float, false)?;
            }
        }
        return broken("dual-layer RPU");
    }
    r.ue()?;
    r.ue()?;
    r.ue()?;
    let mut ycc_to_lms = [[0.0; 3]; 3];
    for v in ycc_to_lms.as_flattened_mut() {
        *v = signed16(r.u(16)?) / 8192.0;
    }
    let offset_scale = if profile == 4 { 1u64 << 30 } else { 1u64 << 28 };
    let mut offset = [0.0; 3];
    for v in &mut offset {
        *v = (f64::from(r.u(32)?) / offset_scale as f64) as f32;
    }
    let mut lms = [[0.0; 3]; 3];
    for v in lms.as_flattened_mut() {
        *v = signed16(r.u(16)?) / 16384.0;
    }
    Ok(Dovi {
        curves,
        ycc_to_lms,
        offset,
        lms,
    })
}

fn signed16(v: u32) -> f32 {
    f32::from(v as u16 as i16)
}

/// Whether a stream's pictures are IPT-PQ-c2 (Dolby Vision profiles 5 and
/// 20): its colour fields say so, or, when they don't (older profile 5
/// encodes), its Dolby Vision configuration does: RPUs and a base layer
/// compatible with nothing else.
pub(crate) fn ipt_stream(par: &ff::AVCodecParameters) -> bool {
    if par.color_space == ff::AVCOL_SPC_IPT_C2 {
        return true;
    }
    // SAFETY: the parameters' side data; an AVDOVIDecoderConfigurationRecord
    // has rpu_present_flag at byte 4 and dv_bl_signal_compatibility_id at 7.
    unsafe {
        let sd = ff::av_packet_side_data_get(
            par.coded_side_data,
            par.nb_coded_side_data,
            ff::AV_PKT_DATA_DOVI_CONF,
        );
        if sd.is_null() || (*sd).data.is_null() || (*sd).size < 8 {
            return false;
        }
        let record = std::slice::from_raw_parts((*sd).data, 8);
        record[4] == 1 && record[7] == 0
    }
}

/// A decoded picture's [`Dovi`], when it is IPT-PQ-c2 and comes with an RPU
/// that can be read on its own.
pub(crate) fn of_frame(f: &ff::AVFrame) -> Option<std::sync::Arc<Dovi>> {
    if f.colorspace != ff::AVCOL_SPC_IPT_C2 {
        return None;
    }
    // SAFETY: side data of a valid frame, holding `size` bytes at `data`.
    unsafe {
        let sd = ff::av_frame_get_side_data(f, ff::AV_FRAME_DATA_DOVI_RPU_BUFFER);
        if sd.is_null() || (*sd).data.is_null() {
            return None;
        }
        parse(std::slice::from_raw_parts((*sd).data, (*sd).size)).map(std::sync::Arc::new)
    }
}

/// The RPU on a decoded frame (its NAL unit's payload after the two-byte
/// header), if it has one.
pub(crate) fn rpu_of(f: &ff::AVFrame) -> Option<std::sync::Arc<[u8]>> {
    // SAFETY: side data of a valid frame, holding `size` bytes at `data`.
    unsafe {
        let sd = ff::av_frame_get_side_data(f, ff::AV_FRAME_DATA_DOVI_RPU_BUFFER);
        if sd.is_null() || (*sd).data.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts((*sd).data, (*sd).size).into())
    }
}

/// The RPU among an HEVC access unit's NAL units (type 62 of the base
/// layer), after its two-byte header.
pub(crate) fn rpu_in<'a>(mut nals: impl Iterator<Item = &'a [u8]>) -> Option<&'a [u8]> {
    nals.find(|u| u.len() > 2 && (u[0] >> 1) & 0x3f == 62 && ((u[0] & 1) << 5 | u[1] >> 3) == 0)
        .map(|u| &u[2..])
}

/// Puts an RPU NAL unit's payload (after its two-byte header) on a frame,
/// where FFmpeg's decoder puts it.
///
/// # Safety
/// `f` is a valid frame.
pub(crate) unsafe fn attach(f: *mut ff::AVFrame, payload: &[u8]) {
    // SAFETY: a new side data entry of `payload`'s size, filled.
    unsafe {
        ff::av_frame_remove_side_data(f, ff::AV_FRAME_DATA_DOVI_RPU_BUFFER);
        let sd = ff::av_frame_new_side_data(f, ff::AV_FRAME_DATA_DOVI_RPU_BUFFER, payload.len());
        if !sd.is_null() {
            std::ptr::copy_nonoverlapping(payload.as_ptr(), (*sd).data, payload.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parameters with Dolby Vision configuration `record` (none: none).
    fn params(
        color_space: ff::AVColorSpace,
        record: Option<[u8; 8]>,
    ) -> *mut ff::AVCodecParameters {
        // SAFETY: a fresh allocation, its side data added by FFmpeg.
        unsafe {
            let p = ff::avcodec_parameters_alloc();
            (*p).color_space = color_space;
            if let Some(record) = record {
                let sd = ff::av_packet_side_data_new(
                    &raw mut (*p).coded_side_data,
                    &raw mut (*p).nb_coded_side_data,
                    ff::AV_PKT_DATA_DOVI_CONF,
                    record.len(),
                    0,
                );
                std::ptr::copy_nonoverlapping(record.as_ptr(), (*sd).data, record.len());
            }
            p
        }
    }

    #[test]
    fn a_pixel_goes_through_the_curves_and_matrices() {
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let straight = || Curve {
            pivots: vec![0.0, 0.5, 1.0],
            pieces: vec![Piece::Poly([0.0, 1.0, 0.0]); 2],
        };
        let mut d = Dovi {
            curves: [straight(), straight(), straight()],
            ycc_to_lms: identity,
            offset: [0.0; 3],
            lms: identity,
        };
        // Reshaping that changes nothing and matrices that cancel (the HPE
        // matrix undone) give the samples back.
        d.lms = invert(&HPE_LMS_TO_RGB);
        let out = d.pq_rgb([0.25, 0.5, 0.75]);
        for (o, e) in out.iter().zip([0.25, 0.5, 0.75]) {
            assert!((o - e).abs() < 1e-3, "{out:?}");
        }
        // A doubling second piece and an offset.
        d.curves[0].pieces[1] = Piece::Poly([-0.5, 2.0, 0.0]);
        d.offset = [0.1, 0.0, 0.0];
        let out = d.pq_rgb([0.75, 0.5, 0.75]);
        assert!((out[0] - (0.75 * 2.0 - 0.5 - 0.1)).abs() < 1e-3, "{out:?}");
    }

    /// The inverse of a 3x3 matrix.
    fn invert(m: &[[f64; 3]; 3]) -> [[f32; 3]; 3] {
        let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
        let c = |r: usize, k: usize| {
            let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
            let (k1, k2) = ((k + 1) % 3, (k + 2) % 3);
            m[r1][k1] * m[r2][k2] - m[r1][k2] * m[r2][k1]
        };
        [0, 1, 2].map(|i| [0, 1, 2].map(|j| (c(j, i) / det) as f32))
    }

    #[test]
    fn ipt_streams_are_known_by_their_colours_or_their_configuration() {
        // Version 1.0, profile, level 6, RPUs, no enhancement layer, a base
        // layer, compatibility.
        let record = |profile, compatibility| [1, 0, profile, 6, 1, 0, 1, compatibility];
        for (color_space, record, ipt) in [
            (ff::AVCOL_SPC_IPT_C2, None, true),
            (ff::AVCOL_SPC_UNSPECIFIED, Some(record(5, 0)), true),
            // Profile 8.1: an HDR10 base layer, shown as it is.
            (ff::AVCOL_SPC_BT2020_NCL, Some(record(8, 1)), false),
            (ff::AVCOL_SPC_UNSPECIFIED, None, false),
        ] {
            let mut p = params(color_space, record);
            // SAFETY: parameters of ours, freed after.
            unsafe {
                assert_eq!(ipt_stream(&*p), ipt, "{color_space} {record:?}");
                ff::avcodec_parameters_free(&mut p);
            }
        }
    }
}
