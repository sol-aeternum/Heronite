//! The cover tile every console layout draws, styled by the theme's
//! `tiles` options: shape (portrait cover, wide art, square crop), corners,
//! how the focus shows (ring, glow, lift, underline), badges, the name under
//! it and greyed uninstalled games. The game's categories show as on the
//! desktop's covers (Settings → Appearance → Categories on covers).

use gpui_kit::prelude::*;
use gpui_kit::*;
use heronite_data::appearance::CategoryStyle;
use heronite_data::art::CoverOrigin;
use heronite_data::console_theme::{Badges, FocusStyle, TileShape, TileTitles};
use heronite_data::cover_family::CoverFamily;
use heronite_ext::data_store::ExtCardBadge;
use heronite_ext::manifest::Tone;
use heronite_i18n::tr;
use heronite_images::Variant;

use super::super::adaptive_size;
use super::super::category_badges::{self as cats, CategoryBadge};
use super::super::data::parse_day;
use super::super::focus_left::STAR;
use super::super::CollectionView;
use crate::console::kit::{self, u};
use crate::console::look;
use crate::console::motion;
use crate::icons::Icon;
use crate::theme;
use crate::ui::hui::{cached_snapshot, ext_icon};

/// How much the focused cover grows (each side, share of its size).
const LIFT: f32 = 0.045;

/// Height of the store strip above the art, and of the name bar under it (design px).
const HEADER_H: f32 = 22.;
const BAR_H: f32 = 28.;

/// Games added within this many days wear the "New" badge.
const NEW_DAYS: i64 = 14;

/// Room a tile needs under it for its name (design px), per the theme. The
/// name bar is part of the tile, so it needs none.
pub(crate) fn label_room() -> f32 {
    if matches!(look::theme().tiles.titles, TileTitles::Never | TileTitles::Bar) {
        0.
    } else {
        26.
    }
}

/// Height of the image region of a full tile in design px.
fn tile_art_height(h: f32) -> f32 {
    let t = look::theme();
    h - if t.tiles.header { HEADER_H } else { 0. } - if t.tiles.titles == TileTitles::Bar { BAR_H } else { 0. }
}

/// Whether a game added on `added` ("YYYY-MM-DD...") is still new.
fn is_new(added: &str) -> bool {
    let Some(day) = parse_day(added) else { return false };
    let age = chrono::Local::now().date_naive().signed_duration_since(day).num_days();
    (0..=NEW_DAYS).contains(&age)
}

/// `e` with its top and/or bottom corners rounded by `r`.
fn round<E: Styled>(e: E, top: bool, bottom: bool, r: Pixels) -> E {
    let e = if top { e.rounded_tl(r).rounded_tr(r) } else { e };
    if bottom {
        e.rounded_bl(r).rounded_br(r)
    } else {
        e
    }
}

/// How far the name or logo at the bottom of a cover rises (design px) for
/// the categories drawn there.
pub(super) fn category_lift(style: Option<CategoryStyle>) -> f32 {
    if matches!(style, Some(CategoryStyle::Tags | CategoryStyle::Band)) {
        26.
    } else {
        0.
    }
}

/// The space of a console cover `w` design px wide for its categories,
/// drawn `unit` times bigger (the console's scale, times a layout's zoom).
pub(super) fn category_area(w: f32, unit: f32, window_scale: f32) -> cats::Area {
    cats::Area { w, radius: look::tile_radius(), scale: window_scale, unit, play_room: false }
}

impl CollectionView {
    /// The look's style for the categories and those of `key`, when they
    /// show and the game has any.
    pub(super) fn console_categories(&self, key: &str) -> Option<(CategoryStyle, Vec<CategoryBadge>)> {
        let a = theme::appearance();
        if !a.cover_categories {
            return None;
        }
        let list = self.card_categories(key);
        (!list.is_empty()).then_some((a.category_style, list))
    }

    /// Design size of a cover tile with the theme's shape and size.
    pub(super) fn console_tile_size(&self) -> (f32, f32) {
        let t = look::theme();
        look::tile_size(t.tiles.shape, t.tiles.size, self.cover_aspect)
    }

    /// Reference portrait height for an adaptive row, independent of the
    /// fixed tile shape and desktop's selected cover aspect.
    pub(super) fn console_adaptive_height(&self) -> f32 {
        look::tile_size(TileShape::Portrait, look::theme().tiles.size, 1.5).1
    }

