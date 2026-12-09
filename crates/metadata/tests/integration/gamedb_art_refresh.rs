//! A quality-only refresh of already matched GameDB artwork.
use std::fs;
use std::path::PathBuf;

use crate::common::{png_of, Resp, Server};
use heronite_data::{
    json_store,
    models::{CollectionGameMetadata, MetadataFile},
    paths::DataPaths,
};
use heronite_images::{thumbs, ImageRef, Opts, Variant};
use heronite_metadata::{
    images::gamedb_art_source,
    record::{self, SourceMatch},
    ArtKind, BulkArgs, BulkItem, BulkProgress, GameOutcome, MetadataApplyArgs, MetadataService, UpdateMode,
};
use indexmap::IndexMap;
use serde_json::json;

struct Setup {
    _dir: tempfile::TempDir,
    paths: DataPaths,
    server: Server,
    service: MetadataService,
}

fn png_low() -> Vec<u8> {
    include_bytes!("../fixtures/gamedb-art/cover-528x748.png").to_vec()
}

fn png_high() -> Vec<u8> {
    include_bytes!("../fixtures/gamedb-art/cover-761x1080.png").to_vec()
}

fn hero_low() -> Vec<u8> {
    include_bytes!("../fixtures/gamedb-art/hero-1280x720.png").to_vec()
}

fn hero_high() -> Vec<u8> {
    include_bytes!("../fixtures/gamedb-art/hero-1920x1080.png").to_vec()
}

fn url(size: &str, image: &str) -> String {
    format!("https://images.igdb.com/igdb/image/upload/t_{size}/{image}.jpg")
}

impl Setup {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let server = Server::start(|req| match req.path() {
            "/cdn/igdb/image/upload/t_1080p/cover.jpg" => Resp::image(png_high()),
            "/cdn/igdb/image/upload/t_1080p/hero.jpg" => Resp::image(hero_high()),
            "/cdn/igdb/image/upload/t_1080p/bad.jpg" => Resp::status(404),
            "/cdn/igdb/image/upload/t_1080p/invalid.jpg" => {
                Resp::html("<html>This is not an image, even though its HTTP status is 200</html>")
            }
            // A recognisable image header with dimensions, but no valid
            // image data. A size/header check alone would accept this.
            "/cdn/igdb/image/upload/t_1080p/broken.jpg" => Resp::image(png_of(761, 1080, 1024)),
            _ => Resp::status(404),
        });
        let mut endpoints = server.endpoints();
        endpoints.origins.push(("https://images.igdb.com".into(), format!("{}/cdn", server.base)));
        json_store::write(&paths.collection_settings(), &json!({"metadata":{"downloadImages":false}})).unwrap();
        let service = MetadataService::with_endpoints(paths.clone(), endpoints);
        service.set_source_enabled("gamedb", true).unwrap();
        Self { _dir: dir, paths, server, service }
    }

    fn detail(&self, id: u64, cover: &str, adult: bool) {
        let themes = if adult { json!([{"id":42,"name":"Erotic"}]) } else { json!([]) };
        let entry = json!({
            "id":id,"name":"Game", "platforms":[6], "summary":"new description",
            "cover":{"image_id":cover}, "screenshots":[{"image_id":"hero"}], "themes":themes,
        });
        let path = self.paths.source_cache_dir("gamedb").join(format!("v1/games/{id}.json"));
        json_store::write(&path, &entry).unwrap();
    }

    fn md(&self, app: &str, id: u64) -> CollectionGameMetadata {
        let mut md: CollectionGameMetadata = serde_json::from_value(json!({
            "appName":app,"runner":"sideload","title":"Game","description":"old description",
            "fetchedAt":"2020-01-01T00:00:00.000Z","steamAppId":"123",
            "fieldSources":{"description":"manual"},
        }))
        .unwrap();
        record::set_source_match(&mut md, "gamedb", SourceMatch { id: id.to_string(), ..Default::default() }, None);
        md
    }

    fn local(&self, md: &mut CollectionGameMetadata, kind: ArtKind, provider: &str, bytes: &[u8]) -> PathBuf {
        let folder = format!("sideload_{}", md.app_name);
        let file = format!("{}.png", kind.file_stem());
        let path = self.paths.metadata_art_dir().join(&folder).join(&file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        *kind.of_record_mut(md) = Some(format!("localart://metadata-art/{folder}/{file}"));
        md.field_sources.insert(kind.as_str().into(), provider.into());
        path
    }

    fn put(&self, md: &CollectionGameMetadata) {
        json_store::update::<MetadataFile, _>(&self.paths.metadata(), |f| {
            f.games.insert(format!("sideload:{}", md.app_name), md.clone());
            Ok(())
        })
        .unwrap();
    }

    fn get(&self, app: &str) -> CollectionGameMetadata {
        self.service.get_game_metadata("sideload", app).unwrap().unwrap()
    }

    fn refresh(&self, apps: &[&str]) -> BulkProgress {
        let games = apps
            .iter()
            .map(|a| BulkItem { app_name: (*a).into(), runner: "sideload".into(), title: "Game".into(), steam_app_id: None })
            .collect();
        self.service.run_bulk_metadata(
            &BulkArgs::update(games, UpdateMode::Refresh, Some(vec!["cover".into(), "hero".into()]), Some(vec!["gamedb".into()])),
            &|_| {},
        )
    }
}

