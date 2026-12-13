//! Covers by family (`heronite_data::cover_family`): every view asks for the
//! family it draws, and [`art::pick_family`] picks the picture: the game's
//! own art of that family, else (wide views) its background, else its tall
//! cover cropped.
//!
//! The tall cover and the background keep their chains (`cover_chains`,
//! `stage_chains`) and their texture ids, so a library with only tall
//! covers draws and caches exactly what it did: a crop of the tall cover is
//! requested as `c:` (the tall cover's id), a background as the view's own
//! prefix. Only a game's own square or wide art has ids of its own (`q:`,
//! `w:`). A whole cover ("Cover fit") adds `whole_cover::ID_SUFFIX` to any
//! of them.
//!
//! Adaptive views deliberately bypass fixed-family cropping: they keep the
//! original cover's source priority, honor matching custom family art for
//! explicit shapes, and draw contained textures. Their dimensions are measured
//! on workers, shared across reloads and cached by the local file's version.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use serde_json::{json, Map, Value};

use gpui_kit::*;
use heronite_data::adaptive_covers::AdaptiveCoverPreference;
use heronite_data::art::{self, CoverOrigin};
use heronite_data::cover_family::CoverFamily;
use heronite_data::{ArtContext, CollectionGame, Library};
use heronite_images::ImageRef;

use super::{adaptive_size, CollectionView};
use crate::images::{original_path, original_size, to_chain, OriginalSize};

/// The games' own square and wide covers, resolved at load; only games that
/// have some are listed.
#[derive(Default, Clone, PartialEq)]
pub(super) struct FamilyChains {
    pub square: HashMap<SharedString, Vec<ImageRef>>,
    pub wide: HashMap<SharedString, Vec<ImageRef>>,
    // Only needed by adaptive explicit shape choices. Provider art in a
    // family is still a fallback behind the original box front.
    custom_square: HashMap<SharedString, ImageRef>,
    custom_wide: HashMap<SharedString, ImageRef>,
    /// Source dimensions, measured only when Adaptive Covers is enabled.
    pub adaptive: AdaptiveDimensions,
}

/// An off-thread stat of a source, used to distinguish a replaced local
/// picture (including metadata-art overwritten under the same URL) from
/// the one whose dimensions and texture we already have.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SourceStamp {
    source: ImageRef,
    path: Option<PathBuf>,
    file: Option<(u64, SystemTime)>,
}

