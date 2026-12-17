use std::sync::Arc;
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::*;
use heronite_data::console_theme::{Idle as IdleMode, IdleLayout};
use heronite_images::Variant;

use super::super::super::CollectionView;
use super::super::backdrop::{backdrop_id, backdrop_size};
use crate::console::kit::{self, u};
use crate::console::{look, motion};
use crate::theme;

mod showcase;
use showcase::Showcase;

/// Quiet time before the idle screen shows.
pub(super) const IDLE_AFTER: Duration = Duration::from_secs(5 * 60);
const SLIDE_SECS: u64 = 14;
const SLIDE_FPS: f32 = 60.;
const MAX_SLIDES: usize = 60;

pub(super) struct Idle {
    mode: IdleMode,
    layout: IdleLayout,
    slides: Slides,
    _timer: Option<Task<()>>,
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
    // Moves into prev with the picture. Never reload the outgoing caption.
    showcase: Option<Showcase>,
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

    /// While a backdrop loads, the requested key is itself the next slide.
    /// Never look past it, or prefetch before the first picture commits.
    fn next_showcase_key(&self, available: impl Fn(&SharedString) -> bool) -> Option<&SharedString> {
        let current = &self.cur.as_ref()?.key;
        let requested = self.order.get(self.at)?;
        if requested != current {
            return Some(requested);
        }
        // Skip known misses without fetching any backdrops or changing the queue.
        (1..self.order.len()).map(|offset| &self.order[(self.at + offset) % self.order.len()]).find(|key| available(key))
    }

    /// A logo (plain or composite) can arrive after the slide changed.
    /// Never update the held, outgoing caption or the next queued game.
    fn update_showcase(&mut self, key: &SharedString, logo: Option<ImageSource>, make: impl FnOnce(SharedString) -> Showcase) {
        if let Some(slide) = self.cur.as_mut().filter(|s| &s.key == key) {
            let caption = slide.showcase.get_or_insert_with(|| make(slide.title.clone()));
            caption.logo = logo;
        }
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
                        self.cur = Some(Slide { key: key.clone(), title: title(key), image, showcase: None });
                    }
                    return;
                }
            }
        }
        self.cur = None;
        self.prev = None;
    }
}

