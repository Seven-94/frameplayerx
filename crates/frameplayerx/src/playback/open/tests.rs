use super::detect::declared_format;
use super::server::{saved_source_tracks, use_saved_source_tracks};
use super::video::resume_point;
use super::*;
use crate::playback::Notice;
use crate::playback::request::Quality;
use fp_core::format::{self, ContainerHints, VideoFormat};
use fp_core::source::SubtitleFile;
use fp_core::sync::lock;
use fp_sources::urlutil::last_segment;
use fp_sources::{Source, TrackChoice, TranscodeTarget, WatchEvent, WatchKind, WatchSession};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[test]
fn an_entry_cannot_change_another_sources_saved_metadata() {
    let library = Library::open_in_memory().unwrap();
    let private = fp_sources::location::encode("private", "http", "clip.mp4");
    let id = library
        .upsert_entry(
            "private",
            &Entry::new("Private title", &private, EntryKind::Video),
        )
        .unwrap()
        .id;
    let opener = Opener::new();
    opener.insert_source(Arc::new(fp_sources::LocalSource::new(
        &fp_sources::LocalConfig {
            id: "public".into(),
            name: "Public".into(),
            root: "/".into(),
        },
    )));
    let request = OpenRequest {
        location: "/public/clip.mp4".into(),
        source_id: Some("public".into()),
        entry: Some(Entry::new("Changed title", private, EntryKind::Video)),
        ..Default::default()
    };
    assert!(
        open(
            request,
            &opener,
            &library,
            &Settings::default(),
            &Reports::start()
        )
        .is_err()
    );
    assert_eq!(library.get(id).unwrap().unwrap().title, "Private title");
    assert!(library.history(10).unwrap().is_empty());
}

#[test]
fn videos_resume_from_their_server_else_the_headset_with_history_kept() {
    let on = Settings::default();
    let off = Settings {
        watch_history: false,
        ..Default::default()
    };
    let no_resume = Settings {
        resume: false,
        ..Default::default()
    };
    assert_eq!(resume_point(Some(30.0), Some(60.0), &on), Some(30.0));
    assert_eq!(resume_point(None, Some(60.0), &on), Some(60.0));
    assert_eq!(resume_point(Some(30.0), Some(60.0), &off), Some(30.0));
    assert_eq!(resume_point(None, Some(60.0), &off), None);
    assert_eq!(resume_point(Some(30.0), Some(60.0), &no_resume), None);
    assert_eq!(resume_point(Some(0.5), None, &on), None);
}

#[test]
fn with_the_watch_history_off_a_play_keeps_nothing() {
    let library = Library::open_in_memory().unwrap();
    let stable = fp_sources::location::encode("rooted", "http", "clip.mp4");
    let id = library
        .upsert(&fp_library::MediaUpsert::new(&stable, "rooted"))
        .unwrap()
        .id;
    let opener = Opener::new();
    opener.insert_source(Arc::new(RootedClip {
        root: "http://old.example/videos/",
        opened: Default::default(),
    }));
    let settings = Settings {
        hardware_decoding: false,
        haptics_enabled: false,
        watch_history: false,
        ..Default::default()
    };
    let request = OpenRequest {
        location: stable.clone(),
        source_id: Some("rooted".into()),
        entry: Some(Entry::new("Clip", &stable, EntryKind::Video)),
        paused: true,
        ..Default::default()
    };
    let reports = Reports::start();
    let playback = open(request, &opener, &library, &settings, &reports)
        .unwrap()
        .playback;
    assert_eq!(playback.record_id, Some(id));
    playback.close(&library);
    assert!(library.history(10).unwrap().is_empty());
    assert!(!library.has_history().unwrap());
}

#[test]
fn a_cast_video_keeps_nothing_and_uses_nothing_kept() {
    let library = Library::open_in_memory().unwrap();
    let clip = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../fp-media/tests/data/h264_long_gop.mp4"
    );
    let settings = Settings {
        hardware_decoding: false,
        haptics_enabled: false,
        ..Default::default()
    };
    let (opener, reports) = (Opener::new(), Reports::start());
    // The same address, watched before from the library.
    let id = library
        .upsert(&fp_library::MediaUpsert::new(clip, "local"))
        .unwrap()
        .id;
    let session = library.start_playback(id).unwrap();
    library.update_playback(session, 7.0, false).unwrap();
    let before = library.get(id).unwrap().unwrap();
    assert_eq!(before.resume_position, 7.0);

    let request = OpenRequest {
        location: clip.into(),
        entry: Some(Entry::new("Coral Reef", clip, EntryKind::Video)),
        paused: true,
        cast: true,
        ..Default::default()
    };
    let mut playback = open(request, &opener, &library, &settings, &reports)
        .unwrap()
        .playback;
    assert_eq!(playback.record_id, None);
    assert_eq!(playback.title, "Coral Reef");
    assert!(playback.player.position() < 1.0, "from the start");
    playback.player.seek(3.0, false);
    playback.save_progress(&library, true);
    playback.close(&library);
    assert_eq!(library.history(10).unwrap().len(), 1);
    assert_eq!(library.get(id).unwrap().unwrap(), before);
}

#[test]
fn with_the_history_paused_a_play_keeps_nothing_and_the_history_still_resumes() {
    let library = Library::open_in_memory().unwrap();
    let stable = fp_sources::location::encode("rooted", "http", "clip.mp4");
    let id = library
        .upsert(&fp_library::MediaUpsert::new(&stable, "rooted"))
        .unwrap()
        .id;
    let opener = Opener::new();
    opener.insert_source(Arc::new(RootedClip {
        root: "http://old.example/videos/",
        opened: Default::default(),
    }));
    let settings = Settings {
        hardware_decoding: false,
        haptics_enabled: false,
        history_paused: true,
        ..Default::default()
    };
    let request = OpenRequest {
        location: stable.clone(),
        source_id: Some("rooted".into()),
        entry: Some(Entry::new("Clip", &stable, EntryKind::Video)),
        paused: true,
        ..Default::default()
    };
    let mut playback = open(request, &opener, &library, &settings, &Reports::start())
        .unwrap()
        .playback;
    playback.begin(&library);
    assert_eq!(playback.record_id, Some(id));
    assert!(!playback.kept_in_history());
    playback.close(&library);
    assert!(library.history(10).unwrap().is_empty());
    // Where a video already in the history was left still counts.
    assert_eq!(resume_point(None, Some(60.0), &settings), Some(60.0));
}

/// The rooted clip, which its source says is live as it opens.
struct LiveClip(RootedClip);

impl Source for LiveClip {
    fn id(&self) -> &str {
        self.0.id()
    }
    fn name(&self) -> &str {
        self.0.name()
    }
    fn kind(&self) -> fp_sources::SourceKind {
        self.0.kind()
    }
    fn describe(&self) -> String {
        self.0.describe()
    }
    fn canonical_location(&self, location: &str) -> Option<String> {
        self.0.canonical_location(location)
    }
    fn list(&self, at: Option<&str>) -> fp_sources::Result<Vec<Entry>> {
        self.0.list(at)
    }
    fn open(&self, location: &str) -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
        self.0.open(location)
    }
    fn details(&self, entry: &Entry) -> fp_sources::Result<Entry> {
        Ok(Entry {
            live: true,
            ..self.0.details(entry)?
        })
    }
}

