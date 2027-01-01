//! Stereo eye selection, flat/curved screens, picture controls and egui
//! panels, rendered on a real (software) Vulkan device.

use fp_core::format::{Projection, StereoLayout, VideoFormat};
use fp_core::view::ViewSettings;
use fp_media::PixelLayout;
use fp_render::capture::OffscreenEyes;
use fp_render::math::{Fov, projection, view};
use fp_render::{
    Aurora, CinemaParams, CinemaRoom, EyeView, Foveation, Gpu, QuadDraw, QuadTexture, Redraw,
    Renderer, ScreenGlow, SubtitleOverlay, VideoParams,
};
use glam::{Mat4, Quat, Vec2, Vec3};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SIZE: u32 = 128;

fn setup() -> Option<(Renderer, OffscreenEyes)> {
    let gpu = match Gpu::headless() {
        Ok(g) => Arc::new(g),
        Err(e) => {
            eprintln!("skipping: no Vulkan device ({e})");
            return None;
        }
    };
    let r = Renderer::new(gpu, ash::vk::Format::R8G8B8A8_SRGB).expect("renderer");
    let eyes = OffscreenEyes::new(&r, SIZE, SIZE).expect("eyes");
    Some((r, eyes))
}

/// Frame whose pixel colour is a function of normalised (u, v).
fn frame(w: u32, h: u32, f: impl Fn(f32, f32) -> [u8; 3]) -> Arc<fp_media::VideoFrame> {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = f((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
            rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    Arc::new(fp_media::VideoFrame::from_rgba(w, h, &rgba).expect("frame"))
}

fn eyes_at(height: f32) -> [EyeView; 2] {
    let ev = |x: f32| EyeView {
        view: view(Vec3::new(x, height, 0.0), Quat::IDENTITY),
        proj: projection(Fov::symmetric(90.0), 0.05, 100.0),
    };
    [ev(-0.032), ev(0.032)]
}

fn render(
    r: &mut Renderer,
    e: &mut OffscreenEyes,
    f: Option<&Arc<fp_media::VideoFrame>>,
    p: &VideoParams,
    quads: &[QuadDraw],
) -> [Vec<u8>; 2] {
    r.begin_frame().unwrap();
    r.set_video(f).unwrap();
    r.draw(&e.targets(), &eyes_at(1.6), p, quads).unwrap();
    r.end_frame().unwrap();
    [e.read(r, 0).unwrap(), e.read(r, 1).unwrap()]
}

fn px(img: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * SIZE + x) * 4) as usize;
    [img[i], img[i + 1], img[i + 2]]
}

fn alpha(img: &[u8], x: u32, y: u32) -> u8 {
    img[((y * SIZE + x) * 4 + 3) as usize]
}

fn centre(img: &[u8]) -> [u8; 3] {
    px(img, SIZE / 2, SIZE / 2)
}

fn is_red(c: [u8; 3]) -> bool {
    c[0] > 200 && c[1] < 60 && c[2] < 60
}
fn is_blue(c: [u8; 3]) -> bool {
    c[2] > 200 && c[0] < 60 && c[1] < 60
}

fn params(projection: Projection, stereo: StereoLayout, settings: ViewSettings) -> VideoParams {
    VideoParams {
        format: VideoFormat::new(projection, stereo),
        settings,
        ..Default::default()
    }
}

#[test]
fn a_frame_is_finished_once_the_gpu_is_done_with_it() {
    let Some((mut r, _)) = setup() else {
        return;
    };
    let first = r.frame();
    r.begin_frame().unwrap();
    assert!(!r.finished(first), "still being recorded");
    r.end_frame().unwrap();
    r.wait_finished().unwrap();
    assert!(r.finished(first));
    assert!(!r.finished(r.frame()), "not begun");
    // More frames than are in flight at once.
    for _ in 0..3 {
        r.begin_frame().unwrap();
        assert!(r.finished(first));
        r.end_frame().unwrap();
    }
    assert!(r.finished(first));
}

#[test]
fn chroma_key_makes_the_green_screen_see_through() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // Green screen on the left half of a 180° video, a red subject on the right.
    let f = frame(256, 128, |u, _| {
        if u < 0.5 {
            [20, 220, 40]
        } else {
            [230, 20, 20]
        }
    });
    let keyed = ViewSettings {
        chroma_key: true,
        key_color: [0.0, 1.0, 0.0],
        ..ViewSettings::default()
    };
    let mut p = params(Projection::EQUIRECT_180, StereoLayout::Mono, keyed);
    p.background = [0.0; 4];
    let [l, _] = render(&mut r, &mut e, Some(&f), &p, &[]);
    let (green, red) = ((SIZE / 4, SIZE / 2), (3 * SIZE / 4, SIZE / 2));
    assert!(
        alpha(&l, green.0, green.1) < 10,
        "green screen gone: alpha {}",
        alpha(&l, green.0, green.1)
    );
    assert!(
        alpha(&l, red.0, red.1) > 245,
        "subject stays: alpha {}",
        alpha(&l, red.0, red.1)
    );
    assert!(
        is_red(px(&l, red.0, red.1)),
        "subject colour {:?}",
        px(&l, red.0, red.1)
    );

    // Off, the same frame is opaque everywhere.
    p.settings.chroma_key = false;
    let [l, _] = render(&mut r, &mut e, Some(&f), &p, &[]);
    assert!(alpha(&l, green.0, green.1) > 245);
}

#[test]
fn alpha_packed_mask_cuts_out_each_eye() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // Alpha-packed side-by-side fisheye: a blue picture in each eye, and in the
    // red channel outside the circles each eye's mask scaled to 0.4, the left
    // half's centred on the top middle, the right half's on the corner. The
    // masks keep the right half of each eye (eye u > 0.5): frame x in
    // (0.5, 0.6] and (0, 0.1], at the top and bottom edges.
    let f = frame(512, 256, |u, v| {
        if v < 0.15 || v > 0.85 {
            if (u > 0.5 && u <= 0.6) || u <= 0.1 {
                [255, 0, 0]
            } else {
                [0, 0, 0]
            }
        } else {
            [20, 20, 230]
        }
    });
    let mut p = params(
        Projection::fisheye(180.0),
        StereoLayout::SideBySide,
        ViewSettings::default(),
    );
    p.format.alpha_packed = true;
    p.background = [0.0; 4];
    let (cut, kept) = ((SIZE / 4, SIZE / 2), (3 * SIZE / 4, SIZE / 2));
    let eyes = render(&mut r, &mut e, Some(&f), &p, &[]);
    for (i, img) in eyes.iter().enumerate() {
        assert!(
            alpha(img, cut.0, cut.1) < 10,
            "eye {i}: masked out, alpha {}",
            alpha(img, cut.0, cut.1)
        );
        assert!(
            alpha(img, kept.0, kept.1) > 245,
            "eye {i}: kept, alpha {}",
            alpha(img, kept.0, kept.1)
        );
        assert!(
            is_blue(px(img, kept.0, kept.1)),
            "eye {i}: picture colour {:?}",
            px(img, kept.0, kept.1)
        );
    }

    // Without the flag the mask is ignored.
    p.format.alpha_packed = false;
    let [l, _] = render(&mut r, &mut e, Some(&f), &p, &[]);
    assert!(alpha(&l, cut.0, cut.1) > 245);
}

#[test]
fn edge_trim_pulls_in_what_a_key_or_a_mask_keeps() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // How much of the middle row the right half of the picture, kept, fills.
    let kept = |img: &[u8]| {
        assert!(alpha(img, 3 * SIZE / 4, SIZE / 2) > 245, "past the edge");
        assert_eq!(alpha(img, SIZE / 4, SIZE / 2), 0, "still cut out");
        (0..SIZE).filter(|x| alpha(img, *x, SIZE / 2) > 245).count()
    };

    let green = |u: f32, _: f32| {
        if u < 0.5 {
            [20, 220, 40]
        } else {
            [230, 20, 20]
        }
    };
    let screen = frame(512, 256, green);
    let keyed = ViewSettings {
        chroma_key: true,
        key_color: [0.0, 1.0, 0.0],
        ..ViewSettings::default()
    };
    let mut p = params(Projection::EQUIRECT_180, StereoLayout::Mono, keyed);
    p.background = [0.0; 4];
    let [before, _] = render(&mut r, &mut e, Some(&screen), &p, &[]);
    p.settings.key_trim = 10.0;
    let [after, _] = render(&mut r, &mut e, Some(&screen), &p, &[]);
    // 10 of its 512 pixels are 3.5 degrees, about 4 of the eye's.
    let trimmed = kept(&before) - kept(&after);
    assert!((3..=5).contains(&trimmed), "key: {trimmed}");

    // As in `alpha_packed_mask_cuts_out_each_eye`.
    let packed = frame(512, 256, |u, v| {
        let on = (u > 0.5 && u <= 0.6) || u <= 0.1;
        match (v < 0.15 || v > 0.85, on) {
            (true, true) => [255, 0, 0],
            (true, false) => [0, 0, 0],
            (false, _) => [20, 20, 230],
        }
    });
    let mut p = params(
        Projection::fisheye(180.0),
        StereoLayout::SideBySide,
        ViewSettings::default(),
    );
    p.format.alpha_packed = true;
    p.background = [0.0; 4];
    let before = render(&mut r, &mut e, Some(&packed), &p, &[]);
    p.settings.key_trim = 10.0;
    let after = render(&mut r, &mut e, Some(&packed), &p, &[]);
    for eye in 0..2 {
        // Of the 256 across each eye's 180 degrees: 7 degrees.
        let trimmed = kept(&before[eye]) - kept(&after[eye]);
        assert!((6..=10).contains(&trimmed), "mask, eye {eye}: {trimmed}");
    }
}

