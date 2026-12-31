//! Art console mode uses beyond covers and the wide art: game logos.
//! Built only while console mode is on.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::*;
use heronite_data::console_art::{logo_sources, LogoSource};
use heronite_data::CollectionGame;
use heronite_images::{ImageRef, Variant};

use super::super::CollectionView;
use crate::console::{kit, look};
use crate::images::{ImageStore, LogoSources};

/// Small logos in tiles and lists keep their plain artwork.
#[derive(Clone, Copy)]
enum Slot<'a> {
    Badge { size: (f32, f32) },
    Title { size: (f32, f32), display_width: f32 },
    Mark { request: &'a ShowcaseRequest, upcoming: bool },
    Showcase(&'a ShowcaseRequest),
    Preload { request: &'a ShowcaseRequest, compose: bool },
}

/// A slide keeps the raster sizes it actually requested, even after a resize.
/// Its private IDs let a timeout cancel only this generation of the pair.
#[derive(Clone)]
pub(super) struct ShowcaseRequest {
    pub key: SharedString,
    pub ids: [SharedString; 2],
    pub stage: (u32, u32),
    pub generation: u64,
    logo: (u32, u32),
}

impl ShowcaseRequest {
    pub(super) fn new(key: &SharedString, generation: u64, logo: (u32, u32), stage: (u32, u32)) -> Self {
        let mark = format!("l:{key}:showcase:{generation}:{}x{}", logo.0, logo.1).into();
        let art = super::backdrop::backdrop_id(Some(key), &format!("showcase-{generation}"), stage, 0.);
        Self { key: key.clone(), ids: [mark, art], logo, stage, generation }
    }
}

/// A plain logo can already be drawable while its media lookup runs.
/// Wait only for the visible request's prerequisites, never for a download.
#[derive(Default)]
pub(super) struct Logo {
    pub(super) image: Option<ImageSource>,
    pub(super) waiting: bool,
}

/// Request priority of a logo: above the covers around it, below the hero art.
const LOGO_PRIORITY: i32 = 150;
/// Covers the visible titles and nearby tiles without retaining every game ever visited.
const MAX_LOGO_CHAINS: usize = 256;

/// A game's logo chain and the library entry (`G`) it was built from.
struct Entry<G> {
    game: Arc<G>,
    sources: LogoSources,
    idle: Option<LogoSources>,
}

/// Logo sources found per game (filled lazily, dropped with console mode).
pub(crate) struct LogoCache<G = CollectionGame> {
    games: HashMap<SharedString, Entry<G>>,
    inserted: VecDeque<SharedString>,
    /// The home folder (looked up once); `Some(None)` = there is none.
    home: Option<Option<PathBuf>>,
}

impl<G> Default for LogoCache<G> {
    fn default() -> Self {
        Self { games: HashMap::new(), inserted: VecDeque::new(), home: None }
    }
}

impl<G> LogoCache<G> {
    /// The chain of `key`: built on the first request and again when the
    /// library replaced the game (its art may have changed). `sources` lists
    /// the game's places given the home folder. Dropping a chain never evicts
    /// a texture. A changed source list invalidates this game's live requests.
    fn chain(&mut self, key: &SharedString, game: &Arc<G>, sources: impl FnOnce(Option<&Path>) -> Vec<LogoSource>) -> (LogoSources, bool) {
        if let Some(entry) = self.games.get(key).filter(|entry| Arc::ptr_eq(&entry.game, game)) {
            return (entry.sources.clone(), false);
        }
        let home = self.home.get_or_insert_with(dirs::home_dir).as_deref();
        let sources = LogoSources::new(&sources(home));
        let previous = self.games.insert(key.clone(), Entry { game: game.clone(), sources: sources.clone(), idle: None });
        let changed = match previous {
            Some(entry) => entry.sources.chain != sources.chain,
            None => {
                self.inserted.push_back(key.clone());
                if self.inserted.len() > MAX_LOGO_CHAINS {
                    let evicted = self.inserted.pop_front().expect("over capacity");
                    self.games.remove(&evicted);
                }
                false
            }
        };
        (sources, changed)
    }
}

impl<G> Entry<G> {
    /// Reuse file-only chains. Replacing URLs with their cache paths gives
    /// offline misses a distinct texture identity from ordinary requests.
    fn for_idle(&mut self, cache: impl FnOnce() -> PathBuf) -> LogoSources {
        self.idle
            .get_or_insert_with(|| {
                let dir = cache();
                let files: Vec<_> = self
                    .sources
                    .chain
                    .iter()
                    .map(|src| match src {
                        ImageRef::File(path) => LogoSource::File(path.clone()),
                        ImageRef::Url(url) => LogoSource::File(heronite_images::cache_path(&dir, url)),
                        ImageRef::Find { dir, .. } => LogoSource::SteamCache(dir.clone()),
                    })
                    .collect();
                LogoSources::new(&files)
            })
            .clone()
    }
}

impl CollectionView {
    pub(super) fn console_logo(&mut self, key: &SharedString, w: f32, h: f32, on_art: bool, window: &Window) -> Option<ImageSource> {
        self.logo_for_slot(key, on_art, Slot::Badge { size: (w, h) }, window).image
    }

    /// The prominent title on a game page, hero or full-screen game display.
    pub(super) fn console_title_logo(&mut self, key: &SharedString, w: f32, h: f32, on_art: bool, window: &Window) -> Option<ImageSource> {
        self.logo_for_slot(key, on_art, Slot::Title { size: (w, h), display_width: w }, window).image
    }

    /// Check the ordinary, cache-only mark before requesting a backdrop or optional media.
    pub(super) fn showcase_mark(&mut self, request: &ShowcaseRequest, upcoming: bool, window: &Window) -> Logo {
        self.logo_for_slot(&request.key, true, Slot::Mark { request, upcoming }, window)
    }

    pub(super) fn showcase_logo(
        &mut self,
        current: &ShowcaseRequest,
        next: Option<&ShowcaseRequest>,
        generation: u64,
        window: &Window,
    ) -> Option<ImageSource> {
        self.images.keep_physical_preload(Some(&current.key), next.map(|r| &r.key));
        // After a library reload the outgoing slide must keep its original mark.
        let visible = if current.generation == generation {
            self.logo_for_slot(&current.key, true, Slot::Showcase(current), window)
        } else {
            Logo::default()
        };
        // The visible game gets first use of the composition worker.
        if let Some(request) = next {
            self.logo_for_slot(&request.key, true, Slot::Preload { request, compose: !visible.waiting }, window);
        }
        visible.image
    }

    /// Some screens draw an existing fixed-size logo inside a narrower column.
    /// Fit the composite to that column while retaining the ordinary logo request.
    pub(super) fn console_title_logo_within(
        &mut self,
        key: &SharedString,
        size: (f32, f32),
        display_width: f32,
        on_art: bool,
        window: &Window,
    ) -> Option<ImageSource> {
        self.logo_for_slot(key, on_art, Slot::Title { size, display_width }, window).image
    }

    fn logo_for_slot(&mut self, key: &SharedString, on_art: bool, slot: Slot<'_>, window: &Window) -> Logo {
        let Some(game) = self.lib.as_ref().and_then(|lib| lib.get(key)).cloned() else { return Logo::default() };
        let shots = self.lib.as_ref().and_then(|l| Some(&l.settings.screenshots.folder).filter(|f| !f.is_empty())).map(PathBuf::from);
        let paths = &self.data_paths;
        let (sources, stale) = self.console.logos.chain(key, &game, |home| logo_sources(paths, shots.as_deref(), home, &game));
        if stale {
            self.images.invalidate(&[format!("l:{key}:")]);
        }
        let px = kit::scale() * window.scale_factor();
        let (request, (pw, ph)) = match slot {
            Slot::Mark { request, .. } | Slot::Showcase(request) | Slot::Preload { request, .. } => (Some(request), request.logo),
            Slot::Badge { size: (w, h) } | Slot::Title { size: (w, h), .. } => {
                (None, ((w * px).round().max(1.) as u32, (h * px).round().max(1.) as u32))
            }
        };
        let idle = request.is_some();
        let sources = if idle {
            let Some(entry) = self.console.logos.games.get_mut(key) else { return Logo::default() };
            entry.for_idle(|| paths.images_cache_dir())
        } else {
            sources
        };
        let chain = &sources.chain;
        if chain.is_empty() {
            return Logo::default();
        }
        let ink = (!on_art && kit::light()).then_some(look::INK_RGB);
        let id = request.map_or_else(|| sources.texture_id(key, pw, ph, ink), |r| r.ids[0].clone());
        let variant = Variant::Fit { ink };
        let preload = matches!(slot, Slot::Preload { .. });
        let priority = if preload || matches!(slot, Slot::Mark { upcoming: true, .. }) { 0 } else { LOGO_PRIORITY };
        let logo = self.images.get_or_request(&id, || chain.to_vec(), pw, ph, variant, priority);
        if logo.is_none() && self.images.is_failed(&id) {
            if matches!(slot, Slot::Title { .. }) {
                self.images.clear_physical_game(key);
            }
            return Logo::default();
        }
        // The resolved texture includes the user's chosen logo and theme ink.
        // Prefer the last compatible composite during revalidation; otherwise
        // show the plain logo while the physical art is pending.
        let display_width = match slot {
            Slot::Mark { .. } => {
                return Logo { waiting: logo.is_none(), image: logo.map(ImageSource::Render) };
            }
            Slot::Badge { .. } => return Logo { image: logo.map(ImageSource::Render), waiting: false },
            Slot::Title { display_width, .. } => (display_width * px).round().max(1.) as u32,
            Slot::Showcase(_) | Slot::Preload { .. } => pw,
        };
        // The on-disk index and local logo can resolve concurrently. Waiting
        // for a redraw between them can cost most of a slide on a slow GPU.
        let physical = self.physical_media(&game, idle);
        if (idle && logo.is_none()) || matches!(slot, Slot::Preload { compose: false, .. }) {
            return Logo { image: None, waiting: true };
        }
        let waiting = matches!(physical, Some((_, None)));
        let composite = physical.and_then(|(lookup, candidates)| {
            let (media, allow_downloads) = candidates.as_ref().map_or((None, false), |(media, online)| (Some(media.as_ref()), *online));
            let request = |images: &mut ImageStore| {
                images.physical_logo(
                    key,
                    &lookup,
                    logo.as_ref(),
                    chain,
                    media,
                    ((pw, ph), (display_width.min(pw), ph)),
                    variant,
                    allow_downloads,
                )
            };
            if preload {
                self.images.preload_physical(request);
                None
            } else {
                request(&mut self.images)
            }
        });
        Logo { image: composite.or(logo).map(ImageSource::Render), waiting }
    }
}

#[cfg(test)]
mod tests {
    use super::{LogoCache, LogoSources};
    use crate::images::{logo_chain as to_chain, ImageStore};
    use futures::StreamExt;
    use gpui_kit::SharedString;
    use heronite_data::console_art::LogoSource;
    use heronite_images::ImageRef;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    /// Stands in for a library game: its logo sources are what the test says.
    fn sources(logo: &str) -> impl FnOnce(Option<&Path>) -> Vec<LogoSource> + '_ {
        move |home| {
            let mut s = vec![LogoSource::Url("https://x/mine.png".into()), LogoSource::Url(logo.into())];
            s.extend(home.map(|h| LogoSource::SteamCache(h.join("steam/570"))));
            s
        }
    }

    fn cache(home: Option<&str>) -> LogoCache<()> {
        LogoCache { home: Some(home.map(PathBuf::from)), ..Default::default() }
    }

    #[test]
    fn idle_logos_only_use_local_files_and_the_shared_disk_cache() {
        let url = "https://example.invalid/logo.png";
        let mut cache = cache(None);
        let game = Arc::new(());
        let key: SharedString = "sideload_game".into();
        let (regular, _) = cache.chain(&key, &game, |_| {
            vec![LogoSource::File("mine.png".into()), LogoSource::SteamCache("other".into()), LogoSource::Url(url.into())]
        });
        let dir = Path::new("cache");
        let entry = cache.games.get_mut(&key).unwrap();
        let idle = entry.for_idle(|| dir.to_owned());
        assert_eq!(
            &*idle.chain,
            &[
                ImageRef::File("mine.png".into()),
                ImageRef::Find { dir: "other".into(), name: "logo.png".into() },
                ImageRef::File(heronite_images::cache_path(dir, url)),
            ]
        );
        assert_ne!(idle.texture_id(&key, 400, 120, None), regular.texture_id(&key, 400, 120, None));
        assert!(Arc::ptr_eq(&idle.chain, &entry.for_idle(|| panic!("rebuilt")).chain));

        let (new, changed) = cache.chain(&key, &Arc::new(()), |_| vec![LogoSource::File("other.png".into())]);
        assert!(changed);
        let refreshed = cache.games.get_mut(&key).unwrap().for_idle(|| dir.to_owned());
        assert_eq!(refreshed.texture_id(&key, 400, 120, None), new.texture_id(&key, 400, 120, None));
        assert_ne!(refreshed.chain, idle.chain);
    }

    #[test]
    fn steam_cache_is_searched_by_the_loader() {
        let chain = to_chain(&[
            LogoSource::Url("https://x/a.png".into()),
            LogoSource::File("/tmp/b.png".into()),
            LogoSource::SteamCache("/s/appcache/librarycache/1".into()),
        ]);
        assert_eq!(
            chain,
            vec![
                ImageRef::Url("https://x/a.png".into()),
                ImageRef::File("/tmp/b.png".into()),
                ImageRef::Find { dir: "/s/appcache/librarycache/1".into(), name: "logo.png".into() },
            ]
        );
    }

    #[test]
    fn chain_is_built_once_and_rebuilt_when_the_game_changes() {
        let key: SharedString = "epic_Abc".into();
        let mut cache = cache(Some("/home/u"));

        let g = Arc::new(());
        let (cached, stale) = cache.chain(&key, &g, sources("https://x/store.png"));
        assert!(!stale, "the first build is not a change");
        assert_eq!(cached.chain[0], ImageRef::Url("https://x/mine.png".into()));
        assert_eq!(cached.chain[1], ImageRef::Url("https://x/store.png".into()));
        assert!(matches!(cached.chain[2], ImageRef::Find { .. }));

        // The same entry: reused, the sources are not even asked.
        let (cached, stale) = cache.chain(&key, &g, |_| panic!("built again"));
        assert_eq!((cached.chain.len(), stale), (3, false));

        // The library replaced the game with identical art: rebuilt, textures stay.
        assert!(!cache.chain(&key, &Arc::new(()), sources("https://x/store.png")).1);

        // New art: the textures made from the old chain are stale.
        let (cached, stale) = cache.chain(&key, &Arc::new(()), sources("https://x/other.png"));
        assert!(stale);
        assert_eq!(cached.chain[1], ImageRef::Url("https://x/other.png".into()));
    }

    #[test]
    fn browsing_a_large_library_bounds_cached_games_without_evicting_textures() {
        let mut cache = cache(None);
        let game = Arc::new(());
        for n in 0..50_000 {
            let key = SharedString::from(n.to_string());
            let (_, stale) = cache.chain(&key, &game, sources("https://x/logo.png"));
            assert!(!stale);
        }
        assert_eq!(cache.games.len(), super::MAX_LOGO_CHAINS);
        assert_eq!(cache.inserted.len(), super::MAX_LOGO_CHAINS);
    }

    #[test]
    fn a_game_without_logo_sources_has_an_empty_chain() {
        let key: SharedString = "epic_Abc".into();
        let mut cache = cache(None);
        assert!(cache.chain(&key, &Arc::new(()), |_| Vec::new()).0.chain.is_empty());
    }

    #[test]
    fn logo_ids_follow_sources_size_and_ink() {
        let key: SharedString = "epic_Abc".into();
        let a = LogoSources::new(&[LogoSource::Url("https://x/1.png".into())]);
        let b = LogoSources::new(&[LogoSource::Url("https://x/2.png".into())]);
        let plain = a.texture_id(&key, 400, 120, None);
        assert!(plain.starts_with("l:epic_Abc:"));
        assert_ne!(plain, b.texture_id(&key, 400, 120, None));
        assert_ne!(plain, a.texture_id(&key, 400, 120, Some([21, 25, 31])));
        assert_ne!(plain, a.texture_id(&key, 800, 240, None));
        let ink = [21, 25, 31];
        let desktop = a.theme_texture_id(&key, 400, 120, ink);
        assert_ne!(desktop, a.texture_id(&key, 400, 120, Some(ink)));
        assert_ne!(desktop, b.theme_texture_id(&key, 400, 120, ink));
    }

    #[test]
    fn plain_logos_stay_ready_after_257_different_games() {
        let dir = tempfile::tempdir().unwrap();
        let paths = heronite_data::DataPaths::at(dir.path());
        let (mut images, mut rx) = ImageStore::new(paths.images_cache_dir(), &heronite_data::AppPaths::for_data(&paths));
        let file = dir.path().join("small.png");
        image::RgbImage::new(8, 8).save(&file).unwrap();
        let game = Arc::new(());
        let mut cache = cache(None);
        let variant = heronite_images::Variant::Fit { ink: None };
        for n in 0..=super::MAX_LOGO_CHAINS {
            let key = SharedString::from(n.to_string());
            let (s, changed) = cache.chain(&key, &game, |_| vec![LogoSource::File(file.clone())]);
            assert!(!changed);
            let id = s.texture_id(&key, 8, 8, None);
            assert!(images.get_or_request(&id, || s.chain.to_vec(), 8, 8, variant, 1).is_none());
            images.on_loaded(futures::executor::block_on(rx.next()).unwrap());
        }
        let key = SharedString::from("0");
        assert!(!cache.games.contains_key(&key));
        let (s, changed) = cache.chain(&key, &game, |_| vec![LogoSource::File(file.clone())]);
        assert!(!changed);
        assert!(images.get_or_request(&s.texture_id(&key, 8, 8, None), || panic!("queued an extra load"), 8, 8, variant, 1).is_some());

        // The second game's old texture is also still resident. If its manual
        // logo changed while the chain was evicted, it must load the new one.
        let key = SharedString::from("1");
        assert!(!cache.games.contains_key(&key));
        let manual = dir.path().join("manual.png");
        image::RgbImage::new(6, 6).save(&manual).unwrap();
        let (s, _) = cache.chain(&key, &game, |_| vec![LogoSource::File(manual)]);
        assert!(images.get_or_request(&s.texture_id(&key, 8, 8, None), || s.chain.to_vec(), 8, 8, variant, 1).is_none());
        images.on_loaded(futures::executor::block_on(rx.next()).unwrap());
    }
}
