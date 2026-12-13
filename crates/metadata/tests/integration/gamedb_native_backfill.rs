//! Repair only verified, already matched editions. Sparse on-disk records
//! exercise the legacy format without filling in defaults on serialization.
use std::fs;

use crate::common::{Resp, Server};
use heronite_data::{json_store, paths::DataPaths};
use heronite_metadata::MetadataService;
use serde_json::{json, Value};

fn record(app: &str, id: u64) -> Value {
    json!({
        "appName":app, "runner":"sideload", "title":"Example", "releaseDate":"2015-09-24",
        "sourceMatches":{"gamedb":{"id":id.to_string(),"matchedBy":"steamId"},"other":{"id":"4"}},
        "fieldSources":{"releaseDate":"steam","cover":"manual"}, "coverUrl":"localart://art/user.png",
        "platforms":["Macintosh"], "notes":"keep", "unknown":{"also":["keep"]}
    })
}

fn detail(id: u64, native: &str) -> Value {
    json!({
        "id":id, "name":"Example", "collections":[{"name":"Example Series"}],
        "external_games":[{"uid":native,"external_game_source":{"id":1}}],
        "release_dates":[{"platform":20,"y":2001},{"platform":6,"y":2015}]
    })
}

fn cache(paths: &DataPaths, id: u64, detail: &Value) {
    json_store::write(&paths.source_cache_dir("gamedb").join(format!("v1/games/{id}.json")), detail).unwrap();
}

#[test]
fn native_fields_are_previewable_independent_and_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let server = Server::start(|req| if req.path() == "/gamedb/games/40.json" { Resp::json(detail(40, "20")) } else { Resp::status(500) });
    let svc = MetadataService::with_endpoints(paths.clone(), server.endpoints());
    svc.set_source_enabled("gamedb", true).unwrap();
    let mut before = json!({"games":{}, "other":"preserved"});
    for native in 1..=16 {
        let app = format!("steam_{native}");
        let id = native + 100;
        let mut row = record(&app, id);
        match native {
            1 => {}
            2 => row["lockedFields"] = json!(["series", "releaseDate"]),
            3 => row["fieldSources"] = json!({"series":"manual", "releaseDate":"manual"}),
            4 => row["igdbId"] = json!(678),
            5 => row["steamAppId"] = json!("9"),
            6 => row["notOn"] = json!(["gamedb"]),
            7 => row["sourceMatches"] = json!({"igdb":{"id":"107"}}),
            8 => row["series"] = json!("Keep this series"),
            9 => row["releaseDate"] = json!("2001-04-09"),
            10..=13 => {}
            14 => row["fieldSources"].as_object_mut().unwrap().clear(),
            15 => row["fieldSources"]["releaseDate"] = json!("manual"),
            16 => row["lockedFields"] = json!(["series"]),
            _ => unreachable!(),
        }
        before["games"][format!("sideload:{app}")] = row;
        let mut game = detail(id, &native.to_string());
        if native == 10 {
            // A pinned or formerly verified ID no longer owns this native
            // game. Never use the same title to switch to another edition.
            game["external_games"][0]["uid"] = json!("999");
        }
        if native == 11 {
            game["external_games"] = json!([]);
        }
        cache(&paths, id, &game);
    }
    let overlay = json!({"games":{
        "steam_12":{"appName":"steam_12","runner":"sideload","source":"steam","launchKind":"steam-uri","steamAppId":"999"},
        "steam_13":{"appName":"steam_13","runner":"sideload","source":"emulator","launchKind":"emulator","steamAppId":"13"}
    }});
    json_store::write(&paths.local_meta(), &overlay).unwrap();
    before["games"]["sideload:linked"] = record("linked", 101);
    before["games"]["sideload:linked"]["steamAppId"] = json!("1");
    // The exact matched detail can also be fetched when absent from disk.
    before["games"]["sideload:steam_20"] = record("steam_20", 40);
    json_store::write(&paths.metadata(), &before).unwrap();
    let before_bytes = fs::read(paths.metadata()).unwrap();
    let preview = svc.backfill_native_gamedb(false, false).unwrap();
    assert_eq!(preview.len(), 5);
    assert!(preview.iter().all(|c| c.series.is_some() && c.release_date.is_none()));
    assert_eq!(fs::read(paths.metadata()).unwrap(), before_bytes);
    assert_eq!(svc.backfill_native_gamedb(false, true).unwrap(), preview);

    let mut expected = before;
    for native in [1, 9, 14, 15, 20] {
        let row = &mut expected["games"][format!("sideload:steam_{native}")];
        row["series"] = json!("Example Series");
        row["fieldSources"]["series"] = json!("gamedb");
    }
    assert_eq!(json_store::read_value(&paths.metadata()).unwrap(), expected);
    let dates = svc.backfill_native_gamedb(true, true).unwrap();
    assert_eq!(dates.len(), 4);
    for native in [1, 8, 16, 20] {
        let row = &mut expected["games"][format!("sideload:steam_{native}")];
        row["releaseDate"] = json!("2001");
        row["fieldSources"]["releaseDate"] = json!("gamedb");
    }
    assert_eq!(json_store::read_value(&paths.metadata()).unwrap(), expected);
    let modified = json_store::mtime(&paths.metadata());
    assert!(svc.backfill_native_gamedb(true, true).unwrap().is_empty());
    assert_eq!(json_store::mtime(&paths.metadata()), modified);
    assert_eq!(fs::read(paths.metadata()).unwrap(), json_store::to_electron_store_bytes(&expected).unwrap());
    assert_eq!(json_store::read_value(&paths.local_meta()).unwrap(), overlay);
    assert_eq!(server.count(|_| true), 1, "only the missing exact detail was requested");
}

