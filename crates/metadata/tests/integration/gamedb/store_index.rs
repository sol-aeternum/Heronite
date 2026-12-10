//! Wire fixtures for the optional GameDB native store index.

use super::*;

const MANIFEST: &str = "/gamedb/store-index/v1/manifest.json";
const STEAM_SHARD: &str = "/gamedb/store-index/v1/steam/26.json";
const GOG_SHARD: &str = "/gamedb/store-index/v1/gog/26.json";
const PREFIX: &str = "/gamedb/store-index/v1/";

fn manifest() -> serde_json::Value {
    json!({
        "schema_version": 1, "shards_per_store": 256,
        "shard_algorithm": "uid-sha256-first-byte-hex", "partial": false,
        "stores": {
            "steam": { "external_game_source_id": 1, "uid_count": 100 },
            "gog": { "external_game_source_id": 5, "uid_count": 50 }
        }
    })
}

fn gog_args(uid: &str, title: &str) -> MetadataApplyArgs {
    MetadataApplyArgs { app_name: uid.into(), runner: "gog".into(), steam_app_id: None, ..args(uid, title) }
}

fn gog_game(id: u64, uid: &str) -> Resp {
    Resp::json(json!({
        "id": id, "name": "Another catalogue title", "platforms": [6], "release_dates": [{"y": 2004}],
        "external_games": [{"uid": uid, "external_game_source": {"id": 5}}]
    }))
}

fn enabled(paths: &DataPaths, server: &Server) -> MetadataService {
    let svc = MetadataService::with_endpoints(paths.clone(), server.endpoints());
    svc.set_source_enabled("gamedb", true).unwrap();
    svc
}

fn assert_match(svc: &MetadataService, game: &MetadataApplyArgs, id: &str, how: MatchedBy, year: &str) {
    let p = svc.preview_game_metadata(game).unwrap();
    let c = p.candidates.iter().find(|c| c.source == "gamedb").expect("expected GameDB candidate");
    assert_eq!(c.match_id.as_deref(), Some(id), "{game:?}");
    assert_eq!(c.matched_by, Some(how), "{game:?}");
    assert!(how.is_sure());
    assert_eq!(p.proposed.release_date.as_deref(), Some(year));
    assert!(p.review.is_none(), "verified store ID needs no title review");
}

fn count_path(server: &Server, path: &str) -> usize {
    server.count(|r| r.method == "GET" && r.path() == path)
}

fn assert_no_buckets(server: &Server) {
    assert_eq!(server.count(|r| r.path().starts_with("/gamedb/buckets/")), 0);
}

#[test]
fn native_index_ignores_unrelated_titles_and_reuses_only_the_touched_store_shards() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let server = Server::start(|req| match req.path() {
        MANIFEST => Resp::json(manifest()),
        // All three Steam IDs share SHA-256 first byte 26.
        STEAM_SHARD => Resp::json(json!({"400":[71,71], "635":[72], "1192":[73]})),
        // Same shard and numeric UID, but a distinct store and record.
        GOG_SHARD => Resp::json(json!({"400":[74]})),
        "/gamedb/store-index/v1/gog/78.json" => Resp::json(json!({"1207664643":[75]})),
        "/gamedb/games/71.json" => native_game(71, "Portal", "400", 2007),
        "/gamedb/games/72.json" => native_game(72, "Different name", "635", 2018),
        "/gamedb/games/73.json" => native_game(73, "Third renamed game", "1192", 2022),
        "/gamedb/games/74.json" => gog_game(74, "400"),
        "/gamedb/games/75.json" => gog_game(75, "1207664643"),
        _ => respond(req),
    });
    let svc = enabled(&paths, &server);
    let first = args("000400", "Old library label");
    assert_match(&svc, &first, "71", MatchedBy::SteamId, "2007");
    assert_match(&svc, &args("635", "Unrelated label"), "72", MatchedBy::SteamId, "2018");
    assert_match(&svc, &gog_args("400", "Same UID, different store"), "74", MatchedBy::Game, "2004");
    assert_match(&svc, &gog_args("1207664643", "Renamed GOG game"), "75", MatchedBy::Game, "2004");
    assert_eq!(count_path(&server, MANIFEST), 1);
    assert_eq!(count_path(&server, STEAM_SHARD), 1);
    assert_eq!(count_path(&server, GOG_SHARD), 1);
    assert_eq!(count_path(&server, "/gamedb/store-index/v1/gog/78.json"), 1);
    assert_eq!(server.count(|r| r.path().starts_with(PREFIX)), 4, "only touched shards are requested");
    assert_eq!(count_path(&server, "/gamedb/platforms/all.json"), 1);
    assert_eq!(server.count(|r| r.path().starts_with("/gamedb/games/")), 4, "deduplicate game IDs");
    assert_eq!(count_path(&server, "/gamedb/games/71.json"), 1);
    assert_no_buckets(&server);
    assert_eq!(server.count(|_| true), 9);

    let count = server.count(|_| true);
    let restart = MetadataService::with_endpoints(paths, server.endpoints());
    assert_match(&restart, &first, "71", MatchedBy::SteamId, "2007");
    assert_eq!(server.count(|_| true), count, "replay a warm native decision without any network");
    assert_match(&restart, &args("1192", "New undiscovered label"), "73", MatchedBy::SteamId, "2022");
    assert_eq!(server.count(|_| true), count + 1, "reuse discovery files across restart for another UID");
    assert_eq!(count_path(&server, "/gamedb/games/73.json"), 1);
    assert_no_buckets(&server);
}

