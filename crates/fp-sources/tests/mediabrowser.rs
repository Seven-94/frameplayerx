//! Integration tests for the Jellyfin/Emby MediaBrowser source.

mod common;

use common::{Req, TestServer, pattern, resp, serve_bytes};
use fp_core::format::{Projection, StereoLayout};
use fp_core::source::{Entry, EntryKind};
use fp_sources::{
    CatalogFilter, CatalogKind, CatalogQuery, Credentials, Error, ExtraKind, MediaBrowserConfig,
    SourceConfig, SourceKind, WatchEvent, WatchKind, build,
};
use std::sync::Arc;

fn mediabrowser_config(url: String, creds: Option<Credentials>) -> MediaBrowserConfig {
    MediaBrowserConfig {
        id: "mb-test".into(),
        name: "Test Jellyfin".into(),
        url,
        credentials: creds,
        insecure_tls: false,
        parallel_downloads: false,
        folders_library: false,
        max_height: None,
        access_token: None,
        user_id: None,
    }
}

#[test]
fn mediabrowser_full_lifecycle_browse_stream_and_progress() {
    let video_bytes = Arc::new(pattern(100_000));
    let v_bytes = video_bytes.clone();

    let server = TestServer::start(move |req: &Req| {
        let auth = req.header("authorization").unwrap_or("");

        // Public info (unauthed)
        if req.path() == "/System/Info/Public" {
            return resp(
                200,
                r#"{"ProductName":"Jellyfin Server","Version":"10.9.11"}"#,
                &[("Content-Type", "application/json")],
            );
        }

        // Login
        if req.path() == "/Users/AuthenticateByName" {
            assert!(auth.contains("MediaBrowser Client=\"FramePlayerX\""));
            assert!(req.body.contains("alice") && req.body.contains("secret123"));
            return resp(
                200,
                r#"{"AccessToken":"test_token_abc","User":{"Id":"usr_42","Name":"alice"}}"#,
                &[("Content-Type", "application/json")],
            );
        }

        // Must be authenticated for subsequent calls
        assert!(auth.contains("Token=\"test_token_abc\""));

        match req.path() {
            // Views (libraries)
            "/Users/usr_42/Views" => resp(
                200,
                r#"{"Items":[{"Id":"view_movies","Name":"Movies","Type":"CollectionFolder"},{"Id":"view_vr","Name":"VR Videos","Type":"CollectionFolder"}],"TotalRecordCount":2}"#,
                &[("Content-Type", "application/json")],
            ),
            // Items under view_vr
            "/Users/usr_42/Items" => {
                assert!(req.url.contains("ParentId=view_vr"));
                resp(
                    200,
                    r#"{"Items":[
                        {"Id":"folder_trips","Name":"Trips","Type":"Folder"},
                        {"Id":"item_rollercoaster","Name":"Rollercoaster","Type":"Movie","RunTimeTicks":600000000,"Path":"/media/VR/Rollercoaster_180_LR.mp4"}
                    ],"TotalRecordCount":2}"#,
                    &[("Content-Type", "application/json")],
                )
            }
            // Item details
            "/Users/usr_42/Items/item_rollercoaster" => resp(
                200,
                r#"{
                    "Id":"item_rollercoaster",
                    "Name":"Rollercoaster",
                    "Type":"Movie",
                    "RunTimeTicks":600000000,
                    "Path":"/media/VR/Rollercoaster_180_LR.mp4",
                    "UserData":{"PlaybackPositionTicks":123000000,"Played":false},
                    "MediaSources":[{
                        "Id":"ms_1",
                        "MediaStreams":[
                            {"Index":0,"Type":"Video","Width":3840,"Height":1920,"Codec":"hevc"},
                            {"Index":1,"Type":"Audio","Codec":"aac"},
                            {"Index":2,"Type":"Subtitle","Codec":"srt","Language":"eng","IsExternal":true}
                        ]
                    }],
                    "Chapters":[
                        {"StartPositionTicks":0,"Name":"Intro"},
                        {"StartPositionTicks":300000000,"Name":"Drop"}
                    ]
                }"#,
                &[("Content-Type", "application/json")],
            ),
            // Direct video streaming
            "/Videos/item_rollercoaster/stream" => serve_bytes(req, &v_bytes, true),
            // Playback session reporting
            "/Sessions/Playing" | "/Sessions/Playing/Progress" | "/Sessions/Playing/Stopped" => {
                resp(204, "", &[])
            }
            _ => resp(404, "", &[]),
        }
    });

    let config = mediabrowser_config(server.url(""), Some(Credentials::new("alice", "secret123")));
    let src = build(&SourceConfig::MediaBrowser(config)).unwrap();
    assert_eq!(src.kind(), SourceKind::MediaBrowser);

    // 1. List views (root)
    let views = src.list(None).unwrap();
    assert_eq!(views.len(), 2);
    assert_eq!(views[0].name, "Movies");
    assert_eq!(views[0].kind, EntryKind::Directory);
    assert_eq!(views[1].name, "VR Videos");
    assert_eq!(views[1].kind, EntryKind::Directory);

    // 2. List items in VR Videos
    let vr_items = src.list(Some(&views[1].location)).unwrap();
    assert_eq!(vr_items.len(), 2);
    assert_eq!(vr_items[0].name, "Trips");
    assert_eq!(vr_items[0].kind, EntryKind::Directory);
    assert_eq!(vr_items[1].name, "Rollercoaster");
    assert_eq!(vr_items[1].kind, EntryKind::Video);
    assert_eq!(vr_items[1].duration, Some(60.0));

    // VR format detected from path
    let fmt = vr_items[1].format.unwrap();
    assert_eq!(fmt.projection, Projection::EQUIRECT_180);
    assert_eq!(fmt.stereo, StereoLayout::SideBySide);

    // 3. Get details
    let detailed = src.details(&vr_items[1]).unwrap();
    assert_eq!(detailed.markers.len(), 2);
    assert_eq!(detailed.markers[0], (0.0, "Intro".to_string()));
    assert_eq!(detailed.markers[1], (30.0, "Drop".to_string()));
    assert_eq!(detailed.subtitles.len(), 1);
    assert!(
        fp_sources::location::decode(&detailed.subtitles[0].location)
            .unwrap()
            .key
            .contains("Videos/item_rollercoaster/ms_1/Subtitles/2/Stream.srt")
    );

    // 4. Sidecars
    let sidecars = src.sidecars(&vr_items[1]).unwrap();
    assert_eq!(sidecars.subtitles.len(), 1);
    assert_eq!(sidecars.subtitles[0].language.as_deref(), Some("eng"));

    // 5. Open stream and random access read
    let f = src.open(&vr_items[1].location).unwrap();
    assert_eq!(f.size(), Some(100_000));
    let mut buf = [0u8; 100];
    assert_eq!(f.read_at(50_000, &mut buf).unwrap(), 100);
    assert_eq!(buf, video_bytes[50_000..50_100]);

    // 6. Watch sync: one session's reports, in the server's terms
    assert_eq!(detailed.resume, Some(12.3));
    let session = src.watch_session(&detailed).unwrap();
    assert_eq!(session.item, "item_rollercoaster");
    for (kind, position, paused) in [
        (WatchKind::Start, 0.0, false),
        (WatchKind::Tick, 10.0, false),
        (WatchKind::Pause, 15.0, true),
        (WatchKind::Resume, 15.0, false),
        (WatchKind::Seek, 40.0, false),
        (WatchKind::Stop, 60.0, false),
    ] {
        let event = WatchEvent {
            kind,
            position,
            paused,
            speed: 1.0,
        };
        src.report_watch(&session, event).unwrap();
    }
    let reports: Vec<serde_json::Value> = server
        .requests()
        .iter()
        .filter(|r| r.path().starts_with("/Sessions/Playing"))
        .map(|r| {
            let mut v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
            v["path"] = r.path().into();
            v
        })
        .collect();
    let summary: Vec<_> = reports
        .iter()
        .map(|v| {
            (
                v["path"].as_str().unwrap(),
                v["EventName"].as_str().unwrap_or(""),
                v["PositionTicks"].as_i64().unwrap(),
                v["IsPaused"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("/Sessions/Playing", "", 0, false),
            (
                "/Sessions/Playing/Progress",
                "TimeUpdate",
                100_000_000,
                false
            ),
            ("/Sessions/Playing/Progress", "Pause", 150_000_000, true),
            ("/Sessions/Playing/Progress", "Unpause", 150_000_000, false),
            (
                "/Sessions/Playing/Progress",
                "TimeUpdate",
                400_000_000,
                false
            ),
            ("/Sessions/Playing/Stopped", "", 600_000_000, false),
        ]
    );
    assert!(
        reports
            .iter()
            .all(|v| v["ItemId"] == "item_rollercoaster"
                && v["PlaySessionId"] == session.id.as_str())
    );
}

#[test]
fn mediabrowser_search_finds_titles_by_kind_not_episodes() {
    let json = [("Content-Type", "application/json")];
    let server = TestServer::start(move |req: &Req| match req.path() {
        "/Users/AuthenticateByName" => resp(
            200,
            r#"{"AccessToken":"t","User":{"Id":"u1","Name":"alice"}}"#,
            &json,
        ),
        "/Users/u1/Items" => {
            // One request per section, with no order: the server ranks.
            assert!(req.url.contains("SearchTerm=alien&"), "{}", req.url);
            assert!(!req.url.contains("SortBy"), "{}", req.url);
            assert!(!req.url.contains("Episode"), "{}", req.url);
            let body = if req.url.contains("IncludeItemTypes=Movie&") {
                r#"{"Items":[{"Id":"m1","Name":"Alien","Type":"Movie"},
                             {"Id":"m2","Name":"Aliens","Type":"Movie"}]}"#
            } else if req.url.contains("IncludeItemTypes=Series&") {
                r#"{"Items":[{"Id":"s1","Name":"Alien: Earth","Type":"Series"}]}"#
            } else {
                r#"{"Items":[]}"#
            };
            resp(200, body, &json)
        }
        _ => resp(404, "", &[]),
    });
    let mb = fp_sources::MediaBrowserSource::new(&mediabrowser_config(
        server.url(""),
        Some(Credentials::new("alice", "secret123")),
    ))
    .unwrap();
    let catalog = fp_sources::Source::as_catalog(&mb).expect("a rich server catalog");
    assert!(catalog.capabilities().favorites);
    let found = catalog.search(" alien ", 50).unwrap();
    let sections: Vec<(&str, Vec<&str>)> = found
        .iter()
        .map(|(s, items)| (*s, items.iter().map(|i| i.name.as_str()).collect()))
        .collect();
    assert_eq!(
        sections,
        [
            ("Movies", vec!["Alien", "Aliens"]),
            ("Shows", vec!["Alien: Earth"])
        ]
    );
}

