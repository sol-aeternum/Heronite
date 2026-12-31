//! UI side of the image pipeline: asks `heronite-images` for display-sized
//! rasters on worker threads, turns them into GPUI textures on the UI
//! thread, and keeps a bounded LRU so GPU memory tracks what is on screen.

mod logos;
mod physical;

pub(crate) use logos::{logo_chain, LogoSources};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};
use gpui_kit::{DevicePixels, RenderImage, SharedString, Size, Window};
use heronite_data::cover_family::CoverFamily;
use heronite_data::AppPaths;
use heronite_images::{Decoded, ImageError, ImageRef, Loader, LoaderConfig, Opts, Request, RequestKey, Variant};

/// The source of a whole-cover texture and its original dimensions.
pub type OriginalSize = (ImageRef, (u32, u32));

/// A finished load: texture id, request generation, result, optional original
/// image dimensions (adaptive cover requests only).
pub type TextureLoad = (SharedString, u64, Result<Arc<Decoded>, ImageError>, Option<OriginalSize>);

pub enum Loaded {
    Texture(TextureLoad),
    PhysicalSourcesChanged { id: SharedString, generation: u64, foreground: bool },
}

/// The original bytes are either a local image or the download already kept
/// by the loader. This never downloads anything or reads a resized thumb.
pub fn original_path(source: &ImageRef, cache: &std::path::Path) -> Option<std::path::PathBuf> {
    match source {
        ImageRef::Url(url) => Some(heronite_images::cache_path(cache, url)),
        _ => source.local_path(),
    }
}

pub fn original_size(path: &std::path::Path) -> Option<(u32, u32)> {
    heronite_metadata::picture_size::file_size(path)
        // Also handle local artwork in formats beyond the metadata sources'
        // common PNG/JPEG/WebP/AVIF (e.g. GIF or BMP).
        .or_else(|| image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().ok())
}

/// Converts the data layer's chain (which ends with the bundled placeholder marker) to the loader's.
pub fn to_chain(chain: &[heronite_data::ImageRef]) -> Vec<heronite_images::ImageRef> {
    chain
        .iter()
        .filter_map(|r| match r {
            heronite_data::ImageRef::File(p) => Some(heronite_images::ImageRef::File(p.clone())),
            heronite_data::ImageRef::Url(u) => Some(heronite_images::ImageRef::Url(u.clone())),
            heronite_data::ImageRef::Fallback => None,
        })
        .collect()
}

/// Computes a game's cover, stage and cover-family image chains on demand from
/// the loaded [`heronite_data::Library`] instead of pre-allocating URL vectors
/// for every game in the library.
#[derive(Clone, Default)]
pub struct ArtChains {
    lib: Option<Arc<heronite_data::Library>>,
    shots: Option<Arc<std::path::PathBuf>>,
}

impl ArtChains {
    pub fn new(lib: Arc<heronite_data::Library>) -> Self {
        let shots =
            (!lib.settings.screenshots.folder.is_empty()).then(|| Arc::new(std::path::PathBuf::from(&lib.settings.screenshots.folder)));
        Self { lib: Some(lib), shots }
    }

    pub fn clear(&mut self) {
        self.lib = None;
        self.shots = None;
    }

