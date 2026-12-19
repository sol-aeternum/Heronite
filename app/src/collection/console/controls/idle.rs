use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::*;
use heronite_data::console_theme::{Idle as IdleMode, IdleGames, IdleLayout};
use heronite_images::Variant;

use super::super::super::CollectionView;
use super::super::backdrop::{backdrop_id, backdrop_size};
use crate::console::kit::{self, u};
use crate::console::{look, motion, themes};
use crate::theme;

mod showcase;
use showcase::Showcase;

/// The zoom moves a few pixels a second (under half a pixel a frame at 15):
/// as smooth as at 60, for a quarter of the work over the hours a screen
/// saver can stay up.
const SLIDE_FPS: f32 = 15.;
const MAX_SLIDES: usize = 60;

pub(super) struct Idle {
    mode: IdleMode,
    layout: IdleLayout,
    slides: Slides,
    slide: Duration,
    _timer: Option<Task<()>>,
}

#[derive(Default)]
struct Slides {
    /// A shuffled queue. The requested game can still be loading.
    order: Vec<SharedString>,
    at: usize,
    /// A turn advances even with a single picture. Only a ready picture
    /// takes the new corner, so a delayed load cannot move the old clock.
    turn: usize,
    cur: Option<Slide>,
    prev: Option<Slide>,
}