#[test]
fn mediabrowser_quick_connect_flow() {
    let server = TestServer::start(|req: &Req| match req.path() {
        "/QuickConnect/Enabled" => resp(200, "true", &[("Content-Type", "application/json")]),
        "/QuickConnect/Initiate" => resp(
            200,
            r#"{"Code":"849201","Secret":"sec_xyz123"}"#,
            &[("Content-Type", "application/json")],
        ),
        "/QuickConnect/Connect" => {
            if req.url.contains("sec_xyz123") {
                resp(
                    200,
                    r#"{"Authenticated":true,"Code":"849201","Secret":"sec_xyz123"}"#,
                    &[("Content-Type", "application/json")],
                )
            } else {
                resp(
                    200,
                    r#"{"Authenticated":false}"#,
                    &[("Content-Type", "application/json")],
                )
            }
        }
        "/Users/AuthenticateWithQuickConnect" => {
            assert!(req.body.contains("sec_xyz123"));
            resp(
                200,
                r#"{"AccessToken":"qc_token_99","User":{"Id":"usr_bob"}}"#,
                &[("Content-Type", "application/json")],
            )
        }
        _ => resp(404, "", &[]),
    });

    let config = mediabrowser_config(server.url(""), None);
    let mb = fp_sources::MediaBrowserSource::new(&config).unwrap();

    assert!(mb.quick_connect_enabled().unwrap());
    let init = mb.quick_connect_initiate().unwrap();
    assert_eq!(init.code, "849201");
    assert_eq!(init.secret, "sec_xyz123");

    let authed = mb.quick_connect_poll(&init.secret).unwrap();
    assert!(authed);

    let (token, uid) = mb.auth_credentials().unwrap();
    assert_eq!(token, "qc_token_99");
    assert_eq!(uid, "usr_bob");
}