    /// Full dimensions of one box front within the adaptive row's height
    /// and available width. The tile's header and bar keep their normal
    /// thickness; only the art region is scaled by its shape and optional
    /// approximate physical package size.
    pub(super) fn adaptive_tile_size(&self, key: &str, row_h: f32, room: f32) -> (f32, f32) {
        let chrome = -tile_art_height(0.);
        let (ratio, box_area) = self.adaptive_cover_geometry(key);
        adaptive_size::cover_size(ratio, row_h, room, chrome, box_area)
    }

    /// The art of a tile of `shape` for `key`, `w`×`h` design px: the
    /// family the shape draws (`family_art.rs`), with the background or
    /// the cover when that fails to load. `true` with it: the family's own
    /// picture (a wide cover carries the game's name: no logo over it).
    pub(super) fn console_shaped_art(
        &mut self,
        key: &SharedString,
        shape: TileShape,
        w: f32,
        h: f32,
        priority: i32,
        window: &Window,
    ) -> (Option<ImageSource>, bool) {
        let family = shape.family();
        let origin = self.family_origin(key, key, family);
        let (k, sf) = (kit::scale(), window.scale_factor());
        let tall = |this: &mut Self| this.cover(key, w * k, h * k, sf, priority);
        match origin {
            CoverOrigin::Tall => (tall(self), family == CoverFamily::Tall),
            // The sizes each request had before families, so cached art is found.
            CoverOrigin::Background => (self.console_wide_art(key, w, h, priority, window), false),
            CoverOrigin::Own if family == CoverFamily::Tall => (tall(self), true),
            CoverOrigin::Own => {
                let s = k * sf;
                let size = ((w * s).round() as u32, (h * s).round() as u32);
                let pick = self.family_art(key, key, family, size, priority, "cw", false);
                if pick.failed {
                    return (tall(self), false);
                }
                (pick.src, true)
            }
        }
    }

    /// Wide art of `key` cropped to `w`×`h` design px (its cover when it has
    /// none or it fails to load): the background, for the panels that put
    /// the game's logo and facts over it.
    pub(super) fn console_wide_art(&mut self, key: &SharedString, w: f32, h: f32, priority: i32, window: &Window) -> Option<ImageSource> {
        let s = kit::scale() * window.scale_factor();
        let (pw, ph) = ((w * s).round() as u32, (h * s).round() as u32);
        let id: SharedString = format!("cw:{key}:{pw}x{ph}").into();
        if self.stage_chains.get(key).is_some_and(|c| !c.is_empty()) && !self.images.is_failed(&id) {
            let chains = &self.stage_chains;
            return self
                .images
                .get_or_request(&id, || chains.get(key).cloned().unwrap_or_default(), pw, ph, Variant::Cover, priority)
                .map(ImageSource::Render);
        }
        self.cover(key, w * kit::scale(), h * kit::scale(), window.scale_factor(), priority)
    }

    /// A cover tile of the theme's shape. `load`: it is on screen, so its
    /// image is requested (off screen it is an empty box of the same size).
    pub(super) fn console_tile(&mut self, key: &SharedString, w: f32, h: f32, focused: bool, load: bool, window: &Window) -> Div {
        self.console_tile_shaped(key, look::theme().tiles.shape, w, h, focused, load, window)
    }

    pub(super) fn console_tile_shaped(
        &mut self,
        key: &SharedString,
        shape: TileShape,
        w: f32,
        h: f32,
        focused: bool,
        load: bool,
        window: &Window,
    ) -> Div {
        self.console_tile_frame(key, Some(shape), w, h, focused, load, window)
    }

    /// Adaptive cover with the same focus chrome, badges, title and lazy
    /// loading behaviour as fixed tiles. None means its original art is
    /// drawn whole instead of taking the shape family's cropped art.
    pub(super) fn console_adaptive_tile(&mut self, key: &SharedString, w: f32, h: f32, focused: bool, load: bool, window: &Window) -> Div {
        self.console_tile_frame(key, None, w, h, focused, load, window)
    }

