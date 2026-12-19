//! Remove RetroAchievements' synthetic client warnings from old local copies.
//! Work on the raw documents so even fields from a newer Heronite survive.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use heronite_data::{json_store, paths::DataPaths};
use serde_json::Value;

use crate::model::{AchievementSet, GameAchievements, Source};
use crate::store::{safe_component, Summary};

// V1 could leave 0/0 RA index lines; those libraries need the repair too.
const MARKER: &str = ".retro-warnings-v2";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetroWarningsReport {
    pub games_changed: usize,
    pub warnings_removed: usize,
    pub summaries_changed: usize,
}

/// Cheap startup check. A new library has no old copies to repair.
pub fn needs_retro_warnings(paths: &DataPaths) -> bool {
    let dir = paths.achievements_dir();
    dir.is_dir() && !dir.join(MARKER).is_file()
}

/// Repairs the local copies and existing RA index lines without a source
/// refresh. Call before the app opens the library or starts writing to it.
/// A later run reconciles even clean copies with an index left by an
/// interrupted migration; the marker is written last.
pub fn retro_warnings(paths: &DataPaths) -> Result<RetroWarningsReport> {
    let dir = paths.achievements_dir();
    let mut report = RetroWarningsReport::default();
    if !dir.exists() {
        return Ok(report);
    }
    let marker = dir.join(MARKER);
    // A forced rerun (e.g. after restoring a backup) must be retryable too.
    if marker.exists() {
        fs::remove_file(&marker)?;
    }
    let index_file = dir.join("index.json");
    let mut index = json_store::read_value(&index_file)?;
    if !index.is_null() && !index.is_object() {
        bail!("achievements index is not an object");
    }
    let mut keys = HashMap::<String, String>::new();
    let mut all_keys = HashSet::new();
    let mut ambiguous = HashSet::new();
    if let Some(games) = index.get("games") {
        let games = games.as_object().context("achievements index games is not an object")?;
        for (key, line) in games {
            let safe = safe_component(key);
            if !all_keys.insert(safe.clone()) {
                ambiguous.insert(safe.clone());
            }
            if line.get("source").and_then(Value::as_str) == Some("retroachievements") {
                keys.insert(safe, key.clone());
            }
        }
    }

    let files = cache_files(&dir)?;
    // The index uses unsanitized game keys, while the files use safe names.
    // If several files or logical game keys could own an index line, don't
    // guess which one is right.
    let mut seen = HashSet::new();
    for (key, _) in &files {
        if keys.contains_key(key) && !seen.insert(key) {
            ambiguous.insert(key.clone());
        }
    }

    // Most games still have RA achievements, or no achievements at all.
    // Read the Collection and preferences only if a fallback is possible.
    let mut orders = None;
    let mut source_order = |key: &str| -> Result<Vec<Source>> {
        let orders = orders.get_or_insert_with(|| crate::target::library_orders(paths));
        let orders = orders.as_ref().map_err(|e| anyhow!("reading the Collection's achievement sources: {e:#}"))?;
        // A game no longer in the Collection has no current targets. Its
        // cache remains intact; the obsolete RA index line can be removed.
        Ok(orders.get(key).cloned().unwrap_or_default())
    };
    let mut failures = Vec::new();
    for (key, file) in files {
        let result = if keys.contains_key(&key) && ambiguous.contains(&key) {
            Err(anyhow!("ambiguous achievements index key {key}"))
        } else {
            repair_file(&file, keys.get(&key).map(String::as_str), &mut index, &mut report, &mut source_order)
        };
        if let Err(e) = result {
            failures.push(e.context(format!("repairing {}", file.display())));
        }
    }
    if report.summaries_changed > 0 {
        json_store::write(&index_file, &index)?;
    }
    // A bad game must not block independent repairs or be overwritten.
    // The next start retries unresolved files without rewriting clean ones.
    if !failures.is_empty() {
        for failure in &failures {
            log::warn!("{failure:#}");
        }
        bail!(
            "repaired {} achievement caches, removed {} warnings, updated {} RA index lines; {} files unresolved",
            report.games_changed,
            report.warnings_removed,
            report.summaries_changed,
            failures.len()
        );
    }
    json_store::write(&marker, &true)?;
    Ok(report)
}

fn cache_files(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    for runner in fs::read_dir(dir)? {
        let runner = runner?;
        if !runner.file_type()?.is_dir() {
            continue;
        }
        let name = runner.file_name();
        let Some(name) = name.to_str() else { continue };
        for file in fs::read_dir(runner.path())? {
            let file = file?;
            let path = file.path();
            if !file.file_type()?.is_file() || path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            files.push((format!("{name}_{stem}"), path));
        }
    }
    Ok(files)
}