/// Emby lists its tags at `/Tags` (it has no `/Items/Filters`), gives an
/// item's tags as `TagItems`, and has no Quick Connect.
#[test]
fn emby_tags_and_no_quick_connect() {
    let json = [("Content-Type", "application/json")];
    let server = TestServer::start(move |req: &Req| match req.path() {
        "/Users/AuthenticateByName" => resp(
            200,
            r#"{"AccessToken":"t","User":{"Id":"u1","Name":"frame"}}"#,
            &json,
        ),
        "/Tags" => resp(
            200,
            r#"{"Items":[{"Name":"Beach"},{"Name":"Sunset"}]}"#,
            &json,
        ),
        "/Users/u1/Items" if req.url.contains("&Tags=Beach") => resp(
            200,
            r#"{"Items":[{"Id":"9","Name":"Sunset Walk","Type":"Video",
                          "TagItems":[{"Name":"Beach","Id":13}]}]}"#,
            &json,
        ),
        "/Users/u1/Items" => resp(200, r#"{"Items":[]}"#, &json),
        _ => resp(404, "", &[]),
    });
    let mb = fp_sources::MediaBrowserSource::new(&mediabrowser_config(
        server.url(""),
        Some(Credentials::new("frame", "pw")),
    ))
    .unwrap();
    let found = mb.search("beach", 50).unwrap();
    let tagged: Vec<(&str, &[String])> = found
        .iter()
        .flat_map(|(s, items)| items.iter().map(move |i| (*s, i.tags.as_slice())))
        .collect();
    assert_eq!(tagged, [("Tagged", &["Beach".to_string()][..])]);

    let err = mb.quick_connect_initiate().unwrap_err().to_string();
    assert!(err.contains("Emby has none"), "{err}");
}

