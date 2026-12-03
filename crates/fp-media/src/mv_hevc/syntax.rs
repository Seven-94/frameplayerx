//! HEVC parameter sets and slice segment headers, read as far as the rewrite
//! needs, with the bit positions of what it changes. The second layer's
//! MV-HEVC syntax (H.265 F.7.3) is read for two layers, the second a view
//! predicted from the first.

use crate::mvc::Bad;
use crate::mvc::bits::Reader;

pub(crate) type R<T> = Result<T, Bad>;

fn unsupported<T>(what: &str) -> R<T> {
    Err(Bad::Unsupported(what.to_string()))
}

pub(crate) const TRAIL_N: u8 = 0;
pub(crate) const TRAIL_R: u8 = 1;
pub(crate) const RADL_N: u8 = 6;
pub(crate) const RASL_R: u8 = 9;
pub(crate) const IDR_W_RADL: u8 = 19;
pub(crate) const IDR_N_LP: u8 = 20;
pub(crate) const VPS: u8 = 32;
pub(crate) const SPS: u8 = 33;
pub(crate) const PPS: u8 = 34;
pub(crate) const EOS: u8 = 36;
pub(crate) const SEI_PREFIX: u8 = 39;

/// A NAL unit header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Header {
    pub kind: u8,
    pub layer: u8,
    pub tid: u8,
}

pub(crate) fn header(nal: &[u8]) -> Option<Header> {
    let [h0, h1, ..] = *nal else {
        return None;
    };
    Some(Header {
        kind: h0 >> 1 & 0x3f,
        layer: (h0 & 1) << 5 | h1 >> 3,
        tid: (h1 & 7).checked_sub(1)?,
    })
}

impl Header {
    pub(crate) fn bytes(self) -> [u8; 2] {
        [
            self.kind << 1 | self.layer >> 5,
            (self.layer & 31) << 3 | (self.tid + 1),
        ]
    }

    pub(crate) fn irap(self) -> bool {
        (16..=23).contains(&self.kind)
    }

    pub(crate) fn idr(self) -> bool {
        matches!(self.kind, IDR_W_RADL | IDR_N_LP)
    }

    pub(crate) fn bla(self) -> bool {
        (16..=18).contains(&self.kind)
    }

    pub(crate) fn rasl(self) -> bool {
        matches!(self.kind, 8 | RASL_R)
    }

    pub(crate) fn radl(self) -> bool {
        matches!(self.kind, RADL_N | 7)
    }

    /// TRAIL_N, TSA_N, STSA_N, RADL_N, RASL_N and the reserved even types up
    /// to 14: no picture of the same sub-layer predicts from it.
    pub(crate) fn sub_layer_non_reference(self) -> bool {
        self.kind <= 14 && self.kind.is_multiple_of(2)
    }
}

pub(crate) fn skip(r: &mut Reader, mut n: usize) -> R<()> {
    while n > 0 {
        let k = n.min(32);
        r.u(k as u32)?;
        n -= k;
    }
    Ok(())
}

/// Bits enough for values below `n`, Ceil(Log2(n)).
pub(crate) fn ceil_log2(n: u32) -> u32 {
    if n <= 1 {
        0
    } else {
        32 - (n - 1).leading_zeros()
    }
}

/// Reads profile_tier_level(); the position of general_level_idc.
fn ptl(r: &mut Reader, profile_present: bool, max_sub_layers_minus1: u32) -> R<usize> {
    if profile_present {
        skip(r, 88)?;
    }
    let level = r.pos();
    skip(r, 8)?;
    let mut present = Vec::new();
    for _ in 0..max_sub_layers_minus1 {
        present.push((r.flag()?, r.flag()?));
    }
    if max_sub_layers_minus1 > 0 {
        skip(r, 2 * (8 - max_sub_layers_minus1 as usize))?;
    }
    for (profile, level) in present {
        if profile {
            skip(r, 88)?;
        }
        if level {
            skip(r, 8)?;
        }
    }
    Ok(level)
}

fn hrd(r: &mut Reader, common: bool, max_sub_layers_minus1: u32) -> R<()> {
    let (mut nal, mut vcl, mut sub_pic) = (false, false, false);
    if common {
        nal = r.flag()?;
        vcl = r.flag()?;
        if nal || vcl {
            sub_pic = r.flag()?;
            if sub_pic {
                skip(r, 8 + 5 + 1 + 5)?;
            }
            skip(r, 4 + 4)?;
            if sub_pic {
                skip(r, 4)?;
            }
            skip(r, 5 + 5 + 5)?;
        }
    }
    for _ in 0..=max_sub_layers_minus1 {
        let fixed_general = r.flag()?;
        let fixed_in_cvs = fixed_general || r.flag()?;
        let low_delay = if fixed_in_cvs {
            r.ue()?;
            false
        } else {
            r.flag()?
        };
        let cpb = if low_delay { 1 } else { r.ue()? + 1 };
        if cpb > 32 {
            return Err(Bad::Broken("HRD CPB count"));
        }
        for present in [nal, vcl] {
            if present {
                for _ in 0..cpb {
                    r.ue()?;
                    r.ue()?;
                    if sub_pic {
                        r.ue()?;
                        r.ue()?;
                    }
                    r.flag()?;
                }
            }
        }
    }
    Ok(())
}

