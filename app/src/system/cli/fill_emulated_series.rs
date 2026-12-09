//! Headless series enrichment using confirmed LaunchBox matches.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use heronite_data::{DataPaths, Library};
use heronite_metadata::service::RomSeriesOptions;
use heronite_metadata::MetadataService;

use crate::collection::organize::rom_series_systems;
use crate::system::single_instance::{socket_path, Server};

const USAGE: &str = "Usage: heronite-rs fill-emulated-series [--limit N] [--system ID] [--after KEY] [--offline] [--apply]
Fill missing series for emulated games using confirmed LaunchBox matches. By default, preview the changes.
--limit N     Inspect at most N eligible games this run.
--system ID   Select a resolved local system, e.g. nintendo_gameboyadvance.
--after KEY   Resume after the last completed runner:appName key in library key order.
--offline     Use cached GameDB buckets and details only.
--apply       Save series. Close Heronite before applying.
HERONITE_DATA_DIR selects a copy of the library. Ctrl+C stops the scan.";

#[derive(Default, Debug)]
struct Options {
    apply: bool,
    offline: bool,
    limit: Option<usize>,
    system: Option<String>,
    after: Option<String>,
}

fn parse(args: &[String]) -> Result<Options> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--apply" => options.apply = true,
            "--offline" => options.offline = true,
            "--limit" => {
                let limit = args.next().context("--limit requires a positive number")?.parse().context("Invalid --limit")?;
                ensure!(limit > 0, "--limit must be positive");
                options.limit = Some(limit);
            }
            "--system" | "--after" => {
                let value = args.next().filter(|v| !v.starts_with('-') && !v.is_empty()).with_context(|| format!("{arg} needs a value"))?;
                if arg == "--system" {
                    options.system = Some(value.to_owned());
                } else {
                    ensure!(
                        value.split_once(':').is_some_and(|(r, a)| !r.is_empty() && !a.is_empty()),
                        "--after needs a runner:appName key"
                    );
                    options.after = Some(value.to_owned());
                }
            }
            _ => anyhow::bail!("Unexpected argument {arg:?}"),
        }
    }
    Ok(options)
}

pub(crate) fn run(args: &[String]) -> i32 {
    if matches!(args, [arg] if matches!(arg.as_str(), "-h" | "--help")) {
        println!("{USAGE}");
        return 0;
    }
    let options = match parse(args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error:#}\n{USAGE}");
            return 2;
        }
    };
    match enrich(DataPaths::detect(), options) {
        Ok(false) => 0,
        Ok(true) => 130,
        Err(error) => {
            eprintln!("heronite-rs: {error:#}");
            1
        }
    }
}

fn enrich(paths: DataPaths, options: Options) -> Result<bool> {
    ensure!(paths.metadata().is_file(), "No saved library metadata at {}", paths.metadata().display());
    let _instance = if options.apply {
        Some(Server::bind(&socket_path(&paths.root), |_| false).context("Close Heronite before applying metadata changes")?)
    } else {
        None
    };
    let stop = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone()).context("Setting up Ctrl+C")?;
    let mut library = Library::load_with(&paths, true)?;
    let systems = rom_series_systems(&library);
    if let Some(system) = &options.system {
        ensure!(systems.values().any(|id| id == system), "No emulated games resolved to system {system:?}");
        library.games.retain(|g| systems.get(&g.key) == Some(system));
    }
    library.games.sort_by_cached_key(|g| g.metadata_key());
    if let Some(key) = &options.after {
        library.games.retain(|g| g.metadata_key() > *key);
    }
    let request = RomSeriesOptions { apply: options.apply, offline: options.offline, limit: options.limit };
    let report = MetadataService::new(paths).fill_emulated_series(&library.games, &systems, request, &|| stop.load(Ordering::Relaxed))?;
    for (key, series) in &report.changes {
        println!("{key}\t{series}");
    }
    println!(
        "{} emulated, {} eligible, {} inspected, {} matched, {} saved, {} ambiguous, {} unavailable, {} skipped.",
        report.emulated,
        report.eligible,
        report.inspected,
        report.matched,
        report.changed,
        report.ambiguous,
        report.unavailable,
        report.skipped
    );
    let cursor = report.resume_after.as_deref().or(options.after.as_deref());
    if let Some(key) = cursor {
        println!("Resume after: {key}");
    }
    let retry = if cursor.is_some() { "Retry with the reported resume key as --after." } else { "Retry from the start (omit --after)." };
    if report.cancelled {
        println!("Scan cancelled. {retry}");
        return Ok(true);
    }
    if let Some(key) = report.retry_key {
        anyhow::bail!("GameDB lookup unavailable for {key}. {retry}");
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_default_and_invalid_bounds_fail_before_io() {
        let args = |words: &[&str]| words.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let options = parse(&args(&["--limit", "3", "--offline", "--after", "sideload:g1"])).unwrap();
        assert!(!options.apply);
        assert_eq!(options.limit, Some(3));
        assert!(options.offline);
        assert_eq!(options.after.as_deref(), Some("sideload:g1"));
        for bad in [&["--limit", "0"][..], &["--limit"], &["--after", "missing-runner"], &["--system", "--apply"], &["--typo"]] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }
}
