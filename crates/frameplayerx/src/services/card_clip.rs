//! The short clip a feed keeps of a scene, played on the scene's card
//! without sound while the card is pointed at. Each clip has a thread that
//! reads, decodes and paces it, so the UI only uploads pictures.

use crate::services::Opener;
use crate::services::prober;
use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded};
use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use fp_core::format::{Projection, StereoLayout, VideoFormat};
use fp_library::ThumbnailCrop;
use fp_media::thumb::{Clip, Crop};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long a card is pointed at before its clip is asked for: passing over
/// the cards asks the server for nothing.
const DWELL: Duration = Duration::from_millis(350);
/// How long a clip takes to cover the still picture.
const FADE: f32 = 0.2;
/// The least time between two pictures shown. Every one redraws the panel.
const APART: f64 = 1.0 / 31.0;
/// The longest a picture stays, whatever its clip's timestamps say.
const LONGEST: f64 = 1.0;
/// The pictures' largest width and height: a card's, on the panel's pixels.
const SIDE: u32 = 480;

/// The scene a card stands for, at `url` in the feed `source`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneRef<'a> {
    pub source: &'a str,
    pub url: &'a str,
}

/// The clip of the card pointed at.
pub struct CardClips {
    opener: Arc<Opener>,
    playing: Option<Playing>,
    /// Scenes (by source and address) whose server keeps no clip of them.
    without: HashSet<(String, String)>,
}

struct Playing {
    source: String,
    url: String,
    /// When the card was first pointed at.
    since: Instant,
    /// The panel's pass that last showed the card pointed at.
    pass: u64,
    thread: Option<Thread>,
    /// The picture showing, and when the first one did.
    picture: Option<(TextureHandle, Instant)>,
}

struct Thread {
    pictures: Receiver<Reply>,
    /// Also fails its reads in progress.
    cancelled: Arc<AtomicBool>,
}

impl Drop for Thread {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

enum Reply {
    Picture(ColorImage),
    /// The server keeps no clip of the scene.
    NoClip,
}

impl CardClips {
    pub fn new(opener: Arc<Opener>) -> CardClips {
        CardClips {
            opener,
            playing: None,
            without: HashSet::new(),
        }
    }

    /// Asks the servers again which scenes have a clip.
    pub fn forget(&mut self) {
        self.playing = None;
        self.without.clear();
    }

    /// Called by the card pointed at each time it is drawn: its clip's
    /// picture, once there is one, and how far it covers the still one
    /// (0 to 1).
    pub fn show(&mut self, ctx: &Context, scene: SceneRef) -> Option<(TextureHandle, f32)> {
        let same = |p: &Playing| p.source == scene.source && p.url == scene.url;
        if !self.playing.as_ref().is_some_and(same) {
            self.playing = None;
            let key = (scene.source.to_string(), scene.url.to_string());
            if self.without.contains(&key) {
                return None;
            }
            self.playing = Some(Playing {
                source: key.0,
                url: key.1,
                since: Instant::now(),
                pass: 0,
                thread: None,
                picture: None,
            });
        }
        let p = self.playing.as_mut()?;
        p.pass = ctx.cumulative_pass_nr();
        if p.thread.is_none() {
            match DWELL.checked_sub(p.since.elapsed()) {
                Some(left) if !left.is_zero() => ctx.request_repaint_after(left),
                _ => p.thread = start(self.opener.clone(), &p.source, &p.url),
            }
        }
        let (texture, first) = p.picture.as_ref()?;
        let covers = (first.elapsed().as_secs_f32() / FADE).min(1.0);
        if covers < 1.0 {
            ctx.request_repaint();
        }
        Some((texture.clone(), covers))
    }