#[test]
fn a_live_video_starts_where_it_is_and_stays_in_continue_watching() {
    let library = Library::open_in_memory().unwrap();
    let stable = fp_sources::location::encode("rooted", "http", "clip.mp4");
    let id = library
        .upsert(&fp_library::MediaUpsert::new(&stable, "rooted"))
        .unwrap()
        .id;
    // Left partway before it was said to be live.
    let session = library.start_playback(id).unwrap();
    library.update_playback(session, 1.0, false).unwrap();
    let opener = Opener::new();
    opener.insert_source(Arc::new(LiveClip(RootedClip {
        root: "http://old.example/videos/",
        opened: Default::default(),
    })));
    let settings = Settings {
        hardware_decoding: false,
        haptics_enabled: false,
        ..Default::default()
    };
    let request = OpenRequest {
        location: stable.clone(),
        source_id: Some("rooted".into()),
        entry: Some(Entry::new("Clip", &stable, EntryKind::Video)),
        paused: true,
        start_at: Some(1.2),
        ..Default::default()
    };
    let mut playback = open(request, &opener, &library, &settings, &Reports::start())
        .unwrap()
        .playback;
    assert_eq!(playback.player.position(), 0.0);
    playback.begin(&library);
    playback.close(&library);
    let r = library.get(id).unwrap().unwrap();
    assert!(r.live);
    assert_eq!(r.resume_position, 0.0);
    assert_eq!(library.continue_watching(10).unwrap()[0].id, id);
    assert_eq!(library.history(10).unwrap().len(), 2);
}

/// A server with one clip, which notes what it hears of it being watched.
struct Listening(Mutex<Vec<WatchKind>>);

impl Source for Listening {
    fn id(&self) -> &str {
        "listening"
    }
    fn name(&self) -> &str {
        "Listening"
    }
    fn kind(&self) -> fp_sources::SourceKind {
        fp_sources::SourceKind::MediaBrowser
    }
    fn describe(&self) -> String {
        String::new()
    }
    fn list(&self, _: Option<&str>) -> fp_sources::Result<Vec<Entry>> {
        Ok(Vec::new())
    }
    fn open(&self, _: &str) -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
        let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fp-media/tests/data/h264_aac_180_LR.mp4");
        Ok(Arc::new(fp_core::source::FileSource::open(&clip)?))
    }
    fn watch_session(&self, video: &Entry) -> Option<WatchSession> {
        Some(WatchSession {
            item: video.location.clone(),
            title: video.name.clone(),
            endpoint: None,
            id: "one".into(),
            duration_ms: None,
            media_id: None,
            audio_stream: None,
            subtitle_stream: None,
        })
    }
    fn report_watch(&self, _: &WatchSession, event: WatchEvent) -> fp_sources::Result<()> {
        lock(&self.0).push(event.kind);
        Ok(())
    }
}

#[test]
fn a_video_that_opened_too_late_was_not_watched() {
    let library = Library::open_in_memory().unwrap();
    let server = Arc::new(Listening(Mutex::default()));
    let opener = Opener::new();
    opener.insert_source(server.clone());
    let settings = Settings {
        hardware_decoding: false,
        haptics_enabled: false,
        ..Default::default()
    };
    let reports = Reports::start();
    let clip = fp_sources::location::encode("listening", "item", "clip");
    let opened = || {
        let request = OpenRequest {
            location: clip.clone(),
            source_id: Some("listening".into()),
            entry: Some(Entry::new("Clip", &clip, EntryKind::Video)),
            paused: true,
            ..Default::default()
        };
        open(request, &opener, &library, &settings, &reports)
            .unwrap()
            .playback
    };
    // Another was picked while it opened.
    opened().close(&library);
    reports.flush(Duration::from_secs(5));
    assert!(library.history(9).unwrap().is_empty());
    assert!(lock(&server.0).is_empty());

    let mut playback = opened();
    playback.begin(&library);
    assert!(playback.kept_in_history());
    playback.close(&library);
    reports.flush(Duration::from_secs(5));
    assert_eq!(library.history(9).unwrap().len(), 1);
    assert_eq!(*lock(&server.0), [WatchKind::Start, WatchKind::Stop]);
}

struct RootedClip {
    root: &'static str,
    opened: Arc<Mutex<Vec<(String, String)>>>,
}

impl Source for RootedClip {
    fn id(&self) -> &str {
        "rooted"
    }
    fn name(&self) -> &str {
        "Rooted clip"
    }
    fn kind(&self) -> fp_sources::SourceKind {
        fp_sources::SourceKind::Http
    }
    fn describe(&self) -> String {
        self.root.into()
    }
    fn canonical_location(&self, location: &str) -> Option<String> {
        let key = if fp_sources::is_source_location(location) {
            let reference = fp_sources::location::decode(location)?;
            if reference.source_id != self.id() || reference.kind != "http" {
                return None;
            }
            reference.key
        } else {
            location.strip_prefix(self.root)?.into()
        };
        Some(fp_sources::location::encode(self.id(), "http", &key))
    }
    fn list(&self, _: Option<&str>) -> fp_sources::Result<Vec<Entry>> {
        Ok(Vec::new())
    }
    fn open(&self, location: &str) -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
        let reference = fp_sources::location::decode(location)
            .filter(|r| r.source_id == self.id() && r.kind == "http" && r.key == "clip.mp4")
            .ok_or_else(|| fp_sources::Error::Unsupported("not this source's clip".into()))?;
        lock(&self.opened).push((self.root.into(), reference.key));
        let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fp-media/tests/data/h264_aac_180_LR.mp4");
        Ok(Arc::new(fp_core::source::FileSource::open(&clip)?))
    }
}