fn vui(r: &mut Reader, max_sub_layers_minus1: u32) -> R<()> {
    if r.flag()? && r.u(8)? == 255 {
        skip(r, 32)?;
    }
    if r.flag()? {
        r.flag()?;
    }
    if r.flag()? {
        skip(r, 4)?;
        if r.flag()? {
            skip(r, 24)?;
        }
    }
    if r.flag()? {
        r.ue()?;
        r.ue()?;
    }
    skip(r, 3)?;
    if r.flag()? {
        for _ in 0..4 {
            r.ue()?;
        }
    }
    if r.flag()? {
        skip(r, 64)?;
        if r.flag()? {
            r.ue()?;
        }
        if r.flag()? {
            hrd(r, true, max_sub_layers_minus1)?;
        }
    }
    if r.flag()? {
        skip(r, 3)?;
        for _ in 0..5 {
            r.ue()?;
        }
    }
    Ok(())
}

fn scaling_list_data(r: &mut Reader) -> R<()> {
    for size in 0..4u32 {
        let mut matrix = 0;
        while matrix < 6 {
            if r.flag()? {
                if size > 1 {
                    r.se()?;
                }
                for _ in 0..64.min(1 << (4 + 2 * size)) {
                    r.se()?;
                }
            } else {
                r.ue()?;
            }
            matrix += if size == 3 { 3 } else { 1 };
        }
    }
    Ok(())
}

/// Bits `from..to` of `rbsp`, as bytes and a length, for comparing.
fn bits(rbsp: &[u8], from: usize, to: usize) -> (Vec<u8>, usize) {
    let mut w = crate::mvc::bits::Writer::new();
    w.copy(rbsp, from, to);
    while !w.len().is_multiple_of(8) {
        w.u(1, 0);
    }
    (w.into_bytes(), to - from)
}

/// A short-term reference picture set: delta picture order counts, the
/// negative ones nearest first, then the positive ones nearest first, each
/// with whether the current picture predicts from it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StRps {
    pub neg: Vec<(i32, bool)>,
    pub pos: Vec<(i32, bool)>,
}

impl StRps {
    fn deltas(&self) -> impl Iterator<Item = (i32, bool)> + '_ {
        self.neg.iter().chain(&self.pos).copied()
    }
}

/// st_ref_pic_set(idx) of a parameter set's `sets`, or of a slice header
/// (`idx` = the count of the SPS's sets).
fn st_rps(r: &mut Reader, idx: usize, sets: &[StRps], slice: bool) -> R<StRps> {
    if idx != 0 && r.flag()? {
        let back = if slice { r.ue()? as usize + 1 } else { 1 };
        let Some(refs) = idx.checked_sub(back).and_then(|i| sets.get(i)) else {
            return Err(Bad::Broken("RPS predicted from a missing set"));
        };
        let negative = r.flag()?;
        let magnitude = r.ue()? as i32 + 1;
        let delta = if negative { -magnitude } else { magnitude };
        let n = refs.neg.len() + refs.pos.len();
        let mut flags = Vec::with_capacity(n + 1);
        for _ in 0..=n {
            let used = r.flag()?;
            let keep = used || r.flag()?;
            flags.push((used, keep));
        }
        let (neg_flags, rest) = flags.split_at(refs.neg.len());
        let (pos_flags, own) = rest.split_at(refs.pos.len());
        let neg: Vec<_> = refs
            .neg
            .iter()
            .zip(neg_flags)
            .map(|(&(d, _), &f)| (d + delta, f))
            .collect();
        let pos: Vec<_> = refs
            .pos
            .iter()
            .zip(pos_flags)
            .map(|(&(d, _), &f)| (d + delta, f))
            .collect();
        let own = [(delta, own[0])];
        // H.265 (7-61) and (7-62): kept deltas, nearest first.
        let mut out = StRps::default();
        for &(d, (used, keep)) in pos.iter().rev().chain(&own).chain(&neg) {
            if d < 0 && keep {
                out.neg.push((d, used));
            }
        }
        for &(d, (used, keep)) in neg.iter().rev().chain(&own).chain(&pos) {
            if d > 0 && keep {
                out.pos.push((d, used));
            }
        }
        return Ok(out);
    }
    let negatives = r.ue()?;
    let positives = r.ue()?;
    if negatives > 16 || positives > 16 {
        return Err(Bad::Broken("RPS too large"));
    }
    let mut out = StRps::default();
    let mut at = 0;
    for _ in 0..negatives {
        at -= r.ue()? as i32 + 1;
        out.neg.push((at, r.flag()?));
    }
    at = 0;
    for _ in 0..positives {
        at += r.ue()? as i32 + 1;
        out.pos.push((at, r.flag()?));
    }
    Ok(out)
}

