//! The idle screen of console mode (`idle` in console.json): after
//! [`IDLE_AFTER`] without a press, Attract fades in a slow slideshow of game
//! art with the clock, and Dim darkens the screen. The next press wakes it
//! and is swallowed. Timers run only while the screen is shown.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::*;
use heronite_data::console_theme::Idle as IdleMode;
use heronite_images::{ImageRef, Variant};
use heronite_media::gameplay;

use super::super::super::CollectionView;
use super::super::backdrop::{backdrop_id, backdrop_size};
use crate::console::kit::{self, u};
use crate::console::{look, motion, themes};
use crate::theme;
use crate::ui::video::{VideoEvent, VideoPlayer};

/// Quiet time before the idle screen shows.
pub(super) const IDLE_AFTER: Duration = Duration::from_secs(5 * 60);
/// Seconds each picture stays.
const SLIDE_SECS: u64 = 14;
/// The slow growth of a picture moves it by less than a pixel a frame: at a
/// low frame rate it steps and the picture seems to shake, so it runs smooth.
const SLIDE_FPS: f32 = 60.;
/// Pictures in one round.
const MAX_SLIDES: usize = 60;

pub(super) struct Idle {
    mode: IdleMode,
    slides: Slides,
    _timer: Option<Task<()>>,
    clips: Option<Clips>,
}

impl Idle {
    fn clip_key(&self) -> Option<&SharedString> {
        match self.clips.as_ref()?.current {
            Clip::Still => None,
            _ => self.slides.clip_key(),
        }
    }

    // A clip is optional. Losing it never wakes Attract or resets the slide timer.
    fn hold_still(&mut self) {
        if let Some(clips) = &mut self.clips {
            clips.current = Clip::Still;
        }
    }

    fn advance(&mut self) {
        self.reset_clip();
        self.slides.advance();
    }

    fn reset_clip(&mut self) {
        if let Some(clips) = &mut self.clips {
            clips.current = Clip::Fresh;
        }
    }
}

#[derive(Default)]
struct Slides {
    /// A shuffled queue. The requested game can still be loading.
    order: Vec<SharedString>,
    at: usize,
    cur: Option<Slide>,
    prev: Option<Slide>,
}

#[derive(Clone)]
struct Slide {
    key: SharedString,
    title: SharedString,
    image: Arc<RenderImage>,
}

enum Art {
    Loading,
    Missing,
    Ready(Arc<RenderImage>),
}

impl Slides {
    fn advance(&mut self) {
        if !self.order.is_empty() {
            self.at = (self.at + 1) % self.order.len();
        }
    }

    /// Only a committed, still current request can acquire a player.
    fn clip_key(&self) -> Option<&SharedString> {
        let key = &self.cur.as_ref()?.key;
        (self.order.get(self.at) == Some(key)).then_some(key)
    }

    /// Pull only the requested key from the cache. A late result for another
    /// key can't replace the visible pair. Each failure removes one candidate
    /// for this idle session, so even a completely broken round terminates.
    fn resolve(&mut self, mut load: impl FnMut(&SharedString) -> Art, title: impl FnOnce(&SharedString) -> SharedString) {
        while let Some(key) = self.order.get(self.at) {
            match load(key) {
                Art::Loading => return,
                Art::Missing => {
                    self.order.remove(self.at);
                    if self.at == self.order.len() {
                        self.at = 0;
                    }
                }
                Art::Ready(image) => {
                    if let Some(current) = self.cur.as_mut().filter(|s| s.key == *key) {
                        // A new texture for the same game (e.g. after a resize).
                        current.image = image;
                    } else {
                        self.prev = self.cur.take();
                        self.cur = Some(Slide { key: key.clone(), title: title(key), image });
                    }
                    return;
                }
            }
        }
        self.cur = None;
        self.prev = None;
    }
}

/// Owned by the idle screen. Changing slides drops both the lookup and player.
struct Clips {
    _focus: Subscription,
    current: Clip,
}

enum Clip {
    Fresh,
    Checking { _task: Task<()> },
    Playing { player: Entity<VideoPlayer>, _events: Subscription },
    // Do not retry a rejected, interrupted or failed clip until the next slide.
    Still,
}

/// The title follows the dominant picture through the existing cross-fade.
fn caption(previous: Option<SharedString>, current: SharedString, opacity: f32) -> SharedString {
    if opacity < 0.5 {
        previous.unwrap_or_default()
    } else {
        current
    }
}