fn repair_file(
    file: &Path,
    key: Option<&str>,
    index: &mut Value,
    report: &mut RetroWarningsReport,
    source_order: &mut impl FnMut(&str) -> Result<Vec<Source>>,
) -> Result<()> {
    let mut doc = json_store::read_value(file)?;
    if !doc.is_null() && !doc.is_object() {
        bail!("achievement cache is not an object");
    }
    let mut removed = 0;
    let mut ra_set = None;
    if let Some(sets) = doc.get_mut("sets") {
        let sets = sets.as_array_mut().context("achievement sets is not an array")?;
        for set in sets {
            if set.get("source").and_then(Value::as_str) != Some("retroachievements") {
                continue;
            }
            let achievements = set.get_mut("achievements").and_then(Value::as_array_mut).context("RA achievements is not an array")?;
            let before = achievements.len();
            achievements.retain(|a| !a.get("id").and_then(Value::as_str).is_some_and(|id| Source::RetroAchievements.is_client_warning(id)));
            removed += before - achievements.len();

            // The first set of the source is the one the normal model uses.
            if key.is_some() && ra_set.is_none() {
                ra_set = Some(serde_json::from_value::<AchievementSet>(set.clone())?);
            }
        }
    }
    // Stage the index update until this file has been repaired successfully.
    // An invalid index line or a failed cache write leaves its original line.
    // Without a cached RA set, only a legacy 0/0 line is evidence of the
    // warning-accounting defect. Leave other stale summaries alone.
    let key = key.filter(|key| {
        let line = &index["games"][*key];
        ra_set.is_some() || (line["total"].as_u64() == Some(0) && line["unlocked"].as_u64() == Some(0))
    });
    let updated_line = if let Some(key) = key {
        let summary = repaired_summary(&doc, ra_set, key, source_order)?;
        repair_summary_line(&index["games"][key], summary.as_ref())?.map(|change| (key, change))
    } else {
        None
    };
    if removed > 0 {
        json_store::write(file, &doc)?;
        report.games_changed += 1;
        report.warnings_removed += removed;
    }
    if let Some((key, change)) = updated_line {
        match change {
            IndexChange::Replace(line) => index["games"][key] = line,
            IndexChange::Remove => {
                index["games"].as_object_mut().expect("validated index games").shift_remove(key);
            }
        }
        report.summaries_changed += 1;
    }
    Ok(())
}

fn repaired_summary(
    doc: &Value,
    ra_set: Option<AchievementSet>,
    key: &str,
    source_order: &mut impl FnMut(&str) -> Result<Vec<Source>>,
) -> Result<Option<Summary>> {
    // RA was the selected source of this index line. If it still has
    // achievements, repair its derived counts rather than changing sources.
    if let Some(set) = ra_set.filter(|s| !s.achievements.is_empty()) {
        let game = GameAchievements { sets: vec![set], ..Default::default() };
        return Ok(Summary::of(&game, &[Source::RetroAchievements]));
    }

    // With no real RA achievements, the existing index line is obsolete.
    // The normal model never indexes an empty set. If there are any other
    // known nonempty sets, apply the same configured targets/order as the
    // Collection; don't choose a provider merely because it is cached.
    let game: GameAchievements = if doc.is_null() { GameAchievements::default() } else { serde_json::from_value(doc.clone())? };
    if game.sets.iter().all(|set| set.achievements.is_empty()) {
        return Ok(None);
    }
    let order = source_order(key)?;
    Ok(Summary::of(&game, &order))
}

enum IndexChange {
    Replace(Value),
    Remove,
}

