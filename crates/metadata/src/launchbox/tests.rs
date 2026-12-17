use std::io::Write;
use std::path::PathBuf;

use heronite_i18n::Lang;

use super::index::{ImageKind, Index};
use super::*;
use crate::launchbox::map::{pictures_for, record, region_order};
use crate::types::ArtKind;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/launchbox").join(name)).unwrap()
}

pub(super) fn fixture_zip() -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for name in ["Metadata.xml", "Files.xml"] {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(&fixture(name)).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn with_index() -> (tempfile::TempDir, DataPaths) {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let files = LaunchBox::files(&paths);
    std::fs::create_dir_all(files.dir()).unwrap();
    let archive = dir.path().join("Metadata.zip");
    std::fs::write(&archive, fixture_zip()).unwrap();
    build(&archive, &files.index(), &DownloadProgress::new()).unwrap();
    (dir, paths)
}

fn emulated(platform: &str, rom: Option<&str>, title: &str) -> SourceGame {
    SourceGame {
        app_name: "a".into(),
        runner: "sideload".into(),
        title: title.into(),
        emulated: true,
        platform: Some(platform.into()),
        rom_file: rom.map(Into::into),
        ..Default::default()
    }
}

fn found(lb: &LaunchBox, paths: &DataPaths, game: &SourceGame) -> Option<(i64, MatchedBy)> {
    lb.lookup(paths, game).into_option().map(|(g, by)| (g.id, by))
}

#[test]
fn the_index_keeps_what_the_source_uses() {
    let (_dir, paths) = with_index();
    let index = Index::open(&LaunchBox::index_path(&paths)).unwrap();
    assert_eq!(index.game_count().unwrap(), 27);
    let zelda = index.game(1318).unwrap().unwrap();
    assert_eq!(zelda.name, "The Legend of Zelda: A Link to the Past");
    assert_eq!(zelda.platform, "Super Nintendo Entertainment System");
    assert_eq!(zelda.released.as_deref(), Some("1991-11-21"));
    assert_eq!((zelda.detail.max_players, zelda.detail.votes), (Some(1), 1379));
    assert!(zelda.detail.overview.as_deref().is_some_and(|o| o.contains("Hyrule") && !o.contains('\n')));
    assert!(zelda.images.iter().filter(|i| i.kind == ImageKind::BoxFront).count() >= 4);
    assert_eq!(zelda.images.iter().filter(|i| i.kind == ImageKind::ClearLogo).count(), 2, "World and Japan");
    assert!(zelda.images.iter().filter(|i| i.kind == ImageKind::Background).count() <= 1);
    assert_eq!(zelda.images.iter().filter(|i| i.kind == ImageKind::Screenshot).count(), 2);
    let names = index.names_of(1318).unwrap();
    assert!(names.contains(&("legendofzeldaalinktothepast".to_string(), false)));
    assert!(names.iter().any(|(k, alt)| *alt && k == "zeldanodensetsukamigaminotriforce"));
    assert_eq!(index.game(999_999_999).unwrap(), None);
    let arcade = index.platform_ids(&["Arcade"]).unwrap();
    assert_eq!(index.file_key(&arcade, "SFA2").unwrap().as_deref(), Some("streetfighteralpha2"));
    assert_eq!(index.platform_ids(&["Arcade", "Nintendo 64", "Windows"]).unwrap().len(), 2, "unknown platforms left out");
}

#[test]
fn a_truncated_or_foreign_archive_builds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("index.sqlite");
    let zip = fixture_zip();
    let cut = dir.path().join("cut.zip");
    std::fs::write(&cut, &zip[..zip.len() / 2]).unwrap();
    assert!(build(&cut, &out, &DownloadProgress::new()).is_err());
    let text = dir.path().join("page.zip");
    std::fs::write(&text, b"<html>Too many requests</html>").unwrap();
    assert!(build(&text, &out, &DownloadProgress::new()).is_err());
    let mut short = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    short.start_file("Metadata.xml", zip::write::SimpleFileOptions::default()).unwrap();
    let xml = fixture("Metadata.xml");
    short.write_all(&xml[..xml.len() / 3]).unwrap();
    let short_zip = dir.path().join("short.zip");
    std::fs::write(&short_zip, short.finish().unwrap().into_inner()).unwrap();
    assert!(build(&short_zip, &out, &DownloadProgress::new()).is_err());
}