    fn console_tile_frame(
        &mut self,
        key: &SharedString,
        shape: Option<TileShape>,
        w: f32,
        h: f32,
        focused: bool,
        load: bool,
        window: &Window,
    ) -> Div {
        if !load && !focused {
            return div().flex_none().w(u(w)).h(u(h));
        }
        let theme = look::theme();
        let priority = if focused { 200 } else { 50 };
        let (has_header, has_bar) = (theme.tiles.header, theme.tiles.titles == TileTitles::Bar);
        // The strip and the bar are part of the tile: the art takes what is left.
        let art_h = tile_art_height(h);
        let (src, own, adaptive, unmeasured) = match shape {
            Some(shape) => {
                let (src, own) = self.console_shaped_art(key, shape, w, art_h, priority, window);
                (src, own, None, false)
            }
            None => {
                let (pick, raster) = self.adaptive_art(key, w, art_h, kit::scale() * window.scale_factor(), priority);
                (pick.src, true, raster, raster.is_none() && !pick.failed)
            }
        };
        // A wide cover of its own already shows the game's name.
        let landscape_art = shape == Some(TileShape::Landscape) && theme.tiles.titles == TileTitles::Never && !own;
        let logo = landscape_art.then(|| self.console_logo(key, w * 0.62, art_h * 0.36, true, window)).flatten();
        let game = self.lib.as_ref().and_then(|l| l.get(key)).cloned();
        let title = game.as_ref().map_or(String::new(), |g| g.title.clone());
        let missing = game.as_ref().is_some_and(|g| !g.installed);
        let running = game.as_ref().and_then(|g| {
            if self.preparing.contains_key(&g.app_name) {
                Some(tr!("Preparing"))
            } else {
                self.playing.contains_key(&g.app_name).then(|| tr!("Playing"))
            }
        });
        let all_badges = theme.tiles.badges == Badges::All;
        let (category_style, categories) = self.console_categories(key).map_or((None, Vec::new()), |(s, c)| (Some(s), c));
        let style = theme.tiles.focus;
        let (wpx, hpx) = (u(w), u(h));
        let art = TileArt {
            // Over the art only: without one the tile shows the name itself.
            wide_title: (landscape_art && logo.is_none() && src.is_some()).then(|| title.clone()),
            src,
            logo,
            contain: shape.is_none(),
            grey: theme.tiles.grey_uninstalled && missing,
            badge: if theme.tiles.badges == Badges::Off { None } else { running },
            favourite: all_badges && game.as_ref().is_some_and(|g| g.favourite),
            new: all_badges && game.as_ref().and_then(|g| self.game_extras.added.get(&g.key)).is_some_and(|d| is_new(d)),
            // What the game is, not a decoration: shown even with badges off.
            copies: self.console_copy_count(key),
            title: title.clone(),
            top_r: !has_header,
            bottom_r: !has_bar,
            width: wpx,
            art_h,
            categories,
            category_style,
            scale: window.scale_factor(),
            // Like the desktop's card badges: from the published data, drawn with the theme's badges.
            ext_badges: if theme.tiles.badges == Badges::Off { Vec::new() } else { cached_snapshot().card_badges(key) },
        };
        let store = has_header.then(|| game.as_ref().map_or(String::new(), |g| g.source_label.to_uppercase()));
        let name_under = match theme.tiles.titles {
            TileTitles::Always => true,
            TileTitles::Focused => focused,
            TileTitles::Never | TileTitles::Bar => false,
        };
        let radius = look::tile_radius();
        let face = move |t: f32| {
            let slot = focus_slot(div().absolute(), style, t, wpx, hpx);
            // An unmeasured cover has no reliable top or sides yet. Mark
            // focus at the known baseline instead of shrinking a slot-sized
            // ring and shadow on arrival. Missing art keeps the normal tile.
            if unmeasured {
                return slot
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(u(12.))
                    .child(
                        div().max_w(relative(1.)).truncate().text_size(u(15.)).text_color(theme::text_primary()).child(art.title.clone()),
                    )
                    .when(style != FocusStyle::Underline && t > 0., |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(relative(0.25))
                                .right(relative(0.25))
                                .bottom_0()
                                .h(u(3.))
                                .rounded_full()
                                .bg(theme::console_focus())
                                .opacity(t.clamp(0., 1.)),
                        )
                    });
            }
            let inner = u((radius - 3.).max(1.));
            // The strip and the bar grow with the tile.
            let scale = 1. + 2. * focus_grow(style) * t;
            let header = store.clone().map(|name| store_strip(name, scale, inner));
            let bar = has_bar.then(|| name_bar(&art.title, missing, scale, inner));
            let paint = move |frame, visible_w| {
                focus_chrome(frame, style, t)
                    .bg(kit::ink(0.07))
                    .flex()
                    .flex_col()
                    .children(header)
                    .child(art.view(inner, visible_w))
                    .children(bar)
            };
            let Some(image) = adaptive else { return paint(slot, w) };