    pub fn same_as(&self, other: &Self) -> bool {
        match (&self.lib, &other.lib) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    fn ctx<'a>(&'a self, lib: &'a heronite_data::Library) -> heronite_data::ArtContext<'a> {
        heronite_data::ArtContext::new(&lib.paths, self.shots.as_deref().map(std::path::PathBuf::as_path))
    }

    pub(crate) fn game(&self, key: &str) -> Option<(heronite_data::ArtContext<'_>, &heronite_data::CollectionGame)> {
        let lib = self.lib.as_deref()?;
        Some((self.ctx(lib), lib.get(key)?))
    }

    pub fn cover(&self, key: &str) -> Vec<heronite_images::ImageRef> {
        let Some((ctx, g)) = self.game(key) else { return Vec::new() };
        to_chain(&heronite_data::art::card_cover(&ctx, g))
    }

    pub fn stage(&self, key: &str) -> Vec<heronite_images::ImageRef> {
        let Some(lib) = self.lib.as_deref() else { return Vec::new() };
        let Some(g) = lib.get(key) else { return Vec::new() };
        to_chain(&heronite_data::art::stage_art(&self.ctx(lib), g))
    }

    pub fn has_stage(&self, key: &str) -> bool {
        let Some(lib) = self.lib.as_deref() else { return false };
        let Some(g) = lib.get(key) else { return false };
        heronite_data::art::has_stage_art(&self.ctx(lib), g)
    }

    /// A cover and its fallbacks, shared by the picture and its reflection.
    pub fn family(&self, family: CoverFamily, key: &str, cover_key: &str) -> Vec<heronite_images::ImageRef> {
        let tall = self.cover(cover_key);
        if family == CoverFamily::Tall {
            return tall;
        }
        let own = self.family_own(family, cover_key);
        let stage = if family == CoverFamily::Wide { self.stage(key) } else { Vec::new() };
        heronite_data::art::pick_family(family, &own, &stage, &tall).0
    }

    pub fn family_own(&self, family: CoverFamily, key: &str) -> Vec<heronite_images::ImageRef> {
        let Some(lib) = self.lib.as_deref() else { return Vec::new() };
        let Some(g) = lib.get(key) else { return Vec::new() };
        to_chain(&heronite_data::art::family_art(&self.ctx(lib), g, family))
    }

    pub fn has_family_own(&self, family: CoverFamily, key: &str) -> bool {
        let Some(lib) = self.lib.as_deref() else { return false };
        let Some(g) = lib.get(key) else { return false };
        heronite_data::art::has_family_art(&self.ctx(lib), g, family)
    }

    /// Cover chain for a `runner:appName` metadata key (`zoom` stored as `sideload`).
    pub fn cover_by_metadata_key(&self, metadata_key: &str) -> Vec<heronite_images::ImageRef> {
        let Some(lib) = self.lib.as_deref() else { return Vec::new() };
        let Some((runner, app_name)) = metadata_key.split_once(':') else { return Vec::new() };
        let key = format!("{runner}_{app_name}");
        let g = lib.get(&key).or_else(|| (runner == "sideload").then(|| lib.get(&format!("zoom_{app_name}"))).flatten());
        let Some(g) = g else { return Vec::new() };
        to_chain(&heronite_data::art::card_cover(&self.ctx(lib), g))
    }

    pub fn game_count(&self) -> usize {
        self.lib.as_ref().map_or(0, |l| l.games.len())
    }

    pub fn stage_keys(&self) -> Vec<SharedString> {
        let Some(lib) = self.lib.as_deref() else { return Vec::new() };
        let ctx = self.ctx(lib);
        lib.games.iter().filter(|g| heronite_data::art::has_stage_art(&ctx, g)).map(|g| g.key.clone().into()).collect()
    }
}

/// Pixel bytes the ready textures may hold, besides the window-sized kinds
/// of [`KEEP_LATEST`]. Each one also has a copy in the GPU atlas, so the real
/// cost is about twice this.
const BUDGET_BYTES: usize = 48 << 20;
/// Keep dimensions, never pixels, for a few screens of evicted adaptive covers.
const MAX_ADAPTIVE_SIZES: usize = 256;
/// Missing ordinary logos are cheap to remember across source-chain evictions.
/// A long browse through unsupported games must not grow this list indefinitely.
const MAX_FAILED_LOGOS: usize = 4096;

/// Window-sized kinds (stage, glass backdrop) keep only the current texture and the previous one (shown while the next loads), whatever the budget.
const KEEP_LATEST: [(&str, usize); 2] = [("s:", 2), ("g:", 2)];

/// A texture asked for this recently is on screen: neither limit drops it (it would be asked for again at once, loaded, and drop another one that is on screen too: pictures flickering between their fallback and themselves).
const IN_USE: Duration = Duration::from_millis(1500);

fn chain_hash(chain: &[heronite_images::ImageRef]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    chain.hash(&mut h);
    h.finish()
}

/// A texture of a [`KEEP_LATEST`] kind.
fn kept_by_count(id: &str) -> bool {
    KEEP_LATEST.iter().any(|(prefix, _)| id.starts_with(prefix))
}

pub struct ImageStore {
    loader: Loader,
    physical: physical::PhysicalLogos,
    tx: UnboundedSender<Loaded>,
    ready: HashMap<SharedString, (Arc<RenderImage>, usize)>,
    order: VecDeque<SharedString>,
    bytes: usize,
    /// Loads in flight, their generation and the loader's key: a result whose
    /// generation is no longer here was [`invalidate`](Self::invalidate)d and
    /// is dropped. Physical composites use a separate worker, so they have
    /// a generation but no loader key.
    pending: HashMap<SharedString, (u64, Option<RequestKey>)>,
    next_gen: u64,
    failed: HashSet<SharedString>,
    failed_logos: VecDeque<SharedString>,
    evicted: Vec<Arc<RenderImage>>,
    // Only the two displayed Showcase pairs and their one successor.
    showcase: Vec<SharedString>,
    // A physical logo can be replaced under the same ID during revalidation.
    displayed: Vec<std::sync::Weak<RenderImage>>,
    adaptive_sizes: VecDeque<(SharedString, Size<DevicePixels>)>,
    /// When each ready texture was last asked for.
    used: HashMap<SharedString, Instant>,
    /// A hash of the chain each tracked texture was loaded from.
    sources: HashMap<SharedString, u64>,
    /// Textures whose chain is compared again at their next request (the
    /// library reloaded: a custom cover reset or a file that appeared).
    recheck: HashSet<SharedString>,
}

impl ImageStore {
    pub fn new(images_cache: std::path::PathBuf, app: &AppPaths) -> (Self, UnboundedReceiver<Loaded>) {
        let opts = Opts { video_still: Some(heronite_media::stills::video_still), ..Opts::new(images_cache, Some(app.thumbs_dir())) };
        Self::with_opts(opts)
    }

    fn with_opts(opts: Opts) -> (Self, UnboundedReceiver<Loaded>) {
        let loader = Loader::new(LoaderConfig { threads: 3, opts });
        let (tx, rx) = unbounded();
        let store = Self {
            loader,
            physical: Default::default(),
            tx,
            ready: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            pending: HashMap::new(),
            next_gen: 0,
            failed: HashSet::new(),
            failed_logos: VecDeque::new(),
            evicted: Vec::new(),
            showcase: Vec::new(),
            displayed: Vec::new(),
            adaptive_sizes: VecDeque::new(),
            used: HashMap::new(),
            sources: HashMap::new(),
            recheck: HashSet::new(),
        };
        (store, rx)
    }

    /// Returns the texture if ready (and marks it recently used), otherwise queues the load once.
    pub fn get_or_request(
        &mut self,
        id: &SharedString,
        chain: impl FnOnce() -> Vec<heronite_images::ImageRef>,
        width: u32,
        height: u32,
        variant: Variant,
        priority: i32,
    ) -> Option<Arc<RenderImage>> {
        self.request(id, chain, width, height, variant, priority, None)
    }

    /// An uncropped adaptive cover, reporting the successful source's
    /// dimensions as soon as it loads. A known measurement of that source
    /// is reused instead of reading its original bytes again.
    pub fn get_or_request_original(
        &mut self,
        id: &SharedString,
        chain: impl FnOnce() -> Vec<ImageRef>,
        width: u32,
        height: u32,
        priority: i32,
        known: Option<OriginalSize>,
    ) -> Option<Arc<RenderImage>> {
        self.request(id, chain, width, height, Variant::Fit { ink: None }, priority, Some(known))
    }

