use super::*;
use crate::http::{Endpoints, Http};
use heronite_data::paths::DataPaths;
use serde_json::{json, Value};

#[test]
fn platform_numbers_agree_with_the_public_catalogue() {
    // id -> name projection of https://app.lizardbyte.dev/GameDB/platforms/all.json.
    let catalogue: BTreeMap<u32, String> = serde_json::from_str(include_str!("../../../tests/fixtures/gamedb-rom/platforms.json")).unwrap();
    let systems = crate::platforms::PLATFORMS.iter().map(|p| (p.id, p.name)).chain([("nintendo_gameboycolor", "Game Boy Color")]);
    let mut seen = BTreeSet::new();
    for (id, name) in systems {
        let Some(lb) = launchbox_platforms_for_system(id).first() else { continue };
        if let Some(platform) = platform_id(id, lb) {
            assert_eq!(catalogue[&platform], name, "{id}");
            assert!(seen.insert(platform));
        }
    }
    assert_eq!(seen.len(), catalogue.len());
    assert_eq!(platform_id("nintendo_gameboy", "Nintendo Game Boy Color"), None);
    assert_eq!(platform_id("nintendo_gameboycolor", "Nintendo Game Boy"), None);
    assert_eq!(platform_id("nintendo_gameboy", "Nintendo Game Boy"), Some(33));
    assert_eq!(platform_id("nintendo_gameboycolor", "Nintendo Game Boy Color"), Some(22));
    assert_eq!(platform_id("nintendo_gameboyadvance", "Nintendo Game Boy Advance"), Some(24));
    assert_eq!(platform_id("other", "Nintendo Game Boy Advance"), None);
}

const SYSTEM: &str = "nintendo_gameboyadvance";
const TITLE: &str = "Example: Réturn";
fn lb() -> ReleaseIdentity {
    ReleaseIdentity { id: 120, platform: "Nintendo Game Boy Advance".into(), name: TITLE.into(), released: Some("2001-06-25".into()) }
}

fn game(id: u64, platforms: &[u32], dates: Value) -> Value {
    json!({"id":id, "name":"Example Return", "platforms": platforms, "release_dates": dates, "collections":[{"name":"Example"}]})
}

fn answer(rows: &[Value]) -> Lookup<RomSeries> {
    let temp = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(temp.path());
    let http = Http::new(Endpoints::default());
    let ctx = SourceContext::new(&paths, &http);
    let mut bucket = BTreeMap::new();
    for row in rows {
        let id = row["id"].as_u64().unwrap();
        bucket.insert(id, json!({"name":row["name"]}));
        save(&detail_path(&ctx, id), row);
    }
    save(&root(&ctx).join("buckets/ex.json"), &bucket);
    GameDbState::default().rom_series(&ctx, SYSTEM, &lb(), true)
}

#[test]
fn only_the_unique_full_title_on_the_right_system_and_year_is_eligible() {
    let base = game(8, &[24, 41], json!([{"platform":24, "y":2001}, {"platform":41, "y":2015}]));
    let port = game(1, &[41], json!([{"platform":41, "y":2001}]));
    let newer = game(2, &[24, 130], json!([{"platform":24, "y":2002}, {"platform":130, "y":2001}]));
    let mut other_edition = base.clone();
    other_edition["id"] = json!(9);
    other_edition["name"] = json!("Example Return+");
    assert!(matches!(answer(&[port, newer, other_edition, base]), Lookup::Found(RomSeries::Matched {id:8,series}) if series=="Example"));
}

#[test]
fn missing_evidence_and_duplicate_exact_rows_cannot_break_a_tie() {
    let good = game(12, &[24], json!([{"y":2001}]));
    let uncertain = [
        game(1, &[], json!([{"platform":24, "y":2001}])),
        game(1, &[24], json!([])),
        game(1, &[24, 41], json!([{"platform":null, "y":2001}])), // genuinely unknown in the downloaded detail
        game(1, &[24], json!([{"platform":24, "date":1619827200, "y":2001}])),
        game(1, &[24], json!([{"platform":24, "y":2001}])),
    ];
    for row in uncertain {
        assert!(matches!(answer(&[good.clone(), row]), Lookup::Found(RomSeries::Ambiguous)));
    }

    let mut franchise_only = good;
    franchise_only["collections"] = json!([]);
    franchise_only["franchise"] = json!({"name":"Example"});
    assert!(matches!(answer(std::slice::from_ref(&franchise_only)), Lookup::Found(RomSeries::Ambiguous)));
    franchise_only["franchise"] = Value::Null;
    assert!(matches!(answer(&[franchise_only]), Lookup::NotFound));
}