#[test]
fn edge_trim_leaves_the_pictures_own_edge() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // The left eye's picture is all kept, and beside it in the frame, the
    // right eye's is all green screen.
    let f = frame(512, 256, |u, _| {
        if u < 0.5 {
            [230, 20, 20]
        } else {
            [20, 220, 40]
        }
    });
    let keyed = ViewSettings {
        chroma_key: true,
        key_color: [0.0, 1.0, 0.0],
        ..ViewSettings::default()
    };
    let mut p = params(Projection::Flat, StereoLayout::SideBySide, keyed);
    p.background = [0.0; 4];
    let [before, _] = render(&mut r, &mut e, Some(&f), &p, &[]);
    assert!(alpha(&before, SIZE / 2, SIZE / 2) > 245);
    p.settings.key_trim = 10.0;
    let [after, right] = render(&mut r, &mut e, Some(&f), &p, &[]);
    assert!(before == after);
    assert!((0..SIZE * SIZE).all(|i| right[(i * 4 + 3) as usize] == 0));
}

#[test]
fn a_masks_second_layer_shows_until_it_is_hidden() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // As above, with each eye's mask in thirds: nothing, red, blue.
    let masked = |layers: [[u8; 3]; 3]| {
        frame(1024, 512, move |u, v| {
            if v < 0.2 || v > 0.8 {
                // The eye's own u: the left half's mask is centred on the
                // top middle, the right half's on the corner.
                let from = |centre: f32| (u - centre) / 0.2 + 0.5;
                let eye = [from(0.5), from(0.0), from(1.0)]
                    .into_iter()
                    .find(|x| (0.0..1.0).contains(x));
                eye.map_or([0, 0, 0], |x| layers[((x - 0.2) * 5.0) as usize % 3])
            } else {
                [20, 20, 230]
            }
        })
    };
    let mut p = params(
        Projection::fisheye(180.0),
        StereoLayout::SideBySide,
        ViewSettings::default(),
    );
    p.format.alpha_packed = true;
    p.background = [0.0; 4];
    let (none, red, blue) = ([0, 0, 0], [255, 0, 0], [0, 0, 255]);
    let mut shown = |layers, second| {
        p.settings.mask_second = second;
        render(&mut r, &mut e, Some(&masked(layers)), &p, &[])
    };
    let share = |img: &[u8]| {
        let solid = (0..SIZE * SIZE).filter(|i| img[(i * 4 + 3) as usize] > 245);
        solid.count() as f32 / (SIZE * SIZE) as f32
    };
    // Both layers show as one mask of the same shape does, seam and all.
    let (whole, layered) = (
        shown([none, red, red], true),
        shown([none, red, blue], true),
    );
    for (i, (w, l)) in whole.iter().zip(&layered).enumerate() {
        let off = w
            .iter()
            .zip(l)
            .filter(|(a, b)| a.abs_diff(**b) > 12)
            .count();
        assert!(share(w) > 0.3, "eye {i}: the mask is in view");
        assert!(
            off as f32 / (w.len() as f32) < 0.004,
            "eye {i}: {off} differ"
        );
    }
    // Hidden, the blue part is gone, as it was before.
    let hidden = shown([none, red, blue], false);
    let first = shown([none, red, none], true);
    for i in 0..2 {
        assert!(share(&hidden[i]) < share(&layered[i]) * 0.7, "eye {i}");
        assert!(
            (share(&hidden[i]) - share(&first[i])).abs() < 0.01,
            "eye {i}"
        );
    }
    // A mask of one layer looks the same either way, soft edges too.
    for layer in [red, [255, 255, 255], [128, 0, 0], [128, 128, 128]] {
        let one = [none, layer, none];
        let (on, off) = (shown(one, true), shown(one, false));
        for i in 0..2 {
            let most = on[i].iter().zip(&off[i]).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(most < Some(3), "eye {i}, {layer:?}: {most:?}");
        }
    }
}

#[test]
fn fisheye_centres_move_each_image_on_its_own() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // Side-by-side fisheye, blue but for a red dot in each image away from
    // its middle: 8% right in the left image, 6% up in the right one.
    let dot = |u: f32, v: f32, (cu, cv): (f32, f32)| (u - cu).hypot(v - cv) < 0.03;
    let f = frame(512, 256, |u, v| {
        let red = if u < 0.5 {
            dot(u * 2.0, v, (0.58, 0.5))
        } else {
            dot(u * 2.0 - 1.0, v, (0.5, 0.44))
        };
        if red { [230, 20, 20] } else { [20, 20, 230] }
    });
    let shown = |r: &mut Renderer, e: &mut OffscreenEyes, s: ViewSettings| {
        let [l, rr] = render(
            r,
            e,
            Some(&f),
            &params(Projection::fisheye(180.0), StereoLayout::SideBySide, s),
            &[],
        );
        (centre(&l), centre(&rr))
    };
    let d = ViewSettings::default();
    let (l, rr) = shown(&mut r, &mut e, d);
    assert!(is_blue(l) && is_blue(rr), "centred: {l:?} {rr:?}");

    let both = ViewSettings {
        lens_centre: [[0.08, 0.0], [0.0, 0.06]],
        ..d
    };
    let (l, rr) = shown(&mut r, &mut e, both);
    assert!(is_red(l) && is_red(rr), "both moved: {l:?} {rr:?}");

    let left = ViewSettings {
        lens_centre: [[0.08, 0.0], [0.0; 2]],
        ..d
    };
    let (l, rr) = shown(&mut r, &mut e, left);
    assert!(is_red(l) && is_blue(rr), "left image only: {l:?} {rr:?}");

    // Swapped, the left image (and its centre) goes to the right eye.
    let (l, rr) = shown(
        &mut r,
        &mut e,
        ViewSettings {
            swap_eyes: true,
            ..left
        },
    );
    assert!(is_blue(l) && is_red(rr), "swapped: {l:?} {rr:?}");
}

#[test]
fn a_3d_video_in_2d_shows_both_eyes_one_picture() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // The left or top picture red, the other blue, greener towards the right
    // so that it shows if the eyes look at different places in one.
    let green = |across: f32| (across * 100.0) as u8;
    let sbs = frame(256, 128, |u, _| {
        if u < 0.5 {
            [230, green(u * 2.0), 0]
        } else {
            [0, green(u * 2.0 - 1.0), 230]
        }
    });
    let tb = frame(128, 256, |u, v| {
        if v < 0.5 {
            [230, green(u), 0]
        } else {
            [0, green(u), 230]
        }
    });
    // With corrections between the eyes, which would pull one picture apart.
    let s = ViewSettings {
        in_2d: true,
        ipd_offset: 4.0,
        vertical_align: 3.0,
        rotation_align: 3.0,
        comfort_focus: true,
        ..ViewSettings::default()
    };
    let mut shown = |projection, stereo, f, settings| {
        let mut p = params(projection, stereo, settings);
        p.screen_pose = Mat4::from_translation(Vec3::new(0.0, 1.6, -4.0));
        render(&mut r, &mut e, Some(f), &p, &[])
    };
    use StereoLayout::{HalfSideBySide, HalfTopBottom, SideBySide, TopBottom};
    for (projection, stereo, f) in [
        (Projection::EQUIRECT_180, SideBySide, &sbs),
        (Projection::fisheye(180.0), SideBySide, &sbs),
        (Projection::EQUIRECT_360, TopBottom, &tb),
        (Projection::Flat, HalfSideBySide, &sbs),
        (Projection::Flat, HalfTopBottom, &tb),
    ] {
        let eyes = shown(projection, stereo, f, s);
        let [l, rr] = eyes.each_ref().map(|eye| centre(eye));
        assert!(is_red(l) && is_red(rr), "{projection:?}: {l:?} {rr:?}");
        // The eyes see a flat screen, which is near, from their own places.
        if projection != Projection::Flat {
            assert!(eyes[0] == eyes[1], "{projection:?}: different pictures");
        }
        let swapped = ViewSettings {
            swap_eyes: true,
            ..s
        };
        let [l, rr] = shown(projection, stereo, f, swapped).map(|eye| centre(&eye));
        assert!(is_blue(l) && is_blue(rr), "{projection:?}: {l:?} {rr:?}");
    }
}

#[test]
fn a_fisheye_circle_stays_round_on_a_wide_image() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // A mono 180° fisheye in a 2:1 frame: the circle fills the height, so
    // 60° off-centre is a third of the radius, a sixth of the width, out.
    let f = frame(512, 256, |u, _| {
        if ((u - 0.5).abs() - 1.0 / 6.0).abs() < 0.03 {
            [230, 20, 20]
        } else {
            [20, 20, 230]
        }
    });
    let s = ViewSettings {
        yaw: 60.0,
        ..ViewSettings::default()
    };
    let [l, rr] = render(
        &mut r,
        &mut e,
        Some(&f),
        &params(Projection::fisheye(180.0), StereoLayout::Mono, s),
        &[],
    );
    assert!(
        is_red(centre(&l)) && is_red(centre(&rr)),
        "{:?} {:?}",
        centre(&l),
        centre(&rr)
    );
}

