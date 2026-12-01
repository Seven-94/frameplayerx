//! Each access unit rewritten, without decoding it, into plain HEVC
//! pictures: the base view's, a stand-in copy of it when needed, and the
//! second view's ([`Rewriter`]). The slice data is kept as it is; slice
//! headers and parameter sets are rewritten so that the HEVC decoding
//! process gives the very pictures MV-HEVC's does:
//!
//! - the base view keeps its picture order counts, and the second view's
//!   are [`SECOND`] above them, so every picture predicts across the same
//!   distances as in its own view (HEVC scales motion vectors by them);
//! - every reference picture set is spelled out in the slice header, each
//!   view's own pictures as it has them and the other view's kept too, but
//!   not used;
//! - the base picture the second view predicts from is a long-term
//!   reference for it, as MV-HEVC treats it. A long-term picture can't be a
//!   short-term reference again, so when later base pictures may predict
//!   from it, a copy of it ([`super::copy`]) stands in, decoded but not
//!   shown;
//! - the second view's reference lists are spelled out to be MV-HEVC's,
//!   whose inter-layer picture sits between the short-term ones;
//! - the stream declares no reordering, so pictures come out of the decoder
//!   in decoding order, each base picture just before its second view's,
//!   however far apart their picture order counts are.
//!
//! The rewrite gives up, and the stream decodes in software, on more than
//! two views, views of different coding parameters, temporal motion vector
//! prediction from a copied base picture, and POC resets.

use super::copy;
use super::syntax::{self, Header, LongTerm, Pps, R, Slice, Sps, Vps};
use crate::mvc::Bad;
use crate::mvc::bits::{Writer, escape_into, stop_bit, unescape};
use std::collections::HashMap;

/// How far above its base picture's a second view picture's picture order
/// count is put, and a copy's.
pub(crate) const SECOND: i32 = 1 << 14;
const COPY: i32 = 1 << 13;
/// The merged stream's slice_pic_order_cnt_lsb size.
const POC_BITS: u32 = 16;
/// Picture parameter set IDs: the second view's are its own above
/// [`SECOND_PPS`], the copies' [`COPY_PPS`].
const SECOND_PPS: u32 = 32;
const COPY_PPS: u32 = 63;
/// The merged stream's general_level_idc at least: level 6.1, whose
/// largest DPB holds the pictures of both views at their usual sizes.
const LEVEL: u32 = 183;

fn unsupported<T>(what: &str) -> R<T> {
    Err(Bad::Unsupported(what.to_string()))
}

/// What a picture of the merged stream is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    Base,
    /// A stand-in for the base picture, not shown.
    Copy,
    Second,
}

/// A picture of the merged stream: its NAL units, Annex B.
pub(crate) struct Picture {
    pub data: Vec<u8>,
    pub slot: Slot,
    pub key: bool,
    /// The picture order count in its view.
    pub poc: i32,
}

/// A reference picture: its picture order count in its view and in the
/// merged stream, and whether it is long-term there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ref {
    poc: i32,
    merged: i32,
    long_term: bool,
}

/// A slice NAL unit as it came: its header, RBSP and bytes.
type Raw = (Header, Vec<u8>, Vec<u8>);

/// A slice NAL unit's header and RBSP, and its header as read.
struct Unit {
    h: Header,
    rbsp: Vec<u8>,
    nal: Vec<u8>,
    slice: Slice,
}

/// A picture's references: those it predicts from, kept in its view's
/// order (short-term before, short-term after, long-term), with whether it
/// uses each.
#[derive(Default)]
struct Own {
    before: Vec<(Ref, bool)>,
    after: Vec<(Ref, bool)>,
    long_term: Vec<(Ref, bool)>,
}

impl Own {
    fn all(&self) -> impl Iterator<Item = (Ref, bool)> + '_ {
        self.before
            .iter()
            .chain(&self.after)
            .chain(&self.long_term)
            .copied()
    }

    fn kept(&self) -> Vec<Ref> {
        self.all().map(|(r, _)| r).collect()
    }
}

/// Picture width and height, and log2 of the coding tree block and the
/// smallest coding block.
type Geometry = (u32, u32, u32, u32);

