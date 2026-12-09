//! The worker accepts only prominent logos already visible in a console
//! view. A fast scroll cannot enqueue work for the entire library.

use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};

const MAX_PENDING: usize = 4;
const MAX_ENTRIES: usize = 24;
const MAX_BYTES: usize = 24 << 20;
// A previously missing download or an externally edited original is retried
// while visible. Library reloads and changes of source invalidate immediately.
const RECHECK: Duration = Duration::from_secs(120);

struct Entry {
    id: SharedString,
    game: SharedString,
    checked: Instant,
    generation: u64,
    active: Arc<AtomicBool>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct PhysicalLogos {
    worker: Option<SyncSender<Job>>,
    entries: VecDeque<Entry>,
}

struct Job {
    id: SharedString,
    generation: u64,
    active: Arc<AtomicBool>,
    sources: Vec<ImageRef>,
    variant: Variant,
    source_size: (u32, u32),
    logo: Arc<RenderImage>,
    media: Vec<ImageRef>,
    size: (u32, u32),
    allow_downloads: bool,
}

// Only identities are retained between checks, never pixels. Watching misses
// too allows a new local manual logo to supersede a previously chosen fallback.
struct Watch {
    id: SharedString,
    generation: u64,
    active: Arc<AtomicBool>,
    sources: Vec<(ImageRef, Option<String>)>,
    logo_count: usize,
    size: (u32, u32),
    variant: Variant,
}

fn stamp(source: &ImageRef, opts: &Opts) -> Option<String> {
    let path = original_path(source, &opts.images_cache_dir)?;
    heronite_images::thumbs::source_identity(&ImageRef::File(path))
}

impl Watch {
    fn changed(&self, opts: &Opts) -> bool {
        let mut changed = false;
        for (i, (source, old)) in self.sources.iter().enumerate() {
            if stamp(source, opts) != *old {
                changed = true;
                if i < self.logo_count {
                    discard_url_thumb(source, self.variant, self.size, opts);
                }
            }
        }
        changed
    }
}

// Single-image URL thumbs use the URL alone as identity. Discard this
// size's thumb when the original behind a previously resolved URL changes.
fn discard_url_thumb(source: &ImageRef, variant: Variant, size: (u32, u32), opts: &Opts) {
    if let (ImageRef::Url(url), Some(dir)) = (source, &opts.thumbs_dir) {
        let key = heronite_images::thumbs::thumb_key(&format!("url:{url}"), variant, size.0, size.1, opts);
        heronite_images::thumbs::discard(dir, &key);
    }
}

/// The ordinary texture can already be hot when the user enables this
/// feature. Check the current originals (including a newly appearing manual
/// override) without making another logo download.
fn foreground_changed(job: &Job, opts: &Opts) -> bool {
    let mut offline = opts.clone();
    offline.allow_network = false;
    let chain: Vec<_> = job
        .sources
        .iter()
        .map(|source| {
            if let ImageRef::Url(url) = source {
                let path = heronite_images::cache_path(&opts.images_cache_dir, url);
                if path.is_file() {
                    return ImageRef::File(path);
                }
            }
            source.clone()
        })
        .collect();
    let Ok(fresh) = heronite_images::load(&chain, job.source_size.0, job.source_size.1, job.variant, &offline) else { return false };
    let size = job.logo.size(0);
    let changed =
        fresh.width != size.width.0 as u32 || fresh.height != size.height.0 as u32 || Some(&fresh.bgra[..]) != job.logo.as_bytes(0);
    if changed {
        for source in &job.sources {
            discard_url_thumb(source, job.variant, job.source_size, opts);
        }
    }
    changed
}

fn run(rx: Receiver<Job>, mut opts: Opts, tx: UnboundedSender<Loaded>) {
    const POLL: Duration = Duration::from_secs(3);
    let network = opts.allow_network;
    let mut watches = Vec::<Watch>::new();
    let mut next = Instant::now() + POLL;
    loop {
        watches.retain(|watch| watch.active.load(Ordering::Acquire));
        if Instant::now() >= next {
            watches.retain(|watch| {
                if !watch.changed(&opts) {
                    return true;
                }
                let _ = tx.unbounded_send(Loaded::PhysicalSourcesChanged { id: watch.id.clone(), generation: watch.generation });
                false
            });
            next = Instant::now() + POLL;
        }
        let job = if watches.is_empty() {
            let Ok(job) = rx.recv() else { return };
            job
        } else {
            match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(job) => job,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        };
        let active = || job.active.load(Ordering::Acquire);
        if !active() {
            continue;
        }
        opts.allow_network = network && job.allow_downloads;
        let logo_count = job.sources.len();
        let mut sources: Vec<_> = job.sources.iter().chain(&job.media).map(|source| (source.clone(), stamp(source, &opts))).collect();
        if foreground_changed(&job, &opts) {
            let _ = tx.unbounded_send(Loaded::PhysicalSourcesChanged { id: job.id, generation: job.generation });
            continue;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let size = job.logo.size(0);
            let logo = Decoded {
                width: size.width.0 as u32,
                height: size.height.0 as u32,
                bgra: job.logo.as_bytes(0).ok_or(ImageError::NoCandidates)?.to_vec(),
            };
            heronite_images::compose_physical_logo_while(&logo, &job.media, job.size.0, job.size.1, &opts, &active)
        }))
        .unwrap_or_else(|_| Err(ImageError::Panic("physical logo decode".into())));
        if !active() {
            continue;
        }
        let result = result.map(|art| {
            if let Some((_, stamp)) = sources[logo_count..].iter_mut().find(|(source, _)| source == &art.media) {
                *stamp = Some(art.identity);
            }
            Arc::new(art.pixels)
        });
        watches.push(Watch {
            id: job.id.clone(),
            generation: job.generation,
            active: job.active,
            sources,
            logo_count,
            size: job.source_size,
            variant: job.variant,
        });
        let _ = tx.unbounded_send(Loaded::Texture((job.id, job.generation, result, None)));
    }
}

