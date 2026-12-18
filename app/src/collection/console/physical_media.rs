//! Lazy LaunchBox index lookups for prominent logos. The bounded queue
//! accepts visible games and one Showcase successor. Textures use ImageStore.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::channel::mpsc::{channel, Sender};
use futures::StreamExt;
use gpui_kit::*;
use heronite_data::organize::Organize;
use heronite_data::CollectionGame;
use heronite_images::ImageRef;
use heronite_metadata::PhysicalMediaLookup;
use indexmap::IndexMap;

use super::CollectionView;
use crate::dialogs::metadata_update::hub::{hub, HubGlobal};

const MAX_GAMES: usize = 96;
const QUEUE_SIZE: usize = 3;
const RECHECK_AFTER: Duration = Duration::from_secs(30);

struct Request {
    lookup: PhysicalMediaLookup,
    generation: u64,
    local_index_only: bool,
}

struct Candidates {
    files: Arc<[ImageRef]>,
    online: bool,
    found_at: Instant,
}

impl Request {
    fn resolve(&self, online: bool, find: impl FnOnce(&PhysicalMediaLookup, bool) -> Vec<String>) -> Candidates {
        // Showcase may fetch art for the current and next logos, but must never
        // trigger a database download while the slideshow runs.
        let urls = find(&self.lookup, online && !self.local_index_only);
        Candidates { files: urls.into_iter().map(ImageRef::Url).collect(), online, found_at: Instant::now() }
    }
}

struct Entry {
    lookup: PhysicalMediaLookup,
    generation: u64,
    queued: bool,
    local_index_only: bool,
    result: Option<Candidates>,
}

#[derive(Default)]
pub(super) struct MediaCache {
    entries: IndexMap<String, Entry>,
    tx: Option<Sender<Request>>,
    worker: Option<Task<()>>,
    next_generation: u64,
}

impl MediaCache {
    pub(super) fn enabled(&self) -> bool {
        self.tx.is_some()
    }

    fn get(&mut self, lookup: &PhysicalMediaLookup, local_index_only: bool) -> Option<(Arc<[ImageRef]>, bool)> {
        let tx = self.tx.as_mut()?;
        let key = &lookup.game_key;
        if let Some(mut entry) = self.entries.shift_remove(key).filter(|entry| entry.lookup == *lookup) {
            // A foreground title can upgrade the index immediately after a Showcase lookup.
            let upgrade = entry.local_index_only && !local_index_only;
            if !entry.queued && (upgrade || entry.result.as_ref().is_none_or(|ready| ready.found_at.elapsed() >= RECHECK_AFTER)) {
                self.next_generation += 1;
                let generation = self.next_generation;
                if tx.try_send(Request { lookup: lookup.clone(), generation, local_index_only }).is_ok() {
                    entry.queued = true;
                    entry.local_index_only = local_index_only;
                    entry.generation = generation;
                }
            }
            let ready = entry.result.as_ref().map(|ready| (ready.files.clone(), ready.online));
            self.entries.insert(key.clone(), entry);
            return ready;
        }
        // A full queue gets another chance after the next result redraws.
        self.next_generation += 1;
        let generation = self.next_generation;
        tx.try_send(Request { lookup: lookup.clone(), generation, local_index_only }).ok()?;
        if self.entries.len() == MAX_GAMES {
            self.entries.shift_remove_index(0);
        }
        self.entries.insert(key.clone(), Entry { lookup: lookup.clone(), generation, queued: true, local_index_only, result: None });
        None
    }

    fn finish(&mut self, request: &Request, result: Candidates) {
        if let Some(entry) = self.entries.get_mut(&request.lookup.game_key) {
            if entry.queued && entry.generation == request.generation && entry.lookup == request.lookup {
                entry.result = Some(result);
                entry.queued = false;
            }
        }
    }
}