#[derive(Default)]
pub(crate) struct Rewriter {
    vps: Option<Vps>,
    sps: [HashMap<u32, Sps>; 2],
    pps: [HashMap<u32, Pps>; 2],
    /// The base view's PPS NAL units as they came.
    base_pps_nals: HashMap<u32, Vec<u8>>,
    started: bool,
    /// The next picture starts decoding (NoRaslOutputFlag).
    first: bool,
    /// Decoding started at a CRA picture: its RASL pictures are left out.
    skip_rasl: bool,
    base: Vec<Ref>,
    second: Vec<Ref>,
    prev_tid0: i32,
    merged_prev_tid0: Option<i32>,
    /// The merged SPS's DPB size, and whether it enables temporal motion
    /// vector prediction (either view's does, so every slice says whether
    /// it uses it).
    dpb: u32,
    temporal_mvp: bool,
    /// A copy picture's slice data, for the picture geometry it was made
    /// for.
    copy_data: Option<(Geometry, Vec<u8>)>,
    /// The left and right view IDs the stream's reference displays message
    /// gives.
    eyes: Option<(u32, u32)>,
    /// The base view's sps_max_num_reorder_pics: how many pictures to hold
    /// to give frames in display order.
    pub(crate) reorder: u32,
}

impl Rewriter {
    pub(crate) fn new() -> Rewriter {
        Rewriter {
            first: true,
            ..Rewriter::default()
        }
    }

    /// Starts again at the next IRAP access unit (after a seek, or a
    /// damaged one).
    pub(crate) fn restart(&mut self) {
        self.started = false;
        self.first = true;
        self.skip_rasl = false;
        self.base.clear();
        self.second.clear();
        self.prev_tid0 = 0;
        self.merged_prev_tid0 = None;
    }

    /// Whether the base view is the right eye, as the stream's reference
    /// displays message says (iPhones'). Unsaid, it is the left.
    pub(crate) fn base_is_right(&self) -> bool {
        let views = self
            .vps
            .as_ref()
            .and_then(|v| v.ext.as_ref())
            .map(|e| e.view_ids);
        match (self.eyes, views) {
            (Some((left, right)), Some((base, second))) => {
                base != second && right == base && left == second
            }
            _ => false,
        }
    }

    fn second_layer(&self) -> Option<u8> {
        self.vps.as_ref()?.ext.as_ref().map(|e| e.layer_id)
    }

    /// Takes a VPS, SPS or PPS, from the stream's configuration or its
    /// packets.
    pub(crate) fn parameter_set(&mut self, nal: &[u8]) -> R<()> {
        let Some(h) = syntax::header(nal) else {
            return Ok(());
        };
        let rbsp = unescape(nal);
        let layer = match h.layer {
            0 => 0,
            l if Some(l) == self.second_layer() => 1,
            _ => return Ok(()),
        };
        match h.kind {
            syntax::VPS if layer == 0 => {
                self.vps = Some(syntax::vps(&rbsp)?);
            }
            syntax::SPS => {
                let vps = self.vps.as_ref();
                let ext = vps.and_then(|v| v.ext.as_ref());
                let sub = vps.map_or(0, |v| v.max_sub_layers_minus1);
                let sps = syntax::sps(&rbsp, h.layer, ext, sub)?;
                self.sps[layer].insert(sps.id, sps);
            }
            syntax::SEI_PREFIX if layer == 0 => {
                if let Some(eyes) = syntax::reference_displays(&rbsp) {
                    self.eyes = Some(eyes);
                }
            }
            syntax::PPS => {
                let pps = syntax::pps(&rbsp)?;
                if layer == 0 {
                    self.base_pps_nals.insert(pps.id, nal.to_vec());
                }
                self.pps[layer].insert(pps.id, pps);
            }
            _ => {}
        }
        Ok(())
    }