    fn ready_image(&mut self, id: &SharedString) -> Option<Arc<RenderImage>> {
        if let Some((img, _)) = self.ready.get(id) {
            self.used.insert(id.clone(), Instant::now());
            if self.order.back() != Some(id) {
                if let Some(pos) = self.order.iter().position(|k| k == id) {
                    self.order.remove(pos);
                }
                self.order.push_back(id.clone());
            }
            Some(img.clone())
        } else {
            None
        }
    }

    fn request(
        &mut self,
        id: &SharedString,
        chain: impl FnOnce() -> Vec<ImageRef>,
        width: u32,
        height: u32,
        variant: Variant,
        priority: i32,
        original: Option<Option<OriginalSize>>,
    ) -> Option<Arc<RenderImage>> {
        // Both ordinary and adaptive requests go through here. A composite
        // instead watches its foreground and physical media on its worker.
        let mut chain = Some(chain);
        let mut fresh = None;
        if self.recheck.remove(id) {
            let next = (chain.take().expect("not taken yet"))();
            if self.sources.get(id) != Some(&chain_hash(&next)) {
                self.invalidate_matching(|k| k == id);
            }
            fresh = Some(next);
        }
        if let Some(img) = self.ready_image(id) {
            return Some(img);
        }
        if self.pending.contains_key(id) || self.failed.contains(id) {
            return None;
        }
        let chain = match fresh {
            Some(chain) => chain,
            None => (chain.take().expect("not taken yet"))(),
        };
        self.sources.insert(id.clone(), chain_hash(&chain));
        if chain.is_empty() {
            self.remember_failure(id.clone());
            return None;
        }
        self.next_gen += 1;
        let generation = self.next_gen;
        log::debug!("image request {id}");
        let tx = self.tx.clone();
        let key = id.clone();
        let request = Request { chain, width, height, variant, priority };
        let req_key = if let Some(known) = original {
            let cache = self.loader.opts().images_cache_dir.clone();
            self.loader.submit_with_source(request, move |res| {
                let mut size = None;
                let res = res.map(|(decoded, source)| {
                    let dimensions = known
                        .filter(|(previous, _)| previous == &source)
                        .map(|(_, size)| size)
                        .or_else(|| original_path(&source, &cache).and_then(|p| original_size(&p)))
                        // A whole-cover thumb still has its proportions when
                        // the original bytes have been purged or are a video.
                        .unwrap_or((decoded.width, decoded.height));
                    size = Some((source, dimensions));
                    decoded
                });
                let _ = tx.unbounded_send(Loaded::Texture((key, generation, res, size)));
            })
        } else {
            self.loader.submit(request, move |res| {
                let _ = tx.unbounded_send(Loaded::Texture((key, generation, res, None)));
            })
        };
        self.pending.insert(id.clone(), (generation, Some(req_key)));
        None
    }

    /// The texture if it is loaded (and marks it recently used); asks for nothing.
    pub fn loaded(&mut self, id: &SharedString) -> Option<Arc<RenderImage>> {
        let (img, _) = self.ready.get(id)?;
        self.used.insert(id.clone(), Instant::now());
        Some(img.clone())
    }

    /// Frees a texture made outside the store with the next evicted ones.
    pub fn retire(&mut self, img: Arc<RenderImage>) {
        self.evicted.push(img);
    }

    pub fn on_loaded(&mut self, item: Loaded) {
        let _ = self.on_loaded_with_original(item);
    }

    /// Returns the adaptive measurement only for a current, successful
    /// request. Invalidated in-flight art cannot restore stale dimensions.
    pub fn on_loaded_with_original(&mut self, loaded: Loaded) -> Option<(SharedString, OriginalSize)> {
        let (id, generation, res, original) = match loaded {
            Loaded::Texture(texture) => texture,
            Loaded::PhysicalSourcesChanged { id, generation, foreground } => {
                self.physical_sources_changed(&id, generation, foreground);
                return None;
            }
        };
        log::debug!("image loaded {id}: {}", if res.is_ok() { "ok" } else { "err" });
        if self.pending.get(&id).map(|(g, _)| *g) != Some(generation) {
            return None;
        }
        self.pending.remove(&id);
        match res {
            Ok(decoded) => {
                let decoded = Decoded::from_shared(decoded);
                let size = decoded.byte_len();
                let frame = image::Frame::new(decoded.into_image_buffer());
                let img = Arc::new(RenderImage::new(smallvec::smallvec![frame]));
                if let Some((old, old_size)) = self.ready.insert(id.clone(), (img, size)) {
                    self.bytes -= old_size;
                    self.evicted.push(old);
                    self.order.retain(|k| k != &id);
                }
                self.bytes += size;
                self.used.insert(id.clone(), Instant::now());
                self.order.push_back(id.clone());
                if self.physical.entries_contain(&id) {
                    self.bound_physical_textures();
                }
                self.evict();
                original.map(|size| (id, size))
            }
            Err(err) => {
                log::debug!("image {id}: {err}");
                if self.physical.entries_contain(&id) {
                    self.remove(&id);
                    self.order.retain(|item| item != &id);
                }
                self.remember_failure(id);
                None
            }
        }
    }

    fn remember_failure(&mut self, id: SharedString) {
        if !self.failed.insert(id.clone()) {
            return;
        }
        // Derived logos have an independent, smaller bound.
        if id.starts_with("l:") && !self.physical.entries_contain(&id) {
            self.failed_logos.push_back(id);
            if self.failed_logos.len() > MAX_FAILED_LOGOS {
                let oldest = self.failed_logos.pop_front().expect("over capacity");
                self.failed.remove(&oldest);
                self.sources.remove(&oldest);
                self.recheck.remove(&oldest);
            }
        }
    }