impl SourceStamp {
    fn read(source: &ImageRef, cache: &Path) -> Self {
        let path = original_path(source, cache);
        let file = path.as_ref().and_then(|p| {
            let m = std::fs::metadata(p).ok()?;
            m.is_file().then_some(())?;
            Some((m.len(), m.modified().ok()?))
        });
        Self { source: source.clone(), path, file }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AdaptiveArt {
    sources: Vec<SourceStamp>,
    original: Option<OriginalSize>,
    preference: AdaptiveCoverPreference,
    fallback: AdaptiveCoverPreference,
    /// Approximate physical box-front area, resolved once from the canonical
    /// emulated system, never from the image or emulator program.
    box_area: Option<u32>,
}

impl AdaptiveArt {
    fn read(
        chain: &[ImageRef],
        cache: &Path,
        previous: Option<&Self>,
        preference: AdaptiveCoverPreference,
        system: Option<&str>,
        headers: &mut Option<HeaderCache>,
        app_cache: &Path,
    ) -> Self {
        let sources: Vec<_> = chain.iter().map(|source| SourceStamp::read(source, cache)).collect();
        let previous = previous.filter(|p| p.sources == sources);
        // Only Original Aspect needs a measurement. Reuse an unchanged source
        // (including a failed measurement) while the mode is still Original.
        let original = if let Some(previous) = previous.filter(|p| p.original.is_some() || p.preference == preference) {
            previous.original.clone()
        } else if preference == AdaptiveCoverPreference::OriginalAspect {
            // Only measure the first preferred candidate here. If that one
            // cannot be read, the loader measures the actual winning source.
            sources.first().and_then(|first| {
                let size = headers.get_or_insert_with(|| HeaderCache::load(app_cache)).size(first)?;
                Some((first.source.clone(), size))
            })
        } else {
            None
        };
        let fallback = AdaptiveCoverPreference::recommended(system);
        let box_area = adaptive_size::nominal_box_area(system);
        Self { sources, original, preference, fallback, box_area }
    }

    fn ratio(&self) -> f32 {
        self.preference
            .aspect()
            .or_else(|| self.original.as_ref().and_then(|(_, (w, h))| ratio(*w, *h)))
            .unwrap_or_else(|| self.fallback.aspect().unwrap_or(2. / 3.))
    }
}

// Optional on-disk measurements keyed by authentic source path and stamp,
// independent of metadata or artwork overrides. Losing this disposable file
// merely causes header reads again. Keep both bytes and entry count bounded.
const HEADER_CACHE_ENTRIES: usize = 50_000;
const HEADER_CACHE_BYTES: u64 = 16 * 1024 * 1024;
struct HeaderCache {
    path: PathBuf,
    entries: Map<String, Value>,
    dirty: bool,
}

impl HeaderCache {
    fn load(app_cache: &Path) -> Self {
        let path = app_cache.join("adaptive-cover-dimensions-v1.json");
        let entries = std::fs::metadata(&path)
            .ok()
            .filter(|m| m.len() <= HEADER_CACHE_BYTES)
            .and_then(|_| heronite_data::json_store::read_value(&path).ok())
            .and_then(|v| match v {
                Value::Object(entries) if entries.len() <= HEADER_CACHE_ENTRIES => Some(entries),
                _ => None,
            })
            .unwrap_or_default();
        Self { path, entries, dirty: false }
    }

    fn size(&mut self, source: &SourceStamp) -> Option<(u32, u32)> {
        let path = source.path.as_deref()?;
        let (len, modified) = source.file?;
        let (Some(key), Ok(modified)) = (path.to_str(), modified.duration_since(SystemTime::UNIX_EPOCH)) else {
            return original_size(path);
        };
        let stamp = [len, modified.as_secs(), u64::from(modified.subsec_nanos())];
        if let Some(entry) = self.entries.get(key).and_then(Value::as_array).filter(|a| a.len() == 5) {
            if entry[..3].iter().map(Value::as_u64).eq(stamp.map(Some)) {
                if let (Some(w), Some(h)) =
                    (entry[3].as_u64().and_then(|w| u32::try_from(w).ok()), entry[4].as_u64().and_then(|h| u32::try_from(h).ok()))
                {
                    return (w > 0 && h > 0).then_some((w, h));
                }
            }
        }
        let size = original_size(path);
        if self.entries.len() < HEADER_CACHE_ENTRIES || self.entries.contains_key(key) {
            let (w, h) = size.unwrap_or_default();
            self.entries.insert(key.to_owned(), json!([stamp[0], stamp[1], stamp[2], w, h]));
            self.dirty = true;
        }
        size
    }

    fn save(self) {
        if !self.dirty {
            return;
        }
        let bytes = serde_json::to_vec(&self.entries).unwrap_or_default();
        if bytes.is_empty() || bytes.len() as u64 > HEADER_CACHE_BYTES {
            return;
        }
        let result = self
            .path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| heronite_data::temps::write_atomic(&self.path, &bytes, None));
        if let Err(err) = result {
            log::debug!("adaptive cover dimension cache: {err}");
        }
    }
}

/// Retained with the loaded library and cheaply shared with its off-thread
/// reload. Source identities, not merely game keys, guard cached dimensions.
#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct AdaptiveDimensions(Arc<HashMap<SharedString, AdaptiveArt>>, u64);

impl AdaptiveDimensions {
    fn get(&self, key: &str) -> Option<&OriginalSize> {
        self.0.get(key)?.original.as_ref()
    }