#[test]
fn lookups_by_dump_name() {
    let (_dir, paths) = with_index();
    let lb = LaunchBox::new();
    let cases = [
        ("nintendo_super_nes", "Legend of Zelda, The - A Link to the Past (USA).sfc", 1318),
        ("nintendo_super_nes", "Super Metroid (Japan, USA) (En,Ja).sfc", 299),
        ("sony_playstation", "Castlevania - Symphony of the Night (USA) (Track 1).bin", 511),
        ("sony_playstation", "Metal Gear Solid (USA) (Disc 2) (Rev 1).chd", 196),
        ("sony_playstation", "Final Fantasy VII (USA) (Disc 1).cue", 525),
        ("sega_genesis", "Sonic The Hedgehog 2 (World) (Rev A).md", 108429),
        ("nintendo_gameboyadvance", "Pokemon - FireRed Version (USA, Europe) (Rev 1).gba", 3490),
        ("arcade", "sfa2.zip", 2532),
    ];
    for (platform, rom, id) in cases {
        assert_eq!(found(&lb, &paths, &emulated(platform, Some(rom), "x")), Some((id, MatchedBy::ExactTitle)), "{rom}");
    }
}

#[test]
fn a_record_with_box_art_of_the_region() {
    let (_dir, paths) = with_index();
    let lb = LaunchBox::new();
    let zelda = lb.by_id(&paths, "1318").into_option().unwrap();
    let base = "https://images.launchbox-app.com";
    let md = record("a", "sideload", &zelda, &region_order("auto", Lang::En), base, None);
    assert_eq!(md.title.as_deref(), Some("The Legend of Zelda: A Link to the Past"));
    assert_eq!(md.cover_url.as_deref(), Some("https://images.launchbox-app.com/r2_689c3eda-bd3b-452d-997c-c25b5335656e.jpg"));
    assert_eq!(md.platforms, ["Super Nintendo Entertainment System"]);
    assert_eq!(md.developers, ["Nintendo EAD"]);
    assert_eq!(md.critic_score.map(|s| s.get()), Some(95.0));
    assert_eq!(md.game_modes, ["Single player"]);
    assert!(md.description.is_some() && md.release_date.as_deref() == Some("1991-11-21"));
    let br = record("a", "sideload", &zelda, &region_order("auto", Lang::PtBr), base, None);
    assert_eq!(
        br.cover_url.as_deref(),
        Some("https://images.launchbox-app.com/5abfc7aa-e11f-421d-8d7b-3c1ccb6c2437.jpg"),
        "the Brazilian box"
    );
    let jp = record("a", "sideload", &zelda, &region_order("Japan", Lang::En), base, None);
    assert_eq!(jp.cover_url.as_deref(), Some("https://images.launchbox-app.com/1d1c5081-6f2e-427a-ae3f-a05d9d21afeb.jpg"));
    assert_eq!(md.logo_url.as_deref(), Some("https://images.launchbox-app.com/r2_b4284db1-c07d-47f7-89f1-07f76b19f6a0.png"));
    assert_eq!(jp.logo_url.as_deref(), Some("https://images.launchbox-app.com/09b4a9a2-0a6a-4379-9abe-f0d0be045dce.png"));
    assert_eq!(pictures_for(&zelda, ArtKind::Logo).len(), 2);
    let hack = lb.by_id(&paths, "457477").into_option().unwrap();
    assert_eq!((hack.detail.votes, record("a", "s", &hack, &[], base, None).critic_score), (1, None));
    let sor = lb.by_id(&paths, "694").into_option().unwrap();
    assert_eq!(record("a", "s", &sor, &[], base, None).game_modes, ["Single player", "Multiplayer", "Co-operative"]);
}

#[test]
fn physical_pictures_are_typed_regional_and_bounded() {
    let (_dir, paths) = with_index();
    let lb = LaunchBox::new();
    let na = region_order("North America", Lang::En);
    let eu = region_order("Europe", Lang::En);
    let files = |id, platform, order: &[String]| lb.physical_media_files(&paths, id, platform, order);
    // Exact region before medium style: the American cart is 3D.
    assert_eq!(files("299", "nintendo_super_nes", &na)[0], "544c6db5-39b9-492c-957e-4412b3e99029.png");
    assert_eq!(files("299", "nintendo_super_nes", &eu)[0], "8ad979d8-d6ce-4b0e-b4bc-d17e3d5f3724.png");
    // Within a region a straight-on cart comes first.
    assert_eq!(files("1255", "nintendo_super_nes", &na)[0], "r2_0ca54db7-ba18-423e-b0e6-6614a293b482.png");
    assert_eq!(files("2638", "nintendo_gameboyadvance", &na)[0], "r2_b90e1e50-ed97-48a7-a52e-f683e051a60e.png");
    // This three-disc game has nine scans across three regions. The index
    // keeps two per region, and the artwork service gets at most four.
    let index = Index::open(&LaunchBox::index_path(&paths)).unwrap();
    let (_, images) = index.physical_images(525).unwrap().unwrap();
    assert_eq!(images.iter().filter(|i| i.kind == ImageKind::Disc).count(), 6);
    assert!(!index.game(525).unwrap().unwrap().images.iter().any(|i| i.kind == ImageKind::Disc), "normal lookups skip physical pictures");
    let discs = files("525", "sony_playstation", &eu);
    assert_eq!(discs.len(), 4);
    assert_eq!(&discs[..2], ["1d32493a-61ad-41fa-a492-6311f84f114b.png", "82ed5fe6-a7c1-48ce-9799-2bd122eb5478.png"]);
    assert!(files("525", "nintendo_gamecube", &eu).is_empty(), "stale ID on the wrong platform");
    assert!(files("914", "pc_windows", &na).is_empty());
    assert!(files("1318", "nintendo_super_nes", &na).is_empty(), "a box or clear logo cannot stand in for a cart");
}

