//! Paired, offline GameDB request/byte replay. Run this same test against
//! both revisions with `--ignored --nocapture`. Neither depends on live data.

use super::super::common::{Req, Resp, Server};
use heronite_data::paths::DataPaths;
use heronite_metadata::{MatchedBy, MetadataApplyArgs, MetadataService};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

const BASE: &str = "/gamedb";
const CATEGORIES: [&str; 6] = ["manifest", "shard", "canonical_bucket", "localized_bucket", "detail", "platforms"];

struct Entry {
    store: &'static str,
    uid: &'static str,
    title: &'static str,
}

const LIBRARY: [Entry; 11] = [
    Entry { store: "steam", uid: "400", title: "Atlas Lantern" },
    Entry { store: "steam", uid: "635", title: "Atlas Mirror" },
    Entry { store: "steam", uid: "39", title: "Beacon Orbit" },
    Entry { store: "gog", uid: "1207664643", title: "Cinder Flight" },
    Entry { store: "gog", uid: "400", title: "Dusk Horizon" },
    Entry { store: "steam", uid: "900", title: "Echo Passage" },
    Entry { store: "steam", uid: "123456", title: "별빛" },
    Entry { store: "steam", uid: "5555", title: "Harbor Riddle" },
    Entry { store: "steam", uid: "7777", title: "Iris Frontier" },
    Entry { store: "steam", uid: "9999", title: "Jade Crossing" },
    Entry { store: "gog", uid: "4444", title: "Lost Harbor" },
];

impl Entry {
    fn args(&self) -> MetadataApplyArgs {
        let steam = self.store == "steam";
        MetadataApplyArgs {
            app_name: if steam { format!("steam_{}", self.uid) } else { self.uid.into() },
            runner: if steam { "sideload" } else { self.store }.into(),
            steam_app_id: steam.then(|| self.uid.into()),
            title: self.title.into(),
            language: Some("en".into()),
            only_sources: Some(vec!["gamedb".into()]),
            only_fields: Some(vec!["description".into(), "releaseDate".into()]),
            overwrite_existing: Some(true),
            preserve_manual: Some(true),
            download_images: Some(false),
            ..Default::default()
        }
    }
}

type Routes = BTreeMap<String, String>;