fn repair_summary_line(line: &Value, summary: Option<&Summary>) -> Result<Option<IndexChange>> {
    let old: Summary = serde_json::from_value(line.clone())?;
    let Some(summary) = summary else { return Ok(Some(IndexChange::Remove)) };
    if old == *summary {
        return Ok(None);
    }
    let mut line = line.clone();
    let out = line.as_object_mut().context("achievement index line is not an object")?;
    if old.source != summary.source {
        out.insert("source".into(), serde_json::to_value(summary.source)?);
    }
    if old.total != summary.total {
        out.insert("total".into(), summary.total.into());
    }
    if old.unlocked != summary.unlocked {
        out.insert("unlocked".into(), summary.unlocked.into());
    }
    // Preserve all fields the model does not know, even when another
    // source becomes primary. Remove computed fields that no longer apply.
    for (key, changed, value) in [
        ("points", old.points != summary.points, serde_json::to_value(summary.points)?),
        ("lastUnlockedAt", old.last_unlocked_at != summary.last_unlocked_at, serde_json::to_value(summary.last_unlocked_at)?),
    ] {
        if changed {
            if value.is_null() {
                out.shift_remove(key);
            } else {
                out.insert(key.into(), value);
            }
        }
    }
    Ok(Some(IndexChange::Replace(line)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{game_file, read, read_index};
    use serde_json::json;

    const AT: &str = "2026-01-02T03:04:05Z";
    const LATER: &str = "2026-08-02T03:04:05Z";
    const RA: &str = "retroachievements";

    fn set(source: &str, achievements: Value) -> Value {
        json!({"source": source, "externalId": "55", "fetchedAt": AT, "achievements": achievements, "futureSet": {"x": 1}})
    }

    fn warning() -> Value {
        json!({"id": "101000001", "name": "Warning: Unknown Emulator", "unlocked": true, "points": 0, "rarity": 0.0,
            "unlockedAt": LATER, "noticedAt": LATER})
    }

    fn genuine() -> Value {
        json!({"id": "18", "name": "Real", "unlocked": true, "points": 0, "rarity": 0.0,
            "unlockedAt": AT, "noticedAt": AT, "hardcore": true, "futureAchievement": ["keep"]})
    }

    fn index_line(source: &str, total: usize, unlocked: usize, points: Value, last: &str) -> Value {
        json!({"source": source, "total": total, "unlocked": unlocked, "points": points, "lastUnlockedAt": last, "futureSummary": {"keep": true}})
    }

    #[test]
    fn retro_warning_repair_preserves_library_data_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        // Missing library is a no-op, not a newly created achievements folder.
        assert!(!needs_retro_warnings(&paths));
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport::default());
        assert!(!paths.achievements_dir().exists());

        let mixed = game_file(&paths, "sideload", "A/B");
        let only = game_file(&paths, "sideload", "warning-only");
        let non_ra = game_file(&paths, "gog", "51");
        let other_primary = game_file(&paths, "sideload", "steam-primary");
        let ra_set = set(RA, json!([genuine(), warning(), {"id": "19", "name": "Locked", "points": 5}]));
        let steam_set = set("steam", json!([warning()]));
        let unknown_set = set("future-provider", json!([warning()]));
        let mut mixed_doc = json!({"sets": [ra_set, steam_set, unknown_set], "retroGameId": 55, "emptyAt": {"gog": AT, "future": AT},
            "local": {"off": true},"futureRoot": [1,2,3]});
        let mut only_doc = json!({"sets": [set(RA, json!([warning()]))], "retroGameId": 55});
        let non_ra_doc = json!({"sets": [set("gog", json!([warning()]))]});
        let mut other_primary_doc = json!({"sets": [set("steam", json!([genuine()])), set(RA, json!([warning()]))]});
        json_store::write(&mixed, &mixed_doc).unwrap();
        json_store::write(&only, &only_doc).unwrap();
        json_store::write(&non_ra, &non_ra_doc).unwrap();
        json_store::write(&other_primary, &other_primary_doc).unwrap();
        let mut index = json!({"games": {
            "sideload_A/B": index_line(RA, 3, 2, json!([0,5]), LATER),
            "sideload_warning-only": index_line(RA, 1, 1, json!([0,0]), LATER),
            "gog_51": index_line("gog",1,1,json!([0,0]),LATER),
            "sideload_steam-primary": index_line("steam",1,1,json!([0,0]),AT),
            "future": {"source": "future-provider", "other": 5}
        }, "futureIndex": {"keep": true}});
        let index_file = paths.achievements_dir().join("index.json");
        json_store::write(&index_file, &index).unwrap();
        let non_ra_bytes = fs::read(&non_ra).unwrap();
        assert!(needs_retro_warnings(&paths));
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport { games_changed: 3, warnings_removed: 3, summaries_changed: 2 });
        assert!(!needs_retro_warnings(&paths));

        mixed_doc["sets"][0]["achievements"].as_array_mut().unwrap().remove(1);
        only_doc["sets"][0]["achievements"] = json!([]);
        other_primary_doc["sets"][1]["achievements"] = json!([]);
        assert_eq!(json_store::read_value(&mixed).unwrap(), mixed_doc);
        assert_eq!(json_store::read_value(&only).unwrap(), only_doc);
        assert_eq!(json_store::read_value(&other_primary).unwrap(), other_primary_doc);
        assert_eq!(fs::read(&non_ra).unwrap(), non_ra_bytes);
        index["games"]["sideload_A/B"] = index_line(RA, 2, 1, json!([0, 5]), AT);
        index["games"].as_object_mut().unwrap().shift_remove("sideload_warning-only");
        assert_eq!(json_store::read_value(&index_file).unwrap(), index);

        let game = read(&paths, "sideload", "A/B");
        let ra = game.set(Source::RetroAchievements).unwrap();
        assert_eq!((ra.total(), ra.unlocked(), ra.rare_unlocked(), ra.points()), (2, 1, 1, Some((0, 5))));
        assert_eq!(ra.recent()[0].id, "18");
        assert_eq!(ra.recent()[0].unlocked_at.unwrap().to_rfc3339(), "2026-01-02T03:04:05+00:00");
        assert_eq!(game.retro_game_id, Some(55));
        assert!(read(&paths, "sideload", "warning-only").primary(&[Source::RetroAchievements]).is_none());
        assert!(!read_index(&paths).games.contains_key("sideload_warning-only"));

        let files = [mixed, only, other_primary, non_ra, index_file];
        let before: Vec<_> = files.iter().map(|f| (fs::read(f).unwrap(), fs::metadata(f).unwrap().modified().unwrap())).collect();
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport::default());
        for (file, (bytes, modified)) in files.iter().zip(before) {
            assert_eq!(fs::read(file).unwrap(), bytes);
            assert_eq!(fs::metadata(file).unwrap().modified().unwrap(), modified);
        }
    }

    #[test]
    fn repairs_a_stale_index_after_interruption_and_keeps_equal_timestamps_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let file = game_file(&paths, "sideload", "clean");
        let doc = json!({"sets": [set(RA, json!([genuine()]))]});
        json_store::write(&file, &doc).unwrap();
        let bytes = fs::read(&file).unwrap();
        let index_file = paths.achievements_dir().join("index.json");
        // Cache already repaired, index still includes an unlocked warning.
        let line = index_line(RA, 2, 2, json!([0, 0]), "2026-01-02T03:04:05+00:00");
        json_store::write(&index_file, &json!({"games": {"sideload_clean": line}})).unwrap();
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport { games_changed: 0, warnings_removed: 0, summaries_changed: 1 });
        assert_eq!(fs::read(file).unwrap(), bytes);
        assert_eq!(
            json_store::read_value(&index_file).unwrap()["games"]["sideload_clean"],
            index_line(RA, 1, 1, json!([0, 0]), "2026-01-02T03:04:05+00:00")
        );
    }

    #[test]
    fn failed_rerun_invalidates_marker_without_rewriting_invalid_index_or_cache() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let file = game_file(&paths, "sideload", "safe");
        let doc = json!({"sets": [set(RA, json!([warning()]))]});
        json_store::write(&file, &doc).unwrap();
        // No index: repair the cache, without inventing a primary source.
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport { games_changed: 1, warnings_removed: 1, summaries_changed: 0 });
        assert!(!needs_retro_warnings(&paths));
        let index_file = paths.achievements_dir().join("index.json");
        assert!(!index_file.exists());
        json_store::write(&file, &doc).unwrap();
        let bytes = fs::read(&file).unwrap();
        fs::write(&index_file, "{invalid").unwrap();
        assert!(retro_warnings(&paths).is_err());
        assert!(needs_retro_warnings(&paths));
        assert_eq!(fs::read(&file).unwrap(), bytes);
        assert_eq!(fs::read_to_string(index_file).unwrap(), "{invalid");
    }

    #[test]
    fn repairs_safe_files_despite_malformed_or_ambiguous_pairs() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let ambiguous = game_file(&paths, "sideload", "A?B");
        let safe = game_file(&paths, "sideload", "safe");
        let malformed = game_file(&paths, "sideload", "invalid");
        let bad_summary = game_file(&paths, "sideload", "bad-summary");
        let doc = json!({"sets": [set(RA, json!([warning()]))]});
        json_store::write(&ambiguous, &doc).unwrap();
        json_store::write(&safe, &doc).unwrap();
        json_store::write(&bad_summary, &doc).unwrap();
        fs::write(&malformed, "{invalid").unwrap();
        let index_file = paths.achievements_dir().join("index.json");
        let mut index = json!({"games": {
            "sideload_A?B": index_line(RA, 1, 1, json!([0,0]), LATER),
            "sideload_A/B": index_line("steam", 1, 1, json!([0,0]), LATER),
            "sideload_safe": index_line(RA, 1, 1, json!([0,0]), LATER),
            "sideload_invalid": index_line(RA, 1, 1, json!([0,0]), LATER),
            "sideload_bad-summary": {"source": RA, "futureSummary": true}
        }});
        json_store::write(&index_file, &index).unwrap();

        let error = retro_warnings(&paths).unwrap_err();
        assert!(error.to_string().contains("3 files unresolved"));
        assert!(needs_retro_warnings(&paths));
        assert_eq!(json_store::read_value(&ambiguous).unwrap(), doc);
        assert_eq!(fs::read_to_string(&malformed).unwrap(), "{invalid");
        assert_eq!(json_store::read_value(&bad_summary).unwrap(), doc);
        let repaired = json!({"sets": [set(RA, json!([]))]});
        assert_eq!(json_store::read_value(&safe).unwrap(), repaired);
        index["games"].as_object_mut().unwrap().shift_remove("sideload_safe");
        assert_eq!(json_store::read_value(&index_file).unwrap(), index);

        // Retrying repairs the newly resolvable pairs and not the safe file.
        index["games"].as_object_mut().unwrap().shift_remove("sideload_A/B");
        index["games"]["sideload_bad-summary"] = index_line(RA, 1, 1, json!([0, 0]), LATER);
        json_store::write(&index_file, &index).unwrap();
        json_store::write(&malformed, &doc).unwrap();
        let safe_modified = fs::metadata(&safe).unwrap().modified().unwrap();
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport { games_changed: 3, warnings_removed: 3, summaries_changed: 3 });
        assert!(!needs_retro_warnings(&paths));
        assert_eq!(fs::metadata(&safe).unwrap().modified().unwrap(), safe_modified);
        for file in [&ambiguous, &malformed, &bad_summary] {
            assert_eq!(json_store::read_value(file).unwrap(), repaired);
        }
        for key in ["sideload_A?B", "sideload_invalid", "sideload_bad-summary"] {
            index["games"].as_object_mut().unwrap().shift_remove(key);
        }
        assert_eq!(json_store::read_value(&index_file).unwrap(), index);
    }

    #[test]
    fn repairs_zero_count_rows_left_by_v1_and_pin_only_cache() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let clean = game_file(&paths, "sideload", "clean");
        let pin_only = game_file(&paths, "sideload", "pin-only");
        let unrelated = game_file(&paths, "sideload", "other-stale");
        let clean_doc = json!({"sets":[set(RA,json!([]))], "retroGameId":55, "future":1});
        let pin_doc = json!({"retroGameId":55, "local":{"off":true}});
        json_store::write(&clean, &clean_doc).unwrap();
        json_store::write(&pin_only, &pin_doc).unwrap();
        json_store::write(&unrelated, &pin_doc).unwrap();
        let zero = json!({"source": RA, "total":0, "unlocked":0, "futureSummary": {"keep": true}});
        let mut index = json!({"games":{
            "sideload_clean":zero, "sideload_pin-only":zero,
            "sideload_other-stale":index_line(RA,3,1,json!([5,15]),AT),
            "sideload_orphan":index_line(RA,1,1,json!([0,0]),AT)
        }, "future":42});
        let index_file = paths.achievements_dir().join("index.json");
        json_store::write(&index_file, &index).unwrap();
        json_store::write(&paths.achievements_dir().join(".retro-warnings-v1"), &true).unwrap();
        let clean_bytes = fs::read(&clean).unwrap();
        let pin_bytes = fs::read(&pin_only).unwrap();
        let unrelated_bytes = fs::read(&unrelated).unwrap();

        assert!(needs_retro_warnings(&paths), "the old marker cannot skip v2");
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport { games_changed: 0, warnings_removed: 0, summaries_changed: 2 });
        assert!(!needs_retro_warnings(&paths));
        assert!(paths.achievements_dir().join(MARKER).is_file());
        assert_eq!(fs::read(&clean).unwrap(), clean_bytes);
        assert_eq!(fs::read(&pin_only).unwrap(), pin_bytes);
        assert_eq!(fs::read(&unrelated).unwrap(), unrelated_bytes);
        index["games"].as_object_mut().unwrap().shift_remove("sideload_clean");
        index["games"].as_object_mut().unwrap().shift_remove("sideload_pin-only");
        assert_eq!(json_store::read_value(&index_file).unwrap(), index);
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport::default());
    }

    fn rom_collection(paths: &DataPaths, name: &str, rom: &Path) {
        json_store::write(&paths.sideload_library(), &json!({"games":[{"runner":"sideload","app_name":name,"title":"ROM","install":{}}]}))
            .unwrap();
        json_store::write(
            &paths.local_meta(),
            &json!({"games":{(name):{"appName":name,"runner":"sideload","source":"emulator","launchKind":"emulator",
                "emulatorName":"RPCS3","platformId":"sony_playstation3","selectedRomPath":rom}}}),
        )
        .unwrap();
    }

    fn with_secondary_sets(ra: Value) -> Value {
        json!({"sets":[
            // These sets deliberately appear before the eligible fallback.
            set("steam",json!([{"id":"s","name":"Steam","unlocked":true}])),
            set(RA,ra),
            set("rpcs3",json!([{"id":"p","name":"Trophy","unlocked":true,"unlockedAt":AT},
                {"id":"q","name":"Locked trophy"}])),
            set("future-provider",json!([warning()]))
        ],"retroGameId":55,"future":42})
    }

    #[test]
    fn warning_only_index_uses_the_actual_collection_fallback_or_is_removed() {
        use crate::prefs::{self, Prefs};
        use heronite_data::paths::AppPaths;

        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path().join("data"));
        rom_collection(&paths, "eligible", &dir.path().join("game.chd"));
        let eligible = game_file(&paths, "sideload", "eligible");
        let absent = game_file(&paths, "sideload", "absent");
        let doc = with_secondary_sets(json!([warning()]));
        let clean_doc = with_secondary_sets(json!([]));
        // The eligible game is already cleaned, as after an interrupted
        // migration or an old run leaving a zero-count summary.
        json_store::write(&eligible, &clean_doc).unwrap();
        json_store::write(&absent, &doc).unwrap();
        let mut index = json!({"games":{
            "sideload_eligible":{"source":RA,"total":0,"unlocked":0,"futureSummary":{"keep":true}},
            "sideload_absent":index_line(RA,1,1,json!([0,0]),LATER),
            "future":{"source":"future-provider","unknown":1}
        }, "futureIndex":42});
        let index_file = paths.achievements_dir().join("index.json");
        json_store::write(&index_file, &index).unwrap();
        let eligible_bytes = fs::read(&eligible).unwrap();
        json_store::write(&paths.achievements_dir().join(".retro-warnings-v1"), &true).unwrap();
        assert!(needs_retro_warnings(&paths));

        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport { games_changed: 1, warnings_removed: 1, summaries_changed: 2 });
        let selected =
            Summary::of(&read(&paths, "sideload", "eligible"), &crate::target::library_orders(&paths).unwrap()["sideload_eligible"])
                .unwrap();
        assert_eq!(selected.source, Source::Rpcs3);
        assert_eq!(read_index(&paths).games["sideload_eligible"], selected);
        index["games"]["sideload_eligible"] =
            json!({"source":"rpcs3","total":2,"unlocked":1,"lastUnlockedAt":AT,"futureSummary":{"keep":true}});
        index["games"].as_object_mut().unwrap().shift_remove("sideload_absent");
        assert_eq!(json_store::read_value(&index_file).unwrap(), index);
        assert_eq!(fs::read(&eligible).unwrap(), eligible_bytes);
        assert_eq!(json_store::read_value(&absent).unwrap(), clean_doc);
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport::default());

        // If the eligible fallback is disabled, retain the cached trophies
        // and Steam achievement without indexing either one.
        prefs::write(&AppPaths::for_data(&paths), &Prefs { emulator_trophies: false, ..Prefs::default() }).unwrap();
        index["games"]["sideload_eligible"] = index_line(RA, 1, 1, json!([0, 0]), LATER);
        json_store::write(&index_file, &index).unwrap();
        json_store::write(&eligible, &doc).unwrap();
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport { games_changed: 1, warnings_removed: 1, summaries_changed: 1 });
        index["games"].as_object_mut().unwrap().shift_remove("sideload_eligible");
        assert_eq!(json_store::read_value(&index_file).unwrap(), index);
        assert_eq!(json_store::read_value(&eligible).unwrap(), clean_doc);
    }

    #[test]
    fn fallback_prefers_local_to_steam_only_when_game_files_are_enabled() {
        use crate::prefs::{self, Prefs};
        use heronite_data::paths::AppPaths;

        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path().join("data"));
        let app = AppPaths::for_data(&paths);
        json_store::write(
            &paths.sideload_library(),
            &json!({"games":[
                {"runner":"sideload","app_name":"pc","title":"Portal","install":{}}
            ]}),
        )
        .unwrap();
        json_store::write(
            &paths.local_meta(),
            &json!({"games":{
                "pc":{"appName":"pc","runner":"sideload","source":"manual","launchKind":"executable",
                    "remappedExecutable":dir.path().join("game.exe")}
            }}),
        )
        .unwrap();
        json_store::write(&paths.steam_owned(), &json!({"games":[{"appId":"1","name":"Portal"}],"updatedAt":AT})).unwrap();

        let file = game_file(&paths, "sideload", "pc");
        let doc = json!({"sets":[
            set("steam",json!([{"id":"s1","name":"Steam 1","unlocked":true,"unlockedAt":AT,"futureAchievement":true},
                {"id":"s2","name":"Steam 2","unlocked":true},{"id":"s3","name":"Steam 3"}])),
            set(RA,json!([warning()])),
            set("local",json!([{"id":"l1","name":"Local 1","unlocked":true},{"id":"l2","name":"Local 2"}]))
        ],"local":{"appId":"1"},"future":42});
        let mut clean_doc = doc.clone();
        clean_doc["sets"][1]["achievements"] = json!([]);
        let stale = json!({"games":{"sideload_pc":index_line(RA,1,1,json!([0,0]),LATER),
            "future":{"source":"future-provider","unrelated":true}},"futureIndex":42});
        let index_file = paths.achievements_dir().join("index.json");

        // The cache order is deliberately Steam first, but the Collection
        // prefers local game files when enabled.
        for (enabled, expected_order, expected) in [
            (
                true,
                vec![Source::Local, Source::Steam, Source::Extension],
                json!({"source":"local","total":2,"unlocked":1,"futureSummary":{"keep":true}}),
            ),
            (
                false,
                vec![Source::Steam, Source::Extension],
                json!({"source":"steam","total":3,"unlocked":2,"lastUnlockedAt":AT,"futureSummary":{"keep":true}}),
            ),
        ] {
            prefs::write(&app, &Prefs { game_files: enabled, ..Prefs::default() }).unwrap();
            json_store::write(&file, &doc).unwrap();
            json_store::write(&index_file, &stale).unwrap();
            let order = crate::target::library_orders(&paths).unwrap();
            assert_eq!(order["sideload_pc"], expected_order);
            assert_eq!(
                retro_warnings(&paths).unwrap(),
                RetroWarningsReport { games_changed: 1, warnings_removed: 1, summaries_changed: 1 }
            );

            let selected = Summary::of(&read(&paths, "sideload", "pc"), &expected_order).unwrap();
            assert_eq!(read_index(&paths).games["sideload_pc"], selected);
            assert_eq!(json_store::read_value(&file).unwrap(), clean_doc);
            let mut index = stale.clone();
            index["games"]["sideload_pc"] = expected;
            assert_eq!(json_store::read_value(&index_file).unwrap(), index);
            assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport::default());
        }
    }

    #[test]
    fn a_warning_only_game_can_fall_back_to_an_extension_import() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path().join("data"));
        rom_collection(&paths, "imported", &dir.path().join("game.chd"));
        let file = game_file(&paths, "sideload", "imported");
        let imported = set("extension", json!([{"id":"bonus", "name":"Imported", "unlocked":true}]));
        let mut doc = json!({"sets":[imported, set(RA,json!([warning()]))]});
        json_store::write(&file, &doc).unwrap();
        let index = paths.achievements_dir().join("index.json");
        json_store::write(&index, &json!({"games":{"sideload_imported":index_line(RA,1,1,json!([0,0]),LATER)}})).unwrap();
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport { games_changed: 1, warnings_removed: 1, summaries_changed: 1 });
        doc["sets"][1]["achievements"] = json!([]);
        assert_eq!(json_store::read_value(&file).unwrap(), doc);
        let summary = &read_index(&paths).games["sideload_imported"];
        assert_eq!((summary.source, summary.total, summary.unlocked), (Source::Extension, 1, 1));
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport::default());
    }

    #[test]
    fn failed_collection_load_defers_fallback_without_blocking_independent_repairs() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path().join("data"));
        let fallback = game_file(&paths, "sideload", "fallback");
        let safe = game_file(&paths, "sideload", "safe");
        let doc = with_secondary_sets(json!([warning()]));
        json_store::write(&fallback, &doc).unwrap();
        json_store::write(&safe, &json!({"sets":[set(RA,json!([warning(),genuine()]))]})).unwrap();
        let index_file = paths.achievements_dir().join("index.json");
        let mut index = json!({"games":{
            "sideload_fallback":index_line(RA,1,1,json!([0,0]),LATER),
            "sideload_safe":index_line(RA,2,2,json!([0,0]),LATER)
        }});
        json_store::write(&index_file, &index).unwrap();
        let library_file = paths.sideload_library();
        fs::create_dir_all(library_file.parent().unwrap()).unwrap();
        fs::write(&library_file, "{invalid").unwrap();
        let before = fs::read(&fallback).unwrap();
        assert!(retro_warnings(&paths).unwrap_err().to_string().contains("1 files unresolved"));
        assert!(needs_retro_warnings(&paths));
        assert_eq!(fs::read(&fallback).unwrap(), before);
        assert_eq!(fs::read_to_string(&library_file).unwrap(), "{invalid");
        assert_eq!(json_store::read_value(&safe).unwrap(), json!({"sets":[set(RA,json!([genuine()]))]}));
        index["games"]["sideload_safe"] = index_line(RA, 1, 1, json!([0, 0]), AT);
        assert_eq!(json_store::read_value(&index_file).unwrap(), index);

        // Fix the input; the retry can now select the true fallback.
        rom_collection(&paths, "fallback", &dir.path().join("game.chd"));
        assert_eq!(retro_warnings(&paths).unwrap(), RetroWarningsReport { games_changed: 1, warnings_removed: 1, summaries_changed: 1 });
        assert!(!needs_retro_warnings(&paths));
        assert_eq!(read_index(&paths).games["sideload_fallback"].source, Source::Rpcs3);
        assert_eq!(json_store::read_value(&fallback).unwrap(), with_secondary_sets(json!([])));
        index["games"]["sideload_fallback"] =
            json!({"source":"rpcs3","total":2,"unlocked":1,"lastUnlockedAt":AT,"futureSummary":{"keep":true}});
        assert_eq!(json_store::read_value(&index_file).unwrap(), index);
    }

    #[test]
    fn retro_warning_repair_scales_to_3569_cached_sets() {
        let source_dir = tempfile::tempdir().unwrap();
        let source = DataPaths::at(source_dir.path());
        let copy_dir = tempfile::tempdir().unwrap();
        let copy = DataPaths::at(copy_dir.path());
        let mut games = serde_json::Map::new();
        let doc = json!({"sets": [set(RA, json!([genuine(), warning()]))]});
        for i in 0..3569 {
            let name = i.to_string();
            json_store::write(&game_file(&source, "sideload", &name), &doc).unwrap();
            games.insert(format!("sideload_{name}"), index_line(RA, 2, 2, json!([0, 0]), LATER));
        }
        let original_index = json!({"games": games});
        let source_index_file = source.achievements_dir().join("index.json");
        json_store::write(&source_index_file, &original_index).unwrap();

        // Copy the synthetic library before repairing anything.
        for i in 0..3569 {
            let name = i.to_string();
            let destination = game_file(&copy, "sideload", &name);
            fs::create_dir_all(destination.parent().unwrap()).unwrap();
            fs::copy(game_file(&source, "sideload", &name), destination).unwrap();
        }
        fs::copy(&source_index_file, copy.achievements_dir().join("index.json")).unwrap();
        assert_eq!(
            retro_warnings(&copy).unwrap(),
            RetroWarningsReport { games_changed: 3569, warnings_removed: 3569, summaries_changed: 3569 }
        );
        let index = read_index(&copy);
        assert_eq!(index.games.len(), 3569);
        assert!(index.games.values().all(|s| s.total == 1 && s.unlocked == 1 && s.points == Some((0, 0))));
        let clean_doc = json!({"sets": [set(RA, json!([genuine()]))]});
        for i in 0..3569 {
            let name = i.to_string();
            assert_eq!(json_store::read_value(&game_file(&copy, "sideload", &name)).unwrap(), clean_doc);
            assert_eq!(json_store::read_value(&game_file(&source, "sideload", &name)).unwrap(), doc);
        }
        assert_eq!(json_store::read_value(&source_index_file).unwrap(), original_index);
        assert!(needs_retro_warnings(&source));
        assert_eq!(retro_warnings(&copy).unwrap(), RetroWarningsReport::default());
    }
}