            // Reserve the same space as the original tile. GPUI snaps each
            // edge during layout, so we need the actual art bounds before
            // fitting the image, especially while the tile springs into focus.
            let border = focus_border(style);
            let header_h = if has_header { u(HEADER_H) * scale } else { px(0.) };
            let bar_h = if has_bar { u(BAR_H) * scale } else { px(0.) };
            slot.border(border).pt(header_h).pb(bar_h).child(
                canvas(
                    move |area, window, cx| {
                        let bounds = adaptive_frame_bounds(area, image, border, header_h, bar_h, |v| window.pixel_snap(v));
                        let trim = (area.size.width + window.pixel_snap(border) * 2. - bounds.size.width).max(px(0.));
                        let visible_w = (w - f32::from(trim) / (kit::scale() * scale)).max(1.);
                        let mut frame = paint(div().size_full(), visible_w).into_any_element();
                        frame.prepaint_as_root(bounds.origin, bounds.size.map(AvailableSpace::Definite), window, cx);
                        frame
                    },
                    |_, mut frame, window, cx| frame.paint(window, cx),
                )
                .size_full(),
            )
        };
        let underline = (style == FocusStyle::Underline && focused)
            .then(|| div().absolute().left(wpx * 0.18).right(wpx * 0.18).bottom(-u(9.)).h(u(4.)).rounded_full().bg(theme::console_focus()));
        let label = name_under.then(|| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(hpx + u(if focused { 12. } else { 8. }))
                .truncate()
                .text_size(u(14.))
                .when(focused, |d| d.font_weight(theme::W_BOLD).text_color(theme::text_primary()))
                .when(!focused, |d| d.text_color(theme::text_muted()))
                .child(title)
        });
        // A game in a row and the same one in another never share an animation.
        let id = (key.clone(), shape.map_or(TileShape::ALL.len(), |shape| shape as usize));
        div()
            .flex_none()
            .relative()
            .w(wpx)
            .h(hpx)
            .child(motion::spring(id, div().absolute().inset_0(), motion::LIFT, focused && style != FocusStyle::Underline, move |d, t| {
                d.child(face(t))
            }))
            .children(underline)
            .children(label)
    }
}

/// What the art of a tile shows.
#[derive(Clone)]
struct TileArt {
    src: Option<ImageSource>,
    logo: Option<ImageSource>,
    contain: bool,
    /// The name over the art (a wide tile without a logo).
    wide_title: Option<String>,
    grey: bool,
    /// "Preparing" / "Playing".
    badge: Option<&'static str>,
    favourite: bool,
    new: bool,
    /// How many copies the game has from several stores (the desktop's
    /// "⧉ 2"); shown from 2.
    copies: usize,
    title: String,
    /// Round the art's top / bottom corners (no strip / bar on that side).
    top_r: bool,
    bottom_r: bool,
    width: Pixels,
    /// Design px.
    art_h: f32,
    /// The game's categories and how they show (`None`: off, or none).
    categories: Vec<CategoryBadge>,
    category_style: Option<CategoryStyle>,
    /// The window's scale factor.
    scale: f32,
    /// The badges extensions put on the game (at most three).
    ext_badges: Vec<ExtCardBadge>,
}

/// GPUI centres a contained image on both axes. Keep its scale and horizontal
/// position, but put any spare height above the cover, even as focus grows.
fn adaptive_art_bounds(frame: Bounds<Pixels>, image: Size<DevicePixels>) -> Bounds<Pixels> {
    let mut fitted = ObjectFit::Contain.get_bounds(frame, image);
    fitted.origin.y = frame.bottom() - fitted.size.height;
    fitted
}

/// Fit just once, in the original art area. Match the two edges GPUI
/// would paint, then put the store strip, name bar and border around them.
fn adaptive_frame_bounds(
    area: Bounds<Pixels>,
    image: Size<DevicePixels>,
    border: Pixels,
    header: Pixels,
    bar: Pixels,
    snap: impl Fn(Pixels) -> Pixels,
) -> Bounds<Pixels> {
    let fitted = if area.is_empty() { area } else { adaptive_art_bounds(area, image) };
    Bounds::from_corners(fitted.origin.map(&snap), fitted.bottom_right().map(&snap))
        .extend(Edges { top: snap(header), bottom: snap(bar), ..Edges::default() })
        .dilate(snap(border))
}