/// A Quick Connect sign-in the server revoked (the password changed, or the
/// device was signed out) can't be renewed: no password is kept.
#[test]
fn revoked_quick_connect_sign_in_says_sign_in_again() {
    let server = TestServer::start(|_| resp(401, "", &[]));
    let mut config = mediabrowser_config(server.url(""), None);
    config.access_token = Some("revoked".into());
    config.user_id = Some("usr_bob".into());
    let src = build(&SourceConfig::MediaBrowser(config)).unwrap();
    for _ in 0..2 {
        let err = src.list(None).unwrap_err();
        assert!(matches!(err, Error::SignedOut(_)), "{err}");
        assert!(err.to_string().contains("sign in again"), "{err}");
    }
}

/// A Jellyfin answering sign-in and `routes` (path, JSON), streaming
/// `video` for any `/Videos/.../stream`, transcoded too.
fn jellyfin(routes: Vec<(String, String)>, video: Arc<Vec<u8>>) -> TestServer {
    TestServer::start(move |req: &Req| {
        let json = |body: &str| resp(200, body, &[("Content-Type", "application/json")]);
        match req.path() {
            "/System/Info/Public" => {
                json(r#"{"ProductName":"Jellyfin Server","Version":"10.9.11"}"#)
            }
            "/Users/AuthenticateByName" => json(r#"{"AccessToken":"tok","User":{"Id":"u1"}}"#),
            p if p.starts_with("/Videos/")
                && (p.ends_with("/stream") || p.ends_with("/stream.ts")) =>
            {
                serve_bytes(req, &video, true)
            }
            p => match routes.iter().find(|(path, _)| path == p) {
                Some((_, body)) => json(body),
                None => resp(404, "", &[]),
            },
        }
    })
}

#[test]
fn a_server_without_media_segments_is_asked_for_them_once() {
    let item = r#"{"Id":"beach","Name":"Beach","Type":"Movie","MediaSources":[
        {"Id":"ms","MediaStreams":[{"Index":0,"Type":"Video","Width":4096,"Height":2048}]}]}"#;
    let server = jellyfin(
        vec![("/Users/u1/Items/beach".into(), item.into())],
        Arc::new(pattern(10)),
    );
    let config = mediabrowser_config(server.url(""), Some(Credentials::new("a", "b")));
    let src = build(&SourceConfig::MediaBrowser(config)).unwrap();
    let entry = Entry::new(
        "Beach",
        format!("mb:{}#item=beach", server.url("")),
        EntryKind::Video,
    );
    for _ in 0..3 {
        assert!(src.details(&entry).unwrap().segments.is_empty());
    }
    assert_eq!(server.count(|r| r.path().starts_with("/MediaSegments/")), 1);
}

#[test]
fn max_height_picks_the_version_that_plays() {
    let item = r#"{"Id":"beach","Name":"Beach","Type":"Movie","MediaSources":[
        {"Id":"ms_8k","MediaStreams":[{"Index":0,"Type":"Video","Width":8192,"Height":4096}]},
        {"Id":"ms_4k","MediaStreams":[{"Index":0,"Type":"Video","Width":4096,"Height":2048}]}]}"#;
    let server = jellyfin(
        vec![("/Users/u1/Items/beach".into(), item.into())],
        Arc::new(pattern(10_000)),
    );
    let mut config = mediabrowser_config(server.url(""), Some(Credentials::new("a", "b")));
    config.max_height = Some(2160);
    let src = build(&SourceConfig::MediaBrowser(config)).unwrap();
    let f = src
        .open(&format!("mb:{}#item=beach", server.url("")))
        .unwrap();
    assert_eq!(f.size(), Some(10_000));
    let streams: Vec<String> = server
        .requests()
        .into_iter()
        .filter(|r| r.path() == "/Videos/beach/stream")
        .map(|r| r.url)
        .collect();
    assert!(!streams.is_empty());
    assert!(
        streams.iter().all(|u| u.contains("MediaSourceId=ms_4k")),
        "{streams:?}"
    );
}

