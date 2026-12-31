//! The Showcase deck holds keys only. Work on the requested pair and, once
//! it is on screen, its single successor. Never consume a pending picture.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use gpui_kit::{Context, ImageSource, RenderImage, SharedString, Task, Window};
use heronite_images::Variant;

use super::super::super::art::{Logo, ShowcaseRequest};
use super::{backdrop_size, random_index, shuffle, Art, CollectionView, Idle, IdleMode, Showcase, Slide};
use crate::images::{ArtChains, ImageStore};

/// A long run of known misses yields to input and painting between batches.
const PROBES_PER_FRAME: usize = 8;

pub(super) struct Round {
    keys: Vec<SharedString>,
    at: usize,
    seed: u64,
    due: bool,
    probe: Probe,
    pub(super) source: ArtChains,
    generation: u64,
    rejected: HashSet<SharedString>,
    removed: HashSet<SharedString>,
    wake: Option<(Instant, Task<()>)>,
    layer_end: Option<Instant>,
    pub(super) fade_first: bool,
}

/// Keep ordinary remote backdrop loading for games with valid logos. After
/// a failed URL chain, wait for the next tick before looking any further.
#[derive(Default)]
struct Probe {
    pending: Option<ShowcaseRequest>,
    deadline: Option<Instant>,
    remote: bool,
    paused: bool,
    checked: Checked,
    skipped: usize,
    retry: Option<Instant>,
}

impl Probe {
    fn begin(&mut self, now: Instant, slide: Duration, make: impl FnOnce() -> ShowcaseRequest) -> Option<ShowcaseRequest> {
        if self.paused || self.retry.is_some_and(|at| at > now) {
            return None;
        }
        if self.retry.take().is_some() {
            self.skipped = 0;
        }
        Some(
            self.pending
                .get_or_insert_with(|| {
                    self.deadline = Some(now + (slide * 2).max(Duration::from_secs(15)));
                    make()
                })
                .clone(),
        )
    }

    fn timed_out(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|end| now >= end)
    }

    fn reject(&mut self, now: Instant, images: &mut ImageStore) {
        if let Some(request) = self.pending.take() {
            images.reject_showcase(&request.ids);
        }
        self.paused = std::mem::take(&mut self.remote);
        self.deadline = None;
        self.skipped += 1;
        if self.skipped >= PROBES_PER_FRAME {
            self.retry = Some(now + Duration::from_secs(1));
        }
    }
}

enum Step<T> {
    Show(SharedString, T),
    Warm(SharedString),
    Waiting,
    Yield,
    End,
}

impl Round {
    pub(super) fn new(mut keys: Vec<SharedString>, seed: u64) -> Self {
        keys.sort_unstable();
        keys.dedup();
        let mut seed = seed | 1;
        shuffle(&mut keys, &mut seed);
        Self {
            keys,
            at: 0,
            seed,
            due: true,
            probe: Probe::default(),
            source: ArtChains::default(),
            generation: seed,
            rejected: HashSet::new(),
            removed: HashSet::new(),
            wake: None,
            layer_end: None,
            fade_first: false,
        }
    }

    pub(super) fn advance(&mut self) {
        // Coalesce ticks during a slow decode. Do not skip a qualifying game.
        self.due = true;
        self.probe.paused = false;
    }

    /// Preserve the visited prefix until the next shuffle, including games
    /// temporarily removed and re-added by a second reload.
    fn reload(&mut self, source: ArtChains, keys: Vec<SharedString>) -> bool {
        self.source = source;
        self.generation = self.generation.wrapping_add(1);
        self.probe = Probe::default();
        self.wake = None;
        let mut available: HashSet<_> = keys.into_iter().filter(|k| !self.rejected.contains(k)).collect();
        self.removed.clear();
        if available.is_empty() {
            self.at = 0;
            self.keys.clear();
            self.due = true;
            return false;
        }
        for key in &self.keys[..self.at] {
            if !available.remove(key) {
                self.removed.insert(key.clone());
            }
        }
        let mut tail = self.keys.split_off(self.at);
        tail.retain(|key| available.remove(key));
        self.keys.extend(tail);
        let mut added: Vec<_> = available.into_iter().collect();
        added.sort_unstable();
        shuffle(&mut added, &mut self.seed);
        self.keys.extend(added);
        true
    }