#[test]
fn side_by_side_and_top_bottom_pick_each_eye() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let sbs = frame(
        256,
        128,
        |u, _| if u < 0.5 { [255, 0, 0] } else { [0, 0, 255] },
    );
    let tb = frame(
        128,
        256,
        |_, v| if v < 0.5 { [255, 0, 0] } else { [0, 0, 255] },
    );
    let d = ViewSettings::default();

    let [l, rr] = render(
        &mut r,
        &mut e,
        Some(&sbs),
        &params(Projection::EQUIRECT_180, StereoLayout::SideBySide, d),
        &[],
    );
    assert!(
        is_red(centre(&l)) && is_blue(centre(&rr)),
        "SBS: left {:?} right {:?}",
        centre(&l),
        centre(&rr)
    );

    let swapped = ViewSettings {
        swap_eyes: true,
        ..d
    };
    let [l, rr] = render(
        &mut r,
        &mut e,
        Some(&sbs),
        &params(Projection::EQUIRECT_180, StereoLayout::SideBySide, swapped),
        &[],
    );
    assert!(
        is_blue(centre(&l)) && is_red(centre(&rr)),
        "swapped: left {:?} right {:?}",
        centre(&l),
        centre(&rr)
    );

    let [l, rr] = render(
        &mut r,
        &mut e,
        Some(&tb),
        &params(Projection::EQUIRECT_360, StereoLayout::TopBottom, d),
        &[],
    );
    assert!(
        is_red(centre(&l)) && is_blue(centre(&rr)),
        "TB: left {:?} right {:?}",
        centre(&l),
        centre(&rr)
    );

    let [l, rr] = render(
        &mut r,
        &mut e,
        Some(&sbs),
        &params(Projection::EQUIRECT_360, StereoLayout::Mono, d),
        &[],
    );
    assert_eq!(
        centre(&l),
        centre(&rr),
        "mono shows the same image to both eyes"
    );
    e.destroy(&r);
}

#[test]
fn flat_screen_sits_in_front_and_background_surrounds_it() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let green = frame(160, 90, |_, _| [0, 255, 0]);
    let bg = [0.0, 0.0, 0.0, 1.0];
    let mut p = params(
        Projection::Flat,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    p.screen_pose = Mat4::from_translation(Vec3::new(0.0, 1.6, -4.0));
    p.background = bg;
    let [l, _] = render(&mut r, &mut e, Some(&green), &p, &[]);
    assert!(centre(&l)[1] > 200, "screen centre {:?}", centre(&l));
    // A 6 m screen at 4 m spans about ±37°: the 90° view's corners are outside.
    assert_eq!(px(&l, 2, 2), [0, 0, 0]);
    // Its 16:9 height is 3.4 m: ±23°, so the top edge (45°) is background too.
    assert_eq!(px(&l, SIZE / 2, 2), [0, 0, 0]);

    // Curved screens still cover the centre and keep the same width.
    p.settings.screen_curvature = 1.0;
    let [l, _] = render(&mut r, &mut e, Some(&green), &p, &[]);
    assert!(centre(&l)[1] > 200);
    assert_eq!(px(&l, 2, 2), [0, 0, 0]);

    // No video: background everywhere.
    let [l, _] = render(&mut r, &mut e, None, &p, &[]);
    assert_eq!(centre(&l), [0, 0, 0]);

    // A chosen background surrounds the screen and fills the scene on its own.
    p.background = [0.0, 0.0, 1.0, 1.0];
    let [l, _] = render(&mut r, &mut e, Some(&green), &p, &[]);
    assert!(centre(&l)[1] > 200);
    assert!(is_blue(px(&l, 2, 2)), "corner {:?}", px(&l, 2, 2));
    let [l, _] = render(&mut r, &mut e, None, &p, &[]);
    assert!(is_blue(centre(&l)), "no video {:?}", centre(&l));
    e.destroy(&r);
}

#[test]
fn styled_subtitles_lie_on_a_flat_picture_where_they_are_placed() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let green = frame(160, 90, |_, _| [0, 255, 0]);
    let mut p = params(
        Projection::Flat,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    p.screen_pose = Mat4::from_translation(Vec3::new(0.0, 1.6, -4.0));
    p.background = [0.0, 0.0, 0.0, 1.0];
    // Over the whole picture: opaque red on its left half, clear on its right.
    let rgba = [255, 0, 0, 255, 0, 0, 0, 0];
    let mut show = |overlay: Option<SubtitleOverlay>| {
        r.begin_frame().unwrap();
        r.set_video(Some(&green)).unwrap();
        r.set_subtitle_overlay(overlay).unwrap();
        r.draw(&e.targets(), &eyes_at(1.6), &p, &[]).unwrap();
        r.end_frame().unwrap();
        e.read(&r, 0).unwrap()
    };
    // The 6 m screen spans x 16 to 112 of the eye's 128 pixels.
    let l = show(Some(SubtitleOverlay {
        rgba: &rgba,
        width: 2,
        height: 1,
        rect: [0.0, 0.0, 1.0, 1.0],
    }));
    assert!(
        is_red(px(&l, 38, SIZE / 2)),
        "left quarter {:?}",
        px(&l, 38, SIZE / 2)
    );
    assert!(
        px(&l, 90, SIZE / 2)[1] > 200,
        "right quarter {:?}",
        px(&l, 90, SIZE / 2)
    );
    // Taken off, the picture shows again.
    let l = show(None);
    assert!(
        px(&l, 38, SIZE / 2)[1] > 200,
        "after {:?}",
        px(&l, 38, SIZE / 2)
    );
    e.destroy(&r);
}

/// One frame with `f` and `p` and the eyes `height` up, its eye pictures
/// drawn or shown again as the renderer finds; true when shown again.
fn step(
    r: &mut Renderer,
    e: &OffscreenEyes,
    f: &Arc<fp_media::VideoFrame>,
    p: &VideoParams,
    height: f32,
    quads: &[QuadDraw],
) -> bool {
    let targets = e.targets();
    r.begin_frame().unwrap();
    r.set_video(Some(f)).unwrap();
    let reuse = r
        .prepare(targets[0].extent, &eyes_at(height), p, quads)
        .unwrap();
    if reuse {
        r.reuse_eyes();
    } else {
        r.record_eyes(&targets).unwrap();
    }
    r.end_frame().unwrap();
    reuse
}