    fn learn(&mut self, key: &str, original: OriginalSize) {
        if self.get(key) != Some(&original) {
            if let Some(art) = Arc::make_mut(&mut self.0).get_mut(key) {
                let before = art.ratio();
                art.original = Some(original);
                if before != art.ratio() {
                    self.1 = self.1.wrapping_add(1);
                }
            }
        }
    }
}

impl FamilyChains {
    /// Adds `game`'s own art (off the UI thread: it checks local files).
    pub fn add(&mut self, ctx: &ArtContext<'_>, key: &SharedString, game: &CollectionGame, adaptive: bool) {
        for (family, map, custom) in
            [(CoverFamily::Square, &mut self.square, &mut self.custom_square), (CoverFamily::Wide, &mut self.wide, &mut self.custom_wide)]
        {
            let own = to_chain(&art::family_art(ctx, game, family));
            if !own.is_empty() {
                map.insert(key.clone(), own);
            }
            if adaptive {
                if let Some(picture) = art::custom_family_art(ctx, game, family).and_then(|picture| to_chain(&[picture]).pop()) {
                    custom.insert(key.clone(), picture);
                }
            }
        }
    }

    fn own(&self, family: CoverFamily, key: &str) -> &[ImageRef] {
        let map = match family {
            CoverFamily::Tall => return &[],
            CoverFamily::Square => &self.square,
            CoverFamily::Wide => &self.wide,
        };
        map.get(key).map_or(&[], Vec::as_slice)
    }

    /// Adaptive views use the existing primary chain (custom cover, original
    /// metadata box front, store covers) rather than asking a shape family
    /// to replace box fronts with their background. An explicit matching
    /// family override *set by the user* goes first. Already-kept provider
    /// square and wide pictures are fallbacks behind the primary chain.
    fn adaptive_chain(
        &self,
        key: &str,
        covers: &HashMap<SharedString, Vec<ImageRef>>,
        preference: AdaptiveCoverPreference,
    ) -> Vec<ImageRef> {
        let custom = match preference {
            AdaptiveCoverPreference::Square => self.custom_square.get(key),
            AdaptiveCoverPreference::Landscape => self.custom_wide.get(key),
            _ => None,
        };
        let extras = if preference == AdaptiveCoverPreference::Landscape {
            [CoverFamily::Wide, CoverFamily::Square]
        } else {
            [CoverFamily::Square, CoverFamily::Wide]
        };
        let mut chain = Vec::new();
        for picture in
            custom.into_iter().chain(covers.get(key).into_iter().flatten()).chain(self.own(extras[0], key)).chain(self.own(extras[1], key))
        {
            if !chain.contains(picture) {
                chain.push(picture.clone());
            }
        }
        chain
    }

    /// Run exclusively off the UI thread, once per library load. An art
    /// source with an unchanged path/version keeps its measured dimensions.
    pub fn read_adaptive(
        &mut self,
        lib: &Library,
        covers: &HashMap<SharedString, Vec<ImageRef>>,
        cache: &Path,
        app_cache: &Path,
        previous: &AdaptiveDimensions,
    ) {
        let mut headers = None;
        let dimensions = lib
            .games
            .iter()
            .map(|game| {
                let key: SharedString = game.key.clone().into();
                let system = heronite_metadata::platforms::emulated_system_id(game);
                let preference = lib.settings.adaptive_covers.preference(&key, system);
                let chain = self.adaptive_chain(&key, covers, preference);
                let art = AdaptiveArt::read(&chain, cache, previous.0.get(&key), preference, system, &mut headers, app_cache);
                (key, art)
            })
            .collect();
        self.adaptive = AdaptiveDimensions(Arc::new(dimensions), previous.1.wrapping_add(1));
        if let Some(headers) = headers {
            headers.save();
        }
    }

    /// Preserve measurements that arrived while the off-thread library
    /// load was running, but only for unchanged artwork/preference.
    pub fn keep_new_measurements(&mut self, current: &Self) {
        for (key, art) in current.adaptive.0.iter() {
            let Some(known) = &art.original else { continue };
            if self.adaptive.0.get(key).is_some_and(|next| next.sources == art.sources && next.preference == art.preference) {
                self.adaptive.learn(key, known.clone());
            }
        }
    }