    /// The layer handles on-time first pictures. A late one fades in over Dim.
    pub(super) fn start_layer(&mut self, now: Instant) {
        self.layer_end.get_or_insert(now + Duration::from_millis(super::LAYER_FADE_MS));
    }

    fn commit(&mut self, now: Instant, first: bool) {
        self.fade_first = first && self.layer_end.is_some_and(|end| end <= now);
    }

    // A bounded retry or timeout needs a redraw of its own, never a slide tick.
    fn schedule_probe(&mut self, cx: &mut Context<CollectionView>) {
        let when = self.probe.retry.or(self.probe.deadline);
        if self.wake.as_ref().map(|(at, _)| *at) != when {
            self.wake = when.map(|at| {
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(at.saturating_duration_since(Instant::now())).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                });
                (at, task)
            });
        }
    }

    fn poll<T>(&mut self, current: Option<&SharedString>, mut load: impl FnMut(&SharedString, bool) -> Art<T>) -> Step<T> {
        for _ in 0..PROBES_PER_FRAME {
            if self.at == self.keys.len() {
                if !self.removed.is_empty() {
                    self.keys.retain(|k| !self.removed.contains(k));
                    self.removed.clear();
                    self.at = self.keys.len();
                }
                if self.keys.is_empty() || (self.keys.len() == 1 && current == self.keys.first()) {
                    return Step::End;
                }
                shuffle(&mut self.keys, &mut self.seed);
                self.at = 0;
            }
            // A rejection can also put the last game back at the front.
            if self.at == 0 && current == self.keys.first() {
                if self.keys.len() == 1 {
                    return Step::End;
                }
                let other = 1 + random_index(&mut self.seed, self.keys.len() - 1);
                self.keys.swap(0, other);
            }
            let key = &self.keys[self.at];
            match load(key, !self.due) {
                Art::Loading => return Step::Waiting,
                Art::Missing => {
                    // Remove from this session, without shifting the rest of a large library.
                    self.rejected.insert(self.keys.swap_remove(self.at));
                }
                Art::Ready(_) if !self.due => return Step::Warm(key.clone()),
                Art::Ready(pair) => {
                    self.at += 1;
                    self.due = false;
                    return Step::Show(key.clone(), pair);
                }
            }
        }
        Step::Yield
    }
}

impl Idle {
    /// Refresh the candidate against the new library but finish the current
    /// slide at its old deadline. Only leaving Dim needs a fresh timer.
    pub(super) fn reload_showcase(&mut self, source: ArtChains, keys: Vec<SharedString>, images: &mut ImageStore) -> bool {
        let Some(round) = &mut self.showcase else { return false };
        let was_dim = self.mode == IdleMode::Dim;
        if round.reload(source, keys) {
            self.mode = IdleMode::Attract;
        } else {
            self.mode = IdleMode::Dim;
            self.slides = Default::default();
            self._timer = None;
        }
        self.pin_slides(images);
        images.keep_physical_preload(None, None);
        was_dim && self.mode == IdleMode::Attract
    }

    fn pin_slides(&self, images: &mut ImageStore) {
        let shown = self.slides.cur.iter().chain(&self.slides.prev).filter_map(|s| s.showcase.as_ref());
        let pending = self.showcase.iter().filter_map(|round| round.probe.pending.as_ref());
        let ids = shown.clone().map(|s| &s.request).chain(pending).flat_map(|r| &r.ids);
        let frames = self.slides.cur.iter().chain(&self.slides.prev).map(|s| &s.image).chain(shown.map(|s| &s.logo));
        images.pin_showcase(ids, frames);
    }
}