    /// Rewrites an access unit's NAL units into pictures of the merged
    /// stream, in decoding order. None before decoding can start (at an
    /// IRAP access unit), and for RASL pictures that can't be decoded.
    pub(crate) fn access_unit<'a>(
        &mut self,
        nals: impl IntoIterator<Item = &'a [u8]>,
    ) -> R<Vec<Picture>> {
        let mut units: [Vec<Raw>; 2] = Default::default();
        let mut end_of_sequence = false;
        for nal in nals {
            let Some(h) = syntax::header(nal) else {
                continue;
            };
            match h.kind {
                syntax::VPS | syntax::SPS | syntax::PPS | syntax::SEI_PREFIX => {
                    self.parameter_set(nal)?;
                }
                syntax::EOS => end_of_sequence = true,
                k if k < 32 => {
                    if h.layer == 0 {
                        units[0].push((h, unescape(nal), nal.to_vec()));
                    } else if Some(h.layer) == self.second_layer() {
                        units[1].push((h, unescape(nal), nal.to_vec()));
                    }
                }
                _ => {}
            }
        }
        let pictures = self.pictures(units);
        if end_of_sequence {
            self.restart();
        }
        pictures
    }

    fn parse(&self, layer: usize, units: Vec<Raw>) -> R<Vec<Unit>> {
        let ext = self.vps.as_ref().and_then(|v| v.ext.as_ref());
        units
            .into_iter()
            .map(|(h, rbsp, nal)| {
                let pps_id = slice_pps_id(&rbsp, h)?;
                let pps = self.pps[layer]
                    .get(&pps_id)
                    .ok_or(Bad::Broken("slice of a missing PPS"))?;
                let sps = self.sps[layer]
                    .get(&pps.sps_id)
                    .ok_or(Bad::Broken("PPS of a missing SPS"))?;
                let slice = syntax::slice(&rbsp, h, pps, sps, ext.filter(|_| layer == 1))?;
                Ok(Unit {
                    h,
                    rbsp,
                    nal,
                    slice,
                })
            })
            .collect()
    }

    fn layer_sps(&self, layer: usize, unit: &Unit) -> R<&Sps> {
        let pps = self.pps[layer]
            .get(&unit.slice.pps_id)
            .ok_or(Bad::Broken("slice of a missing PPS"))?;
        self.sps[layer]
            .get(&pps.sps_id)
            .ok_or(Bad::Broken("PPS of a missing SPS"))
    }

    fn pictures(&mut self, units: [Vec<Raw>; 2]) -> R<Vec<Picture>> {
        let [base_units, second_units] = units;
        let Some(&(hb, _, _)) = base_units.first() else {
            return if second_units.is_empty() {
                Ok(Vec::new())
            } else {
                Err(Bad::Broken("second view without a base picture"))
            };
        };
        if !self.started {
            if !hb.irap() {
                return Ok(Vec::new());
            }
            self.started = true;
            self.first = true;
        }
        if hb.irap() {
            self.skip_rasl = !hb.idr() && (self.first || hb.bla());
        }
        if hb.rasl() && self.skip_rasl {
            return Ok(Vec::new());
        }
        let base = self.parse(0, base_units)?;
        let second = self.parse(1, second_units)?;
        if !base[0].slice.first || second.first().is_some_and(|u| !u.slice.first) {
            return Err(Bad::Broken("picture without its first slice"));
        }
        let base_sps = self.layer_sps(0, &base[0])?.clone();
        let second_sps = match second.first() {
            Some(u) => Some(self.layer_sps(1, u)?.clone()),
            None => None,
        };

        // The base view's picture order count (H.265 8.3.1).
        let max = 1i32 << base_sps.log2_max_poc_lsb;
        let restart = hb.irap() && (self.first || hb.idr() || hb.bla());
        let poc = if hb.idr() {
            0
        } else {
            let lsb = base[0].slice.poc_lsb.unwrap_or(0) as i32;
            let msb = if restart {
                0
            } else {
                let prev_lsb = self.prev_tid0 & (max - 1);
                let prev_msb = self.prev_tid0 - prev_lsb;
                if lsb < prev_lsb && prev_lsb - lsb >= max / 2 {
                    prev_msb + max
                } else if lsb > prev_lsb && lsb - prev_lsb > max / 2 {
                    prev_msb - max
                } else {
                    prev_msb
                }
            };
            msb + lsb
        };
        if hb.tid == 0 && !hb.rasl() && !hb.radl() && !hb.sub_layer_non_reference() {
            self.prev_tid0 = poc;
        }
        if restart {
            self.base.clear();
            self.second.clear();
        }
        let base_own = resolve(&self.base, poc, &base[0].slice, max, hb.irap())?;

        // The second view's picture, of the same picture order count.
        let mut second_own = Own::default();
        let mut inter_layer = None;
        let mut copy = false;
        if let (Some(u), Some(sps)) = (second.first(), &second_sps) {
            let emax = 1i32 << sps.log2_max_poc_lsb;
            if u.slice
                .poc_lsb
                .is_some_and(|lsb| lsb as i32 != poc & (emax - 1))
            {
                return unsupported("views of different picture order counts");
            }
            if hb.tid > u.h.tid {
                return Err(Bad::Broken("views of different temporal IDs"));
            }
            if u.h.idr() {
                self.second.clear();
            }
            second_own = resolve(&self.second, poc, &u.slice, emax, u.h.irap())?;
            if u.slice.inter_layer {
                copy = !(hb.sub_layer_non_reference()
                    && u32::from(hb.tid) == base_sps.max_sub_layers_minus1);
                inter_layer = Some(Ref {
                    poc,
                    merged: if copy { poc + COPY } else { poc },
                    long_term: true,
                });
            }
        }
        // A base picture the second view predicts from directly is no
        // sub-layer non-reference picture in the merged stream.
        let promote = inter_layer.is_some() && !copy;
        let base_kind = if promote { hb.kind | 1 } else { hb.kind };

        let mut out = Vec::new();
        let sets = if hb.irap() || self.first {
            let second_sets = second_sps
                .clone()
                .or_else(|| self.sps[1].values().next().cloned());
            self.merged_sets(&base_sps, second_sets.as_ref())?
        } else {
            Vec::new()
        };
        self.first = false;

        // The base picture, keeping the second view's references too.
        let mut refs: Vec<(Ref, bool)> = base_own.all().collect();
        refs.extend(self.second.iter().map(|&r| (r, false)));
        let slnr = hb.sub_layer_non_reference() && !promote;
        let tid0 = hb.tid == 0 && !hb.rasl() && !hb.radl() && !slnr;
        self.check_poc(poc, tid0, hb.idr())?;
        self.check_dpb(refs.len())?;
        let mut data = sets;
        for u in &base {
            if hb.idr() || u.slice.dependent {
                let mut nal = u.nal.clone();
                nal[0] = base_kind << 1 | (nal[0] & 0x81);
                push_nal(&mut data, &nal);
            } else {
                let h = Header {
                    kind: base_kind,
                    ..u.h
                };
                push_rbsp(&mut data, &self.base_slice(u, h, &base_sps, poc, &refs)?);
            }
        }
        out.push(Picture {
            data,
            slot: Slot::Base,
            key: hb.irap(),
            poc,
        });
        self.base = base_own.kept();
        let b = Ref {
            poc,
            merged: poc,
            long_term: false,
        };
        let Some(he) = second.first().map(|u| u.h) else {
            self.base.push(b);
            return Ok(out);
        };

        if copy {
            let mut refs = vec![(b, true)];
            refs.extend(self.base.iter().map(|&r| (r, false)));
            refs.extend(self.second.iter().map(|&r| (r, false)));
            self.check_poc(poc + COPY, he.tid == 0, false)?;
            self.check_dpb(refs.len())?;
            let mut data = Vec::new();
            push_rbsp(
                &mut data,
                &self.copy_slice(&base_sps, he.tid, poc + COPY, &refs)?,
            );
            out.push(Picture {
                data,
                slot: Slot::Copy,
                key: false,
                poc,
            });
        }

        // The second view's picture: its own references, the base picture
        // (or its copy) as long-term, and the base view's kept.
        let merged = poc + SECOND;
        let mut refs: Vec<(Ref, bool)> = second_own
            .before
            .iter()
            .chain(&second_own.after)
            .copied()
            .collect();
        refs.extend(inter_layer.map(|r| (r, true)));
        refs.extend(second_own.long_term.iter().copied());
        let mut base_after = self.base.clone();
        base_after.push(inter_layer.filter(|_| !copy).unwrap_or(b));
        refs.extend(
            base_after
                .iter()
                .filter(|r| Some(**r) != inter_layer)
                .map(|&r| (r, false)),
        );
        let tid0 = he.tid == 0 && !he.sub_layer_non_reference();
        self.check_poc(merged, tid0, false)?;
        self.check_dpb(refs.len())?;
        let mut data = Vec::new();
        for u in &second {
            let rbsp =
                self.second_slice(u, &base_sps, merged, &refs, &second_own, inter_layer, copy)?;
            push_rbsp(&mut data, &rbsp);
        }
        out.push(Picture {
            data,
            slot: Slot::Second,
            key: false,
            poc,
        });
        self.base = base_after;
        self.second = second_own.kept();
        self.second.push(Ref {
            poc,
            merged,
            long_term: false,
        });
        Ok(out)
    }

    /// Checks a merged picture order count is near enough the last picture
    /// HEVC derives the next from for its LSBs to say it (H.265 8.3.1).
    fn check_poc(&mut self, merged: i32, tid0: bool, reset: bool) -> R<()> {
        if reset {
            self.merged_prev_tid0 = Some(merged);
            return Ok(());
        }
        if self
            .merged_prev_tid0
            .is_some_and(|p| (merged - p).abs() >= 1 << (POC_BITS - 1))
        {
            return unsupported("picture order counts too far apart");
        }
        if tid0 || self.merged_prev_tid0.is_none() {
            self.merged_prev_tid0 = Some(merged);
        }
        Ok(())
    }

    fn check_dpb(&self, refs: usize) -> R<()> {
        if refs as u32 + 1 > self.dpb {
            return unsupported("too many reference pictures for one DPB");
        }
        Ok(())
    }

    /// The merged stream's parameter sets, Annex B: its VPS and SPS, made
    /// from the base view's, the base view's PPSs, the second view's PPSs,
    /// and the copies' PPS.
    fn merged_sets(&mut self, base: &Sps, second: Option<&Sps>) -> R<Vec<u8>> {
        let Some(vps) = &self.vps else {
            return Err(Bad::Broken("no VPS"));
        };
        if let Some(s) = second {
            let same = s.rep.chroma_format_idc == base.rep.chroma_format_idc
                && (s.rep.width, s.rep.height) == (base.rep.width, base.rep.height)
                && s.rep.bit_depth == base.rep.bit_depth
                && s.coding == base.coding
                && (s.infer_scaling || s.scaling == base.scaling)
                && s.range_extension == base.range_extension;
            if !same {
                return unsupported("views of different coding parameters");
            }
        }
        let Some((base_dpb, reorder)) = base.dpb else {
            return Err(Bad::Broken("base SPS without its DPB size"));
        };
        let second_dpb = second.and_then(|s| s.dpb).map_or(base_dpb, |d| d.0);
        self.dpb = base_dpb + second_dpb + 1;
        if self.dpb > 16 {
            return unsupported("too many reference pictures for one DPB");
        }
        self.reorder = reorder;
        let temporal_mvp = base.temporal_mvp || second.is_some_and(|s| s.temporal_mvp);
        self.temporal_mvp = temporal_mvp;
        let mut out = Vec::new();

        // VPS: one layer, no timing or extension.
        let r = &vps.rbsp;
        let mut w = Writer::new();
        w.copy(r, 0, 22);
        w.u(6, 0);
        w.copy(r, 28, vps.level_at);
        w.u(8, read_bits(r, vps.level_at, 8).max(LEVEL));
        w.copy(r, vps.level_at + 8, vps.ordering_at.0);
        self.ordering(&mut w);
        w.u(6, 0);
        w.ue(0);
        w.flag(false);
        w.flag(false);
        w.trailing();
        push_rbsp(&mut out, &w.into_bytes());

        // SPS: its picture order count LSBs widened, the DPB of both views
        // with no reordering, long-term pictures allowed.
        let r = &base.rbsp;
        let at = &base.at;
        let (Some(level), Some(ordering)) = (at.level, at.ordering) else {
            return Err(Bad::Broken("base SPS in multi-layer form"));
        };
        let Some(stop) = stop_bit(r) else {
            return Err(Bad::Broken("SPS without trailing bits"));
        };
        let mut w = Writer::new();
        w.copy(r, 0, level);
        w.u(8, read_bits(r, level, 8).max(LEVEL));
        w.copy(r, level + 8, at.poc_lsb.0);
        w.ue(POC_BITS - 4);
        w.copy(r, at.poc_lsb.1, ordering.0);
        self.ordering(&mut w);
        w.copy(r, ordering.1, at.long_term.0);
        w.flag(true);
        w.ue(0);
        w.flag(temporal_mvp);
        w.copy(r, at.long_term.1 + 1, stop);
        w.trailing();
        push_rbsp(&mut out, &w.into_bytes());

        for (id, nal) in &self.base_pps_nals {
            if *id >= SECOND_PPS {
                return unsupported("PPS IDs");
            }
            if self.pps[0][id].sps_id == base.id {
                push_nal(&mut out, nal);
            }
        }
        if let Some(s) = second {
            for p in self.pps[1].values().filter(|p| p.sps_id == s.id) {
                if p.id >= COPY_PPS - SECOND_PPS {
                    return unsupported("PPS IDs");
                }
                push_rbsp(&mut out, &second_pps(p, base.id)?);
            }
        }
        push_rbsp(&mut out, &copy_pps(base.id));
        Ok(out)
    }

    /// sub_layer_ordering_info for every sub-layer at once: the merged DPB,
    /// no reordering, no latency limit.
    fn ordering(&self, w: &mut Writer) {
        w.flag(false);
        w.ue(self.dpb - 1);
        w.ue(0);
        w.ue(0);
    }

    fn base_slice(
        &self,
        u: &Unit,
        h: Header,
        sps: &Sps,
        poc: i32,
        refs: &[(Ref, bool)],
    ) -> R<Vec<u8>> {
        let r = &u.rbsp;
        let at = &u.slice.at;
        let mut w = Writer::new();
        w.extend(&h.bytes());
        w.copy(r, 16, at.poc);
        w.u(POC_BITS, lsb(poc));
        write_refs(&mut w, poc, refs, sps.st_rps.len())?;
        if self.temporal_mvp {
            w.flag(u.slice.temporal_mvp);
        }
        w.copy(r, at.refs_end, at.end);
        w.trailing();
        w.extend(&r[at.data..]);
        Ok(w.into_bytes())
    }

    #[allow(clippy::too_many_arguments)]
    fn second_slice(
        &self,
        u: &Unit,
        base_sps: &Sps,
        merged: i32,
        refs: &[(Ref, bool)],
        own: &Own,
        inter_layer: Option<Ref>,
        copy: bool,
    ) -> R<Vec<u8>> {
        let r = &u.rbsp;
        let s = &u.slice;
        let at = &s.at;
        let mut w = Writer::new();
        let kind = if u.h.sub_layer_non_reference() {
            syntax::TRAIL_N
        } else {
            syntax::TRAIL_R
        };
        let h = Header {
            kind,
            layer: 0,
            tid: u.h.tid,
        };
        w.extend(&h.bytes());
        w.copy(r, 16, 17);
        w.ue(SECOND_PPS + s.pps_id);
        if s.dependent {
            w.copy(r, at.pps_id.1, at.end);
        } else {
            w.copy(r, at.pps_id.1, at.poc);
            w.u(POC_BITS, lsb(merged));
            write_refs(&mut w, merged, refs, base_sps.st_rps.len())?;
            if self.temporal_mvp {
                w.flag(s.temporal_mvp);
            }
            let lists = s.lists();
            if lists == 0 {
                w.copy(r, at.inter_layer_end, at.end);
            } else {
                w.copy(r, at.inter_layer_end, at.lists_modification.0);
                let entries = list_entries(s, own, inter_layer, copy)?;
                if s.total_curr() > 1 {
                    for e in entries.iter().take(lists) {
                        w.flag(e.is_some());
                        if let Some(e) = e {
                            for &i in e {
                                w.u(syntax::ceil_log2(s.total_curr()), i);
                            }
                        }
                    }
                }
                w.copy(r, at.lists_modification.1, at.end);
            }
        }
        w.trailing();
        w.extend(&r[at.data..]);
        Ok(w.into_bytes())
    }

    fn copy_slice(&mut self, sps: &Sps, tid: u8, merged: i32, refs: &[(Ref, bool)]) -> R<Vec<u8>> {
        let geometry = (sps.rep.width, sps.rep.height, sps.log2_ctb, sps.log2_min_cb);
        if self.copy_data.as_ref().is_none_or(|(g, _)| *g != geometry) {
            let data = copy::slice_data(geometry.0, geometry.1, geometry.2, geometry.3);
            self.copy_data = Some((geometry, data));
        }
        let mut w = Writer::new();
        w.extend(
            &Header {
                kind: syntax::TRAIL_R,
                layer: 0,
                tid,
            }
            .bytes(),
        );
        w.flag(true);
        w.ue(COPY_PPS);
        w.ue(syntax::P_SLICE);
        // pic_output_flag: decoded, not shown.
        w.flag(false);
        w.u(POC_BITS, lsb(merged));
        write_refs(&mut w, merged, refs, sps.st_rps.len())?;
        if self.temporal_mvp {
            w.flag(true);
        }
        if sps.sao {
            w.flag(false);
            if sps.chroma_array_type() != 0 {
                w.flag(false);
            }
        }
        w.flag(false);
        w.ue(4);
        w.se(0);
        w.trailing();
        if let Some((_, data)) = &self.copy_data {
            w.extend(data);
        }
        Ok(w.into_bytes())
    }
}

