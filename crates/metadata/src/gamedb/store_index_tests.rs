use super::recovery_tests::{empty_buckets, offline_gate, seed_bucket, seed_game};
use super::*;
use crate::http::{Endpoints, Http};
use heronite_data::paths::DataPaths;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

fn manifest() -> Value {
    json!({
        "schema_version": 1,
        "shards_per_store": 256,
        "shard_algorithm": "uid-sha256-first-byte-hex",
        "partial": false,
        "stores": {
            "steam": {"external_game_source_id": 1, "uid_count": 2},
            "gog": {"external_game_source_id": 5, "uid_count": 1}
        }
    })
}

pub(super) fn empty_index(ctx: &SourceContext<'_>, own: OwnId) {
    let _ = own;
    save(&root(ctx).join("store-index-v2/manifest.json"), &Option::<serde_json::Value>::None);
}

fn owned(title: &str, uid: u32) -> SourceGame {
    SourceGame { title: title.into(), metadata_store_id: Some(format!("steam-{uid}")), language: Some("en".into()), ..Default::default() }
}

// Two fixed manifest responses; no network outside this mock is required.
fn throttled_manifest() -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let worker = std::thread::spawn(move || {
        let mut requests = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        for (status, extra, body) in
            [("429 Too Many Requests", "Retry-After: 123\r\n", "{}".into()), ("200 OK", "", manifest().to_string())]
        {
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(e) => panic!("expected manifest request: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut read = BufReader::new(&stream);
            let mut line = String::new();
            read.read_line(&mut line).unwrap();
            requests.push(line.trim_end().to_owned());
            loop {
                line.clear();
                if read.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            stream.flush().unwrap();
        }
        requests
    });
    (endpoint, worker)
}

#[test]
fn index_retry_after_allows_cached_native_fallback_but_never_persists_a_partial_guess() {
    let (endpoint, server) = throttled_manifest();
    let temp = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(temp.path());
    let http = Http::new(Endpoints { gamedb: endpoint, ..Endpoints::default() });
    let ctx = SourceContext::new(&paths, &http);
    let game = owned("Portal", 400);
    let own = own_id(&game);
    let match_file = root(&ctx).join("matches-v2/steam-400.json");

    // The title evidence is complete but weak; the stronger route is
    // temporarily throttled. Seed a successful future index shard/detail.
    empty_buckets(&ctx, &game.title);
    seed_bucket(&ctx, "po", &[(10, game.title.clone())]);
    seed_game(&ctx, 10, &game.title, true, None);
    save(&root(&ctx).join("store-index-v2/steam/26.json"), &json!({"400": [71]}));
    seed_game(&ctx, 71, "Renamed Portal", true, Some(400));

    let mut gate = Gate::default();
    let started = Instant::now();
    assert!(gate.lookup(&ctx, &game, own).is_err(), "a partial title guess cannot become a completed decision");
    assert!(!match_file.exists());
    let blocked = gate.blocked.expect("HTTP 429 sets host cooldown");
    assert!(blocked >= started + Duration::from_secs(123));
    assert!(blocked <= Instant::now() + Duration::from_secs(123));

    // A second game's independent native proof is already cached even
    // though the index cannot be requested again yet.
    let cached = owned("DOOM", 123);
    seed_bucket(&ctx, "do", &[(11, cached.title.clone())]);
    seed_game(&ctx, 11, &cached.title, true, Some(123));
    let (row, how) = gate.lookup(&ctx, &cached, own_id(&cached)).unwrap().unwrap();
    assert_eq!((row.id, how), (11, MatchedBy::SteamId));
    assert_eq!(gate.blocked, Some(blocked));

    // A complete legacy miss is not authoritative when native discovery
    // was deferred by the host's Retry-After.
    let absent = owned("No Catalogue Row", 124);
    empty_buckets(&ctx, &absent.title);
    assert!(gate.lookup(&ctx, &absent, own_id(&absent)).is_err());
    assert!(!root(&ctx).join("matches-v2/steam-124.json").exists());

    // Exercise the ordinary post-cooldown retry without sleeping 123s.
    gate.blocked = Some(Instant::now() - Duration::from_secs(1));
    let (row, how) = gate.lookup(&ctx, &game, own).unwrap().unwrap();
    assert_eq!((row.id, how), (71, MatchedBy::SteamId));
    assert!(match_file.exists());
    assert_eq!(server.join().unwrap(), ["GET /store-index/v1/manifest.json HTTP/1.1", "GET /store-index/v1/manifest.json HTTP/1.1"]);
}

#[test]
fn a_known_verified_id_and_a_replayed_match_do_not_require_discovery() {
    let temp = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(temp.path());
    let http = Http::new(Endpoints::default());
    let ctx = SourceContext::new(&paths, &http);
    let mut game = owned("Unknown Library Label", 400);
    let own = own_id(&game);
    game.igdb_id = Some(71);
    seed_game(&ctx, 71, "Portal", true, Some(400));
    // Neither discovery route is cached, and none may be requested.
    let (row, how) = offline_gate().lookup(&ctx, &game, own).unwrap().unwrap();
    assert_eq!((row.id, how), (71, MatchedBy::SteamId));

    game.igdb_id = None;
    save(&root(&ctx).join("store-index-v2/manifest.json"), &manifest());
    let shard = root(&ctx).join("store-index-v2/steam/26.json");
    save(&shard, &json!({"400": [71]}));
    let (row, how) = offline_gate().lookup(&ctx, &game, own).unwrap().unwrap();
    assert_eq!((row.id, how), (71, MatchedBy::SteamId));
    std::fs::remove_file(&shard).unwrap();
    std::fs::remove_file(root(&ctx).join("store-index-v2/manifest.json")).unwrap();

    // With discovery caches gone, a restarted gate replays the verified
    // match from its thirty-day detail and decision cache.
    let (row, how) = offline_gate().lookup(&ctx, &game, own).unwrap().unwrap();
    assert_eq!((row.id, how), (71, MatchedBy::SteamId));
}

#[test]
fn malformed_shard_cannot_skip_crowded_exact_or_alternate_title_recovery() {
    let temp = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(temp.path());
    let http = Http::new(Endpoints::default());
    let ctx = SourceContext::new(&paths, &http);
    let game = owned("DOOM", 400);
    let own = own_id(&game);
    save(&store_index::cache_dir(&ctx).join("manifest.json"), &manifest());
    save(&store_index::cache_dir(&ctx).join("steam/26.json"), &json!({"1":[99]}));
    let entries: Vec<_> = (1..=16).map(|id| (id, game.title.clone())).collect();
    empty_buckets(&ctx, &game.title);
    empty_buckets(&ctx, "Different Title");
    seed_bucket(&ctx, "do", &entries);
    for (id, name) in &entries {
        seed_game(&ctx, *id, name, true, (*id == 16).then_some(400));
    }

    let (row, how) = offline_gate().resolve(&ctx, &game, own, None, "en").unwrap().unwrap();
    assert_eq!((row.id, how), (16, MatchedBy::SteamId));
    let different = owned("Different Title", 400);
    let (row, how) = offline_gate().resolve(&ctx, &different, own, Some("DOOM"), "en").unwrap().unwrap();
    assert_eq!((row.id, how), (16, MatchedBy::SteamId));

    seed_game(&ctx, 2, "DOOM", true, Some(400));
    assert!(offline_gate().resolve(&ctx, &game, own, None, "en").unwrap().is_none());
    assert!(offline_gate().resolve(&ctx, &different, own, Some("DOOM"), "en").unwrap().is_none());
}

#[test]
fn old_native_decisions_are_not_replayed_after_contract_change() {
    for value in [Some(Decision { id: 99, how: MatchedBy::SteamId }), None] {
        let temp = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(temp.path());
        let http = Http::new(Endpoints::default());
        let ctx = SourceContext::new(&paths, &http);
        let game = owned("Portal", 400);
        let own = own_id(&game);
        let key = MatchKey {
            identity: own.unwrap().cache_key(),
            title: game.title.clone(),
            year: None,
            igdb_id: None,
            steam_title: None,
            overlay_title: None,
            localized_language: localized::game_language(&game),
        };
        // An old partial-index singleton may have been cached as sure, or
        // an incomplete negative may have suppressed legacy candidates.
        seed_game(&ctx, 99, "Portal", true, Some(400));
        save(&root(&ctx).join("matches-v1/steam-400.json"), &MatchCache { key, value });
        empty_index(&ctx, own.unwrap());
        empty_buckets(&ctx, &game.title);
        seed_bucket(&ctx, "po", &[(71, game.title.clone())]);
        seed_game(&ctx, 71, "Portal", true, Some(400));

        let (row, how) = offline_gate().lookup(&ctx, &game, own).unwrap().unwrap();
        assert_eq!((row.id, how), (71, MatchedBy::SteamId));
        assert!(root(&ctx).join("matches-v2/steam-400.json").exists());
        assert!(root(&ctx).join("matches-v1/steam-400.json").exists(), "no destructive cache cleanup");
    }
}