#[test]
fn eye_pictures_are_shown_again_only_while_nothing_in_them_changes() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let green = frame(160, 90, |_, _| [0, 255, 0]);
    let mut p = params(
        Projection::Flat,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    p.screen_pose = Mat4::from_translation(Vec3::new(0.0, 1.6, -4.0));
    p.background = [0.0, 0.0, 0.0, 1.0];
    assert!(
        !step(&mut r, &e, &green, &p, 1.6, &[]),
        "the first frame is drawn"
    );
    assert!(
        step(&mut r, &e, &green, &p, 1.6, &[]),
        "the same frame, head still"
    );
    assert!(step(&mut r, &e, &green, &p, 1.601, &[]), "the head 1 mm up");
    assert!(!step(&mut r, &e, &green, &p, 1.61, &[]), "the head 1 cm up");
    let red = frame(160, 90, |_, _| [255, 0, 0]);
    assert!(!step(&mut r, &e, &red, &p, 1.61, &[]), "a new video frame");
    p.background = [0.0, 0.0, 0.2, 1.0];
    assert!(!step(&mut r, &e, &red, &p, 1.61, &[]), "another background");
    let frames = r.take_eye_frames();
    assert_eq!((frames.total_drawn(), frames.reused), (4, 2));
    for why in [
        Redraw::First,
        Redraw::Moved,
        Redraw::NewFrame,
        Redraw::Changed,
    ] {
        assert_eq!(frames.drawn(why), 1, "{why:?}");
    }
    // What was drawn last is what shows.
    assert!(is_red(centre(&e.read(&r, 0).unwrap())));
    for on in [true, false] {
        r.set_anti_shimmer(on);
        assert!(!step(&mut r, &e, &red, &p, 1.61, &[]), "anti-shimmer: {on}");
    }

    // A quad drawn into the eyes, the way the subtitle strip is: drawn
    // again only when it changes.
    let mut quad = QuadDraw {
        texture: QuadTexture::White,
        corners: [
            Vec3::new(-0.5, 1.2, -2.0),
            Vec3::new(0.5, 1.2, -2.0),
            Vec3::new(0.5, 1.0, -2.0),
            Vec3::new(-0.5, 1.0, -2.0),
        ],
        uv: [Vec2::ZERO, Vec2::ONE],
        color: [1.0, 1.0, 1.0, 1.0],
        eye: None,
    };
    assert!(!step(&mut r, &e, &red, &p, 1.61, &[quad]), "it appears");
    assert!(step(&mut r, &e, &red, &p, 1.61, &[quad]), "it stays");
    quad.corners = quad.corners.map(|c| c + Vec3::new(0.0, 0.001, 0.0));
    assert!(step(&mut r, &e, &red, &p, 1.61, &[quad]), "it moves 1 mm");
    quad.color = [0.5, 0.5, 0.5, 0.5];
    assert!(!step(&mut r, &e, &red, &p, 1.61, &[quad]), "it fades");
    assert!(!step(&mut r, &e, &red, &p, 1.61, &[]), "it goes");
    assert_eq!(r.take_eye_frames().drawn(Redraw::InEyes), 3);

    // A 180° picture is placed at the head, which moves a little every
    // frame: only the head's own check counts.
    let at = |y: f32| Mat4::from_translation(Vec3::new(0.0, y, 0.0));
    let mut sphere = params(
        Projection::EQUIRECT_180,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    sphere.screen_pose = at(1.61);
    assert!(!step(&mut r, &e, &red, &sphere, 1.61, &[]), "a 180° video");
    sphere.screen_pose = at(1.6105);
    assert!(
        step(&mut r, &e, &red, &sphere, 1.6105, &[]),
        "the head 0.5 mm up"
    );
    sphere.screen_pose = at(1.62);
    assert!(
        !step(&mut r, &e, &red, &sphere, 1.62, &[]),
        "the head 1 cm up"
    );
    e.destroy(&r);
}

#[test]
fn the_aurora_drifts_on_while_nothing_else_changes() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let green = frame(160, 90, |_, _| [0, 255, 0]);
    let mut p = params(
        Projection::Flat,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    p.screen_pose = Mat4::from_translation(Vec3::new(0.0, 1.6, -4.0));
    p.background = [0.0, 0.0, 0.0, 1.0];
    assert!(!step(&mut r, &e, &green, &p, 1.6, &[]), "the first frame");
    // Longer than the aurora's steps, well short of how long the same
    // pictures may be shown.
    let wait = Duration::from_millis(60);
    std::thread::sleep(wait);
    assert!(
        step(&mut r, &e, &green, &p, 1.6, &[]),
        "a plain background stays as it was"
    );
    p.aurora = Some(Aurora {
        floor: Some(0.0),
        centre: Vec3::ZERO,
        turn: Quat::IDENTITY,
        lights: 1.0,
        lights_down: 1.0,
    });
    assert!(
        !step(&mut r, &e, &green, &p, 1.6, &[]),
        "the aurora appears"
    );
    std::thread::sleep(wait);
    assert!(
        !step(&mut r, &e, &green, &p, 1.6, &[]),
        "the aurora drifts on"
    );
    assert_eq!(r.take_eye_frames().drawn(Redraw::Aurora), 1);
    e.destroy(&r);
}

/// A flat screen 4 m away on black, its picture red on the left half and
/// blue on the right, for screen glow.
fn glow_scene() -> (Arc<fp_media::VideoFrame>, VideoParams) {
    let f = frame(160, 90, |u, _| {
        if u < 0.5 {
            [240, 20, 20]
        } else {
            [20, 20, 240]
        }
    });
    let mut p = params(
        Projection::Flat,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    p.screen_pose = Mat4::from_translation(Vec3::new(0.0, 1.6, -4.0));
    p.background = [0.0, 0.0, 0.0, 1.0];
    (f, p)
}

const FULL_GLOW: ScreenGlow = ScreenGlow {
    brightness: 1.0,
    spread: 1.0,
};

#[test]
fn screen_glow_takes_each_edges_colour_and_leaves_the_picture_alone() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let (f, p) = glow_scene();
    let off = render(&mut r, &mut e, Some(&f), &p, &[]);
    r.set_screen_glow(Some(FULL_GLOW));
    // The colours come back once their frame slot comes round again.
    for _ in 0..2 {
        render(&mut r, &mut e, Some(&f), &p, &[]);
    }
    let on = render(&mut r, &mut e, Some(&f), &p, &[]);
    // The screen spans x 16 to 111 of the 128 px view.
    let (left, right, y) = (10, SIZE - 11, SIZE / 2);
    for (lit, unlit) in on.iter().zip(&off) {
        let (red, blue) = (px(lit, left, y), px(lit, right, y));
        assert!(red[0] > red[2] && red[0] > 15, "left glow: {red:?}");
        assert!(blue[2] > blue[0] && blue[2] > 15, "right glow: {blue:?}");
        assert_eq!(px(unlit, left, y), [0; 3]);
        for x in [SIZE / 4, SIZE / 2, 3 * SIZE / 4] {
            assert_eq!(px(lit, x, y), px(unlit, x, y), "picture at {x}");
        }
    }

    // Less spread fades it out sooner, less brightness dims it.
    for look in [
        ScreenGlow {
            spread: 0.1,
            ..FULL_GLOW
        },
        ScreenGlow {
            brightness: 0.1,
            ..FULL_GLOW
        },
    ] {
        r.set_screen_glow(Some(look));
        let [less, _] = render(&mut r, &mut e, Some(&f), &p, &[]);
        assert!(px(&less, 4, y)[0] < px(&on[0], 4, y)[0], "{look:?}");
    }

    r.set_screen_glow(None);
    assert_eq!(render(&mut r, &mut e, Some(&f), &p, &[]), off);

    r.set_anti_shimmer(true);
    let off = render(&mut r, &mut e, Some(&f), &p, &[]);
    r.set_screen_glow(Some(FULL_GLOW));
    for _ in 0..3 {
        render(&mut r, &mut e, Some(&f), &p, &[]);
    }
    let on = render(&mut r, &mut e, Some(&f), &p, &[]);
    assert_ne!(px(&on[0], left, y), [0; 3], "glow with anti-shimmer");
    for x in [SIZE / 4, SIZE / 2, 3 * SIZE / 4] {
        assert_eq!(px(&on[0], x, y), px(&off[0], x, y), "picture at {x}");
    }
    e.destroy(&r);
}

#[test]
fn screen_glow_looks_inside_a_letterbox() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let (_, p) = glow_scene();
    // Black bars 12% deep above and below a picture red at the top.
    let film = frame(160, 90, |_, v| {
        if !(0.12..0.88).contains(&v) {
            [0, 0, 0]
        } else if v < 0.5 {
            [240, 20, 20]
        } else {
            [20, 20, 240]
        }
    });
    r.set_screen_glow(Some(FULL_GLOW));
    // Above the screen's top edge (y 37), in the middle.
    let above = |img: &[u8]| px(img, SIZE / 2, 30);
    // Until the bars are found, the strip along the top is in the bar.
    for _ in 0..3 {
        render(&mut r, &mut e, Some(&film), &p, &[]);
    }
    let [first, _] = render(&mut r, &mut e, Some(&film), &p, &[]);
    assert!(above(&first)[0] < 15, "before: {:?}", above(&first));
    // Once they have held for a second, the colours come from inside them.
    let started = Instant::now();
    let lit = loop {
        let [l, _] = render(&mut r, &mut e, Some(&film), &p, &[]);
        let c = above(&l);
        if c[0] > 30 || started.elapsed() > Duration::from_secs(5) {
            break c;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(
        lit[0] > 30 && lit[0] > 2 * lit[2],
        "inside the bars: {lit:?}"
    );
    e.destroy(&r);
}

#[test]
fn screen_glow_stays_off_over_passthrough_and_without_a_video() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let (f, mut p) = glow_scene();
    r.set_screen_glow(Some(FULL_GLOW));
    for _ in 0..2 {
        render(&mut r, &mut e, Some(&f), &p, &[]);
    }
    let [lit, _] = render(&mut r, &mut e, Some(&f), &p, &[]);
    let (x, y) = (10, SIZE / 2);
    assert!(px(&lit, x, y)[0] > 15, "a red glow: {:?}", px(&lit, x, y));

    let [empty, _] = render(&mut r, &mut e, None, &p, &[]);
    assert_eq!(px(&empty, x, y), [0; 3]);

    // Back on the next video once its colours are in.
    for _ in 0..2 {
        render(&mut r, &mut e, Some(&f), &p, &[]);
    }
    let [relit, _] = render(&mut r, &mut e, Some(&f), &p, &[]);
    assert_eq!(px(&relit, x, y), px(&lit, x, y));

    p.background = [0.0; 4];
    let [passthrough, _] = render(&mut r, &mut e, Some(&f), &p, &[]);
    assert_eq!(px(&passthrough, x, y), [0; 3]);
    assert_eq!(alpha(&passthrough, x, y), 0);
    assert_eq!(centre(&passthrough), centre(&lit));

    // Partly black, it dims the room and leaves the picture as it is.
    p.background = [0.0, 0.0, 0.0, 0.6];
    let [dimmed, _] = render(&mut r, &mut e, Some(&f), &p, &[]);
    assert_eq!(px(&dimmed, x, y), [0; 3]);
    assert!(alpha(&dimmed, x, y).abs_diff(153) <= 1);
    assert_eq!(centre(&dimmed), centre(&lit));
    assert_eq!(alpha(&dimmed, SIZE / 2, SIZE / 2), 255);
    e.destroy(&r);
}

#[test]
fn cinema_lights_and_stereo_video_render_behind_panel_quads() {
    // Rooms come with the build only when their files were supplied.
    let Some(cinema) = CinemaRoom::ALL.into_iter().find(|r| r.is_available()) else {
        return;
    };
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let started = Instant::now();
    while !r.load_cinema(cinema) {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the room loads"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let sbs = frame(
        320,
        90,
        |u, _| {
            if u < 0.5 { [255, 0, 0] } else { [0, 0, 255] }
        },
    );
    let mut p = params(
        Projection::Flat,
        StereoLayout::SideBySide,
        ViewSettings::default(),
    );
    // The second row's seat, turned to look straight at the middle of the
    // screen.
    let seat = cinema.seat(2);
    let to = cinema.screen_centre(1) - seat;
    let up = to.y.atan2(Vec3::new(to.x, 0.0, to.z).length());
    let viewer = Mat4::from_translation(Vec3::Y * 1.6) * Mat4::from_rotation_x(-up);
    let pose = cinema.pose(viewer, seat);
    p.screen_pose = pose * Mat4::from_translation(cinema.screen_centre(1));
    p.background = [0.0, 0.0, 0.0, 1.0];
    let mut panel = QuadDraw::panel(
        QuadTexture::White,
        Mat4::from_translation(Vec3::new(-0.65, 1.6, -2.0)),
        0.32,
        0.32,
        1.0,
    );
    panel.color = [0.0, 1.0, 1.0, 1.0];
    let ceiling_light = |img: &[u8]| {
        img[..(SIZE * 20 * 4) as usize]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[..3].iter().map(|&c| u64::from(c)).sum::<u64>())
            .sum::<u64>()
    };

    // Use both settings so devices with fragment shading rate can run the same
    // check with the rate attachment enabled as well as without it.
    for (foveation, anti_shimmer) in [(Foveation::Off, false), (Foveation::High, true)] {
        r.set_foveation(foveation);
        r.set_anti_shimmer(anti_shimmer);
        let room = |lights, lights_down| CinemaParams {
            room: cinema,
            pose,
            seat,
            lights,
            lights_down,
            curvature: 0.0,
            size: 1,
            film_light: 0.0,
        };
        p.cinema = Some(room(0.0, 1.0));
        let dim = render(&mut r, &mut e, Some(&sbs), &p, &[panel]);
        p.cinema = Some(room(1.0, 1.0));
        let bright = render(&mut r, &mut e, Some(&sbs), &p, &[panel]);
        // None of the dimmed light left on: only the screen shows.
        p.cinema = Some(room(0.0, 0.0));
        let dark = render(&mut r, &mut e, Some(&sbs), &p, &[panel]);
        // Fully lit, how much is left on doesn't matter.
        p.cinema = Some(room(1.0, 0.0));
        let lit = render(&mut r, &mut e, Some(&sbs), &p, &[panel]);
        for (eye, (dim, bright)) in dim.iter().zip(&bright).enumerate() {
            assert!(
                ceiling_light(bright) > ceiling_light(dim) + 2000,
                "the room brightens in eye {eye} ({foveation:?})"
            );
            assert!(
                ceiling_light(&dark[eye]) == 0 && ceiling_light(dim) > 0,
                "the room goes dark in eye {eye}: {} {}",
                ceiling_light(&dark[eye]),
                ceiling_light(dim)
            );
            assert_eq!(ceiling_light(&lit[eye]), ceiling_light(bright), "eye {eye}");
            let video = if eye == 0 { is_red } else { is_blue };
            assert!(
                video(centre(dim)) && video(centre(bright)) && video(centre(&dark[eye])),
                "the room leaves the correct eye's video visible: {:?} {:?}",
                centre(dim),
                centre(bright)
            );
            let [red, green, blue] = px(bright, 43, SIZE / 2);
            assert!(red < 40 && green > 210 && blue > 210, "panel {eye}");
        }
    }

    let hdr = pq_frame(160, 90, false, |_, _| [0.65, 0.5, 0.35]);
    p.format.stereo = StereoLayout::Mono;
    let [with_room, _] = render(&mut r, &mut e, Some(&hdr), &p, &[]);
    p.cinema = None;
    let [without_room, _] = render(&mut r, &mut e, Some(&hdr), &p, &[]);
    assert_ne!(centre(&with_room), [0, 0, 0], "HDR picture remains visible");
    assert!(near(centre(&with_room), centre(&without_room), 1));
    e.destroy(&r);
}