impl TileArt {
    /// The art with its badges, its corners `inner` rounded.
    fn view(&self, inner: Pixels, design_w: f32) -> Div {
        let (top_r, bottom_r) = (self.top_r, self.bottom_r);
        let style = self.category_style;
        // The corner styles take the top-right: "New" and the heart move to
        // the top-left, under "Playing".
        let corner_taken = style.is_some_and(cats::takes_top_right);
        // The tags and the strip sit at the bottom: the logo and the name rise.
        let bottom_lift = category_lift(style);
        let inner_design = f32::from(inner) / kit::scale();
        let area = |round_it: bool| cats::Area {
            w: design_w,
            radius: if round_it { inner_design } else { 0. },
            scale: self.scale,
            unit: kit::scale(),
            play_room: false,
        };
        let overlay = style.filter(|s| *s != CategoryStyle::Circles).and_then(|s| {
            let round_it = match s {
                CategoryStyle::Band => bottom_r,
                _ => top_r,
            };
            cats::overlay(s, &self.categories, area(round_it), false)
        });
        let circles = if style == Some(CategoryStyle::Circles) { cats::circles(&self.categories, area(false)) } else { Vec::new() };
        let moved_new = corner_taken && self.new;
        let moved_heart = corner_taken && self.favourite;
        // The copies take the top-right as on the desktop, else join the stack.
        let copies = (self.copies > 1).then_some(self.copies);
        let moved_copies = copies.filter(|_| corner_taken || self.new || self.favourite);
        let stack = (self.badge.is_some() || moved_new || moved_heart || moved_copies.is_some() || !circles.is_empty()).then(|| {
            div()
                .absolute()
                .top(u(8.))
                .left(u(8.))
                .flex()
                .flex_col()
                .items_start()
                .gap(u(6.))
                .children(self.badge.map(|b| kit::badge(b, theme::console_btn_a())))
                .children(moved_copies.map(copies_badge))
                .when(moved_new || moved_heart, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(6.))
                            .when(moved_new, |d| d.child(new_pill()))
                            .when(moved_heart, |d| d.child(heart())),
                    )
                })
                .when(!circles.is_empty(), |d| d.child(div().flex().gap(u(4.)).children(circles)))
        });
        let picture = match self.src.clone() {
            // Adaptive textures are decoded single frames. The frame already
            // has the contained image's bounds, including device pixel snapping.
            Some(ImageSource::Render(image)) if self.contain => {
                let top = if top_r { inner } else { px(0.) };
                let bottom = if bottom_r { inner } else { px(0.) };
                let corners = Corners { top_left: top, top_right: top, bottom_left: bottom, bottom_right: bottom };
                let grey = self.grey;
                canvas(
                    |_, _, _| (),
                    move |frame, _, window, _| {
                        window.paint_image(frame, frame, corners, image, 0, grey).ok();
                    },
                )
                .absolute()
                .inset_0()
                .into_any_element()
            }
            Some(s) => {
                let fit = if self.contain { ObjectFit::Contain } else { ObjectFit::Cover };
                let picture = img(s).size_full().object_fit(fit).grayscale(self.grey);
                // GPUI adds an intrinsic aspect ratio to images without an
                // explicit one. In a flex column that can grow a landscape
                // image beyond its equal-height tile (even with Contain).
                // Pin adaptive art to the frame; ObjectFit still preserves
                // the image's own proportions inside those bounds.
                let picture = if self.contain { picture.absolute().inset_0().aspect_ratio(design_w / self.art_h.max(1.)) } else { picture };
                round(picture, top_r, bottom_r, inner).into_any_element()
            }
            // Without a picture the tile shows the name itself.
            None => round(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .p(u(12.))
                    .overflow_hidden()
                    .bg(linear_gradient(180., linear_color_stop(kit::ink(0.02), 0.), linear_color_stop(kit::ink(0.09), 1.)))
                    .child(
                        div()
                            .w_full()
                            .text_size(u(15.))
                            .line_height(u(19.))
                            .font_weight(theme::W_BOLD)
                            .text_color(theme::text_primary())
                            .line_clamp(4)
                            .text_ellipsis()
                            .child(self.title.clone()),
                    ),
                top_r,
                bottom_r,
                inner,
            )
            .into_any_element(),
        };
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(picture)
            .children(self.logo.clone().map(|l| {
                div()
                    .absolute()
                    .left(u(12.))
                    .bottom(u(10. + bottom_lift))
                    .w(self.width * 0.62)
                    .h(u(self.art_h * 0.36))
                    .child(img(l).size_full().object_fit(ObjectFit::Contain))
            }))
            .children(self.wide_title.clone().map(|name| {
                round(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(linear_gradient(0., linear_color_stop(theme::black_a(0.72), 0.), linear_color_stop(theme::black_a(0.), 0.55)))
                        .flex()
                        .items_end()
                        .p(u(10.))
                        .pb(u(10. + bottom_lift))
                        .child(div().w_full().truncate().text_size(u(14.)).font_weight(theme::W_BOLD).text_color(white()).child(name)),
                    top_r,
                    bottom_r,
                    inner,
                )
            }))
            .children(overlay)
            .children(stack)
            .children((!self.ext_badges.is_empty()).then(|| ext_badge_stack(&self.ext_badges, bottom_lift)))
            .when(self.new && !corner_taken, |d| d.child(new_badge(if top_r { inner } else { px(0.) })))
            .when(self.favourite && !corner_taken, |d| d.child(favourite_badge(self.new)))
            .children(copies.filter(|_| moved_copies.is_none()).map(|n| copies_badge(n).absolute().top(u(8.)).right(u(8.))))
    }
}