#[test]
fn a_7_1_track_is_transcoded_as_7_1() {
    let item = r#"{"Id":"beach","Name":"Beach","Type":"Movie","MediaSources":[
        {"Id":"ms","MediaStreams":[
            {"Index":0,"Type":"Video","Width":1920,"Height":1080},
            {"Index":1,"Type":"Audio","Codec":"truehd","Channels":8,"IsDefault":true},
            {"Index":2,"Type":"Audio","Codec":"ac3","Channels":6}]}]}"#;
    let server = jellyfin(
        vec![("/Users/u1/Items/beach".into(), item.into())],
        Arc::new(pattern(10_000)),
    );
    let password = std::process::id().to_string();
    let config = mediabrowser_config(server.url(""), Some(Credentials::new("a", password)));
    let src = build(&SourceConfig::MediaBrowser(config)).unwrap();
    let video = Entry::new(
        "Beach",
        format!("mb:{}#item=beach", server.url("")),
        EntryKind::Video,
    );
    let target = src.transcode_targets(&video).remove(0).id;
    let asked = |audio: Option<&str>| {
        let mut session = src.watch_session(&video).unwrap();
        session.audio_stream = audio.map(Into::into);
        src.open_transcode_session(&video.location, &target, 0.0, &session)
            .unwrap();
        let start = server
            .requests()
            .into_iter()
            .rfind(|r| r.path().ends_with("/stream.ts"))
            .unwrap();
        let url = url::Url::parse(&format!("http://test{}", start.url)).unwrap();
        let p: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        (
            p["AudioCodec"].clone(),
            p["TranscodingMaxAudioChannels"].clone(),
        )
    };
    let (surround_7_1, up_to_5_1) = (
        ("opus".to_string(), "8".to_string()),
        ("aac".to_string(), "6".to_string()),
    );
    assert_eq!(asked(Some("1")), surround_7_1);
    assert_eq!(asked(Some("2")), up_to_5_1);
    assert_eq!(asked(None), surround_7_1, "the server plays its default");
}

#[test]
fn a_version_location_streams_that_version() {
    let item = r#"{"Id":"beach","Name":"Beach","Type":"Movie","MediaSources":[
        {"Id":"ms_8k","MediaStreams":[{"Index":0,"Type":"Video","Width":8192,"Height":4096}]},
        {"Id":"ms_4k","MediaStreams":[{"Index":0,"Type":"Video","Width":4096,"Height":2048}]}]}"#;
    let server = jellyfin(
        vec![("/Users/u1/Items/beach".into(), item.into())],
        Arc::new(pattern(10_000)),
    );
    let config = mediabrowser_config(server.url(""), Some(Credentials::new("a", "b")));
    let src = build(&SourceConfig::MediaBrowser(config)).unwrap();
    let mb = src.as_catalog().unwrap();
    let plain = format!("mb:{}#item=beach", server.url(""));

    // The details name the version that plays: the tallest, else the one chosen.
    let entry = Entry::new("Beach", plain.clone(), EntryKind::Video);
    let tallest = src.details(&entry).unwrap();
    assert_eq!(
        tallest.location,
        src.canonical_location(&format!("{plain}&version=ms_8k"))
            .unwrap()
    );
    mb.set_version(&plain, Some("ms_4k"));
    let chosen = src.details(&entry).unwrap();
    assert_eq!(
        chosen.location,
        src.canonical_location(&format!("{plain}&version=ms_4k"))
            .unwrap()
    );

    // A version's location plays it, whatever is chosen now.
    mb.set_version(&plain, None);
    src.open(&chosen.location).unwrap();
    let streams: Vec<String> = server
        .requests()
        .into_iter()
        .filter(|r| r.path() == "/Videos/beach/stream")
        .map(|r| r.url)
        .collect();
    assert!(!streams.is_empty());
    assert!(
        streams.iter().all(|u| u.contains("MediaSourceId=ms_4k")),
        "{streams:?}"
    );
}

#[test]
fn a_wrong_password_is_tried_once_each_time_the_server_is_opened() {
    let server = TestServer::start(|req| match req.path() {
        "/Users/AuthenticateByName" => resp(401, "", &[]),
        _ => resp(404, "", &[]),
    });
    // Made at run time, for code scanning.
    let password = std::process::id().to_string();
    let config = mediabrowser_config(server.url(""), Some(Credentials::new("a", password)));
    let src = build(&SourceConfig::MediaBrowser(config)).unwrap();
    let refused = |r: fp_sources::Result<Vec<Entry>>| {
        assert!(matches!(r, Err(Error::SignInRefused(_))), "{r:?}");
    };
    let folder = format!("mb:{}#folder=f1", server.url(""));
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| refused(src.list(Some(&folder))));
        }
    });
    let tries = || server.requests().len();
    assert_eq!(tries(), 1);
    refused(src.list(None));
    refused(src.list(Some(&folder)));
    assert_eq!(tries(), 2);
    let catalog = src.as_catalog().unwrap();
    assert!(catalog.home().is_err());
    assert_eq!(tries(), 3);
    // The app's Home asks by itself: only its Retry tries again.
    assert!(catalog.front(false).is_err());
    assert_eq!(tries(), 3);
    assert!(catalog.front(true).is_err());
    assert_eq!(tries(), 4);
}