#[test]
fn the_film_lights_a_cinema_in_its_own_colours() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let red_left = frame(160, 90, |u, _| if u < 0.5 { [240, 10, 10] } else { [0; 3] });
    let black = frame(160, 90, |_, _| [0; 3]);
    let rooms = CinemaRoom::ALL.into_iter().filter(|r| r.is_available());
    for room in rooms.filter(|r| r.film_light()) {
        let started = Instant::now();
        while !r.load_cinema(room) {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the room loads"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut p = params(
            Projection::Flat,
            StereoLayout::Mono,
            ViewSettings::default(),
        );
        let seat = room.seat(room.rows() / 2);
        let viewer =
            Mat4::from_translation(Vec3::Y * 1.6) * Mat4::from_rotation_x(-40f32.to_radians());
        let pose = room.pose(viewer, seat);
        p.screen_pose = pose * Mat4::from_translation(room.screen_centre(1));
        p.background = [0.0, 0.0, 0.0, 1.0];
        // Red, green and blue in the left and right thirds of the ceiling, which is
        // grey, with none of the room's own light left on.
        let mut thirds = |film_light, picture: &Arc<fp_media::VideoFrame>, settle: u64| {
            p.cinema = Some(CinemaParams {
                room,
                pose,
                seat,
                lights: 0.0,
                lights_down: 0.0,
                curvature: 0.0,
                size: 1,
                film_light,
            });
            // The colours come back once their frame slot comes round again.
            for _ in 0..3 {
                render(&mut r, &mut e, Some(picture), &p, &[]);
                std::thread::sleep(Duration::from_millis(settle));
            }
            let [eye, _] = render(&mut r, &mut e, Some(picture), &p, &[]);
            let sum = |from: u32| {
                let mut sum = [0u32; 3];
                for y in 0..SIZE / 3 {
                    for x in from..from + SIZE / 3 {
                        for (sum, c) in sum.iter_mut().zip(px(&eye, x, y)) {
                            *sum += u32::from(c);
                        }
                    }
                }
                sum
            };
            (sum(0), sum(SIZE - SIZE / 3))
        };
        let (left, right) = thirds(1.0, &red_left, 300);
        assert!(
            left[0] > 500 && left[0] > right[0] + right[0] / 20 && left[1] + left[2] < left[0] / 10,
            "{room:?}: {left:?} {right:?}"
        );
        let (twice, _) = thirds(2.0, &red_left, 300);
        assert!(
            twice[0] > left[0] + left[0] / 5,
            "{room:?} twice as strong: {twice:?} {left:?}"
        );
        let (left, right) = thirds(0.0, &red_left, 0);
        assert_eq!((left, right), ([0; 3], [0; 3]), "{room:?} without it");
        let (left, right) = thirds(1.0, &black, 500);
        assert!(
            left[0] + right[0] < 20,
            "{room:?} by a black picture: {left:?} {right:?}"
        );
    }
    e.destroy(&r);
}

#[test]
fn a_park_keeps_its_sky_while_its_lights_go_down() {
    let park = CinemaRoom::Park;
    if !park.is_available() {
        return;
    }
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let started = Instant::now();
    while !r.load_cinema(park) {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the room loads"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut p = params(
        Projection::Flat,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    p.background = [0.0, 0.0, 0.0, 1.0];
    // Lying back enough for the screen to leave the view, or looking down.
    let mut look_from = |metres: f32, up: f32, lights, lights_down| {
        let seat = park.seat_away(Some(metres));
        let viewer =
            Mat4::from_translation(Vec3::Y * 1.6) * Mat4::from_rotation_x(-up.to_radians());
        p.cinema = Some(CinemaParams {
            room: park,
            pose: park.pose(viewer, seat),
            seat,
            lights,
            lights_down,
            curvature: 0.0,
            size: 1,
            film_light: 0.0,
        });
        let [eye, _] = render(&mut r, &mut e, None, &p, &[]);
        eye.as_chunks::<4>()
            .0
            .iter()
            .map(|p| u64::from(p[0]) + u64::from(p[1]) + u64::from(p[2]))
            .collect::<Vec<u64>>()
    };
    let total = |view: &[u64]| view.iter().sum::<u64>();
    let sky = look_from(26.0, 80.0, 1.0, 1.0);
    assert_eq!(sky, look_from(26.0, 80.0, 0.0, 1.0), "the sky stays lit");
    assert_eq!(
        total(&look_from(26.0, 80.0, 0.0, 0.0)),
        0,
        "until none is left on"
    );
    let brightest = *sky.iter().max().expect("a picture");
    let mean = total(&sky) / sky.len() as u64;
    assert!(
        brightest > 2 * mean + 10,
        "stars stand out of the sky: {brightest} of {mean}"
    );
    // Its lantern goes out, so more goes than the 0.8 the rest loses.
    let (lit, dimmed) = (
        look_from(26.0, -60.0, 1.0, 1.0),
        look_from(26.0, -60.0, 0.0, 1.0),
    );
    assert!(
        total(&dimmed) * 2 < total(&lit) && total(&dimmed) > 0,
        "the picnic dims: {} {}",
        total(&lit),
        total(&dimmed)
    );
    // The blanket goes wherever you sit, and there is no sitting past the
    // ends.
    let ends = park.distances().expect("the park has no rows");
    let near = look_from(*ends.start(), -75.0, 1.0, 1.0);
    let differ = |a: &[u64], b: &[u64]| {
        a.iter()
            .zip(b)
            .filter(|(a, b)| a.abs_diff(**b) > 12)
            .count()
            * 100
            / a.len()
    };
    let far = look_from(*ends.end(), -75.0, 1.0, 1.0);
    assert!(differ(&near, &far) < 2, "the same picnic from both ends");
    assert_eq!(park.distance(Some(1000.0)), *ends.end());
    assert_eq!(park.distance(Some(0.0)), *ends.start());
    assert!(ends.contains(&park.distance(None)));
    e.destroy(&r);
}

#[test]
fn a_sideways_phone_clip_stands_upright() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // Stored as a phone does: the picture's top (red) on the frame's left.
    let f = frame(160, 90, |u, _| {
        if u < 0.5 {
            [230, 20, 20]
        } else {
            [20, 20, 230]
        }
    });
    let mut p = params(
        Projection::Flat,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    p.screen_pose = Mat4::from_translation(Vec3::new(0.0, 1.6, -4.0));
    p.background = [0.0, 0.0, 0.0, 1.0];
    p.rotation = 90;
    let [l, _] = render(&mut r, &mut e, Some(&f), &p, &[]);
    // 27° above and below the centre, on a screen 6 m tall at 4 m (±37°).
    assert!(
        is_red(px(&l, SIZE / 2, SIZE / 4)),
        "top {:?}",
        px(&l, SIZE / 2, SIZE / 4)
    );
    assert!(is_blue(px(&l, SIZE / 2, 3 * SIZE / 4)));
    // 3.4 m wide (±23°): 44° to the side is background.
    assert_eq!(px(&l, 2, SIZE / 2), [0, 0, 0]);

    p.rotation = 270;
    let [l, _] = render(&mut r, &mut e, Some(&f), &p, &[]);
    assert!(is_blue(px(&l, SIZE / 2, SIZE / 4)));
    assert!(is_red(px(&l, SIZE / 2, 3 * SIZE / 4)));
    e.destroy(&r);
}

#[test]
fn brightness_and_saturation_controls() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let grey = frame(64, 64, |_, _| [100, 120, 140]);
    let base = params(
        Projection::EQUIRECT_360,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    let [a, _] = render(&mut r, &mut e, Some(&grey), &base, &[]);
    let brighter = params(
        Projection::EQUIRECT_360,
        StereoLayout::Mono,
        ViewSettings {
            brightness: 0.2,
            ..Default::default()
        },
    );
    let [b, _] = render(&mut r, &mut e, Some(&grey), &brighter, &[]);
    let mono = params(
        Projection::EQUIRECT_360,
        StereoLayout::Mono,
        ViewSettings {
            saturation: 0.0,
            ..Default::default()
        },
    );
    let [m, _] = render(&mut r, &mut e, Some(&grey), &mono, &[]);
    let (ca, cb, cm) = (centre(&a), centre(&b), centre(&m));
    // The unadjusted picture reproduces the source colour.
    for (got, want) in ca.iter().zip([100u8, 120, 140]) {
        assert!((*got as i32 - want as i32).abs() <= 3, "neutral {ca:?}");
    }
    assert!(
        cb.iter().zip(ca).all(|(x, y)| *x > y + 30),
        "brighter {cb:?} vs {ca:?}"
    );
    assert!(cm[0].abs_diff(cm[2]) <= 2, "desaturated {cm:?}");
    e.destroy(&r);
}

/// `frame`'s colour at the centre under `settings`.
fn centre_with(
    r: &mut Renderer,
    e: &mut OffscreenEyes,
    frame: &Arc<fp_media::VideoFrame>,
    settings: ViewSettings,
) -> [u8; 3] {
    let p = params(Projection::EQUIRECT_360, StereoLayout::Mono, settings);
    centre(&render(r, e, Some(frame), &p, &[])[0])
}

/// The linear light of an 8-bit level of the eye target.
fn light_of(level: u8) -> f32 {
    let c = level as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[test]
fn exposure_doubles_the_light_and_keeps_black_white_and_the_detail_between() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let mut at = |level: u8, exposure: f32| {
        let grey = frame(64, 64, move |_, _| [level; 3]);
        let settings = ViewSettings {
            exposure,
            ..Default::default()
        };
        centre_with(&mut r, &mut e, &grey, settings)[1]
    };
    let (dark, up, down) = (at(80, 0.0), at(80, 1.0), at(80, -1.0));
    let ratio = |a: u8, b: u8| light_of(a) / light_of(b);
    assert!((ratio(up, dark) - 2.0).abs() < 0.1, "{dark} to {up}");
    assert!((ratio(down, dark) - 0.5).abs() < 0.05, "{dark} to {down}");
    assert!(at(0, 2.0) <= 1, "black stays black");
    assert!(at(255, 2.0) >= 253, "white stays white");
    // Clipped, all but the first would be white.
    let bright = [160, 190, 220, 250].map(|l| at(l, 1.0));
    assert!(bright.windows(2).all(|w| w[0] < w[1]), "{bright:?}");
    e.destroy(&r);
}

#[test]
fn tv_gamma_shows_standard_video_at_2_4() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    for level in [0u8, 40, 90, 150, 210, 255] {
        let grey = frame(64, 64, move |_, _| [level; 3]);
        let settings = ViewSettings {
            gamma: fp_core::view::TV_GAMMA,
            ..Default::default()
        };
        let got = centre_with(&mut r, &mut e, &grey, settings);
        let want = srgb([(level as f32 / 255.0).powf(2.4); 3]);
        assert!(near(got, want, 3), "{level}: {got:?} != {want:?}");
    }
    e.destroy(&r);
}