    /// Takes the next picture of the clip playing on the panel of `ctx`; true
    /// when there is one to draw. Ends the clip once the panel is hidden
    /// (`shown`) or was drawn without the card being pointed at.
    pub fn poll(&mut self, ctx: &Context, shown: bool) -> bool {
        let Some(p) = &mut self.playing else {
            return false;
        };
        if !shown || ctx.cumulative_pass_nr() > p.pass + 1 {
            self.playing = None;
            return false;
        }
        let Some(thread) = &p.thread else {
            return false;
        };
        match thread.pictures.try_recv() {
            Ok(Reply::Picture(image)) => {
                match &mut p.picture {
                    Some((texture, _)) if texture.size() == image.size => {
                        texture.set_partial([0, 0], image, TextureOptions::LINEAR);
                    }
                    Some((texture, _)) => texture.set(image, TextureOptions::LINEAR),
                    None => {
                        let texture = ctx.load_texture("card-clip", image, TextureOptions::LINEAR);
                        p.picture = Some((texture, Instant::now()));
                    }
                }
                true
            }
            Ok(Reply::NoClip) => {
                self.without.insert((p.source.clone(), p.url.clone()));
                false
            }
            // Ended or never opened: what shows stays, and it isn't tried
            // again until the card is pointed at anew.
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => false,
        }
    }
}

fn start(opener: Arc<Opener>, source: &str, url: &str) -> Option<Thread> {
    let (send, pictures) = bounded(1);
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    let (source, url) = (source.to_string(), url.to_string());
    std::thread::Builder::new()
        .name("fp-card-clip".into())
        .spawn(move || {
            let scene = SceneRef {
                source: &source,
                url: &url,
            };
            match play(&opener, scene, &stop, &send) {
                Err(e) if !stop.load(Ordering::Relaxed) => log::info!("no preview clip: {e}"),
                _ => {}
            }
        })
        .map_err(|e| log::warn!("starting a preview clip: {e}"))
        .ok()?;
    Some(Thread {
        pictures,
        cancelled,
    })
}

/// Plays a scene's clip over and over into `send`, until `stop` or until
/// nothing takes its pictures any more.
fn play(
    opener: &Opener,
    scene: SceneRef,
    stop: &Arc<AtomicBool>,
    send: &Sender<Reply>,
) -> Result<(), String> {
    let source = opener.source(scene.source).ok_or("no such source")?;
    let feed = source.as_scene_feed().ok_or("not a scene feed")?;
    let Some(found) = feed.preview_clip(scene.url).map_err(|e| e.to_string())? else {
        let _ = send.send(Reply::NoClip);
        return Ok(());
    };
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    let mut clip = Clip::open(found.media, &found.name, stop.clone()).map_err(|e| e.to_string())?;
    let crop = eye(found.format, clip.size());
    let mut due = Instant::now();
    loop {
        let mut last: Option<f64> = None;
        let mut pictures = 0;
        while let Some(at) = clip.advance().map_err(|e| e.to_string())? {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let apart = match last {
                Some(last) if (0.0..APART).contains(&(at - last)) => continue,
                Some(last) => (at - last).clamp(APART, LONGEST),
                None => APART,
            };
            last = Some(at);
            let picture = clip.picture(SIDE, SIDE, crop).map_err(|e| e.to_string())?;
            // One that comes late shows at once, and the rest follow it.
            due = (due + Duration::from_secs_f64(apart)).max(Instant::now());
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            let image = ColorImage::from_rgba_unmultiplied(
                [picture.width as usize, picture.height as usize],
                &picture.pixels,
            );
            if send.send(Reply::Picture(image)).is_err() {
                return Ok(());
            }
            pictures += 1;
        }
        // A still has nothing more to show.
        if pictures < 2 {
            return Ok(());
        }
        clip.restart().map_err(|e| e.to_string())?;
    }
}

/// The part of a clip `size` pixels large to show, of a scene in `format`:
/// some servers make clips of one eye and some of the whole frame, which
/// only their shape tells apart.
fn eye(format: Option<VideoFormat>, size: (u32, u32)) -> Crop {
    let Some(format) = format.filter(|_| size.0 > 0 && size.1 > 0) else {
        return Crop::Full;
    };
    let one = match format.projection {
        Projection::Equirect { h_fov, v_fov } => f64::from(h_fov / v_fov),
        Projection::Fisheye { .. } => 1.0,
        _ => 16.0 / 9.0,
    };
    let both = match format.stereo {
        StereoLayout::SideBySide => one * 2.0,
        StereoLayout::TopBottom => one / 2.0,
        // Halved eyes make a frame of one eye's shape.
        _ => return Crop::Full,
    };
    let shape = f64::from(size.0) / f64::from(size.1);
    let off = |from: f64| (shape / from).ln().abs();
    if off(both) < off(one) {
        prober::crop(ThumbnailCrop::for_format(&format))
    } else {
        Crop::Full
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::source::{ByteSource, Entry, FileSource};
    use fp_sources::{
        Error, FeedLibrary, FeedScene, PreviewClip, Result, SceneFeed, SceneInfo, Source,
        SourceKind,
    };
    use std::sync::atomic::AtomicUsize;

    /// A feed with a clip of the scene "beach" and none of the others.
    #[derive(Default)]
    struct Feed {
        asked: AtomicUsize,
    }

    impl Source for Feed {
        fn id(&self) -> &str {
            "feed"
        }
        fn name(&self) -> &str {
            "Feed"
        }
        fn kind(&self) -> SourceKind {
            SourceKind::DeoVr
        }
        fn describe(&self) -> String {
            String::new()
        }
        fn list(&self, _: Option<&str>) -> Result<Vec<Entry>> {
            Ok(Vec::new())
        }
        fn open(&self, l: &str) -> Result<Arc<dyn ByteSource>> {
            Err(Error::NotFound(l.into()))
        }
        fn as_scene_feed(&self) -> Option<&dyn SceneFeed> {
            Some(self)
        }
    }

    impl SceneFeed for Feed {
        fn library(&self) -> Result<FeedLibrary> {
            Ok(FeedLibrary::default())
        }
        fn scene(&self, _: &str, _: bool) -> Result<SceneInfo> {
            Ok(SceneInfo::default())
        }
        fn preview_clip(&self, url: &str) -> Result<Option<PreviewClip>> {
            self.asked.fetch_add(1, Ordering::Relaxed);
            let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../fp-media/tests/data/h264_aac_180_LR.mp4");
            Ok((url == "beach").then(|| PreviewClip {
                name: "clip.mp4".into(),
                media: Arc::new(FileSource::open(&file).unwrap()),
                format: Some(VideoFormat::new(
                    Projection::EQUIRECT_180,
                    StereoLayout::SideBySide,
                )),
            }))
        }
        fn scan(&self) -> Option<Vec<FeedScene>> {
            None
        }
        fn set_favorite(&self, _: &str, _: bool) -> Result<()> {
            Ok(())
        }
        fn set_rating(&self, _: &str, _: u8) -> Result<()> {
            Ok(())
        }
        fn set_version(&self, _: &str, _: Option<&str>) {}
    }

    /// Runs the panel for `time` with the card `url` pointed at, and counts
    /// the clip's pictures.
    fn point(clips: &mut CardClips, ctx: &Context, url: Option<&str>, time: Duration) -> usize {
        let until = Instant::now() + time;
        let mut pictures = 0;
        while Instant::now() < until {
            pictures += usize::from(clips.poll(ctx, true));
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                if let Some(url) = url {
                    let source = "feed";
                    clips.show(ctx, SceneRef { source, url });
                }
            });
            std::thread::sleep(Duration::from_millis(2));
        }
        pictures
    }