#[test]
fn complete_index_checks_wrong_source_wrong_uid_and_unlinked_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let server = Server::start(|req| match req.path() {
        MANIFEST => Resp::json(manifest()),
        STEAM_SHARD => Resp::json(json!({"400":[71,72,73,74,71]})),
        "/gamedb/games/71.json" => native_game(71, "Renamed game", "400", 2007),
        "/gamedb/games/72.json" => gog_game(72, "400"),
        "/gamedb/games/73.json" => native_game(73, "Other Steam product", "401", 2008),
        "/gamedb/games/74.json" => Resp::json(json!({"id":74,"name":"No native links"})),
        _ => respond(req),
    });
    assert_match(&enabled(&paths, &server), &args("400", "Another local spelling"), "71", MatchedBy::SteamId, "2007");
    for id in 71..=74 {
        assert_eq!(count_path(&server, &format!("/gamedb/games/{id}.json")), 1, "candidate {id}");
    }
    assert_no_buckets(&server);
    assert_eq!(count_path(&server, MANIFEST), 1);
    assert_eq!(count_path(&server, STEAM_SHARD), 1);
    assert_eq!(count_path(&server, "/gamedb/platforms/all.json"), 1);
}

#[test]
fn index_ambiguity_cannot_be_resolved_by_a_better_title_but_manual_pick_is_available() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let server = Server::start(|req| match req.path() {
        MANIFEST => Resp::json(manifest()),
        STEAM_SHARD => Resp::json(json!({"400":[71,72]})),
        "/gamedb/games/71.json" => native_game(71, "Portal", "400", 2007),
        "/gamedb/games/72.json" => native_game(72, "A different title", "400", 2017),
        "/gamedb/buckets/po.json" => Resp::json(json!({"71":{"name":"Portal"}})),
        _ => respond(req),
    });
    let svc = enabled(&paths, &server);
    let mut a = args("400", "Portal");
    let p = svc.preview_game_metadata(&a).unwrap();
    assert!(p.candidates.is_empty() && p.proposed.release_date.is_none());
    assert_eq!(count_path(&server, "/gamedb/games/71.json"), 1);
    assert_eq!(count_path(&server, "/gamedb/games/72.json"), 1);
    assert_no_buckets(&server);
    let search = svc.search_sources("Portal", Some(&["gamedb".into()]));
    assert!(search.choices.iter().flat_map(|c| &c.hits).any(|h| h.id.as_deref() == Some("71")));
    a.pins = Some(IndexMap::from([("gamedb".into(), Some("71".into()))]));
    assert_match(&svc, &a, "71", MatchedBy::SourceId, "2007");
    assert_eq!(count_path(&server, MANIFEST), 1);
    assert_eq!(count_path(&server, STEAM_SHARD), 1);
}