impl PhysicalLogos {
    fn worker(&mut self, opts: &Opts, tx: &UnboundedSender<Loaded>) -> &SyncSender<Job> {
        self.worker.get_or_insert_with(|| {
            let (jobs, rx) = sync_channel::<Job>(MAX_PENDING);
            let (opts, tx) = (opts.clone(), tx.clone());
            std::thread::Builder::new()
                .name("heronite-physical-logo".into())
                .spawn(move || run(rx, opts, tx))
                .expect("spawn physical logo worker");
            jobs
        })
    }

    pub(super) fn entries_contain(&self, id: &SharedString) -> bool {
        self.entries.iter().any(|entry| entry.id == *id)
    }

    pub(super) fn forget(&mut self, hit: impl Fn(&SharedString) -> bool) {
        self.entries.retain(|entry| !hit(&entry.id));
    }
}

impl ImageStore {
    /// The exact chosen logo (including manual overrides and light-theme
    /// treatment) is handed to the worker by Arc. No pixels are copied here.
    pub(crate) fn physical_logo(
        &mut self,
        game: &SharedString,
        logo: &Arc<RenderImage>,
        sources: &[ImageRef],
        media: &[ImageRef],
        (source_size, size): ((u32, u32), (u32, u32)),
        variant: Variant,
        allow_downloads: bool,
    ) -> Option<Arc<RenderImage>> {
        if media.is_empty() {
            return None;
        }
        let mut hash = DefaultHasher::new();
        (logo.id, sources, media, size, variant, allow_downloads).hash(&mut hash);
        let id: SharedString = format!("l:{game}:physical:{:016x}", hash.finish()).into();
        let now = Instant::now();
        let ready = self.ready_image(&id);
        if self.pending.contains_key(&id) {
            return ready;
        }
        let position = self.physical.entries.iter().position(|entry| entry.id == id);
        if let Some(position) = position {
            let entry = self.physical.entries.remove(position).unwrap();
            let current = ready.is_some() || (now.duration_since(entry.checked) < RECHECK && self.failed.contains(&id));
            self.physical.entries.push_back(entry);
            if current {
                return ready;
            }
        }
        if self.physical.entries.iter().filter(|entry| self.pending.contains_key(&entry.id)).count() >= MAX_PENDING {
            return ready;
        }
        let generation = self.next_gen + 1;
        let active = Arc::new(AtomicBool::new(true));
        let job = Job {
            id: id.clone(),
            generation,
            active: active.clone(),
            sources: sources.to_vec(),
            source_size,
            variant,
            logo: logo.clone(),
            media: media.to_vec(),
            size,
            allow_downloads,
        };
        if self.physical.worker(self.loader.opts(), &self.tx).try_send(job).is_err() {
            return ready;
        }
        if position.is_some() {
            self.physical.entries.pop_back();
        }
        if self.physical.entries.len() >= MAX_ENTRIES {
            let oldest = self.physical.entries.iter().position(|entry| !self.pending.contains_key(&entry.id)).unwrap();
            let evicted = self.physical.entries.remove(oldest).unwrap();
            self.remove_physical(&evicted.id);
        }
        self.physical.entries.push_back(Entry { id: id.clone(), game: game.clone(), checked: now, generation, active });
        self.next_gen = generation;
        self.failed.remove(&id);
        self.pending.insert(id, generation);
        ready
    }