impl CollectionView {
    pub(super) fn sync_physical_media(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let enabled = enabled
            && self
                .lib
                .as_ref()
                .is_some_and(|l| heronite_data::source_prefs::is_on(&l.settings.metadata, heronite_metadata::launchbox::SOURCE));
        if !enabled {
            self.forget_physical_media();
            return;
        }
        if self.console.media.worker.is_some() {
            return;
        }
        if !cx.has_global::<HubGlobal>() {
            return;
        }
        let service = hub(cx).read(cx).service.clone();
        let (tx, mut rx) = channel::<Request>(QUEUE_SIZE);
        self.console.media.tx = Some(tx);
        self.console.media.worker = Some(cx.spawn(async move |this, cx| {
            while let Some(request) = rx.next().await {
                let service = service.clone();
                let (request, result) = cx
                    .background_spawn(async move {
                        let result = request.resolve(crate::services::downloads::has_network(), |lookup, refresh| {
                            service.launchbox_physical_media_for(lookup, refresh)
                        });
                        (request, result)
                    })
                    .await;
                if this
                    .update(cx, |this, cx| {
                        this.console.media.finish(&request, result);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    /// Discard cached candidates on database refresh, but only replace a
    /// compatible ready composite once the refreshed sources are resolved.
    /// A new worker gets a separate receiver and fresh request generations.
    pub(in crate::collection) fn refresh_physical_media(&mut self) {
        let next_generation = self.console.media.next_generation;
        self.console.media = MediaCache { next_generation, ..Default::default() };
        self.images.revalidate_physical_logos();
    }

    fn forget_physical_media(&mut self) {
        self.refresh_physical_media();
        self.images.clear_physical_logos();
    }

    pub(super) fn physical_media(
        &mut self,
        game: &Arc<CollectionGame>,
        local_index_only: bool,
    ) -> Option<(PhysicalMediaLookup, Option<(Arc<[ImageRef]>, bool)>)> {
        self.console.media.tx.as_ref()?;
        let organize = Organize { extras: Some(&self.game_extras), ..Default::default() };
        let lookup = organize
            .system_id(game)
            .filter(|id| *id != "other")
            .and_then(|system| PhysicalMediaLookup::new(game, system, &self.lib.as_ref()?.settings.metadata, heronite_i18n::current()));
        if lookup.is_none() || self.console.media.entries.get(&game.key).is_some_and(|entry| Some(&entry.lookup) != lookup.as_ref()) {
            self.console.media.entries.shift_remove(&game.key);
            self.images.clear_physical_game(&game.key);
        }
        let lookup = lookup?;
        let result = self.console.media.get(&lookup, local_index_only);
        if result.as_ref().is_some_and(|(files, _)| files.is_empty()) {
            self.images.clear_physical_game(&game.key);
        }
        Some((lookup, result))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use futures::channel::mpsc::channel;
    use futures::StreamExt;
    use gpui_kit::SharedString;
    use heronite_data::models::MetadataSettings;
    use heronite_data::{json_store, source_prefs, AppPaths, CollectionGame, DataPaths, Library};
    use heronite_i18n::Lang;
    use heronite_images::{ImageRef, Variant};
    use heronite_metadata::PhysicalMediaLookup;
    use serde_json::json;

    use super::{Candidates, MediaCache, MAX_GAMES, QUEUE_SIZE, RECHECK_AFTER};
    use crate::images::ImageStore;

    const SYSTEM: &str = "nintendo_super_nes";

    fn fixture(paths: &DataPaths) -> Library {
        std::fs::create_dir_all(paths.sideload_library().parent().unwrap()).unwrap();
        let mut games = vec![json!({"runner":"sideload","app_name":"rom","title":"ROM","install":{}})];
        games.extend(
            ('B'..='Z').map(|title| json!({"runner":"sideload","app_name":title.to_string(),"title":title.to_string(),"install":{}})),
        );
        json_store::write(&paths.sideload_library(), &json!({"games":games})).unwrap();
        json_store::write(
            &paths.local_meta(),
            &json!({"games":{"rom":{"appName":"rom","runner":"sideload","title":"ROM","source":"emulator",
            "launchKind":"emulator","platformId":SYSTEM,"selectedRomPath":"/roms/ROM (Europe).sfc"}}}),
        )
        .unwrap();
        json_store::write(
            &paths.metadata(),
            &json!({"games":{"sideload:rom":{"appName":"rom","runner":"sideload",
            "sourceMatches":{"launchbox":{"id":"299","pinned":true}}}}}),
        )
        .unwrap();
        Library::load(paths).unwrap()
    }

    fn lookup(game: &CollectionGame) -> PhysicalMediaLookup {
        PhysicalMediaLookup::new(game, SYSTEM, &MetadataSettings::default(), Lang::En).unwrap()
    }

    fn candidates(files: Arc<[ImageRef]>, online: bool) -> Candidates {
        Candidates { files, online, found_at: Instant::now() }
    }

    #[test]
    fn showcase_can_fetch_visible_art_without_upgrading_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let lib = fixture(&DataPaths::at(dir.path()));
        let identity = lookup(lib.get("sideload_rom").unwrap());
        let (tx, mut rx) = channel(QUEUE_SIZE);
        let mut cache = MediaCache { tx: Some(tx), ..Default::default() };
        assert!(!MediaCache::default().enabled());
        assert!(cache.enabled());
        for _ in 0..120 {
            assert!(cache.get(&identity, true).is_none());
        }
        let req = rx.try_recv().unwrap();
        let ready = req.resolve(true, |lookup, refresh| {
            assert_eq!(lookup, &identity);
            assert!(!refresh);
            vec!["https://example.invalid/cart.png".into()]
        });
        let files = ready.files.clone();
        assert!(matches!(files.as_ref(), [ImageRef::Url(_)]));
        cache.finish(&req, ready);
        for _ in 0..120 {
            let (ready, online) = cache.get(&identity, true).unwrap();
            assert!(online && Arc::ptr_eq(&ready, &files) && rx.try_recv().is_err());
        }
        // Opening the title can refresh the index. A subsequent offline
        // slideshow still sees the candidates, for use from disk only.
        assert!(cache.get(&identity, false).unwrap().1);
        let req = rx.try_recv().unwrap();
        let foreground = req.resolve(true, |_, refresh| {
            assert!(refresh);
            Vec::new()
        });
        assert!(foreground.online);
        let offline = req.resolve(false, |_, refresh| {
            assert!(!refresh);
            vec!["https://example.invalid/cart.png".into()]
        });
        cache.finish(&req, offline);
        let (ready, online) = cache.get(&identity, true).unwrap();
        assert!(!online && ready == files && rx.try_recv().is_err());
    }

    #[test]
    fn unrelated_scraper_writes_and_reloads_keep_the_visible_composite() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let mut lib = fixture(&paths);
        let key: SharedString = "sideload_rom".into();
        let logo_path = dir.path().join("logo.png");
        let cart_path = dir.path().join("cart.png");
        image::RgbaImage::from_pixel(80, 20, image::Rgba([250, 20, 80, 255])).save(&logo_path).unwrap();
        image::RgbaImage::from_fn(40, 40, |x, y| image::Rgba([0, 255, 0, if x > 0 && y > 0 { 255 } else { 0 }])).save(&cart_path).unwrap();
        let chain = [ImageRef::File(logo_path)];
        let media: Arc<[ImageRef]> = Arc::from([ImageRef::File(cart_path)]);
        let (tx, mut rx) = channel(QUEUE_SIZE);
        let mut cache = MediaCache { tx: Some(tx), ..Default::default() };
        let (mut images, mut loaded) = ImageStore::new(paths.images_cache_dir(), &AppPaths::for_data(&paths));
        let identity = lookup(lib.get(&key).unwrap());
        assert!(cache.get(&identity, false).is_none());
        let req = rx.try_recv().unwrap();
        cache.finish(&req, candidates(media.clone(), false));
        let ordinary: SharedString = "l:sideload_rom:180x64".into();
        let variant = Variant::Fit { ink: None };
        let size = (180, 64);
        images.get_or_request(&ordinary, || chain.to_vec(), size.0, size.1, variant, 1);
        images.on_loaded(futures::executor::block_on(loaded.next()).unwrap());
        let logo = images.get_or_request(&ordinary, || panic!("foreground reloaded"), size.0, size.1, variant, 1).unwrap();
        assert!(images.physical_logo(&key, &identity, Some(&logo), &chain, Some(&media), (size, size), variant, false).is_none());
        images.on_loaded(futures::executor::block_on(loaded.next()).unwrap());
        let ready = images.physical_logo(&key, &identity, Some(&logo), &chain, Some(&media), (size, size), variant, false).unwrap();

        // The scraper writes another title's record; the watcher then reloads
        // the entire collection and retries failed images, just as in reload().
        for title in 'B'..='Z' {
            heronite_metadata::store::upsert_game_metadata(
                &paths,
                serde_json::from_value(json!({
                    "appName":title.to_string(),"runner":"sideload","description":"scraped"
                }))
                .unwrap(),
            )
            .unwrap();
            images.clear_failed();
            images.recheck_sources();
            let previous = lib.get(&key).unwrap().clone();
            lib = Library::load(&paths).unwrap();
            assert!(!Arc::ptr_eq(&previous, lib.get(&key).unwrap()));
            assert!(lib.get(&format!("sideload_{title}")).unwrap().metadata.is_some());
            let next = lookup(lib.get(&key).unwrap());
            assert_eq!(next, identity);
            let (files, online) = cache.get(&next, false).expect("candidate reuse");
            assert!(Arc::ptr_eq(&files, &media));
            let front = images.get_or_request(&ordinary, || chain.to_vec(), size.0, size.1, variant, 1).unwrap();
            assert!(Arc::ptr_eq(&front, &logo));
            let composite = images
                .physical_logo(&key, &next, Some(&front), &chain, Some(&files), (size, size), variant, online)
                .expect("composite must stay visible");
            assert!(Arc::ptr_eq(&composite, &ready));
            assert!(rx.try_recv().is_err() && loaded.try_recv().is_err(), "no redundant lookup or composition");
        }
    }

    #[test]
    fn scrolling_a_large_library_bounds_media_lookups_and_rejects_stale_results() {
        let dir = tempfile::tempdir().unwrap();
        let lib = fixture(&DataPaths::at(dir.path()));
        let mut game = lib.get("sideload_rom").unwrap().clone();
        let mut disabled = MediaCache::default();
        assert!(disabled.get(&lookup(&game), false).is_none() && disabled.entries.is_empty());
        let (tx, mut rx) = channel(QUEUE_SIZE);
        let mut cache = MediaCache { tx: Some(tx), ..Default::default() };
        let mut completed = 0;
        for n in 0..20_000 {
            Arc::make_mut(&mut game).key = format!("sideload_{n}");
            assert!(cache.get(&lookup(&game), false).is_none());
            if n % 10 == 0 {
                if let Ok(request) = rx.try_recv() {
                    cache.finish(&request, candidates(Arc::from([]), true));
                    completed += 1;
                }
            }
        }
        let mut queued = 0;
        while rx.try_recv().is_ok() {
            queued += 1;
        }
        assert_eq!(completed, 2_000);
        assert!(queued <= QUEUE_SIZE + 1);
        assert_eq!(cache.entries.len(), MAX_GAMES);

        Arc::make_mut(&mut game).key = "sideload_replaced".into();
        let original = lookup(&game);
        cache.get(&original, false);
        let stale = rx.try_recv().unwrap();
        let replacement = Arc::new((*game).clone());
        assert_eq!(lookup(&replacement), original);
        assert!(cache.get(&lookup(&replacement), false).is_none() && rx.try_recv().is_err(), "equivalent Arc reuses pending lookup");

        let changed = PhysicalMediaLookup::new(&replacement, "nintendo_64", &MetadataSettings::default(), Lang::En).unwrap();
        cache.get(&changed, false);
        let other = rx.try_recv().unwrap();
        cache.get(&original, false);
        let current = rx.try_recv().unwrap();
        let result = || candidates(Arc::from([ImageRef::Url("https://example.test/cart.png".into())]), true);
        cache.finish(&stale, result());
        cache.finish(&other, result());
        assert!(cache.get(&original, false).is_none(), "even A-B-A rejects late results");
        cache.finish(&current, result());
        assert_eq!(cache.get(&original, false).unwrap().0.len(), 1);
        assert!(rx.try_recv().is_err(), "repeat draws reuse the resolved files");

        cache.entries.get_mut(&original.game_key).unwrap().result.as_mut().unwrap().found_at -= RECHECK_AFTER;
        assert!(cache.get(&original, false).is_some(), "retain candidates while rechecking");
        let refresh = rx.try_recv().unwrap();
        cache.finish(&refresh, Candidates { files: Arc::from([]), online: false, found_at: Instant::now() - RECHECK_AFTER });
        assert!(cache.get(&original, false).unwrap().0.is_empty());
        let retry = rx.try_recv().expect("retry an offline miss");
        assert!(cache.get(&original, false).unwrap().0.is_empty() && rx.try_recv().is_err());
        cache.finish(&retry, result());
        assert!(cache.get(&original, false).unwrap().1, "the resumed connection permits image downloads");
    }

    #[test]
    fn lookup_identity_tracks_match_eligibility_rom_language_and_region() {
        let dir = tempfile::tempdir().unwrap();
        let lib = fixture(&DataPaths::at(dir.path()));
        let mut game = lib.get("sideload_rom").unwrap().as_ref().clone();
        let original = lookup(&game);
        let mut settings = MetadataSettings::default();
        let identify = |game: &CollectionGame, settings: &MetadataSettings, lang| PhysicalMediaLookup::new(game, SYSTEM, settings, lang);
        assert_ne!(identify(&game, &settings, Lang::Fr).unwrap(), original);
        source_prefs::set_option(&mut settings, "launchbox", "boxRegion", Some(json!("Japan")));
        assert_ne!(identify(&game, &settings, Lang::En).unwrap(), original);
        source_prefs::set_on(&mut settings, "launchbox", false);
        assert!(identify(&game, &settings, Lang::En).is_none());
        Arc::make_mut(game.meta.as_mut().unwrap()).selected_rom_path = Some("/roms/ROM (Japan).sfc".into());
        assert_ne!(lookup(&game), original);
        let rom_changed = lookup(&game);
        let md = Arc::make_mut(game.metadata.as_mut().unwrap());
        heronite_metadata::record::set_source_match(
            md,
            "launchbox",
            heronite_metadata::SourceMatch { id: "300".into(), pinned: true, ..Default::default() },
            None,
        );
        assert_ne!(lookup(&game), rom_changed);
        let mut unlinked = game.clone();
        Arc::make_mut(unlinked.metadata.as_mut().unwrap()).extra.insert("notOn".into(), json!(["launchbox"]));
        assert!(identify(&unlinked, &MetadataSettings::default(), Lang::En).is_none());
        let md = Arc::make_mut(game.metadata.as_mut().unwrap());
        heronite_metadata::record::set_source_match(
            md,
            "launchbox",
            heronite_metadata::SourceMatch { id: "300".into(), ..Default::default() },
            None,
        );
        assert!(identify(&game, &MetadataSettings::default(), Lang::En).is_none());
    }
}