#[test]
fn partial_or_over_limit_candidate_sets_never_select_titles_or_poison_match_cache() {
    let cases = [
        ("missing sibling", json!([71, 72]), 404, 2),
        ("unavailable sibling", json!([71, 72]), 503, 2),
        ("stale detail id sibling", json!([71, 72]), 200, 2),
        ("zero candidate", json!([71, 0]), 404, 0),
        ("malformed candidate", json!([71, "72"]), 404, 0),
        ("over limit", json!((71..96).collect::<Vec<_>>()), 404, 0),
    ];
    for (label, list, sibling, expected_details) in cases {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let server = Server::start(move |req| match req.path() {
            MANIFEST => Resp::json(manifest()),
            STEAM_SHARD => Resp::json(json!({"400":list})),
            "/gamedb/games/71.json" => native_game(71, "Portal", "400", 2007),
            "/gamedb/games/72.json" if sibling == 200 => native_game(999, "Wrong ID", "400", 2016),
            "/gamedb/games/72.json" => Resp::status(sibling),
            "/gamedb/buckets/po.json" => Resp::json(json!({"71":{"name":"Portal"}})),
            _ => respond(req),
        });
        let svc = enabled(&paths, &server);
        let p = svc.preview_game_metadata(&args("400", "Portal")).unwrap();
        assert!(p.candidates.is_empty() && p.proposed.release_date.is_none(), "{label}");
        assert_eq!(p.sources.iter().find(|s| s.source == "gamedb").unwrap().answer, SourceAnswer::Unreachable, "{label}");
        assert!(!paths.source_cache_dir("gamedb").join("v1/matches-v2/steam-400.json").exists(), "{label}");
        assert_eq!(server.count(|r| r.path().starts_with("/gamedb/games/")), expected_details, "{label}");
        assert_eq!(count_path(&server, MANIFEST), 1, "{label}");
        assert_eq!(count_path(&server, STEAM_SHARD), 1, "{label}");
    }
}

enum Payload {
    Missing,
    Json(serde_json::Value),
    Html,
    Malformed,
    Raw(&'static str),
}

impl Payload {
    fn response(&self) -> Resp {
        match self {
            Self::Missing => Resp::status(404),
            Self::Json(value) => Resp::json(value),
            Self::Html => Resp::html("<html>GameDB route unavailable</html>"),
            Self::Malformed => Resp::raw_json("{broken".into()),
            Self::Raw(raw) => Resp::raw_json((*raw).into()),
        }
    }
}

fn invalid_manifests() -> Vec<(&'static str, Payload)> {
    let mut partial = manifest();
    partial["partial"] = json!(true);
    let mut unknown = manifest();
    unknown["schema_version"] = json!(2);
    let mut wrong_shards = manifest();
    wrong_shards["shards_per_store"] = json!(128);
    let mut wrong_algo = manifest();
    wrong_algo["shard_algorithm"] = json!("modulo");
    let mut no_coverage = manifest();
    no_coverage["stores"]["steam"]["uid_count"] = json!(0);
    let mut wrong_source = manifest();
    wrong_source["stores"]["steam"]["external_game_source_id"] = json!(5);

    let mut no_partial = manifest();
    no_partial.as_object_mut().unwrap().remove("partial");
    let mut no_stores = manifest();
    no_stores.as_object_mut().unwrap().remove("stores");
    let mut empty_stores = manifest();
    empty_stores["stores"] = json!({});
    let mut missing_store = manifest();
    missing_store["stores"].as_object_mut().unwrap().remove("steam");
    let mut malformed_store = manifest();
    malformed_store["stores"]["steam"] = json!({"external_game_source_id":1,"uid_count":"100"});
    vec![
        ("missing", Payload::Missing),
        ("partial", Payload::Json(partial)),
        ("missing partial", Payload::Json(no_partial)),
        ("missing stores", Payload::Json(no_stores)),
        ("empty stores", Payload::Json(empty_stores)),
        ("missing requested store", Payload::Json(missing_store)),
        ("malformed requested store", Payload::Json(malformed_store)),
        ("unknown version", Payload::Json(unknown)),
        ("wrong shard count", Payload::Json(wrong_shards)),
        ("wrong hash algorithm", Payload::Json(wrong_algo)),
        ("zero coverage", Payload::Json(no_coverage)),
        ("wrong source", Payload::Json(wrong_source)),
        ("HTML 200", Payload::Html),
        ("malformed JSON 200", Payload::Malformed),
    ]
}

#[test]
fn missing_or_unsupported_manifests_allow_legacy_title_recovery_without_host_cooldown() {
    let encoded: String = url::form_urlencoded::byte_serialize("포털".as_bytes()).collect();
    let locale_path = format!("/gamedb/buckets/localized/ko-kr/{encoded}.json");
    for (label, payload) in invalid_manifests() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let expected = locale_path.clone();
        let server = Server::start(move |req| match req.path() {
            MANIFEST => payload.response(),
            // A seemingly verified singleton must not be used under an
            // incomplete manifest, even if the detail lists this native ID.
            STEAM_SHARD => Resp::json(json!({"400":[99]})),
            "/gamedb/games/99.json" => native_game(99, "Different catalogue entry", "400", 2023),
            "/gamedb/buckets/po.json" => Resp::json(json!({"71":{"name":"Portal"}})),
            path if path == expected => Resp::json(json!({"71":{"name":"포털"}})),
            "/gamedb/games/71.json" => native_game(71, "Portal", "400", 2007),
            _ => respond(req),
        });
        let svc = enabled(&paths, &server);
        assert_match(&svc, &args("400", "Portal"), "71", MatchedBy::SteamId, "2007");
        assert_match(&svc, &args("400", "포털"), "71", MatchedBy::SteamId, "2007");
        assert_eq!(count_path(&server, &locale_path), 1, "{label}");
        // With a divergent title, recovery must also consult the cached
        // authoritative store title, not the unusable index.
        json_store::write(&paths.steam_details("400", "english"), &json!({"steamAppId":"400","name":"Portal"})).unwrap();
        assert_match(&svc, &args("400", "Renamed library label"), "71", MatchedBy::SteamId, "2007");
        assert_eq!(count_path(&server, "/gamedb/games/99.json"), 0, "{label}");
        assert_eq!(count_path(&server, MANIFEST), 1, "{label}");
        assert_eq!(count_path(&server, STEAM_SHARD), 0, "{label}");
        assert_eq!(count_path(&server, "/gamedb/buckets/po.json"), 1, "{label}");
        assert_eq!(count_path(&server, "/gamedb/games/71.json"), 1, "{label}");
    }
}