/// What the rewrite needs of the VPS extension of two layers.
#[derive(Clone, Debug)]
pub(crate) struct VpsExt {
    /// nuh_layer_id of the second layer.
    pub layer_id: u8,
    /// The view IDs of the first layer and the second.
    pub view_ids: (u32, u32),
    /// The second layer predicts from the first.
    pub dependent: bool,
    pub default_ref_layers_active: bool,
    /// The highest sub-layer of the first, and the first's pictures of a
    /// TemporalId below which the second may predict from.
    pub base_sub_layers_max_minus1: u32,
    pub max_tid_il_ref_pics_plus1: u32,
    /// The representation format (picture size, chroma, bit depth) a
    /// multi-layer extension SPS takes.
    pub rep: Option<RepFormat>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RepFormat {
    pub width: u32,
    pub height: u32,
    pub chroma_format_idc: u32,
    pub separate_colour_plane: bool,
    pub bit_depth: (u32, u32),
}

#[derive(Clone, Debug)]
pub(crate) struct Vps {
    pub max_sub_layers_minus1: u32,
    pub ext: Option<VpsExt>,
    pub rbsp: Vec<u8>,
    /// Where general_level_idc is, and the sub-layer ordering info.
    pub level_at: usize,
    pub ordering_at: (usize, usize),
}

pub(crate) fn vps(rbsp: &[u8]) -> R<Vps> {
    let mut r = Reader::new(rbsp, 16);
    r.u(4)?;
    let base_internal = r.flag()?;
    r.flag()?;
    let max_layers_minus1 = r.u(6)?;
    let max_sub_layers_minus1 = r.u(3)?;
    if max_sub_layers_minus1 > 6 {
        return Err(Bad::Broken("VPS sub-layers"));
    }
    skip(&mut r, 17)?;
    let level_at = ptl(&mut r, true, max_sub_layers_minus1)?;
    let ordering_from = r.pos();
    let all = r.flag()?;
    for _ in if all { 0 } else { max_sub_layers_minus1 }..=max_sub_layers_minus1 {
        r.ue()?;
        r.ue()?;
        r.ue()?;
    }
    let ordering_at = (ordering_from, r.pos());
    let max_layer_id = r.u(6)?;
    let layer_sets_minus1 = r.ue()?;
    if layer_sets_minus1 > 1023 {
        return Err(Bad::Broken("VPS layer sets"));
    }
    let mut layer_set1 = 0u64;
    for set in 1..=layer_sets_minus1 {
        for layer in 0..=max_layer_id {
            if r.flag()? && set == 1 {
                layer_set1 |= 1 << layer;
            }
        }
    }
    if r.flag()? {
        skip(&mut r, 64)?;
        if r.flag()? {
            r.ue()?;
        }
        let hrds = r.ue()?;
        if hrds > layer_sets_minus1 + 1 {
            return Err(Bad::Broken("VPS HRD count"));
        }
        for i in 0..hrds {
            r.ue()?;
            let common = i == 0 || r.flag()?;
            hrd(&mut r, common, max_sub_layers_minus1)?;
        }
    }
    let mut ext = None;
    if max_layers_minus1 > 0 && r.flag()? {
        while !r.pos().is_multiple_of(8) {
            r.flag()?;
        }
        ext = Some(vps_ext(
            &mut r,
            base_internal,
            max_layers_minus1,
            max_sub_layers_minus1,
            layer_sets_minus1,
            layer_set1,
        )?);
    }
    Ok(Vps {
        max_sub_layers_minus1,
        ext,
        rbsp: rbsp.to_vec(),
        level_at,
        ordering_at,
    })
}

/// vps_extension() of two layers, the second a view (F.7.3.2.1.1).
fn vps_ext(
    r: &mut Reader,
    base_internal: bool,
    max_layers_minus1: u32,
    max_sub_layers_minus1: u32,
    layer_sets_minus1: u32,
    layer_set1: u64,
) -> R<VpsExt> {
    if max_layers_minus1 != 1 {
        return unsupported("more than two layers");
    }
    if base_internal {
        ptl(r, false, max_sub_layers_minus1)?;
    }
    let splitting = r.flag()?;
    let mut types = Vec::new();
    for i in 0..16 {
        if r.flag()? {
            types.push(i);
        }
    }
    if types != [1] {
        return unsupported("layers other than a view");
    }
    let id_len = if splitting { 0 } else { r.u(3)? + 1 };
    let layer_id = if r.flag()? { r.u(6)? as u8 } else { 1 };
    if layer_id == 0 {
        return Err(Bad::Broken("second layer's ID"));
    }
    if !splitting {
        r.u(id_len)?;
    }
    let view_id_len = r.u(4)?;
    let mut view_ids = (0, 0);
    if view_id_len > 0 {
        view_ids = (r.u(view_id_len)?, r.u(view_id_len)?);
    }
    let dependent = r.flag()?;
    if !dependent {
        // Two independent layers: num_add_layer_sets and more follow.
        return unsupported("views not predicted from each other");
    }
    let mut base_sub_layers_max_minus1 = max_sub_layers_minus1;
    if r.flag()? {
        base_sub_layers_max_minus1 = r.u(3)?;
        r.u(3)?;
    }
    let mut max_tid_il_ref_pics_plus1 = 7;
    if r.flag()? {
        max_tid_il_ref_pics_plus1 = r.u(3)?;
    }
    let default_ref_layers_active = r.flag()?;
    let ptls_minus1 = r.ue()?;
    if ptls_minus1 > 63 {
        return Err(Bad::Broken("VPS profile count"));
    }
    for _ in if base_internal { 2 } else { 1 }..=ptls_minus1 {
        let present = r.flag()?;
        ptl(r, present, max_sub_layers_minus1)?;
    }
    let mut rep = None;
    // The output layer sets and representation formats, for the usual
    // layout: layer sets {0} and {0, 1}, no added output layer sets.
    if layer_sets_minus1 == 1 && layer_set1 == (1 | 1 << layer_id) {
        let add_olss = r.ue()?;
        let default_output = r.u(2)?;
        if add_olss == 0 && default_output <= 2 {
            // Which of the two layers the second output layer set outputs.
            let outputs = match default_output {
                0 => (true, true),
                1 => (false, true),
                _ => (r.flag()?, r.flag()?),
            };
            if ptls_minus1 > 0 {
                let w = ceil_log2(ptls_minus1 + 1);
                r.u(w)?;
                r.u(w)?;
            }
            // alt_output_layer_flag: one output layer, the second.
            if outputs == (false, true) {
                r.flag()?;
            }
            let formats_minus1 = r.ue()?;
            if formats_minus1 == 0 {
                let width = r.u(16)?;
                let height = r.u(16)?;
                if r.flag()? {
                    let chroma_format_idc = r.u(2)?;
                    let separate_colour_plane = chroma_format_idc == 3 && r.flag()?;
                    let luma = r.u(4)? + 8;
                    let chroma = r.u(4)? + 8;
                    rep = Some(RepFormat {
                        width,
                        height,
                        chroma_format_idc,
                        separate_colour_plane,
                        bit_depth: (luma, chroma),
                    });
                }
            }
        }
    }
    Ok(VpsExt {
        layer_id,
        view_ids,
        dependent,
        default_ref_layers_active,
        base_sub_layers_max_minus1,
        max_tid_il_ref_pics_plus1,
        rep,
    })
}

/// Where an SPS's fields the rewrite changes are.
#[derive(Clone, Debug, Default)]
pub(crate) struct SpsAt {
    pub level: Option<usize>,
    pub poc_lsb: (usize, usize),
    pub ordering: Option<(usize, usize)>,
    pub long_term: (usize, usize),
}

#[derive(Clone, Debug)]
pub(crate) struct Sps {
    pub id: u32,
    pub max_sub_layers_minus1: u32,
    pub rep: RepFormat,
    pub log2_max_poc_lsb: u32,
    /// sps_max_dec_pic_buffering_minus1 + 1 and sps_max_num_reorder_pics of
    /// the highest sub-layer, when the SPS has them.
    pub dpb: Option<(u32, u32)>,
    pub log2_min_cb: u32,
    pub log2_ctb: u32,
    /// The fields from the coding block sizes to the PCM ones and strong
    /// intra smoothing, which both views must share: they decode with one
    /// SPS.
    pub coding: Vec<u32>,
    pub scaling: Option<(Vec<u8>, usize)>,
    pub infer_scaling: bool,
    pub sao: bool,
    pub st_rps: Vec<StRps>,
    /// lt_ref_pic_poc_lsb_sps and used_by_curr_pic_lt_sps_flag, when
    /// long-term pictures are present.
    pub long_term: Option<Vec<(u32, bool)>>,
    pub temporal_mvp: bool,
    pub range_extension: Option<(Vec<u8>, usize)>,
    pub at: SpsAt,
    pub rbsp: Vec<u8>,
}

impl Sps {
    pub(crate) fn chroma_array_type(&self) -> u32 {
        if self.rep.separate_colour_plane {
            0
        } else {
            self.rep.chroma_format_idc
        }
    }

