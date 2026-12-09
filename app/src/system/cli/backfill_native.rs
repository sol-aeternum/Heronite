//! Headless maintenance of metadata from a previously verified native GameDB match.

use std::io::{self, Write};

use anyhow::{Context, Result};
use heronite_data::DataPaths;
use heronite_metadata::MetadataService;

use super::terminal::safe;
use crate::system::single_instance::{socket_path, Server};

const USAGE: &str = "Usage: heronite-rs backfill-native-metadata [--refresh-dates] [--apply]
Preview missing series on verified native GameDB matches. Include original release dates with --refresh-dates.
Close Heronite and add --apply to save the changes. HERONITE_DATA_DIR selects a copy of the library.";

pub(crate) fn run(args: &[String]) -> i32 {
    run_with(args, DataPaths::detect(), &mut io::stdout(), &mut io::stderr()).unwrap_or(1)
}

fn run_with(args: &[String], paths: DataPaths, out: &mut impl Write, err: &mut impl Write) -> io::Result<i32> {
    if matches!(args, [arg] if matches!(arg.as_str(), "-h" | "--help")) {
        writeln!(out, "{USAGE}")?;
        return Ok(0);
    }
    if let Some(arg) = args.iter().find(|a| !matches!(a.as_str(), "--refresh-dates" | "--apply")) {
        writeln!(err, "Unexpected argument {}\n{USAGE}", safe(&format!("{arg:?}")))?;
        return Ok(2);
    }
    let apply = args.iter().any(|a| a == "--apply");
    let refresh_dates = args.iter().any(|a| a == "--refresh-dates");
    match backfill(paths, apply, refresh_dates, out) {
        Ok(()) => Ok(0),
        Err(error) => {
            writeln!(err, "heronite-rs: {}", safe(&format!("{error:#}")))?;
            Ok(1)
        }
    }
}

fn backfill(paths: DataPaths, apply: bool, refresh_dates: bool, out: &mut impl Write) -> Result<()> {
    anyhow::ensure!(paths.metadata().is_file(), "No saved library metadata at {}", paths.metadata().display());
    // json_store serializes writers within one process. Use the same lock as the GUI
    // so it cannot save an edit between our final read and atomic replacement.
    let _instance = if apply {
        Some(Server::bind(&socket_path(&paths.root), |_| false).context("Close Heronite before applying metadata changes")?)
    } else {
        None
    };
    let changes = MetadataService::new(paths).backfill_native_gamedb(refresh_dates, apply)?;
    for change in &changes {
        writeln!(out, "{}", safe(&change.key))?;
        if let Some(series) = &change.series {
            writeln!(out, "  series: (missing) -> {}", safe(series))?;
        }
        if let Some(date) = &change.release_date {
            writeln!(out, "  release date: {} -> {}", safe(change.old_release_date.as_deref().unwrap_or("(missing)")), safe(date))?;
        }
    }
    let action = if apply { "Updated" } else { "Would update" };
    writeln!(out, "{action} {} game(s).", changes.len())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_to_apply_while_the_library_is_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        std::fs::create_dir_all(paths.metadata().parent().unwrap()).unwrap();
        std::fs::write(paths.metadata(), "{}").unwrap();
        let _server = Server::bind(&socket_path(&paths.root), |_| false).unwrap();
        let error = backfill(paths.clone(), true, false, &mut io::sink()).unwrap_err();
        assert!(error.to_string().contains("Close Heronite"));
        assert_eq!(std::fs::read(paths.metadata()).unwrap(), b"{}");
    }

    #[test]
    fn preview_and_apply_escape_only_the_terminal_copy() {
        use heronite_data::json_store;
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let app = "原作\x1b\nA";
        let key = format!("sideload:{app}");
        let series = "Étoile\r二\u{009b}\t★";
        let old_date = "2020-08-04\nÉdition";
        let before = json!({"games":{&key:{
            "appName":app,"runner":"sideload","steamAppId":"123","title":"Example",
            "releaseDate":old_date,"fieldSources":{"releaseDate":"steam"},"sourceMatches":{"gamedb":{"id":"3"}}
        }}});
        json_store::write(&paths.metadata(), &before).unwrap();
        json_store::write(
            &paths.local_meta(),
            &json!({"games":{app:{
                "appName":app,"runner":"sideload","source":"steam","steamAppId":"123"
            }}}),
        )
        .unwrap();
        MetadataService::new(paths.clone()).set_source_enabled("gamedb", true).unwrap();
        let detail = json!({"id":3,"name":"Example","collections":[{"name":series}],"release_dates":[{"y":2001}],
            "external_games":[{"uid":"123","external_game_source":{"id":1}}]});
        json_store::write(&paths.source_cache_dir("gamedb").join("v1/games/3.json"), &detail).unwrap();

        let metadata_bytes = std::fs::read(paths.metadata()).unwrap();
        let overlay_bytes = std::fs::read(paths.local_meta()).unwrap();
        for apply in [false, true] {
            let mut args = vec!["--refresh-dates".into()];
            if apply {
                args.push("--apply".into());
            }
            let mut out = Vec::new();
            let mut err = Vec::new();
            assert_eq!(run_with(&args, paths.clone(), &mut out, &mut err).unwrap(), 0);
            assert!(err.is_empty());
            let output = String::from_utf8(out).unwrap();
            let action = if apply { "Updated" } else { "Would update" };
            assert_eq!(
                output.lines().collect::<Vec<_>>(),
                [
                    safe(&key),
                    format!("  series: (missing) -> {}", safe(series)),
                    format!("  release date: {} -> 2001", safe(old_date)),
                    format!("{action} 1 game(s)."),
                ]
            );
            assert!(output.chars().all(|c| c == '\n' || !c.is_control()));
            assert!(output.contains("原作") && output.contains("Étoile") && output.contains('★'));
            let mut expected = before.clone();
            if apply {
                expected["games"][&key]["series"] = json!(series);
                expected["games"][&key]["releaseDate"] = json!("2001");
                expected["games"][&key]["fieldSources"] = json!({"releaseDate":"gamedb","series":"gamedb"});
            }
            if !apply {
                assert_eq!(std::fs::read(paths.metadata()).unwrap(), metadata_bytes);
            }
            assert_eq!(std::fs::read(paths.local_meta()).unwrap(), overlay_bytes);
            assert_eq!(json_store::read_value(&paths.metadata()).unwrap(), expected);
        }
    }

    #[test]
    fn argument_and_storage_errors_are_safe_on_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let label = "Bibliothèque\r\x1b\t終";
        let paths = DataPaths::at(dir.path().join(label));
        for (args, code) in [(vec![label.to_owned()], 2), (vec![], 1)] {
            let mut out = Vec::new();
            let mut err = Vec::new();
            assert_eq!(run_with(&args, paths.clone(), &mut out, &mut err).unwrap(), code);
            assert!(out.is_empty());
            let error = String::from_utf8(err).unwrap();
            let displayed = if code == 2 { safe(&format!("{label:?}")) } else { safe(label) };
            assert!(error.contains(&displayed));
            assert!(error.chars().all(|c| c == '\n' || !c.is_control()));
        }
    }
}