/// The PPS ID of a slice segment header.
fn slice_pps_id(rbsp: &[u8], h: Header) -> R<u32> {
    crate::mvc::bits::Reader::new(rbsp, 16 + 1 + usize::from(h.irap())).ue()
}

fn lsb(merged: i32) -> u32 {
    merged.rem_euclid(1 << POC_BITS) as u32
}

fn read_bits(r: &[u8], at: usize, n: u32) -> u32 {
    crate::mvc::bits::Reader::new(r, at).u(n).unwrap_or(0)
}

fn push_nal(out: &mut Vec<u8>, nal: &[u8]) {
    out.extend_from_slice(&[0, 0, 0, 1]);
    out.extend_from_slice(nal);
}

fn push_rbsp(out: &mut Vec<u8>, rbsp: &[u8]) {
    out.extend_from_slice(&[0, 0, 0, 1]);
    escape_into(rbsp, out);
}

/// The references a slice header names, found among `refs`, the view's
/// reference pictures.
fn resolve(refs: &[Ref], poc: i32, s: &Slice, max: i32, irap: bool) -> R<Own> {
    let mut own = Own::default();
    let missing = |used: bool| -> R<()> {
        if used && !irap {
            Err(Bad::Broken("prediction from a picture never decoded"))
        } else {
            Ok(())
        }
    };
    if let Some(st) = &s.st {
        let mut kept_long_term = Vec::new();
        for (list, deltas) in [(&mut own.before, &st.neg), (&mut own.after, &st.pos)] {
            for &(d, used) in deltas {
                match refs.iter().find(|r| r.poc == poc + d) {
                    Some(r) if r.long_term && used => {
                        return unsupported("a long-term picture used as short-term");
                    }
                    // A base picture the second view predicted from directly
                    // is long-term in the merged stream; kept but not used,
                    // it stays so.
                    Some(r) if r.long_term => kept_long_term.push((*r, false)),
                    Some(r) => list.push((*r, used)),
                    None => missing(used)?,
                }
            }
        }
        own.long_term = kept_long_term;
    }
    for &LongTerm {
        lsb,
        used,
        msb_cycle,
    } in &s.lt
    {
        let found = match msb_cycle {
            Some(cycle) => {
                let full = poc - cycle as i32 * max - (poc & (max - 1)) + lsb as i32;
                refs.iter().find(|r| r.poc == full)
            }
            None => refs.iter().find(|r| r.poc & (max - 1) == lsb as i32),
        };
        match found {
            Some(r) => own.long_term.push((
                Ref {
                    long_term: true,
                    ..*r
                },
                used,
            )),
            None => missing(used)?,
        }
    }
    Ok(own)
}