fn reopen_rooted_clip(legacy_collision: bool) {
    let library = Library::open_in_memory().unwrap();
    let stable = fp_sources::location::encode("rooted", "http", "clip.mp4");
    let original = "http://old.example/videos/clip.mp4";
    let canonical_id = library
        .upsert(&fp_library::MediaUpsert::new(&stable, "rooted"))
        .unwrap()
        .id;
    let canonical_view = ViewSettings {
        zoom: 1.25,
        brightness: 0.1,
        ..Default::default()
    };
    library
        .set_view_settings(canonical_id, Some(&canonical_view))
        .unwrap();
    let (expected_id, expected_view) = if legacy_collision {
        let id = library
            .upsert(&fp_library::MediaUpsert::new(original, "rooted"))
            .unwrap()
            .id;
        let view = ViewSettings {
            zoom: 1.75,
            brightness: -0.2,
            ..Default::default()
        };
        library.set_view_settings(id, Some(&view)).unwrap();
        library.set_favorite(id, true).unwrap();
        (id, view)
    } else {
        (canonical_id, canonical_view)
    };
    let playlist = library.create_playlist("Keep this version").unwrap();
    library.add_to_playlist(playlist, &[expected_id]).unwrap();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let opener = Opener::new();
    opener.insert_source(Arc::new(RootedClip {
        root: "http://old.example/videos/",
        opened: opened.clone(),
    }));
    let settings = Settings {
        hardware_decoding: false,
        resume: false,
        haptics_enabled: false,
        ..Default::default()
    };
    let reports = Reports::start();
    let request = OpenRequest {
        location: original.into(),
        source_id: Some("rooted".into()),
        entry: Some(Entry::new("Clip", original, EntryKind::Video)),
        paused: true,
        ..Default::default()
    };
    let mut first = open(request, &opener, &library, &settings, &reports)
        .unwrap()
        .playback;
    first.begin(&library);
    assert_eq!(first.record_id, Some(expected_id));
    assert_eq!(first.settings, expected_view);
    assert_eq!(first.request.entry.as_ref().unwrap().location, stable);
    assert!(first.player.is_paused());
    assert!(!first.request.paused, "for this open only");
    let mut reopen = first.request.clone();
    reopen.paused = true;
    reopen.quality = Quality::Original;
    reopen.start_at = Some(0.0);
    first.close(&library);

    // Quality changes clone Playback.request. The source now has a
    // different endpoint and must receive the canonical entry, while
    // a legacy row retained after a collision must keep its own ID.
    opener.insert_source(Arc::new(RootedClip {
        root: "https://new.example/moved/",
        opened: opened.clone(),
    }));
    let mut second = open(reopen, &opener, &library, &settings, &reports)
        .unwrap()
        .playback;
    second.begin(&library);
    assert_eq!(second.record_id, Some(expected_id));
    assert_eq!(second.settings, expected_view);
    assert_eq!(second.request.entry.as_ref().unwrap().location, stable);
    assert_eq!(
        second.request.location,
        if legacy_collision { original } else { &stable }
    );
    assert_eq!(
        *lock(&opened),
        [
            ("http://old.example/videos/".into(), "clip.mp4".into()),
            ("https://new.example/moved/".into(), "clip.mp4".into()),
        ]
    );
    let history = library.history(10).unwrap();
    assert_eq!(history.len(), 2);
    assert!(history.iter().all(|entry| entry.media_id == expected_id));
    assert_eq!(
        library.playlist_items(playlist).unwrap()[0].record.id,
        expected_id
    );
    assert_eq!(
        library.get(canonical_id).unwrap().unwrap().view_settings,
        Some(canonical_view)
    );
    if legacy_collision {
        assert!(library.get(expected_id).unwrap().unwrap().favorite);
        assert!(library.get_by_location(original).unwrap().is_some());
    } else {
        assert!(library.get_by_location(original).unwrap().is_none());
    }
    second.close(&library);
    assert!(wait_closed(Duration::from_secs(5)));
}

#[test]
fn canonical_entries_survive_endpoint_changes_and_quality_reopens() {
    reopen_rooted_clip(false);
}

#[test]
fn colliding_legacy_history_keeps_its_user_data_on_quality_reopen() {
    reopen_rooted_clip(true);
}

/// A server that can transcode to 1080p or 720p using a real test clip.
/// By default its original file cannot play.
#[derive(Default)]
struct Unplayable {
    files: Mutex<u32>,
    asked: Mutex<Vec<(String, f64)>>,
    plex: bool,
    original_available: bool,
    refuses_subtitles: bool,
    transcode_subtitles: Mutex<Vec<Option<String>>>,
    transcode_audio: Mutex<Vec<Option<String>>>,
}

fn open_test_clip() -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
    let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fp-media/tests/data/h264_aac_180_LR.mp4");
    Ok(Arc::new(fp_core::source::FileSource::open(&clip)?))
}

impl Source for Unplayable {
    fn id(&self) -> &str {
        "server"
    }
    fn name(&self) -> &str {
        "Server"
    }
    fn kind(&self) -> fp_sources::SourceKind {
        if self.plex {
            fp_sources::SourceKind::Plex
        } else {
            fp_sources::SourceKind::MediaBrowser
        }
    }
    fn track_choice(&self) -> TrackChoice {
        if self.plex {
            TrackChoice::ServerIds
        } else {
            TrackChoice::FileStreams
        }
    }
    fn describe(&self) -> String {
        String::new()
    }
    fn list(&self, _: Option<&str>) -> fp_sources::Result<Vec<Entry>> {
        Ok(Vec::new())
    }
    fn open(&self, _: &str) -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
        *lock(&self.files) += 1;
        if self.original_available {
            return open_test_clip();
        }
        if self.plex {
            return Err(fp_sources::Error::NeedsTranscode(
                "Plex requires conversion".into(),
            ));
        }
        Ok(Arc::new(fp_core::source::MemorySource(vec![7; 64 << 10])))
    }
    fn watch_session(&self, _: &Entry) -> Option<WatchSession> {
        Some(WatchSession {
            item: "1".into(),
            title: "Film".into(),
            endpoint: None,
            id: "session".into(),
            duration_ms: Some(300000),
            media_id: self.plex.then(|| "10".into()),
            audio_stream: None,
            subtitle_stream: None,
        })
    }
    fn playback_tracks(&self, _: &Entry) -> fp_sources::Result<Vec<fp_sources::PlaybackTrack>> {
        let track = |id: &str, index, subtitle, language: &str| fp_sources::PlaybackTrack {
            id: id.into(),
            index: Some(index),
            location: None,
            subtitle,
            title: "Server track".into(),
            language: Some(language.into()),
            codec: String::new(),
            selected: index != 3,
            ..Default::default()
        };
        Ok(if self.plex {
            vec![track("301", 2, true, "eng")]
        } else {
            vec![
                track("2", 1, false, "eng"),
                track("4", 3, false, "ger"),
                track("5", 4, true, "eng"),
            ]
        })
    }
    fn transcode_targets(&self, _: &Entry) -> Vec<TranscodeTarget> {
        [1080, 720]
            .map(|h| TranscodeTarget {
                id: h.to_string(),
                label: format!("{h}p"),
                height: Some(h),
                bitrate: None,
                automatic: true,
                seekable: true,
            })
            .to_vec()
    }
    fn open_transcode(
        &self,
        _: &str,
        id: &str,
        start: f64,
    ) -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
        lock(&self.asked).push((id.to_string(), start));
        open_test_clip()
    }
    fn open_transcode_session(
        &self,
        location: &str,
        id: &str,
        start: f64,
        session: &WatchSession,
    ) -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
        lock(&self.transcode_subtitles).push(session.subtitle_stream.clone());
        lock(&self.transcode_audio).push(session.audio_stream.clone());
        if self.refuses_subtitles && session.subtitle_stream.is_some() {
            return Err(fp_sources::Error::Unsupported("subtitles".into()));
        }
        self.open_transcode(location, id, start)
    }
}

