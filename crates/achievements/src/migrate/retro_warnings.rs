//! Remove RetroAchievements' synthetic client warnings from old local copies.
//! Work on the raw documents so even fields from a newer Heronite survive.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use heronite_data::{json_store, paths::DataPaths};
use serde_json::Value;

use crate::model::{AchievementSet, Source};
use crate::store::{safe_component, Summary};

const MARKER: &str = ".retro-warnings-v1";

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

    let mut failures = Vec::new();
    for (key, file) in files {
        let result = if keys.contains_key(&key) && ambiguous.contains(&key) {
            Err(anyhow!("ambiguous achievements index key {key}"))
        } else {
            repair_file(&file, keys.get(&key).map(String::as_str), &mut index, &mut report)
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

fn repair_file(file: &Path, key: Option<&str>, index: &mut Value, report: &mut RetroWarningsReport) -> Result<()> {
    let mut doc = json_store::read_value(file)?;
    if !doc.is_null() && !doc.is_object() {
        bail!("achievement cache is not an object");
    }
    let Some(sets) = doc.get_mut("sets") else { return Ok(()) };
    let sets = sets.as_array_mut().context("achievement sets is not an array")?;
    let mut removed = 0;
    let mut summary = None;
    for set in sets {
        if set.get("source").and_then(Value::as_str) != Some("retroachievements") {
            continue;
        }
        let achievements = set.get_mut("achievements").and_then(Value::as_array_mut).context("RA achievements is not an array")?;
        let before = achievements.len();
        achievements.retain(|a| !a.get("id").and_then(Value::as_str).is_some_and(|id| Source::RetroAchievements.is_client_warning(id)));
        removed += before - achievements.len();

        if key.is_some() && summary.is_none() {
            // Use the same computations as Summary::of; don't round-trip the
            // stored set through the typed model, which could normalize fields.
            let set: AchievementSet = serde_json::from_value(set.clone())?;
            summary = Some(Summary {
                source: set.source,
                total: set.total(),
                unlocked: set.unlocked(),
                points: set.points(),
                last_unlocked_at: set.last_unlocked_at(),
            });
        }
    }
    // Stage the index update until this file has been repaired successfully.
    // An invalid index line or a failed cache write leaves its original line.
    let updated_line = if let (Some(key), Some(summary)) = (key, summary) {
        let mut line = index["games"][key].clone();
        repair_summary(&mut line, &summary)?.then_some((key, line))
    } else {
        None
    };
    if removed > 0 {
        json_store::write(file, &doc)?;
        report.games_changed += 1;
        report.warnings_removed += removed;
    }
    if let Some((key, line)) = updated_line {
        index["games"][key] = line;
        report.summaries_changed += 1;
    }
    Ok(())
}

fn repair_summary(line: &mut Value, summary: &Summary) -> Result<bool> {
    let old: Summary = serde_json::from_value(line.clone())?;
    if old == *summary {
        return Ok(false);
    }
    let out = line.as_object_mut().context("achievement index line is not an object")?;
    if old.total != summary.total {
        out.insert("total".into(), summary.total.into());
    }
    if old.unlocked != summary.unlocked {
        out.insert("unlocked".into(), summary.unlocked.into());
    }
    // Even for an empty RA set, leave the line in place rather than
    // discarding its unknown fields or guessing another primary source.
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
    Ok(true)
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
        index["games"]["sideload_warning-only"] = json!({"source": RA, "total": 0, "unlocked": 0, "futureSummary": {"keep": true}});
        assert_eq!(json_store::read_value(&index_file).unwrap(), index);

        let game = read(&paths, "sideload", "A/B");
        let ra = game.set(Source::RetroAchievements).unwrap();
        assert_eq!((ra.total(), ra.unlocked(), ra.rare_unlocked(), ra.points()), (2, 1, 1, Some((0, 5))));
        assert_eq!(ra.recent()[0].id, "18");
        assert_eq!(ra.recent()[0].unlocked_at.unwrap().to_rfc3339(), "2026-01-02T03:04:05+00:00");
        assert_eq!(game.retro_game_id, Some(55));
        assert!(read(&paths, "sideload", "warning-only").primary(&[Source::RetroAchievements]).is_none());
        assert_eq!(read_index(&paths).games["sideload_warning-only"].unlocked, 0);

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
        let empty_line = json!({"source": RA, "total": 0, "unlocked": 0, "futureSummary": {"keep": true}});
        index["games"]["sideload_safe"] = empty_line.clone();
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
            index["games"][key] = empty_line.clone();
        }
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