/// A slice header's st_ref_pic_set and long-term pictures, spelled out in
/// full: every picture kept, `refs` (with whether the picture uses each),
/// relative to `merged`.
fn write_refs(w: &mut Writer, merged: i32, refs: &[(Ref, bool)], sets: usize) -> R<()> {
    let mut before: Vec<(i32, bool)> = Vec::new();
    let mut after: Vec<(i32, bool)> = Vec::new();
    for &(r, used) in refs.iter().filter(|(r, _)| !r.long_term) {
        match r.merged - merged {
            0 => return Err(Bad::Broken("two pictures of one picture order count")),
            d if d < 0 => before.push((d, used)),
            d => after.push((d, used)),
        }
    }
    before.sort_by_key(|&(d, _)| std::cmp::Reverse(d));
    after.sort_by_key(|&(d, _)| d);
    if before.len() > 16 || after.len() > 16 {
        return unsupported("too many reference pictures");
    }
    // short_term_ref_pic_set_sps_flag, inter_ref_pic_set_prediction_flag.
    w.flag(false);
    if sets != 0 {
        w.flag(false);
    }
    w.ue(before.len() as u32);
    w.ue(after.len() as u32);
    for list in [&before, &after] {
        let mut prev = 0;
        for &(d, used) in list {
            let step = (d - prev).unsigned_abs();
            if step > 1 << 15 {
                return unsupported("picture order counts too far apart");
            }
            w.ue(step - 1);
            w.flag(used);
            prev = d;
        }
    }
    let long_term: Vec<_> = refs.iter().filter(|(r, _)| r.long_term).collect();
    w.ue(long_term.len() as u32);
    for &&(r, used) in &long_term {
        w.u(POC_BITS, lsb(r.merged));
        w.flag(used);
        w.flag(false);
    }
    Ok(())
}