    fn remove(&mut self, id: &SharedString) {
        self.used.remove(id);
        if !self.pending.contains_key(id) && !self.failed.contains(id) {
            self.sources.remove(id);
            self.recheck.remove(id);
        }
        if let Some((img, size)) = self.ready.remove(id) {
            self.bytes -= size;
            self.evicted.push(img);
        }
    }

    /// Showcase owns these request IDs. Discard just the IDs leaving the three
    /// slots, never a regular texture or another consumer of a shared loader job.
    pub(crate) fn pin_showcase<'a>(
        &mut self,
        ids: impl IntoIterator<Item = &'a SharedString>,
        displayed: impl IntoIterator<Item = &'a Arc<RenderImage>>,
    ) {
        self.displayed.clear();
        self.displayed.extend(displayed.into_iter().map(Arc::downgrade));
        let ids = ids.into_iter();
        let mut next = smallvec::SmallVec::<[SharedString; 6]>::new();
        next.extend(ids.cloned());
        if self.showcase == next.as_slice() {
            return;
        }
        let mut old = std::mem::take(&mut self.showcase);
        old.retain(|id| !next.contains(id));
        if !old.is_empty() {
            self.invalidate_matching(|id| old.contains(id));
        }
        old.clear();
        old.extend(next);
        self.showcase = old;
    }

    fn displayed(&self, image: &Arc<RenderImage>) -> bool {
        self.displayed.iter().any(|held| held.as_ptr() == Arc::as_ptr(image))
    }

    fn in_use(&self, id: &SharedString, now: Instant) -> bool {
        self.showcase.contains(id)
            || self.used.get(id).is_some_and(|t| now.duration_since(*t) < IN_USE)
            || self.ready.get(id).is_some_and(|(image, _)| self.displayed(image))
    }

    /// Drops the oldest textures over [`KEEP_LATEST`], then the oldest of the others over [`BUDGET_BYTES`]; never one still on screen ([`IN_USE`]), and the newest one always stays.
    fn evict(&mut self) {
        let now = Instant::now();
        for (prefix, keep) in KEEP_LATEST {
            let of_kind: Vec<SharedString> = self.order.iter().filter(|k| k.starts_with(prefix)).cloned().collect();
            for id in of_kind.iter().take(of_kind.len().saturating_sub(keep)) {
                if self.in_use(id, now) {
                    continue;
                }
                self.remove(id);
                self.order.retain(|k| k != id);
            }
        }
        let size = |s: &Self, id: &SharedString| s.ready.get(id).map_or(0, |(_, n)| *n);
        let mut budgeted: usize = self.order.iter().filter(|k| !kept_by_count(k)).map(|k| size(self, k)).sum();
        while budgeted > BUDGET_BYTES {
            let others = self.order.iter().filter(|k| !kept_by_count(k)).count();
            let Some(at) = self.order.iter().position(|k| !kept_by_count(k) && !self.in_use(k, now)).filter(|_| others > 1) else { break };
            if let Some(old) = self.order.remove(at) {
                budgeted -= size(self, &old);
                if let Some((image, _)) = self.ready.get(&old).filter(|_| old.starts_with("ac:")) {
                    if self.adaptive_sizes.len() == MAX_ADAPTIVE_SIZES {
                        self.adaptive_sizes.pop_front();
                    }
                    self.adaptive_sizes.push_back((old.clone(), image.size(0)));
                }
                self.remove(&old);
            }
        }
        log::debug!("image store: {} textures, {:.1} MB", self.order.len(), self.bytes as f64 / 1048576.);
    }

    /// The exact same request (including raster size) is loading again.
    /// Source or preference changes invalidate its id along with the texture.
    pub fn evicted_adaptive_size(&self, id: &SharedString) -> Option<Size<DevicePixels>> {
        self.adaptive_sizes.iter().rev().find(|(key, _)| key == id).map(|(_, size)| *size)
    }

    /// Frees GPU atlas space of evicted textures (needs the window).
    pub fn drop_evicted(&mut self, window: &mut Window) {
        // A refreshed composite may still be the outgoing caption for one fade.
        self.evicted.retain(|img| {
            if self.displayed.iter().any(|held| held.as_ptr() == Arc::as_ptr(img)) {
                return true;
            }
            let _ = window.drop_image(img.clone());
            false
        });
    }

    /// Takes every texture out of the store, ready and evicted, for the caller to free from the GPU atlas (when the store's owner goes away).
    pub fn drain_all(&mut self) -> Vec<Arc<RenderImage>> {
        self.order.clear();
        self.showcase.clear();
        self.displayed.clear();
        self.used.clear();
        self.sources.clear();
        self.recheck.clear();
        self.bytes = 0;
        let mut out: Vec<Arc<RenderImage>> = self.ready.drain().map(|(_, (img, _))| img).collect();
        out.append(&mut self.evicted);
        out
    }

    /// Drops the ready textures whose id starts with `prefix` (they are freed by the next [`drop_evicted`](Self::drop_evicted)): used when a whole kind of texture is switched off (stage art, glass backdrop).
    pub fn forget_prefix(&mut self, prefix: &str) {
        self.forget_matching(|id| id.starts_with(prefix));
    }

    /// [`forget_prefix`](Self::forget_prefix) for the ids `hit` says yes to.
    pub fn forget_matching(&mut self, hit: impl Fn(&str) -> bool) {
        let ids: Vec<SharedString> = self.ready.keys().filter(|k| hit(k) && !self.showcase.contains(k)).cloned().collect();
        for id in ids {
            self.remove(&id);
            self.order.retain(|k| k != &id);
        }
    }

