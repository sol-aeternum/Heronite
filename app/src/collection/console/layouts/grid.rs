//! Grid: every game of the tab in a cover grid, with Show / Sort / Status /
//! Category / Search filters on top, and the Store, System and Genre picked
//! in one chip while there are some (↑ from the first row; Y opens them all
//! in the Filters panel, `super::super::filters`). Its filters are
//! console-only state: they never change the desktop Collection's filters.
//! Show, Sort and Favourites outlast console mode (`Filters::keep_in`).

mod packing;

use std::rc::Rc;
use std::sync::{Arc, Weak};

use gpui_kit::prelude::*;
use gpui_kit::*;
use heronite_data::categories::{Categories, UNCATEGORIZED};
use heronite_data::console_theme::{GridPanel, GridPanelArt, KeptFilters, TabSpec, TileShape, TileTitles, SORT_SERIES_RELEASE};
use heronite_data::{CollectionGame, Library};
use heronite_i18n::{n_, tr};

use self::packing::PackedRows;
use super::super::super::CollectionView;
use super::super::choices::Pick;
use super::super::hero::{clip, HeroSize};
use super::super::tile::label_room;
use crate::collection::data::played_ago;
use crate::collection::view_filters::category_label;
use crate::console::kit::{self, u};
use crate::console::look;
use crate::console::motion::{self, Axis, Glide, Goal};
use crate::console::{Btn, Hint, Pad};
use crate::icons::Icon;
use crate::theme;

pub(crate) const GAP: f32 = 18.;
pub(crate) const SIDE: f32 = 46.;
pub(crate) const PAD: f32 = 10.;

pub(crate) struct Nav {
    /// Focused filter chip (`None` = the grid has the focus).
    pub toolbar: Option<usize>,
    pub index: usize,
    pub filters: Filters,
    pub scroll: Glide,
    pub reveal: bool,
    /// The filters changed: back to the top at once.
    pub restart: bool,
    pub cols: usize,
    // The last rendered geometry, even if input requested a fresher plan between frames.
    adaptive_cache: Option<Rc<AdaptiveGeometry>>,
    aim: Option<(usize, f32)>,
}

impl Default for Nav {
    fn default() -> Self {
        Self {
            toolbar: None,
            index: 0,
            filters: Filters::default(),
            scroll: Glide::new(Axis::Y),
            reveal: false,
            restart: false,
            cols: 6,
            aim: None,
            adaptive_cache: None,
        }
    }
}

/// Every adaptive row has the same maximum height, including the space for
/// focus lift and title labels. Individual covers are sized in proportion
/// to their shape, bottom-aligned, and packed by actual width in the current
/// filtered, sorted key order.
struct AdaptiveGeometry {
    packed: PackedRows,
    row_h: f32,
    gap: f32,
    line_h: f32,
    pad_y: f32,
    keys: Vec<SharedString>,
    key: GeometryKey,
}

struct GeometryKey {
    library: Weak<Library>,
    revision: u64,
    room: f32,
    row_h: f32,
    header: bool,
    titles: TileTitles,
    scale: f32,
    viewport: f32,
}

impl GeometryKey {
    fn matches(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.library, &other.library) && self.revision == other.revision && self.same_space(other)
    }

    fn same_space(&self, other: &Self) -> bool {
        self.room == other.room
            && self.scale == other.scale
            && self.viewport == other.viewport
            && self.row_h == other.row_h
            && self.header == other.header
            && self.titles == other.titles
    }
}

const TAIL: f32 = 24.;

impl AdaptiveGeometry {
    /// Shift in scroll pixels before layout. The old handle still describes the previous content height.
    fn anchored_offset(&self, old: &Self, focus: usize, offset: f32, view: f32, pitch: f32, bottom: f32) -> Option<f32> {
        if !self.key.same_space(&old.key) || self.keys != old.keys {
            return None;
        }
        let row = old.packed.tile(focus)?.row;
        let anchor = if (row + 1) as f32 * pitch > offset && (row as f32) * pitch < offset + view {
            focus
        } else {
            // During a long glide the selected game may be several screens away.
            let first = (offset / pitch).floor().max(0.) as usize;
            old.packed.row(first.min(old.packed.row_count() - 1)).start
        };
        let shift = (self.packed.tile(anchor)?.row as f32 - old.packed.tile(anchor)?.row as f32) * pitch;
        let max = (self.packed.row_count() as f32 * pitch + bottom - view).max(0.);
        Some((offset + shift).clamp(0., max))
    }
}

impl Nav {
    fn layout_adaptive(&mut self, geo: &Rc<AdaptiveGeometry>, restarted: bool) {
        let previous = self.adaptive_cache.replace(geo.clone());
        if restarted || geo.keys.is_empty() {
            self.aim = None;
            self.reveal = false;
            self.scroll.reset();
            return;
        }
        let Some(tile) = geo.packed.tile(self.index) else { return };
        let goal =
            Goal::RevealRange { start: tile.row as f32 * geo.line_h, end: (tile.row + 1) as f32 * geo.line_h, margin: geo.row_h * 0.35 };
        let handle = self.scroll.handle();
        let pitch = f32::from(u(geo.line_h));
        let offset = -f32::from(handle.offset().y);
        if !previous.as_ref().is_some_and(|old| Rc::ptr_eq(old, geo)) {
            let measured = f32::from(handle.bounds().size.height);
            let view = if measured > 0. { measured } else { geo.key.viewport };
            if let Some(at) = previous.as_ref().and_then(|old| geo.anchored_offset(old, self.index, offset, view, pitch, u(TAIL).into())) {
                self.scroll.repack(at, goal);
            } else {
                self.aim = None;
                if self.toolbar.is_none() {
                    self.scroll.jump(goal);
                    self.reveal = false;
                    return;
                }
            }
        }
        if std::mem::take(&mut self.reveal) {
            // Avoid visiting every intermediate row during a long letter jump.
            let current = (-f32::from(handle.offset().y) / pitch).max(0.) as usize;
            if tile.row.abs_diff(current) > 10 || motion::reduced() {
                self.scroll.jump(goal);
            } else {
                self.scroll.go(goal);
            }
        }
    }
}