/// The colour an extension badge of `tone` is filled with.
fn ext_tone_fill(tone: Tone) -> Rgba {
    match tone {
        Tone::Accent | Tone::Info => theme::accent(),
        Tone::Success => theme::success(),
        Tone::Warning => theme::warning(),
        Tone::Danger => theme::danger(),
        Tone::Muted => theme::console_btn_a(),
    }
}

/// The badges extensions put on a cover, stacked at its bottom-right corner
/// (`lift` clears the categories drawn there).
fn ext_badge_stack(badges: &[ExtCardBadge], lift: f32) -> Div {
    div().absolute().right(u(8.)).bottom(u(8. + lift)).flex().flex_col().items_end().gap(u(4.)).children(badges.iter().map(|b| {
        let fill = ext_tone_fill(b.tone);
        let ink: Hsla = kit::on_fill(fill).into();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(u(4.))
            .px(u(8.))
            .py(u(3.))
            .rounded_full()
            .bg(Hsla::from(fill))
            .text_size(u(12.))
            .font_weight(theme::W_BOLD)
            .text_color(ink)
            .children(b.icon.as_deref().map(|name| crate::ui::icon(ext_icon(name), u(13.), ink)))
            .child(div().max_w(u(110.)).truncate().child(b.text.clone()))
    }))
}

impl CollectionView {
    /// Where the copies badge of `key` goes on a cover a layout draws
    /// itself ([`copies_corner`]): how many copies, and whether a category
    /// style takes the top-right. `None` for a game without copies.
    pub(super) fn console_copies_corner(&self, key: &str) -> Option<(usize, bool)> {
        let n = self.console_copy_count(key);
        (n > 1).then(|| (n, self.console_categories(key).is_some_and(|(style, _)| cats::takes_top_right(style))))
    }
}

/// [`copies_badge`] in a cover's top-right corner, or its top-left when
/// `corner_taken` by a category style.
pub(super) fn copies_corner(at: (usize, bool)) -> Div {
    copies_corner_at(at, kit::scale())
}

/// [`copies_corner`] on a cover drawn `unit` px per design px (a cover that
/// shrinks away from the focus).
pub(super) fn copies_corner_at((n, corner_taken): (usize, bool), unit: f32) -> Div {
    let badge = copies_badge_at(n, unit).absolute().top(px(8. * unit));
    if corner_taken {
        badge.left(px(8. * unit))
    } else {
        badge.right(px(8. * unit))
    }
}

/// The number of copies of a game owned in several stores, with the
/// desktop card's icon.
pub(super) fn copies_badge(copies: usize) -> Div {
    copies_badge_at(copies, kit::scale())
}

fn copies_badge_at(copies: usize, unit: f32) -> Div {
    let v = |d: f32| px(d * unit);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(v(4.))
        .px(v(7.))
        .py(v(3.))
        .rounded(v(6.))
        .bg(theme::black_a(0.62))
        .text_size(v(12.))
        .font_weight(theme::W_BOLD)
        .text_color(theme::white_a(0.9))
        .child(crate::ui::icon(Icon::ContentCopy, v(13.), theme::white_a(0.9)))
        .child(copies.to_string())
}

/// "New", flush with the art's top-right corner (`corner` rounds it).
fn new_badge(corner: Pixels) -> Div {
    div()
        .absolute()
        .top_0()
        .right_0()
        .px(u(8.))
        .py(u(3.))
        .rounded_tr(corner)
        .rounded_bl(u(6.))
        .bg(rgb(0xd6249f))
        .text_size(u(11.))
        .font_weight(theme::W_BOLD)
        .text_color(white())
        .child(tr!("New"))
}

/// "New" as a pill, for the top-left stack (a corner style took its corner).
fn new_pill() -> Div {
    div()
        .px(u(8.))
        .py(u(3.))
        .rounded(u(6.))
        .bg(rgb(0xd6249f))
        .text_size(u(11.))
        .font_weight(theme::W_BOLD)
        .text_color(white())
        .child(tr!("New"))
}

/// The heart on a favourite, under the "New" badge when there is one.
fn favourite_badge(under_new: bool) -> Div {
    heart().absolute().top(u(if under_new { 30. } else { 8. })).right(u(8.))
}