    /// The id prefixes of the games whose own art changed in `next`.
    pub fn stale(&self, next: &FamilyChains) -> Vec<String> {
        let mut out = Vec::new();
        for (prefix, now, then) in [("q", &self.square, &next.square), ("w", &self.wide, &next.wide)] {
            for (key, chain) in now {
                if then.get(key) != Some(chain) {
                    out.push(format!("{prefix}:{key}:"));
                }
            }
        }
        for (key, art) in self.adaptive.0.iter() {
            if next.adaptive.0.get(key).is_none_or(|next_art| next_art.sources != art.sources || next_art.preference != art.preference) {
                out.push(format!("ac:{key}:"));
            }
        }
        out
    }
}

/// A view's picture of a family.
pub(super) struct FamilyPick {
    pub src: Option<ImageSource>,
    /// Every picture of the chain failed to load.
    pub failed: bool,
}

impl CollectionView {
    /// Opt-in only: fixed-shape layouts do not consult adaptive dimensions.
    pub(super) fn adaptive_covers_enabled(&self) -> bool {
        self.lib.as_ref().is_some_and(|l| l.settings.adaptive_covers.enabled)
    }

    /// Changes when a measurement affects layout geometry, in particular
    /// when newly downloaded original art has a different shape.
    pub(super) fn adaptive_layout_revision(&self) -> u64 {
        self.family_chains.adaptive.1
    }

    /// The cover's width / height and optional physical box-area hint.
    /// When original dimensions are unknown, use the platform-shaped
    /// placeholder until the actual source loads.
    pub(super) fn adaptive_cover_geometry(&self, key: &str) -> (f32, Option<u32>) {
        self.family_chains.adaptive.0.get(key).map_or((2. / 3., None), |art| (art.ratio(), art.box_area))
    }

