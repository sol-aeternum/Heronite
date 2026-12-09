//! Headless series enrichment using confirmed LaunchBox matches.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use heronite_data::{DataPaths, Library};
use heronite_metadata::service::RomSeriesOptions;
use heronite_metadata::MetadataService;

use super::terminal::{has_controls, safe};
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
    run_with(args, DataPaths::detect(), &mut io::stdout(), &mut io::stderr()).unwrap_or(1)
}

fn run_with(args: &[String], paths: DataPaths, out: &mut impl Write, err: &mut impl Write) -> io::Result<i32> {
    if matches!(args, [arg] if matches!(arg.as_str(), "-h" | "--help")) {
        writeln!(out, "{USAGE}")?;
        return Ok(0);
    }
    let options = match parse(args) {
        Ok(options) => options,
        Err(error) => {
            writeln!(err, "{}\n{USAGE}", safe(&format!("{error:#}")))?;
            return Ok(2);
        }
    };
    match enrich(paths, options, out) {
        Ok(false) => Ok(0),
        Ok(true) => Ok(130),
        Err(error) => {
            writeln!(err, "heronite-rs: {}", safe(&format!("{error:#}")))?;
            Ok(1)
        }
    }
}

fn enrich(paths: DataPaths, options: Options, output: &mut impl Write) -> Result<bool> {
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
        writeln!(output, "{}\t{}", safe(key), safe(series))?;
    }
    writeln!(
        output,
        "{} emulated, {} eligible, {} inspected, {} matched, {} saved, {} ambiguous, {} unavailable, {} skipped.",
        report.emulated,
        report.eligible,
        report.inspected,
        report.matched,
        report.changed,
        report.ambiguous,
        report.unavailable,
        report.skipped
    )?;
    let cursor = report.resume_after.as_deref().or(options.after.as_deref());
    let retry = match cursor {
        Some(key) if has_controls(key) => {
            writeln!(output, "Last key (escaped): {}", safe(key))?;
            "Retry from the original starting point."
        }
        Some(key) => {
            writeln!(output, "Resume after: {}", safe(key))?;
            "Retry with the reported resume key as --after."
        }
        None => "Retry from the start (omit --after).",
    };
    if report.cancelled {
        writeln!(output, "Scan cancelled. {retry}")?;
        return Ok(true);
    }
    if let Some(key) = report.retry_key {
        anyhow::bail!("GameDB lookup unavailable for {key}. {retry}");
    }
    if cursor.is_some_and(has_controls) {
        writeln!(output, "{retry}")?;
        if options.limit.is_some() {
            writeln!(output, "Increase --limit to inspect more games.")?;
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_displayed_key_and_series_while_saving_original_values() {
        use heronite_data::json_store;
        use heronite_metadata::{launchbox, sources::download::DownloadProgress};
        use serde_json::json;
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let app = "カート\x1b\x07\r\nnext\u{202e}";
        let key = format!("sideload:{app}");
        let series = "Pokémon\t\u{009b}\u{2028}series";
        let title = "Metroid Fusion";
        json_store::write(&paths.sideload_library(), &json!({"games":[{"app_name":app,"runner":"sideload","title":title,"install":{}}]}))
            .unwrap();
        json_store::write(
            &paths.local_meta(),
            &json!({"games":{(app):{
                "appName":app,"runner":"sideload","source":"emulator","launchKind":"emulator","title":title,
                "platformId":"nintendo_gameboyadvance","selectedRomPath":"game.gba"
            }}}),
        )
        .unwrap();
        let before = json!({"games":{(&key):{
            "appName":app,"runner":"sideload","sourceMatches":{"launchbox":{"id":"2638","pinned":true}},
            "releaseDate":"2002-11-01","fieldSources":{"releaseDate":"launchbox"}
        }}});
        json_store::write(&paths.metadata(), &before).unwrap();
        json_store::write(&paths.collection_settings(), &json!({"metadata":{"sources":{"gamedb":{"enabled":true}}}})).unwrap();
        let cache = paths.source_cache_dir("gamedb").join("v1");
        json_store::write(&cache.join("buckets/me.json"), &json!({"19":{"name":title}})).unwrap();
        let archive = dir.path().join("Metadata.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        zip.start_file("Metadata.xml", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(include_bytes!("../../../../crates/metadata/tests/fixtures/launchbox/Metadata.xml")).unwrap();
        zip.finish().unwrap();
        let index = launchbox::LaunchBox::index_path(&paths);
        fs::create_dir_all(index.parent().unwrap()).unwrap();
        launchbox::build(&archive, &index, &DownloadProgress::new()).unwrap();

        let capture = |args: &[String]| {
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = run_with(args, paths.clone(), &mut out, &mut err).unwrap();
            (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
        };
        let before_bytes = fs::read(paths.metadata()).unwrap();
        let local_bytes = fs::read(paths.local_meta()).unwrap();
        let (code, output, err) = capture(&["--after".into(), "sideload:a".into(), "--offline".into()]);
        assert_eq!(code, 1);
        assert_eq!(
            output,
            "1 emulated, 1 eligible, 1 inspected, 0 matched, 0 saved, 0 ambiguous, 1 unavailable, 0 skipped.\nResume after: sideload:a\n"
        );
        assert_eq!(
            err,
            format!("heronite-rs: GameDB lookup unavailable for {}. Retry with the reported resume key as --after.\n", safe(&key))
        );
        assert_eq!(fs::read(paths.metadata()).unwrap(), before_bytes);

        json_store::write(
            &cache.join("games/19.json"),
            &json!({
                "id":19,"name":title,"platforms":[24],"release_dates":[{"platform":24,"y":2002}],"collections":[{"name":series}]
            }),
        )
        .unwrap();
        let (code, output, err) = capture(&["--after".into(), key.clone(), "--offline".into(), "--apply".into()]);
        assert_eq!(code, 0);
        assert!(err.is_empty());
        assert!(output.starts_with("0 emulated, 0 eligible, 0 inspected"));
        assert_eq!(fs::read(paths.metadata()).unwrap(), before_bytes);

        let mut args = vec!["--after".into(), "sideload:a".into(), "--offline".into()];
        for apply in [false, true] {
            if apply {
                args.push("--apply".into());
            }
            let (code, output, err) = capture(&args);
            assert_eq!(code, 0);
            assert!(err.is_empty());
            assert_eq!(
                output.lines().collect::<Vec<_>>(),
                [
                    format!("{}\t{}", safe(&key), safe(series)),
                    format!(
                        "1 emulated, 1 eligible, 1 inspected, 1 matched, {} saved, 0 ambiguous, 0 unavailable, 0 skipped.",
                        u8::from(apply)
                    ),
                    format!("Last key (escaped): {}", safe(&key)),
                    "Retry from the original starting point.".into(),
                ]
            );
            if !apply {
                assert_eq!(fs::read(paths.metadata()).unwrap(), before_bytes);
            }
        }
        let mut expected = before;
        expected["games"][&key]["series"] = json!(series);
        expected["games"][&key]["fieldSources"]["series"] = json!("gamedb");
        assert_eq!(json_store::read_value(&paths.metadata()).unwrap(), expected);
        assert_eq!(fs::read(paths.local_meta()).unwrap(), local_bytes);
    }

    #[test]
    fn escapes_runtime_error_chains_and_invalid_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path().join("missing\x1b\u{202e}\npath"));
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run_with(&[], paths.clone(), &mut out, &mut err).unwrap(), 1);
        assert!(out.is_empty());
        assert_eq!(
            String::from_utf8(err).unwrap(),
            format!("heronite-rs: No saved library metadata at {}\n", safe(&paths.metadata().display().to_string()))
        );

        let arg = "--unknown\x07\u{2029}".to_owned();
        let mut err = Vec::new();
        assert_eq!(run_with(std::slice::from_ref(&arg), paths, &mut out, &mut err).unwrap(), 2);
        assert_eq!(String::from_utf8(err).unwrap(), format!("Unexpected argument {}\n{USAGE}\n", safe(&format!("{arg:?}"))));
    }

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