#[test]
fn warmth_and_tint_colour_the_light_without_changing_how_bright_it_is() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let grey = frame(64, 64, |_, _| [110; 3]);
    let luma = |c: [u8; 3]| {
        let [r, g, b] = c.map(light_of);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let mut at = |warmth, tint| {
        let settings = ViewSettings {
            warmth,
            tint,
            ..Default::default()
        };
        centre_with(&mut r, &mut e, &grey, settings)
    };
    let neutral = at(0.0, 0.0);
    assert!(neutral[0].abs_diff(neutral[2]) <= 2, "{neutral:?}");
    let (warm, cool) = (at(1.0, 0.0), at(-1.0, 0.0));
    assert!(warm[0] > warm[1] && warm[1] > warm[2], "warm {warm:?}");
    assert!(cool[0] < cool[1] && cool[1] < cool[2], "cool {cool:?}");
    let (pink, green) = (at(0.0, 1.0), at(0.0, -1.0));
    assert!(pink[0] > pink[1] && pink[2] > pink[1], "pink {pink:?}");
    assert!(
        green[1] > green[0] && green[1] > green[2],
        "green {green:?}"
    );
    for c in [warm, cool, pink, green] {
        let share = luma(c) / luma(neutral);
        assert!((share - 1.0).abs() < 0.06, "{c:?}: {share} of the light");
    }
    // White can't be brighter than the screen: it takes the colour instead.
    let white = frame(64, 64, |_, _| [255; 3]);
    let warm = ViewSettings {
        warmth: 1.0,
        ..Default::default()
    };
    let white = centre_with(&mut r, &mut e, &white, warm);
    assert!(white[0] >= 253 && white[2] < 220, "{white:?}");
    e.destroy(&r);
}

#[test]
fn exposure_lights_an_hdr_scene_before_its_tone_curve() {
    use fp_render::hdr::{DEFAULT_PEAK, nits_from_pq, tone_map};
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    for exposure in [-1.0f32, 0.0, 1.0] {
        let settings = ViewSettings {
            exposure,
            ..Default::default()
        };
        let p = params(Projection::EQUIRECT_360, StereoLayout::Mono, settings);
        let gain = exposure.exp2();
        for code in [0.3, 0.5, 0.65] {
            let f = pq_frame(64, 32, false, move |_, _| [code; 3]);
            // Measured only frames later, so at the default peak.
            let got = centre(&render(&mut r, &mut e, Some(&f), &p, &[])[0]);
            let nits = nits_from_pq(level(code)) * gain;
            let want = srgb(tone_map([nits; 3], DEFAULT_PEAK * gain));
            assert!(
                near(got, want, 3),
                "exposure {exposure}, {code}: {got:?} != {want:?}"
            );
            render(&mut r, &mut e, None, &p, &[]);
        }
    }
    e.destroy(&r);
}

/// A 10-bit PQ frame of `rgb(u, v)`, PQ-coded R'G'B' (BT.2020 when `wide`).
fn pq_frame(
    w: u32,
    h: u32,
    wide: bool,
    rgb: impl Fn(f32, f32) -> [f32; 3],
) -> Arc<fp_media::VideoFrame> {
    let rgba: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (u, v) = (
                ((i % w) as f32 + 0.5) / w as f32,
                ((i / w) as f32 + 0.5) / h as f32,
            );
            let [r, g, b] = rgb(u, v).map(|c| (c * 255.0).round() as u8);
            [r, g, b, 255]
        })
        .collect();
    let mut f =
        fp_media::VideoFrame::from_rgba_as(w, h, &rgba, PixelLayout::P010, true).expect("frame");
    f.color.transfer = fp_media::info::Transfer::Pq;
    f.color.wide_gamut = wide;
    Arc::new(f)
}

/// What the eye target holds for linear `c` (1.0 the screen's white).
fn srgb(c: [f32; 3]) -> [u8; 3] {
    c.map(|l| {
        let l = l.clamp(0.0, 1.0);
        let e = if l <= 0.003_130_8 {
            12.92 * l
        } else {
            1.055 * l.powf(1.0 / 2.4) - 0.055
        };
        (e * 255.0).round() as u8
    })
}

fn near(got: [u8; 3], want: [u8; 3], tol: u8) -> bool {
    got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= tol)
}

/// The PQ code a test frame's 8-bit level stands for.
fn level(pq: f32) -> f32 {
    (pq * 255.0).round() / 255.0
}