/// The heart's round badge.
fn heart() -> Div {
    div().size(u(24.)).rounded_full().bg(theme::black_a(0.7)).flex().items_center().justify_center().child(crate::ui::icon(
        Icon::Favorite,
        u(14.),
        rgb(STAR),
    ))
}

/// A strip across the tile `h` design px high (before it grows by `scale`).
fn strip(h: f32, scale: f32) -> Div {
    div().flex_none().w_full().h(u(h) * scale).flex().items_center().justify_center().bg(theme::console_sidebar())
}

/// The store above the art (`Tiles::header`).
fn store_strip(name: String, scale: f32, inner: Pixels) -> Div {
    round(strip(HEADER_H, scale), true, false, inner)
        .px(u(6.))
        .text_size(u(11.))
        .font_weight(theme::W_BOLD)
        .text_color(theme::text_primary())
        .child(div().truncate().child(name))
}

/// The name under the art (`TileTitles::Bar`); a download mark when the game is not installed.
fn name_bar(title: &str, missing: bool, scale: f32, inner: Pixels) -> Div {
    round(strip(BAR_H, scale), false, true, inner)
        .relative()
        .px(u(if missing { 24. } else { 8. }))
        .text_size(u(13.))
        .font_weight(theme::W_BOLD)
        .text_color(theme::text_primary())
        .child(div().truncate().child(title.to_string()))
        .when(missing, |d| d.child(div().absolute().right(u(7.)).child(crate::ui::icon(Icon::Download, u(14.), theme::text_muted()))))
}

/// How much a focused tile grows (each side, share of its size) in `style`.
fn focus_grow(style: FocusStyle) -> f32 {
    match style {
        FocusStyle::Lift => 0.07,
        FocusStyle::Underline => 0.,
        _ => LIFT,
    }
}

/// Thickness on each side of the chrome, in logical pixels.
fn focus_border(style: FocusStyle) -> Pixels {
    match style {
        FocusStyle::Ring => px(3.),
        FocusStyle::Glow => px(2.),
        FocusStyle::Lift | FocusStyle::Underline => px(0.),
    }
}

/// Grow an absolute tile out of its `w`×`h` slot at focus phase `t`.
fn focus_slot(d: Div, style: FocusStyle, t: f32, w: Pixels, h: Pixels) -> Div {
    let grow = focus_grow(style);
    let (gx, gy) = (w * (grow * t), h * (grow * t));
    let rise = if style == FocusStyle::Lift { u(10.) * t } else { px(0.) };
    d.top(-gy - rise).bottom(-gy + rise).left(-gx).right(-gx)
}

/// The theme's focus mark at `t` (0 = idle, 1 = focused; more while it springs past).
fn focus_chrome(d: Div, style: FocusStyle, t: f32) -> Div {
    let ring: Hsla = theme::console_focus().into();
    let t1 = t.clamp(0., 1.);
    let d = d.rounded(u(look::tile_radius()));
    match style {
        FocusStyle::Ring => d
            .border(focus_border(style))
            .border_color(Hsla { a: t1, ..ring })
            .when(t > 0.02, |d| d.shadow(kit::shadow(0.6 * t1, 4. + 8. * t, 10. + 20. * t))),
        FocusStyle::Glow => d.border(focus_border(style)).border_color(Hsla { a: t1, ..ring }).when(t > 0.02, |d| {
            d.shadow(vec![BoxShadow {
                color: Hsla { a: 0.55 * t1, ..ring },
                offset: point(px(0.), px(0.)),
                blur_radius: u(30. * t1),
                spread_radius: u(2. * t1),
                inset: false,
            }])
        }),
        FocusStyle::Lift => d.when(t > 0.02, |d| d.shadow(kit::shadow(0.75 * t1, 10. + 16. * t, 18. + 26. * t))),
        FocusStyle::Underline => d,
    }
}

/// A tile body that grows and gets the theme's focus mark when focused.
/// Goes inside a box of `w`×`h` design px (it fills it).
pub(super) fn focus_frame(id: impl Into<ElementId>, focused: bool, w: f32, h: f32, content: Div) -> AnyElement {
    let style = look::theme().tiles.focus;
    let (wpx, hpx) = (u(w), u(h));
    motion::spring(id, div().absolute().inset_0(), motion::LIFT, focused, move |d, t| {
        let bar = (style == FocusStyle::Underline).then(|| {
            div()
                .absolute()
                .left(wpx * 0.18)
                .right(wpx * 0.18)
                .bottom(u(8.))
                .h(u(4.))
                .rounded_full()
                .bg(theme::console_focus())
                .opacity(t.clamp(0., 1.))
        });
        focus_chrome(focus_slot(d, style, t, wpx, hpx), style, t).child(content).children(bar)
    })
}