fn thumb_key(path: &std::path::Path) -> thumbs::ThumbKey {
    let identity = thumbs::source_identity(&ImageRef::File(path.into())).unwrap();
    thumbs::thumb_key(&identity, Variant::Cover, 500, 700, &Opts::new(PathBuf::new(), None))
}

#[test]
fn sharpen_cached_gamedb_art_without_rescraping_or_replacing_other_art() {
    let s = Setup::new();
    s.detail(1, "cover", false);
    let mut cover = s.md("cover", 1);
    let old_cover = s.local(&mut cover, ArtKind::Cover, "gamedb", &png_low());
    let steam_hero = s.local(&mut cover, ArtKind::Hero, "steam", b"Steam hero bytes");
    s.put(&cover);
    let before = serde_json::to_value(&cover).unwrap();
    let old_key = thumb_key(&old_cover);
    let mut opts = Opts::new(s.paths.root.join("images-cache"), Some(s.paths.root.join("thumbs")));
    opts.allow_network = false;
    // Render the same sized thumb before/after using the persistent cache,
    // not just the source key or the image's first bytes.
    let thumb = || heronite_images::load_cover(&[ImageRef::File(old_cover.clone())], 80, 110, &opts).unwrap();
    let old_thumb = thumb();

    let mut hero = s.md("hero", 1);
    let steam_cover = s.local(&mut hero, ArtKind::Cover, "steam", b"Steam cover bytes");
    let old_hero = s.local(&mut hero, ArtKind::Hero, "gamedb", &hero_low());
    s.put(&hero);
    let mut remote = s.md("remote", 1);
    remote.hero_url = Some(url("screenshot_huge", "hero"));
    remote.field_sources.insert("hero".into(), "gamedb".into());
    s.put(&remote);

    // None of these should even ask for the catalogue, whose ID has no
    // cached record. A GameDB match does not make Steam or manual art eligible.
    let mut unchanged = Vec::new();
    for (app, provider) in [("steam", "steam"), ("manual", "manual"), ("locked", "gamedb"), ("custom", "gamedb"), ("already", "gamedb")] {
        let mut md = s.md(app, 99);
        let path = s.local(&mut md, ArtKind::Cover, provider, &png_low());
        if app == "locked" {
            record::set_locked(&mut md, "cover", true);
        }
        if app == "already" {
            md.extra.insert("gamedbCoverSource".into(), json!(url("1080p", "small-original")));
        }
        unchanged.push((app, serde_json::to_value(&md).unwrap(), path));
        s.put(&md);
    }
    let art = json!({"games":{"sideload:custom":{"coverUrl":"localart://art/custom/cover.png"}}});
    json_store::write(&s.paths.art(), &art).unwrap();
    let apps = ["cover", "hero", "remote", "steam", "manual", "locked", "custom", "already"];
    let done = s.refresh(&apps);
    assert_eq!(done.tally().updated, 3);
    assert_eq!(s.server.count(|_| true), 2, "only the two old local pictures need network requests");
    assert_eq!(s.server.count(|r| r.path().starts_with("/gamedb/")), 0, "reuse the exact cached catalogue record");
    assert_eq!(fs::read(&old_cover).unwrap(), png_high());
    assert_ne!(
        thumb_key(&old_cover),
        old_key,
        "the localart URL stays the same, but resized thumbnails are keyed by the new source identity"
    );
    let new_thumb = thumb();
    assert_eq!((new_thumb.width, new_thumb.height), (80, 110));
    assert_ne!(new_thumb.bgra, old_thumb.bgra);
    assert_eq!(fs::read(&old_hero).unwrap(), hero_high());
    assert_eq!(fs::read(steam_cover).unwrap(), b"Steam cover bytes");
    assert_eq!(fs::read(steam_hero).unwrap(), b"Steam hero bytes");
    let saved = s.get("cover");
    assert_eq!(saved.cover_url, cover.cover_url);
    assert_eq!(gamedb_art_source(&saved, ArtKind::Cover), Some(url("1080p", "cover").as_str()));
    assert_eq!(s.get("remote").hero_url, Some(url("1080p", "hero")));
    let mut saved_json = serde_json::to_value(&saved).unwrap();
    saved_json.as_object_mut().unwrap().remove("gamedbCoverSource");
    assert_eq!(saved_json, before, "other fields, sources, matches and fetchedAt remain byte-for-byte equal as JSON values");
    for (app, old, path) in &unchanged {
        assert_eq!(serde_json::to_value(s.get(app)).unwrap(), *old);
        assert_eq!(fs::read(path).unwrap(), png_low());
    }
    assert_eq!(json_store::read_value(&s.paths.art()).unwrap(), art);

    assert!(s.service.undo_bulk_metadata().unwrap().is_some());
    assert_eq!(fs::read(&old_cover).unwrap(), png_low());
    assert_eq!(thumb(), old_thumb);
    assert_eq!(serde_json::to_value(s.get("cover")).unwrap(), before);
    assert_eq!(s.get("remote").hero_url, remote.hero_url);

    s.refresh(&apps);
    let requests = s.server.count(|_| true);
    s.refresh(&apps);
    assert_eq!(s.server.count(|_| true), requests, "once upgraded, no repeated CDN or catalogue requests (even a small source)");
}