/// What a Grid shows (its chips and the Filters panel edit it).
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Filters {
    /// Index in [`SHOW`].
    pub show: usize,
    /// Only the favourites (on top of `show`).
    pub favourites: bool,
    /// Index in [`SORT`].
    pub sort: usize,
    /// 0 = any, else the library's status `status - 1`.
    pub status: usize,
    /// Index in [`category_options`].
    pub category: usize,
    /// 0 = any, else the smart category `group - 1` (`CollectionView::smart_groups`).
    pub group: usize,
    pub store: Option<String>,
    pub system: Option<String>,
    pub genre: Option<String>,
}

impl Filters {
    pub(crate) fn category_pick(&self, category_n: usize) -> usize {
        if self.group > 0 {
            category_n + self.group - 1
        } else {
            self.category
        }
    }

    /// Sets the Category choice to `pick` (see [`category_pick`](Self::category_pick)).
    pub(crate) fn set_category_pick(&mut self, pick: usize, category_n: usize) {
        if pick < category_n {
            (self.category, self.group) = (pick, 0);
        } else {
            (self.category, self.group) = (0, pick - category_n + 1);
        }
    }

    /// Puts the part kept for the next time console mode starts in `k`.
    pub(crate) fn keep_in(&self, k: &mut KeptFilters) {
        (k.show, k.sort, k.favourites) = (self.show, self.sort, self.favourites);
    }

    pub(crate) fn from_kept(k: KeptFilters) -> Self {
        let pick = |v: usize, n: usize| if v < n { v } else { 0 };
        Self { show: pick(k.show, SHOW.len()), sort: pick(k.sort, SORT.len()), favourites: k.favourites, ..Self::default() }
    }
}

impl Default for Filters {
    /// Every game, the one played last first.
    fn default() -> Self {
        Self {
            show: 0,
            favourites: false,
            sort: heronite_data::console_theme::SORT_LAST_PLAYED,
            status: 0,
            category: 0,
            group: 0,
            store: None,
            system: None,
            genre: None,
        }
    }
}

pub(crate) const SHOW: [&str; 3] = [n_!("All games"), n_!("Installed"), n_!("Not installed")];
/// The orders of `Filters::sort`, in persisted index order.
pub(crate) const SORT: [&str; 5] =
    [n_!("A\u{2013}Z"), n_!("Last played"), n_!("Most played"), n_!("Recently added"), n_!("Series A–Z, then release date")];
/// The steps of the Show chip (`show`, `favourites`): all, installed,
/// favourites, not installed.
const SHOW_STEPS: [(usize, bool); 4] = [(0, false), (1, false), (0, true), (2, false)];
/// A chip of the filter bar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Chip {
    Show,
    Sort,
    Status,
    Category,
    More,
    Search,
}

impl Chip {
    /// The chips of the bar over `f`.
    fn all(f: &Filters) -> Vec<Chip> {
        let mut v = vec![Chip::Show, Chip::Sort, Chip::Status, Chip::Category];
        if f.store.is_some() || f.system.is_some() || f.genre.is_some() {
            v.push(Chip::More);
        }
        v.push(Chip::Search);
        v
    }
}

pub(crate) fn category_options(cats: &Categories) -> Vec<Option<String>> {
    let mut v = vec![None];
    if !cats.is_empty() {
        v.extend(cats.names().map(|n| Some(n.to_string())));
        v.push(Some(UNCATEGORIZED.to_string()));
    }
    v
}

pub(crate) fn status_options(lib: &Library) -> Vec<SharedString> {
    std::iter::once(SharedString::from(tr!("Any status")))
        .chain(lib.statuses.iter().map(|s| SharedString::from(heronite_data::status::status_label(&s.name).to_string())))
        .collect()
}

impl Nav {
    pub(super) fn show_like(&mut self, kind: &str, status: Option<usize>) {
        self.filters = Filters {
            show: usize::from(kind == "installed"),
            favourites: kind == "favourites",
            sort: 1,
            status: status.map_or(0, |i| i + 1),
            ..Filters::default()
        };
        self.index = 0;
        self.toolbar = None;
        self.restart = true;
    }

    /// `group`: the name of the smart category picked, shown in the Category chip.
    fn chips(&self, lib: &Library, cats: &Categories, search: &str, group: Option<&str>) -> Vec<(SharedString, SharedString)> {
        let f = &self.filters;
        let status = status_options(lib);
        let category = match (group, category_options(cats).get(f.category).cloned().flatten()) {
            (Some(name), _) => name.to_string(),
            (None, None) => tr!("Any category").to_string(),
            (None, Some(name)) => category_label(&name),
        };
        let show = match (f.show, f.favourites) {
            (0, true) => tr!("Favourites").to_string(),
            (s, true) => format!("{} \u{b7} {}", heronite_i18n::tr(SHOW[s]), tr!("Favourites")),
            (s, false) => heronite_i18n::tr(SHOW[s]).to_string(),
        };
        let more: Vec<&str> = [&f.store, &f.system, &f.genre].into_iter().flatten().map(String::as_str).collect();
        Chip::all(f)
            .into_iter()
            .map(|chip| match chip {
                Chip::Show => (tr!("Show").into(), show.clone().into()),
                Chip::Sort => (tr!("Sort").into(), heronite_i18n::tr(SORT[f.sort]).into()),
                Chip::Status => (tr!("Status").into(), status.get(f.status).cloned().unwrap_or_default()),
                Chip::Category => (tr!("Category").into(), category.clone().into()),
                Chip::More => (tr!("Filters").into(), more.join(" \u{b7} ").into()),
                Chip::Search => (tr!("Search").into(), if search.is_empty() { "\u{2014}".into() } else { search.to_string().into() }),
            })
            .collect()
    }
}