fn fixtures() -> Routes {
    let mut routes = Routes::new();
    let mut insert = |route: &str, body: Value| {
        assert!(routes.insert(format!("{BASE}{route}"), serde_json::to_string(&body).unwrap()).is_none());
    };
    // Both revisions must fetch exactly these same detail bodies. The last
    // entry in the library is a renamed GOG copy of record 101, so discovery
    // can improve without changing the detail traffic being compared.
    let records = [
        (101, "Atlas Lantern", vec![(1, "400"), (5, "4444")]),
        (102, "Atlas Mirror", vec![(1, "635")]),
        (103, "Beacon Orbit", vec![(1, "39")]),
        (104, "Cinder Flight", vec![(5, "1207664643")]),
        (105, "Dusk Horizon", vec![(5, "400")]),
        (106, "Echo Passage", vec![(1, "900")]),
        (107, "Echo Passage", vec![(5, "900")]),
        (108, "Castle Shape", vec![(1, "123456")]),
        (109, "Harbor Riddle", vec![]),
        (110, "Jade Crossing", vec![(1, "9999")]),
        (111, "Jade Crossing", vec![(1, "9999")]),
    ];
    let mut buckets = BTreeMap::<String, BTreeMap<u64, Value>>::new();
    for (id, name, links) in records {
        insert(
            &format!("/games/{id}.json"),
            json!({
                "id": id, "name": name, "platforms": [6],
                "release_dates": [{"y": 2007}],
                "summary": format!("Frozen replay metadata for {name}."),
                "external_games": links.into_iter().map(|(source, uid)| json!({"uid": uid, "external_game_source": {"id": source}}))
                    .collect::<Vec<_>>()
            }),
        );
        buckets.entry(name[..2].to_lowercase()).or_default().insert(id, json!({"name": name}));
    }
    // Deterministic, unrelated catalogue titles make the bucket workload
    // explicit rather than timing only tiny one-row synthetic buckets.
    for (bucket, mut rows) in buckets {
        let prefix_id = u64::from(bucket.as_bytes()[0]) * 256 + u64::from(bucket.as_bytes()[1]);
        for i in 0..128 {
            rows.insert(10_000 + prefix_id * 128 + i, json!({"name": format!("{bucket} catalogue entry {i:03}")}));
        }
        insert(&format!("/buckets/{bucket}.json"), json!(rows));
    }
    let localized: String = url::form_urlencoded::byte_serialize("별빛".as_bytes()).collect();
    insert(&format!("/buckets/localized/ko-kr/{localized}.json"), json!({"108": {"name": "별빛"}}));
    insert("/platforms/all.json", json!({"6": {"id": 6, "name": "PC (Microsoft Windows)"}}));

    // Path vectors are frozen, not computed by the code under test.
    // 400 and 635 share a shard; 400 also exists in the other store.
    // 123456's shard is deliberately malformed to exercise localized fallback.
    insert(
        "/store-index/v1/manifest.json",
        json!({
            "schema_version":1,"shards_per_store":256,"shard_algorithm":"uid-sha256-first-byte-hex","partial":false,
            "stores":{"steam":{"external_game_source_id":1,"uid_count":5},"gog":{"external_game_source_id":5,"uid_count":4}}
        }),
    );
    for (store, shard, body) in [
        ("steam", "26", json!({"400":[101], "635":[102]})),
        ("steam", "0b", json!({"39":[103]})),
        ("steam", "bd", json!({"900":[107,106,106]})),
        ("steam", "8d", json!({"1":[108]})), // UID 1 belongs to 6b, not 8d.
        ("steam", "c1", json!({})),
        ("steam", "41", json!({})),
        ("steam", "88", json!({"9999":[110,111]})),
        ("gog", "26", json!({"400":[105]})),
        ("gog", "78", json!({"1207664643":[104]})),
        ("gog", "79", json!({"4444":[101]})),
        ("gog", "bd", json!({"900":[107]})),
    ] {
        insert(&format!("/store-index/v1/{store}/{shard}.json"), body);
    }
    routes
}

fn respond(routes: &Routes, req: &Req) -> Resp {
    match routes.get(req.path()) {
        Some(body) => Resp::raw_json(body.clone()),
        None if req.path().starts_with("/gamedb/buckets/") => Resp::raw_json("{}".into()),
        None => Resp::status(404),
    }
}

fn category(path: &str) -> &str {
    if path == "/gamedb/store-index/v1/manifest.json" {
        "manifest"
    } else if path.starts_with("/gamedb/store-index/") {
        "shard"
    } else if path.starts_with("/gamedb/buckets/localized/") {
        "localized_bucket"
    } else if path.starts_with("/gamedb/buckets/") {
        "canonical_bucket"
    } else if path.starts_with("/gamedb/games/") {
        "detail"
    } else if path == "/gamedb/platforms/all.json" {
        "platforms"
    } else {
        panic!("Unexpected replay route: {path}");
    }
}