#[test]
fn partial_manifest_singleton_cannot_hide_competing_native_title_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let mut partial = manifest();
    partial["partial"] = json!(true);
    let server = Server::start(move |req| match req.path() {
        MANIFEST => Resp::json(&partial),
        STEAM_SHARD => Resp::json(json!({"400":[71]})),
        "/gamedb/buckets/po.json" => Resp::json(json!({"71":{"name":"Portal"},"72":{"name":"Portal"}})),
        "/gamedb/games/71.json" => native_game(71, "Portal", "400", 2007),
        "/gamedb/games/72.json" => native_game(72, "Portal", "400", 2017),
        _ => respond(req),
    });
    let svc = enabled(&paths, &server);
    let p = svc.preview_game_metadata(&args("400", "Portal")).unwrap();
    assert!(p.candidates.is_empty() && p.proposed.release_date.is_none(), "partial index must not establish uniqueness");
    assert_eq!(count_path(&server, STEAM_SHARD), 0);
    assert_eq!(count_path(&server, "/gamedb/buckets/po.json"), 1);
    for id in [71, 72] {
        assert_eq!(count_path(&server, &format!("/gamedb/games/{id}.json")), 1);
    }
}

#[test]
fn store_manifest_coverage_is_independent_and_missing_manifest_probe_is_shared() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let mut data = manifest();
    data["stores"]["steam"]["uid_count"] = json!(0);
    let server = Server::start(move |req| match req.path() {
        MANIFEST => Resp::json(&data),
        GOG_SHARD => Resp::json(json!({"400":[74]})),
        "/gamedb/games/74.json" => gog_game(74, "400"),
        "/gamedb/buckets/po.json" => Resp::json(json!({"71":{"name":"Portal"}})),
        "/gamedb/games/71.json" => native_game(71, "Portal", "400", 2007),
        _ => respond(req),
    });
    let svc = enabled(&paths, &server);
    assert_match(&svc, &args("400", "Portal"), "71", MatchedBy::SteamId, "2007");
    assert_match(&svc, &gog_args("400", "Unrelated local title"), "74", MatchedBy::Game, "2004");
    assert_eq!(count_path(&server, MANIFEST), 1);
    assert_eq!(count_path(&server, STEAM_SHARD), 0);
    assert_eq!(count_path(&server, GOG_SHARD), 1);

    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(respond);
    let svc = enabled(&DataPaths::at(dir.path()), &server);
    // The old server has no manifest; its numeral/title alias and native matches still work.
    assert_match(&svc, &args("33230", "Assassin's Creed 2"), "127", MatchedBy::SteamId, "2009");
    assert_match(&svc, &args("224960", "Tomb Raider"), "912", MatchedBy::SteamId, "1996");
    assert_eq!(count_path(&server, MANIFEST), 1, "missing manifest is not retried for every library title");
    assert_eq!(server.count(|r| r.path().starts_with(PREFIX)), 1);
}