    /// Forgets every texture whose id starts with one of `prefixes`: ready, failed and in flight (its result is dropped, and a load not started yet is cancelled so it does not hold up the next ones), so the next request loads the image again.
    pub fn invalidate(&mut self, prefixes: &[String]) {
        // A library reload creates a new Showcase generation. Keep the old
        // slide intact until it leaves the screen, including a fade in progress.
        let pinned = self.showcase.clone();
        self.invalidate_matching(|k| !pinned.contains(k) && prefixes.iter().any(|p| k.starts_with(p.as_str())));
    }

    /// Drop a rejected pair even if it failed synchronously before being pinned.
    pub(crate) fn reject_showcase(&mut self, ids: &[SharedString; 2]) {
        for id in ids {
            self.cancel_pending(id);
        }
        if ids.iter().any(|id| self.ready.contains_key(id) || self.failed.contains(id)) {
            self.invalidate_matching(|k| ids.contains(k));
        }
    }

    /// Stop only an outstanding request. Keep a result that already entered the cache.
    pub(crate) fn cancel_pending(&mut self, id: &SharedString) {
        if self.pending.contains_key(id) {
            self.invalidate_matching(|k| k == id);
        }
    }

    fn invalidate_matching(&mut self, hit: impl Fn(&SharedString) -> bool) {
        self.adaptive_sizes.retain(|(id, _)| !hit(id));
        let ids: Vec<SharedString> = self.ready.keys().filter(|k| hit(k)).cloned().collect();
        for id in &ids {
            self.remove(id);
        }
        self.used.retain(|k, _| !hit(k));
        self.order.retain(|k| !hit(k));
        self.failed.retain(|k| !hit(k));
        self.sources.retain(|k, _| !hit(k));
        self.recheck.retain(|k| !hit(k));
        self.failed_logos.retain(|k| !hit(k));
        let stale: Vec<RequestKey> = self.pending.iter().filter(|(k, _)| hit(k)).filter_map(|(_, (_, key))| *key).collect();
        self.pending.retain(|k, _| !hit(k));
        self.physical.forget(hit);
        for key in stale {
            // The same load another id still waits for goes on.
            if !self.pending.values().any(|(_, k)| *k == Some(key)) {
                self.loader.cancel(key);
            }
        }
    }

    /// The library reloaded: every texture compares the chain it is asked
    /// with next against the one it was loaded from, and loads again when
    /// they differ. Textures are keyed by game, not by image, so a reset
    /// custom cover keeps its id while its picture changes.
    pub fn recheck_sources(&mut self) {
        self.recheck = self.sources.keys().filter(|k| !self.showcase.contains(k)).cloned().collect();
    }

    /// The hash of the chain the texture `id` was loaded from: the same for the
    /// same pictures, another one once they change.
    pub fn source(&self, id: &SharedString) -> Option<u64> {
        self.sources.get(id).copied()
    }

    /// Whether a picture is ready or has a source left to try. A layout may
    /// consult this without displaying the picture, so never queue a load.
    pub fn has_source(&self, id: &SharedString, chain: impl FnOnce() -> Vec<heronite_images::ImageRef>) -> bool {
        if self.sources.contains_key(id) && !self.recheck.contains(id) {
            return !self.is_failed(id);
        }
        // As in get_or_request, a changed chain gets a fresh try on reload.
        let next = chain();
        !next.is_empty() && (!self.is_failed(id) || self.source(id) != Some(chain_hash(&next)))
    }

    /// Every source of `id` failed: there is no image to wait for.
    pub fn is_failed(&self, id: &SharedString) -> bool {
        self.failed.contains(id)
    }

    /// Forgets the failed loads so they are tried again (e.g. after the library changed on disk).
    pub fn clear_failed(&mut self) {
        // Composites have their own retry interval and source watcher.
        self.failed.retain(|id| {
            if self.physical.entries_contain(id) {
                return true;
            }
            if !self.ready.contains_key(id) && !self.pending.contains_key(id) {
                self.sources.remove(id);
                self.recheck.remove(id);
            }
            false
        });
        self.failed_logos.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use heronite_data::DataPaths;

    fn store(dir: &std::path::Path) -> (ImageStore, UnboundedReceiver<Loaded>) {
        ImageStore::new(dir.join("images-cache"), &AppPaths::for_data(&DataPaths::at(dir)))
    }

    fn request(s: &mut ImageStore, dir: &std::path::Path, id: &str) {
        let chain = vec![heronite_images::ImageRef::File(dir.join("missing.png"))];
        assert!(s.get_or_request(&id.into(), || chain, 10, 10, Variant::Cover, 1).is_none());
    }

    fn ready(s: &mut ImageStore, id: &str, bytes: usize) {
        let side = ((bytes / 4) as f64).sqrt() as u32;
        let decoded = Decoded { width: side, height: side, bgra: vec![0; (side * side * 4) as usize] };
        s.next_gen += 1;
        let generation = s.next_gen;
        s.pending.insert(id.into(), (generation, None));
        s.on_loaded(Loaded::Texture((id.into(), generation, Ok(Arc::new(decoded)), None)));
        // Not on screen (unless a test says so).
        s.used.insert(id.into(), Instant::now() - IN_USE * 2);
    }

    #[test]
    fn idle_eligibility_and_stage_chains_follow_the_reloaded_library() {
        use heronite_data::{json_store, Library};
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let games = json!({"games":[
            {"runner":"sideload","app_name":"rom","title":"ROM","install":{}},
            {"runner":"sideload","app_name":"bare","title":"Bare","install":{}}
        ]});
        json_store::write(&paths.sideload_library(), &games).unwrap();
        let key = "sideload_rom";
        let url = "https://example.invalid/custom.jpg";
        json_store::write(&paths.art(), &json!({"games":{"sideload:rom":{"heroUrl":url}}})).unwrap();
        let load = || ArtChains::new(Arc::new(Library::load(&paths).unwrap()));
        let art = load();
        assert_eq!(art.stage_keys(), vec![SharedString::from(key)]);
        assert!(art.has_stage(key));
        assert_eq!(art.stage(key), vec![ImageRef::Url(url.into())]);
        assert!(!art.has_stage("sideload_bare") && art.stage("sideload_bare").is_empty());

        json_store::write(&paths.art(), &json!({"games":{}})).unwrap();
        let reset = load();
        assert!(reset.stage_keys().is_empty());
        assert!(!reset.has_stage(key) && reset.stage(key).is_empty());
    }

    #[test]
    fn adaptive_result_reports_the_actual_fallback_source_and_its_original_size() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, mut rx) = store(dir.path());
        let missing = ImageRef::File(dir.path().join("missing.png"));
        let path = dir.path().join("original.png");
        image::RgbImage::new(701, 503).save(&path).unwrap();
        let original = ImageRef::File(path);
        let id = "ac:sideload_test:23x34".into();
        store.get_or_request_original(&id, || vec![missing, original.clone()], 23, 34, 1, None);
        let item = futures::executor::block_on(rx.next()).unwrap();
        assert!(matches!(&item, Loaded::Texture((_, _, _, Some((source, (701, 503))))) if source == &original));
        assert_eq!(store.on_loaded_with_original(item), Some((id.clone(), (original.clone(), (701, 503)))));