#[test]
fn game_link_and_locks_are_rechecked_at_commit_time() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let path = paths.metadata();
    json_store::write(&path, &json!({"games":{"sideload:steam_1":record("steam_1", 1),"sideload:steam_2":record("steam_2", 2)}})).unwrap();
    cache(&paths, 1, &detail(1, "1"));
    let edit = path.clone();
    let server = Server::start(move |_| {
        json_store::update_value(&edit, |f| {
            f["games"]["sideload:steam_1"]["sourceMatches"]["gamedb"]["id"] = json!("3");
            f["games"]["sideload:steam_2"]["lockedFields"] = json!(["series"]);
            f["games"]["sideload:steam_2"]["releaseDate"] = json!("2002");
            Ok(())
        })
        .unwrap();
        Resp::json(detail(2, "2"))
    });
    let svc = MetadataService::with_endpoints(paths.clone(), server.endpoints());
    svc.set_source_enabled("gamedb", true).unwrap();
    assert!(svc.backfill_native_gamedb(true, true).unwrap().is_empty());
    let file = json_store::read_value(&path).unwrap();
    assert_eq!(file["games"]["sideload:steam_2"]["releaseDate"], "2002");
    assert!(file["games"]["sideload:steam_1"].get("series").is_none());
    assert!(file["games"]["sideload:steam_2"].get("series").is_none());
}

#[test]
fn stale_and_misfiled_details_are_revalidated_by_id_and_store_without_an_overlay() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let server = Server::start(|req| match req.path() {
        // The old record lost this native ID. A historical match no longer certifies the edition.
        "/gamedb/games/1.json" => Resp::json(detail(1, "777")),
        // A server returning the wrong catalogue ID must never become a saved repair.
        "/gamedb/games/2.json" => Resp::json(detail(500, "2")),
        _ => Resp::status(500),
    });
    let svc = MetadataService::with_endpoints(paths.clone(), server.endpoints());
    let path = paths.metadata();
    let mut gog = record("300", 3);
    gog["runner"] = json!("gog");
    gog["sourceMatches"]["gamedb"]["matchedBy"] = json!("game");
    let mut gog_detail = detail(3, "300");
    gog_detail["external_games"][0]["external_game_source"]["id"] = json!(5);
    cache(&paths, 3, &gog_detail);
    let games = json!({"games":{"gog:300":gog, "sideload:steam_1":record("steam_1", 1)}});
    json_store::write(&path, &games).unwrap();
    cache(&paths, 1, &detail(1, "1"));
    fs::File::options()
        .write(true)
        .open(paths.source_cache_dir("gamedb").join("v1/games/1.json"))
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    assert!(svc.backfill_native_gamedb(false, true).is_err(), "disabled GameDB must not be contacted");
    assert_eq!(server.count(|_| true), 0);
    svc.set_source_enabled("gamedb", true).unwrap();
    svc.set_source_field_enabled("gamedb", "series", false).unwrap();
    assert!(svc.backfill_native_gamedb(false, false).unwrap().is_empty());
    assert_eq!(server.count(|_| true), 0);
    svc.set_source_field_enabled("gamedb", "series", true).unwrap();
    let changes = svc.backfill_native_gamedb(false, false).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].key, "gog:300");
    json_store::update_value(&path, |f| {
        f["games"]["sideload:steam_2"] = record("steam_2", 2);
        Ok(())
    })
    .unwrap();
    cache(&paths, 2, &detail(500, "2"));
    let before = fs::read(&path).unwrap();
    assert!(svc.backfill_native_gamedb(false, true).is_err());
    assert_eq!(fs::read(&path).unwrap(), before, "an invalid detail aborts the entire write");
    assert_eq!(server.count(|_| true), 2);
}