#[test]
fn invalid_or_missing_shards_and_single_stale_pointers_allow_localized_fallback() {
    let encoded: String = url::form_urlencoded::byte_serialize("포털".as_bytes()).collect();
    let locale_path = format!("/gamedb/buckets/localized/ko-kr/{encoded}.json");
    for (label, shard, returned_id) in [
        ("missing shard", Payload::Missing, None),
        ("HTML 200", Payload::Html, None),
        ("malformed JSON 200", Payload::Malformed, None),
        ("malformed unrelated UID", Payload::Json(json!({"400":[99],"635":[0]})), None),
        ("malformed unrelated UID with absent target", Payload::Json(json!({"635":[0]})), None),
        ("misplaced UID", Payload::Json(json!({"1":[99]})), None),
        ("noncanonical UID", Payload::Json(json!({"0400":[99]})), None),
        ("overflow Steam UID", Payload::Json(json!({"4294967296":[99]})), None),
        ("duplicate unrelated UID", Payload::Raw(r#"{"635":[99],"635":[72]}"#), None),
        ("empty target array", Payload::Json(json!({"400":[]})), None),
        ("missing singleton pointer", Payload::Json(json!({"400":[99]})), None),
        ("stale singleton pointer", Payload::Json(json!({"400":[99]})), Some(99)),
        ("wrong returned ID pointer", Payload::Json(json!({"400":[99]})), Some(98)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let expected = locale_path.clone();
        let server = Server::start(move |req| match req.path() {
            MANIFEST => Resp::json(manifest()),
            STEAM_SHARD => shard.response(),
            "/gamedb/games/99.json" if returned_id == Some(99) => native_game(99, "Stale record", "635", 2023),
            "/gamedb/games/99.json" if returned_id == Some(98) => native_game(98, "Wrong record", "400", 2023),
            "/gamedb/games/71.json" => native_game(71, "Portal", "400", 2007),
            path if path == expected => Resp::json(json!({"71":{"name":"포털"}})),
            _ => respond(req),
        });
        assert_match(&enabled(&paths, &server), &args("400", "포털"), "71", MatchedBy::SteamId, "2007");
        assert_eq!(count_path(&server, MANIFEST), 1, "{label}");
        assert_eq!(count_path(&server, STEAM_SHARD), 1, "{label}");
        assert_eq!(count_path(&server, &locale_path), 1, "{label}");
        assert_eq!(count_path(&server, "/gamedb/games/71.json"), 1, "{label}");
        let expected_stale = usize::from(label.ends_with("pointer"));
        assert_eq!(count_path(&server, "/gamedb/games/99.json"), expected_stale, "{label}");
    }
}

#[test]
fn malformed_index_cannot_suppress_alternate_store_title_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    json_store::write(&paths.steam_details("400", "english"), &json!({"steamAppId":"400","name":"Portal"})).unwrap();
    let server = Server::start(|req| match req.path() {
        MANIFEST => Resp::json(manifest()),
        // A misplaced key cannot establish that 400 is absent.
        STEAM_SHARD => Resp::json(json!({"1":[99],"635":[72]})),
        "/gamedb/buckets/po.json" => Resp::json(json!({"71":{"name":"Portal"}})),
        "/gamedb/games/71.json" => native_game(71, "Portal", "400", 2007),
        _ => respond(req),
    });
    assert_match(&enabled(&paths, &server), &args("400", "Renamed library label"), "71", MatchedBy::SteamId, "2007");
    assert_eq!(count_path(&server, STEAM_SHARD), 1);
    assert_eq!(count_path(&server, "/gamedb/buckets/po.json"), 1);
}

#[test]
fn duplicate_target_uid_is_invalid_even_after_cache_replay() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let server = Server::start(|req| match req.path() {
        MANIFEST => Resp::json(manifest()),
        STEAM_SHARD => Resp::raw_json(r#"{"400":[71],"400":[72],"635":[73]}"#.into()),
        "/gamedb/buckets/po.json" => Resp::json(json!({"71":{"name":"Portal"}})),
        "/gamedb/games/71.json" => native_game(71, "Portal", "400", 2007),
        _ => respond(req),
    });
    let svc = enabled(&paths, &server);
    for title in ["Portal", "Another label"] {
        let p = svc.preview_game_metadata(&args("400", title)).unwrap();
        assert!(p.candidates.is_empty() && p.proposed.release_date.is_none());
        assert_eq!(p.sources.iter().find(|s| s.source == "gamedb").unwrap().answer, SourceAnswer::Unreachable);
        assert!(!paths.source_cache_dir("gamedb").join("v1/matches-v2/steam-400.json").exists());
    }
    assert_eq!(count_path(&server, STEAM_SHARD), 1);
    assert_no_buckets(&server);
    assert_eq!(server.count(|r| r.path().starts_with("/gamedb/games/")), 0);
}

#[test]
fn absent_shard_is_suppressed_for_distinct_uids_but_not_across_stores() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let server = Server::start(|req| match req.path() {
        MANIFEST => Resp::json(manifest()),
        STEAM_SHARD => Resp::status(404),
        GOG_SHARD => Resp::json(json!({"400":[74]})),
        "/gamedb/buckets/po.json" => Resp::json(json!({"71":{"name":"Portal"}})),
        "/gamedb/buckets/ne.json" => Resp::json(json!({"72":{"name":"Next Game"}})),
        "/gamedb/games/71.json" => native_game(71, "Portal", "400", 2007),
        "/gamedb/games/72.json" => native_game(72, "Next Game", "635", 2016),
        "/gamedb/games/74.json" => gog_game(74, "400"),
        _ => respond(req),
    });
    let svc = enabled(&paths, &server);
    assert_match(&svc, &args("400", "Portal"), "71", MatchedBy::SteamId, "2007");
    assert_match(&svc, &args("635", "Next Game"), "72", MatchedBy::SteamId, "2016");
    assert_eq!(count_path(&server, STEAM_SHARD), 1, "same missing shard is not probed for each title");
    assert_eq!(count_path(&server, "/gamedb/buckets/po.json"), 1);
    assert_eq!(count_path(&server, "/gamedb/buckets/ne.json"), 1);
    assert_match(&svc, &gog_args("400", "Unrelated local title"), "74", MatchedBy::Game, "2004");
    assert_eq!(count_path(&server, GOG_SHARD), 1);
    assert_eq!(count_path(&server, MANIFEST), 1);
}

#[test]
fn rejected_index_only_rows_do_not_become_title_review_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let server = Server::start(|req| match req.path() {
        MANIFEST => Resp::json(manifest()),
        STEAM_SHARD => Resp::json(json!({"400":[71,72]})),
        "/gamedb/games/71.json" => Resp::json(json!({"id":71,"name":"Renamed Game","platforms":[6],"release_dates":[{"y":2007}]})),
        "/gamedb/games/72.json" => Resp::json(json!({
            "id":72,"name":"Renamed Game","platforms":[6],"release_dates":[{"y":2010}],
            "external_games":[{"uid":"400","external_game_source":{"id":5}}]
        })),
        _ => Resp::status(404),
    });
    let p = enabled(&paths, &server).preview_game_metadata(&args("400", "Renamed Game")).unwrap();
    assert!(p.candidates.is_empty(), "index-only rows must not enter the title candidate set");
    assert!(p.proposed.release_date.is_none());
    assert_eq!(server.count(|r| r.path().starts_with("/gamedb/games/")), 2);
    assert_eq!(count_path(&server, "/gamedb/buckets/re.json"), 1, "the actual title index was consulted");
}