#[derive(Clone)]
struct Slide {
    key: SharedString,
    title: SharedString,
    image: Arc<RenderImage>,
    turn: usize,
    /// The outgoing picture freezes at its last drawn scale, not the
    /// unzoomed size, when the next picture starts fading over it.
    zoom: Rc<Cell<f32>>,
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
            self.turn = self.turn.wrapping_add(1);
        }
    }

    /// While a backdrop loads, the requested key is itself the next slide.
    /// Never look past it, or prefetch before the first picture commits.
    fn next_showcase_key(&self, available: impl Fn(&SharedString) -> bool) -> Option<&SharedString> {
        let current = &self.cur.as_ref()?.key;
        let requested = self.order.get(self.at)?;
        if requested != current {
            return available(requested).then_some(requested);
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
                        current.turn = self.turn;
                    } else {
                        self.prev = self.cur.take();
                        self.cur = Some(Slide {
                            key: key.clone(),
                            title: title(key),
                            image,
                            turn: self.turn,
                            zoom: Rc::default(),
                            showcase: None,
                        });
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

/// The corner of the clock on turn `turns`, `(top, right)`: it goes round
/// the screen, so nothing stays lit in one place on an OLED screen.
fn clock_corner(turns: usize) -> (bool, bool) {
    match turns % 4 {
        0 => (false, false),
        1 => (true, true),
        2 => (false, true),
        _ => (true, false),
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
        let (games, slide) = themes::read(&self.app_paths, |p| (p.idle_games, p.idle_slide()));
        let order = if mode == IdleMode::Attract { self.idle_order(games) } else { Vec::new() };
        let mode = if order.is_empty() { IdleMode::Dim } else { mode };
        let timer = cx.spawn(async move |this, cx| {
            // Dim has nothing to advance.
            if mode == IdleMode::Dim {
                return;
            }
            loop {
                cx.background_executor().timer(slide).await;
                if this.update(cx, |this, cx| this.next_slide(cx)).is_err() {
                    break;
                }
            }
        });
        let slides = Slides { order, ..Default::default() };
        self.console.controls.idle = Some(Idle { mode, layout, slides, slide, _timer: Some(timer) });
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

    /// The games of `games` that have art, shuffled.
    fn idle_order(&self, games: IdleGames) -> Vec<SharedString> {
        let mut keys: Vec<SharedString> = self
            .console_games(games.as_str())
            .iter()
            .map(|g| SharedString::from(g.key.clone()))
            .filter(|k| self.art.has_stage(k))
            .collect();
        keys.sort();
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(7, |d| d.as_nanos() as u64);
        shuffled(keys, seed)
    }

    fn next_slide(&mut self, cx: &mut Context<Self>) {
        let Some(idle) = self.console.controls.idle.as_mut() else { return };
        idle.slides.advance();
        cx.notify();
    }

    fn prepare_idle_art(&mut self, window: &Window) {
        let Some(idle) = self.console.controls.idle.as_mut().filter(|i| i.mode == IdleMode::Attract) else { return };
        let (pw, ph) = backdrop_size(window);
        let art = &self.art;
        let lib = self.lib.as_ref();
        idle.slides.resolve(
            |key| {
                let id = backdrop_id(Some(key), "art", (pw, ph), 0.);
                match self.images.get_or_request(&id, || art.stage(key), pw, ph, Variant::Stage { blur_px: 0., saturation: 1. }, 1000) {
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
                    .next_showcase_key(|k| art.has_stage(k) && !self.images.is_failed(&backdrop_id(Some(k), "art", (pw, ph), 0.)))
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
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.console_pointer_used(cx)))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| this.console_pointer_moved(e.position, cx)));
        let layer = match mode {
            IdleMode::Attract => layer.child(Self::slide(idle, window)),
            _ => layer,
        };
        Some(motion::fade_in("console-idle", layer, 1400))
    }

    /// One fade drives both the image and its caption. Only Classic changes corners.
    fn slide(idle: &Idle, window: &Window) -> AnyElement {
        let slides = &idle.slides;
        let slide = idle.slide;
        let Some(Slide { key, title, image, turn, zoom, showcase }) = slides.cur.clone() else {
            return match idle.layout {
                IdleLayout::Classic => Self::idle_clock(SharedString::default(), 0).into_any_element(),
                IdleLayout::Showcase => Showcase::default().into_any_element(),
            };
        };
        let size = crate::ui::content_size(window);
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        let picture = move |i: Arc<RenderImage>, t: f32| {
            img(ImageSource::Render(i))
                .absolute()
                .object_fit(ObjectFit::Cover)
                .left(px(-w * 0.03 * t))
                .top(px(-h * 0.03 * t))
                .w(px(w * (1. + 0.06 * t)))
                .h(px(h * (1. + 0.06 * t)))
        };
        let drift = move |i: Arc<RenderImage>, tag: SharedString| -> AnyElement {
            if !motion::on() || motion::reduced() {
                return picture(i, 0.).into_any_element();
            }
            // Grows 6% over the slide, from the centre.
            let scale = zoom.clone();
            div()
                .absolute()
                .inset_0()
                .with_animation(tag, Animation::new(slide + Duration::from_secs(2)).with_max_fps(SLIDE_FPS), move |el, t| {
                    scale.set(t);
                    el.child(picture(i.clone(), t))
                })
                .into_any_element()
        };
        let previous = slides.prev.as_ref().map(|s| (s.title.clone(), s.turn));
        let previous_showcase = slides.prev.as_ref().and_then(|s| s.showcase.clone());
        let base =
            div().absolute().inset_0().overflow_hidden().children(slides.prev.as_ref().map(|s| picture(s.image.clone(), s.zoom.get())));
        let tag = SharedString::from(format!("idle-slide-{key}"));
        let draw = move |layer: Div, opacity: f32| {
            let foreground = div().absolute().inset_0().child(drift(image.clone(), tag.clone()));
            let (label, shown) = caption(previous.clone(), (title.clone(), turn), opacity);
            let top = showcase.is_none() && clock_corner(shown).0;
            let layer = layer.child(foreground.opacity(opacity)).child(div().absolute().inset_0().bg(linear_gradient(
                if top { 180. } else { 0. },
                linear_color_stop(theme::black_a(0.8), 0.),
                linear_color_stop(theme::black_a(0.), 0.5),
            )));
            match &showcase {
                Some(current) => layer.child(caption(previous_showcase.clone(), current.clone(), opacity)),
                None => layer.child(Self::idle_clock(label, shown)),
            }
        };
        if !motion::on() {
            return draw(base, 1.).into_any_element();
        }
        let fade = Animation::new(Duration::from_millis(1600)).with_easing(ease_out_quint());
        base.with_animation(SharedString::from(format!("idle-fade-{key}")), fade, draw).into_any_element()
    }

    /// The clock (as the theme sets it) and the game on screen, in the
    /// corner of its turn ([`clock_corner`]).
    fn idle_clock(title: SharedString, shown: usize) -> Div {
        let (top, right) = clock_corner(shown);
        let block = div().absolute().flex().flex_col().gap(u(4.)).when(right, |d| d.items_end());
        let block = if top { block.top(u(56.)) } else { block.bottom(u(56.)) };
        let block = if right { block.right(u(64.)) } else { block.left(u(64.)) };
        block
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
    use super::{caption, clock_corner, shuffled, Art, Slides, MAX_SLIDES};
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
        assert_eq!(slides.next_showcase_key(|key| key != &games[1]), None, "do not warm a removed or failed pending stage");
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

    #[test]
    fn classic_moves_with_the_committed_picture_even_for_one_game() {
        let mut s = Slides { order: keys(1), ..Default::default() };
        let image = pic();
        s.resolve(|_| Art::Ready(image.clone()), title);
        for (turn, corner) in [(false, false), (true, true), (false, true), (true, false), (false, false)].into_iter().enumerate() {
            let current = s.cur.as_ref().unwrap();
            assert_eq!(clock_corner(current.turn), corner);
            assert!(s.prev.is_none() && Arc::ptr_eq(&current.image, &image));
            s.advance();
            s.resolve(|_| Art::Loading, title);
            assert_eq!(s.cur.as_ref().unwrap().turn, turn, "hold the old corner until ready");
            s.resolve(|_| Art::Ready(image.clone()), title);
        }
    }

    #[test]
    fn outgoing_zoom_and_caption_stay_together_until_the_new_picture_dominates() {
        let mut s = Slides { order: keys(2), ..Default::default() };
        s.resolve(|_| Art::Ready(pic()), title);
        let drawn = s.cur.clone().unwrap();
        drawn.zoom.set(0.87);
        s.advance();
        s.resolve(|_| Art::Ready(pic()), title);
        let old = s.prev.as_ref().unwrap();
        let new = s.cur.as_ref().unwrap();
        assert_eq!((old.zoom.get(), new.zoom.get()), (0.87, 0.));
        let at = |opacity| caption(Some((old.title.clone(), old.turn)), (new.title.clone(), new.turn), opacity);
        assert_eq!(at(0.49), (drawn.title, 0));
        assert_eq!(at(0.5), (new.title.clone(), 1));
    }

    #[test]
    fn a_large_library_shuffles_a_bounded_unique_round() {
        let games = keys(10_000);
        let round = shuffled(games.clone(), 42);
        assert_eq!(round.len(), MAX_SLIDES);
        assert_eq!(round.iter().collect::<std::collections::HashSet<_>>().len(), MAX_SLIDES);
        assert_ne!(round, shuffled(games, 44));
        assert!(shuffled(Vec::new(), 0).is_empty());
    }

    fn keys(n: usize) -> Vec<SharedString> {
        (0..n).map(|i| SharedString::from(format!("g{i}"))).collect()
    }
}