#[test]
fn a_letter_starts_after_the_items_the_server_counts_before_it() {
    let server = TestServer::start(|req: &Req| {
        let count = match req.path() {
            "/Users/u1/Items" if req.url.contains("&NameLessThan=S") => 867,
            "/Users/u1/Items" if req.url.contains("&NameStartsWithOrGreater=S") => 332,
            "/Users/u1/Items" if req.url.contains("&NameStartsWithOrGreater=A") => 1190,
            "/Users/u1/Items" if req.url.contains("&NameStartsWith=S") => 40,
            _ => panic!("{}", req.url),
        };
        // The listing's own filters, but not its page.
        assert!(req.url.contains("Filters=IsUnplayed") && req.url.contains("StartIndex=0&"));
        let body = format!(r#"{{"Items":[],"TotalRecordCount":{count}}}"#);
        resp(200, body, &[("Content-Type", "application/json")])
    });
    let src = build(&SourceConfig::MediaBrowser(MediaBrowserConfig {
        access_token: Some(std::process::id().to_string()),
        user_id: Some("u1".into()),
        ..mediabrowser_config(server.url(""), None)
    }))
    .unwrap();
    let catalog = src.as_catalog().unwrap();
    let mut query = CatalogQuery {
        parent: Some("films".into()),
        filter: CatalogFilter::Unplayed,
        start: 60,
        ..CatalogQuery::default()
    };
    assert_eq!(catalog.letter_start(&query, '#').unwrap(), 0);
    assert_eq!(catalog.letter_start(&query, 'S').unwrap(), 867);
    query.descending = true;
    assert_eq!(catalog.letter_start(&query, 'S').unwrap(), 292);
    assert_eq!(catalog.letter_start(&query, '#').unwrap(), 1190);
    assert!(catalog.has_letters(&query));
    // The server puts a search's best matches first.
    query.search = "harbor".into();
    assert!(!catalog.has_letters(&query));
}

#[test]
fn the_apps_home_gets_one_row_to_continue_and_the_libraries() {
    let front = |emby: bool| {
        let server = TestServer::start(move |req: &Req| {
            let body = match req.path() {
                "/Users/u1/Views" => {
                    r#"{"Items":[{"Id":"tv","Name":"Shows","Type":"CollectionFolder","CollectionType":"tvshows"}]}"#
                }
                // Emby's next episodes come with the rest, without a date.
                "/Users/u1/Items/Resume" if emby => {
                    r#"{"Items":[
                        {"Id":"b2","Name":"B2","Type":"Episode","SeriesId":"b","UserData":{}},
                        {"Id":"film","Name":"Film","Type":"Movie","UserData":{"PlaybackPositionTicks":60000000}}]}"#
                }
                "/Users/u1/Items/Resume" => {
                    r#"{"Items":[{"Id":"film","Name":"Film","Type":"Movie",
                        "UserData":{"PlaybackPositionTicks":60000000,"LastPlayedDate":"2026-12-20T20:00:00.1234567Z"}}]}"#
                }
                "/Shows/NextUp" if !emby => {
                    r#"{"Items":[
                        {"Id":"b2","Name":"B2","Type":"Episode","SeriesId":"b","UserData":{}},
                        {"Id":"a2","Name":"A2","Type":"Episode","SeriesId":"a","UserData":{}}]}"#
                }
                "/Users/u1/Items" => {
                    assert!(!emby, "nothing to place");
                    assert!(req.url.contains("Filters=IsPlayed&SortBy=DatePlayed"));
                    r#"{"Items":[
                        {"Id":"b1","Type":"Episode","SeriesId":"b","UserData":{"LastPlayedDate":"2026-12-21T20:00:00Z"}},
                        {"Id":"a1","Type":"Episode","SeriesId":"a","UserData":{"LastPlayedDate":"2026-12-19T20:00:00Z"}}]}"#
                }
                _ => r#"{"Items":[]}"#,
            };
            resp(200, body, &[("Content-Type", "application/json")])
        });
        let src = build(&SourceConfig::MediaBrowser(MediaBrowserConfig {
            access_token: Some(std::process::id().to_string()),
            user_id: Some("u1".into()),
            ..mediabrowser_config(server.url(""), None)
        }))
        .unwrap();
        let front = src.as_catalog().unwrap().front(false).unwrap();
        assert!(front.next_up.is_empty() && front.latest.is_empty());
        assert_eq!(front.libraries.len(), 1);
        front
            .resume
            .into_iter()
            .map(|i| i.id)
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(front(false), "b2 film a2", "Jellyfin");
    assert_eq!(front(true), "b2 film", "Emby");
}