/// A Jellyfin-like server out of reach: everything but a watch session
/// fails, and that answers only when `answers`.
#[derive(Default)]
struct OutOfReach {
    asked: Mutex<Vec<&'static str>>,
    answers: bool,
    reports_taken: bool,
}

impl Source for OutOfReach {
    fn id(&self) -> &str {
        "far"
    }
    fn name(&self) -> &str {
        "Far"
    }
    fn kind(&self) -> fp_sources::SourceKind {
        fp_sources::SourceKind::MediaBrowser
    }
    fn track_choice(&self) -> TrackChoice {
        TrackChoice::FileStreams
    }
    fn describe(&self) -> String {
        String::new()
    }
    fn list(&self, _: Option<&str>) -> fp_sources::Result<Vec<Entry>> {
        Err(fp_sources::Error::Io(std::io::Error::other("unreachable")))
    }
    fn open(&self, _: &str) -> fp_sources::Result<Arc<dyn fp_core::ByteSource>> {
        lock(&self.asked).push("open");
        Err(fp_sources::Error::Io(std::io::Error::other("unreachable")))
    }
    fn details(&self, _: &Entry) -> fp_sources::Result<Entry> {
        lock(&self.asked).push("details");
        Err(fp_sources::Error::Io(std::io::Error::other("unreachable")))
    }
    fn sidecars(&self, _: &Entry) -> fp_sources::Result<fp_sources::Sidecars> {
        lock(&self.asked).push("sidecars");
        Err(fp_sources::Error::Io(std::io::Error::other("unreachable")))
    }
    fn transcode_targets(&self, _: &Entry) -> Vec<TranscodeTarget> {
        lock(&self.asked).push("targets");
        Vec::new()
    }
    fn watch_session(&self, _: &Entry) -> Option<WatchSession> {
        self.answers.then(|| WatchSession {
            item: "1".into(),
            title: "Film".into(),
            endpoint: None,
            id: "far-session".into(),
            duration_ms: None,
            media_id: None,
            audio_stream: None,
            subtitle_stream: None,
        })
    }
    fn report_watch(&self, _: &WatchSession, _: WatchEvent) -> fp_sources::Result<()> {
        if self.reports_taken {
            Ok(())
        } else {
            Err(fp_sources::Error::Io(std::io::Error::other("unreachable")))
        }
    }
}

