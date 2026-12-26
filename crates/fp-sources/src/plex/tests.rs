//! Renewal across the account and server boundaries, without live credentials.

use super::*;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::Ed25519KeyPair;
use serde_json::json;

use crate::test_server::{TestServer, resp};

#[test]
fn the_account_picture_comes_from_plex_tv() {
    let token = format!("account-{}", std::process::id());
    let expected = token.clone();
    let account = TestServer::start(move |r| match r.path() {
        "/user" => {
            assert_eq!(r.header("X-Plex-Token"), Some(expected.as_str()));
            let base = r.header("Host").unwrap_or_default().to_string();
            let body = json!({"title": "Sam", "thumb": format!("http://{base}/avatar?c=1")});
            resp(
                200,
                serde_json::to_vec(&body).unwrap(),
                &[("Content-Type", "application/json")],
            )
        }
        "/avatar" => resp(200, b"picture".to_vec(), &[("Content-Type", "image/png")]),
        _ => resp(404, Vec::new(), &[]),
    });
    let api = PlexAuthClient::with_test_endpoint(&account.base).unwrap();
    let creds = PlexCredentials::manual(token, "client".into());
    assert_eq!(
        api.account_picture(&creds).unwrap(),
        Some(b"picture".to_vec())
    );
}

#[test]
fn plex_home_members_are_listed_and_switched_to_with_their_pin() {
    let mine = format!("account-{}", std::process::id());
    let theirs = format!("member-{}", std::process::id());
    let pin = (std::process::id() % 10_000).to_string();
    let (mine2, theirs2, pin2) = (mine.clone(), theirs.clone(), pin.clone());
    let account = TestServer::start(move |r| {
        assert_eq!(r.header("X-Plex-Token"), Some(mine2.as_str()));
        let body = match r.url.as_str() {
            // Bea linked her own account, in the Home of Sam's.
            "/user" => r#"{"id":22,"title":"Bea"}"#.to_string(),
            "/home/users" => r#"<?xml version="1.0" encoding="UTF-8"?>
<MediaContainer friendlyName="myPlex" size="3">
<User id="1" uuid="a" admin="1" guest="0" restricted="0" protected="1" title="Sam" username="sam"/>
<User id="22" uuid="b" admin="0" guest="0" restricted="1" protected="0" title="Bea &amp; Co" username=""/>
<User id="3" uuid="c" admin="0" guest="0" restricted="1" protected="1" title="Kai" username=""/>
</MediaContainer>"#
                .to_string(),
            p if p == format!("/home/users/3/switch?pin={pin2}") => {
                format!(r#"<user id="3" title="Kai" authenticationToken="{theirs2}"/>"#)
            }
            _ => return resp(401, Vec::new(), &[]),
        };
        resp(
            200,
            body.into_bytes(),
            &[("Content-Type", "application/xml")],
        )
    });
    let api = PlexAuthClient::with_test_endpoint(&account.base).unwrap();
    let creds = PlexCredentials::manual(mine, "client".into());
    let users = api.home_users(&creds).unwrap();
    assert_eq!(users.len(), 3);
    assert!(users[0].protected);
    assert_eq!(
        users.iter().map(|u| u.own).collect::<Vec<_>>(),
        [false, true, false],
        "the account linked, not the Home's owner"
    );
    assert_eq!(
        (users[1].id.as_str(), users[1].name.as_str()),
        ("22", "Bea & Co")
    );
    let kai = api.switch_home_user(&creds, "3", &pin).unwrap();
    assert_eq!(kai.access_token, theirs);
    assert_eq!(kai.client_identifier, "client");
    assert!(matches!(
        api.switch_home_user(&creds, "3", "0"),
        Err(Error::Auth(_))
    ));
    assert!(api.switch_home_user(&creds, "../x", "").is_err());
}

#[test]
fn rejected_saved_credentials_renew_at_handshake_or_on_a_later_request() {
    for reject_at_handshake in [true, false] {
        let server = TestServer::start(move |r| {
            let token = r.header("X-Plex-Token");
            let body = match r.path() {
                "/identity" => json!({"MediaContainer":{"machineIdentifier":"machine"}}),
                "/" | "/library/sections" if token == Some("server-old") && reject_at_handshake => {
                    return resp(401, Vec::new(), &[]);
                }
                "/" => json!({"MediaContainer":{}}),
                "/library/sections" => json!({"MediaContainer":{"Directory":[]}}),
                "/library/metadata/100" if token == Some("server-new") => {
                    json!({"MediaContainer":{"Metadata":[{"ratingKey":"100","type":"movie","title":"Film"}]}})
                }
                _ => return resp(401, Vec::new(), &[]),
            };
            resp(
                200,
                serde_json::to_vec(&body).unwrap(),
                &[("Content-Type", "application/json")],
            )
        });
        let base = server.base.clone();
        let account = TestServer::start(move |r| {
            let body = match r.path() {
                "/auth/nonce" => json!({"nonce":"nonce"}),
                "/auth/token" => json!({"auth_token":"account-new"}),
                "/resources" => {
                    assert_eq!(r.header("X-Plex-Token"), Some("account-new"));
                    json!([{"name":"Plex","provides":"server","clientIdentifier":"machine","accessToken":"server-new",
                        "connections":[{"uri":base,"local":true,"relay":false}]}])
                }
                _ => return resp(404, Vec::new(), &[]),
            };
            resp(
                200,
                serde_json::to_vec(&body).unwrap(),
                &[("Content-Type", "application/json")],
            )
        });
        let api = PlexAuthClient::with_test_endpoint(&account.base).unwrap();
        let private = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let auth = serde_json::from_value::<PlexCredentials>(json!({
            "access_token":"account-old", "client_identifier":"saved-client",
            "device_key":{"id":"saved-key", "pkcs8":URL_SAFE_NO_PAD.encode(private.as_ref())},
            "expires_at":4_000_000_000_u64,
        }))
        .unwrap();
        let config = PlexConfig {
            id: "source".into(),
            name: "Plex".into(),
            url: server.base.clone(),
            machine_identifier: "machine".into(),
            access_token: "server-old".into(),
            connections: Vec::new(),
            auth: Some(auth),
            insecure_tls: false,
            parallel_downloads: false,
            folders_library: false,
            max_height: None,
            local_only: false,
            allow_relay: true,
        };
        let mut source = PlexSource::new(&config).unwrap();
        source.auth_api = api;
        source.probe().unwrap();
        assert_eq!(source.item("100").unwrap().name, "Film");
        assert_eq!(account.count(|r| r.path() == "/auth/token"), 1);
        let Some(SourceConfig::Plex(updated)) = source.updated_config() else {
            panic!("renewed credentials must be persisted");
        };
        assert_eq!(updated.id, config.id);
        assert_eq!(updated.access_token, "server-new");
        assert_eq!(updated.auth.unwrap().access_token, "account-new");
        assert!(source.updated_config().is_none());
        assert!(
            server
                .requests()
                .iter()
                .all(|r| r.header("X-Plex-Token") != Some("account-new"))
        );
    }
}

#[test]
fn actors_are_found_once_and_open_what_they_are_in() {
    use crate::catalog::{Catalog, CatalogKind, CatalogQuery};

    let server = TestServer::start(|r| {
        let actor = |id: u32, name: &str, library: &str, thumb: &str| json!({"id": id, "tag": name, "librarySectionTitle": library, "thumb": thumb});
        let body = match r.path() {
            "/identity" => json!({"MediaContainer":{"machineIdentifier":"machine"}}),
            "/hubs/search" => json!({"MediaContainer":{"Hub":[
                {"type":"actor","Directory":[
                    actor(7, "Ana Rivera", "Films", "https://metadata-static.plex.tv/ana.jpg"),
                    actor(9, "Ana Costa", "Films", "/:/resources/actor-icon.png?t=1"),
                    actor(7, "Ana Rivera", "Shows", "https://metadata-static.plex.tv/ana.jpg"),
                ]},
                {"type":"movie","Metadata":[{"ratingKey":"1","type":"movie","title":"Ana"}]},
            ]}}),
            "/library/all" => json!({"MediaContainer":{"totalSize":2,"offset":0,"Metadata":[
                {"ratingKey":"1","type":"movie","title":"Ana"},
                {"ratingKey":"2","type":"episode","title":"Pilot"},
            ]}}),
            _ => json!({"MediaContainer":{}}),
        };
        resp(
            200,
            serde_json::to_vec(&body).unwrap(),
            &[("Content-Type", "application/json")],
        )
    });
    let source = PlexSource::new(&PlexConfig {
        id: "source".into(),
        name: "Plex".into(),
        url: server.base.clone(),
        machine_identifier: "machine".into(),
        access_token: std::process::id().to_string(),
        connections: Vec::new(),
        auth: None,
        insecure_tls: false,
        parallel_downloads: false,
        folders_library: false,
        max_height: None,
        local_only: false,
        allow_relay: false,
    })
    .unwrap();

    let found = source.search("ana", 10).unwrap();
    let rows: Vec<&str> = found.iter().map(|(row, _)| *row).collect();
    assert_eq!(rows, ["Movies", "People"]);
    let people = &found[1].1;
    let names: Vec<&str> = people.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Ana Rivera", "Ana Costa"]);
    assert!(people.iter().all(|p| p.kind == CatalogKind::Person));
    assert!(people[0].poster.is_some() && people[1].poster.is_none());

    let page = source.items(&CatalogQuery::children(&people[0])).unwrap();
    assert_eq!(page.total, 2);
    let requests = server.requests();
    let asked = &requests.last().unwrap().url;
    assert!(asked.contains("actor=7"), "{asked}");
    assert!(!asked.contains("&type="), "{asked}");
}

#[test]
fn a_listed_remote_address_has_to_be_encrypted() {
    let listed = |uri: &str| PlexConnection {
        uri: uri.into(),
        address: None,
        port: None,
        local: false,
        relay: false,
        protocol: uri.split(':').next().unwrap().into(),
    };
    let config = |url: &str, connections: Vec<PlexConnection>| PlexConfig {
        id: "source".into(),
        name: "Plex".into(),
        url: url.into(),
        machine_identifier: "machine".into(),
        access_token: "secret".into(),
        connections,
        auth: None,
        insecure_tls: false,
        parallel_downloads: false,
        folders_library: false,
        max_height: None,
        local_only: false,
        allow_relay: false,
    };
    let tried =
        |c: &PlexConfig| -> Vec<String> { connections(c).into_iter().map(|c| c.uri).collect() };
    let https = "https://1-2-3-4.abc.plex.direct:32400";
    for (plain, kept) in [
        ("http://203.0.113.5:32400", false),
        ("http://[2001:db8::5]:32400", false),
        ("http://plex.example.com:32400", false),
        ("http://192.168.1.5:32400", true),
        ("http://[fd00::5]:32400", true),
        ("http://nas.local:32400", true),
        ("http://nas:32400", true),
    ] {
        let c = config(https, vec![listed(https), listed(plain)]);
        assert_eq!(tried(&c).contains(&plain.to_string()), kept, "{plain}");
        assert!(tried(&c).contains(&https.to_string()));
    }
    // A saved address is held to the same rule on a linked source.
    let plain = "http://203.0.113.5:32400";
    let c = config(plain, vec![listed(https), listed(plain)]);
    assert_eq!(tried(&c), [https]);
    let c = config(plain, vec![listed(https)]);
    assert_eq!(tried(&c), [https]);
    // An address typed for an access token is the one they chose.
    let c = config(plain, Vec::new());
    assert_eq!(tried(&c), [plain]);
    // A linked source's list can come back empty: that doesn't make it typed.
    let mut c = config(plain, Vec::new());
    c.auth = Some(PlexCredentials::manual("account".into(), "client".into()));
    assert!(tried(&c).is_empty());
}

#[test]
fn a_server_that_stays_down_is_only_asked_once_in_a_while() {
    let down = Arc::new(AtomicBool::new(true));
    let is_down = down.clone();
    let server = TestServer::start(move |r| {
        if is_down.load(Ordering::Acquire) {
            return resp(503, Vec::new(), &[]);
        }
        let body = match r.path() {
            "/identity" => json!({"MediaContainer":{"machineIdentifier":"machine"}}),
            "/" | "/library/sections" => json!({"MediaContainer":{"Directory":[]}}),
            _ => return resp(404, Vec::new(), &[]),
        };
        resp(
            200,
            serde_json::to_vec(&body).unwrap(),
            &[("Content-Type", "application/json")],
        )
    });
    let source = PlexSource::new(&PlexConfig {
        id: "source".into(),
        name: "Plex".into(),
        url: server.base.clone(),
        machine_identifier: "machine".into(),
        access_token: "token".into(),
        connections: Vec::new(),
        auth: None,
        insecure_tls: false,
        parallel_downloads: false,
        folders_library: false,
        max_height: None,
        local_only: false,
        allow_relay: false,
    })
    .unwrap();
    let picture = "plex://source/source/machine/image/resource?path=%2Fa.jpg";
    assert!(source.picture_request(picture).is_none());
    let asked = server.requests().len();
    assert!(asked > 0);
    for _ in 0..20 {
        assert!(source.picture_request(picture).is_none());
        let error = source.open(picture).err().unwrap();
        assert!(
            !matches!(error, Error::NotFound(_)),
            "a server that is down hasn't deleted anything: {error}"
        );
    }
    assert_eq!(server.requests().len(), asked, "not asked again so soon");

    // Once that has passed, and the server is back, it connects.
    down.store(false, Ordering::Release);
    *lock(&source.unreachable) = None;
    assert!(source.probe().is_ok());
}

#[test]
fn deletion_respects_allow_media_deletion_and_invalidates_metadata_cache() {
    use std::sync::atomic::AtomicUsize;

    let deleted = Arc::new(AtomicUsize::new(0));
    for (allow_val, expect_allowed) in [
        (Some(json!(true)), true),
        (Some(json!(1)), true),
        (Some(json!(false)), false),
        (Some(json!(0)), false),
        (None, false),
    ] {
        let deleted_clone = deleted.clone();
        let allow_val = allow_val.clone();
        let server = TestServer::start(move |r| match (r.method.as_str(), r.path()) {
            ("GET", "/identity") => resp(
                200,
                serde_json::to_vec(&json!({"MediaContainer":{"machineIdentifier":"machine"}}))
                    .unwrap(),
                &[("Content-Type", "application/json")],
            ),
            ("GET", "/") => {
                let mut container = serde_json::Map::new();
                if let Some(v) = allow_val.clone() {
                    container.insert("allowMediaDeletion".into(), v);
                }
                resp(
                    200,
                    serde_json::to_vec(&json!({"MediaContainer": container})).unwrap(),
                    &[("Content-Type", "application/json")],
                )
            }
            ("GET", "/library/metadata/100") => resp(
                200,
                serde_json::to_vec(&json!({
                    "MediaContainer": {
                        "Metadata": [
                            {"ratingKey": "100", "type": "movie", "title": "Film"}
                        ]
                    }
                }))
                .unwrap(),
                &[("Content-Type", "application/json")],
            ),
            ("GET", "/library/metadata/200") => resp(
                200,
                serde_json::to_vec(&json!({
                    "MediaContainer": {
                        "Metadata": [
                            {"ratingKey": "200", "type": "show", "title": "Series"}
                        ]
                    }
                }))
                .unwrap(),
                &[("Content-Type", "application/json")],
            ),
            ("DELETE", "/library/metadata/100" | "/library/metadata/200") => {
                deleted_clone.fetch_add(1, Ordering::Relaxed);
                resp(200, Vec::new(), &[])
            }
            _ => resp(404, Vec::new(), &[]),
        });
        let source = PlexSource::new(&PlexConfig {
            id: "source".into(),
            name: "Plex".into(),
            url: server.base.clone(),
            machine_identifier: "machine".into(),
            access_token: "token".into(),
            connections: Vec::new(),
            auth: None,
            insecure_tls: false,
            parallel_downloads: false,
            folders_library: false,
            max_height: None,
            local_only: false,
            allow_relay: false,
        })
        .unwrap();
        let loc = "plex://source/source/machine/item/100";
        assert!(source.can_delete());
        assert_eq!(source.delete_allowed(loc), None);
        assert_eq!(source.ask_delete_allowed(loc).unwrap(), expect_allowed);
        assert_eq!(source.delete_allowed(loc), Some(expect_allowed));
        let item = source.item("100").unwrap();
        assert_eq!(item.can_delete, expect_allowed);

        let before = deleted.load(Ordering::Relaxed);
        let series = "plex://source/source/machine/item/200";
        assert!(!source.ask_delete_allowed(series).unwrap());
        assert!(matches!(
            source.delete(series),
            Err(Error::InvalidLocation { .. })
        ));
        assert_eq!(
            deleted.load(Ordering::Relaxed),
            before,
            "a series is never deleted"
        );

        if expect_allowed {
            let before = deleted.load(Ordering::Relaxed);
            source.delete(loc).unwrap();
            assert_eq!(deleted.load(Ordering::Relaxed), before + 1);
            assert!(
                !lock(&source.metadata).contains_key("100"),
                "metadata cache cleared after delete"
            );
        } else {
            assert!(matches!(source.delete(loc), Err(Error::Auth(_))));
        }
        assert!(matches!(
            source.delete("plex://source/source/machine/section/1"),
            Err(Error::InvalidLocation { .. })
        ));
    }
}

#[test]
fn downloads_follow_allow_sync_and_ask_for_the_part_as_a_download() {
    for allow_sync in [true, false] {
        let server = TestServer::start(move |r| {
            let json_resp = |v: Value| {
                resp(
                    200,
                    serde_json::to_vec(&v).unwrap(),
                    &[("Content-Type", "application/json")],
                )
            };
            let part = |id: u32| {
                json!({"id": id, "key": format!("/library/parts/{id}/1/file.mkv"),
                                         "file": format!("/media/Film {id}.mkv")})
            };
            match r.path() {
                "/identity" => json_resp(json!({"MediaContainer":{"machineIdentifier":"machine"}})),
                "/" => json_resp(json!({"MediaContainer":{"allowSync": allow_sync}})),
                "/library/metadata/100" => json_resp(json!({"MediaContainer":{"Metadata":[
                    {"ratingKey":"100","type":"movie","title":"Film",
                     "Media":[{"id": 1, "height": 1080, "Part":[part(7)]}]}]}})),
                "/library/metadata/200" => json_resp(json!({"MediaContainer":{"Metadata":[
                    {"ratingKey":"200","type":"movie","title":"Two parts",
                     "Media":[{"id": 2, "height": 1080, "Part":[part(8), part(9)]}]}]}})),
                "/library/parts/7/1/file.mkv" => {
                    assert!(r.url.contains("download=1"), "{}", r.url);
                    crate::test_server::serve_bytes(r, b"film bytes", true)
                }
                _ => resp(404, Vec::new(), &[]),
            }
        });
        let source = PlexSource::new(&PlexConfig {
            id: "source".into(),
            name: "Plex".into(),
            url: server.base.clone(),
            machine_identifier: "machine".into(),
            access_token: "token".into(),
            connections: Vec::new(),
            auth: None,
            insecure_tls: false,
            parallel_downloads: false,
            folders_library: false,
            max_height: None,
            local_only: false,
            allow_relay: false,
        })
        .unwrap();
        let film = "plex://source/source/machine/item/100";
        assert_eq!(source.download_allowed(film), None, "not asked yet");
        assert_eq!(source.ask_download_allowed(film).unwrap(), allow_sync);
        assert_eq!(source.download_allowed(film), Some(allow_sync));
        let video = Entry::new("Film", film, fp_core::source::EntryKind::Video);
        if allow_sync {
            let file = source.open_download(&video).unwrap();
            assert_eq!(file.name, "Film 7.mkv");
            let mut bytes = [0; 32];
            let n = file.reader.read_at(0, &mut bytes).unwrap();
            assert_eq!(&bytes[..n], b"film bytes");
            let parts = Entry::new(
                "Two parts",
                "plex://source/source/machine/item/200",
                fp_core::source::EntryKind::Video,
            );
            assert!(matches!(
                source.open_download(&parts),
                Err(Error::Unsupported(_))
            ));
        } else {
            assert!(matches!(source.open_download(&video), Err(Error::Auth(_))));
            assert_eq!(server.count(|r| r.path().starts_with("/library/parts/")), 0);
        }
    }
}

#[test]
fn display_location_is_the_servers_address_then_the_items() {
    let config = |id: &str| PlexConfig {
        id: id.into(),
        name: "Plex".into(),
        url: "https://plex.local:32400".into(),
        machine_identifier: "machine".into(),
        access_token: "secret".into(),
        connections: Vec::new(),
        auth: None,
        insecure_tls: false,
        parallel_downloads: false,
        folders_library: false,
        max_height: None,
        local_only: false,
        allow_relay: false,
    };
    let s = PlexSource::new(&config("source")).unwrap();
    let other = PlexSource::new(&config("other")).unwrap();
    assert_eq!(
        s.display_location(None).as_deref(),
        Some("https://plex.local:32400")
    );
    let item = s.location("metadata", "42", Some("7"));
    assert_eq!(
        s.display_location(Some(&item)).as_deref(),
        Some("https://plex.local:32400 · 42")
    );
    assert_eq!(other.display_location(Some(&item)), None);
    assert!(!s.display_location(Some(&item)).unwrap().contains("secret"));
}

#[test]
fn a_letter_starts_after_the_items_plex_counts_before_it() {
    use crate::catalog::{Catalog, CatalogFilter, CatalogQuery, CatalogSort};

    let server = TestServer::start(|r| {
        let count = |title: &str, size: u32| json!({"title": title, "size": size});
        let body = match r.path() {
            "/identity" => json!({"MediaContainer":{"machineIdentifier":"machine"}}),
            "/library/sections/4/firstCharacter" => {
                assert!(r.url.contains("unwatched=1"), "{}", r.url);
                json!({"MediaContainer":{"Directory":[
                    count("#", 7), count("A", 26), count("E", 3), count("T", 2), count("Ω", 1),
                ]}})
            }
            _ => json!({"MediaContainer":{}}),
        };
        resp(
            200,
            serde_json::to_vec(&body).unwrap(),
            &[("Content-Type", "application/json")],
        )
    });
    let source = PlexSource::new(&PlexConfig {
        id: "source".into(),
        name: "Plex".into(),
        url: server.base.clone(),
        machine_identifier: "machine".into(),
        access_token: std::process::id().to_string(),
        connections: Vec::new(),
        auth: None,
        insecure_tls: false,
        parallel_downloads: false,
        folders_library: false,
        max_height: None,
        local_only: false,
        allow_relay: false,
    })
    .unwrap();
    let mut query = CatalogQuery {
        parent: Some("section:4".into()),
        filter: CatalogFilter::Unplayed,
        start: 60,
        ..CatalogQuery::default()
    };
    assert!(source.has_letters(&query));
    for (letter, at) in [('#', 0), ('A', 7), ('C', 33), ('T', 36), ('Z', 38)] {
        assert_eq!(source.letter_start(&query, letter).unwrap(), at, "{letter}");
    }
    query.descending = true;
    for (letter, at) in [('Z', 1), ('T', 1), ('E', 3), ('#', 32)] {
        assert_eq!(source.letter_start(&query, letter).unwrap(), at, "{letter}");
    }
    query.sort = CatalogSort::Added;
    assert!(!source.has_letters(&query));
    // An actor's films are in no one library.
    assert!(!source.has_letters(&CatalogQuery::default()));
}