#[cfg(test)]
mod tests {
    use super::{adaptive_art_bounds, adaptive_frame_bounds, focus_border, FocusStyle, BAR_H, HEADER_H};
    use gpui_kit::{point, px, size, Bounds, DevicePixels, ObjectFit};

    #[test]
    fn adaptive_frame_hugs_art_without_moving_the_baseline() {
        let cases = [
            (200., 300., 600, 900, 0., 0.),        // 2:3 fits exactly
            (200., 300., 600, 800, 0., 100. / 3.), // a 3:4 cover in the default portrait slot
            (200., 300., 600, 1000, 10., 0.),      // a narrower portrait leaves equal space on each side
            (200., 200., 600, 600, 0., 0.),
            (280., 200., 700, 500, 0., 0.),
        ];
        let near = |a: f32, b: f32| assert!((a - b).abs() < 0.001, "{a} vs {b}");
        for (w, h, iw, ih, side, top) in cases {
            let available = size(px(w), px(h));
            let image = size(DevicePixels(iw), DevicePixels(ih));
            let area = Bounds::new(point(px(0.), px(0.)), available);
            let old = adaptive_art_bounds(area, image);
            let new = adaptive_frame_bounds(area, image, px(0.), px(0.), px(0.), std::convert::identity);
            near(f32::from(new.left()), side);
            near(f32::from(new.top()), top);
            for (a, b) in [(old.left(), new.left()), (old.right(), new.right()), (old.top(), new.top()), (old.bottom(), new.bottom())] {
                near(f32::from(a), f32::from(b));
            }
        }
    }

    #[test]
    fn focused_frame_reserves_store_strip_name_bar_and_ring() {
        let border = focus_border(FocusStyle::Ring);
        let (header, bar) = (px(HEADER_H) * 1.09, px(BAR_H) * 1.09);
        let area = Bounds::new(point(border, border + header), size(px(212.), px(293.75)));
        let image = size(DevicePixels(600), DevicePixels(800));
        let frame = adaptive_frame_bounds(area, image, border, header, bar, std::convert::identity);
        assert_eq!((frame.left(), frame.right()), (px(0.), px(218.)));
        assert!((frame.top() - px(11.083_334)).abs() < px(0.001));
        assert!((frame.bottom() - px(325.) * 1.09).abs() < px(0.001));
    }

    #[test]
    fn rounded_frames_preserve_the_original_paint_edges() {
        // GPUI rounds positive half-pixels toward zero. Include the actual
        // focused art areas of the 4K and 1080p portrait fixtures.
        let snap = |v: gpui_kit::Pixels| px((f32::from(v) - 0.5).ceil());
        let border = focus_border(FocusStyle::Ring);
        for (x, y, w, h, iw, ih, left, top, right, bottom) in [
            (81., 387., 322., 484., 600, 800, 81., 442., 403., 871.),
            (294., 262., 214., 326., 600, 1000, 303., 262., 499., 588.),
            (63., 425., 101., 100., 100, 100, 63., 425., 163., 525.), // half-pixel margins
        ] {
            let area = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
            let image = size(DevicePixels(iw), DevicePixels(ih));
            let frame = adaptive_frame_bounds(area, image, border, px(0.), px(0.), snap);
            let painted = frame.inset(border);
            assert_eq!(painted.origin, point(px(left), px(top)));
            assert_eq!(painted.bottom_right(), point(px(right), px(bottom)));
        }
    }

    #[test]
    fn adaptive_art_keeps_the_contained_size_on_the_row_baseline() {
        // Two resolutions of the same PS1 scan, matching and mismatched
        // frames, and a tall cover that needs horizontal centring.
        for (w, h, iw, ih) in [
            (200., 200., 142, 125),
            (200., 200., 1136, 1000),
            (188., 188., 500, 500),
            (266., 189., 760, 508),
            (196., 298., 400, 600),
            (200., 200., 400, 600),
        ] {
            let frame = Bounds::new(point(px(23.), px(574. - h)), size(px(w), px(h)));
            let image = size(DevicePixels(iw), DevicePixels(ih));
            let centred = ObjectFit::Contain.get_bounds(frame, image);
            let fitted = adaptive_art_bounds(frame, image);
            assert_eq!(fitted.size, centred.size);
            assert_eq!(fitted.left(), centred.left());
            assert!((fitted.bottom() - frame.bottom()).abs() < px(0.001), "{iw}×{ih} in {w}×{h}");
        }
    }
}
