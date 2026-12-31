//! Replays trimmed public LaunchBox/GameDB records through the maintenance
//! service and the Collection's actual Series A–Z comparator. See the
//! benchmark notes alongside the fixtures for sampling and reproduction.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use super::common::{Resp, Server};
use heronite_data::{json_store, organize::sort_series_release, paths::DataPaths, Library};
use heronite_metadata::{launchbox, service::RomSeriesOptions, sources::download::DownloadProgress, MetadataService};
use serde_json::{json, Value};

const TRILOGY: &[i64] = &[3349, 3350, 5476];
const MIXED: &[i64] = &[
    160205, 167088, 452984, 21670, 22244, 172066, 178544, 196835, 458191, 22117, 167495, 132458, 2650, 286, 446842, 34391, 21244, 185712,
    12823, 30578, 3633, 5848, 457873, 133463,
];

fn sample_library(paths: &DataPaths, ids: &[i64]) -> HashMap<String, String> {
    let archive = paths.root.join("sample.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
    zip.start_file("Metadata.xml", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(include_bytes!("../fixtures/rom-series/Metadata.xml")).unwrap();
    zip.finish().unwrap();
    let index = launchbox::LaunchBox::index_path(paths);
    fs::create_dir_all(index.parent().unwrap()).unwrap();
    launchbox::build(&archive, &index, &DownloadProgress::new()).unwrap();
    let index = launchbox::index::Index::open(&index).unwrap();
    let mut sideload = vec![];
    let mut meta = json!({});
    let mut records = json!({});
    let mut systems = HashMap::new();
    for &id in ids {
        let row = index.game(id).unwrap().unwrap();
        let (platform, ext) = match row.platform.as_str() {
            "Nintendo Game Boy" => ("nintendo_gameboy", "gb"),
            "Nintendo Game Boy Color" => ("nintendo_gameboycolor", "gbc"),
            "Nintendo Game Boy Advance" => ("nintendo_gameboyadvance", "gba"),
            "Super Nintendo Entertainment System" => ("nintendo_super_nes", "sfc"),
            "Sega Genesis" => ("sega_genesis", "md"),
            "Sony Playstation" => ("sony_playstation", "chd"),
            other => panic!("missing sample system {other}"),
        };
        let app = format!("rom_{id}");
        systems.insert(format!("sideload_{app}"), platform.to_owned());
        sideload.push(json!({"app_name":app,"runner":"sideload","title":row.name,"install":{}}));
        meta[&app] = json!({"appName":app,"runner":"sideload","source":"emulator","launchKind":"emulator","platformId":platform,
            "title":row.name,"selectedRomPath":format!("/sample/{id}.{ext}")});
        records[format!("sideload:{app}")] = json!({"appName":app,"runner":"sideload","releaseDate":row.released,
            "fieldSources":{"releaseDate":"launchbox"},"sourceMatches":{"launchbox":{"id":id.to_string(),"matchedBy":"exactTitle"}},
            "logoUrl":"file:///sample/logo.png","lockedFields":["logo"],"otherProviderPayload":{"untouched":true}});
    }
    json_store::write(&paths.sideload_library(), &json!({"games":sideload})).unwrap();
    json_store::write(&paths.local_meta(), &json!({"games":meta})).unwrap();
    json_store::write(&paths.metadata(), &json!({"games":records})).unwrap();
    systems
}

fn server(full_snapshot: Option<PathBuf>) -> (Server, Arc<AtomicUsize>) {
    let routes: Value = serde_json::from_str(include_str!("../fixtures/rom-series/catalogue.json")).unwrap();
    let received = Arc::new(AtomicUsize::new(0));
    let tally = received.clone();
    let server = Server::start(move |request| {
        let path = request.path().strip_prefix("/gamedb/").and_then(|path| path.strip_suffix(".json")).unwrap();
        let (kind, id) = path.split_once('/').unwrap();
        let fixture = routes.get(kind).and_then(|entries| entries.get(id)).expect("unexpected GameDB request");
        let response = match &full_snapshot {
            Some(root) => Resp::raw_json(fs::read_to_string(root.join(kind).join(format!("{id}.json"))).unwrap()),
            None => Resp::json(fixture),
        };
        tally.fetch_add(response.body.len(), Ordering::Relaxed);
        response
    });
    (server, received)
}

fn sorted_titles(lib: &Library) -> Vec<&str> {
    let mut games: Vec<_> = lib.games.iter().map(AsRef::as_ref).collect();
    sort_series_release(&mut games, false);
    games.into_iter().map(|g| g.title.as_str()).collect()
}

#[test]
fn gba_trilogy_sorts_chronologically_after_series_only_fill() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(tmp.path());
    let systems = sample_library(&paths, TRILOGY);
    let (server, _) = server(None);
    let service = MetadataService::with_endpoints(paths.clone(), server.endpoints());
    service.set_source_enabled("gamedb", true).unwrap();
    let library = Library::load(&paths).unwrap();
    let titles = ["Castlevania: Aria of Sorrow", "Castlevania: Circle of the Moon", "Castlevania: Harmony of Dissonance"];
    assert_eq!(sorted_titles(&library), titles);
    let paths_before = fs::read(paths.local_meta()).unwrap();
    let mut expected = json_store::read_value(&paths.metadata()).unwrap();
    for record in expected["games"].as_object_mut().unwrap().values_mut() {
        record["series"] = json!("Castlevania");
        record["fieldSources"]["series"] = json!("gamedb");
    }
    let report =
        service.fill_emulated_series(&library.games, &systems, RomSeriesOptions { apply: true, ..Default::default() }, &|| false).unwrap();
    assert_eq!(report.changes.len(), 3);
    assert_eq!(json_store::read_value(&paths.metadata()).unwrap(), expected);
    assert_eq!(fs::read(paths.local_meta()).unwrap(), paths_before);
    assert_eq!(sorted_titles(&Library::load(&paths).unwrap()), [titles[1], titles[2], titles[0]]);
    assert_eq!(server.count(|r| r.path().contains("/buckets/")), 1);
    assert_eq!(server.count(|r| r.path().contains("/games/")), 8);
}

#[test]
#[ignore = "timed rate-limit replay (tests/fixtures/rom-series/README.md)"]
fn benchmark_mixed_system_rom_series() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(tmp.path());
    let systems = sample_library(&paths, MIXED);
    let library = Library::load(&paths).unwrap();
    assert_eq!(library.games.len(), MIXED.len());
    let before = fs::read(paths.metadata()).unwrap();
    let (server, received) = server(std::env::var_os("HERONITE_BENCH_GAMEDB_DIR").map(PathBuf::from));
    let service = MetadataService::with_endpoints(paths.clone(), server.endpoints());
    service.set_source_enabled("gamedb", true).unwrap();
    let start = Instant::now();
    let cold = service.fill_emulated_series(&library.games, &systems, RomSeriesOptions::default(), &|| false).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(cold.unavailable, 0);
    assert_eq!(cold.inspected, MIXED.len());
    assert_eq!((cold.matched, cold.ambiguous, cold.skipped, cold.changed), (6, 2, 16, 0));
    let requests = server.log.lock().clone();
    let buckets = requests.iter().filter(|r| r.path().contains("/buckets/")).count();
    let details = requests.iter().filter(|r| r.path().contains("/games/")).count();
    let distinct: HashSet<_> = requests.iter().map(|r| r.path()).collect();
    assert_eq!(requests.len(), distinct.len());
    assert_eq!((buckets, details), (15, 33));
    assert_eq!(buckets + details, requests.len());
    let bytes = received.load(Ordering::Relaxed);
    eprintln!("cold {elapsed:?}, {buckets} buckets, {details} details, {bytes} bytes: {cold:?}");
    let restarted = MetadataService::with_endpoints(paths.clone(), server.endpoints());
    let start = Instant::now();
    let warm = restarted
        .fill_emulated_series(&library.games, &systems, RomSeriesOptions { offline: true, ..Default::default() }, &|| false)
        .unwrap();
    eprintln!("offline replay {:?}", start.elapsed());
    assert_eq!(warm.changes, cold.changes);
    assert_eq!((warm.ambiguous, warm.unavailable), (cold.ambiguous, 0));
    assert_eq!(server.count(|_| true), requests.len());
    assert_eq!(fs::read(paths.metadata()).unwrap(), before);
}