/// Width of the rail of letters on the right edge, design px.
const RAIL: f32 = 30.;

/// The letters of the rail: `#` (digits and symbols), then A to Z.
fn rail_letters() -> impl Iterator<Item = char> {
    std::iter::once('#').chain('A'..='Z')
}

fn game_letter(game: &CollectionGame, sort: usize) -> char {
    let name = if sort == SORT_SERIES_RELEASE { heronite_data::organize::series_sort_name(game) } else { &game.sort_key };
    letter_of(name)
}

pub(super) fn letter_of(key: &str) -> char {
    let first = key.trim_start().chars().next().unwrap_or('#');
    heronite_data::fuzzy::fold(first.encode_utf8(&mut [0; 4]))
        .chars()
        .next()
        .filter(char::is_ascii_alphabetic)
        .map_or('#', |c| c.to_ascii_uppercase())
}

pub(super) fn jump_letter(letters: &[char], i: usize, forward: bool) -> usize {
    let n = letters.len();
    if n == 0 {
        return 0;
    }
    let i = i.min(n - 1);
    if forward {
        return (i + 1..n).find(|&j| letters[j] != letters[i]).unwrap_or(n - 1);
    }
    let mut j = i;
    if j > 0 && letters[j - 1] != letters[i] {
        j -= 1;
    }
    let l = letters[j];
    while j > 0 && letters[j - 1] == l {
        j -= 1;
    }
    j
}

/// Width of the game panel for a window `vw` design px wide.
fn panel_width(vw: f32) -> f32 {
    (vw * 0.31).round().min(380.)
}

/// A "label  value" line of the facts under the art.
pub(super) fn fact(label: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .gap(u(12.))
        .child(div().flex_none().w(u(112.)).text_color(theme::text_dim()).child(label.into()))
        .child(div().flex_1().min_w_0().truncate().text_color(theme::text_primary()).child(value.into()))
}

/// A small label over its value (the facts of the wheel's panel).
pub(super) fn fact_cell(label: impl Into<SharedString>, value: impl IntoElement) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(u(2.))
        .child(div().text_size(u(12.)).text_color(theme::text_dim()).child(label.into()))
        .child(value)
}

/// "~12 h" for HowLongToBeat's hours.
fn hours_text(hours: f64) -> String {
    let text = if hours < 10. { format!("{hours:.1}").trim_end_matches(".0").to_string() } else { format!("{hours:.0}") };
    tr!("~{hours} h", hours = text).to_string()
}

impl CollectionView {
    /// The keys the Grid of a tab shows now (also for the layouts that reuse its filters).
    pub(crate) fn grid_keys(&mut self, tab: usize, spec: &TabSpec) -> Vec<SharedString> {
        let Some(lib) = self.lib.clone() else { return Vec::new() };
        // Every copy, so a filter that only one copy of a game passes
        // ("Installed", a store's smart category) still shows that copy.
        let games = self.console_copies(&spec.source);
        let filters = self.tab_nav(tab).grid.filters.clone();
        let keys = self.filtered_keys(&filters, &games, &lib);
        self.collapse_keys(&lib, keys)
    }

    fn grid_letters(&self, tab: usize) -> bool {
        look::theme().layouts.jump_letters
            && self.console.search.is_empty()
            && self.console.tab_navs.get(tab).is_none_or(|n| matches!(n.grid.filters.sort, 0 | SORT_SERIES_RELEASE))
    }

    fn grid_cols(&self, window: &Window, panel: bool, rail: bool) -> usize {
        let (tw, _) = self.console_tile_size();
        let vw = super::body_width(window);
        let taken = if panel { panel_width(vw) + SIDE } else { 0. } + if rail { RAIL } else { 0. };
        (((vw - 2. * SIDE - taken + GAP) / (tw + GAP)).floor() as usize).max(2)
    }

    /// Current viewport estimate before the scroll handle has the new
    /// layout (including a taller window or changed hint-bar visibility).
    fn adaptive_grid_viewport(&self, window: &Window, panel: bool) -> Pixels {
        let header = 46. + 16.; // chip bar and its bottom padding
        let title = if panel { 0. } else { 44. };
        u((super::body_height(window, self.hints_visible()) - header - title).max(1.))
    }

    fn adaptive_grid_geometry(
        &mut self,
        tab: usize,
        window: &Window,
        panel: bool,
        rail: bool,
        keys: &[SharedString],
    ) -> Rc<AdaptiveGeometry> {
        let vw = super::body_width(window);
        let taken = if panel { panel_width(vw) + SIDE } else { 0. } + if rail { RAIL } else { 0. };
        let room = (vw - 2. * SIDE - taken).max(1.);
        let row_h = self.console_adaptive_height();
        let theme = look::theme();
        let key = GeometryKey {
            library: self.lib.as_ref().map_or_else(Weak::new, Arc::downgrade),
            revision: self.adaptive_layout_revision(),
            room,
            row_h,
            header: theme.tiles.header,
            titles: theme.tiles.titles,
            scale: kit::scale() * window.scale_factor(),
            viewport: self.adaptive_grid_viewport(window, panel).into(),
        };
        if let Some(cache) = &self.tab_nav(tab).grid.adaptive_cache {
            if cache.key.matches(&key) && cache.keys == keys {
                return cache.clone();
            }
        }
        // Focus Lift can grow the tile by 7% on each side. Leave that
        // space, including at the top of the scroll area; wide covers need
        // more horizontal room for their focus mark than portrait covers.
        let gap = GAP.max(row_h * 0.12);
        let pad_y = (GAP / 2.).max(row_h * 0.08 + 2.);
        let line_h = row_h + 2. * pad_y + label_room();
        let packed = PackedRows::new(keys.iter().map(|key| self.adaptive_tile_size(key, row_h, room)), room, gap, row_h);
        Rc::new(AdaptiveGeometry { packed, row_h, gap, line_h, pad_y, keys: keys.to_vec(), key })
    }