    /// Whole cover, independent of the fixed-family cache ids; even an
    /// explicit portrait/square/landscape frame contains all its artwork.
    /// Return the raster size separately so a pending cover can keep its frame.
    pub(super) fn adaptive_art(
        &mut self,
        key: &SharedString,
        w: f32,
        h: f32,
        scale: f32,
        priority: i32,
    ) -> (FamilyPick, Option<Size<DevicePixels>>) {
        let (pw, ph) = (((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1));
        let id: SharedString = format!("ac:{key}:{pw}x{ph}").into();
        let families = &self.family_chains;
        let covers = &self.cover_chains;
        let preference = families.adaptive.0.get(key).map_or(AdaptiveCoverPreference::Portrait, |art| art.preference);
        let chain = || families.adaptive_chain(key, covers, preference);
        let image = if preference == AdaptiveCoverPreference::OriginalAspect {
            let known = families.adaptive.get(key).cloned();
            self.images.get_or_request_original(&id, chain, pw, ph, priority, known)
        } else {
            self.images.get_or_request(&id, chain, pw, ph, heronite_images::Variant::Fit { ink: None }, priority)
        };
        let failed = image.is_none() && self.images.is_failed(&id);
        let raster = match &image {
            Some(image) => Some(image.size(0)),
            None if failed => None,
            // Use the same rounding as the Fit worker. An explicit preset's
            // slot ratio is not a measurement of the image inside it.
            None => self.images.evicted_adaptive_size(&id).or_else(|| {
                let (_, (sw, sh)) = families.adaptive.get(key)?;
                let (w, h) = heronite_images::geometry::fit_size(*sw, *sh, pw, ph);
                Some(size(DevicePixels(w as i32), DevicePixels(h as i32)))
            }),
        };
        (FamilyPick { src: image.map(ImageSource::Render), failed }, raster)
    }

    /// When a visible cover was downloaded or a fallback was used, its
    /// exact source dimensions become available before notifying the view.
    /// The next layout pass can repack rows and navigation from them.
    pub(super) fn adaptive_art_loaded(&mut self, id: &str, original: OriginalSize) {
        let Some((key, _)) = id.strip_prefix("ac:").and_then(|s| s.rsplit_once(':')) else { return };
        self.family_chains.adaptive.learn(key, original);
    }

    /// Where the picture of `family` for `key` comes from (see [`Self::family_art`]).
    pub(super) fn family_origin(&self, key: &str, cover_key: &str, family: CoverFamily) -> CoverOrigin {
        let has_stage = family == CoverFamily::Wide && self.stage_chains.get(key).is_some_and(|c| !c.is_empty());
        art::family_origin(family, !self.family_chains.own(family, cover_key).is_empty(), has_stage)
    }

    /// The picture of `family` for the game `key` at `pw`×`ph` physical px.
    /// `cover_key`: the game whose cover a card shows (another copy's, when
    /// copies are merged); `background`: the texture id prefix the view
    /// gives its background (a wide view without a wide cover); `whole`: the
    /// whole picture in its own shape (see `whole_cover.rs`).
    pub(super) fn family_art(
        &mut self,
        key: &SharedString,
        cover_key: &SharedString,
        family: CoverFamily,
        (pw, ph): (u32, u32),
        priority: i32,
        background: &str,
        whole: bool,
    ) -> FamilyPick {
        let own = self.family_chains.own(family, cover_key);
        let stage = match family {
            CoverFamily::Wide => self.stage_chains.get(key).map_or(&[][..], Vec::as_slice),
            _ => &[],
        };
        let tall = self.cover_chains.get(cover_key).map_or(&[][..], Vec::as_slice);
        let id = match (art::family_origin(family, !own.is_empty(), !stage.is_empty()), family) {
            (CoverOrigin::Own, CoverFamily::Square) => format!("q:{cover_key}:{pw}x{ph}"),
            (CoverOrigin::Own, CoverFamily::Wide) => format!("w:{cover_key}:{pw}x{ph}"),
            (CoverOrigin::Background, _) => format!("{background}:{key}:{pw}x{ph}"),
            _ => format!("c:{cover_key}:{pw}x{ph}"),
        };
        let (variant, suffix) = super::whole_cover::variant(whole);
        let id: SharedString = format!("{id}{suffix}").into();
        let src = self
            .images
            .get_or_request(&id, || art::pick_family(family, own, stage, tall).0, pw, ph, variant, priority)
            .map(ImageSource::Render);
        let failed = src.is_none() && self.images.is_failed(&id);
        FamilyPick { src, failed }
    }
}

fn ratio(w: u32, h: u32) -> Option<f32> {
    (w > 0 && h > 0).then(|| w as f32 / h as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    // gpui_kit::* also exports its own test attribute.
    use core::prelude::v1::test;
    use AdaptiveCoverPreference::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
        b.extend(b"IHDR");
        b.extend(w.to_be_bytes());
        b.extend(h.to_be_bytes());
        b
    }

    fn read(chain: &[ImageRef], cache: &Path, previous: Option<&AdaptiveArt>, preference: AdaptiveCoverPreference) -> AdaptiveArt {
        AdaptiveArt::read(chain, cache, previous, preference, Some("nintendo_super_nes"), &mut None, cache)
    }

    #[test]
    fn persistent_dimensions_are_keyed_by_source_and_version() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("box.png");
        std::fs::write(&image, png(1234, 789)).unwrap();
        let source = ImageRef::File(image.clone());
        let stamp = SourceStamp::read(&source, dir.path());

        let mut cache = HeaderCache::load(dir.path());
        assert_eq!(cache.size(&stamp), Some((1234, 789)));
        cache.save();

        let mut cache = HeaderCache::load(dir.path());
        assert_eq!(cache.size(&stamp), Some((1234, 789)));
        assert!(!cache.dirty, "unchanged files need no new header read or write");
        // The artwork is replaced under exactly the same metadata URL.
        let mut changed = png(400, 700);
        changed.push(0);
        std::fs::write(&image, changed).unwrap();
        let new_stamp = SourceStamp::read(&source, dir.path());
        assert_ne!(stamp, new_stamp);
        assert_eq!(cache.size(&new_stamp), Some((400, 700)));
        assert!(cache.dirty);

        let path = cache.path.clone();
        std::fs::write(path, b"broken cache").unwrap();
        let mut cache = HeaderCache::load(dir.path());
        assert_eq!(cache.size(&new_stamp), Some((400, 700)));
        assert!(cache.dirty, "a corrupt cache is rebuilt");
    }

    #[test]
    fn original_box_ratio_is_not_a_family_aspect() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cover.png");
        std::fs::write(&path, png(1429, 1000)).unwrap();
        let chain = [ImageRef::File(path)];
        let fixed = read(&chain, dir.path(), None, Landscape);
        assert!(fixed.original.is_none(), "fixed preferences do not read headers");
        assert_eq!(fixed.ratio(), 7. / 5.);

        let original = read(&chain, dir.path(), Some(&fixed), OriginalAspect);
        assert_eq!(original.ratio(), 1429. / 1000.);
        let again = read(&chain, dir.path(), Some(&original), OriginalAspect);
        assert_eq!(original, again);
    }