    #[test]
    fn a_clip_plays_while_its_card_is_pointed_at() {
        let feed = Arc::new(Feed::default());
        let opener = Arc::new(Opener::new());
        opener.insert_source(feed.clone());
        let mut clips = CardClips::new(opener);
        let ctx = Context::default();
        let asked = || feed.asked.load(Ordering::Relaxed);

        point(&mut clips, &ctx, Some("beach"), DWELL / 3);
        point(&mut clips, &ctx, Some("wood"), DWELL / 3);
        assert_eq!(asked(), 0, "passing over them");

        // Two seconds of 30 pictures each, so it starts over.
        let shown = point(&mut clips, &ctx, Some("beach"), Duration::from_millis(2600));
        assert!((30..=75).contains(&shown), "{shown} pictures");
        assert_eq!(asked(), 1);
        let picture = clips.playing.as_ref().unwrap().picture.as_ref().unwrap();
        assert_eq!(picture.0.size(), [320, 320], "the left eye");

        // Pointed away from: gone, and its thread told to stop.
        let thread = clips.playing.as_ref().unwrap().thread.as_ref().unwrap();
        let cancelled = thread.cancelled.clone();
        point(&mut clips, &ctx, None, Duration::from_millis(20));
        assert!(clips.playing.is_none());
        assert!(cancelled.load(Ordering::Relaxed));

        // A scene without a clip is asked about once.
        for _ in 0..2 {
            point(&mut clips, &ctx, Some("wood"), DWELL * 2);
            point(&mut clips, &ctx, None, Duration::from_millis(20));
        }
        assert_eq!(asked(), 2);
        clips.forget();
        point(&mut clips, &ctx, Some("wood"), DWELL * 2);
        assert_eq!(asked(), 3);
        // The panel is hidden.
        clips.poll(&ctx, false);
        assert!(clips.playing.is_none());
    }

    #[test]
    fn a_clips_shape_tells_one_eye_from_both() {
        let format = |projection, stereo| Some(VideoFormat::new(projection, stereo));
        let half = format(Projection::EQUIRECT_180, StereoLayout::SideBySide);
        assert_eq!(eye(half, (640, 320)), Crop::LeftHalf);
        assert_eq!(eye(half, (400, 400)), Crop::Full);
        let lens = format(Projection::fisheye(200.0), StereoLayout::SideBySide);
        assert_eq!(eye(lens, (640, 320)), Crop::LeftHalf);
        let whole = format(Projection::EQUIRECT_360, StereoLayout::TopBottom);
        assert_eq!(eye(whole, (512, 512)), Crop::TopHalf);
        assert_eq!(eye(whole, (640, 320)), Crop::Full);
        let screen = format(Projection::Flat, StereoLayout::SideBySide);
        assert_eq!(eye(screen, (640, 360)), Crop::Full);
        assert_eq!(eye(screen, (640, 180)), Crop::LeftHalf);
        let halved = format(Projection::Flat, StereoLayout::HalfSideBySide);
        assert_eq!(eye(halved, (640, 360)), Crop::Full);
        assert_eq!(eye(None, (640, 320)), Crop::Full);
        assert_eq!(eye(half, (0, 0)), Crop::Full);
    }
}