/// A synthetic index of 150,000 games: a lookup stays far under a millisecond.
#[test]
fn lookups_are_fast_on_a_full_size_index() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::at(dir.path());
    let files = LaunchBox::files(&paths);
    std::fs::create_dir_all(files.dir()).unwrap();
    let platforms = ["Super Nintendo Entertainment System", "Sony Playstation", "Sega Genesis", "Windows", "Arcade"];
    let mut xml = String::from("<?xml version=\"1.0\"?>\n<LaunchBox>\n");
    for i in 0..150_000 {
        let platform = platforms[i % platforms.len()];
        xml.push_str(&format!(
            "<Game><Name>Game Number {i} Adventure</Name><DatabaseID>{i}</DatabaseID><Platform>{platform}</Platform><Overview>The story of game {i}.</Overview><CommunityRating>4</CommunityRating><CommunityRatingCount>12</CommunityRatingCount></Game>\n"
        ));
    }
    for i in (0..150_000).step_by(3) {
        xml.push_str(&format!(
            "<GameAlternateName><AlternateName>Other Name {i}</AlternateName><DatabaseID>{i}</DatabaseID></GameAlternateName>\n"
        ));
        xml.push_str(&format!("<GameImage><DatabaseID>{i}</DatabaseID><FileName>{i}.jpg</FileName><Type>Box - Front</Type><Region>World</Region></GameImage>\n"));
    }
    for i in (0..150_000).step_by(10) {
        xml.push_str(&format!("<GameImage><DatabaseID>{i}</DatabaseID><FileName>{i}.png</FileName><Type>Cart - Front</Type><Region>World</Region></GameImage>\n"));
    }
    xml.push_str("</LaunchBox>\n");
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("Metadata.xml", stored).unwrap();
    zip.write_all(xml.as_bytes()).unwrap();
    let archive = dir.path().join("Metadata.zip");
    std::fs::write(&archive, zip.finish().unwrap().into_inner()).unwrap();
    assert_eq!(build(&archive, &files.index(), &DownloadProgress::new()).unwrap().games, 150_000);

    let lb = LaunchBox::new();
    let games: Vec<SourceGame> = (0..200)
        .map(|n| {
            let i = n * 743 % 150_000;
            let platform = ["nintendo_super_nes", "sony_playstation", "sega_genesis"][i % 5 % 3];
            let rom = if i % 5 < 3 { format!("Game Number {i} Adventure (USA).bin") } else { "x.bin".into() };
            emulated(platform, Some(&rom), "Nothing like it")
        })
        .collect();
    let _ = lb.lookup(&paths, &games[0]);
    let start = std::time::Instant::now();
    for game in &games {
        let _ = lb.lookup(&paths, game);
    }
    let each = start.elapsed() / games.len() as u32;
    // About 0.1 ms in a release build; a debug build is slower, hence the
    // margin, and the Windows runners' disks and file APIs slower still.
    let bound = std::time::Duration::from_millis(if cfg!(windows) { 25 } else { 5 });
    assert!(each < bound, "{each:?} per lookup");
    let order = region_order("World", Lang::En);
    let start = std::time::Instant::now();
    for n in 0..200 {
        let id = (n * 740 % 150_000).to_string();
        assert_eq!(lb.physical_media_files(&paths, &id, "nintendo_super_nes", &order), [format!("{id}.png")]);
    }
    let each = start.elapsed() / 200;
    assert!(each < bound, "{each:?} per physical picture lookup");
    let hit = emulated("sony_playstation", Some("Game Number 1 Adventure (Japan).bin"), "x");
    assert_eq!(found(&lb, &paths, &hit), Some((1, MatchedBy::ExactTitle)));
}