#[test]
fn failed_or_filtered_refresh_leaves_offline_art_and_identity_intact() {
    let s = Setup::new();
    assert_eq!(heronite_metadata::picture_size::picture_size(&png_of(761, 1080, 1024)), Some((761, 1080)));
    for (id, name, adult) in [(1, "bad", false), (2, "invalid", false), (3, "adult", true), (4, "broken", false)] {
        s.detail(id, name, adult);
    }
    for (id, app) in [(1, "error"), (2, "invalid"), (3, "adult"), (4, "broken")] {
        let mut md = s.md(app, id);
        let path = s.local(&mut md, ArtKind::Cover, "gamedb", &png_low());
        s.put(&md);
        let before = serde_json::to_value(&md).unwrap();
        let old_key = thumb_key(&path);
        let done = s.refresh(&[app]);
        if app != "adult" {
            assert!(matches!(done.results[0].outcome, GameOutcome::Failed(_)));
        }
        assert_eq!(fs::read(&path).unwrap(), png_low());
        assert_eq!(thumb_key(&path), old_key);
        assert_eq!(serde_json::to_value(s.get(app)).unwrap(), before);
    }
    assert_eq!(s.server.count(|_| true), 3, "adult artwork never reaches the CDN");
    s.service.set_source_field_enabled("gamedb", "cover", false).unwrap();
    s.refresh(&["error"]);
    assert_eq!(s.server.count(|_| true), 3);
    s.service.set_source_field_enabled("gamedb", "cover", true).unwrap();
    s.service.set_source_enabled("gamedb", false).unwrap();
    s.refresh(&["error"]);
    assert_eq!(s.server.count(|_| true), 3);
}

#[test]
fn a_missing_upgraded_file_is_retried() {
    let s = Setup::new();
    s.detail(1, "cover", false);
    let mut md = s.md("missing", 1);
    let path = s.local(&mut md, ArtKind::Cover, "gamedb", &png_low());
    md.extra.insert("gamedbCoverSource".into(), json!(url("1080p", "cover")));
    s.put(&md);
    fs::remove_file(&path).unwrap();
    s.refresh(&["missing"]);
    assert_eq!(s.server.count(|_| true), 1);
    assert_eq!(fs::read(path).unwrap(), png_high());
}

#[test]
fn new_gamedb_art_is_kept_offline_in_1080p_and_failed_download_keeps_its_url() {
    let s = Setup::new();
    s.detail(1, "cover", false);
    s.detail(2, "bad", false);
    let fetch = |app: &str, id: &str| {
        s.service
            .apply_game_metadata(&MetadataApplyArgs {
                app_name: app.into(),
                runner: "sideload".into(),
                title: "Game".into(),
                only_sources: Some(vec!["gamedb".into()]),
                only_fields: Some(vec!["cover".into(), "hero".into()]),
                pins: Some(IndexMap::from([("gamedb".into(), Some(id.into()))])),
                download_images: Some(true),
                ..Default::default()
            })
            .unwrap()
    };
    let saved = fetch("new", "1");
    assert_eq!(saved.cover_url.as_deref(), Some("localart://metadata-art/sideload_new/cover.png"));
    assert_eq!(saved.hero_url.as_deref(), Some("localart://metadata-art/sideload_new/hero.png"));
    assert_eq!(saved.extra["gamedbCoverSource"], json!(url("1080p", "cover")));
    assert_eq!(saved.extra["gamedbHeroSource"], json!(url("1080p", "hero")));
    assert_eq!(fs::read(s.paths.metadata_art_dir().join("sideload_new/cover.png")).unwrap(), png_high());
    assert_eq!(fs::read(s.paths.metadata_art_dir().join("sideload_new/hero.png")).unwrap(), hero_high());
    let failed = fetch("new_failed", "2");
    assert_eq!(failed.cover_url, Some(url("1080p", "bad")));
    assert!(!failed.extra.contains_key("gamedbCoverSource"));
    assert!(!s.paths.metadata_art_dir().join("sideload_new_failed/cover.png").exists());
    assert_eq!(s.server.count(|r| r.path().starts_with("/cdn/igdb/image/upload/t_1080p/")), 4);
    assert_eq!(s.server.count(|r| r.path().starts_with("/cdn/") && !r.path().contains("/t_1080p/")), 0);
}