#[test]
fn known_igdb_match_precedes_index_and_incompatible_old_record_loses_to_native_identity() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let server = Server::start(|req| match req.path() {
        MANIFEST => Resp::json(manifest()),
        STEAM_SHARD => Resp::json(json!({"400":[71],"635":[72]})),
        "/gamedb/games/71.json" => native_game(71, "Catalogue title", "400", 2007),
        "/gamedb/games/72.json" => native_game(72, "Another catalogue title", "635", 2018),
        _ => respond(req),
    });
    let svc = enabled(&paths, &server);
    let mut compatible = args("400", "Unrelated title");
    compatible.igdb_id = Some(71);
    assert_match(&svc, &compatible, "71", MatchedBy::SteamId, "2007");
    assert_eq!(server.count(|r| r.path().starts_with(PREFIX)), 0);
    assert_no_buckets(&server);
    let mut outdated = args("635", "Another unrelated title");
    outdated.igdb_id = Some(71);
    assert_match(&svc, &outdated, "72", MatchedBy::SteamId, "2018");
    assert_eq!(count_path(&server, MANIFEST), 1);
    assert_eq!(count_path(&server, STEAM_SHARD), 1);
    assert_eq!(count_path(&server, "/gamedb/games/71.json"), 1);
    assert_eq!(count_path(&server, "/gamedb/games/72.json"), 1);
    assert_no_buckets(&server);
}