    pub(super) fn physical_sources_changed(&mut self, id: &SharedString, generation: u64) {
        if let Some(entry) = self.physical.entries.iter().find(|entry| entry.id == *id && entry.generation == generation) {
            self.invalidate(&[format!("l:{}:", entry.game)]);
        }
    }

    fn remove_physical(&mut self, id: &SharedString) {
        self.remove(id);
        self.order.retain(|item| item != id);
        self.failed.remove(id);
        self.pending.remove(id);
    }

    pub(crate) fn clear_physical_logos(&mut self) {
        while let Some(entry) = self.physical.entries.pop_front() {
            self.remove_physical(&entry.id);
        }
    }

    /// Re-read originals for recently enhanced slots after library refresh.
    /// A manual file or cached disc can have new bytes at the same path.
    pub(super) fn refresh_physical_logos(&mut self) {
        if self.physical.entries.is_empty() {
            return;
        }
        let prefixes: Vec<_> = self.physical.entries.iter().map(|entry| format!("l:{}:", entry.game)).collect();
        self.clear_physical_logos();
        self.invalidate(&prefixes);
    }

    pub(super) fn bound_physical_textures(&mut self) {
        let mut bytes: usize = self.physical.entries.iter().filter_map(|entry| self.ready.get(&entry.id)).map(|(_, size)| size).sum();
        for entry in &self.physical.entries {
            if bytes <= MAX_BYTES {
                break;
            }
            if let Some((old, size)) = self.ready.remove(&entry.id) {
                bytes -= size;
                self.bytes -= size;
                self.used.remove(&entry.id);
                self.order.retain(|id| id != &entry.id);
                self.evicted.push(old);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use heronite_data::DataPaths;
    use image::{Frame, Rgba, RgbaImage};

    fn event(rx: &mut UnboundedReceiver<Loaded>) -> Loaded {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if let Ok(item) = rx.try_recv() {
                return item;
            }
            assert!(Instant::now() < deadline, "image worker timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn hot_composite_observes_replaced_originals_and_new_manual_logo() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let (mut store, mut rx) = ImageStore::new(downloads.clone(), &AppPaths::for_data(&DataPaths::at(dir.path())));
        let logo_url = "https://example.invalid/logo.png";
        let media_url = "https://example.invalid/physical.png";
        let logo_path = heronite_images::cache_path(&downloads, logo_url);
        let media_path = heronite_images::cache_path(&downloads, media_url);
        let manual = dir.path().join("manual.png");
        let save_logo = |path: &std::path::Path, w, rgb| {
            RgbaImage::from_pixel(w, 20, Rgba(rgb)).save_with_format(path, image::ImageFormat::Png).unwrap();
        };
        let save_disc = |w| {
            RgbaImage::from_fn(w, 48, |x, y| Rgba([4, 8, 16, if x > 0 && y > 0 { 255 } else { 0 }]))
                .save_with_format(&media_path, image::ImageFormat::Png)
                .unwrap();
        };
        save_logo(&logo_path, 84, [250, 32, 10, 255]);
        save_disc(38);
        let chain = vec![ImageRef::File(manual.clone()), ImageRef::Url(logo_url.into())];
        let media = [ImageRef::Url(media_url.into())];
        let key: SharedString = "sideload_test".into();
        let ordinary: SharedString = "l:sideload_test:180x64".into();
        let variant = Variant::Fit { ink: None };
        let mut before = Vec::new();
        for step in 0..5 {
            assert!(store.get_or_request(&ordinary, || chain.clone(), 180, 64, variant, 1).is_none());
            store.on_loaded(event(&mut rx));
            let logo = store.get_or_request(&ordinary, || panic!("already ready"), 180, 64, variant, 1).unwrap();
            assert!(store.physical_logo(&key, &logo, &chain, &media, ((180, 64), (180, 64)), variant, false).is_none());
            store.on_loaded(event(&mut rx));
            let composite = store.physical_logo(&key, &logo, &chain, &media, ((180, 64), (180, 64)), variant, false).unwrap();
            let pixels = composite.as_bytes(0).unwrap();
            assert_ne!(before, pixels);
            before = pixels.to_vec();
            match step {
                0 => save_disc(48),                                 // same URL and cached filename
                1 => save_logo(&logo_path, 80, [20, 30, 180, 255]), // warm legacy URL thumb
                2 => save_logo(&manual, 38, [180, 90, 2, 255]),     // user's first choice appears
                3 => save_logo(&manual, 55, [3, 60, 9, 255]),       // same manual path is edited
                _ => {
                    assert_eq!(&logo.as_bytes(0).unwrap()[..4], &[9, 60, 3, 255]);
                    let size = composite.size(0);
                    let at = ((size.height.0 / 2) * size.width.0 * 4) as usize;
                    assert_eq!(&pixels[at..at + 4], &[9, 60, 3, 255]);
                    break;
                }
            }
            let changed = event(&mut rx);
            assert!(matches!(changed, Loaded::PhysicalSourcesChanged { .. }));
            store.on_loaded(changed);
            assert!(store.ready.is_empty() && store.physical.entries.is_empty());
        }
    }

    #[test]
    fn enabling_rechecks_a_previously_cached_foreground_before_composing() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, mut rx) = ImageStore::new(dir.path().to_owned(), &AppPaths::for_data(&DataPaths::at(dir.path())));
        let url = "https://example.invalid/manual.png";
        let original = heronite_images::cache_path(dir.path(), url);
        let save = |rgba| RgbaImage::from_pixel(40, 20, Rgba(rgba)).save_with_format(&original, image::ImageFormat::Png).unwrap();
        save([2, 8, 200, 255]);
        let ordinary: SharedString = "l:sideload_test:180x64".into();
        let chain = vec![ImageRef::Url(url.into())];
        let variant = Variant::Fit { ink: None };
        store.get_or_request(&ordinary, || chain.clone(), 180, 64, variant, 1);
        store.on_loaded(event(&mut rx));
        let old = store.ready_image(&ordinary).unwrap();
        // Original replaced while the switch was off. Make its mtime older
        // than the existing URL thumb, as when restoring an imported file.
        save([240, 18, 4, 255]);
        std::fs::File::open(&original).unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(10)).unwrap();
        let media_path = dir.path().join("media.png");
        RgbaImage::from_fn(30, 30, |x, y| Rgba([1, 2, 3, if x > 0 && y > 0 { 255 } else { 0 }])).save(&media_path).unwrap();
        let media = [ImageRef::File(media_path)];
        let key = "sideload_test".into();
        let sizes = ((180, 64), (120, 64));
        assert!(store.physical_logo(&key, &old, &chain, &media, sizes, variant, false).is_none());
        let changed = event(&mut rx);
        assert!(matches!(changed, Loaded::PhysicalSourcesChanged { .. }));
        store.on_loaded(changed);
        assert!(store.ready_image(&ordinary).is_none());
        store.get_or_request(&ordinary, || chain, 180, 64, variant, 1);
        store.on_loaded(event(&mut rx));
        assert_eq!(&store.ready_image(&ordinary).unwrap().as_bytes(0).unwrap()[..4], &[4, 18, 240, 255]);
    }

    #[test]
    fn large_library_physical_logo_smoke() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, mut rx) = ImageStore::new(dir.path().join("downloads"), &AppPaths::for_data(&DataPaths::at(dir.path())));
        let logo = Arc::new(RenderImage::new(smallvec::smallvec![Frame::new(RgbaImage::from_pixel(128, 48, Rgba([20, 40, 200, 255])))]));
        let file = dir.path().join("cart.png");
        RgbaImage::from_fn(64, 64, |x, y| Rgba([0, 255, 0, if x > 1 && y > 1 { 255 } else { 0 }])).save(&file).unwrap();
        let artwork = [ImageRef::File(file)];
        let missing = [ImageRef::File(dir.path().join("missing.png"))];
        assert!(store.physical.worker.is_none());
        let mut peak_pending = 0;
        let mut peak_textures = 0;
        let mut submitted = 0;
        let start = Instant::now();
        // Simulate settling on each 50th group of slots, with rapid scroll
        // between them. All 10,000 distinct keys go through the real queue.
        for i in 0..10_000 {
            let key = format!("sideload_{i}").into();
            let media = if i % 3 == 0 { &missing } else { &artwork };
            store.physical_logo(&key, &logo, &[], media, ((300, 100), (300, 100)), Variant::Fit { ink: None }, false);
            peak_pending = peak_pending.max(store.pending.len());
            if i % 50 == 49 {
                submitted += store.pending.len();
                while !store.pending.is_empty() {
                    let result = futures::executor::block_on(rx.next()).unwrap();
                    store.on_loaded(result);
                }
                peak_textures = peak_textures.max(store.ready.len());
                // The window normally frees evicted GPU images each frame.
                store.evicted.clear();
                assert!(store.physical.entries.len() <= MAX_ENTRIES && store.failed.len() <= MAX_ENTRIES);
            }
        }
        eprintln!("10,000 slots in {:?}; {submitted} jobs, peak pending {peak_pending}, peak ready {peak_textures}", start.elapsed());
        assert!(peak_pending <= MAX_PENDING && peak_textures <= MAX_ENTRIES && peak_textures > 0);
        assert!(store.bytes <= MAX_BYTES && submitted < 1000);
        store.clear_physical_logos();
        assert!(store.ready.is_empty() && store.physical.entries.is_empty() && store.failed.is_empty());
    }
}