#[test]
fn a_platform_day_breaks_only_conclusive_year_ties() {
    let stamp = |date| NaiveDate::from_ymd_opt(2001, 6, date).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
    let row = |id, date: i64| game(id, &[24], json!([{"platform":24,"date":date,"y":2001}]));
    let on_day = row(2, stamp(25));
    let next_day = row(1, stamp(26));
    assert!(matches!(answer(&[next_day.clone(), on_day.clone()]), Lookup::Found(RomSeries::Matched { id: 2, .. })));
    assert!(matches!(answer(&[row(1, stamp(25)), on_day.clone()]), Lookup::Found(RomSeries::Ambiguous)));
    assert!(matches!(answer(&[game(1, &[24], json!([{"y":2001}])), on_day.clone()]), Lookup::Found(RomSeries::Ambiguous)));

    let mut port = on_day;
    port["slug"] = json!("example-return-handheld-port");
    assert!(matches!(answer(&[next_day, port]), Lookup::Found(RomSeries::Matched { id: 1, .. })));
    let mut multi = game(1, &[24, 41], json!([{"platform":41,"date":stamp(25),"y":2001}]));
    multi["first_release_date"] = json!(stamp(25));
    assert!(matches!(answer(&[multi]), Lookup::Found(RomSeries::Ambiguous)));
}

#[test]
fn offline_accepts_an_expired_complete_snapshot_and_rejects_missing_or_conflicting_details() {
    let temp = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(temp.path());
    let http = Http::new(Endpoints::default());
    let ctx = SourceContext::new(&paths, &http);
    let state = GameDbState::default();
    let read = || state.rom_series(&ctx, SYSTEM, &lb(), true);
    let path = root(&ctx).join("buckets/ex.json");
    save(&path, &json!({"8":{"name":TITLE}}));
    let expired = std::time::SystemTime::now() - FRESH - MISS_FRESH;
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(expired).unwrap();
    assert!(matches!(read(), Lookup::Unreachable));
    let path = detail_path(&ctx, 8);
    let released = json!([{"platform":24,"y":2001}]);
    save(&path, &game(9, &[24], released.clone()));
    assert!(matches!(read(), Lookup::Unreachable));
    save(&path, &game(8, &[24], released));
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(expired).unwrap();
    assert!(matches!(read(), Lookup::Found(RomSeries::Matched { id: 8, .. })));
    assert!(matches!(state.rom_series(&ctx, "nintendo_gameboy", &lb(), true), Lookup::Skipped));
    assert!(matches!(state.rom_series(&ctx, SYSTEM, &ReleaseIdentity { released: None, ..lb() }, true), Lookup::Skipped));
    assert!(matches!(
        state.rom_series(&ctx, SYSTEM, &ReleaseIdentity { name: "Example Remastered".into(), ..lb() }, true),
        Lookup::Skipped
    ));
}

#[test]
fn an_old_multiplatform_detail_needs_a_single_release_platform_upgrade() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("8.json");
    let old = game(8, &[24, 41], json!([{"date":992217600,"y":2001}]));
    save(&path, &old);
    let row: Game = fresh(&path, FRESH).unwrap();
    assert!(row.needs_release_platforms(24));
    assert!(missing_platform_columns(&path).unwrap());
    // A new download which itself lacks a platform still writes that fact,
    // so a later run cannot fetch it again merely because the data is sparse.
    save(&path, &row);
    assert!(!missing_platform_columns(&path).unwrap());
}

#[test]
fn incomplete_legacy_evidence_can_be_retried_offline_but_a_catalogue_conflict_completes_the_lookup() {
    let temp = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(temp.path());
    let http = Http::new(Endpoints::default());
    let ctx = SourceContext::new(&paths, &http);
    let state = GameDbState::default();
    let bucket = root(&ctx).join("buckets/ex.json");
    save(&bucket, &json!({"8":{"name":TITLE}}));
    let path = detail_path(&ctx, 8);
    let mut old = game(8, &[24, 41], json!([{"date":992217600,"y":2001}]));
    save(&path, &old);
    let expired = std::time::SystemTime::now() - FRESH - MISS_FRESH;
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(expired).unwrap();
    assert!(matches!(state.rom_series(&ctx, SYSTEM, &lb(), true), Lookup::Unreachable));

    old["name"] = json!("Different release");
    save(&path, &old);
    // The fresh detail postdates the bucket: the completed catalogue responses
    // disagree. Resuming the batch immediately cannot resolve this entry.
    assert!(matches!(state.rom_series(&ctx, SYSTEM, &lb(), false), Lookup::Found(RomSeries::Ambiguous)));
}