    pub(crate) fn ctbs(&self) -> u32 {
        let ctb = 1 << self.log2_ctb;
        self.rep.width.div_ceil(ctb) * self.rep.height.div_ceil(ctb)
    }
}

/// An SPS, of the first layer or the second (whose multi-layer extension
/// form takes its picture format from `ext`).
pub(crate) fn sps(rbsp: &[u8], layer: u8, ext: Option<&VpsExt>, vps_sub: u32) -> R<Sps> {
    let mut r = Reader::new(rbsp, 16);
    let mut at = SpsAt::default();
    r.u(4)?;
    let sub = r.u(3)?;
    let multi = layer > 0 && sub == 7;
    let max_sub_layers_minus1 = if multi { vps_sub } else { sub };
    if max_sub_layers_minus1 > 6 {
        return Err(Bad::Broken("SPS sub-layers"));
    }
    if !multi {
        r.flag()?;
        at.level = Some(ptl(&mut r, true, max_sub_layers_minus1)?);
    }
    let id = r.ue()?;
    if id > 15 {
        return Err(Bad::Broken("SPS ID"));
    }
    let rep = if multi {
        if r.flag()? && r.u(8)? != 0 {
            return unsupported("several picture formats");
        }
        let Some(rep) = ext.and_then(|e| e.rep) else {
            return unsupported("second view's picture format");
        };
        rep
    } else {
        let chroma_format_idc = r.ue()?;
        let separate_colour_plane = chroma_format_idc == 3 && r.flag()?;
        let width = r.ue()?;
        let height = r.ue()?;
        if r.flag()? {
            for _ in 0..4 {
                r.ue()?;
            }
        }
        let luma = r.ue()? + 8;
        let chroma = r.ue()? + 8;
        RepFormat {
            width,
            height,
            chroma_format_idc,
            separate_colour_plane,
            bit_depth: (luma, chroma),
        }
    };
    if rep.separate_colour_plane {
        return unsupported("separate colour planes");
    }
    let from = r.pos();
    let log2_max_poc_lsb = r.ue()? + 4;
    at.poc_lsb = (from, r.pos());
    if log2_max_poc_lsb > 16 {
        return Err(Bad::Broken("POC LSB size"));
    }
    let mut dpb = None;
    if !multi {
        let from = r.pos();
        let all = r.flag()?;
        for _ in if all { 0 } else { max_sub_layers_minus1 }..=max_sub_layers_minus1 {
            let pictures = r.ue()? + 1;
            let reorder = r.ue()?;
            r.ue()?;
            dpb = Some((pictures, reorder));
        }
        at.ordering = Some((from, r.pos()));
    }
    let mut coding = Vec::new();
    for _ in 0..6 {
        coding.push(r.ue()?);
    }
    let log2_min_cb = coding[0] + 3;
    let log2_ctb = log2_min_cb + coding[1];
    if log2_ctb > 6 {
        return Err(Bad::Broken("CTB size"));
    }
    let mut scaling = None;
    let mut infer_scaling = false;
    let scaling_enabled = r.flag()?;
    coding.push(u32::from(scaling_enabled));
    if scaling_enabled {
        infer_scaling = multi && r.flag()?;
        if infer_scaling {
            r.u(6)?;
        } else if r.flag()? {
            let from = r.pos();
            scaling_list_data(&mut r)?;
            scaling = Some(bits(rbsp, from, r.pos()));
        }
    }
    let amp = r.flag()?;
    let sao = r.flag()?;
    coding.extend([u32::from(amp), u32::from(sao)]);
    if r.flag()? {
        coding.push(1);
        coding.extend([r.u(4)?, r.u(4)?, r.ue()?, r.ue()?, u32::from(r.flag()?)]);
    } else {
        coding.push(0);
    }
    let sets = r.ue()? as usize;
    if sets > 64 {
        return Err(Bad::Broken("RPS count"));
    }
    let mut st = Vec::with_capacity(sets);
    for i in 0..sets {
        let set = st_rps(&mut r, i, &st, false)?;
        st.push(set);
    }
    let from = r.pos();
    let long_term = if r.flag()? {
        let n = r.ue()?;
        if n > 32 {
            return Err(Bad::Broken("long-term count"));
        }
        let mut lt = Vec::new();
        for _ in 0..n {
            lt.push((r.u(log2_max_poc_lsb)?, r.flag()?));
        }
        Some(lt)
    } else {
        None
    };
    at.long_term = (from, r.pos());
    let temporal_mvp = r.flag()?;
    coding.push(u32::from(r.flag()?));
    let mut range_extension = None;
    if r.flag()? {
        vui(&mut r, max_sub_layers_minus1)?;
    }
    if r.flag()? {
        let range = r.flag()?;
        let multilayer = r.flag()?;
        let three_d = r.flag()?;
        let scc = r.flag()?;
        r.u(4)?;
        if three_d || scc {
            return unsupported("3D-HEVC or screen content coding");
        }
        if range {
            let from = r.pos();
            skip(&mut r, 9)?;
            range_extension = Some(bits(rbsp, from, r.pos()));
        }
        if multilayer {
            r.flag()?;
        }
    }
    Ok(Sps {
        id,
        max_sub_layers_minus1,
        rep,
        log2_max_poc_lsb,
        dpb,
        log2_min_cb,
        log2_ctb,
        coding,
        scaling,
        infer_scaling,
        sao,
        st_rps: st,
        long_term,
        temporal_mvp,
        range_extension,
        at,
        rbsp: rbsp.to_vec(),
    })
}

/// Where a PPS's fields the rewrite changes are.
#[derive(Clone, Debug, Default)]
pub(crate) struct PpsAt {
    /// After pps_seq_parameter_set_id.
    pub ids: usize,
    pub lists_modification: usize,
    /// pps_extension_present_flag.
    pub extension: usize,
    pub range: Option<(usize, usize)>,
}

#[derive(Clone, Debug)]
pub(crate) struct Pps {
    pub id: u32,
    pub sps_id: u32,
    pub dependent_slices: bool,
    pub output_flag_present: bool,
    pub extra_slice_header_bits: u32,
    pub cabac_init_present: bool,
    pub num_ref_idx_default: [u32; 2],
    pub slice_chroma_qp_offsets: bool,
    pub weighted_pred: bool,
    pub weighted_bipred: bool,
    pub tiles: bool,
    pub wavefronts: bool,
    pub loop_filter_across_slices: bool,
    pub deblocking_override: bool,
    pub deblocking_disabled: bool,
    pub lists_modification: bool,
    pub slice_header_extension: bool,
    pub chroma_qp_offset_list: bool,
    /// Of a multi-layer extension: POC reset information may be in slice
    /// headers.
    pub poc_reset_info: bool,
    pub at: PpsAt,
    pub rbsp: Vec<u8>,
}

pub(crate) fn pps(rbsp: &[u8]) -> R<Pps> {
    let mut r = Reader::new(rbsp, 16);
    let id = r.ue()?;
    let sps_id = r.ue()?;
    if id > 63 || sps_id > 15 {
        return Err(Bad::Broken("PPS IDs"));
    }
    let mut at = PpsAt {
        ids: r.pos(),
        ..PpsAt::default()
    };
    let dependent_slices = r.flag()?;
    let output_flag_present = r.flag()?;
    let extra_slice_header_bits = r.u(3)?;
    r.flag()?;
    let cabac_init_present = r.flag()?;
    let num_ref_idx_default = [r.ue()? + 1, r.ue()? + 1];
    if num_ref_idx_default.iter().any(|&n| n > 15) {
        return Err(Bad::Broken("reference count"));
    }
    r.se()?;
    r.flag()?;
    let transform_skip = r.flag()?;
    if r.flag()? {
        r.ue()?;
    }
    r.se()?;
    r.se()?;
    let slice_chroma_qp_offsets = r.flag()?;
    let weighted_pred = r.flag()?;
    let weighted_bipred = r.flag()?;
    r.flag()?;
    let tiles = r.flag()?;
    let wavefronts = r.flag()?;
    if tiles {
        let columns = r.ue()?;
        let rows = r.ue()?;
        if columns > 255 || rows > 255 {
            return Err(Bad::Broken("tile count"));
        }
        if !r.flag()? {
            for _ in 0..columns + rows {
                r.ue()?;
            }
        }
        r.flag()?;
    }
    let loop_filter_across_slices = r.flag()?;
    let mut deblocking_override = false;
    let mut deblocking_disabled = false;
    if r.flag()? {
        deblocking_override = r.flag()?;
        deblocking_disabled = r.flag()?;
        if !deblocking_disabled {
            r.se()?;
            r.se()?;
        }
    }
    if r.flag()? {
        scaling_list_data(&mut r)?;
    }
    at.lists_modification = r.pos();
    let lists_modification = r.flag()?;
    r.ue()?;
    let slice_header_extension = r.flag()?;
    at.extension = r.pos();
    let mut chroma_qp_offset_list = false;
    let mut poc_reset_info = false;
    if r.flag()? {
        let range = r.flag()?;
        let multilayer = r.flag()?;
        let three_d = r.flag()?;
        let scc = r.flag()?;
        r.u(4)?;
        if three_d || scc {
            return unsupported("3D-HEVC or screen content coding");
        }
        if range {
            let from = r.pos();
            if transform_skip {
                r.ue()?;
            }
            r.flag()?;
            chroma_qp_offset_list = r.flag()?;
            if chroma_qp_offset_list {
                r.ue()?;
                let n = r.ue()?;
                if n > 5 {
                    return Err(Bad::Broken("chroma QP offset list"));
                }
                for _ in 0..=n {
                    r.se()?;
                    r.se()?;
                }
            }
            r.ue()?;
            r.ue()?;
            at.range = Some((from, r.pos()));
        }
        if multilayer {
            poc_reset_info = r.flag()?;
            if r.flag()? {
                return unsupported("scaling lists inferred from the base view");
            }
            if r.ue()? != 0 {
                return unsupported("reference layer offsets");
            }
            if r.flag()? {
                return unsupported("colour mapping");
            }
        }
    }
    Ok(Pps {
        id,
        sps_id,
        dependent_slices,
        output_flag_present,
        extra_slice_header_bits,
        cabac_init_present,
        num_ref_idx_default,
        slice_chroma_qp_offsets,
        weighted_pred,
        weighted_bipred,
        tiles,
        wavefronts,
        loop_filter_across_slices,
        deblocking_override,
        deblocking_disabled,
        lists_modification,
        slice_header_extension,
        chroma_qp_offset_list,
        poc_reset_info,
        at,
        rbsp: rbsp.to_vec(),
    })
}

/// The left and right view IDs of the first reference display, from a
/// 3D reference displays information message (H.265 G.14.2.3) in a prefix
/// SEI NAL unit's RBSP, as iPhones mark which view is which eye.
pub(crate) fn reference_displays(rbsp: &[u8]) -> Option<(u32, u32)> {
    let (_, payload) = crate::nal::sei_messages(rbsp.get(2..)?).find(|&(kind, _)| kind == 176)?;
    let mut r = Reader::new(payload, 0);
    let mut read = || -> R<(u32, u32)> {
        r.ue()?;
        if r.flag()? {
            r.ue()?;
        }
        r.ue()?;
        Ok((r.ue()?, r.ue()?))
    };
    read().ok()
}

/// A long-term reference in a slice header: the LSBs of its picture order
/// count, and its MSB cycle when given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LongTerm {
    pub lsb: u32,
    pub used: bool,
    pub msb_cycle: Option<u32>,
}