#[test]
fn opt_out_non_native_links_invalid_ids_emulation_search_and_explicit_ids_do_not_probe_index() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let server = Server::start(|req| match req.path() {
        MANIFEST => Resp::json(manifest()),
        STEAM_SHARD => Resp::json(json!({"400":[71]})),
        "/gamedb/buckets/po.json" => Resp::json(json!({"71":{"name":"Portal"}})),
        "/gamedb/games/71.json" => native_game(71, "Portal", "400", 2007),
        "/gamedb/games/99.json" => native_game(99, "Chosen record", "999", 2006),
        _ => respond(req),
    });
    let svc = MetadataService::with_endpoints(paths.clone(), server.endpoints());
    let native = args("400", "Portal");
    assert!(svc.preview_game_metadata(&native).unwrap().candidates.is_empty());
    assert_eq!(server.count(|_| true), 0);
    svc.set_source_enabled("gamedb", true).unwrap();

    for runner in ["sideload", "legendary", "epic", "nile", "itch", "zoom"] {
        let a = MetadataApplyArgs { runner: runner.into(), app_name: "400".into(), ..native.clone() };
        assert_match(&svc, &a, "71", MatchedBy::ExactTitle, "2007");
    }
    let title_only = MetadataApplyArgs { app_name: "unidentified".into(), steam_app_id: None, ..native.clone() };
    assert_match(&svc, &title_only, "71", MatchedBy::ExactTitle, "2007");

    // A local overlay can identify the real source even for a name that would otherwise look like Steam.
    for source in ["manual", "lutris", "bottles", "playnite", "faugus", "xbox", "battlenet", "ubisoft", "ea", "rockstar"] {
        json_store::write(
            &paths.local_meta(),
            &json!({"games":{"steam_400":{
                "appName":"steam_400","runner":"sideload","title":"Portal","source":source,
                "launchKind":"executable","steamAppId":"400"
            }}}),
        )
        .unwrap();
        assert_match(&svc, &native, "71", MatchedBy::ExactTitle, "2007");
    }
    // Invalid Steam/GOG IDs can still go through title-only matching, including overflow.
    for uid in ["0", "-1", "NaN", "4294967296"] {
        assert_match(&svc, &args(uid, "Portal"), "71", MatchedBy::ExactTitle, "2007");
    }
    for uid in ["0", "-1", "NaN", "18446744073709551616"] {
        assert_match(&svc, &gog_args(uid, "Portal"), "71", MatchedBy::ExactTitle, "2007");
    }

    json_store::write(
        &paths.local_meta(),
        &json!({"games":{
            "steam_400":{"appName":"steam_400","runner":"sideload","title":"Portal","source":"emulator","launchKind":"emulator","steamAppId":"400"}
        }}),
    ).unwrap();
    let p = svc.preview_game_metadata(&native).unwrap();
    assert!(p.candidates.is_empty(), "the emulator overlay overrides inferred native identity");

    let search = svc.search_sources("Portal", Some(&["gamedb".into()]));
    assert!(search.choices.iter().flat_map(|c| &c.hits).any(|h| h.id.as_deref() == Some("71")));
    let mut pin = args("635", "Unrelated title");
    pin.pins = Some(IndexMap::from([("gamedb".into(), Some("99".into()))]));
    assert_match(&svc, &pin, "99", MatchedBy::SourceId, "2006");
    assert_eq!(count_path(&server, "/gamedb/games/99.json"), 1);
    let p = svc.preview_game_metadata(&args("635", " ")).unwrap();
    assert!(p.candidates.is_empty(), "empty title without known IGDB ID is ineligible");
    assert_eq!(server.count(|r| r.path().starts_with(PREFIX)), 0);
}