impl CollectionView {
    pub(super) fn prepare_showcase(&mut self, idle: &mut Idle, window: &mut Window, cx: &mut Context<Self>) {
        let Some(round) = &mut idle.showcase else { return };
        let slides = &mut idle.slides;
        let mut probe = std::mem::take(&mut round.probe);
        let generation = round.generation;
        let now = Instant::now();
        let mut warm = false;
        loop {
            let current = slides.cur.as_ref().map(|s| &s.key);
            match round.poll(current, |key, upcoming| self.showcase_pair(key, upcoming, window, &mut probe, generation, now, idle.slide)) {
                Step::Show(key, Pair { image, logo }) => {
                    let request = probe.pending.take().expect("decoded pair has a request");
                    probe = Probe::default();
                    let game = self.lib.as_ref().and_then(|l| l.get(&key)).map(AsRef::as_ref);
                    let organize = heronite_data::organize::Organize { extras: Some(&self.game_extras), ..Default::default() };
                    let caption = Showcase::new(request, logo, game, game.and_then(|g| organize.copy_system(g)));
                    round.commit(now, slides.cur.is_none());
                    // A slow pair still gets a full interval when it arrives.
                    idle._timer = Some(Self::slide_timer(idle.slide, cx));
                    slides.prev = slides.cur.take();
                    slides.cur =
                        Some(Slide { key, image, title: SharedString::default(), turn: 0, zoom: Rc::default(), showcase: Some(caption) });
                }
                Step::Warm(key) => {
                    debug_assert_eq!(probe.pending.as_ref().map(|r| &r.key), Some(&key));
                    warm = true;
                    break;
                }
                Step::Waiting | Step::Yield => break,
                Step::End => {
                    if slides.cur.is_none() {
                        idle.mode = IdleMode::Dim;
                        idle._timer = None;
                    }
                    break;
                }
            }
        }
        round.probe = probe;
        round.schedule_probe(cx);
        // Physical artwork is optional. Never hold a complete slide for the worker.
        if let Some(caption) = slides.cur.as_mut().and_then(|slide| slide.showcase.as_mut()) {
            let next = round.probe.pending.as_ref().filter(|_| warm && self.console.media.enabled());
            caption.refresh(self.showcase_logo(&caption.request, next, generation, window));
        } else {
            self.images.keep_physical_preload(None, None);
        }
        idle.pin_slides(&mut self.images);
    }

    fn showcase_pair(
        &mut self,
        key: &SharedString,
        upcoming: bool,
        window: &Window,
        probe: &mut Probe,
        generation: u64,
        now: Instant,
        slide: Duration,
    ) -> Art<Pair> {
        let request = probe.begin(now, slide, || {
            let (w, h) = Showcase::size();
            let scale = crate::console::kit::scale() * window.scale_factor();
            let logo = ((w * scale).round().max(1.) as u32, (h * scale).round().max(1.) as u32);
            ShowcaseRequest::new(key, generation, logo, backdrop_size(window))
        });
        let Some(request) = request else { return Art::Loading };
        if probe.timed_out(now) {
            probe.reject(now, &mut self.images);
            return Art::Missing;
        }
        let mark = self.showcase_mark(&request, upcoming, window);
        let result = showcase_art(&mut probe.checked, mark, || {
            let (pw, ph) = request.stage;
            let id = &request.ids[1];
            let art = &self.art;
            let chain = || {
                let Some((ctx, game)) = art.game(key) else { return Vec::new() };
                let mut chain = crate::images::to_chain(&heronite_data::art::stage_backdrops(&ctx, game));
                chain.retain(|entry| !matches!(entry, heronite_images::ImageRef::Url(url) if url == "fallback"));
                probe.remote = chain.iter().any(|entry| matches!(entry, heronite_images::ImageRef::Url(_)));
                chain
            };
            let priority = if upcoming { 0 } else { 1000 };
            match self.images.get_or_request(id, chain, pw, ph, Variant::Stage { blur_px: 0., saturation: 1. }, priority) {
                Some(image) => {
                    probe.remote = false;
                    Art::Ready(image)
                }
                None if self.images.is_failed(id) => Art::Missing,
                None => Art::Loading,
            }
        });
        match result {
            Art::Missing => probe.reject(now, &mut self.images),
            Art::Ready(_) => probe.deadline = None,
            Art::Loading => {
                // A previously warm texture may have been invalidated while waiting for its turn.
                probe.deadline.get_or_insert(now + (slide * 2).max(Duration::from_secs(15)));
            }
        }
        result
    }
}

