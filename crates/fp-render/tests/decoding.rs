//! On a PC, every picture a GPU decodes on the renderer's device against
//! software's: a decoder that mixes up its reference pictures gets the first
//! one right.

#![cfg(target_arch = "x86_64")]

use fp_core::source::FileSource;
use fp_media::HwDecode;
use fp_media::bench::{BenchOptions, BenchReport, decode_bench};
use fp_render::Gpu;
use std::sync::Arc;

fn decode(name: &str, hw: HwDecode) -> BenchReport {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fp-media/tests/data")
        .join(name);
    let options = BenchOptions {
        frames: 100,
        hw,
        checksum: (0..100).collect(),
        ..Default::default()
    };
    decode_bench(Arc::new(FileSource::open(&path).unwrap()), name, &options).unwrap()
}

#[test]
fn every_picture_is_the_same_as_in_software() {
    let Ok(gpu) = Gpu::headless() else {
        eprintln!("skipping: no Vulkan device");
        return;
    };
    #[cfg(windows)]
    fp_media::set_decoder_gpu(gpu.luid);
    fp_media::set_decoder_device(gpu.decoder.as_ref());
    if gpu.decoder.is_none() {
        eprintln!("this GPU doesn't decode with Vulkan");
    }
    for name in [
        "h264_bframes.mp4",
        "h264_long_gop.mp4",
        "hevc10_tb.mkv",
        "av1_opus.webm",
        "av1_tiles.mkv",
        "vp9.webm",
        "fs3d_sei.mp4",
        "mvc/interview_colocated.mkv",
        "mv-hevc/MVHEVCS_A.mp4",
    ] {
        let (gpu, software) = (decode(name, HwDecode::Auto), decode(name, HwDecode::Off));
        println!("{name}: {}", gpu.decoder);
        assert!(!software.checksums.is_empty(), "{name}: no pictures");
        assert_eq!(gpu.checksums, software.checksums, "{name}");
    }
}