    pub(super) fn render_grid(&mut self, tab: usize, spec: &TabSpec, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(lib) = self.lib.clone() else { return div().into_any_element() };
        let panel = look::theme().layouts.grid_panel == GridPanel::Right;
        let rail = self.grid_letters(tab);
        let cols = self.grid_cols(window, panel, rail);
        let keys = self.grid_keys(tab, spec);
        let adaptive = self.adaptive_covers_enabled().then(|| self.adaptive_grid_geometry(tab, window, panel, rail, &keys));
        let search = self.console.search.clone();
        let group = self.console.tab_navs.get(tab).map_or(0, |n| n.grid.filters.group);
        let group = group.checked_sub(1).and_then(|i| self.smart_groups.groups.get(i)).map(|g| g.name.clone());
        let cats = std::mem::take(&mut self.categories);
        let nav = &mut self.tab_nav(tab).grid;
        let chips = nav.chips(&lib, &cats, &search, group.as_deref());
        self.categories = cats;
        let nav = &mut self.tab_nav(tab).grid;
        nav.cols = cols;
        nav.index = nav.index.min(keys.len().saturating_sub(1));
        let grid_focus = nav.toolbar.is_none();
        let restarted = std::mem::take(&mut nav.restart);
        let (_, th) = self.console_tile_size();
        let nav = &mut self.tab_nav(tab).grid;
        if let Some(geo) = adaptive.as_ref() {
            nav.layout_adaptive(geo, restarted);
        } else {
            if restarted {
                nav.scroll.reset();
            }
            // The fixed mode's row numbers no longer match its old scroll.
            let switched = nav.adaptive_cache.take().is_some_and(|old| !old.keys.is_empty());
            nav.aim = None;
            nav.reveal |= switched;
            if nav.reveal && !keys.is_empty() {
                nav.reveal = false;
                let row = nav.index / cols;
                // The focused row in sight with a part of the next one.
                if switched {
                    let line_h = th + GAP + label_room();
                    nav.scroll.go(Goal::RevealRange { start: row as f32 * line_h, end: (row + 1) as f32 * line_h, margin: th * 0.35 });
                } else {
                    nav.scroll.go(Goal::Reveal { ix: row, margin: th * 0.35 });
                }
            }
        }
        let (index, toolbar, sort) = (nav.index, nav.toolbar, nav.filters.sort);
        let focused = keys.get(index).cloned();
        self.console_focus_game(focused.clone(), cx);

        let bar =
            div().flex().items_center().gap(u(12.)).px(u(SIDE)).pb(u(16.)).children(chips.iter().enumerate().map(|(i, (label, value))| {
                let on = toolbar == Some(i);
                // A click changes the chip (A).
                let click = self.console_click(move |this, window, cx| {
                    this.tab_nav(tab).grid.toolbar = Some(i);
                    this.console_pad(Pad::A, window, cx);
                });
                kit::row_base(on)
                    .on_mouse_down(MouseButton::Left, click)
                    .min_h(u(46.))
                    .px(u(18.))
                    .when(!on, |d| d.bg(kit::ink(0.07)))
                    .child(
                        div()
                            .text_size(u(14.))
                            .text_color(if on { theme::console_on_focus() } else { theme::text_muted() })
                            .child(label.clone()),
                    )
                    .child(div().text_size(u(16.)).font_weight(theme::W_BOLD).max_w(u(260.)).truncate().child(value.clone()))
            }));
        let game = focused.as_ref().and_then(|k| lib.get(k)).cloned();
        // The focused game's name and facts over the grid, where it is in
        // the list at the right end.
        let title_line = game.as_ref().filter(|_| !panel).map(|g| {
            let facts = look::theme().hero.facts.then(|| self.console_fact_line(g, self.console_facts(g), 15.).flex_none());
            let about = div()
                .relative()
                .flex()
                .items_center()
                .gap(u(18.))
                .min_w_0()
                .child(kit::title(g.title.clone(), 28.).min_w_0().truncate())
                .children(facts);
            div()
                .flex()
                .items_center()
                .gap(u(14.))
                .h(u(44.))
                .px(u(SIDE))
                .pb(u(6.))
                .child(div().flex_1().min_w_0().overflow_hidden().child(motion::enter_from(
                    SharedString::from(format!("lib-title-{}", g.key)),
                    about,
                    240,
                    10.,
                    0.,
                    0.3,
                )))
                .child(div().flex_none().text_size(u(15.)).text_color(theme::text_muted()).child(tr!(
                    "{index} of {total}",
                    index = index + 1,
                    total = keys.len()
                )))
        });
        let body = if keys.is_empty() {
            kit::empty(Icon::FaSearch, tr!("No games match"), tr!("Change the filters above or the search (Y).")).into_any_element()
        } else {
            let scroller = if let Some(geo) = adaptive.as_ref() {
                self.adaptive_grid_scroller(tab, &keys, geo, grid_focus, window)
            } else {
                self.grid_scroller(tab, &keys, cols, grid_focus, window)
            };
            let current = game.as_ref().map_or('#', |g| game_letter(g, sort));
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(scroller.flex_1().min_w_0())
                .when(rail, |d| d.child(letter_rail(current)))
                .into_any_element()
        };
        let list = div().flex().flex_col().flex_1().min_w_0().child(div().flex_none().children(title_line)).child(body);
        let side = game.filter(|_| panel && !keys.is_empty()).map(|g| {
            let w = panel_width(super::body_width(window));
            self.grid_panel(&g, w, window)
        });
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(bar)
            .child(div().flex().flex_1().min_h_0().child(list).children(side.map(|p| div().flex_none().mr(u(SIDE)).pb(u(14.)).child(p))))
            .into_any_element()
    }

