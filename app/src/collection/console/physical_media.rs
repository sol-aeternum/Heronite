//! Lazy LaunchBox index lookups for the prominent logo. Only the visible
//! games enter the bounded queue. Source files and textures use ImageStore.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{channel, Sender};
use futures::StreamExt;
use gpui_kit::*;
use heronite_data::organize::Organize;
use heronite_data::CollectionGame;
use heronite_i18n::Lang;
use heronite_images::ImageRef;
use indexmap::IndexMap;

use super::CollectionView;
use crate::dialogs::metadata_update::hub::{hub, HubGlobal};

const MAX_GAMES: usize = 96;
const QUEUE_SIZE: usize = 3;
const RECHECK_AFTER: Duration = Duration::from_secs(30);

struct Request {
    game: Arc<CollectionGame>,
    system: Arc<str>,
    lang: Lang,
}

struct Candidates {
    files: Arc<[ImageRef]>,
    online: bool,
    found_at: Instant,
}

struct Entry {
    game: Weak<CollectionGame>,
    system: Arc<str>,
    lang: Lang,
    // Keep showing a previous result while refreshing it.
    queued: bool,
    result: Option<Candidates>,
}

#[derive(Default)]
pub(super) struct MediaCache {
    entries: IndexMap<String, Entry>,
    tx: Option<Sender<Request>>,
    worker: Option<Task<()>>,
}

impl MediaCache {
    fn get(&mut self, game: &Arc<CollectionGame>, system: &str) -> Option<(Arc<[ImageRef]>, bool)> {
        let tx = self.tx.as_mut()?;
        let lang = heronite_i18n::current();
        if let Some(entry) = self
            .entries
            .get_mut(&game.key)
            .filter(|entry| entry.game.as_ptr() == Arc::as_ptr(game) && entry.system.as_ref() == system && entry.lang == lang)
        {
            let ready = entry.result.as_ref()?;
            if !entry.queued && ready.found_at.elapsed() >= RECHECK_AFTER {
                entry.queued = tx.try_send(Request { game: game.clone(), system: entry.system.clone(), lang }).is_ok();
            }
            return (!ready.files.is_empty()).then(|| (ready.files.clone(), ready.online));
        }
        let system: Arc<str> = system.into();
        // A full queue gets another chance after the next result redraws.
        tx.try_send(Request { game: game.clone(), system: system.clone(), lang }).ok()?;
        if self.entries.len() == MAX_GAMES && !self.entries.contains_key(&game.key) {
            self.entries.shift_remove_index(0);
        }
        self.entries.insert(game.key.clone(), Entry { game: Arc::downgrade(game), system, lang, queued: true, result: None });
        None
    }

    fn finish(&mut self, request: &Request, result: Candidates) {
        if let Some(entry) = self.entries.get_mut(&request.game.key) {
            if entry.game.as_ptr() == Arc::as_ptr(&request.game) && entry.system == request.system && entry.lang == request.lang {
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
        if enabled == self.console.media.worker.is_some() {
            return;
        }
        if !enabled {
            self.forget_physical_media();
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
                        let online = crate::services::downloads::has_network();
                        let urls = service.launchbox_physical_media(&request.game, &request.system, online);
                        let files = urls.into_iter().map(ImageRef::Url).collect();
                        (request, Candidates { files, online, found_at: Instant::now() })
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

    /// Drops queued work and cached results after a database change or
    /// when the switch goes off. A new worker gets a separate receiver.
    pub(in crate::collection) fn forget_physical_media(&mut self) {
        self.console.media = MediaCache::default();
        self.images.clear_physical_logos();
    }

    pub(super) fn physical_media(&mut self, game: &Arc<CollectionGame>) -> Option<(Arc<[ImageRef]>, bool)> {
        self.console.media.tx.as_ref()?;
        let organize = Organize { extras: Some(&self.game_extras), ..Default::default() };
        let system = organize.system_id(game).filter(|id| *id != "other")?;
        self.console.media.get(game, system)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use futures::channel::mpsc::channel;
    use heronite_data::{json_store, DataPaths, Library};
    use heronite_images::ImageRef;
    use serde_json::json;

    use super::{Candidates, MediaCache, MAX_GAMES, QUEUE_SIZE, RECHECK_AFTER};

    #[test]
    fn scrolling_a_large_library_bounds_media_lookups_and_rejects_stale_results() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        std::fs::create_dir_all(paths.sideload_library().parent().unwrap()).unwrap();
        json_store::write(&paths.sideload_library(), &json!({"games":[{"runner":"sideload","app_name":"rom","title":"ROM","install":{}}]}))
            .unwrap();
        let lib = Library::load(&paths).unwrap();
        let mut game = lib.get("sideload_rom").unwrap().clone();
        let system = "nintendo_super_nes";
        let mut disabled = MediaCache::default();
        assert!(disabled.get(&game, system).is_none() && disabled.entries.is_empty());
        let (tx, mut rx) = channel(QUEUE_SIZE);
        let mut cache = MediaCache { tx: Some(tx), ..Default::default() };
        let mut completed = 0;
        for n in 0..20_000 {
            Arc::make_mut(&mut game).key = format!("sideload_{n}");
            assert!(cache.get(&game, system).is_none());
            if n % 10 == 0 {
                if let Ok(request) = rx.try_recv() {
                    cache.finish(&request, Candidates { files: Arc::from([]), online: true, found_at: Instant::now() });
                    completed += 1;
                }
            }
        }
        let mut queued = 0;
        while rx.try_recv().is_ok() {
            queued += 1;
        }
        assert_eq!(completed, 2_000);
        assert!(queued <= QUEUE_SIZE + 1); // futures reserves one slot for each sender.
        assert_eq!(cache.entries.len(), MAX_GAMES);

        Arc::make_mut(&mut game).key = "sideload_replaced".into();
        cache.get(&game, system);
        let stale = rx.try_recv().unwrap();
        let replacement = Arc::new((*game).clone());
        cache.get(&replacement, system);
        let current = rx.try_recv().unwrap();
        let result = || Candidates {
            files: Arc::from([ImageRef::Url("https://example.test/cart.png".into())]),
            online: true,
            found_at: Instant::now(),
        };
        cache.finish(&stale, result());
        assert!(cache.get(&replacement, system).is_none());
        cache.finish(&current, result());
        assert_eq!(cache.get(&replacement, system).unwrap().0.len(), 1);
        assert!(rx.try_recv().is_err(), "repeat draws reuse the resolved files");

        let older = Candidates { files: Arc::from([]), online: false, found_at: Instant::now() - RECHECK_AFTER };
        cache.finish(&current, older);
        assert!(cache.get(&replacement, system).is_none());
        let retry = rx.try_recv().expect("retry an offline miss when an old index or the network may have changed");
        assert!(cache.get(&replacement, system).is_none() && rx.try_recv().is_err());
        cache.finish(&retry, result());
        assert!(cache.get(&replacement, system).unwrap().1, "the resumed connection permits image downloads");
    }
}
