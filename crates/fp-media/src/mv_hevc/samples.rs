//! MV-HEVC streams for the tests: Annex B files cut into access units, and
//! real files (iPhone, Vision Pro, PICO) from `MV_HEVC_SAMPLES`, a folder
//! not in the repository.

use super::syntax::{self, Header};
use crate::mvc::bits::unescape;
use fp_ffmpeg_sys as ff;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A stream's parameter sets from its configuration, and its access units
/// (each its NAL units) with their times.
pub(crate) struct Stream {
    pub sets: Vec<Vec<u8>>,
    pub aus: Vec<(i64, Vec<Vec<u8>>)>,
}

/// Access units of an Annex B stream: each starts at a base layer slice
/// that starts a picture.
pub(crate) fn annex_b_aus(data: &[u8]) -> Vec<Vec<Vec<u8>>> {
    let mut aus = Vec::new();
    let mut unit: Vec<Vec<u8>> = Vec::new();
    let mut base = false;
    for nal in crate::nal::units(data, 0) {
        let Some(h) = syntax::header(nal) else {
            continue;
        };
        let vcl = h.kind < 32;
        let starts = vcl && h.layer == 0 && nal.get(2).is_some_and(|b| b & 0x80 != 0);
        if starts && base {
            aus.push(std::mem::take(&mut unit));
            base = false;
        }
        base |= vcl && h.layer == 0;
        unit.push(nal.to_vec());
    }
    if !unit.is_empty() {
        aus.push(unit);
    }
    aus
}

pub(crate) fn read(path: &Path) -> Stream {
    if path.extension().is_some_and(|e| e == "bit") {
        let data = std::fs::read(path).unwrap();
        let aus = annex_b_aus(&data)
            .into_iter()
            .enumerate()
            .map(|(i, au)| (i as i64, au))
            .collect();
        return Stream {
            sets: Vec::new(),
            aus,
        };
    }
    let mut input = crate::mvc::tests::open(path);
    let vi = input.best_stream(ff::AVMEDIA_TYPE_VIDEO).unwrap();
    // SAFETY: the stream and its parameters live as long as the input.
    let extra = unsafe { crate::mvc::extradata(&*(*input.streams()[vi]).codecpar) }.to_vec();
    let length_size = match *extra.as_slice() {
        [1, ..] if extra.len() > 22 => usize::from(extra[21] & 3) + 1,
        _ => 0,
    };
    let sets = crate::nal::parameter_sets(true, &extra)
        .into_iter()
        .map(<[u8]>::to_vec)
        .collect();
    let mut aus = Vec::new();
    let mut pkt = crate::decode::Packet::new();
    while input.read(pkt.as_ptr()).unwrap() {
        if pkt.stream_index() == vi {
            // SAFETY: a packet just read, holding size bytes at data.
            let (pts, data) = unsafe {
                let p = &*pkt.as_ptr();
                (
                    p.pts,
                    std::slice::from_raw_parts(p.data, p.size.max(0) as usize),
                )
            };
            let nals = crate::nal::units(data, length_size)
                .map(<[u8]>::to_vec)
                .collect();
            aus.push((pts, nals));
        }
        pkt.unref();
    }
    Stream { sets, aus }
}

/// The files in `MV_HEVC_SAMPLES`.
pub(crate) fn samples() -> Vec<PathBuf> {
    let dir = PathBuf::from(std::env::var("MV_HEVC_SAMPLES").expect("MV_HEVC_SAMPLES"));
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .is_some_and(|e| ["mp4", "mov", "mkv", "bit"].contains(&&*e.to_string_lossy()))
        })
        .collect();
    files.sort();
    files
}

