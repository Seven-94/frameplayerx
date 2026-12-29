//! The library's metadata worker, implemented with FFmpeg through fp-media.

use crate::services::Opener;
use fp_core::format::{DetectedFormat, Evidence};
use fp_core::halves::{self, Halves};
use fp_core::source::{ByteSource, NetCounters, Pieces};
use fp_core::{Projection, StereoLayout, VideoFormat};
use fp_library::{MediaProber, MediaRecord, ProbeInfo, RgbaImage, ThumbnailCrop};
use fp_media::DiscPick;
use fp_media::thumb::{Crop, Grabber, PicturesOf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub struct FfmpegProber {
    pub opener: Arc<Opener>,
    /// Set while a video plays and when quitting: probes stop at the next
    /// read and the video stays pending. Thumbnails are decoded in
    /// software, and a 10-bit 4K file over SMB would otherwise take the
    /// CPU and the network from playback for minutes (and quitting waited
    /// for it).
    pub busy: Arc<AtomicBool>,
    /// The video probed last, still open for its thumbnail: the worker
    /// asks for it right after the probe.
    open: Mutex<Option<OpenVideo>>,
}

struct OpenVideo {
    location: String,
    grabber: Grabber,
    file: Arc<Noting>,
}

/// A video's file that notes whether reading it ever failed, which tells a
/// video that can't be decoded from one that couldn't be fetched.
struct Noting {
    file: Arc<dyn ByteSource>,
    failed: AtomicBool,
}

impl ByteSource for Noting {
    fn size(&self) -> Option<u64> {
        self.file.size()
    }
    fn modified(&self) -> Option<i64> {
        self.file.modified()
    }
    fn efficient_random_access(&self) -> bool {
        self.file.efficient_random_access()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file
            .read_at(offset, buf)
            .inspect_err(|_| self.failed.store(true, Ordering::Relaxed))
    }
    fn describe(&self) -> String {
        self.file.describe()
    }
    fn streamed(&self) -> bool {
        self.file.streamed()
    }
    fn remote(&self) -> bool {
        self.file.remote()
    }
    fn net(&self) -> Option<Arc<NetCounters>> {
        self.file.net()
    }
    fn pieces(&self) -> Option<&dyn Pieces> {
        self.file.pieces()
    }
}

/// Why something asked of a video failed; `unread`: its file couldn't be
/// read.
struct Failure {
    error: String,
    unread: bool,
}

impl FfmpegProber {
    pub fn new(opener: Arc<Opener>, busy: Arc<AtomicBool>) -> FfmpegProber {
        FfmpegProber {
            opener,
            busy,
            open: Mutex::new(None),
        }
    }

    fn check(&self) -> fp_library::Result<()> {
        if self.busy.load(Ordering::Acquire) {
            Err(fp_library::Error::Cancelled)
        } else {
            Ok(())
        }
    }

    fn open(&self, video: &MediaRecord) -> Result<OpenVideo, Failure> {
        background();
        let location = &video.location;
        let file = self
            .opener
            .open_in(Some(&video.source_id), location)
            .map_err(|e| Failure {
                error: crate::errors::open(&e),
                unread: true,
            })?;
        let file = Arc::new(Noting {
            file,
            failed: AtomicBool::new(false),
        });
        let of = PicturesOf {
            disc: DiscPick {
                title: video.disc_title.clone(),
                main: video.main_title.clone(),
            },
            video: None,
        };
        match Grabber::open_for(file.clone(), location, &of, self.busy.clone()) {
            Ok(grabber) => Ok(OpenVideo {
                location: video.pictured().into_owned(),
                grabber,
                file,
            }),
            Err(e) => Err(Failure {
                error: crate::errors::media(&e),
                unread: file.failed.load(Ordering::Relaxed),
            }),
        }
    }

    /// Keeps `video` open for what is asked of it next.
    fn keep(&self, video: Option<OpenVideo>) {
        *self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = video;
    }

    /// `video` open for thumbnails: as its probe left it, or anew.
    fn take(&self, video: &MediaRecord) -> Result<OpenVideo, Failure> {
        let open = self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        match open {
            Some(open) if open.location == video.pictured() => Ok(open),
            _ => self.open(video),
        }
    }

    /// Asks `ask` of `video`, and hands it back still open.
    /// Whether one whose file couldn't be read is at fault itself, its source
    /// tells: while that doesn't answer the video is left for later, and else
    /// it is asked once more.
    fn ask<T>(
        &self,
        video: &MediaRecord,
        ask: impl Fn(&mut Grabber) -> fp_media::Result<T>,
    ) -> fp_library::Result<(T, OpenVideo)> {
        let location = &video.location;
        let mut again = true;
        loop {
            self.check()?;
            let failure = match self.take(video) {
                Ok(mut open) => match ask(&mut open.grabber) {
                    Ok(answer) => return Ok((answer, open)),
                    Err(e) => Failure {
                        error: crate::errors::media(&e),
                        unread: open.file.failed.load(Ordering::Relaxed),
                    },
                },
                Err(failure) => failure,
            };
            self.check()?;
            if !failure.unread || !fp_sources::is_source_location(location) {
                return Err(fp_library::Error::Probe(failure.error));
            }
            if !self.source_answers(location) {
                return Err(fp_library::Error::Unreachable(failure.error));
            }
            if !std::mem::take(&mut again) {
                return Err(fp_library::Error::Probe(failure.error));
            }
        }
    }

    /// Whether the source of `location`, which couldn't be read, answers for
    /// it now: not while its server is off or doesn't take the sign-in.
    fn source_answers(&self, location: &str) -> bool {
        use fp_sources::Error as E;
        let Some(source) =
            fp_sources::location_owner(location).and_then(|id| self.opener.source(&id))
        else {
            return false;
        };
        let read = source
            .open(location)
            .and_then(|file| Ok(file.read_at(0, &mut [0])?));
        match read {
            Ok(_) | Err(E::NotFound(_) | E::InvalidLocation { .. } | E::Unsupported(_)) => true,
            Err(E::HttpStatus { status, .. })
                if matches!(status, 400..500) && !matches!(status, 401 | 403 | 407 | 408 | 429) =>
            {
                true
            }
            // It can be this one file: its folder tells.
            Err(_) => source
                .parent(location)
                .is_some_and(|folder| source.list(Some(&folder)).is_ok()),
        }
    }
}

/// Lowers the calling thread's priority, once: thumbnails are background
/// work, and the interface and the audio come first.
pub(crate) fn background() {
    thread_local! {
        static LOWERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if LOWERED.replace(true) {
        return;
    }
    #[cfg(target_os = "linux")]
    // SAFETY: a plain call; Linux keeps a nice value per thread, and 0 is
    // the calling one.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
    #[cfg(windows)]
    // SAFETY: a plain call on the calling thread.
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// The part of a frame a thumbnail of a video in `crop`'s format shows.
pub(crate) fn crop(crop: ThumbnailCrop) -> Crop {
    match crop {
        ThumbnailCrop::LeftEye => Crop::LeftHalf,
        ThumbnailCrop::LeftEyeStretched => Crop::LeftHalfStretched,
        ThumbnailCrop::TopEye => Crop::TopHalf,
        ThumbnailCrop::TopEyeStretched => Crop::TopHalfStretched,
        ThumbnailCrop::Full => Crop::Full,
    }
}

/// The format the picture of a video `length` seconds long shows, by a few
/// of its keyframes. None when they don't tell, or when its metadata does.
/// Of one whose metadata only says its eyes are side by side, whether they
/// are YouTube's VR180 ones.
pub(crate) fn format_by_picture(
    grabber: &mut Grabber,
    length: f64,
) -> fp_media::Result<Option<DetectedFormat>> {
    let info = grabber.info();
    let hints = info.hints;
    let Some((width, height)) = info
        .video_stream()
        // The eyes of these two aren't halves of the frame decoded here.
        .filter(|v| !v.mvc && !v.mv_hevc)
        .map(fp_media::StreamInfo::display_size)
        .filter(|_| hints.projection.is_none() && length > 0.0)
    else {
        return Ok(None);
    };
    let mut halves = Halves::default();
    for at in halves::POSITIONS {
        let p = grabber.grab(at * length, halves::PICTURE, halves::PICTURE, Crop::Full)?;
        halves.look(&p.pixels, p.width as usize, p.height as usize);
        if hints.stereo.is_none() {
            if let Some(format) = halves.format(width, height) {
                return Ok(Some(DetectedFormat {
                    format,
                    evidence: Evidence::Picture,
                }));
            }
        } else if let Some(vr180) = halves.youtube_vr180() {
            return Ok(vr180.then(|| DetectedFormat {
                format: VideoFormat {
                    eyes_swapped: hints.eyes_swapped,
                    ..VideoFormat::new(Projection::EQUIRECT_180, StereoLayout::SideBySide)
                },
                // The file's own word on the eyes, completed.
                evidence: Evidence::Metadata,
            }));
        }
    }
    Ok(None)
}

impl MediaProber for FfmpegProber {
    fn probe(&self, video: &MediaRecord) -> fp_library::Result<ProbeInfo> {
        self.keep(None);
        let (probed, open) = self.ask(video, |g| {
            let info = g.info();
            let v = info.video_stream();
            let (width, height) = v.map(fp_media::StreamInfo::display_size).unwrap_or((0, 0));
            Ok(ProbeInfo {
                duration: (info.duration > 0.0).then_some(info.duration),
                width,
                height,
                video_codec: v.map(|v| v.codec.clone()),
                hints: info.hints,
            })
        })?;
        self.keep(Some(open));
        Ok(probed)
    }

    fn format_by_picture(&self, video: &MediaRecord) -> fp_library::Result<Option<DetectedFormat>> {
        let (format, open) = self.ask(video, |g| {
            let length = g.info().duration;
            format_by_picture(g, length)
        })?;
        self.keep(Some(open));
        Ok(format)
    }

    fn thumbnail(
        &self,
        video: &MediaRecord,
        at_seconds: f64,
        max_width: u32,
        max_height: u32,
        crop: ThumbnailCrop,
    ) -> fp_library::Result<RgbaImage> {
        let (img, _) = self.ask(video, |g| {
            g.grab(at_seconds, max_width, max_height, self::crop(crop))
        })?;
        Ok(RgbaImage {
            width: img.width,
            height: img.height,
            pixels: img.pixels,
        })
    }

    fn known_by(&self, video: &MediaRecord) -> fp_library::Result<Option<Vec<String>>> {
        use fp_sources::Error as E;
        self.check()?;
        background();
        match crate::services::follow::known_by(
            &self.opener,
            &video.source_id,
            &video.location,
            &self.busy,
        ) {
            Ok(known_by) => Ok(Some(known_by)),
            Err(_) if self.busy.load(Ordering::Acquire) => Err(fp_library::Error::Cancelled),
            // Back once what it is on, such as a network folder, is mounted
            // again.
            Err(E::NotFound(_)) if crate::services::follow::on_headset(&video.location) => Ok(None),
            // Asking again would give the same answer.
            Err(E::NotFound(_) | E::Unsupported(_) | E::InvalidLocation { .. }) => {
                Ok(Some(Vec::new()))
            }
            Err(e) => {
                log::debug!("what {} is known by: {e}", video.location);
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::Entry;
    use fp_library::Error;
    use fp_sources::{Source, SourceKind};
    use std::sync::atomic::AtomicUsize;

    /// How a share answers.
    #[derive(Clone, Copy, PartialEq)]
    enum Server {
        Up,
        Down,
        /// It lists its folders and refuses this file.
        FileClosed,
        /// The file's first read fails, and it opens again.
        Hiccup,
    }

    struct Share {
        id: String,
        file: &'static str,
        server: Server,
        opened: AtomicUsize,
    }

    struct Clip {
        bytes: Vec<u8>,
        broken: bool,
    }

    impl ByteSource for Clip {
        fn size(&self) -> Option<u64> {
            Some(self.bytes.len() as u64)
        }
        fn efficient_random_access(&self) -> bool {
            true
        }
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.broken {
                return Err(std::io::ErrorKind::ConnectionReset.into());
            }
            let rest = self.bytes.get(offset as usize..).unwrap_or_default();
            let n = rest.len().min(buf.len());
            buf[..n].copy_from_slice(&rest[..n]);
            Ok(n)
        }
        fn describe(&self) -> String {
            "clip".into()
        }
    }

    impl Source for Share {
        fn id(&self) -> &str {
            &self.id
        }
        fn name(&self) -> &str {
            "NAS"
        }
        fn kind(&self) -> SourceKind {
            SourceKind::Smb
        }
        fn describe(&self) -> String {
            "NAS".into()
        }
        fn parent(&self, _: &str) -> Option<String> {
            Some(fp_sources::location::encode("nas", "smb", ""))
        }
        fn list(&self, location: Option<&str>) -> fp_sources::Result<Vec<Entry>> {
            assert!(
                location.is_some(),
                "a refused password isn't tried again unasked"
            );
            if self.server == Server::Down {
                return Err(fp_sources::Error::Smb("no route to host".into()));
            }
            Ok(Vec::new())
        }
        fn open(&self, _: &str) -> fp_sources::Result<Arc<dyn ByteSource>> {
            let n = self.opened.fetch_add(1, Ordering::Relaxed);
            if matches!(self.server, Server::Down | Server::FileClosed) {
                return Err(fp_sources::Error::Smb("cannot open".into()));
            }
            let dir =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fp-media/tests/data");
            Ok(Arc::new(Clip {
                bytes: match self.file {
                    "" => vec![7; 4096],
                    file => std::fs::read(dir.join(file)).unwrap(),
                },
                broken: self.server == Server::Hiccup && n == 0,
            }))
        }
    }

    fn share(id: &str, file: &'static str, server: Server) -> Arc<Share> {
        Arc::new(Share {
            id: id.into(),
            file,
            server,
            opened: AtomicUsize::new(0),
        })
    }

    /// The library's row of a video of `source`.
    fn row(location: &str, source: &str) -> MediaRecord {
        let library = fp_library::Library::open_in_memory().unwrap();
        let video = fp_library::MediaUpsert::new(location, source);
        let id = library.upsert(&video).unwrap().id;
        library.get(id).unwrap().unwrap()
    }

    /// The probe of `file` on a share, and how often it was opened.
    fn probe(file: &'static str, server: Server) -> (fp_library::Result<ProbeInfo>, usize) {
        let share = share("nas", file, server);
        let opener = Arc::new(Opener::new());
        opener.insert_source(share.clone());
        let prober = FfmpegProber::new(opener, Arc::default());
        let film = fp_sources::location::encode("nas", "smb", "film.mp4");
        let result = prober.probe(&row(&film, "nas"));
        (result, share.opened.load(Ordering::Relaxed))
    }

    #[test]
    fn a_video_is_blamed_only_while_its_server_answers() {
        const CLIP: &str = "h264_aac_180_LR.mp4";
        let (info, opened) = probe(CLIP, Server::Up);
        assert!(info.unwrap().width > 0 && opened == 1);
        assert!(matches!(
            probe(CLIP, Server::Down),
            (Err(Error::Unreachable(_)), _)
        ));
        assert!(matches!(
            probe(CLIP, Server::FileClosed),
            (Err(Error::Probe(_)), _)
        ));
        // A file that isn't a video is read once.
        assert!(matches!(probe("", Server::Up), (Err(Error::Probe(_)), 1)));
        // A connection that broke is made again.
        assert!(probe(CLIP, Server::Hiccup).0.unwrap().width > 0);
    }
    /// A scene's address is its page: any web folder opens that too, and
    /// only the scene's own feed has the video behind it.
    #[test]
    fn a_scene_is_opened_through_its_own_source() {
        const PAGE: &str = "https://feed.example/heresphere/1714";
        let opener = Arc::new(Opener::new());
        let others: Vec<_> = (0..9)
            .map(|i| share(&format!("web{i}"), "", Server::Up))
            .collect();
        for other in &others {
            opener.insert_source(other.clone());
        }
        opener.insert_source(share("feed", "h264_aac_180_LR.mp4", Server::Up));
        let prober = FfmpegProber::new(opener, Arc::default());
        let scene = row(PAGE, "feed");
        assert!(prober.probe(&scene).unwrap().width > 0);
        let picture = prober.thumbnail(&scene, 0.5, 64, 64, ThumbnailCrop::LeftEye);
        assert!(picture.unwrap().width > 0);
        let asked = |s: &Arc<Share>| s.opened.load(Ordering::Relaxed) > 0;
        assert!(!others.iter().any(asked), "other sources aren't asked");
    }
}