#[derive(Debug, Default, Serialize)]
struct Traffic {
    gets: usize,
    bytes: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Outcome {
    store: &'static str,
    uid: &'static str,
    result: &'static str,
    id: Option<String>,
    matched_by: Option<MatchedBy>,
}

fn replay(svc: &MetadataService) -> Vec<Outcome> {
    LIBRARY
        .iter()
        .map(|game| {
            let preview = svc.preview_game_metadata(&game.args()).unwrap();
            let candidate = preview.candidates.iter().find(|c| c.source == "gamedb");
            let id = candidate.and_then(|c| c.match_id.clone());
            let matched_by = candidate.and_then(|c| c.matched_by);
            let result = if preview.review.is_some() {
                assert!(preview.proposed.release_date.is_none());
                "review"
            } else if matches!(matched_by, Some(MatchedBy::SteamId | MatchedBy::Game)) {
                assert_eq!(preview.proposed.release_date.as_deref(), Some("2007"));
                "automatic_native"
            } else {
                assert!(preview.proposed.release_date.is_none());
                "unresolved"
            };
            Outcome { store: game.store, uid: game.uid, result, id, matched_by }
        })
        .collect()
}

fn report(phase: &str, routes: &Routes, requests: &[Req], outcomes: &[Outcome], millis: u128) {
    let mut traffic: BTreeMap<_, Traffic> = CATEGORIES.into_iter().map(|name| (name, Traffic::default())).collect();
    let mut details = BTreeMap::new();
    let mut results = BTreeMap::from([("automatic_native", 0), ("review", 0), ("unresolved", 0)]);
    for req in requests {
        assert_eq!(req.method, "GET");
        let category = category(req.path());
        let resp = respond(routes, req);
        assert_eq!(resp.status, 200, "unexpected fixture request: {}", req.path());
        let row = traffic.get_mut(category).unwrap();
        row.gets += 1;
        row.bytes += resp.body.len();
        if category == "detail" {
            *details.entry(req.path()).or_insert(0) += 1;
        }
    }
    for outcome in outcomes {
        *results.get_mut(outcome.result).unwrap() += 1;
    }
    let body_bytes: usize = traffic.values().map(|row| row.bytes).sum();
    // Uncompressed HTTP bodies; no headers. All fixture bodies are UTF-8
    // JSON, so these are also the decoded JSON byte counts.
    eprintln!(
        "REPLAY {}",
        json!({
            "phase": phase, "gets": requests.len(), "body_bytes": body_bytes, "requests": traffic,
            "detail_requests": details, "results": results, "outcomes": outcomes, "elapsed_ms": millis
        })
    );
}

#[test]
#[ignore = "paired local GameDB replay (real request spacing)"]
fn paired_request_and_byte_replay() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let routes = Arc::new(fixtures());
    let frozen = Arc::clone(&routes);
    let server = Server::start(move |req| respond(&frozen, req));
    let svc = MetadataService::with_endpoints(paths.clone(), server.endpoints());
    svc.set_source_enabled("gamedb", true).unwrap();
    let start = Instant::now();
    let cold = replay(&svc);
    let cold_ms = start.elapsed().as_millis();
    let cold_requests = server.log.lock().clone();
    // Independent of which revision is running, shared native records,
    // fallback, review and ambiguity must hold.
    for (outcome, id) in cold.iter().zip([101, 102, 103, 104, 105, 106, 108]) {
        assert_eq!(outcome.result, "automatic_native");
        assert_eq!(outcome.id.as_deref(), Some(id.to_string().as_str()));
    }
    assert_eq!(cold[7].result, "review");
    assert_eq!(cold[7].matched_by, Some(MatchedBy::FuzzyTitle));
    assert_eq!(cold[8].result, "unresolved");
    assert_eq!(cold[9].result, "unresolved");
    // The renamed copy is the single intentional outcome difference.
    assert!(matches!(cold[10].result, "automatic_native" | "unresolved"));
    if cold[10].result == "automatic_native" {
        assert_eq!(cold[10].id.as_deref(), Some("101"));
        assert_eq!(cold[10].matched_by, Some(MatchedBy::Game));
    }
    for id in 101..=111 {
        assert_eq!(server.count(|r| r.path() == format!("{BASE}/games/{id}.json")), 1);
    }
    report("cold", &routes, &cold_requests, &cold, cold_ms);

    drop(svc);
    let restarted = MetadataService::with_endpoints(paths, server.endpoints());
    let start = Instant::now();
    let warm = replay(&restarted);
    let warm_ms = start.elapsed().as_millis();
    assert_eq!(warm, cold);
    let log = server.log.lock();
    report("warm_restart", &routes, &log[cold_requests.len()..], &warm, warm_ms);
    assert_eq!(log.len(), cold_requests.len(), "unchanged resolved and unresolved entries should reuse discovery/detail caches");
}