/// The title follows the dominant picture through the existing cross-fade.
fn caption<T: Default>(previous: Option<T>, current: T, opacity: f32) -> T {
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
    /// Shows the idle screen of `mode` (Attract falls back to Dim without art).
    pub(super) fn start_idle(&mut self, mode: IdleMode, layout: IdleLayout, cx: &mut Context<Self>) {
        if mode == IdleMode::Off || self.console.controls.idle.is_some() {
            return;
        }
        let mut keys: Vec<SharedString> = self.stage_chains.iter().filter(|(_, c)| !c.is_empty()).map(|(k, _)| k.clone()).collect();
        keys.sort();
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(7, |d| d.as_nanos() as u64);
        let order = if mode == IdleMode::Attract { shuffled(keys, seed) } else { Vec::new() };
        let mode = if order.is_empty() { IdleMode::Dim } else { mode };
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
        self.console.controls.idle = Some(Idle { mode, layout, slides, _timer: Some(timer) });
        cx.notify();
    }

    /// Cancel on input: the next idle tick can reshuffle before the next draw.
    pub(super) fn wake_idle(&mut self, cx: &mut Context<Self>) -> bool {
        if self.console.controls.idle.take().is_none() {
            return false;
        }
        self.images.keep_physical_preload(None, None);
        cx.notify();
        true
    }

    fn next_slide(&mut self, cx: &mut Context<Self>) {
        let Some(idle) = self.console.controls.idle.as_mut() else { return };
        idle.slides.advance();
        cx.notify();
    }

    fn prepare_idle_art(&mut self, window: &Window) {
        let Some(idle) = self.console.controls.idle.as_mut().filter(|i| i.mode == IdleMode::Attract) else { return };
        let (pw, ph) = backdrop_size(window);
        let chains = &self.stage_chains;
        let lib = self.lib.as_ref();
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
        if idle.slides.order.is_empty() {
            idle.mode = IdleMode::Dim;
            idle._timer = None;
        }
        if idle.layout == IdleLayout::Showcase {
            let Some(current) = idle.slides.cur.as_ref() else {
                self.images.keep_physical_preload(None, None);
                return;
            };
            let key = current.key.clone();
            let next = if self.console.media.enabled() {
                idle.slides
                    .next_showcase_key(|k| {
                        chains.get(k).is_some_and(|c| !c.is_empty()) && !self.images.is_failed(&backdrop_id(Some(k), "art", (pw, ph), 0.))
                    })
                    .cloned()
            } else {
                None
            };
            let logo = self.showcase_logo(&key, next.as_ref(), Showcase::size(), window);
            if let Some(idle) = self.console.controls.idle.as_mut() {
                idle.slides.update_showcase(&key, logo, |title| {
                    let game = self.lib.as_ref().and_then(|l| l.get(&key)).map(AsRef::as_ref);
                    let organize = heronite_data::organize::Organize { extras: Some(&self.game_extras), ..Default::default() };
                    Showcase::new(title, game, game.and_then(|g| organize.copy_system(g)))
                });
            }
        }
    }

    /// The idle layer, drawn over everything while it shows.
    pub(in super::super) fn render_idle(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.prepare_idle_art(window);
        let idle = self.console.controls.idle.as_ref()?;
        let mode = idle.mode;
        let layer = div()
            .id("console-idle")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme::black_a(if mode == IdleMode::Dim { 0.92 } else { 1. }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.wake_idle(cx);
                }),
            );
        let layer = match mode {
            IdleMode::Attract => layer.child(Self::slide(idle, window)),
            _ => layer,
        };
        Some(motion::fade_in("console-idle", layer, 1400))
    }

    /// One animation drives both the image and its caption. The clock stays put.
    fn slide(idle: &Idle, window: &Window) -> AnyElement {
        let slides = &idle.slides;
        let Some(Slide { key, title, image, showcase }) = slides.cur.clone() else {
            return match idle.layout {
                IdleLayout::Classic => Self::idle_clock(SharedString::default()).into_any_element(),
                IdleLayout::Showcase => Showcase::default().into_any_element(),
            };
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
        let previous_showcase = slides.prev.as_ref().and_then(|s| s.showcase.clone());
        let base = div().absolute().inset_0().overflow_hidden().children(slides.prev.as_ref().map(|s| still(s.image.clone())));
        let tag = SharedString::from(format!("idle-slide-{key}"));
        let draw = move |layer: Div, opacity: f32| {
            let foreground = div().absolute().inset_0().child(drift(image.clone(), tag.clone()));
            let layer = layer.child(foreground.opacity(opacity)).child(div().absolute().inset_0().bg(linear_gradient(
                0.,
                linear_color_stop(theme::black_a(0.8), 0.),
                linear_color_stop(theme::black_a(0.), 0.5),
            )));
            match &showcase {
                Some(current) => layer.child(caption(previous_showcase.clone(), current.clone(), opacity)),
                None => layer.child(Self::idle_clock(caption(previous.clone(), title.clone(), opacity))),
            }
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
    use super::{caption, Art, Slides, MAX_SLIDES};
    use gpui_kit::{RenderImage, SharedString};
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
    fn showcase_warms_only_the_successor_even_while_the_next_backdrop_loads() {
        let games = keys(4);
        let mut slides = Slides { order: games.clone(), ..Default::default() };
        assert_eq!(slides.next_showcase_key(|_| true), None);
        slides.resolve(|_| Art::Ready(pic()), title);
        assert_eq!(slides.next_showcase_key(|_| true), Some(&games[1]));
        assert_eq!(slides.next_showcase_key(|key| key != &games[1]), Some(&games[2]));
        assert_eq!(slides.next_showcase_key(|_| false), None);
        slides.advance();
        slides.resolve(|_| Art::Loading, title);
        assert_eq!(slides.next_showcase_key(|_| true), Some(&games[1]));
        slides.resolve(|key| if key == &games[1] { Art::Missing } else { Art::Loading }, title);
        assert_eq!(slides.next_showcase_key(|_| true), Some(&games[2]));
        slides.resolve(|_| Art::Ready(pic()), title);
        assert_eq!(slides.next_showcase_key(|_| true), Some(&games[3]));
        slides.advance();
        slides.resolve(|_| Art::Ready(pic()), title);
        assert_eq!(slides.next_showcase_key(|_| true), Some(&games[0]));
    }

    #[test]
    fn showcase_tracks_only_committed_slides_and_holds_one_outgoing_logo() {
        use super::Showcase;
        use gpui_kit::ImageSource;
        let games = keys(3);
        let mut s = Slides { order: games.clone(), ..Default::default() };
        let info = |name| Showcase::new(name, None, None);
        let logo = pic();
        s.update_showcase(&games[0], None, |_| panic!("no committed art"));
        s.resolve(|_| Art::Ready(pic()), title);
        s.update_showcase(&games[0], None, info);
        s.advance();
        s.resolve(|_| Art::Loading, title);
        s.update_showcase(&games[1], None, |_| panic!("art still loading"));
        s.update_showcase(&games[0], Some(ImageSource::Render(logo.clone())), |_| panic!("rebuilt metadata"));
        assert!(s.cur.as_ref().unwrap().showcase.as_ref().unwrap().logo.is_some());
        s.advance();
        s.resolve(|_| Art::Ready(pic()), title);
        s.update_showcase(&games[1], Some(ImageSource::Render(pic())), |_| panic!("obsolete slide"));
        s.update_showcase(&games[0], None, |_| panic!("outgoing slide"));
        assert!(s.cur.as_ref().unwrap().showcase.is_none());
        s.update_showcase(&games[2], None, info);
        let incoming = s.cur.as_ref().unwrap().showcase.clone().unwrap();
        let outgoing = s.prev.as_ref().unwrap().showcase.clone();
        assert!(
            matches!(caption(outgoing.clone(), incoming.clone(), 0.49).logo, Some(ImageSource::Render(ref p)) if Arc::ptr_eq(p, &logo))
        );
        assert!(caption(outgoing, incoming, 0.5).logo.is_none());
        s.resolve(|_| Art::Ready(pic()), title);
        assert_eq!(Arc::strong_count(&logo), 2, "same-key resize keeps the outgoing layer");
        s.advance();
        s.resolve(|_| Art::Ready(pic()), title);
        assert_eq!(Arc::strong_count(&logo), 1);
        assert!(s.cur.as_ref().unwrap().showcase.is_none(), "a repeated key starts fresh");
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
        assert_eq!(s.next_showcase_key(|_| true), None);
        assert_eq!(s.at, 0);
        let cur = s.cur.as_ref().unwrap();
        assert_eq!(cur.title.as_ref(), "Game g1");
        assert!(Arc::ptr_eq(&cur.image, &a) && s.prev.is_none());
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
        assert_eq!(s.next_showcase_key(|_| true), None);
        s.advance();
        s.resolve(|_| panic!("retries an exhausted round"), title);
    }

    fn keys(n: usize) -> Vec<SharedString> {
        (0..n).map(|i| SharedString::from(format!("g{i}"))).collect()
    }
}