/// `keys` in a random order for `seed` (xorshift Fisher-Yates), at most `MAX_SLIDES`.
fn shuffled(mut keys: Vec<SharedString>, seed: u64) -> Vec<SharedString> {
    let mut x = seed | 1;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for i in (1..keys.len()).rev() {
        keys.swap(i, (next() % (i as u64 + 1)) as usize);
    }
    keys.truncate(MAX_SLIDES);
    keys
}

impl CollectionView {
    fn keep_idle_still(&mut self, cx: &mut Context<Self>) {
        if let Some(idle) = &mut self.console.controls.idle {
            idle.hold_still();
            cx.notify();
        }
    }

    fn clips_allowed(&self, window: &Window) -> bool {
        window.is_window_active()
            && motion::on()
            && !motion::reduced()
            && self.lib.is_some()
            && self.tabs_in_focus()
            && !self.console.results
            && !self.boot_cover_active()
            && self.ext_overlay.is_none()
            && self.console.launch.cover_is_none()
            && self.playing.is_empty()
            && !self.media_playing()
            && themes::read(&self.app_paths, |p| p.idle == IdleMode::Attract && p.idle_clips)
    }

    /// Shows the idle screen of `mode` (Attract falls back to Dim without art).
    pub(super) fn start_idle(&mut self, mode: IdleMode, clips: bool, window: &mut Window, cx: &mut Context<Self>) {
        if mode == IdleMode::Off || self.console.controls.idle.is_some() {
            return;
        }
        let mut keys: Vec<SharedString> = self.stage_chains.iter().filter(|(_, c)| !c.is_empty()).map(|(k, _)| k.clone()).collect();
        keys.sort();
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(7, |d| d.as_nanos() as u64);
        let order = if mode == IdleMode::Attract { shuffled(keys, seed) } else { Vec::new() };
        let mode = if order.is_empty() { IdleMode::Dim } else { mode };
        let clips = if clips && mode == IdleMode::Attract && motion::on() && !motion::reduced() {
            let focus = cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.keep_idle_still(cx);
                }
            });
            Some(Clips { _focus: focus, current: Clip::Fresh })
        } else {
            None
        };
        let timer = cx.spawn(async move |this, cx| {
            // Dim has nothing to advance.
            if mode == IdleMode::Dim {
                return;
            }
            loop {
                cx.background_executor().timer(Duration::from_secs(SLIDE_SECS)).await;
                if this.update(cx, |this, cx| this.next_slide(cx)).is_err() {
                    break;
                }
            }
        });
        let slides = Slides { order, ..Default::default() };
        self.console.controls.idle = Some(Idle { mode, slides, _timer: Some(timer), clips });
        cx.notify();
    }

    fn next_slide(&mut self, cx: &mut Context<Self>) {
        let Some(idle) = self.console.controls.idle.as_mut() else { return };
        idle.advance();
        cx.notify();
    }

    fn prepare_idle_art(&mut self, window: &Window) {
        let Some(idle) = self.console.controls.idle.as_mut().filter(|i| i.mode == IdleMode::Attract) else { return };
        let (pw, ph) = backdrop_size(window);
        let chains = &self.stage_chains;
        let lib = self.lib.as_ref();
        let candidates = idle.slides.order.len();
        idle.slides.resolve(
            |key| {
                let id = backdrop_id(Some(key), "art", (pw, ph), 0.);
                match self.images.get_or_request(
                    &id,
                    || chains.get(key).cloned().unwrap_or_default(),
                    pw,
                    ph,
                    Variant::Stage { blur_px: 0., saturation: 1. },
                    1000,
                ) {
                    Some(image) => Art::Ready(image),
                    None if self.images.is_failed(&id) => Art::Missing,
                    None => Art::Loading,
                }
            },
            |key| lib.and_then(|l| l.get(key)).map_or(SharedString::default(), |g| g.title.clone().into()),
        );
        // A failed reload (e.g. after a resize) can skip the playing game
        // without a timer tick. Its decoder must not follow the new picture.
        if idle.slides.order.len() != candidates {
            idle.reset_clip();
        }
        if idle.slides.order.is_empty() {
            idle.mode = IdleMode::Dim;
            idle._timer = None;
            idle.clips = None;
        }
    }

    /// The idle layer, drawn over everything while it shows.
    pub(in super::super) fn render_idle(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.prepare_idle_art(window);
        let idle = self.console.controls.idle.as_ref()?;
        let mode = idle.mode;
        let key = idle.clip_key().cloned();
        let clip = key.and_then(|key| self.slide_clip(&key, window, cx));
        let layer = div()
            .id("console-idle")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme::black_a(if mode == IdleMode::Dim { 0.92 } else { 1. }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.console.controls.idle = None;
                    cx.notify();
                }),
            );
        let layer = match mode {
            IdleMode::Attract => layer.child(Self::slide(&self.console.controls.idle.as_ref()?.slides, window, clip)),
            _ => layer,
        };
        Some(motion::fade_in("console-idle", layer, 1400))
    }

    /// Probe once per slide, off the UI thread and only after the still is ready.
    fn slide_clip(&mut self, key: &SharedString, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<VideoPlayer>> {
        let allowed = self.clips_allowed(window);
        let idle = self.console.controls.idle.as_mut()?;
        if !allowed {
            idle.hold_still();
            return None;
        }
        let clips = idle.clips.as_mut()?;
        match &clips.current {
            Clip::Playing { player, .. } => return Some(player.clone()),
            Clip::Checking { .. } | Clip::Still => return None,
            Clip::Fresh => {}
        }
        clips.current = Clip::Still;
        let ImageRef::File(path) = self.stage_chains.get(key)?.first()? else { return None };
        let paths = &self.data_paths;
        let root = [paths.art_dir(), paths.metadata_art_dir()].into_iter().find(|r| path.starts_with(r))?;
        let path = path.clone();
        let key = key.clone();
        let game = key.to_string();
        let task = cx.spawn_in(window, async move |this, cx| {
            let movie = cx.background_spawn(async move { gameplay::reviewed(&path, &root, &game) }).await;
            this.update_in(cx, |this, window, cx| {
                let movie = movie.filter(|_| this.clips_allowed(window));
                let Some(idle) = this.console.controls.idle.as_mut().filter(|i| i.clip_key() == Some(&key)) else { return };
                let Some(clips) = idle.clips.as_mut().filter(|c| matches!(c.current, Clip::Checking { .. })) else { return };
                let Some(movie) = movie else {
                    idle.hold_still();
                    return;
                };
                let player = cx.new(|cx| VideoPlayer::idle_clip(movie, window, cx));
                // This subscription is owned by the playing slide, just like the decoder.
                let events = cx.subscribe(&player, |this, _, event: &VideoEvent, cx| {
                    if matches!(event, VideoEvent::Failed(_)) {
                        this.keep_idle_still(cx);
                    }
                });
                clips.current = Clip::Playing { player, _events: events };
                cx.notify();
            })
            .ok();
        });
        clips.current = Clip::Checking { _task: task };
        None
    }

    /// One animation drives both the image and its caption. The clock stays put.
    fn slide(slides: &Slides, window: &Window, clip: Option<Entity<VideoPlayer>>) -> AnyElement {
        let Some(Slide { key, title, image }) = slides.cur.clone() else {
            return Self::idle_clock(SharedString::default()).into_any_element();
        };
        let size = crate::ui::content_size(window);
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        let still = move |i: Arc<RenderImage>| {
            img(ImageSource::Render(i)).absolute().left(px(0.)).top(px(0.)).w(px(w)).h(px(h)).object_fit(ObjectFit::Cover)
        };
        let drift = move |i: Arc<RenderImage>, tag: SharedString| -> AnyElement {
            if !motion::on() {
                return still(i).into_any_element();
            }
            // Grows 6% over the slide, from the centre.
            let pic = img(ImageSource::Render(i)).absolute().object_fit(ObjectFit::Cover);
            pic.with_animation(tag, Animation::new(Duration::from_secs(SLIDE_SECS + 2)).with_max_fps(SLIDE_FPS), move |el, t| {
                el.left(px(-w * 0.03 * t)).top(px(-h * 0.03 * t)).w(px(w * (1. + 0.06 * t))).h(px(h * (1. + 0.06 * t)))
            })
            .into_any_element()
        };
        let previous = slides.prev.as_ref().map(|s| s.title.clone());
        let base = div().absolute().inset_0().overflow_hidden().children(slides.prev.as_ref().map(|s| still(s.image.clone())));
        let tag = SharedString::from(format!("idle-slide-{key}"));
        let draw = move |layer: Div, opacity: f32| {
            let foreground = div().absolute().inset_0();
            let foreground = if let Some(clip) = clip.clone() {
                foreground.child(still(image.clone())).child(clip)
            } else {
                foreground.child(drift(image.clone(), tag.clone()))
            };
            layer
                .child(foreground.opacity(opacity))
                .child(div().absolute().inset_0().bg(linear_gradient(
                    0.,
                    linear_color_stop(theme::black_a(0.8), 0.),
                    linear_color_stop(theme::black_a(0.), 0.5),
                )))
                .child(Self::idle_clock(caption(previous.clone(), title.clone(), opacity)))
        };
        if !motion::on() {
            return draw(base, 1.).into_any_element();
        }
        let fade = Animation::new(Duration::from_millis(1600)).with_easing(ease_out_quint());
        base.with_animation(SharedString::from(format!("idle-fade-{key}")), fade, draw).into_any_element()
    }

    /// The clock (as the theme sets it) and the game shown, bottom left.
    fn idle_clock(title: SharedString) -> Div {
        div()
            .absolute()
            .left(u(64.))
            .bottom(u(56.))
            .flex()
            .flex_col()
            .gap(u(4.))
            .child(
                div()
                    .font_family(kit::heading_font())
                    .font_weight(theme::W_BOLD)
                    .text_size(u(72.))
                    .text_color(if kit::light() { white() } else { theme::text_primary().into() })
                    .children(look::clock_text(chrono::Local::now())),
            )
            .child(
                div()
                    .text_size(u(18.))
                    .text_color(if kit::light() { theme::white_a(0.7) } else { theme::text_muted().into() })
                    .child(title),
            )
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports: `use super::*` would bring in gpui's `test` macro and shadow `#[test]`.
    use super::{caption, shuffled, Art, Clip, Clips, Idle, IdleMode, Slides, MAX_SLIDES};
    use gpui_kit::{RenderImage, SharedString, Subscription, Task};
    use std::sync::Arc;

    fn pic() -> Arc<RenderImage> {
        Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(image::RgbaImage::new(1, 1))]))
    }

    fn title(key: &SharedString) -> SharedString {
        format!("Game {key}").into()
    }

    #[test]
    fn cold_and_delayed_art_commit_title_and_texture_together() {
        let mut s = Slides { order: keys(2), ..Default::default() };
        s.resolve(|_| Art::Loading, |_| panic!("cold title"));
        assert!(s.cur.is_none());
        let (a, b) = (pic(), pic());
        s.resolve(|_| Art::Ready(a.clone()), title);
        s.advance();
        s.resolve(|_| Art::Loading, |_| panic!("premature title"));
        let old = s.cur.as_ref().unwrap();
        assert!(old.title.as_ref() == "Game g0" && Arc::ptr_eq(&old.image, &a));
        s.resolve(|_| Art::Ready(b.clone()), title);
        let new = s.cur.as_ref().unwrap();
        assert!(new.title.as_ref() == "Game g1" && Arc::ptr_eq(&new.image, &b));
        let prev = s.prev.as_ref().unwrap();
        assert!(Arc::ptr_eq(&prev.image, &a));
        assert_eq!(caption(Some(prev.title.clone()), new.title.clone(), 0.49), prev.title);
        assert_eq!(caption(Some(prev.title.clone()), new.title.clone(), 0.5), new.title);
        assert_eq!(caption(None, new.title.clone(), 1.), new.title);
        assert!(caption(None, new.title.clone(), 0.).is_empty());
    }

    #[test]
    fn late_completions_are_ignored_and_missing_art_is_skipped_once() {
        let mut s = Slides { order: keys(4), ..Default::default() };
        s.resolve(|_| Art::Ready(pic()), title);
        s.advance();
        s.resolve(|_| Art::Loading, title);
        s.advance();
        let mut asked = Vec::new();
        s.resolve(
            |k| {
                asked.push(k.clone());
                if k.as_ref() == "g2" {
                    Art::Missing
                } else {
                    Art::Ready(pic())
                }
            },
            title,
        );
        assert_eq!(asked, keys(4)[2..]);
        assert_eq!(s.cur.as_ref().unwrap().title.as_ref(), "Game g3");
        assert_eq!(s.order.len(), 3);
        s.advance();
        s.resolve(|k| if k.as_ref() == "g1" { Art::Ready(pic()) } else { Art::Loading }, title);
        assert_eq!(s.cur.as_ref().unwrap().title.as_ref(), "Game g3");
    }

    #[test]
    fn missing_first_game_wraps_to_the_only_available_pair() {
        let mut s = Slides { order: keys(3), ..Default::default() };
        let a = pic();
        let load = |k: &SharedString| if k.as_ref() == "g1" { Art::Ready(a.clone()) } else { Art::Missing };
        s.resolve(load, title);
        s.advance();
        s.resolve(load, title);
        assert_eq!(s.order.len(), 1);
        assert_eq!(s.at, 0);
        let cur = s.cur.as_ref().unwrap();
        assert_eq!(cur.title.as_ref(), "Game g1");
        assert!(Arc::ptr_eq(&cur.image, &a) && s.prev.is_none());
    }

    #[test]
    fn a_failed_reload_retires_the_playing_key_even_between_ticks() {
        let mut s = Slides { order: keys(3), ..Default::default() };
        s.resolve(|_| Art::Ready(pic()), title);
        let old = s.clip_key().unwrap().clone();
        s.resolve(|k| if *k == old { Art::Missing } else { Art::Loading }, title);
        assert!(s.clip_key().is_none());
        assert_eq!(s.cur.as_ref().unwrap().key, old);
        s.resolve(|_| Art::Ready(pic()), title);
        assert_eq!(s.clip_key().unwrap().as_ref(), "g1");
        assert_eq!(s.cur.as_ref().unwrap().title.as_ref(), "Game g1");
    }

    #[test]
    fn losing_a_clip_keeps_the_committed_pair_and_the_next_slide() {
        let mut idle = Idle {
            mode: IdleMode::Attract,
            slides: Slides { order: keys(2), ..Default::default() },
            _timer: Some(Task::ready(())),
            clips: Some(Clips { _focus: Subscription::new(|| {}), current: Clip::Checking { _task: Task::ready(()) } }),
        };
        let image = pic();
        idle.slides.resolve(|_| Art::Ready(image.clone()), title);
        assert_eq!(idle.clip_key().unwrap().as_ref(), "g0");
        idle.hold_still();
        assert_eq!(idle.mode, IdleMode::Attract);
        assert!(idle._timer.is_some());
        assert!(idle.clip_key().is_none(), "no late completion or second attempt");
        let visible = idle.slides.cur.as_ref().unwrap();
        assert_eq!(visible.title.as_ref(), "Game g0");
        assert!(Arc::ptr_eq(&image, &visible.image));

        idle.advance();
        idle.slides.resolve(|_| Art::Loading, title);
        assert!(idle.clip_key().is_none());
        assert_eq!(idle.slides.cur.as_ref().unwrap().title.as_ref(), "Game g0");
        idle.slides.resolve(|_| Art::Ready(pic()), title);
        assert_eq!(idle.clip_key().unwrap().as_ref(), "g1");
        assert_eq!(idle.slides.cur.as_ref().unwrap().title.as_ref(), "Game g1");
    }

    #[test]
    fn ineligible_clips_leave_one_attempt_for_the_next_tick_even_with_one_picture() {
        let mut idle = Idle {
            mode: IdleMode::Attract,
            slides: Slides { order: keys(1), ..Default::default() },
            _timer: None,
            clips: Some(Clips { _focus: Subscription::new(|| {}), current: Clip::Fresh }),
        };
        idle.hold_still();
        idle.slides.resolve(|_| Art::Ready(pic()), title);
        assert!(idle.clip_key().is_none());
        assert_eq!(idle.slides.cur.as_ref().unwrap().title.as_ref(), "Game g0");
        idle.advance();
        assert_eq!(idle.clip_key().unwrap().as_ref(), "g0");
        idle.clips = None;
        idle.advance();
        assert!(idle.clip_key().is_none(), "advancing cannot turn clips on");
    }

    #[test]
    fn exhausting_the_round_clears_both_layers_and_stops_requests() {
        let mut s = Slides { order: keys(MAX_SLIDES), ..Default::default() };
        s.resolve(|_| Art::Ready(pic()), title);
        s.advance();
        s.resolve(|_| Art::Ready(pic()), title);
        let mut count = 0;
        s.resolve(
            |_| {
                count += 1;
                Art::Missing
            },
            title,
        );
        assert_eq!(count, MAX_SLIDES);
        assert!(s.order.is_empty() && s.cur.is_none() && s.prev.is_none());
        s.advance();
        s.resolve(|_| panic!("retries an exhausted round"), title);
    }

    fn keys(n: usize) -> Vec<SharedString> {
        (0..n).map(|i| SharedString::from(format!("g{i}"))).collect()
    }

    #[test]
    fn shuffling_keeps_every_game_once_and_depends_on_the_seed() {
        let a = shuffled(keys(20), 1);
        let mut sorted = a.clone();
        sorted.sort();
        let mut expected = keys(20);
        expected.sort();
        assert_eq!(sorted, expected);
        assert_ne!(a, shuffled(keys(20), 2));
        assert_eq!(a, shuffled(keys(20), 1));
    }

    #[test]
    fn a_round_is_capped_and_nothing_is_fine() {
        assert_eq!(shuffled(keys(500), 9).len(), MAX_SLIDES);
        assert!(shuffled(Vec::new(), 9).is_empty());
    }
}
