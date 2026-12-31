//! The explicit operation from a real LaunchBox index to the stored records.

use std::cell::Cell;
use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::super::common::{Resp, Server};
use super::{archive, write};
use heronite_data::{json_store, CollectionGame, DataPaths, Library};
use heronite_metadata::launchbox::{self, LaunchBox};
use heronite_metadata::service::RomSeriesOptions;
use heronite_metadata::sources::download::DownloadProgress;
use heronite_metadata::MetadataService;
use serde_json::{json, Value};

const SYSTEM: &str = "nintendo_gameboyadvance";
const TITLE: &str = "Metroid Fusion";
const SECOND_TITLE: &str = "Pokémon FireRed Version";
const ID: &str = "2638"; // DatabaseID in the project's published Metadata.xml fixture

struct Sample {
    _dir: tempfile::TempDir,
    paths: DataPaths,
    svc: MetadataService,
    systems: HashMap<String, String>,
}

impl Sample {
    fn new(ids: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let archive_path = dir.path().join("Metadata.zip");
        fs::write(&archive_path, archive()).unwrap();
        let index = LaunchBox::index_path(&paths);
        fs::create_dir_all(index.parent().unwrap()).unwrap();
        launchbox::build(&archive_path, &index, &DownloadProgress::new()).unwrap();
        // Adversarial control: the hack has precisely the retail title, console,
        // release year and GameDB search result. Only its release type differs.
        rusqlite::Connection::open(&index)
            .unwrap()
            .execute("UPDATE games SET name = ?1, released = '2002' WHERE id = 165406 AND release_type = 'ROM Hack'", [TITLE])
            .unwrap();
        write(&paths.collection_settings(), json!({"metadata":{"sources":{"gamedb":{"enabled":true}}}}));
        let cache = paths.source_cache_dir("gamedb").join("v1");
        write(&cache.join("buckets/me.json"), json!({"19":{"name":TITLE}}));
        write(
            &cache.join("games/19.json"),
            json!({
                "id":19, "name":TITLE, "platforms":[24], "release_dates":[{"y":2002, "platform":24}], "collections":[{"name":"Metroid"}]
            }),
        );
        let mut library = Vec::new();
        let mut local = json!({"games":{}});
        let mut metadata = json!({"libraryExtra":true,"games":{}});
        let mut systems = HashMap::new();
        for id in ids.iter().copied() {
            library.push(json!({"app_name":id,"runner":"sideload","title":TITLE,"install":{}}));
            local["games"][id] = json!({
                "runner":"sideload","appName":id,"launchKind":"emulator","source":"emulator","title":TITLE,
                "platformId":SYSTEM,"selectedRomPath":"D:\\Roms\\Metroid Fusion (USA).gba","notes":"keep"
            });
            let mut row = json!({
                "appName":id,"runner":"sideload","title":"My display title","releaseDate":"2002-11-01",
                "platforms":["Game Boy Advance"],"description":"A description","coverUrl":"localart://cover/kept.png",
                "logoUrl":"localart://logo/kept.png","fieldSources":{"releaseDate":"launchbox","title":"manual","cover":"manual"},
                "sourceMatches":{"launchbox":{"id":ID,"title":TITLE,"year":2002,"matchedBy":"exactTitle"},"extra":{"id":"fixture-1"}},
                "lockedFields":["cover"],"newerMetadata":{"nested":[true,"abc",null]},"notes":"My notes"
            });
            match id {
                "b-retry" => {
                    row["sourceMatches"]["launchbox"] = json!({"id":"3490","title":SECOND_TITLE,"year":2004,"matchedBy":"exactTitle"});
                    row["releaseDate"] = json!("2004-01-29");
                    local["games"][id]["title"] = json!(SECOND_TITLE);
                    local["games"][id]["selectedRomPath"] = json!("FireRed.gba");
                }
                "good" => row["igdbId"] = json!(0), // Legacy representation of an absent official ID.
                "other-igdb" => row["igdbId"] = json!(99),
                "native" => local["games"][id]["launchKind"] = json!("executable"),
                "unknown" => local["games"][id]["platformId"] = json!("unknown-console"),
                "uncertain" => row["sourceMatches"]["launchbox"]["matchedBy"] = json!("fuzzyTitle"),
                "locked" => row["lockedFields"] = json!(["series"]),
                "manual" => row["fieldSources"]["series"] = json!("manual"),
                "filled" => row["series"] = json!("A manual series"),
                "hack" => {
                    row["sourceMatches"]["launchbox"] = json!({"id":"165406","pinned":true});
                    row["releaseDate"] = json!("2002");
                }
                "patched" => local["games"][id]["selectedRomPath"] = json!("Metroid Fusion (Hack).gba"),
                "plus" => row["sourceMatches"]["launchbox"]["title"] = json!("Metroid Fusion+"),
                "wide-plus" => row["sourceMatches"]["launchbox"]["title"] = json!("Metroid Fusion＋"),
                "mismatch" => row["sourceMatches"]["launchbox"]["title"] = json!("Metroid Fusion: Deluxe"),
                "date" => row["releaseDate"] = json!("2004-01-01"),
                "platform" => row["platforms"] = json!(["Game Boy Color"]),
                "linked" => row["sourceMatches"]["gamedb"] = json!({"id":"99","pinned":true}),
                "not-on" => row["notOn"] = json!(["gamedb"]),
                _ => {}
            }
            metadata["games"][format!("sideload:{id}")] = row;
            systems.insert(format!("sideload_{id}"), SYSTEM.to_owned());
        }
        write(&paths.sideload_library(), json!({"games":library}));
        write(&paths.local_meta(), local);
        write(&paths.metadata(), metadata);
        write(&paths.art(), json!({"games":{},"keep":"overlay"}));
        let svc = MetadataService::new(paths.clone());
        Self { _dir: dir, paths, svc, systems }
    }

