//! On a PC, the pictures a GPU decodes drawn from the images they are
//! shared in, against the same ones decoded in software.

#![cfg(target_arch = "x86_64")]

use fp_core::source::FileSource;
use fp_media::dovi::{Curve, Dovi, Piece};
use fp_media::{HwDecode, Player, PlayerConfig, Tracks, VideoFrame, audio};
use fp_render::capture::OffscreenEyes;
use fp_render::math::{Fov, projection, view};
use fp_render::{EyeView, Gpu, Renderer, VideoParams};
use glam::{Quat, Vec3};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SIZE: u32 = 128;

/// The picture at the start of the test video `name`.
fn picture(name: &str, hw_decode: HwDecode) -> (Player, Arc<VideoFrame>) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fp-media/tests/data")
        .join(name);
    let config = PlayerConfig {
        hw_decode,
        audio: audio::output::Backend::Null,
        start_paused: true,
        ..Default::default()
    };
    let source = Arc::new(FileSource::open(&path).unwrap());
    let player = Player::open(source, name, config, |_| Tracks::default()).unwrap();
    let started = Instant::now();
    loop {
        if let Some(f) = player.current_frame() {
            return (player, f);
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{name}: no picture"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Turns the picture into one of Dolby Vision's own colours.
fn dolby_vision((player, mut f): (Player, Arc<VideoFrame>)) -> Arc<VideoFrame> {
    drop(player);
    let same = Curve {
        pivots: vec![0.0, 1.0],
        pieces: vec![Piece::Poly([0.0, 1.0, 0.0])],
    };
    let dovi = Dovi {
        curves: [same.clone(), same.clone(), same],
        ycc_to_lms: [[1.0, 0.1, 0.2], [1.0, -0.1, 0.1], [1.0, 0.0, -0.7]],
        offset: [0.0, 0.5, 0.5],
        lms: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    };
    Arc::get_mut(&mut f).expect("the only one").dovi = Some(Arc::new(dovi));
    f
}

fn draw(r: &mut Renderer, e: &mut OffscreenEyes, f: &Arc<VideoFrame>) -> Vec<u8> {
    let eye = |x: f32| EyeView {
        view: view(Vec3::new(x, 1.6, 0.0), Quat::IDENTITY),
        proj: projection(Fov::symmetric(45.0), 0.05, 100.0),
    };
    r.begin_frame().unwrap();
    r.set_video(Some(f)).unwrap();
    let p = VideoParams::default();
    r.draw(&e.targets(), &[eye(-0.032), eye(0.032)], &p, &[])
        .unwrap();
    r.end_frame().unwrap();
    e.read(r, 0).unwrap()
}

#[test]
fn a_shared_picture_looks_as_it_does_in_software() {
    let Ok(gpu) = Gpu::headless() else {
        eprintln!("skipping: no Vulkan device");
        return;
    };
    #[cfg(windows)]
    fp_media::set_decoder_gpu(gpu.luid);
    fp_media::set_decoder_device(gpu.decoder.as_ref());
    let mut r = Renderer::new(Arc::new(gpu), ash::vk::Format::R8G8B8A8_SRGB).expect("renderer");
    if !r.reads_decoder_buffers() {
        eprintln!("skipping: this GPU shares no pictures");
        return;
    }
    fp_media::set_shared_frames(true);
    let mut e = OffscreenEyes::new(&r, SIZE, SIZE).expect("eyes");
    // Each eye of the last three is a picture of its own; the first of them
    // has fewer rows than its coded blocks.
    let names = [
        "h264_aac_180_LR.mp4",
        "hevc10_tb.mkv",
        "av1_opus.webm",
        "av1_tiles.mkv",
        "vp9.webm",
        "fs3d_sei.mp4",
        "mvc/interview_colocated.mkv",
        "mv-hevc/MVHEVCS_A.mp4",
    ];
    let mut compare = |name: &str, shared: &Arc<VideoFrame>, software: &Arc<VideoFrame>| {
        let (a, b) = (draw(&mut r, &mut e, shared), draw(&mut r, &mut e, software));
        let (lo, hi) = (a.iter().min(), a.iter().max());
        assert!(hi > lo.map(|l| l + 50).as_ref(), "{name}: {lo:?} to {hi:?}");
        let off = a.iter().zip(&b).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(off <= Some(2), "{name}: off by {off:?}");
    };
    for name in names {
        let shared = picture(name, HwDecode::Auto);
        if shared.1.shared().is_none() {
            eprintln!("{name}: not decoded on the GPU");
            continue;
        }
        let software = picture(name, HwDecode::Off);
        compare(name, &shared.1, &software.1);
        if name.starts_with("hevc10") {
            // Against a copy of the same decoder's: software's planes are
            // rounded to 10 bits.
            let [a, b] = [true, false].map(|share| {
                fp_media::set_shared_frames(share);
                dolby_vision(picture(name, HwDecode::Auto))
            });
            fp_media::set_shared_frames(true);
            assert!(a.shared().is_some() && b.shared().is_none());
            compare("Dolby Vision", &a, &b);
        }
    }
    e.destroy(&r);
}