/// The list_entry values that make the merged stream's reference lists of
/// a second view slice MV-HEVC's (F.8.3.4), per list; None where its own
/// order is already theirs.
fn list_entries(
    s: &Slice,
    own: &Own,
    inter_layer: Option<Ref>,
    copy: bool,
) -> R<[Option<Vec<u32>>; 2]> {
    let used =
        |l: &[(Ref, bool)]| -> Vec<Ref> { l.iter().filter(|(_, u)| *u).map(|(r, _)| *r).collect() };
    let (before, after, long_term) = (used(&own.before), used(&own.after), used(&own.long_term));
    let il: Vec<Ref> = inter_layer.into_iter().collect();
    let total = s.total_curr() as usize;
    let cycle = |parts: &[&[Ref]], n: usize| -> Vec<Ref> {
        let one: Vec<Ref> = parts.iter().flat_map(|p| p.iter().copied()).collect();
        if one.is_empty() {
            return Vec::new();
        }
        one.iter().copied().cycle().take(n.max(one.len())).collect()
    };
    let mut out: [Option<Vec<u32>>; 2] = [None, None];
    let mut lists: [Vec<Ref>; 2] = Default::default();
    for l in 0..s.lists() {
        let n = s.num_ref_idx[l] as usize;
        // MV-HEVC's: the inter-layer picture after the short-term ones
        // before (list 0), or at the end (list 1).
        let theirs = if l == 0 {
            cycle(&[&before, &il, &after, &long_term], n)
        } else {
            cycle(&[&after, &before, &long_term, &il], n)
        };
        // The merged stream's: the inter-layer picture first of the
        // long-term ones.
        let mut merged_lt = il.clone();
        merged_lt.extend(&long_term);
        let ours = if l == 0 {
            cycle(&[&before, &after, &merged_lt], n)
        } else {
            cycle(&[&after, &before, &merged_lt], n)
        };
        if theirs.len() < total || ours.len() < total {
            return Err(Bad::Broken("reference lists"));
        }
        let wanted: Vec<Ref> = match &s.list_entry[l] {
            Some(entries) => entries
                .iter()
                .map(|&i| theirs.get(i as usize).copied())
                .collect::<Option<_>>()
                .ok_or(Bad::Broken("list entry"))?,
            None => theirs[..n].to_vec(),
        };
        if wanted != ours[..n] {
            let entries = wanted
                .iter()
                .map(|r| ours[..total].iter().position(|o| o == r).map(|i| i as u32))
                .collect::<Option<Vec<u32>>>()
                .ok_or(Bad::Broken("reference not in the merged list"))?;
            out[l] = Some(entries);
        }
        lists[l] = wanted;
    }
    if s.temporal_mvp && copy {
        let col = lists[usize::from(!s.collocated_from_l0)].get(s.collocated_ref_idx as usize);
        if col.is_some_and(|c| Some(*c) == inter_layer) {
            return unsupported("temporal motion vectors from the base view");
        }
    }
    Ok(out)
}