#[test]
fn hdr_is_tone_mapped_to_the_scenes_measured_peak() {
    use fp_render::hdr::{self, DEFAULT_PEAK, nits_from_pq, tone_map};
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let p = params(
        Projection::EQUIRECT_360,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    // Mid-grey around diffuse white, with 1000-nit highlights along the top.
    let (mid, top) = (level(0.58), level(0.75));
    let scene = |wide| {
        pq_frame(256, 128, wide, move |_, v| {
            [if v < 0.1 { top } else { mid }; 3]
        })
    };
    let want = |peak: f32| srgb(tone_map([nits_from_pq(mid); 3], peak));
    let shown =
        |r: &mut Renderer, e: &mut OffscreenEyes, f| centre(&render(r, e, Some(&f), &p, &[])[0]);

    // Nothing measured yet: the default peak.
    let got = shown(&mut r, &mut e, scene(false));
    assert_eq!(r.hdr_peak(), DEFAULT_PEAK);
    assert!(
        near(got, want(DEFAULT_PEAK), 3),
        "{got:?} != {:?}",
        want(DEFAULT_PEAK)
    );

    // The first frame's measurement comes back once its slot comes round.
    shown(&mut r, &mut e, scene(false));
    let got = shown(&mut r, &mut e, scene(false));
    let peak = r.hdr_peak();
    let highlight = nits_from_pq(top);
    assert!(
        (peak / highlight - 1.0).abs() < 0.06,
        "measured {peak} nits, highlights are {highlight}"
    );
    assert!(
        near(got, want(peak), 3),
        "{got:?} != {:?} at {peak} nits",
        want(peak)
    );
    // Grey is grey in BT.2020 too.
    let wide = shown(&mut r, &mut e, scene(true));
    assert!(near(wide, got, 2), "{wide:?} != {got:?}");

    // A cut to a darker scene, highlights at 400 nits: the peak jumps to it.
    let dark_top = level(hdr::pq_from_nits(400.0));
    let dark = || {
        pq_frame(256, 128, false, move |_, v| {
            [if v < 0.1 { dark_top } else { 0.3 }; 3]
        })
    };
    for _ in 0..3 {
        shown(&mut r, &mut e, dark());
    }
    let peak = r.hdr_peak();
    assert!(
        (peak / nits_from_pq(dark_top) - 1.0).abs() < 0.06,
        "measured {peak} nits after the cut"
    );
    // Closing the video forgets the scene.
    render(&mut r, &mut e, None, &p, &[]);
    assert_eq!(r.hdr_peak(), DEFAULT_PEAK);
    e.destroy(&r);
}

#[test]
fn new_images_for_a_frame_dont_lose_the_scenes_peak() {
    use fp_render::hdr::{self, DEFAULT_PEAK, nits_from_pq};
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let p = params(
        Projection::EQUIRECT_360,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    let top = level(hdr::pq_from_nits(300.0));
    let scene = |w, h| {
        pq_frame(w, h, false, move |_, v| {
            [if v < 0.1 { top } else { 0.3 }; 3]
        })
    };
    let measured = |r: &Renderer| (r.hdr_peak() / nits_from_pq(top) - 1.0).abs() < 0.06;
    // The second frame needs an image set of its own, as a frame copied out
    // of the decoder does amid others read in its buffers: the first one's
    // measurement still counts.
    for _ in 0..3 {
        render(&mut r, &mut e, Some(&scene(256, 128)), &p, &[]);
    }
    assert!(measured(&r), "measured {} nits", r.hdr_peak());
    // Another size: another video, measured afresh.
    render(&mut r, &mut e, Some(&scene(128, 64)), &p, &[]);
    assert_eq!(r.hdr_peak(), DEFAULT_PEAK);
    for _ in 0..2 {
        render(&mut r, &mut e, Some(&scene(128, 64)), &p, &[]);
    }
    assert!(measured(&r), "measured {} nits", r.hdr_peak());
    e.destroy(&r);
}

#[test]
fn saturated_bt2020_colours_are_compressed_into_the_screens_gamut() {
    use fp_render::hdr::{bt2020_to_709, gamut_compress, nits_from_pq, tone_map};
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let p = params(
        Projection::EQUIRECT_360,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    for (name, colour) in [
        ("green", [0.0, 0.6, 0.0]),
        ("cyan", [0.0, 0.55, 0.6]),
        ("red", [0.62, 0.05, 0.05]),
    ] {
        let c = colour.map(level);
        let mut got = [0; 3];
        // The third frame is shown with the first one's measured peak.
        for _ in 0..3 {
            let f = pq_frame(64, 32, true, move |_, _| c);
            got = centre(&render(&mut r, &mut e, Some(&f), &p, &[])[0]);
        }
        let nits = bt2020_to_709(c.map(nits_from_pq));
        let want = srgb(tone_map(gamut_compress(nits), r.hdr_peak()));
        assert!(near(got, want, 3), "{name}: {got:?} != {want:?}");
        // Clipping each channel would have left one or two at zero.
        assert!(got.iter().all(|&ch| ch > 0), "{name} clipped: {got:?}");
        render(&mut r, &mut e, None, &p, &[]);
    }
    e.destroy(&r);
}

/// A flat screen 6 m wide, 4 m ahead at eye height, on black: 96 pixels.
fn flat_ahead(stereo: StereoLayout, settings: ViewSettings) -> VideoParams {
    VideoParams {
        screen_pose: Mat4::from_translation(Vec3::new(0.0, 1.6, -4.0)),
        background: [0.0, 0.0, 0.0, 1.0],
        ..params(Projection::Flat, stereo, settings)
    }
}

/// The left eye's picture of `f`, its head turned `yaw` degrees.
fn turned(
    r: &mut Renderer,
    e: &mut OffscreenEyes,
    f: &Arc<fp_media::VideoFrame>,
    p: &VideoParams,
    yaw: f32,
) -> Vec<u8> {
    let head = Quat::from_rotation_y(yaw.to_radians());
    let views = [-0.032, 0.032].map(|x| EyeView {
        view: view(Vec3::new(x, 1.6, 0.0), head),
        proj: projection(Fov::symmetric(90.0), 0.05, 100.0),
    });
    r.begin_frame().unwrap();
    r.set_video(Some(f)).unwrap();
    r.draw(&e.targets(), &views, p, &[]).unwrap();
    r.end_frame().unwrap();
    e.read(r, 0).unwrap()
}

#[test]
fn anti_shimmer_holds_fine_detail_on_a_shrunk_flat_picture_still() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // White lines one video pixel wide, about four of them to an eye pixel.
    let f = frame(384, 216, |u, _| {
        if ((u * 384.0) as u32).is_multiple_of(16) {
            [255; 3]
        } else {
            [0; 3]
        }
    });
    // How much of the middle row's light comes and goes as the head turns by
    // less than a pixel.
    let mut flicker = |anti_shimmer, sharpen| {
        r.set_anti_shimmer(anti_shimmer);
        let settings = ViewSettings {
            sharpen,
            ..Default::default()
        };
        let p = flat_ahead(StereoLayout::Mono, settings);
        let lit: Vec<u32> = (0..8)
            .map(|i| {
                let img = turned(&mut r, &mut e, &f, &p, i as f32 * 0.1);
                (0..SIZE).map(|x| px(&img, x, SIZE / 2)[1] as u32).sum()
            })
            .collect();
        let (low, high) = (*lit.iter().min().unwrap(), *lit.iter().max().unwrap());
        (high - low) as f32 / high as f32
    };
    let off = flicker(false, 0.0);
    let (plain, sharpened) = (flicker(true, 0.0), flicker(true, 1.0));
    assert!(off > 0.4, "{off}");
    assert!(plain < 0.2, "{plain}");
    assert!(sharpened < 0.25, "{sharpened}");
    e.destroy(&r);
}

#[test]
fn a_shrunk_picture_never_mixes_in_the_other_eyes() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let f = frame(1024, 288, |u, _| {
        if u < 0.5 {
            [230, 20, 20]
        } else {
            [20, 20, 230]
        }
    });
    let p = flat_ahead(StereoLayout::SideBySide, ViewSettings::default());
    r.set_anti_shimmer(true);
    let [l, right] = render(&mut r, &mut e, Some(&f), &p, &[]);
    assert!(is_red(centre(&l)) && is_blue(centre(&right)));
    for x in 0..SIZE {
        let (a, b) = (px(&l, x, SIZE / 2), px(&right, x, SIZE / 2));
        assert!(a[2] < 60, "left eye at {x}: {a:?}");
        assert!(b[0] < 60, "right eye at {x}: {b:?}");
    }
    e.destroy(&r);
}

#[test]
fn a_dark_gradient_shows_no_bands() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let p = flat_ahead(StereoLayout::Mono, ViewSettings::default());
    // One code brighter from the middle on: a gradient over the 12 pixels
    // between the middles of two of the video's.
    let rgba: Vec<u8> = (0..32)
        .flat_map(|i| {
            if i % 8 < 4 {
                [20, 20, 20, 255]
            } else {
                [21, 21, 21, 255]
            }
        })
        .collect();
    let f = fp_media::VideoFrame::from_rgba_as(8, 4, &rgba, PixelLayout::P010, true);
    let f = Arc::new(f.expect("frame"));
    let [l, _] = render(&mut r, &mut e, Some(&f), &p, &[]);
    let column = |x: u32| {
        let rows = SIZE / 2 - 20..SIZE / 2 + 20;
        rows.map(|y| px(&l, x, y)[1] as f32).sum::<f32>() / 40.0
    };
    let (dark, light) = (column(SIZE / 2 - 14), column(SIZE / 2 + 14));
    assert!(light - dark > 0.5, "{dark} to {light}");
    // Each column averages to its place between them, where a band would sit
    // at one end or the other.
    for i in 0..12 {
        let got = column(SIZE / 2 - 6 + i);
        let want = dark + (light - dark) * (i as f32 + 0.5) / 12.0;
        assert!((got - want).abs() < 0.25, "column {i}: {got}, not {want}");
    }
    // Black stays black.
    let black = frame(8, 4, |_, _| [0; 3]);
    let [l, _] = render(&mut r, &mut e, Some(&black), &p, &[]);
    for x in SIZE / 4..3 * SIZE / 4 {
        assert_eq!(px(&l, x, SIZE / 2), [0; 3], "at {x}");
    }
    e.destroy(&r);
}

#[test]
fn frames_are_timed_on_the_gpu() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let p = params(
        Projection::EQUIRECT_360,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    let f = frame(64, 32, |_, _| [200, 100, 50]);
    // A frame's times come back once its slot comes round, two frames on.
    for _ in 0..3 {
        render(&mut r, &mut e, Some(&f), &p, &[]);
    }
    let Some(t) = r.gpu_times() else {
        eprintln!("skipping: no GPU timestamps");
        e.destroy(&r);
        return;
    };
    let (Some(eyes), Some(video), Some(total)) = (t.eyes, t.video, t.total) else {
        panic!("parts missing: {t:?}");
    };
    assert!(eyes > 0.0 && eyes <= total && video <= total, "{t:?}");
    e.destroy(&r);
}