/// Plays the downloaded film of `server` from the library, then
/// closes it; whether its download is noted as watched offline.
fn play_download(server: Arc<OutOfReach>) -> bool {
    let dir = std::env::temp_dir().join(format!(
        "fp-playback-download-{}-{}",
        std::process::id(),
        server.answers as u8 + 2 * server.reports_taken as u8
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fp-media/tests/data/h264_aac_180_LR.mp4");
    std::fs::copy(&clip, dir.join("Film.mp4")).unwrap();
    std::fs::write(
        dir.join("Film.en.srt"),
        "1\n00:00:00,000 --> 00:00:01,000\nHi\n",
    )
    .unwrap();
    let library = Library::open_in_memory().unwrap();
    let location = "mb:http://far#item=1";
    let id = library
        .upsert(&fp_library::MediaUpsert::new(location, "far"))
        .unwrap()
        .id;
    let folder = dir.to_string_lossy().into_owned();
    library.add_download(id, &folder, "Film.mp4", None).unwrap();
    let subtitle = SubtitleFile {
        name: "Film.en.srt".into(),
        location: "Film.en.srt".into(),
        language: Some("en".into()),
        language_name: None,
        flags: Default::default(),
    };
    library
        .set_download_side_files(id, &[subtitle], &[])
        .unwrap();
    library.finish_download(id, 1).unwrap();
    let opener = Opener::new();
    opener.insert_source(server.clone());
    let settings = Settings {
        hardware_decoding: false,
        haptics_enabled: false,
        ..Settings::default()
    };
    let reports = Reports::start();
    let req = OpenRequest {
        location: location.into(),
        source_id: Some("far".into()),
        title: Some("Film".into()),
        paused: true,
        ..Default::default()
    };
    let began = Instant::now();
    let mut pb = open(req, &opener, &library, &settings, &reports)
        .unwrap()
        .playback;
    pb.begin(&library);
    assert!(began.elapsed() < Duration::from_secs(10));
    assert!(pb.downloaded && !pb.streams);
    assert_eq!(pb.record_id, Some(id));
    assert_eq!(pb.subtitle_files.len(), 1, "its subtitles came with it");
    assert!(pb.subtitle_files[0].location.ends_with("/Film.en.srt"));
    assert!(
        lock(&server.asked).is_empty(),
        "its server was asked {:?}",
        lock(&server.asked)
    );
    // Its server hears of it once it answers.
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.answers && pb.watch.is_none() && Instant::now() < deadline {
        pb.sync_watch();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(pb.watch.is_some(), server.answers);
    reports.flush(Duration::from_secs(5));
    pb.close(&library);
    assert!(wait_closed(Duration::from_secs(5)));
    reports.flush(Duration::from_secs(5));
    let offline = library.played_offline(id).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    offline
}

#[test]
fn a_download_plays_without_asking_its_server_and_notes_when_it_heard_nothing() {
    assert!(play_download(Arc::new(OutOfReach::default())));
    assert!(play_download(Arc::new(OutOfReach {
        answers: true,
        ..Default::default()
    })));
    assert!(!play_download(Arc::new(OutOfReach {
        answers: true,
        reports_taken: true,
        ..Default::default()
    })));
}

fn open_from(
    server: Arc<Unplayable>,
    quality: Quality,
    transcode: Option<&str>,
) -> Result<Opened, OpenError> {
    let opener = Opener::new();
    opener.insert_source(server);
    let mut entry = Entry::new("Film", "mb:http://s#item=1", EntryKind::Video);
    entry.duration = Some(300.0);
    let req = OpenRequest {
        location: entry.location.clone(),
        source_id: Some("server".into()),
        entry: Some(entry),
        start_at: Some(30.0),
        quality,
        transcode: transcode.map(str::to_string),
        ..Default::default()
    };
    let settings = Settings {
        resume: false,
        ..Settings::default()
    };
    let lib = Library::open_in_memory().unwrap();
    open(req, &opener, &lib, &settings, &Reports::start())
}

#[test]
fn a_file_that_cannot_play_plays_the_servers_transcode() {
    let server = Arc::new(Unplayable::default());
    let pb = open_from(server.clone(), Quality::Automatic, None)
        .unwrap()
        .playback;
    assert_eq!(pb.transcoding.as_ref().map(|t| t.id.as_str()), Some("1080"));
    assert_eq!(pb.request.transcode.as_deref(), Some("1080"));
    assert!(
        pb.notice
            .as_ref()
            .is_some_and(|n| n.detail.contains("1080p"))
    );
    // From where it was asked, as long as the video, and it seeks.
    assert_eq!(*lock(&server.asked), [("1080".to_string(), 30.0)]);
    assert_eq!(pb.player.duration(), 300.0);
    assert!(pb.player.can_seek());
    assert_eq!(pb.targets.len(), 2);
}

#[test]
fn free_decoder_is_offered_to_do_unasked_once() {
    let mut pb = open_from(Arc::new(Unplayable::default()), Quality::Automatic, None)
        .unwrap()
        .playback;
    assert!(!pb.take_free_offer(), "another notice");
    pb.notice = Some(Notice::free_decoder("Free decoder", ""));
    assert!(pb.take_free_offer());
    assert!(!pb.take_free_offer());
}

#[test]
fn a_video_starts_in_the_audio_language_unless_a_track_is_picked() {
    let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fp-media/tests/data/audio_languages.mkv");
    // English, a German commentary, German.
    let plays = |language: Option<&str>, picked| {
        let req = OpenRequest {
            location: clip.to_string_lossy().into_owned(),
            picked: fp_library::PickedTracks {
                audio: picked,
                ..Default::default()
            },
            ..Default::default()
        };
        let settings = Settings {
            audio_language: language.map(Into::into),
            ..Settings::default()
        };
        let lib = Library::open_in_memory().unwrap();
        let reports = Reports::start();
        let opened = open(req, &Opener::new(), &lib, &settings, &reports).unwrap();
        opened.playback.player.audio_stream()
    };
    assert_eq!(plays(None, None), Some(1));
    assert_eq!(plays(Some("de"), None), Some(3), "not the commentary");
    assert_eq!(plays(Some("fr"), None), Some(1));
    assert_eq!(plays(Some("de"), Some(2)), Some(2), "picked");
    assert_eq!(plays(Some("de"), Some(9)), Some(3), "picked, but gone");
}

#[test]
fn a_transcode_is_asked_for_in_the_audio_language() {
    let asked = |language: Option<&str>, picked, plex| {
        let server = Arc::new(Unplayable {
            plex,
            ..Default::default()
        });
        let opener = Opener::new();
        opener.insert_source(server.clone());
        let req = OpenRequest {
            location: "mb:http://s#item=1".into(),
            source_id: Some("server".into()),
            quality: Quality::Transcode("720".into()),
            transcode: Some("720".into()),
            picked: fp_library::PickedTracks {
                audio: picked,
                ..Default::default()
            },
            ..Default::default()
        };
        let settings = Settings {
            audio_language: language.map(Into::into),
            ..Settings::default()
        };
        let lib = Library::open_in_memory().unwrap();
        open(req, &opener, &lib, &settings, &Reports::start()).unwrap();
        lock(&server.transcode_audio).clone()
    };
    assert_eq!(asked(None, None, false), [Some("2".into())], "its default");
    assert_eq!(asked(Some("de"), None, false), [Some("4".into())]);
    assert_eq!(asked(Some("de"), Some(1), false), [Some("2".into())]);
    assert_eq!(asked(Some("de"), None, true), [None], "Plex's own");
}

#[test]
fn a_transcode_carries_the_files_subtitles_when_the_server_can() {
    for refuses_subtitles in [false, true] {
        let server = Arc::new(Unplayable {
            refuses_subtitles,
            ..Default::default()
        });
        let opener = Opener::new();
        opener.insert_source(server.clone());
        let req = OpenRequest {
            location: "mb:http://s#item=1".into(),
            source_id: Some("server".into()),
            quality: Quality::Transcode("720".into()),
            transcode: Some("720".into()),
            picked: fp_library::PickedTracks {
                subtitles: Some(fp_library::PickedSubtitles::Stream(4)),
                ..Default::default()
            },
            ..Default::default()
        };
        let lib = Library::open_in_memory().unwrap();
        let pb = open(req, &opener, &lib, &Settings::default(), &Reports::start())
            .unwrap()
            .playback;
        let mut asked = vec![Some("5".into())];
        asked.extend(refuses_subtitles.then_some(None));
        assert_eq!(*lock(&server.transcode_subtitles), asked);
        let listed: Vec<_> = pb.tracks().streams.iter().map(|s| s.index).collect();
        assert_eq!(listed, [1, 3, 4], "the file's, not the stream's");
        assert_eq!(pb.audio_playing(), Some(1));
        assert_eq!(
            pb.file_tracks.unwrap().subtitles.is_none(),
            refuses_subtitles
        );
    }
}

#[test]
fn a_video_opened_again_goes_on_as_it_was_left() {
    let server = || {
        Arc::new(Unplayable {
            plex: true,
            original_available: true,
            ..Default::default()
        })
    };
    let opened = |quality, id| open_from(server(), quality, id).unwrap().playback;
    let mut was = opened(Quality::Original, None);
    let vr = was.format;
    was.player.set_speed(1.5);
    was.part.mark_start(12.0);
    was.last_subtitles = Some(Pick::Stream(2));
    was.settings.exposure = 0.5;
    was.settings.yaw = 40.0;
    was.settings_dirty = true;

    let mut now = opened(Quality::Transcode("720".into()), Some("720"));
    now.keep(was.kept());
    assert_eq!(now.player.speed(), 1.5);
    assert_eq!(now.part.range(300.0), Some((12.0, 300.0)));
    assert_eq!(now.last_subtitles, Some(Pick::Stream(2)));
    assert_eq!(now.settings, was.settings);
    assert!(now.settings_dirty, "still to be saved");
    assert_eq!(now.saved_settings.exposure, 0.0);

    // Saved ones are read back as the video opens, not carried over.
    was.settings_dirty = false;
    let mut now = opened(Quality::Original, None);
    now.settings.exposure = 0.1;
    now.keep(was.kept());
    assert_eq!((now.settings.exposure, now.settings_dirty), (0.1, false));

    // A flat screen stays where it was moved to, which is never saved.
    let flat = VideoFormat {
        projection: Projection::Flat,
        ..vr
    };
    (was.format, now.format) = (flat, flat);
    now.place_flat(-10.0);
    now.keep(was.kept());
    assert_eq!((now.settings.yaw, now.saved_settings.yaw), (40.0, 40.0));
    // One that was a 180° picture before opens before the viewer.
    was.format = vr;
    now.place_flat(-10.0);
    now.keep(was.kept());
    assert_eq!(now.settings.yaw, -10.0);
}

#[test]
fn subtitles_the_server_puts_in_turn_off_and_on() {
    let server = Arc::new(Unplayable {
        plex: true,
        ..Default::default()
    });
    let id = Quality::Transcode("720".into());
    let mut pb = open_from(server, id, Some("720")).unwrap().playback;
    assert!(pb.server_tracks());
    let listed = |pb: &Playback| crate::playback::subtitles::remote_tracks(pb, "en").1;

    assert_eq!(pb.subtitles_showing(), Pick::Off);
    assert!(!listed(&pb)[0].selected);
    let (pick, title) = pb.subtitles_toggled("en").expect("the server's are there");
    assert_eq!(pick, Pick::Stream(2));
    assert_eq!(title.as_deref(), Some("Server track"));
    let id = pb.server_track(pick).map(|t| t.id.clone());
    assert_eq!(id.as_deref(), Some("301"));

    pb.request.source_subtitle = id;
    assert_eq!(pb.subtitles_showing(), pick);
    assert_eq!(pb.subtitles_toggled("en"), Some((Pick::Off, None)));
    let on = listed(&pb);
    assert_eq!(on.len(), 1);
    assert_eq!(
        (on[0].label.as_str(), on[0].selected),
        ("Server track", true)
    );

    // Turned back on, it is the one turned off, not the best one.
    pb.source_tracks.push(fp_sources::PlaybackTrack {
        id: "302".into(),
        index: Some(3),
        subtitle: true,
        title: "Second".into(),
        ..Default::default()
    });
    pb.last_subtitles = Some(Pick::Stream(3));
    pb.request.source_subtitle = Some("0".into());
    let (pick, title) = pb.subtitles_toggled("en").unwrap();
    assert_eq!((pick, title.as_deref()), (Pick::Stream(3), Some("Second")));
}

#[test]
fn plex_conversion_required_falls_back_only_under_automatic() {
    let server = Arc::new(Unplayable {
        plex: true,
        ..Default::default()
    });
    let pb = open_from(server.clone(), Quality::Automatic, None)
        .unwrap()
        .playback;
    assert_eq!(pb.transcoding.as_ref().map(|t| t.id.as_str()), Some("1080"));
    assert_eq!(*lock(&server.asked), [("1080".into(), 30.0)]);
    drop(pb);
    lock(&server.asked).clear();
    assert!(open_from(server.clone(), Quality::Original, None).is_err());
    assert!(lock(&server.asked).is_empty());
}

#[test]
fn saved_subtitle_download_restores_with_timing_in_plex_original_and_transcode() {
    use fp_library::{NewUserSubtitle, PickedSubtitles, PickedTracks, SubtitleStore};

    let dir = std::env::temp_dir().join(format!("fpx-plex-subs-{}", std::process::id()));
    let store = SubtitleStore::new(dir.clone());
    let server = Arc::new(Unplayable {
        plex: true,
        original_available: true,
        ..Default::default()
    });
    let opener = Opener::with_subtitle_store(store.clone());
    opener.insert_source(server.clone());
    let mut entry = Entry::new("Film", "plex://source/server/item/1", EntryKind::Video);
    entry.duration = Some(300.0);
    let library = Library::open_in_memory().unwrap();
    let id = library.upsert_entry("server", &entry).unwrap().id;
    let bytes = b"1\n00:00:00,150 --> 00:00:00,550\nLocal original\n\n\
                  2\n00:00:30,150 --> 00:00:30,550\nLocal transcode\n";
    let attachment = store
        .commit(
            store.stage(bytes).unwrap(),
            &library,
            &library.subtitle_target(id).unwrap(),
            NewUserSubtitle {
                provider: "opensubtitles".into(),
                provider_file_id: 42,
                download_parameters: "srt:utf-8".into(),
                display_name: "Film.en.srt".into(),
                language: "en".into(),
                language_name: None,
                release: None,
                flags: Default::default(),
                checksum: "fixture".into(),
                original_signature: None,
            },
        )
        .unwrap();
    library
        .set_tracks(
            id,
            &PickedTracks {
                audio: None,
                subtitles: Some(PickedSubtitles::File(attachment.location())),
                ..Default::default()
            },
        )
        .unwrap();
    library.set_subtitle_delay(id, &attachment.id, 500).unwrap();
    let settings = Settings {
        hardware_decoding: false,
        resume: false,
        ..Default::default()
    };
    let reports = Reports::start();

    for (quality, target, start, text) in [
        (Quality::Original, None, 0.8, "Local original"),
        (
            Quality::Transcode("720".into()),
            Some("720"),
            30.8,
            "Local transcode",
        ),
    ] {
        let request = OpenRequest {
            location: entry.location.clone(),
            source_id: Some("server".into()),
            entry: Some(entry.clone()),
            start_at: Some(start),
            quality,
            transcode: target.map(str::to_owned),
            // A copied request still has a server subtitle selected.
            source_subtitle: Some("301".into()),
            paused: true,
            ..Default::default()
        };
        let pb = open(request, &opener, &library, &settings, &reports)
            .unwrap()
            .playback;
        assert_eq!(pb.transcoding.as_ref().map(|t| t.id.as_str()), target);
        assert_eq!(pb.request.source_subtitle.as_deref(), Some("0"));
        assert_eq!(
            pb.active_managed_subtitle().map(|sub| &sub.id),
            Some(&attachment.id)
        );
        assert!(pb.player.is_paused());
        let until = Instant::now() + Duration::from_secs(5);
        while pb.player.current_frame().is_none() {
            assert!(
                Instant::now() < until,
                "video did not decode: {:?}",
                pb.player.error()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let cues = pb.player.subtitles();
        assert_eq!(cues.len(), 1, "position {}", pb.player.position());
        assert_eq!(cues[0].text, text);
    }
    assert_eq!(*lock(&server.transcode_subtitles), [Some("0".into())]);
    store.remove(&library, id, &attachment.id).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn under_original_a_file_that_cannot_play_fails() {
    let server = Arc::new(Unplayable::default());
    assert!(open_from(server.clone(), Quality::Original, None).is_err());
    assert!(lock(&server.asked).is_empty());
}

#[test]
fn a_video_that_does_not_open_leaves_no_row_unless_it_had_one() {
    let opener = Opener::new();
    opener.insert_source(Arc::new(Unplayable::default()));
    let library = Library::open_in_memory().unwrap();
    let entry = Entry::new("Film", "mb:http://s#item=1", EntryKind::Video);
    let opens = |quality, transcode: Option<&str>| {
        let req = OpenRequest {
            location: entry.location.clone(),
            source_id: Some("server".into()),
            entry: Some(entry.clone()),
            quality,
            transcode: transcode.map(str::to_string),
            ..Default::default()
        };
        let settings = Settings::default();
        match open(req, &opener, &library, &settings, &Reports::start()) {
            Ok(opened) => {
                opened.playback.close(&library);
                true
            }
            Err(_) => false,
        }
    };
    let known = || {
        let row = library.get_by_location(&entry.location).unwrap();
        row.map(|r| r.id)
    };
    assert!(!opens(Quality::Original, None));
    assert_eq!(known(), None);

    assert!(opens(Quality::Automatic, None));
    let row = known();
    assert!(row.is_some());
    assert!(!opens(Quality::Original, None));
    assert_eq!(known(), row);
}

#[test]
fn a_transcode_picked_plays_without_the_file() {
    let server = Arc::new(Unplayable::default());
    let q = Quality::Transcode("720".into());
    let pb = open_from(server.clone(), q, Some("720")).unwrap().playback;
    assert_eq!(pb.transcoding.map(|t| t.label), Some("720p".to_string()));
    assert!(pb.notice.is_none());
    assert_eq!(*lock(&server.files), 0);
}

#[test]
fn library_opens_keep_the_format_the_source_declared() {
    use fp_core::format::{Projection, StereoLayout};
    use fp_core::source::EntryKind;
    let lib = Library::open_in_memory().unwrap();
    let loc = "http://127.0.0.1:1/deovr/scene/7/Room_Scene_7_LR_ALPHA.json";
    let mut e = Entry::new("Room Scene", loc, EntryKind::Video);
    e.format = Some(VideoFormat::new(
        Projection::fisheye(190.0),
        StereoLayout::SideBySide,
    ));
    lib.upsert_entry("feed", &e).unwrap();
    let record = lib.get_by_location(loc).unwrap();
    let resolve = |declared: Option<VideoFormat>| {
        let hints = declared.map_or_else(ContainerHints::default, |f| ContainerHints {
            projection: Some(f.projection),
            stereo: Some(f.stereo),
            eyes_swapped: f.eyes_swapped,
        });
        format::resolve(None, hints, &last_segment(loc), 2160, 1080).format
    };

    // From the source's browser and from the library or home (no
    // entry): a masked fisheye, not a flat screen.
    for declared in [
        declared_format(Some(&e), None),
        declared_format(None, record.as_ref()),
    ] {
        let f = resolve(declared);
        assert_eq!(f.projection, Projection::fisheye(190.0));
        assert_eq!(f.stereo, StereoLayout::SideBySide);
        assert!(f.alpha_packed);
    }
    // What the name alone gives.
    assert_eq!(resolve(None).projection, Projection::Flat);

    // A format guessed from the name or shape is not a declaration.
    let local = "/v/Clip_LR.mp4";
    lib.upsert(&fp_library::MediaUpsert::new(local, "movies"))
        .unwrap();
    let r = lib.get_by_location(local).unwrap();
    assert_eq!(declared_format(None, r.as_ref()), None);
}

#[test]
fn a_servers_word_on_the_eyes_and_the_mask_counts() {
    use fp_core::format::{Projection, StereoLayout};
    let vr180 = VideoFormat::new(Projection::EQUIRECT_180, StereoLayout::SideBySide);
    let mut e = Entry::new("Scene", "http://vr:9999/heresphere/7", EntryKind::Video);
    e.format = Some(VideoFormat {
        eyes_swapped: true,
        alpha_packed: true,
        ..vr180
    });
    e.view = ServerView {
        eyes_swapped: true,
        masked: true,
        ..ServerView::default()
    };
    let settings = Settings::default();
    let detect = |hints, entry: &Entry, record| {
        let info = MediaInfo {
            name: "7".into(),
            container: "mp4".into(),
            duration: 60.0,
            streams: Vec::new(),
            chapters: Vec::new(),
            hints,
            video: None,
            audio: None,
            disc_titles: Vec::new(),
            disc_title: None,
            title: None,
        };
        detect_format("7", &info, Some(entry), record, false, &settings).0
    };
    let file = ContainerHints {
        projection: Some(Projection::EQUIRECT_180),
        stereo: Some(StereoLayout::SideBySide),
        eyes_swapped: false,
    };
    // Whether or not the file says how it is packed.
    for hints in [ContainerHints::default(), file] {
        let f = detect(hints, &e, None).format;
        assert_eq!(f.projection, vr180.projection);
        assert!(f.eyes_swapped && f.alpha_packed, "{hints:?}");
    }
    // Without it, as the file has it: a format read from a name doesn't
    // turn a file's eyes round.
    e.view = ServerView::default();
    let f = detect(file, &e, None).format;
    assert!(!f.eyes_swapped && !f.alpha_packed);
}

#[test]
fn a_servers_chroma_key_starts_a_video_nothing_is_saved_for() {
    let view = Settings::default().new_video_view();
    let key = ServerView {
        chroma_key: true,
        key_color: Some([0.24, 0.69, 0.25]),
        ..ServerView::default()
    };
    let (s, find) = starting_view(view, &key);
    assert!(s.chroma_key && s.own_key() && !find);
    // At full strength, as a colour found in the picture is.
    assert_eq!(s.key_color[..2], [0.0, 1.0]);
    assert_eq!(s.key_similarity, view.key_similarity);
    // No colour to go by: it is found in the picture.
    let (s, find) = starting_view(
        view,
        &ServerView {
            key_color: None,
            ..key
        },
    );
    assert!(s.chroma_key && find);
    // Its own mask does the cutting out.
    let masked = ServerView {
        masked: true,
        ..key
    };
    assert_eq!(starting_view(view, &masked), (view, false));
    assert_eq!(starting_view(view, &ServerView::default()), (view, false));
}

#[test]
fn picks_become_the_servers_tracks_and_back() {
    use fp_library::{PickedSubtitles, PickedTracks};
    use fp_sources::PlaybackTrack;
    let track = |id: &str, index: Option<usize>, location: Option<&str>, subtitle| PlaybackTrack {
        id: id.into(),
        index,
        location: location.map(Into::into),
        subtitle,
        title: String::new(),
        language: None,
        codec: String::new(),
        ..Default::default()
    };
    let tracks = [
        track("201", Some(1), None, false),
        track("202", Some(2), None, false),
        track("301", Some(3), None, true),
        track("302", None, Some("plex://sub"), true),
    ];
    let saved = |audio, subtitles| {
        saved_source_tracks(
            &PickedTracks {
                audio,
                subtitles,
                ..Default::default()
            },
            &tracks,
        )
    };
    assert_eq!(saved(None, None), (None, None), "nothing picked");
    assert_eq!(
        saved(Some(2), Some(PickedSubtitles::Stream(3))),
        (Some("202".into()), Some("301".into()))
    );
    assert_eq!(
        saved(None, Some(PickedSubtitles::File("plex://sub".into()))).1,
        Some("302".into())
    );
    assert_eq!(saved(None, Some(PickedSubtitles::Off)).1, Some("0".into()));
    assert_eq!(
        saved(Some(9), Some(PickedSubtitles::Stream(9))),
        (None, None)
    );

    assert_eq!(
        picked_source_subtitles(None, &tracks),
        Some(PickedSubtitles::Off)
    );
    assert_eq!(
        picked_source_subtitles(Some("301"), &tracks),
        Some(PickedSubtitles::Stream(3))
    );
    assert_eq!(
        picked_source_subtitles(Some("302"), &tracks),
        Some(PickedSubtitles::File("plex://sub".into()))
    );
    assert_eq!(picked_source_subtitles(Some("999"), &tracks), None);

    // An old copy of the request from Up next, then subtitles turned off
    // and another audio track picked: the saved picks win.
    let mut old = OpenRequest {
        source_audio: Some("201".into()),
        source_subtitle: Some("301".into()),
        ..Default::default()
    };
    use_saved_source_tracks(
        &mut old,
        &PickedTracks {
            audio: Some(2),
            subtitles: Some(PickedSubtitles::Off),
            ..Default::default()
        },
        &tracks,
    );
    assert_eq!(old.source_audio.as_deref(), Some("202"));
    assert_eq!(old.source_subtitle.as_deref(), Some("0"));
    // Nothing saved: what the request asks for stands.
    let mut asked = OpenRequest {
        source_audio: Some("201".into()),
        ..Default::default()
    };
    use_saved_source_tracks(&mut asked, &PickedTracks::default(), &tracks);
    assert_eq!(asked.source_audio.as_deref(), Some("201"));
}

#[test]
fn files_beside_a_disc_image_start_only_with_its_main_title() {
    use crate::settings::SubtitleMode;

    let dir = std::env::temp_dir().join(format!("fp-playback-disc-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fp-media/tests/data");
    let disc = dir.join("Film.iso");
    std::fs::copy(data.join("titles.iso"), &disc).unwrap();
    std::fs::copy(data.join("h264_aac_180_LR.srt"), dir.join("Film.srt")).unwrap();
    std::fs::write(
        dir.join("Film.funscript"),
        r#"{"actions":[{"at":0,"pos":0},{"at":1000,"pos":100}]}"#,
    )
    .unwrap();
    let library = Library::open_in_memory().unwrap();
    let disc = fp_core::local::location(&disc).unwrap();
    (library.upsert(&fp_library::MediaUpsert::new(&disc, "local"))).unwrap();
    let open = |title: Option<&str>| {
        let settings = Settings {
            hardware_decoding: false,
            haptics_enabled: true,
            subtitles: SubtitleMode::Always,
            ..Default::default()
        };
        let request = OpenRequest {
            location: disc.clone(),
            disc_title: title.map(str::to_owned),
            ..Default::default()
        };
        let reports = Reports::start();
        let opened = open(request, &Opener::new(), &library, &settings, &reports);
        let Opened {
            playback, scripts, ..
        } = opened.unwrap();
        let on = playback.active_subtitle_file.is_some();
        let listed = playback.subtitle_files.len();
        (playback.record_id.unwrap(), listed, on, scripts.len())
    };

    let (_, listed, on, scripts) = open(None);
    assert_eq!((listed, on, scripts), (1, true, 1));
    // Another title lists the subtitles, for the viewer to turn on.
    let (extra, listed, on, scripts) = open(Some("00801"));
    assert_eq!((listed, on, scripts), (1, false, 0));
    let subtitles = fp_core::local::location(&dir.join("Film.srt")).unwrap();
    let picked = fp_library::PickedTracks {
        subtitles: Some(fp_library::PickedSubtitles::File(subtitles)),
        ..Default::default()
    };
    library.set_tracks(extra, &picked).unwrap();
    assert!(open(Some("00801")).2, "picked by hand");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn folder_browsed_video_keeps_sidecar_subtitles_when_opened_from_home_or_history() {
    use fp_library::PickedSubtitles;

    let dir = std::env::temp_dir().join(format!("fp-playback-history-subs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fp-media/tests/data");
    std::fs::copy(data.join("h264_aac_180_LR.mp4"), dir.join("Film.mp4")).unwrap();
    std::fs::write(
        dir.join("Film.srt"),
        "1\n00:00:00,000 --> 00:00:03,000\nBeside video\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Film.ja.srt"),
        "1\n00:00:00,000 --> 00:00:01,000\nFirst ja\n\n\
         2\n00:00:01,000 --> 00:00:03,000\nSecond ja\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Film.funscript"),
        r#"{"actions":[{"at":0,"pos":0},{"at":1000,"pos":100}]}"#,
    )
    .unwrap();

    let source = Arc::new(fp_sources::LocalSource::new(&fp_sources::LocalConfig {
        id: crate::services::REMOVABLE_SOURCE.into(),
        name: "microSD and USB drives".into(),
        root: dir.clone(),
    }));
    let opener = Opener::new();
    opener.insert_source(source.clone());
    let listed = source.list(None).unwrap();
    let entry = listed
        .into_iter()
        .find(|e| e.kind == EntryKind::Video)
        .unwrap();
    assert!(
        entry.subtitles.is_empty(),
        "folder listings carry no sidecars"
    );

    let library = Library::open_in_memory().unwrap();
    let settings = Settings {
        hardware_decoding: false,
        haptics_enabled: true,
        resume: false,
        ..Default::default()
    };
    let reports = Reports::start();

    let wait_frame = |pb: &Playback| {
        let until = Instant::now() + Duration::from_secs(5);
        while pb.player.current_frame().is_none() {
            assert!(Instant::now() < until, "{:?}", pb.player.error());
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    // 1. Open from folder browser (like browsing a microSD card).
    let browse_req = OpenRequest {
        location: entry.location.clone(),
        source_id: Some(crate::services::REMOVABLE_SOURCE.into()),
        entry: Some(entry),
        start_at: Some(0.5),
        paused: true,
        ..Default::default()
    };
    let opened = open(browse_req, &opener, &library, &settings, &reports).unwrap();
    assert_eq!(opened.scripts.len(), 1);
    let mut pb = opened.playback;
    pb.begin(&library);
    wait_frame(&pb);
    assert_eq!(pb.subtitle_files.len(), 2);
    assert_eq!(pb.player.subtitles()[0].text, "Beside video");
    pb.close(&library);
    assert!(wait_closed(Duration::from_secs(5)));

    let record = library
        .search(&fp_library::Query {
            watched_only: true,
            ..Default::default()
        })
        .unwrap()
        .remove(0);
    assert!(
        record.subtitles.is_empty(),
        "folder opens do not populate scan sidecars in media.subtitles"
    );

    // 2. Reopen from Home / History without an explicit pick: automatic
    //    sidecar detection still finds Film.srt.
    let mut from_history = OpenRequest::of_record(&record);
    assert!(from_history.entry.is_none() && from_history.source_id.is_none());
    from_history.start_at = Some(0.5);
    from_history.paused = true;
    let opened = open(from_history, &opener, &library, &settings, &reports).unwrap();
    assert_eq!(opened.scripts.len(), 1);
    let mut pb = opened.playback;
    wait_frame(&pb);
    assert_eq!(pb.subtitle_files.len(), 2);
    assert_eq!(pb.player.subtitles()[0].text, "Beside video");

    // 3. Pick Film.ja.srt, then reopen from Home / History again: the saved
    //    subtitle file choice is restored.
    let ja_loc = fp_core::local::location(&dir.join("Film.ja.srt")).unwrap();
    pb.picked.subtitles = Some(PickedSubtitles::File(ja_loc.clone()));
    pb.save_tracks(&library);
    pb.close(&library);
    assert!(wait_closed(Duration::from_secs(5)));

    let record = library.continue_watching(10).unwrap().remove(0);
    let mut from_home = OpenRequest::of_record(&record);
    from_home.start_at = Some(1.2);
    from_home.paused = true;
    let pb = open(from_home, &opener, &library, &settings, &reports)
        .unwrap()
        .playback;
    wait_frame(&pb);
    assert_eq!(
        pb.active_subtitle_file
            .map(|i| pb.subtitle_files[i].location.as_str()),
        Some(ja_loc.as_str())
    );
    assert_eq!(pb.player.subtitles()[0].text, "Second ja");
    pb.close(&library);
    assert!(wait_closed(Duration::from_secs(5)));
    std::fs::remove_dir_all(dir).unwrap();
}