/// Where a slice segment header's fields the rewrite changes are.
#[derive(Clone, Debug, Default)]
pub(crate) struct SliceAt {
    pub no_output: Option<usize>,
    pub pps_id: (usize, usize),
    /// slice_pic_order_cnt_lsb (or where it would be), to after
    /// slice_temporal_mvp_enabled_flag.
    pub poc: usize,
    pub refs_end: usize,
    /// After the inter-layer prediction fields.
    pub inter_layer_end: usize,
    pub lists_modification: (usize, usize),
    /// Before byte_alignment().
    pub end: usize,
    /// The slice data's first byte.
    pub data: usize,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Slice {
    pub first: bool,
    pub pps_id: u32,
    pub dependent: bool,
    pub slice_type: u32,
    pub poc_lsb: Option<u32>,
    pub st: Option<StRps>,
    pub lt: Vec<LongTerm>,
    pub temporal_mvp: bool,
    /// The second view predicts from the base view's picture.
    pub inter_layer: bool,
    pub num_ref_idx: [u32; 2],
    pub list_entry: [Option<Vec<u32>>; 2],
    pub collocated_from_l0: bool,
    pub collocated_ref_idx: u32,
    pub at: SliceAt,
}

pub(crate) const B_SLICE: u32 = 0;
pub(crate) const P_SLICE: u32 = 1;

impl Slice {
    pub(crate) fn lists(&self) -> usize {
        match self.slice_type {
            B_SLICE => 2,
            P_SLICE => 1,
            _ => 0,
        }
    }
}

/// The first view's pictures the second may predict from, at TemporalId
/// `tid` (F.7.4.7.1, NumActiveRefLayerPics with one direct reference
/// layer).
pub(crate) fn inter_layer_active(ext: &VpsExt, tid: u32, flag: bool) -> bool {
    if !ext.dependent {
        return false;
    }
    if ext.default_ref_layers_active {
        ext.base_sub_layers_max_minus1 >= tid && (tid == 0 || ext.max_tid_il_ref_pics_plus1 > tid)
    } else {
        flag
    }
}

/// A slice segment header of `rbsp`, a slice NAL unit with header `h`.
pub(crate) fn slice(
    rbsp: &[u8],
    h: Header,
    pps: &Pps,
    sps: &Sps,
    ext: Option<&VpsExt>,
) -> R<Slice> {
    let mut r = Reader::new(rbsp, 16);
    let mut s = Slice {
        first: r.flag()?,
        ..Slice::default()
    };
    if h.irap() {
        s.at.no_output = Some(r.pos());
        r.flag()?;
    }
    let from = r.pos();
    s.pps_id = r.ue()?;
    s.at.pps_id = (from, r.pos());
    if !s.first {
        if pps.dependent_slices {
            s.dependent = r.flag()?;
        }
        r.u(ceil_log2(sps.ctbs()))?;
    }
    if !s.dependent {
        r.u(pps.extra_slice_header_bits)?;
        s.slice_type = r.ue()?;
        if s.slice_type > 2 {
            return Err(Bad::Broken("slice type"));
        }
        if pps.output_flag_present {
            r.flag()?;
        }
        s.at.poc = r.pos();
        if h.layer > 0 || !h.idr() {
            s.poc_lsb = Some(r.u(sps.log2_max_poc_lsb)?);
        }
        if !h.idr() {
            s.st = Some(if r.flag()? {
                let n = sps.st_rps.len() as u32;
                if n == 0 {
                    return Err(Bad::Broken("no RPS in the SPS"));
                }
                let i = r.u(ceil_log2(n))? as usize;
                sps.st_rps.get(i).cloned().ok_or(Bad::Broken("RPS index"))?
            } else {
                st_rps(&mut r, sps.st_rps.len(), &sps.st_rps, true)?
            });
            if let Some(candidates) = &sps.long_term {
                let from_sps = if candidates.is_empty() { 0 } else { r.ue()? };
                let in_header = r.ue()?;
                if from_sps + in_header > 32 {
                    return Err(Bad::Broken("long-term count"));
                }
                let mut cycle = 0;
                for i in 0..from_sps + in_header {
                    let (lsb, used) = if i < from_sps {
                        let n = candidates.len() as u32;
                        let k = r.u(ceil_log2(n))? as usize;
                        *candidates.get(k).ok_or(Bad::Broken("long-term index"))?
                    } else {
                        (r.u(sps.log2_max_poc_lsb)?, r.flag()?)
                    };
                    let present = r.flag()?;
                    let delta = if present { r.ue()? } else { 0 };
                    cycle = if i == 0 || i == from_sps {
                        delta
                    } else {
                        cycle + delta
                    };
                    let msb_cycle = present.then_some(cycle);
                    s.lt.push(LongTerm {
                        lsb,
                        used,
                        msb_cycle,
                    });
                }
            }
            if sps.temporal_mvp {
                s.temporal_mvp = r.flag()?;
            }
        }
        s.at.refs_end = r.pos();
        if h.layer > 0 {
            let Some(ext) = ext else {
                return Err(Bad::Broken("second layer without a VPS extension"));
            };
            let flag = ext.dependent && !ext.default_ref_layers_active && r.flag()?;
            s.inter_layer = inter_layer_active(ext, u32::from(h.tid), flag);
        }
        s.at.inter_layer_end = r.pos();
        let (mut sao_luma, mut sao_chroma) = (false, false);
        if sps.sao {
            sao_luma = r.flag()?;
            if sps.chroma_array_type() != 0 {
                sao_chroma = r.flag()?;
            }
        }
        let lists = s.lists();
        if lists > 0 {
            s.num_ref_idx = pps.num_ref_idx_default;
            if lists == 1 {
                s.num_ref_idx[1] = 0;
            }
            if r.flag()? {
                for n in s.num_ref_idx.iter_mut().take(lists) {
                    *n = r.ue()? + 1;
                }
                if s.num_ref_idx.iter().any(|&n| n > 15) {
                    return Err(Bad::Broken("reference count"));
                }
            }
            let total = s.total_curr();
            s.at.lists_modification.0 = r.pos();
            if pps.lists_modification && total > 1 {
                for l in 0..lists {
                    if r.flag()? {
                        let mut entries = Vec::new();
                        for _ in 0..s.num_ref_idx[l] {
                            entries.push(r.u(ceil_log2(total))?);
                        }
                        s.list_entry[l] = Some(entries);
                    }
                }
            }
            s.at.lists_modification.1 = r.pos();
            if lists == 2 {
                r.flag()?;
            }
            if pps.cabac_init_present {
                r.flag()?;
            }
            s.collocated_from_l0 = true;
            if s.temporal_mvp {
                if lists == 2 {
                    s.collocated_from_l0 = r.flag()?;
                }
                let n = s.num_ref_idx[usize::from(!s.collocated_from_l0)];
                if n > 1 {
                    s.collocated_ref_idx = r.ue()?;
                    if s.collocated_ref_idx >= n {
                        return Err(Bad::Broken("collocated reference"));
                    }
                }
            }
            if (pps.weighted_pred && lists == 1) || (pps.weighted_bipred && lists == 2) {
                pred_weight_table(
                    &mut r,
                    sps.chroma_array_type() != 0,
                    &s.num_ref_idx[..lists],
                )?;
            }
            r.ue()?;
        }
        r.se()?;
        if pps.slice_chroma_qp_offsets {
            r.se()?;
            r.se()?;
        }
        if pps.chroma_qp_offset_list {
            r.flag()?;
        }
        let mut deblocking_disabled = pps.deblocking_disabled;
        if pps.deblocking_override && r.flag()? {
            deblocking_disabled = r.flag()?;
            if !deblocking_disabled {
                r.se()?;
                r.se()?;
            }
        }
        if pps.loop_filter_across_slices && (sao_luma || sao_chroma || !deblocking_disabled) {
            r.flag()?;
        }
    }
    if pps.tiles || pps.wavefronts {
        let n = r.ue()?;
        if n > 1 << 16 {
            return Err(Bad::Broken("entry point count"));
        }
        if n > 0 {
            let len = r.ue()? + 1;
            if len > 32 {
                return Err(Bad::Broken("entry point size"));
            }
            for _ in 0..n {
                r.u(len)?;
            }
        }
    }
    if pps.slice_header_extension {
        let len = r.ue()?;
        if h.layer > 0 && len > 0 {
            if pps.poc_reset_info && Reader::new(rbsp, r.pos()).u(2)? != 0 {
                return unsupported("POC reset");
            }
            if !pps.poc_reset_info {
                return unsupported("multi-layer slice header extension");
            }
        }
        skip(&mut r, 8 * len as usize)?;
    }
    s.at.end = r.pos();
    if !r.flag()? {
        return Err(Bad::Broken("slice header alignment"));
    }
    while !r.pos().is_multiple_of(8) {
        if r.flag()? {
            return Err(Bad::Broken("slice header alignment"));
        }
    }
    s.at.data = r.pos() / 8;
    Ok(s)
}

impl Slice {
    /// NumPicTotalCurr: the pictures the current one may predict from.
    pub(crate) fn total_curr(&self) -> u32 {
        let st = self
            .st
            .as_ref()
            .map_or(0, |s| s.deltas().filter(|&(_, used)| used).count());
        let lt = self.lt.iter().filter(|l| l.used).count();
        (st + lt) as u32 + u32::from(self.inter_layer)
    }
}

fn pred_weight_table(r: &mut Reader, chroma: bool, refs: &[u32]) -> R<()> {
    r.ue()?;
    if chroma {
        r.se()?;
    }
    for &n in refs {
        let luma: Vec<bool> = (0..n).map(|_| r.flag()).collect::<R<_>>()?;
        let chroma_flags: Vec<bool> = if chroma {
            (0..n).map(|_| r.flag()).collect::<R<_>>()?
        } else {
            vec![false; n as usize]
        };
        for (l, c) in luma.into_iter().zip(chroma_flags) {
            if l {
                r.se()?;
                r.se()?;
            }
            if c {
                for _ in 0..4 {
                    r.se()?;
                }
            }
        }
    }
    Ok(())
}