#[test]
fn every_upload_layout_renders_like_i420() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let p = params(
        Projection::EQUIRECT_360,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    // 200 pixels wide: every layout's rows get padded, so a stride or plane
    // offset taken wrong shows up as well as a wrong matrix.
    let (w, h) = (200u32, 100u32);
    type Paint<'a> = &'a dyn Fn(u32, u32) -> [u8; 3];
    let mut draw = |paint: Paint, layout, full_range| {
        let rgba: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let [r, g, b] = paint(i % w, i / w);
                [r, g, b, 255]
            })
            .collect();
        let f = fp_media::VideoFrame::from_rgba_as(w, h, &rgba, layout, full_range).expect("frame");
        let [l, _] = render(&mut r, &mut e, Some(&Arc::new(f)), &p, &[]);
        l
    };
    let layouts = [
        PixelLayout::I420 { bits: 10 },
        PixelLayout::Nv12,
        PixelLayout::P010,
    ];
    let solid = |c: [u8; 3]| move |_: u32, _: u32| c;
    let gradient = |x: u32, y: u32| {
        let (r, g) = ((x * 255 / w) as u8, (y * 255 / h) as u8);
        [r, g, 255 - r]
    };
    let paints: [(&str, Paint); 5] = [
        ("red", &solid([230, 20, 20])),
        ("green", &solid([20, 200, 40])),
        ("blue", &solid([30, 40, 220])),
        ("grey", &solid([100, 120, 140])),
        ("gradient", &gradient),
    ];
    for (name, paint) in paints {
        let want = draw(paint, PixelLayout::I420 { bits: 8 }, true);
        for layout in layouts {
            for full_range in [true, false] {
                // Quantisation and swscale's 10-bit chroma filtering move
                // gradients by a few levels; a wrong stride, plane offset or
                // matrix moves them by tens.
                let got = draw(paint, layout, full_range);
                let (worst, at) = got
                    .iter()
                    .zip(&want)
                    .enumerate()
                    .map(|(i, (g, w))| (g.abs_diff(*w), i / 4))
                    .max()
                    .unwrap();
                assert!(
                    worst <= 6,
                    "{name} as {layout:?} full_range={full_range}: off by {worst} at pixel \
                     {at}: {:?}, I420 gives {:?}",
                    &got[at * 4..at * 4 + 3],
                    &want[at * 4..at * 4 + 3]
                );
            }
        }
    }
    e.destroy(&r);
}

#[test]
fn egui_panel_and_pointer_render_in_the_scene() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    let panel = r.create_panel(512, 256).unwrap();
    let ctx = egui::Context::default();
    ctx.set_pixels_per_point(2.0);
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(256.0, 128.0),
        )),
        ..Default::default()
    };
    let out = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("FramePlayerX");
            let _ = ui.button("Play");
        });
    });
    let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
    let bg = [0.0, 0.0, 0.0, 1.0];
    let mut p = params(
        Projection::Flat,
        StereoLayout::Mono,
        ViewSettings::default(),
    );
    p.background = bg;
    let quad = QuadDraw::panel(
        QuadTexture::Panel(panel),
        Mat4::from_translation(Vec3::new(0.0, 1.6, -1.0)),
        1.0,
        0.5,
        1.0,
    );
    let ray = QuadDraw::line(
        Vec3::new(0.2, 1.3, -0.2),
        Vec3::new(0.0, 1.6, -1.0),
        0.01,
        Vec3::new(0.0, 1.6, 0.0),
        [1.0, 1.0, 1.0, 1.0],
    );

    r.begin_frame().unwrap();
    r.set_video(None).unwrap();
    r.paint_panel(panel, &prims, &out.textures_delta, out.pixels_per_point)
        .unwrap();
    r.draw(&e.targets(), &eyes_at(1.6), &p, &[quad, ray])
        .unwrap();
    r.end_frame().unwrap();
    let img = e.read(&r, 0).unwrap();

    let out_dir =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/render-tests");
    std::fs::create_dir_all(&out_dir).ok();
    let f = std::fs::File::create(out_dir.join("panel.png")).unwrap();
    let mut enc = png::Encoder::new(f, SIZE, SIZE);
    enc.set_color(png::ColorType::Rgba);
    enc.write_header().unwrap().write_image_data(&img).unwrap();

    // The panel covers the centre with egui's dark-grey panel fill and text.
    let c = centre(&img);
    assert!(c != [0, 0, 0], "panel missing at centre");
    let distinct: std::collections::HashSet<[u8; 3]> = (40..88)
        .flat_map(|y| (16..112).map(move |x| (x, y)))
        .map(|(x, y)| px(&img, x, y))
        .collect();
    assert!(
        distinct.len() > 8,
        "panel looks blank: {} colours",
        distinct.len()
    );
    // Outside the panel: background.
    assert_eq!(px(&img, 2, 2), [0, 0, 0]);
    r.destroy_panel(panel);
    e.destroy(&r);
}

#[test]
fn height_moves_the_viewer_against_the_horizon() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // Sky red, ground blue, the horizon through the middle of the view.
    let f = frame(256, 128, |_, v| {
        if v < 0.5 {
            [230, 20, 20]
        } else {
            [20, 20, 230]
        }
    });
    let at = |height: f32| {
        params(
            Projection::EQUIRECT_360,
            StereoLayout::Mono,
            ViewSettings {
                height,
                ..Default::default()
            },
        )
    };
    // About 3.6° above and below the middle.
    let (up, down) = ((SIZE / 2, SIZE / 2 - 4), (SIZE / 2, SIZE / 2 + 4));
    let [l, _] = render(&mut r, &mut e, Some(&f), &at(0.0), &[]);
    assert!(is_red(px(&l, up.0, up.1)) && is_blue(px(&l, down.0, down.1)));
    // Lower yourself and the ground rises past eye level; raise yourself and
    // the sky sinks below it.
    let [l, _] = render(&mut r, &mut e, Some(&f), &at(-0.5), &[]);
    assert!(
        is_blue(px(&l, up.0, up.1)),
        "lowered {:?}",
        px(&l, up.0, up.1)
    );
    let [l, _] = render(&mut r, &mut e, Some(&f), &at(0.5), &[]);
    assert!(
        is_red(px(&l, down.0, down.1)),
        "raised {:?}",
        px(&l, down.0, down.1)
    );
    e.destroy(&r);
}

#[test]
fn forward_follows_the_way_the_video_was_centred() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // Red left of the video's front, blue right of it.
    let f = frame(256, 128, |u, _| {
        if u < 0.5 {
            [230, 20, 20]
        } else {
            [20, 20, 230]
        }
    });
    // Recentred while facing 90° to the left, as the app does: the anchor
    // turns the picture and the viewer's forward.
    let facing = Quat::from_rotation_y(90f32.to_radians());
    let p = VideoParams {
        anchor: facing,
        ..params(
            Projection::EQUIRECT_360,
            StereoLayout::Mono,
            ViewSettings {
                forward: 0.8,
                ..Default::default()
            },
        )
    };
    let ev = |x: f32| EyeView {
        view: view(facing * Vec3::new(x, 0.0, 0.0) + Vec3::Y * 1.6, facing),
        proj: projection(Fov::symmetric(90.0), 0.05, 100.0),
    };
    r.begin_frame().unwrap();
    r.set_video(Some(&f)).unwrap();
    r.draw(&e.targets(), &[ev(-0.032), ev(0.032)], &p, &[])
        .unwrap();
    r.end_frame().unwrap();
    let l = e.read(&r, 0).unwrap();
    // Moving straight at the front keeps it in the middle (sideways, it
    // slid about 15°).
    let (left, right) = (
        px(&l, SIZE / 2 - 4, SIZE / 2),
        px(&l, SIZE / 2 + 4, SIZE / 2),
    );
    assert!(is_red(left) && is_blue(right), "{left:?} {right:?}");
    e.destroy(&r);
}

#[test]
fn stereo_alignment_stays_vertical_when_recentred_sideways() {
    let Some((mut r, mut e)) = setup() else {
        return;
    };
    // Red above the horizon, blue below.
    let f = frame(256, 128, |_, v| {
        if v < 0.5 {
            [230, 20, 20]
        } else {
            [20, 20, 230]
        }
    });
    // Recentred facing 90° to the left, looking straight ahead.
    let facing = Quat::from_rotation_y(90f32.to_radians());
    let ev = |x: f32| EyeView {
        view: view(facing * Vec3::new(x, 0.0, 0.0) + Vec3::Y * 1.6, facing),
        proj: projection(Fov::symmetric(90.0), 0.05, 100.0),
    };
    let p = VideoParams {
        anchor: facing,
        ..params(
            Projection::EQUIRECT_360,
            StereoLayout::Mono,
            ViewSettings {
                vertical_align: 20.0,
                ..ViewSettings::default()
            },
        )
    };
    r.begin_frame().unwrap();
    r.set_video(Some(&f)).unwrap();
    r.draw(&e.targets(), &[ev(-0.032), ev(0.032)], &p, &[])
        .unwrap();
    r.end_frame().unwrap();
    let (l, rr) = (
        centre(&e.read(&r, 0).unwrap()),
        centre(&e.read(&r, 1).unwrap()),
    );
    // One eye's horizon moves up and the other's down, rather than both
    // turning about the middle of the view.
    assert!(
        (is_red(l) && is_blue(rr)) || (is_blue(l) && is_red(rr)),
        "{l:?} {rr:?}"
    );
    e.destroy(&r);
}