        let id = "ac:sideload_test:42x42".into();
        store.get_or_request_original(&id, || vec![original.clone()], 42, 42, 1, None);
        let item = futures::executor::block_on(rx.next()).unwrap();
        store.invalidate(&["ac:sideload_test:".into()]);
        assert!(store.on_loaded_with_original(item).is_none(), "stale adaptive dimensions cannot restore an old layout");
    }

    #[test]
    fn evicted_adaptive_sizes_are_bounded_and_follow_texture_invalidation() {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, _rx) = store(dir.path());
        // Charge one on-screen image the entire budget without allocating it.
        ready(&mut s, "c:visible", 4);
        s.ready.get_mut("c:visible").unwrap().1 = BUDGET_BYTES;
        s.bytes = BUDGET_BYTES;
        for i in 0..=MAX_ADAPTIVE_SIZES {
            s.used.insert("c:visible".into(), Instant::now());
            ready(&mut s, &format!("ac:{i}:10x15"), 400);
        }
        ready(&mut s, "c:fixed", 400);
        s.evict();
        assert_eq!(s.adaptive_sizes.len(), MAX_ADAPTIVE_SIZES);
        assert_eq!(s.evicted_adaptive_size(&"ac:0:10x15".into()), None);
        assert_eq!(s.evicted_adaptive_size(&"c:fixed".into()), None);
        let id = "ac:1:10x15".into();
        assert!(!s.ready.contains_key(&id));
        assert_eq!(s.evicted_adaptive_size(&id), Some(gpui_kit::size(DevicePixels(10), DevicePixels(10))));
        assert_eq!(s.evicted_adaptive_size(&"ac:1:20x30".into()), None);
        s.invalidate(&["ac:1:".into()]);
        assert_eq!(s.evicted_adaptive_size(&id), None);
        assert!(s.evicted_adaptive_size(&"ac:2:10x15".into()).is_some());
    }

    #[test]
    fn three_showcase_pairs_survive_count_and_byte_pressure_until_released() {
        let dir = tempfile::tempdir().unwrap();
        let (mut images, _rx) = store(dir.path());
        let ids: Vec<SharedString> =
            ["s:old:showcase", "l:old:showcase", "s:now:showcase", "l:now:showcase", "s:next:showcase", "l:next:showcase"]
                .into_iter()
                .map(Into::into)
                .collect();
        images.pin_showcase(&ids, []);
        for id in &ids {
            ready(&mut images, id, 4096);
        }
        for i in 0..12 {
            ready(&mut images, &format!("s:other:{i}"), 4096);
            ready(&mut images, &format!("ac:other:{i}"), 1 << 20);
            // Simulate a full Grid without allocating its pixel buffers.
            let entry = images.ready.get_mut(format!("ac:other:{i}").as_str()).unwrap();
            images.bytes += (8 << 20) - entry.1;
            entry.1 = 8 << 20;
            images.evict();
            images.evicted.clear();
            assert!(ids.iter().all(|id| images.ready.contains_key(id)));
        }
        images.pin_showcase(&ids[2..], []);
        assert!(ids[..2].iter().all(|id| !images.ready.contains_key(id)));
        assert!(ids[2..].iter().all(|id| images.ready.contains_key(id)));
        images.pin_showcase([], []);
        assert!(ids.iter().all(|id| !images.ready.contains_key(id)));
        assert!(images.ready.contains_key("s:other:11"));
        assert!(images.bytes <= BUDGET_BYTES + 2 * 4096);
    }

    #[test]
    fn rotating_showcase_generations_hold_only_three_pairs_across_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let (mut images, _rx) = store(dir.path());
        for i in 0..128 {
            let ids: Vec<SharedString> = (i..i + 3)
                .flat_map(|n| [format!("s:g:showcase-{n}:3840x2160"), format!("l:g:showcase:{n}:720x480")])
                .map(Into::into)
                .collect();
            images.pin_showcase(&ids, []);
            for id in &ids {
                if !images.ready.contains_key(id) {
                    ready(&mut images, id, 256);
                    images.sources.insert(id.clone(), 1);
                }
            }
            ready(&mut images, "s:g:normal", 256);
            images.recheck_sources();
            images.invalidate(&["s:g:".into(), "l:g:".into()]);
            assert!(images.recheck.is_empty());
            assert_eq!(images.ready.len(), 6);
            assert_eq!(images.sources.len(), 6);
            assert_eq!(images.bytes, 6 * 256);
            assert!(ids.iter().all(|k| images.ready.contains_key(k)));
            assert_eq!(images.evicted.len(), if i == 0 { 1 } else { 3 });
            images.evicted.clear();
        }
        images.pin_showcase([], []);
        assert_eq!(images.evicted.len(), 6);
        assert_eq!(images.bytes, 0);
        assert!(images.sources.is_empty());
    }

    #[test]
    fn timeout_and_wake_discard_only_their_exact_pair_including_late_results() {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, mut rx) = store(dir.path());
        let current: [SharedString; 2] = ["s:visible".into(), "l:visible".into()];
        let next: [SharedString; 2] = ["s:next:1920x1080".into(), "l:next:600x180".into()];
        s.pin_showcase(current.iter().chain(&next), []);
        for id in &current {
            ready(&mut s, id, 400);
        }
        ready(&mut s, &next[1], 400);
        request(&mut s, dir.path(), &next[0]);
        let late = futures::executor::block_on(rx.next()).unwrap();
        s.reject_showcase(&next);
        s.pin_showcase(&current, []);
        s.on_loaded(late);
        assert!(next.iter().all(|id| !s.pending.contains_key(id) && !s.is_failed(id) && !s.ready.contains_key(id)));
        assert!(current.iter().all(|id| s.ready.contains_key(id)));
        s.pin_showcase([], []);
        assert!(s.ready.is_empty());
    }

    #[test]
    fn what_is_on_screen_is_never_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, _rx) = store(dir.path());
        for id in ["s:a:art", "s:b:card", "s:c:cover"] {
            ready(&mut s, id, 1 << 20);
            s.used.insert(id.into(), Instant::now());
        }
        ready(&mut s, "s:d:art", 1 << 20);
        assert!(["s:a:art", "s:b:card", "s:c:cover"].iter().all(|id| s.ready.contains_key(*id)));
        for id in ["s:a:art", "s:b:card", "s:c:cover"] {
            s.used.insert(id.into(), Instant::now() - IN_USE * 2);
        }
        ready(&mut s, "s:e:art", 1 << 20);
        assert!(!s.ready.contains_key("s:a:art") && s.ready.contains_key("s:e:art"));
    }

    /// Holds the loader's workers until opened: a video whose frame takes as
    /// long as the test needs.
    static GATE: (std::sync::Mutex<bool>, std::sync::Condvar) = (std::sync::Mutex::new(false), std::sync::Condvar::new());

    /// How many workers have reached [`held_frame`], i.e. are running a load.
    static STARTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn held_frame(_: &std::path::Path) -> Option<Vec<u8>> {
        STARTED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (open, cv) = &GATE;
        let mut open = open.lock().unwrap_or_else(|e| e.into_inner());
        while !*open {
            open = cv.wait(open).unwrap_or_else(|e| e.into_inner());
        }
        None
    }

    /// Opens [`GATE`] when dropped, even when an assertion fails, so the held
    /// workers end.
    struct OpenGate;

    impl Drop for OpenGate {
        fn drop(&mut self) {
            *GATE.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
            GATE.1.notify_all();
        }
    }

    #[test]
    fn cancelled_showcase_load_cannot_replace_a_new_session_or_drop_cached_art() {
        let dir = tempfile::tempdir().unwrap();
        let (mut images, mut rx) = store(dir.path());
        let id: SharedString = "s:a:showcase:10x10:0:console".into();
        request(&mut images, dir.path(), &id);
        let late = futures::executor::block_on(rx.next()).unwrap();
        images.cancel_pending(&id);
        assert!(!images.pending.contains_key(&id));
        ready(&mut images, &id, 400);
        let current = images.loaded(&id).unwrap();
        images.on_loaded(late);
        images.cancel_pending(&id);
        assert!(!images.is_failed(&id));
        assert!(Arc::ptr_eq(&current, &images.loaded(&id).unwrap()));
    }

    #[test]
    fn invalidating_cancels_loads_not_started() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("clip.webm");
        // EBML header: a video, whose frame `held_frame` holds back.
        std::fs::write(&clip, [0x1a, 0x45, 0xdf, 0xa3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        let opts = Opts { video_still: Some(held_frame), ..Opts::new(dir.path().join("images-cache"), None) };
        STARTED.store(0, std::sync::atomic::Ordering::SeqCst);
        let (mut s, _rx) = ImageStore::with_opts(opts);
        let _open = OpenGate;
        // The three workers busy, each with a video.
        for i in 1..=3 {
            let chain = vec![heronite_images::ImageRef::File(clip.clone())];
            assert!(s.get_or_request(&format!("s:{i}").into(), || chain, i, i, Variant::Cover, 100).is_none());
        }
        request(&mut s, dir.path(), "c:a:10x10");
        assert_eq!(s.loader.pending(), 4);
        // Every worker running its video, so the last load is surely queued.
        let deadline = Instant::now() + Duration::from_secs(5);
        while STARTED.load(std::sync::atomic::Ordering::SeqCst) < 3 {
            assert!(Instant::now() < deadline, "the workers never started their loads");
            std::thread::sleep(Duration::from_millis(5));
        }

        // The art changed before its load started: the load goes, and does not
        // hold up the next ones.
        s.invalidate(&["c:a:".to_string()]);
        assert_eq!(s.loader.pending(), 3);
        assert!(!s.pending.contains_key("c:a:10x10"));
        // An adaptive cover and a regular texture can share a queued decode.
        // Invalidating either one must preserve the other until both are gone.
        let chain = || vec![ImageRef::File(dir.path().join("shared.png"))];
        assert!(s.get_or_request_original(&"ac:a:10x10".into(), chain, 10, 10, 1, None).is_none());
        assert!(s.get_or_request(&"l:a:10x10".into(), chain, 10, 10, Variant::Fit { ink: None }, 1).is_none());
        assert_eq!(s.loader.pending(), 4);
        s.invalidate(&["l:a:".to_string()]);
        assert_eq!(s.loader.pending(), 4);
        assert!(s.pending.contains_key("ac:a:10x10"));
        s.invalidate(&["ac:a:".to_string()]);
        assert_eq!(s.loader.pending(), 3);
        // A load already running is left to finish.
        s.invalidate(&["s:1".to_string()]);
        assert_eq!(s.loader.pending(), 3);
    }

    #[test]
    fn missing_ordinary_logos_outlive_the_chain_cache_and_remain_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, _rx) = store(dir.path());
        let variant = Variant::Fit { ink: None };
        let first = SharedString::from("l:0:1:8x8");
        for n in 0..MAX_FAILED_LOGOS {
            let id = format!("l:{n}:1:8x8").into();
            s.get_or_request(&id, Vec::new, 8, 8, variant, 1);
        }
        assert!(s.is_failed(&first));
        assert!(s.get_or_request(&first, || panic!("retried a known miss"), 8, 8, variant, 1).is_none());
        s.get_or_request(&"l:another:1:8x8".into(), Vec::new, 8, 8, variant, 1);
        assert_eq!(s.failed.len(), MAX_FAILED_LOGOS);
        assert_eq!(s.failed_logos.len(), MAX_FAILED_LOGOS);
        assert_eq!(s.sources.len(), MAX_FAILED_LOGOS);
        assert!(!s.is_failed(&first));
        s.recheck_sources();
        s.clear_failed();
        assert!(s.sources.is_empty() && s.recheck.is_empty());
    }

    #[test]
    fn checking_a_cover_queues_nothing_and_tracks_failures_and_replacements() {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, mut rx) = store(dir.path());
        let id: SharedString = "c:a:10x10".into();
        let missing = || vec![heronite_images::ImageRef::File(dir.path().join("missing.png"))];
        assert!(!s.has_source(&id, || to_chain(&[heronite_data::ImageRef::Fallback])));
        assert!(s.has_source(&id, missing));
        assert!(s.pending.is_empty() && s.sources.is_empty());

        request(&mut s, dir.path(), &id);
        assert!(s.has_source(&id, || panic!("already pending")));
        s.on_loaded(futures::executor::block_on(rx.next()).unwrap());
        assert!(!s.has_source(&id, || panic!("already failed")));
        s.recheck_sources();
        assert!(!s.has_source(&id, missing));
        let replacement = dir.path().join("replacement.png");
        image::RgbaImage::from_pixel(10, 10, image::Rgba([10, 20, 30, 255])).save(&replacement).unwrap();
        let with_fallback = || {
            let mut chain = missing();
            chain.push(heronite_images::ImageRef::File(replacement.clone()));
            chain
        };
        assert!(s.has_source(&id, with_fallback));
        assert!(s.pending.is_empty() && s.recheck.contains(&id));
        assert!(s.get_or_request(&id, with_fallback, 10, 10, Variant::Cover, 1).is_none());
        s.on_loaded(futures::executor::block_on(rx.next()).unwrap());
        assert!(s.loaded(&id).is_some());
        assert!(s.has_source(&id, || panic!("already loaded")));
        s.recheck_sources();
        assert!(!s.has_source(&id, Vec::new));
    }

    #[test]
    fn a_reload_loads_again_only_what_changed_source() {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, _rx) = store(dir.path());
        let custom = vec![heronite_images::ImageRef::File(dir.path().join("custom.png"))];
        let default = vec![heronite_images::ImageRef::Url("https://example.invalid/cover.jpg".into())];
        let id: SharedString = "c:a:10x10".into();
        ready(&mut s, &id, 1 << 10);
        s.sources.insert(id.clone(), chain_hash(&custom));

        s.recheck_sources();
        assert!(s.get_or_request(&id, || custom.clone(), 10, 10, Variant::Cover, 1).is_some());
        assert!(s.get_or_request(&id, || default.clone(), 10, 10, Variant::Cover, 1).is_some());

        s.recheck_sources();
        assert!(s.get_or_request(&id, || default.clone(), 10, 10, Variant::Cover, 1).is_none());
        assert!(!s.ready.contains_key(&id) && s.pending.contains_key(&id));
        assert_eq!(s.sources.get(&id), Some(&chain_hash(&default)));
    }

    #[test]
    fn results_of_invalidated_requests_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, mut rx) = store(dir.path());
        request(&mut s, dir.path(), "c:a:10x10");
        let first = futures::executor::block_on(rx.next()).unwrap();

        s.invalidate(&["c:a:".to_string()]);
        request(&mut s, dir.path(), "c:a:10x10");
        s.on_loaded(first);
        assert!(!s.failed.contains("c:a:10x10"));
        assert!(s.pending.contains_key("c:a:10x10"));

        let second = futures::executor::block_on(rx.next()).unwrap();
        s.on_loaded(second);
        assert!(s.failed.contains("c:a:10x10"));
        assert!(s.pending.is_empty());

        s.invalidate(&["c:a:".to_string()]);
        assert!(!s.failed.contains("c:a:10x10"));
        request(&mut s, dir.path(), "c:a:10x10");
        assert!(s.pending.contains_key("c:a:10x10"));
        request(&mut s, dir.path(), "c:ab:10x10");
        s.invalidate(&["c:a:".to_string()]);
        assert!(s.pending.contains_key("c:ab:10x10"));
    }
}