struct Pair {
    image: Arc<RenderImage>,
    logo: Arc<RenderImage>,
}

/// Check pixels once per immutable texture, not on each frame of the fade.
/// Weak references do not keep evicted artwork in memory.
#[derive(Default)]
struct Checked {
    logo: Weak<RenderImage>,
    image: Weak<RenderImage>,
}

fn usable(last: &mut Weak<RenderImage>, frame: &Arc<RenderImage>, check: impl FnOnce(&RenderImage) -> bool) -> bool {
    if last.as_ptr() == Arc::as_ptr(frame) {
        return true;
    }
    if !check(frame) {
        return false;
    }
    *last = Arc::downgrade(frame);
    true
}

fn showcase_art(checked: &mut Checked, mark: Logo, stage: impl FnOnce() -> Art) -> Art<Pair> {
    let Some(ImageSource::Render(logo)) = mark.image else { return if mark.waiting { Art::Loading } else { Art::Missing } };
    if !usable(&mut checked.logo, &logo, Showcase::visible) {
        return Art::Missing;
    }
    // Stage decoding flattens transparency onto black.
    let nonblack = |frame: &RenderImage| frame.as_bytes(0).is_some_and(|px| px.as_chunks::<4>().0.iter().any(|p| p[..3] != [0, 0, 0]));
    match stage() {
        Art::Ready(image) if usable(&mut checked.image, &image, nonblack) => Art::Ready(Pair { image, logo }),
        Art::Ready(_) | Art::Missing => Art::Missing,
        Art::Loading => Art::Loading,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        showcase_art, Art, ArtChains, Checked, Duration, Idle, IdleMode, ImageSource, ImageStore, Instant, Logo, Probe, RenderImage, Round,
        SharedString, Showcase, ShowcaseRequest, Slide, Step, Task, PROBES_PER_FRAME,
    };
    use heronite_data::{AppPaths, DataPaths};
    use std::collections::HashSet;
    use std::sync::Arc;

    fn keys(n: usize) -> Vec<SharedString> {
        (0..n).map(|i| format!("g{i}").into()).collect()
    }

    fn image(pixel: [u8; 4]) -> Arc<RenderImage> {
        let pixels = image::RgbaImage::from_pixel(2, 2, image::Rgba(pixel));
        Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(pixels)]))
    }

    fn store(dir: &std::path::Path) -> ImageStore {
        ImageStore::new(dir.join("cache"), &AppPaths::for_data(&DataPaths::at(dir))).0
    }

    fn request(key: &str, generation: u64) -> ShowcaseRequest {
        ShowcaseRequest::new(&key.into(), generation, (600, 180), (1920, 1080))
    }

    #[test]
    fn a_resize_keeps_pending_and_committed_ids_and_the_original_deadline() {
        let now = Instant::now();
        for (seconds, timeout) in [(5, 15), (18, 36)] {
            let mut probe = Probe::default();
            let slide = Duration::from_secs(seconds);
            let first = probe.begin(now, slide, || request("a", 1)).unwrap();
            let later = probe.begin(now + slide, slide, || panic!("rebuilt at the new viewport size")).unwrap();
            assert_eq!(later.ids, first.ids);
            assert_eq!(later.stage, (1920, 1080));
            let end = now + Duration::from_secs(timeout);
            assert!(!probe.timed_out(end - Duration::from_millis(1)));
            assert!(probe.timed_out(end));
            let caption = Showcase::new(later, image([255; 4]), None, None);
            let resized = ShowcaseRequest::new(&"a".into(), 1, (400, 120), (1280, 720));
            assert_ne!(caption.request.ids, resized.ids);
            assert_ne!(caption.request.ids, request("a", 2).ids);
        }
    }

    #[test]
    fn eight_async_misses_wait_a_second_without_advancing_the_slide() {
        let dir = tempfile::tempdir().unwrap();
        let mut images = store(dir.path());
        let now = Instant::now();
        let mut round = Round::new(keys(12), 42);
        let slide = Duration::from_secs(5);
        round.due = false;
        for key in keys(PROBES_PER_FRAME) {
            assert!(round.probe.begin(now, slide, || request(&key, 1)).is_some());
            round.probe.reject(now, &mut images);
        }
        assert!(round.probe.begin(now + Duration::from_millis(999), slide, || panic!("too early")).is_none());
        assert!(round.probe.begin(now + Duration::from_secs(1), slide, || request("ok", 1)).is_some());
        assert_eq!(round.probe.skipped, 0);
        assert!(!round.due);
        round.probe.remote = true;
        round.probe.reject(now, &mut images);
        assert!(round.probe.begin(now + slide, slide, || panic!("remote miss must wait for a tick")).is_none());
        round.advance();
        assert!(round.probe.begin(now + slide, slide, || request("next", 1)).is_some());
    }

    #[test]
    fn reload_keeps_the_prefix_and_rejections_and_retries_only_the_pending_generation() {
        let mut round = Round::new(keys(7), 9);
        let bad = round.keys[0].clone();
        let Step::Show(first, ()) = round.poll(None, |key, _| if *key == bad { Art::Missing } else { Art::Ready(()) }) else { panic!() };
        let Step::Warm(next) = round.poll(Some(&first), |_, _| Art::Ready(())) else { panic!() };
        let old = request(&next, round.generation);
        round.probe.pending = Some(old.clone());
        let mut fresh = keys(9);
        fresh.retain(|k| *k != first);
        assert!(round.reload(ArtChains::default(), fresh.clone()));
        assert_eq!(round.at, 1);
        assert_eq!(round.keys[0], first);
        assert!(round.removed.contains(&first));
        assert!(!round.keys.contains(&bad));
        assert!(round.probe.pending.is_none());
        assert_ne!(round.generation, old.generation);
        assert!(!round.due);
        assert!(matches!(round.poll(Some(&first), |_, _| Art::Ready(())), Step::Warm(k) if k == next));
        let mut seen = HashSet::from([first.clone()]);
        let mut current = first.clone();
        for _ in 0..7 {
            round.advance();
            let Step::Show(key, ()) = round.poll(Some(&current), |_, _| Art::Ready(())) else { panic!() };
            assert!(seen.insert(key.clone()));
            current = key;
        }
        round.advance();
        assert!(matches!(round.poll(Some(&current), |_, _| Art::Ready(())), Step::Show(key, ()) if key != current));
        assert!(!round.keys.contains(&first));
        assert!(!round.keys.contains(&bad));
    }

    #[test]
    fn reload_only_restarts_the_timer_when_leaving_dim_and_preserves_the_current_picture() {
        let dir = tempfile::tempdir().unwrap();
        let mut images = store(dir.path());
        let mut idle = Idle {
            mode: IdleMode::Dim,
            showcase: Some(Round::new(Vec::new(), 41)),
            slides: Default::default(),
            slide: Duration::from_secs(5),
            _timer: None,
        };
        assert!(!idle.reload_showcase(ArtChains::default(), Vec::new(), &mut images));
        assert!(idle.reload_showcase(ArtChains::default(), keys(2), &mut images));
        assert_eq!(idle.mode, IdleMode::Attract);
        let frame = image([190, 190, 190, 255]);
        idle.slides.cur = Some(Slide {
            key: "g0".into(),
            title: SharedString::default(),
            turn: 0,
            zoom: Default::default(),
            image: frame.clone(),
            showcase: Some(Showcase::new(request("g0", 1), image([255; 4]), None, None)),
        });
        idle._timer = Some(Task::ready(()));
        assert!(!idle.reload_showcase(ArtChains::default(), vec!["new".into()], &mut images));
        assert!(Arc::ptr_eq(&idle.slides.cur.as_ref().unwrap().image, &frame));
        assert!(idle._timer.is_some());
        assert!(!idle.reload_showcase(ArtChains::default(), Vec::new(), &mut images));
        assert_eq!(idle.mode, IdleMode::Dim);
        assert!(idle._timer.is_none() && idle.slides.cur.is_none() && idle.slides.prev.is_none());
    }

    #[test]
    fn only_the_first_complete_slide_after_the_layer_has_settled_needs_a_fade() {
        let mut round = Round::new(keys(2), 9);
        let now = Instant::now();
        round.start_layer(now);
        round.commit(now, true);
        assert!(!round.fade_first);
        let late = now + Duration::from_secs(2);
        round.start_layer(late);
        round.commit(late, true);
        assert!(round.fade_first);
        round.commit(late, false);
        assert!(!round.fade_first);
    }

    #[test]
    fn showcase_requires_visible_decoded_logo_and_nonblack_backdrop() {
        let mut checked = Checked::default();
        let mark = |a| Logo { image: Some(ImageSource::Render(image([120, 120, 120, a]))), waiting: false };
        let unexpected = || panic!("no stage work before a usable mark");
        assert!(matches!(showcase_art(&mut checked, Logo::default(), unexpected), Art::Missing));
        assert!(matches!(showcase_art(&mut checked, Logo { waiting: true, ..Default::default() }, unexpected), Art::Loading));
        assert!(matches!(showcase_art(&mut checked, mark(0), unexpected), Art::Missing));
        assert!(matches!(showcase_art(&mut checked, mark(255), || Art::Loading), Art::Loading));
        assert!(matches!(showcase_art(&mut checked, mark(255), || Art::Missing), Art::Missing));
        assert!(matches!(showcase_art(&mut checked, mark(255), || Art::Ready(image([0, 0, 0, 255]))), Art::Missing));
        let dark = image([1, 3, 7, 255]);
        let Art::Ready(pair) = showcase_art(&mut checked, mark(255), || Art::Ready(dark.clone())) else {
            panic!("dark artwork is still a valid slide");
        };
        assert!(Arc::ptr_eq(&pair.image, &dark));
        assert!(super::usable(&mut checked.image, &dark, |_| panic!("rescanned a ready texture")));
        assert!(matches!(showcase_art(&mut checked, mark(255), || Art::Ready(image([0, 0, 0, 255]))), Art::Missing));
    }

    #[test]
    fn every_qualifying_game_once_per_fresh_round_even_across_ten_thousand_keys() {
        let mut games = keys(10_000);
        games.extend_from_within(..100);
        let mut deck = Round::new(games, 42);
        let mut current = None;
        let mut previous = Vec::new();
        for _ in 0..4 {
            let mut shown = Vec::new();
            for _ in 0..10_000 {
                let Step::Show(key, ()) = deck.poll(current.as_ref(), |_, _| Art::Ready(())) else { panic!("missed a game") };
                assert_ne!(current.as_ref(), Some(&key));
                current = Some(key.clone());
                shown.push(key);
                deck.advance();
            }
            assert_eq!(shown.iter().collect::<HashSet<_>>().len(), 10_000);
            assert_ne!(shown, previous);
            previous = shown;
        }
    }

    #[test]
    fn a_delayed_final_logo_holds_the_current_slide_until_the_round_really_finishes() {
        let valid = keys(65);
        let mut games = valid.clone();
        games.extend_from_slice(&valid[..3]);
        games.extend(["broken".into(), "no-art".into()]);
        let mut deck = Round::new(games, 17);
        let mut shown = Vec::new();
        let load = |k: &SharedString, _| if valid.contains(k) { Art::Ready(()) } else { Art::Missing };
        for _ in 0..64 {
            let Step::Show(key, ()) = deck.poll(shown.last(), load) else { panic!() };
            shown.push(key);
            if shown.len() < 64 {
                deck.advance();
            }
        }
        let last = valid.iter().find(|k| !shown.contains(k)).unwrap();
        let mut checked = Checked::default();
        for tick in 0..3 {
            let waiting = deck.poll(shown.last(), |key, upcoming| {
                if !valid.contains(key) {
                    return Art::Missing;
                }
                assert_eq!(key, last);
                assert_eq!(upcoming, tick == 0);
                showcase_art(&mut checked, Logo { waiting: true, ..Default::default() }, || panic!("premature backdrop"))
            });
            assert!(matches!(waiting, Step::Waiting));
            deck.advance();
        }
        let Step::Show(key, ()) = deck.poll(shown.last(), load) else { panic!() };
        assert_eq!(&key, last);
        shown.push(key);
        assert_eq!(shown.iter().collect::<HashSet<_>>(), valid.iter().collect());
        let Step::Warm(next) = deck.poll(shown.last(), load) else { panic!() };
        assert_ne!(&next, last);
        assert!(matches!(deck.poll(shown.last(), load), Step::Warm(key) if key == next));
        deck.advance();
        assert!(matches!(deck.poll(shown.last(), load), Step::Show(key, ()) if key == next));
    }

    #[test]
    fn failures_are_dropped_once_even_at_a_round_boundary() {
        let mut deck = Round::new(keys(4), 7);
        let first = deck.keys[0].clone();
        let second = deck.keys[2].clone();
        let mut missing = HashSet::new();
        let mut current = None;
        for expected in [&first, &second].into_iter().cycle().take(100) {
            let load = |k: &SharedString, _| {
                if k == &first || k == &second {
                    Art::Ready(())
                } else {
                    assert!(missing.insert(k.clone()), "retried a rejected candidate");
                    Art::Missing
                }
            };
            let Step::Show(key, ()) = deck.poll(current.as_ref(), load) else { panic!() };
            assert_eq!(&key, expected);
            current = Some(key);
            deck.advance();
        }
        assert_eq!(missing.len(), 2);
        // Only the current game remains usable. Do not repeat or start its work again.
        assert!(matches!(
            deck.poll(current.as_ref(), |k, _| {
                assert_ne!(Some(k), current.as_ref());
                Art::<()>::Missing
            }),
            Step::End
        ));
        assert!(matches!(deck.poll(current.as_ref(), |_, _| -> Art<()> { panic!("single slide") }), Step::End));
    }

    #[test]
    fn exhausted_sessions_are_quiet_and_large_runs_of_misses_yield() {
        for n in [0, 1, 10_000] {
            let mut deck = Round::new(keys(n), 0);
            let mut rejected = HashSet::new();
            loop {
                let before = rejected.len();
                let result = deck.poll(None, |key, _| {
                    assert!(rejected.insert(key.clone()));
                    Art::<()>::Missing
                });
                assert!(rejected.len() - before <= PROBES_PER_FRAME);
                match result {
                    Step::End => break,
                    Step::Yield => assert!(rejected.len() > before),
                    _ => panic!("incomplete slide"),
                }
            }
            assert_eq!(rejected.len(), n);
            deck.advance();
            assert!(matches!(deck.poll(None, |_, _| -> Art<()> { panic!("retried") }), Step::End));
        }
    }
}