    #[test]
    fn original_remote_dimensions_are_read_from_the_already_cached_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let url = "https://example.invalid/box-front.png";
        let path = heronite_images::cache_path(dir.path(), url);
        std::fs::write(path, png(1874, 1260)).unwrap();
        let chain = [ImageRef::Url(url.into())];
        let art = read(&chain, dir.path(), None, OriginalAspect);
        assert_eq!(art.ratio(), 1874. / 1260.);
    }

    #[test]
    fn missing_remote_uses_a_platform_placeholder_until_actual_art_loads() {
        let dir = tempfile::tempdir().unwrap();
        let local = ImageRef::File(dir.path().join("regional.png"));
        let chain = [ImageRef::Url("https://example.invalid/not-cached.jpg".into()), local.clone()];
        let art = read(&chain, dir.path(), None, OriginalAspect);
        assert_eq!(art.ratio(), 7. / 5.);
        let key: SharedString = "sideload_demo".into();
        let mut cache = AdaptiveDimensions(Arc::new([(key, art)].into_iter().collect()), 10);
        cache.learn("sideload_demo", (local.clone(), (600, 900)));
        assert_eq!(cache.0["sideload_demo"].ratio(), 2. / 3.);
        assert_eq!(cache.1, 11);
        cache.learn("sideload_demo", (local, (600, 900)));
        assert_eq!(cache.1, 11, "a duplicate image result does not repack the grid");
    }

    #[test]
    fn same_path_replacements_and_switches_to_original_invalidate_adaptive_textures() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("box.png");
        std::fs::write(&path, png(600, 900)).unwrap();
        let chain = [ImageRef::File(path.clone())];
        let old = read(&chain, dir.path(), None, Portrait);
        let original = read(&chain, dir.path(), Some(&old), OriginalAspect);
        let family = |art| FamilyChains {
            adaptive: AdaptiveDimensions(Arc::new([("key".into(), art)].into_iter().collect()), 0),
            ..Default::default()
        };
        assert_eq!(family(old).stale(&family(original.clone())), vec!["ac:key:"]);

        let mut replaced = png(1000, 800);
        replaced.push(0);
        std::fs::write(path, replaced).unwrap();
        let changed = read(&chain, dir.path(), Some(&original), OriginalAspect);
        assert_eq!(changed.ratio(), 1.25);
        assert_eq!(family(original).stale(&family(changed)), vec!["ac:key:"]);
    }

    #[test]
    fn primary_box_front_remains_ahead_of_optional_families() {
        let key: SharedString = "sideload_game".into();
        let primary = ImageRef::Url("https://example.invalid/original-box-front.png".into());
        let square = ImageRef::Url("https://example.invalid/square.png".into());
        let wide = ImageRef::Url("https://example.invalid/wide.png".into());
        let families = FamilyChains {
            square: [(key.clone(), vec![square.clone()])].into_iter().collect(),
            wide: [(key.clone(), vec![primary.clone(), wide.clone()])].into_iter().collect(),
            ..Default::default()
        };
        let covers = [(key.clone(), vec![primary.clone()])].into_iter().collect();
        assert_eq!(families.adaptive_chain(&key, &covers, OriginalAspect), vec![primary.clone(), square.clone(), wide.clone()]);
        assert_eq!(families.adaptive_chain(&key, &covers, Landscape), vec![primary, wide, square]);
    }

    #[test]
    fn explicit_matching_custom_family_art_wins_but_original_still_uses_primary() {
        let key: SharedString = "sideload_game".into();
        let primary = ImageRef::File("original.png".into());
        let custom = ImageRef::File("custom-square.png".into());
        let square = ImageRef::File("provider-square.png".into());
        let families = FamilyChains {
            custom_square: [(key.clone(), custom.clone())].into_iter().collect(),
            square: [(key.clone(), vec![custom.clone(), square.clone()])].into_iter().collect(),
            ..Default::default()
        };
        let covers = [(key.clone(), vec![primary.clone()])].into_iter().collect();
        assert_eq!(families.adaptive_chain(&key, &covers, Square), vec![custom.clone(), primary.clone(), square.clone()]);
        assert_eq!(families.adaptive_chain(&key, &covers, OriginalAspect), vec![primary, custom, square]);
    }
}
