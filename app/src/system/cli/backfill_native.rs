//! Headless maintenance of metadata from a previously verified native GameDB match.

use anyhow::{Context, Result};
use heronite_data::DataPaths;
use heronite_metadata::MetadataService;

use crate::system::single_instance::{socket_path, Server};

const USAGE: &str = "Usage: heronite-rs backfill-native-metadata [--refresh-dates] [--apply]
Preview missing series on verified native GameDB matches. Include original release dates with --refresh-dates.
Close Heronite and add --apply to save the changes. HERONITE_DATA_DIR selects a copy of the library.";

pub(crate) fn run(args: &[String]) -> i32 {
    if matches!(args, [arg] if matches!(arg.as_str(), "-h" | "--help")) {
        println!("{USAGE}");
        return 0;
    }
    if let Some(arg) = args.iter().find(|a| !matches!(a.as_str(), "--refresh-dates" | "--apply")) {
        eprintln!("Unexpected argument {arg:?}\n{USAGE}");
        return 2;
    }
    let apply = args.iter().any(|a| a == "--apply");
    let refresh_dates = args.iter().any(|a| a == "--refresh-dates");
    match backfill(DataPaths::detect(), apply, refresh_dates) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("heronite-rs: {error:#}");
            1
        }
    }
}

fn backfill(paths: DataPaths, apply: bool, refresh_dates: bool) -> Result<()> {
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
        println!("{}", change.key);
        if let Some(series) = &change.series {
            println!("  series: (missing) -> {series}");
        }
        if let Some(date) = &change.release_date {
            println!("  release date: {} -> {date}", change.old_release_date.as_deref().unwrap_or("(missing)"));
        }
    }
    let action = if apply { "Updated" } else { "Would update" };
    println!("{action} {} game(s).", changes.len());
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
        let error = backfill(paths.clone(), true, false).unwrap_err();
        assert!(error.to_string().contains("Close Heronite"));
        assert_eq!(std::fs::read(paths.metadata()).unwrap(), b"{}");
    }
}
