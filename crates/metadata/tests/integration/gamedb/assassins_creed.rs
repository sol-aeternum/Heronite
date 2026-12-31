//! Public, offline sample. The six projected detail records come from
//! https://app.lizardbyte.dev/GameDB/games/{id}.json. They retain the Steam
//! association, collections, franchises, platforms, earliest release and
//! earliest Windows release. No user paths or account data are included.

use super::super::common::{Resp, Server};
use heronite_data::{json_store, library::Library, organize::sort_series_release, paths::DataPaths};
use heronite_metadata::MetadataService;
use serde_json::{json, Value};

fn sorted(paths: &DataPaths) -> Vec<(String, String, Option<String>)> {
    let lib = Library::load(paths).unwrap();
    let mut games: Vec<_> = lib.games.iter().map(AsRef::as_ref).collect();
    sort_series_release(&mut games, false);
    games.iter().map(|g| (g.title.clone(), g.release_date().unwrap().to_owned(), g.metadata.as_ref().unwrap().series.clone())).collect()
}

#[test]
fn assassins_creed_steam_sample_sorts_by_matched_edition_date() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let server = Server::start(|_| Resp::status(500));
    let svc = MetadataService::with_endpoints(paths.clone(), server.endpoints());
    svc.set_source_enabled("gamedb", true).unwrap();
    let details: Vec<Value> = serde_json::from_str(include_str!("../../fixtures/gamedb/assassins-creed.json")).unwrap();
    let mut entries = Vec::new();
    let mut saved = json!({"games": {}});
    for detail in &details {
        let id = detail["id"].as_u64().unwrap();
        let app = format!("steam_{}", detail["external_games"][0]["uid"].as_str().unwrap());
        let title = &detail["name"];
        entries.push(json!({"runner":"sideload", "app_name":app, "title":title, "install":{}}));
        // Recreate the single-collection policy and later platform dates.
        let windows = detail["release_dates"].as_array().unwrap().iter().find(|r| r["platform"] == 6).unwrap();
        let date = chrono::DateTime::from_timestamp(windows["date"].as_i64().unwrap(), 0).unwrap().date_naive();
        let mut row = json!({
            "appName":app, "runner":"sideload", "title":title, "releaseDate":date.to_string(),
            "fieldSources":{"releaseDate":"steam"}, "sourceMatches":{"gamedb":{"id":id.to_string(),"matchedBy":"steamId"}}
        });
        if detail["collections"].as_array().unwrap().len() == 1 {
            row["series"] = detail["collections"][0]["name"].clone();
            row["fieldSources"]["series"] = json!("gamedb");
        }
        saved["games"][format!("sideload:{app}")] = row;
        json_store::write(&paths.source_cache_dir("gamedb").join(format!("v1/games/{id}.json")), detail).unwrap();
    }
    json_store::write(&paths.sideload_library(), &json!({"games":entries})).unwrap();
    json_store::write(&paths.metadata(), &saved).unwrap();

    let before = sorted(&paths);
    let names = |rows: &[(String, String, Option<String>)]| rows.iter().map(|(title, _, _)| title.clone()).collect::<Vec<_>>();
    let cut = "Assassin's Creed: Director's Cut Edition";
    let ii = "Assassin's Creed II";
    let brotherhood = "Assassin's Creed Brotherhood";
    let revelations = "Assassin's Creed Revelations";
    let iii = "Assassin's Creed III";
    let iv = "Assassin's Creed IV Black Flag";
    assert_eq!(names(&before), [cut, iii, iv, ii, brotherhood, revelations]);
    assert!(before[3..].iter().all(|(_, _, series)| series.is_none()));

    let preview = svc.backfill_native_gamedb(true, false).unwrap();
    assert_eq!(preview.iter().filter(|change| change.series.is_some()).count(), 3);
    assert_eq!(preview.iter().filter(|change| change.release_date.is_some()).count(), 5);
    assert_eq!(sorted(&paths), before);
    assert_eq!(svc.backfill_native_gamedb(true, true).unwrap(), preview);
    let after = sorted(&paths);
    assert_eq!(names(&after), [cut, ii, brotherhood, revelations, iii, iv]);
    assert!(after.iter().all(|(_, _, series)| series.as_deref() == Some("Assassin's Creed")));
    assert_eq!(
        after.iter().map(|(_, date, _)| date.as_str()).collect::<Vec<_>>(),
        ["2008-04-08", "2009-11-17", "2010-11-16", "2011-11-14", "2012-10-30", "2013-10-29"]
    );
    assert!(svc.backfill_native_gamedb(true, true).unwrap().is_empty());
    assert_eq!(server.count(|_| true), 0);
    for (stage, rows) in [("Before", before), ("After", after)] {
        println!("{stage} (Series A–Z)");
        for (title, date, series) in rows {
            println!("{date}  {title}  [{}]", series.as_deref().unwrap_or("standalone"));
        }
    }
}
