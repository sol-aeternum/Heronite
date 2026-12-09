use super::*;
use heronite_data::json_store;
use heronite_emulation::import::import_scanned_roms;
use heronite_emulation::scan::preview_rom_scan;
use heronite_emulation::store::insert_user_emulator;
use heronite_emulation::types::{RomScanArgs, RomScanImportArgs};
use heronite_metadata::launchbox::{self, LaunchBox};
use heronite_metadata::service::RomSeriesOptions;
use heronite_metadata::sources::DownloadProgress;
use heronite_metadata::MetadataService;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;

fn instance() -> UserEmulator {
    fn profile(id: &str, platform: Option<&str>, name: &str, extensions: &[&str]) -> UserEmulatorProfile {
        UserEmulatorProfile {
            id: id.into(),
            platform_id: platform.map(str::to_owned),
            platform_name: Some(name.into()),
            extensions: extensions.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }
    UserEmulator {
        id: "handhelds".into(),
        definition_id: "mgba".into(),
        name: "mGBA".into(),
        executable: "mgba".into(),
        profiles: vec![
            UserEmulatorProfile { id: "both".into(), definition_profile_id: Some("gb".into()), ..Default::default() },
            profile("color", Some(GBC), "Game Boy Color", &["gbc"]),
            profile("mono", Some(GB), "Game Boy", &["gb"]),
            profile("unspecified", Some(GB), "Game Boy", &[]),
            profile("advance", Some("nintendo_gameboyadvance"), "Game Boy Advance", &["gba"]),
            profile("name-only", None, "Nintendo Game Boy Color", &["gbc"]),
            profile("opaque", Some("my-console"), "Game Boy Color", &["gbc"]),
        ],
        ..Default::default()
    }
}

#[test]
fn rom_series_rejects_conflicting_or_ambiguous_handheld_evidence() {
    let systems = Systems::new(vec![instance()]);
    let resolve = |id: Option<&str>, profile: &str, file: &str| {
        systems.rom_series_system(&LocalGameMeta {
            platform_id: id.map(str::to_owned),
            emulator_id: Some("handhelds".into()),
            emulator_profile_id: Some(profile.into()),
            selected_rom_path: Some(file.into()),
            ..Default::default()
        })
    };
    for (snapshot, profile, file) in [
        (Some(GB), "both", "game.zip"),
        (None, "both", "game.zip"),
        (Some(GB), "mono", "game.gbc"),
        (Some(GB), "missing", "game.gbc"),
        (Some(GB), "missing", "game.zip"),
        (Some(GB), "unspecified", "game.zip"),
        (None, "missing", "gbc/game.zip"),
        (Some("nintendo_gameboyadvance"), "advance", "game.gbc"),
        (Some(GBC), "color", "game.gb"),
        (Some(GBC), "color", "game.gba"),
        (Some(GBC), "mono", "game.gbc"),
        (Some(GB), "color", "game.gbc"),
        (Some("my-console"), "opaque", "game.gbc"),
    ] {
        assert_eq!(resolve(snapshot, profile, file), None, "{snapshot:?}/{profile}/{file}");
    }
    for (snapshot, profile, file, expected) in [
        (Some(GB), "both", "game.gbc", GBC),
        (Some(GB), "both", "game.gb", GB),
        (Some(GBC), "color", "game.gbc", GBC),
        (Some(GBC), "missing", "game.gbc", GBC),
        (Some(GB), "mono", "game.zip", GB),
        (None, "color", "game.zip", GBC),
        (None, "name-only", "game.gbc", GBC),
    ] {
        assert_eq!(resolve(snapshot, profile, file).as_deref(), Some(expected));
    }
}

/// A generated 32 KiB ROM-only cartridge. The standard boot logo, CGB-only
/// flag and header / whole-ROM checksums allow the boot ROM to run our loop.
fn color_rom() -> Vec<u8> {
    let mut bytes = vec![0u8; 32 * 1024];
    bytes[0x100..0x104].copy_from_slice(&[0x00, 0xc3, 0x50, 0x01]); // nop; jp $0150
    bytes[0x104..0x134].copy_from_slice(&[
        0xce, 0xed, 0x66, 0x66, 0xcc, 0x0d, 0x00, 0x0b, 0x03, 0x73, 0x00, 0x83, 0x00, 0x0c, 0x00, 0x0d, 0x00, 0x08, 0x11, 0x1f, 0x88, 0x89,
        0x00, 0x0e, 0xdc, 0xcc, 0x6e, 0xe6, 0xdd, 0xdd, 0xd9, 0x99, 0xbb, 0xbb, 0x67, 0x63, 0x6e, 0x0e, 0xec, 0xcc, 0xdd, 0xdc, 0x99, 0x9f,
        0xbb, 0xb9, 0x33, 0x3e,
    ]);
    bytes[0x134..0x13e].copy_from_slice(b"ROM SERIES");
    bytes[0x143] = 0xc0;
    bytes[0x150..0x152].copy_from_slice(&[0x18, 0xfe]); // jr $0150
    bytes[0x14d] = bytes[0x134..0x14d].iter().fold(0u8, |n, b| n.wrapping_sub(*b).wrapping_sub(1));
    let sum = bytes.iter().fold(0u16, |sum, b| sum.wrapping_add(u16::from(*b)));
    bytes[0x14e..0x150].copy_from_slice(&sum.to_be_bytes());
    bytes
}

fn seed_catalogues(paths: &DataPaths) {
    let archive = paths.root.join("Metadata.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
    zip.start_file("Metadata.xml", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(include_bytes!("../../../../crates/metadata/tests/fixtures/rom-series/Metadata.xml")).unwrap();
    zip.finish().unwrap();
    let index = LaunchBox::index_path(paths);
    fs::create_dir_all(index.parent().unwrap()).unwrap();
    launchbox::build(&archive, &index, &DownloadProgress::new()).unwrap();
    let catalogue: Value =
        serde_json::from_str(include_str!("../../../../crates/metadata/tests/fixtures/rom-series/catalogue.json")).unwrap();
    let base = paths.source_cache_dir("gamedb").join("v1");
    for section in ["buckets", "games"] {
        for (key, rows) in catalogue[section].as_object().unwrap() {
            json_store::write(&base.join(section).join(format!("{key}.json")), rows).unwrap();
        }
    }
}

#[test]
fn rom_series_on_scanned_color_cartridges_uses_the_exact_import_profile() {
    let temp = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(temp.path());
    insert_user_emulator(&paths, instance()).unwrap();
    seed_catalogues(&paths);
    let svc = MetadataService::new(paths.clone());
    svc.set_source_enabled("gamedb", true).unwrap();
    svc.set_source_enabled("launchbox", true).unwrap();

    for profile in ["both", "color"] {
        let directory = paths.root.join(profile);
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("Moorhuhn 3 - ...Es Gibt Huhn!.gbc"), color_rom()).unwrap();
        let args = RomScanArgs {
            directory: directory.to_str().unwrap().into(),
            emulator_id: "handhelds".into(),
            profile_id: profile.into(),
            ..Default::default()
        };
        let preview = preview_rom_scan(&paths, &args).unwrap();
        assert_eq!(preview.games.len(), 1);
        let imported = import_scanned_roms(
            &paths,
            &RomScanImportArgs {
                emulator_id: args.emulator_id,
                profile_id: args.profile_id,
                directory: args.directory,
                games: preview.games,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(imported.imported, 1);
    }
    let before_local = fs::read(paths.local_meta()).unwrap();
    let library = Library::load_with(&paths, true).unwrap();
    let systems = rom_series_systems(&library);
    assert_eq!(systems.len(), 2);
    let mut metadata = json_store::read_value(&paths.metadata()).unwrap();
    let mut color_key = String::new();
    for g in &library.games {
        let m = g.meta.as_deref().unwrap();
        let combined = m.emulator_profile_id.as_deref() == Some("both");
        assert_eq!(m.platform_id.as_deref(), Some(if combined { GB } else { GBC }));
        assert_eq!(systems[&g.key], GBC);
        let key = g.metadata_key();
        let row = &mut metadata["games"][&key];
        assert_eq!(row["platforms"], json!([if combined { "Game Boy" } else { "Game Boy Color" }]));
        if !combined {
            color_key = key;
        }
        row["sourceMatches"] = json!({"launchbox":{"id":"132458","matchedBy":"exactTitle"}});
        row["releaseDate"] = json!("2002-07-11");
        row["fieldSources"]["releaseDate"] = json!("launchbox");
    }
    let scan = |doc: &Value, apply| {
        json_store::write(&paths.metadata(), doc).unwrap();
        let lib = Library::load_with(&paths, true).unwrap();
        svc.fill_emulated_series(
            &lib.games,
            &rom_series_systems(&lib),
            RomSeriesOptions { offline: true, apply, ..Default::default() },
            &|| false,
        )
        .unwrap()
    };
    for (source, locked, proposals) in [("manual", false, 1), ("launchbox", false, 2), ("launchbox", true, 1)] {
        let mut changed = metadata.clone();
        let row = &mut changed["games"][&color_key];
        row["platforms"] = json!(["Game Boy"]);
        row["fieldSources"]["platforms"] = json!(source);
        if locked {
            row["lockedFields"] = json!(["platforms"]);
        }
        assert_eq!(scan(&changed, false).matched, proposals);
    }
    assert_eq!(scan(&metadata, true).changed, 2);
    let mut expected = metadata;
    for row in expected["games"].as_object_mut().unwrap().values_mut() {
        row["series"] = json!("Crazy Chicken");
        row["fieldSources"]["series"] = json!("gamedb");
    }
    assert_eq!(json_store::read_value(&paths.metadata()).unwrap(), expected);
    assert_eq!(fs::read(paths.local_meta()).unwrap(), before_local);
}