/// Prints each picture's headers: what the rewrite has to handle in a file.
#[test]
#[ignore = "needs MV_HEVC_SAMPLES=folder of MV-HEVC files"]
fn dump_sample_headers() {
    for path in samples() {
        eprintln!("== {}", path.display());
        let stream = read(&path);
        let mut vps = None;
        let mut spss: HashMap<(u8, u32), syntax::Sps> = HashMap::new();
        let mut ppss: HashMap<(u8, u32), syntax::Pps> = HashMap::new();
        let nals = stream.sets.iter().map(|n| (None, n)).chain(
            stream
                .aus
                .iter()
                .flat_map(|(pts, au)| au.iter().map(move |n| (Some(*pts), n))),
        );
        let mut shown = 0;
        for (pts, nal) in nals {
            let Some(h) = syntax::header(nal) else {
                continue;
            };
            let rbsp = unescape(nal);
            let r = (|| -> syntax::R<()> {
                match h.kind {
                    syntax::VPS => {
                        let v = syntax::vps(&rbsp)?;
                        eprintln!("VPS ext {:?}", v.ext);
                        vps = Some(v);
                    }
                    syntax::SPS => {
                        let ext = vps.as_ref().and_then(|v: &syntax::Vps| v.ext.as_ref());
                        let sub = vps.as_ref().map_or(0, |v| v.max_sub_layers_minus1);
                        let s = syntax::sps(&rbsp, h.layer, ext, sub)?;
                        eprintln!(
                            "SPS layer {} id {} {:?} poc bits {} dpb {:?} coding {:?} sets {} lt {:?} tmvp {} scaling {:?}/{}",
                            h.layer,
                            s.id,
                            s.rep,
                            s.log2_max_poc_lsb,
                            s.dpb,
                            s.coding,
                            s.st_rps.len(),
                            s.long_term,
                            s.temporal_mvp,
                            s.scaling.as_ref().map(|s| s.1),
                            s.infer_scaling
                        );
                        spss.insert((h.layer, s.id), s);
                    }
                    syntax::PPS => {
                        let p = syntax::pps(&rbsp)?;
                        eprintln!(
                            "PPS layer {} id {} sps {} lists mod {} extra bits {} output flag {} tiles {} wpp {} ext {} weighted {}/{}",
                            h.layer,
                            p.id,
                            p.sps_id,
                            p.lists_modification,
                            p.extra_slice_header_bits,
                            p.output_flag_present,
                            p.tiles,
                            p.wavefronts,
                            p.slice_header_extension,
                            p.weighted_pred,
                            p.weighted_bipred
                        );
                        ppss.insert((h.layer, p.id), p);
                    }
                    k if k < 32 => {
                        let first = rbsp.get(2).is_some_and(|b| b & 0x80 != 0);
                        if !first || shown > 80 {
                            return Ok(());
                        }
                        shown += 1;
                        let pps_id = crate::mvc::bits::Reader::new(
                            &rbsp,
                            16 + 1 + u32::from(h.irap()) as usize,
                        )
                        .ue()?;
                        let pps = ppss
                            .get(&(h.layer, pps_id))
                            .ok_or(crate::mvc::Bad::Broken("no PPS"))?;
                        let sps = spss
                            .get(&(h.layer, pps.sps_id))
                            .ok_or(crate::mvc::Bad::Broken("no SPS"))?;
                        let ext = vps.as_ref().and_then(|v| v.ext.as_ref());
                        let s = syntax::slice(&rbsp, h, pps, sps, ext)?;
                        eprintln!(
                            "{:>6?} L{} t{} type {:2} {} poc {:?} st {:?} lt {:?} tmvp {} il {} refs {:?} mod {:?} col {}/{}",
                            pts,
                            h.layer,
                            h.tid,
                            h.kind,
                            ["B", "P", "I"][s.slice_type as usize],
                            s.poc_lsb,
                            s.st,
                            s.lt,
                            s.temporal_mvp,
                            s.inter_layer,
                            s.num_ref_idx,
                            s.list_entry,
                            s.collocated_from_l0,
                            s.collocated_ref_idx
                        );
                    }
                    _ => {}
                }
                Ok(())
            })();
            if let Err(e) = r {
                eprintln!("{h:?}: {e:?}");
            }
        }
    }
}

#[allow(dead_code)]
fn unused(_: Header) {}