    fn grid_scroller(&mut self, tab: usize, keys: &[SharedString], cols: usize, grid_focus: bool, window: &Window) -> Stateful<Div> {
        let (tw, th) = self.console_tile_size();
        let line_h = th + GAP + label_room();
        let nav = &self.tab_nav(tab).grid;
        let index = nav.index;
        let glide = nav.scroll.clone();
        let scroll = glide.handle().clone();
        let mut grid =
            div().id(("console-grid", tab)).flex().flex_col().overflow_y_scroll().track_scroll(&scroll).px(u(SIDE - PAD)).pb(u(24.));
        let seen = super::in_sight(scroll.offset().y, line_h, crate::ui::content_size(window).height);
        for (r, chunk) in keys.chunks(cols).enumerate() {
            let near = seen.start().saturating_sub(1) <= r && r <= *seen.end();
            let visible = seen.contains(&r) || r.abs_diff(index / cols) <= 1;
            let mut line = div().flex_none().flex().gap(u(GAP)).h(u(line_h)).px(u(PAD)).pt(u(PAD));
            if near || r.abs_diff(index / cols) <= 1 {
                for (c, key) in chunk.iter().enumerate() {
                    let j = r * cols + c;
                    let on = grid_focus && j == index;
                    let tile = self.console_tile(key, tw, th, on, visible, window);
                    line = line.child(self.grid_tile_pointer(tile, tab, j, on));
                }
            }
            grid = grid.child(line);
        }
        grid.child(glide.driver())
    }

    /// Virtualize the adaptive grid by its equal-height rows. The spacer
    /// carries the full content height; only visible and nearby rows are
    /// actual elements. Each row's position is independent of which other
    /// rows happen to be rendered.
    fn adaptive_grid_scroller(
        &mut self,
        tab: usize,
        keys: &[SharedString],
        geo: &AdaptiveGeometry,
        grid_focus: bool,
        window: &Window,
    ) -> Stateful<Div> {
        let nav = &self.tab_nav(tab).grid;
        let index = nav.index;
        let focus_row = geo.packed.tile(index).map_or(0, |tile| tile.row);
        let glide = nav.scroll.clone();
        let scroll = glide.handle().clone();
        let panel = look::theme().layouts.grid_panel == GridPanel::Right;
        // The handle supplies the actual viewport after layout. The estimate
        // covers the first frame of a resize so newly exposed rows aren't
        // blank before that handle catches up.
        let view_h = scroll.bounds().size.height.max(self.adaptive_grid_viewport(window, panel));
        let seen = super::in_sight(scroll.offset().y, geo.line_h, view_h);
        let rows_h = geo.line_h * geo.packed.row_count() as f32;
        let mut rows = div().relative().flex_none().w_full().h(u(rows_h));
        for r in geo.packed.active_rows(*seen.start(), *seen.end(), focus_row) {
            let visible = seen.contains(&r) || r.abs_diff(focus_row) <= 1;
            let mut line = div()
                .absolute()
                .left_0()
                .right_0()
                .top(u(r as f32 * geo.line_h))
                .flex()
                .gap(u(geo.gap))
                .h(u(geo.line_h))
                .pl(u(PAD + geo.packed.row_inset(r)))
                .pr(u(PAD))
                .pt(u(geo.pad_y));
            for j in geo.packed.row(r) {
                let key = &keys[j];
                let bounds = geo.packed.tile(j).expect("packed tile");
                let on = grid_focus && j == index;
                let tile = self.console_adaptive_tile(key, bounds.width, bounds.height, on, visible, window);
                // Keep each game's cover and its label at the common bottom
                // baseline; the margin is outside the tile's hitbox/chrome.
                line = line.child(self.grid_tile_pointer(tile, tab, j, on).mt(u(bounds.top)));
            }
            rows = rows.child(line);
        }
        div()
            .id(("console-grid", tab))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .px(u(SIDE - PAD))
            .child(rows)
            // Separate the tail from the virtual row extent; this makes the
            // last focus lift/label fully visible when scrolled to the end.
            .child(div().flex_none().h(u(TAIL)))
            .child(glide.driver())
    }

    fn grid_tile_pointer(&self, tile: Div, tab: usize, j: usize, on: bool) -> Div {
        let click = self.cover_click(move |this| {
            let nav = &mut this.tab_nav(tab).grid;
            nav.aim = None;
            let moved = nav.toolbar.is_some() || nav.index != j;
            (nav.toolbar, nav.index, nav.reveal) = (None, j, true);
            moved
        });
        let tile = tile.on_mouse_down(MouseButton::Left, click);
        // The mouse over a cover moves the focus there (the grid stays still).
        if on {
            tile
        } else {
            // No reveal: the grid does not scroll under the pointer.
            tile.on_mouse_move(self.cover_hover(move |this| {
                let nav = &mut this.tab_nav(tab).grid;
                nav.aim = None;
                let moved = nav.toolbar.is_some() || nav.index != j;
                (nav.toolbar, nav.index) = (None, j);
                moved
            }))
        }
    }