    fn after(&self, cursor: Option<&str>) -> Vec<Arc<CollectionGame>> {
        let mut games = Library::load_with(&self.paths, true).unwrap().games;
        games.sort_by_cached_key(|g| g.metadata_key());
        games.retain(|g| cursor.is_none_or(|key| g.metadata_key().as_str() > key));
        games
    }

    fn metadata(&self) -> Value {
        json_store::read_value(&self.paths.metadata()).unwrap()
    }
}

#[test]
fn preview_and_apply_leave_the_library_byte_identical_except_for_verified_series() {
    let sample = Sample::new(&[
        "good",
        "other-igdb",
        "locked",
        "manual",
        "uncertain",
        "filled",
        "native",
        "unknown",
        "hack",
        "patched",
        "plus",
        "wide-plus",
        "mismatch",
        "date",
        "platform",
        "linked",
        "not-on",
    ]);
    let saved = [&sample.paths.local_meta(), &sample.paths.art(), &sample.paths.sideload_library()]
        .map(|path| (path.clone(), fs::read(path).unwrap()));
    let lib = Library::load_with(&sample.paths, true).unwrap();
    let before = fs::read(sample.paths.metadata()).unwrap();
    let options = RomSeriesOptions { offline: true, ..Default::default() };
    let preview = sample.svc.fill_emulated_series(&lib.games, &sample.systems, options, &|| false).unwrap();
    assert_eq!(preview.changes, [("sideload:good".into(), "Metroid".into())]);
    assert_eq!((preview.changed, preview.unavailable), (0, 0));
    assert_eq!(fs::read(sample.paths.metadata()).unwrap(), before);

    let mut expected = sample.metadata();
    expected["games"]["sideload:good"]["series"] = json!("Metroid");
    expected["games"]["sideload:good"]["fieldSources"]["series"] = json!("gamedb");
    let apply = RomSeriesOptions { apply: true, ..options };
    let report = sample.svc.fill_emulated_series(&lib.games, &sample.systems, apply, &|| false).unwrap();
    assert_eq!(report.changed, 1);
    assert_eq!(sample.metadata(), expected);
    let updated = fs::read_to_string(sample.paths.metadata()).unwrap();
    let untouched = updated
        .lines()
        .filter(|line| !matches!(line.trim(), r#""series": "Metroid","# | r#""series": "gamedb","#))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(untouched.as_bytes(), before);
    for (path, bytes) in saved {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    let again = Library::load_with(&sample.paths, true).unwrap();
    let repeat = sample.svc.fill_emulated_series(&again.games, &sample.systems, apply, &|| false).unwrap();
    assert_eq!((repeat.matched, repeat.changed), (0, 0));
}

#[test]
fn cancellation_flushes_completed_games_and_rechecks_links_and_locks_at_write_time() {
    let sample = Sample::new(&["a", "b", "c", "d"]);
    let mut lib = Library::load_with(&sample.paths, true).unwrap();
    lib.games.sort_by_key(|g| g.app_name.clone());
    let checks = Cell::new(0);
    let stop = || {
        let n = checks.get();
        checks.set(n + 1);
        if n != 3 {
            return false;
        }
        json_store::update_value(&sample.paths.metadata(), |doc| {
            doc["games"]["sideload:a"]["lockedFields"] = json!(["series"]);
            doc["games"]["sideload:b"]["sourceMatches"]["launchbox"]["id"] = json!("999");
            doc["games"]["sideload:c"]["notes"] = json!("concurrent note");
            Ok(())
        })
        .unwrap();
        true
    };
    let apply = RomSeriesOptions { apply: true, offline: true, limit: None };
    let stopped = sample.svc.fill_emulated_series(&lib.games, &sample.systems, apply, &stop).unwrap();
    assert!(stopped.cancelled);
    assert_eq!((stopped.inspected, stopped.matched, stopped.changed), (3, 3, 1));
    let rows = &sample.metadata()["games"];
    assert_eq!(rows["sideload:c"]["notes"], "concurrent note");
    assert_eq!(rows["sideload:c"]["series"], "Metroid");
    for row in ["a", "b", "d"] {
        assert!(rows[format!("sideload:{row}")].get("series").is_none());
    }
    assert_eq!(stopped.resume_after.as_deref(), Some("sideload:c"));
    let resumed =
        sample.svc.fill_emulated_series(&sample.after(stopped.resume_after.as_deref()), &sample.systems, apply, &|| false).unwrap();
    assert_eq!(resumed.changes, [("sideload:d".into(), "Metroid".into())]);
}

fn second_detail() -> Value {
    json!({"id":42, "name":SECOND_TITLE, "platforms":[24], "release_dates":[{"y":2004, "platform":24}], "collections":[{"name":"Pokémon"}]})
}

#[test]
fn transient_http_failure_flushes_the_completed_prefix_and_retries_the_failed_game() {
    let sample = Sample::new(&["a", "b-retry", "c"]);
    let busy = Arc::new(AtomicBool::new(true));
    let busy_response = busy.clone();
    let server = Server::start(move |req| match req.path() {
        "/gamedb/buckets/po.json" => Resp::json(json!({"42":{"name":SECOND_TITLE}})),
        "/gamedb/games/42.json" if busy_response.load(Ordering::Relaxed) => Resp::status(429),
        "/gamedb/games/42.json" => Resp::json(second_detail()),
        _ => Resp::status(404),
    });
    let apply = RomSeriesOptions { apply: true, ..Default::default() };
    let service = MetadataService::with_endpoints(sample.paths.clone(), server.endpoints());
    let stopped = service.fill_emulated_series(&sample.after(None), &sample.systems, apply, &|| false).unwrap();
    assert_eq!((stopped.inspected, stopped.changed, stopped.unavailable), (2, 1, 1));
    assert_eq!(stopped.resume_after.as_deref(), Some("sideload:a"));
    assert_eq!(stopped.retry_key.as_deref(), Some("sideload:b-retry"));
    let rows = &sample.metadata()["games"];
    assert_eq!(rows["sideload:a"]["series"], "Metroid");
    assert!(rows["sideload:b-retry"].get("series").is_none());
    assert!(rows["sideload:c"].get("series").is_none());

    // A new CLI invocation after the rate limit expires.
    busy.store(false, Ordering::Relaxed);
    let service = MetadataService::with_endpoints(sample.paths.clone(), server.endpoints());
    let resumed = service.fill_emulated_series(&sample.after(stopped.resume_after.as_deref()), &sample.systems, apply, &|| false).unwrap();
    assert_eq!(resumed.changes, [("sideload:b-retry".into(), "Pokémon".into()), ("sideload:c".into(), "Metroid".into())]);
    assert_eq!((resumed.changed, resumed.unavailable), (2, 0));
    let saved = fs::read(sample.paths.metadata()).unwrap();
    let again = service.fill_emulated_series(&sample.after(None), &sample.systems, apply, &|| false).unwrap();
    assert_eq!((again.inspected, again.changed), (0, 0));
    assert_eq!(fs::read(sample.paths.metadata()).unwrap(), saved);
}

#[test]
fn offline_miss_at_the_start_preserves_the_input_cursor_and_completed_skips_can_advance() {
    let sample = Sample::new(&["a", "b-retry", "c"]);
    let apply = RomSeriesOptions { apply: true, offline: true, limit: None };
    let server = Server::start(|_| Resp::status(503));
    let service = MetadataService::with_endpoints(sample.paths.clone(), server.endpoints());
    // Start after a caller-provided cursor. The cached later game must still
    // be available when the first uncached game can finally be resolved.
    let games = sample.after(Some("sideload:a"));
    let stopped = service.fill_emulated_series(&games, &sample.systems, apply, &|| false).unwrap();
    assert_eq!((stopped.inspected, stopped.changed, stopped.unavailable), (1, 0, 1));
    assert!(stopped.resume_after.is_none());
    assert_eq!(stopped.retry_key.as_deref(), Some("sideload:b-retry"));
    let started = Cell::new(false);
    let interrupted = service.fill_emulated_series(&games, &sample.systems, apply, &|| started.replace(true)).unwrap();
    assert!(interrupted.cancelled);
    assert_eq!(interrupted.retry_key, stopped.retry_key);
    assert!(interrupted.resume_after.is_none());

    let cache = sample.paths.source_cache_dir("gamedb").join("v1");
    write(&cache.join("buckets/po.json"), json!({})); // Definitive title miss in the available snapshot.
    let resumed = service.fill_emulated_series(&games, &sample.systems, apply, &|| false).unwrap();
    assert_eq!((resumed.inspected, resumed.skipped, resumed.changed), (2, 1, 1));
    assert_eq!(resumed.resume_after.as_deref(), Some("sideload:c"));
    assert!(resumed.retry_key.is_none());
    assert_eq!(server.count(|_| true), 0);
}

#[test]
fn dangling_detail_unassigned_series_and_unsupported_releases_are_completed_outcomes() {
    let sample = Sample::new(&["a", "b-retry", "hack"]);
    let cache = sample.paths.source_cache_dir("gamedb").join("v1");
    let mut no_series = second_detail();
    no_series["collections"] = json!([]);
    write(&cache.join("buckets/po.json"), json!({"42":{"name":SECOND_TITLE}}));
    write(&cache.join("games/42.json"), no_series);
    write(&cache.join("buckets/me.json"), json!({"19":{"name":TITLE},"29":{"name":TITLE}}));
    // The bucket lists two exact titles. A definitive HTTP 404 for the
    // second is contradictory evidence, so the first must not be chosen.
    let server = Server::start(|_| Resp::status(404));
    let before = fs::read(sample.paths.metadata()).unwrap();
    let service = MetadataService::with_endpoints(sample.paths.clone(), server.endpoints());
    let options = RomSeriesOptions { apply: true, offline: false, limit: None };
    let report = service.fill_emulated_series(&sample.after(None), &sample.systems, options, &|| false).unwrap();
    assert_eq!(server.count(|r| r.path() == "/gamedb/games/29.json"), 1);
    assert_eq!((report.inspected, report.ambiguous, report.skipped, report.changed), (3, 1, 2, 0));
    assert!(report.retry_key.is_none());
    assert_eq!(report.resume_after.as_deref(), Some("sideload:hack"));
    assert_eq!(fs::read(sample.paths.metadata()).unwrap(), before);
}

#[test]
fn legacy_index_never_treats_unknown_release_type_as_retail() {
    let sample = Sample::new(&["good"]);
    let old = rusqlite::Connection::open(LaunchBox::index_path(&sample.paths)).unwrap();
    old.execute("DELETE FROM meta WHERE key = 'release_types'", []).unwrap();
    old.execute("ALTER TABLE games DROP COLUMN release_type", []).unwrap();
    drop(old);
    let lib = Library::load_with(&sample.paths, true).unwrap();
    let before = fs::read(sample.paths.metadata()).unwrap();
    let err = sample
        .svc
        .fill_emulated_series(&lib.games, &sample.systems, RomSeriesOptions { apply: true, offline: true, limit: None }, &|| false)
        .unwrap_err();
    assert!(err.to_string().contains("refresh the LaunchBox database"));
    assert_eq!(fs::read(sample.paths.metadata()).unwrap(), before);
    // Ordinary lookups keep serving the previous index.
    assert_eq!(LaunchBox::new().by_id(&sample.paths, ID).into_option().unwrap().name, TITLE);
    // Release the first service's SQLite handle before a second service
    // replaces the index. Windows cannot replace an open database.
    drop(sample.svc);
    // A refresh must rebuild the index even when the remote archive's ETag
    // still matches the one that produced the legacy index.
    write(&sample.paths.source_cache_dir("launchbox").join("state.json"), json!({"etag":"test-tag","refreshedAt":1,"games":10}));
    let server = Server::start(|req| {
        if req.header("If-None-Match") == Some("test-tag") {
            Resp::status(304)
        } else {
            Resp::image(archive()).with_header("ETag", "test-tag")
        }
    });
    let service = MetadataService::with_endpoints(sample.paths.clone(), server.endpoints());
    service.download_source("launchbox").unwrap();
    let preview = service
        .fill_emulated_series(&lib.games, &sample.systems, RomSeriesOptions { offline: true, ..Default::default() }, &|| false)
        .unwrap();
    assert_eq!(preview.matched, 1);
    assert_eq!(fs::read(sample.paths.metadata()).unwrap(), before);
}