/// A second view PPS for the merged stream: its ID above [`SECOND_PPS`],
/// the merged SPS's, reference list modification allowed, no multi-layer
/// extension.
fn second_pps(p: &Pps, sps_id: u32) -> R<Vec<u8>> {
    let r = &p.rbsp;
    let mut w = Writer::new();
    w.extend(
        &Header {
            kind: syntax::PPS,
            layer: 0,
            tid: 0,
        }
        .bytes(),
    );
    w.ue(SECOND_PPS + p.id);
    w.ue(sps_id);
    w.copy(r, p.at.ids, p.at.lists_modification);
    w.flag(true);
    w.copy(r, p.at.lists_modification + 1, p.at.extension);
    match p.at.range {
        Some((from, to)) => {
            w.flag(true);
            w.flag(true);
            w.u(7, 0);
            w.copy(r, from, to);
        }
        None => w.flag(false),
    }
    w.trailing();
    Ok(w.into_bytes())
}

/// The copies' PPS: one reference, no deblocking, pic_output_flag present.
fn copy_pps(sps_id: u32) -> Vec<u8> {
    let mut w = Writer::new();
    w.extend(
        &Header {
            kind: syntax::PPS,
            layer: 0,
            tid: 0,
        }
        .bytes(),
    );
    w.ue(COPY_PPS);
    w.ue(sps_id);
    w.flag(false); // dependent_slice_segments_enabled_flag
    w.flag(true); // output_flag_present_flag
    w.u(3, 0); // num_extra_slice_header_bits
    w.flag(false); // sign_data_hiding_enabled_flag
    w.flag(false); // cabac_init_present_flag
    w.ue(0); // num_ref_idx_l0_default_active_minus1
    w.ue(0); // num_ref_idx_l1_default_active_minus1
    w.se(0); // init_qp_minus26
    w.flag(false); // constrained_intra_pred_flag
    w.flag(false); // transform_skip_enabled_flag
    w.flag(false); // cu_qp_delta_enabled_flag
    w.se(0); // pps_cb_qp_offset
    w.se(0); // pps_cr_qp_offset
    w.flag(false); // pps_slice_chroma_qp_offsets_present_flag
    w.flag(false); // weighted_pred_flag
    w.flag(false); // weighted_bipred_flag
    w.flag(false); // transquant_bypass_enabled_flag
    w.flag(false); // tiles_enabled_flag
    w.flag(false); // entropy_coding_sync_enabled_flag
    w.flag(false); // pps_loop_filter_across_slices_enabled_flag
    w.flag(true); // deblocking_filter_control_present_flag
    w.flag(false); // deblocking_filter_override_enabled_flag
    w.flag(true); // pps_deblocking_filter_disabled_flag
    w.flag(false); // pps_scaling_list_data_present_flag
    w.flag(false); // lists_modification_present_flag
    w.ue(0); // log2_parallel_merge_level_minus2
    w.flag(false); // slice_segment_header_extension_present_flag
    w.flag(false); // pps_extension_present_flag
    w.trailing();
    w.into_bytes()
}