    /// The focused game on the right of the grid: its picture (background or
    /// wide cover), name, facts, when it was last played, time to beat,
    /// genres, overview.
    fn grid_panel(&mut self, g: &CollectionGame, w: f32, window: &Window) -> AnyElement {
        let theme = look::theme();
        let key = SharedString::from(g.key.clone());
        let h = (w * 9. / 16.).round();
        let art = match theme.layouts.grid_panel_art {
            GridPanelArt::Background => self.console_wide_art(&key, w, h, 200, window),
            GridPanelArt::Wide => self.console_shaped_art(&key, TileShape::Landscape, w, h, 200, window).0,
        };
        let size = HeroSize { title: 26., logo: (w, 64.), max_w: w, overview: 0 };
        let name = self.console_name(g, size, window);
        let last = self.console_last_played(g).as_deref().and_then(played_ago).unwrap_or_else(|| tr!("Never").to_string());
        let beat =
            self.wiki.hltb(&g.title, &g.game.title).map(|h| h.main_story).filter(|h| *h > 0.).map_or_else(|| "\u{2014}".into(), hours_text);
        let genre_list = g.genres();
        let genres = if genre_list.is_empty() { "\u{2014}".to_string() } else { genre_list.join(", ") };
        let overview = theme.hero.overview.then(|| self.console_overview(&g.key)).flatten();
        let panel = div()
            .relative()
            .w(u(w))
            .flex()
            .flex_col()
            .gap(u(12.))
            .child(
                div()
                    .flex_none()
                    .w(u(w))
                    .h(u((w * 9. / 16.).round()))
                    .rounded(u(14.))
                    .overflow_hidden()
                    .bg(kit::ink(0.07))
                    .shadow(kit::shadow(0.45, 14., 30.))
                    .children(art.map(|s| img(s).size_full().rounded(u(14.)).object_fit(ObjectFit::Cover))),
            )
            .child(name)
            .when(theme.hero.facts, |d| d.child(self.console_fact_line(g, self.console_facts(g), 14.).flex_wrap().gap(u(10.))))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(u(5.))
                    .text_size(u(13.5))
                    .child(fact(tr!("Last played"), last))
                    .child(fact(tr!("Time to beat"), beat))
                    .child(fact(tr!("Genre"), genres)),
            )
            .children(overview.map(|o| {
                motion::fade_in(
                    SharedString::from(format!("grid-about-{}", g.key)),
                    kit::body_text(clip(&o, 260)).text_size(u(13.5)).line_height(u(20.)).line_clamp(4),
                    260,
                )
            }));
        motion::enter_from(SharedString::from(format!("grid-panel-{}", g.key)), panel, 280, 0., 10., 0.3)
    }

    pub(super) fn grid_pad(&mut self, tab: usize, spec: &TabSpec, pad: Pad, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(lib) = self.lib.clone() else { return false };
        let nav = &self.tab_nav(tab).grid;
        let chips = Chip::all(&nav.filters);
        let chip = nav.toolbar.map(|i| chips[i.min(chips.len() - 1)]);
        // A on Sort, Status or Category lists their values; on the Store,
        // System and Genre picked, the Filters panel.
        let pick = match chip {
            Some(Chip::Sort) => Some(Pick::Sort),
            Some(Chip::Status) => Some(Pick::Status),
            Some(Chip::Category) => Some(Pick::Category),
            _ => None,
        };
        if pad == Pad::A && chip == Some(Chip::More) {
            self.open_console_filters(window, cx);
            return true;
        }
        if let Some(pick) = pick.filter(|_| pad == Pad::A) {
            let restart = |this: &mut Self, tab: usize| {
                let nav = &mut this.tab_nav(tab).grid;
                nav.index = 0;
                nav.restart = true;
            };
            self.open_pick(pick, tab, &spec.source, restart, window, cx);
            return true;
        }
        let keys = self.grid_keys(tab, spec);
        let wrap = look::theme().nav.wrap;
        let by_letter = self.grid_letters(tab);
        let panel = look::theme().layouts.grid_panel == GridPanel::Right;
        let adaptive = self.adaptive_covers_enabled().then(|| self.adaptive_grid_geometry(tab, window, panel, by_letter, &keys));
        let nav = &mut self.tab_nav(tab).grid;
        let cols = nav.cols.max(1);
        let before = (nav.filters.show, nav.filters.favourites);
        if let (Some(at), Some(chip)) = (nav.toolbar, chip) {
            match pad {
                Pad::Left => nav.toolbar = Some(at.min(chips.len() - 1).saturating_sub(1)),
                Pad::Right => nav.toolbar = Some((at + 1).min(chips.len() - 1)),
                Pad::Down if !keys.is_empty() => {
                    nav.toolbar = None;
                    nav.reveal |= adaptive.is_some();
                }
                Pad::A => {
                    let f = &mut nav.filters;
                    match chip {
                        Chip::Show => {
                            let at = SHOW_STEPS.iter().position(|s| *s == (f.show, f.favourites)).map_or(0, |i| i + 1);
                            (f.show, f.favourites) = SHOW_STEPS[at % SHOW_STEPS.len()];
                        }
                        _ => {
                            self.console_search(window, cx);
                            return true;
                        }
                    }
                }
                Pad::X => {
                    let f = &mut nav.filters;
                    match chip {
                        Chip::Show => (f.show, f.favourites) = (0, false),
                        Chip::Sort => f.sort = 0,
                        Chip::Status => f.status = 0,
                        Chip::Category => (f.category, f.group) = (0, 0),
                        Chip::More => (f.store, f.system, f.genre) = (None, None, None),
                        Chip::Search => self.console.search.clear(),
                    }
                }
                Pad::Y => {
                    self.open_console_filters(window, cx);
                    return true;
                }
                _ => return false,
            }
            if !matches!(pad, Pad::Left | Pad::Right | Pad::Down) {
                let nav = &mut self.tab_nav(tab).grid;
                nav.index = 0;
                nav.restart = true;
                self.keep_grid_filters(tab, before);
            }
            return true;
        }
        let n = keys.len();
        let i = nav.index.min(n.saturating_sub(1));
        match pad {
            // All rows keep the original key order, so left/right move
            // through neighbors (including the next/previous row at an
            // edge), retaining the fixed grid's existing wrap convention.
            Pad::Left | Pad::Right => {
                nav.aim = None;
                nav.index = super::step(i, n, pad.dir(), wrap);
            }
            Pad::Up if adaptive.as_ref().map_or(i < cols, |geo| geo.packed.tile(i).is_none_or(|tile| tile.row == 0)) => {
                nav.toolbar = Some(0);
            }
            Pad::Up => nav.index = adaptive.as_ref().map_or_else(|| i.saturating_sub(cols), |geo| geo.packed.vertical(i, -1, &mut nav.aim)),
            Pad::Down => {
                nav.index =
                    adaptive.as_ref().map_or_else(|| (i + cols).min(n.saturating_sub(1)), |geo| geo.packed.vertical(i, 1, &mut nav.aim))
            }
            Pad::RT | Pad::LT if by_letter => {
                nav.aim = None;
                let letters: Vec<char> = keys.iter().map(|k| lib.get(k).map_or('#', |g| game_letter(g, nav.filters.sort))).collect();
                nav.index = jump_letter(&letters, i, pad == Pad::RT);
            }
            Pad::ScrollDown | Pad::RT => {
                nav.index = adaptive
                    .as_ref()
                    .map_or_else(|| (i + cols * 3).min(n.saturating_sub(1)), |geo| geo.packed.vertical(i, 3, &mut nav.aim));
            }
            Pad::ScrollUp | Pad::LT => {
                nav.index = adaptive.as_ref().map_or_else(|| i.saturating_sub(cols * 3), |geo| geo.packed.vertical(i, -3, &mut nav.aim));
            }
            Pad::A | Pad::X => {
                if let Some(k) = keys.get(i) {
                    self.console_activate(k.clone(), pad, window, cx);
                }
                return true;
            }
            Pad::Y => {
                self.open_console_filters(window, cx);
                return true;
            }
            _ => return false,
        }
        nav.reveal = true;
        true
    }

    pub(super) fn grid_hints(&self, tab: usize, _spec: &TabSpec) -> Vec<Hint> {
        if let Some((nav, at)) = self.console.tab_navs.get(tab).and_then(|n| Some((&n.grid, n.grid.toolbar?))) {
            let chips = Chip::all(&nav.filters);
            // Sort, Status and Category list their values.
            let a = match chips[at.min(chips.len() - 1)] {
                Chip::Sort | Chip::Status | Chip::Category => tr!("Choose"),
                _ => tr!("Change"),
            };
            let mut h = vec![
                crate::console::hint(Btn::A, a),
                crate::console::hint(Btn::X, tr!("Reset")),
                crate::console::hint(Btn::Y, tr!("Search")),
            ];
            h.extend(self.console_tab_hints());
            return h;
        }
        let mut h = self.console_cover_hints();
        if self.grid_letters(tab) {
            h.insert(h.len() - self.console_tab_hints().len(), crate::console::hint(Btn::LT, tr!("Letter")));
        }
        h
    }
}