#[test]
fn browse_by_folder_adds_a_folders_library_unless_the_server_has_one() {
    let home = |on: bool, own: bool| {
        let server = TestServer::start(move |req: &Req| {
            let own = if own {
                r#"{"Id":"own","Name":"Dossiers","Type":"UserView","CollectionType":"folders"},"#
            } else {
                ""
            };
            let body = match req.path() {
                "/System/Info/Public" => r#"{"ProductName":"Emby Server"}"#.to_string(),
                "/Users/AuthenticateByName" => {
                    r#"{"AccessToken":"t","User":{"Id":"u"}}"#.to_string()
                }
                "/Users/u/Views" => format!(
                    r#"{{"Items":[{own}
                        {{"Id":"films","Name":"Movies","Type":"CollectionFolder","CollectionType":"movies"}},
                        {{"Id":"songs","Name":"Music","Type":"CollectionFolder","CollectionType":"music"}},
                        {{"Id":"sets","Name":"Collections","Type":"CollectionFolder","CollectionType":"boxsets"}}]}}"#
                ),
                "/Users/u/Items" if req.url.contains("ParentId=films") => {
                    r#"{"Items":[{"Id":"f","Name":"By year","Type":"Folder"}],"TotalRecordCount":1}"#.to_string()
                }
                _ => r#"{"Items":[]}"#.to_string(),
            };
            resp(200, body, &[("Content-Type", "application/json")])
        });
        // As in the paging test: made at run time, for code scanning.
        let password = std::process::id().to_string();
        let mut config = mediabrowser_config(server.url(""), Some(Credentials::new("a", password)));
        config.folders_library = on;
        let src = build(&SourceConfig::MediaBrowser(config)).unwrap();
        let home = src.as_catalog().unwrap().home().unwrap();
        (server, src, home.libraries)
    };
    let names = |l: &[fp_sources::CatalogItem]| -> Vec<String> {
        l.iter().map(|l| l.name.clone()).collect()
    };
    let (_server, _, libraries) = home(false, false);
    assert_eq!(names(&libraries), ["Movies", "Collections"]);
    let (_server, _, libraries) = home(true, true);
    assert_eq!(names(&libraries), ["Dossiers", "Movies", "Collections"]);

    let (_server, src, libraries) = home(true, false);
    assert_eq!(names(&libraries), ["Movies", "Collections", ""], "last");
    let folders = &libraries[2];
    assert!(folders.is_folder_view());
    let inside = src.list(Some(&folders.location)).unwrap();
    let listed: Vec<_> = inside.iter().map(|e| (e.name.as_str(), e.kind)).collect();
    assert_eq!(listed, [("Movies", EntryKind::Directory)]);
    let top = src.list(Some(&inside[0].location)).unwrap();
    assert_eq!(top[0].name, "By year");
}

#[test]
fn folders_page_past_items_that_are_not_videos() {
    // A first page of nothing but photos, then the video.
    let photos: Vec<String> = (0..200)
        .map(|i| format!(r#"{{"Id":"p{i}","Name":"Photo {i}","Type":"Photo"}}"#))
        .collect();
    let server = TestServer::start(move |req: &Req| {
        let json = |body: String| resp(200, body, &[("Content-Type", "application/json")]);
        match req.path() {
            "/System/Info/Public" => {
                json(r#"{"ProductName":"Jellyfin Server","Version":"10.9.11"}"#.into())
            }
            "/Users/AuthenticateByName" => {
                json(r#"{"AccessToken":"tok","User":{"Id":"u1"}}"#.into())
            }
            "/Users/u1/Items" if req.url.contains("StartIndex=0") => json(format!(
                r#"{{"Items":[{}],"TotalRecordCount":201}}"#,
                photos.join(",")
            )),
            "/Users/u1/Items" => json(
                r#"{"Items":[{"Id":"v1","Name":"Trip","Type":"Video"}],"TotalRecordCount":201}"#
                    .into(),
            ),
            _ => resp(404, "", &[]),
        }
    });
    // A test password made at run time from no string literal, so code
    // scanning doesn't take it for a real one.
    let password = std::process::id().to_string();
    let config = mediabrowser_config(server.url(""), Some(Credentials::new("a", password)));
    let src = build(&SourceConfig::MediaBrowser(config)).unwrap();
    let entries = src
        .list(Some(&format!("mb:{}#folder=f1", server.url(""))))
        .unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["Trip"]);
}

#[test]
fn extras_are_the_trailers_then_the_special_features_as_videos() {
    // As Jellyfin 12.4 and Emby 4.10 list a film's extras folders; Emby
    // calls a featurette a clip.
    let trailers = r#"[{"Id":"t1","Name":"Teaser","Type":"Trailer","ExtraType":"Trailer",
        "RunTimeTicks":60000000,"MediaType":"Video"}]"#;
    let features = r#"[
        {"Id":"d1","Name":"Alternate Ending","Type":"Video","ExtraType":"DeletedScene",
            "RunTimeTicks":60000000,"MediaType":"Video"},
        {"Id":"c1","Name":"Making the Film","Type":"Video","ExtraType":"Clip","MediaType":"Video"},
        {"Id":"th","Name":"Theme","Type":"Video","ExtraType":"ThemeVideo","MediaType":"Video"}]"#;
    let server = jellyfin(
        vec![
            ("/Users/u1/Items/film/LocalTrailers".into(), trailers.into()),
            (
                "/Users/u1/Items/film/SpecialFeatures".into(),
                features.into(),
            ),
        ],
        Arc::new(pattern(10)),
    );
    // Made at run time, for code scanning.
    let password = std::process::id().to_string();
    let config = mediabrowser_config(server.url(""), Some(Credentials::new("a", password)));
    let src = build(&SourceConfig::MediaBrowser(config)).unwrap();
    let catalog = src.as_catalog().unwrap();
    let extras = catalog.extras("film").unwrap();
    let got: Vec<_> = extras
        .iter()
        .map(|e| (e.name.as_str(), e.kind, e.extra))
        .collect();
    assert_eq!(
        got,
        [
            ("Teaser", CatalogKind::Video, Some(ExtraKind::Trailer)),
            (
                "Alternate Ending",
                CatalogKind::Video,
                Some(ExtraKind::DeletedScene)
            ),
            (
                "Making the Film",
                CatalogKind::Video,
                Some(ExtraKind::Other)
            ),
        ],
        "theme videos are left out"
    );
    assert_eq!(catalog.id_of(&extras[0].location).as_deref(), Some("t1"));
    assert_eq!(extras[0].runtime, Some(6.0));
}