/// The letters down the right edge, the current one lit.
fn letter_rail(current: char) -> Div {
    div().flex_none().w(u(RAIL)).h_full().flex().flex_col().py(u(6.)).children(rail_letters().map(|l| {
        let on = l == current;
        div().flex_1().min_h_0().flex().items_center().justify_center().child(
            div()
                .w(u(20.))
                .h(u(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .text_size(u(11.))
                .font_weight(theme::W_BOLD)
                .when(on, |d| d.bg(theme::console_focus()).text_color(theme::console_on_focus()))
                .when(!on, |d| d.text_color(theme::text_dim()))
                .child(l.to_string()),
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui_kit::*` above brings gpui's own `test` macro.
    use core::prelude::v1::test;

    fn plan(n: usize, width: f32) -> AdaptiveGeometry {
        let key = GeometryKey {
            library: Weak::new(),
            revision: 0,
            room: 320.,
            row_h: 180.,
            header: false,
            titles: TileTitles::Never,
            scale: 1.,
            viewport: 400.,
        };
        let packed = PackedRows::new(std::iter::repeat_n((width, 180.), n), key.room, 10., 180.);
        AdaptiveGeometry {
            packed,
            row_h: 180.,
            gap: 10.,
            line_h: 200.,
            pad_y: 10.,
            keys: (0..n).map(|i| i.to_string().into()).collect(),
            key,
        }
    }

    #[test]
    fn loading_anchors_the_visible_focus_or_first_visible_game_even_if_focus_stays_on_row_zero() {
        let cold = plan(30, 100.);
        let wide = plan(30, 140.);
        let at = |i, offset| wide.anchored_offset(&cold, i, offset, 400., 200., 24.);
        assert_eq!(at(12, 618.), Some(1018.));
        assert_eq!(at(8, 418.), Some(818.));
        assert_eq!(at(0, 418.), Some(618.));
        assert_eq!(at(12, 400.), Some(600.));
        assert_eq!(at(0, 0.), Some(0.));
        assert_eq!(at(29, 1624.), Some(2624.));
    }

    #[test]
    fn anchor_clamps_to_new_extent_and_ignores_key_or_space_changes() {
        let wide = plan(30, 140.);
        let mut narrow = plan(30, 100.);
        let shift = |new: &AdaptiveGeometry| new.anchored_offset(&wide, 0, 3155., 625., 250., 30.);
        assert_eq!(shift(&narrow), Some(1905.));
        narrow.keys.swap(0, 1);
        assert_eq!(shift(&narrow), None);
        narrow.keys.swap(0, 1);
        narrow.key.scale = 1.25;
        assert_eq!(shift(&narrow), None);
        narrow.key.scale = 1.;
        narrow.key.viewport = 550.;
        assert_eq!(shift(&narrow), None);
        let empty = plan(0, 140.);
        assert_eq!(empty.anchored_offset(&empty, 0, 0., 400., 200., 24.), None);
    }

    #[test]
    fn repack_before_layout_uses_new_bounds_and_restart_wins() {
        let mut nav = Nav { index: 0, aim: Some((0, 10.)), adaptive_cache: Some(Rc::new(plan(30, 100.))), ..Default::default() };
        nav.scroll.handle().set_offset(point(px(0.), -u(1418.)));
        let wide = Rc::new(plan(30, 140.));
        nav.layout_adaptive(&wide, false);
        assert_eq!(nav.scroll.handle().offset().y, -u(2018.));
        nav.layout_adaptive(&wide, false);
        assert_eq!(nav.scroll.handle().offset().y, -u(2018.));
        nav.layout_adaptive(&wide, true);
        assert_eq!(nav.scroll.handle().offset().y, px(0.));
        assert_eq!(nav.aim, None);
    }

    /// Show, Sort and Favourites outlast console mode; Status, Category,
    /// Store, System and Genre start from "any"; a value out of range reads
    /// as the first.
    #[test]
    fn kept_filters_round_trip() {
        let f = Filters { show: 1, sort: 3, favourites: true, status: 3, category: 2, genre: Some("RPG".into()), ..Filters::default() };
        let mut k = KeptFilters { carousel: 2, ..KeptFilters::default() };
        f.keep_in(&mut k);
        assert_eq!(k, KeptFilters { show: 1, sort: 3, favourites: true, carousel: 2 });
        assert_eq!(Filters::from_kept(k), Filters { status: 0, category: 0, genre: None, ..f.clone() });
        assert_eq!(Filters::from_kept(KeptFilters::default()), Filters::default());
        let odd = Filters::from_kept(KeptFilters { show: 9, sort: 7, ..KeptFilters::default() });
        assert_eq!((odd.show, odd.sort), (0, 0));
    }

    #[test]
    fn saved_sort_indices_keep_their_meaning() {
        use heronite_data::console_theme::{SORT_LAST_PLAYED, SORT_SERIES_RELEASE};

        assert_eq!(SORT, ["A–Z", "Last played", "Most played", "Recently added", "Series A–Z, then release date"]);
        assert_eq!(SORT_SERIES_RELEASE, 4);
        assert_eq!(Filters::default().sort, SORT_LAST_PLAYED);
        for sort in 0..SORT.len() {
            let filters = Filters::from_kept(KeptFilters { sort, ..KeptFilters::default() });
            assert_eq!(filters.sort, sort);
            let mut kept = KeptFilters::default();
            filters.keep_in(&mut kept);
            assert_eq!(kept.sort, sort);
        }
        assert_eq!(Filters::from_kept(KeptFilters { sort: SORT.len(), ..KeptFilters::default() }).sort, 0);
    }

    #[test]
    fn series_letter_jumps_follow_the_group_and_standalone_sorting_name() {
        use heronite_data::{json_store, DataPaths};

        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let names = ["Zenith", "Dawn", "Quartz", "Venus", "Ivory", "The Witness", "Xenon"];
        let games = names.map(|name| serde_json::json!({"runner":"sideload", "app_name":name, "title":name, "install":{}}));
        json_store::write(&paths.sideload_library(), &serde_json::json!({"games":games})).unwrap();
        json_store::write(
            &paths.metadata(),
            &serde_json::json!({"games":{
                "sideload:Zenith":{"appName":"Zenith","runner":"sideload","series":"  Órbit "},
                "sideload:Dawn":{"appName":"Dawn","runner":"sideload","series":"Orbit"},
                "sideload:Quartz":{"appName":"Quartz","runner":"sideload","sortName":"Tide"},
                "sideload:Ivory":{"appName":"Ivory","runner":"sideload","series":"The Witcher"}
            }}),
        )
        .unwrap();
        let lib = Library::load(&paths).unwrap();
        let letters = |sort| names.map(|name| game_letter(lib.get(&format!("sideload_{name}")).unwrap(), sort));
        assert_eq!(letters(0), ['Z', 'D', 'T', 'V', 'I', 'W', 'X']);
        let series = letters(SORT_SERIES_RELEASE);
        assert_eq!(series, ['O', 'O', 'T', 'V', 'W', 'W', 'X']);
        assert_eq!(jump_letter(&series, 0, true), 2);
        assert_eq!(jump_letter(&series, 3, true), 4);
        assert_eq!(jump_letter(&series, 4, true), 6);
        assert_eq!(jump_letter(&series, 6, false), 4);
    }

    #[test]
    fn letters_ignore_accents_and_jumps_land_on_the_first_game_of_a_letter() {
        for (title, want) in [("Álvaro", 'A'), ("  zelda", 'Z'), ("1942", '#'), ("!Hola", '#'), ("", '#')] {
            assert_eq!(letter_of(title), want, "{title}");
        }
        let l = ['#', 'A', 'A', 'B', 'B', 'B', 'C'];
        assert_eq!(jump_letter(&l, 1, true), 3);
        assert_eq!(jump_letter(&l, 4, true), 6);
        assert_eq!(jump_letter(&l, 6, true), 6);
        assert_eq!(jump_letter(&l, 5, false), 3);
        assert_eq!(jump_letter(&l, 3, false), 1);
        assert_eq!(jump_letter(&l, 2, false), 1);
        assert_eq!(jump_letter(&l, 1, false), 0);
        assert_eq!(jump_letter(&l, 0, false), 0);
        assert_eq!(jump_letter(&[], 0, true), 0);
    }

    #[test]
    fn the_category_choice_runs_through_manual_then_smart() {
        let mut f = Filters { category: 2, ..Default::default() };
        assert_eq!(f.category_pick(4), 2);
        f.set_category_pick(4, 4);
        assert_eq!((f.category, f.group), (0, 1), "the first smart category");
        assert_eq!(f.category_pick(4), 4);
        f.set_category_pick(5, 4);
        assert_eq!((f.category, f.group), (0, 2));
        f.set_category_pick(3, 4);
        assert_eq!((f.category, f.group), (3, 0), "back to a manual one");
    }
}