#[test]
fn playlists_are_a_library_whose_playlists_list_their_videos_in_order() {
    // As Jellyfin 12.4 and Emby 4.10 list them: a Playlists library, and a
    // playlist's items listed by it with no sort, in the playlist's order and
    // of the kinds asked for.
    let asked = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = asked.clone();
    let server = TestServer::start(move |req: &Req| {
        let body = match req.path() {
            "/System/Info/Public" => r#"{"ProductName":"Jellyfin Server"}"#,
            "/Users/AuthenticateByName" => r#"{"AccessToken":"tok","User":{"Id":"u1"}}"#,
            "/Users/u1/Views" => {
                r#"{"Items":[
                {"Id":"films","Name":"Movies","Type":"CollectionFolder","CollectionType":"movies"},
                {"Id":"lists","Name":"Playlists","Type":"UserView","CollectionType":"playlists"}]}"#
            }
            "/Users/u1/Items" if req.url.contains("ParentId=lists") => {
                r#"{"Items":[
                {"Id":"pa","Name":"Songs","Type":"Playlist","MediaType":"Audio","ChildCount":9},
                {"Id":"pv","Name":"Road trip","Type":"Playlist","MediaType":"Video","ChildCount":2}],
                "TotalRecordCount":2}"#
            }
            "/Users/u1/Items" if req.url.contains("ParentId=pv") => {
                seen.lock().unwrap().push(req.url.clone());
                r#"{"Items":[
                {"Id":"e1","Name":"Episode 1","Type":"Episode","MediaType":"Video"},
                {"Id":"m1","Name":"Another Film","Type":"Movie","MediaType":"Video"}],
                "TotalRecordCount":2}"#
            }
            _ => r#"{"Items":[]}"#,
        };
        resp(200, body, &[("Content-Type", "application/json")])
    });
    // Made at run time, for code scanning.
    let password = std::process::id().to_string();
    let config = mediabrowser_config(server.url(""), Some(Credentials::new("a", password)));
    let src = build(&SourceConfig::MediaBrowser(config)).unwrap();
    let catalog = src.as_catalog().unwrap();
    let home = catalog.home().unwrap();
    let names: Vec<_> = home.libraries.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Movies", "Playlists"]);
    let lists = catalog
        .items(&CatalogQuery::children(&home.libraries[1]))
        .unwrap();
    let names: Vec<_> = lists.items.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Songs", "Road trip"], "music playlists too");
    let videos = catalog
        .items(&CatalogQuery::children(&lists.items[1]))
        .unwrap();
    let ids: Vec<_> = videos.items.iter().map(|v| v.id.as_str()).collect();
    assert_eq!(ids, ["e1", "m1"], "in the server's order");
    let asked = asked.lock().unwrap();
    assert!(
        asked[0].contains("IncludeItemTypes=Movie,Episode,Video,MusicVideo,Trailer")
            && !asked[0].contains("SortBy"),
        "{asked:?}"
    );
}
