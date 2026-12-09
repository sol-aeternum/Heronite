//! Opt-in native Discover experiment. All state and cache files are private
//! to this page; the Collection is only read, and actions go through its host.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use heronite_data::{json_store, Library};
use heronite_discover::{
    alternative, fixtures, Feed, FeedKind, Game, Gog, Placement, Preferences, Product, Provider, ShelfFocus, Steam, Store,
};
use heronite_i18n::tr;

use super::{stores, Page, PageCtx, PageEvent};
use crate::console::{
    self,
    kit::{self, u},
    list::{ListNav, Outcome, Row, Value},
    Btn, Hint, Pad, PadTarget,
};
use crate::theme;
use crate::ui::{
    controls::{button, ButtonKind},
    fields,
};

pub fn enabled() -> bool {
    crate::env::value("HERONITE_EXPERIMENT_DISCOVER").as_deref() == Some("1")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn recent_release(game: &Game) -> bool {
    if game.upcoming || game.checked_at.is_none() {
        return false;
    }
    let date =
        ["%b %e, %Y", "%e %b, %Y", "%d %b %Y"].into_iter().find_map(|format| chrono::NaiveDate::parse_from_str(&game.release, format).ok());
    let date = date.or_else(|| game.release.get(..10).and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()));
    date.is_some_and(|d| (0..=30).contains(&chrono::Utc::now().date_naive().signed_duration_since(d).num_days()))
}

fn art_path(dir: &std::path::Path, product: &Product) -> PathBuf {
    let store = match product.store {
        Store::Steam => "steam",
        Store::Gog => "gog",
        Store::Epic => "epic",
        _ => "other",
    };
    dir.join(format!("{store}-{}.jpg", product.id))
}

pub(crate) fn gog_owned<'a>(lib: &'a Library, id: &str) -> Option<&'a Arc<heronite_data::CollectionGame>> {
    lib.games.iter().find(|g| !g.hidden && g.runner == "gog" && g.app_name == id)
}

fn store_page(store: Store) -> Page {
    match store {
        Store::Steam => Page::Steam,
        Store::Epic => Page::Epic,
        Store::Gog => Page::Gog,
        Store::Amazon => Page::Amazon,
        Store::Itch => Page::Itch,
        Store::Xbox => Page::Xbox,
        Store::BattleNet => Page::BattleNet,
        Store::Ea => Page::Ea,
        Store::Ubisoft => Page::Ubisoft,
        Store::Rockstar => Page::Rockstar,
    }
}

/// Use only actual launch IDs or the existing Steam library link, never a
/// scraper's metadata ID or a title match performed by Discover. The latter
/// can be a different edition or DRM.
pub(crate) fn steam_owned(lib: &Library, id: &str) -> Option<(String, bool, bool)> {
    let owned = lib.owned_steam_product(id)?;
    lib.games.iter().filter(|g| !g.hidden && g.family.is_none()).find_map(|g| {
        if let Some(link) = g.steam_link.as_ref().filter(|l| l.app_id == id) {
            return Some((g.key.clone(), owned.installed, !link.installed || (!g.via_steam && g.store_installed())));
        }
        // A manual Steam launch URI is not enough by itself: the cached
        // account snapshot above must prove ownership of that exact ID.
        if g.steam_launch_id.as_deref() == Some(id) {
            return Some((g.key.clone(), owned.installed, false));
        }
        None
    })
}

#[derive(Clone)]
enum BrowseItem {
    Control(&'static str, &'static str),
    Filter(Option<Store>),
    Hero(Game),
    Card(Game, bool),
    Store(Store),
}

struct BrowseRow {
    title: &'static str,
    items: Vec<BrowseItem>,
    empty: &'static str,
}

struct HomeShelf {
    id: &'static str,
    title: &'static str,
    games: Vec<Game>,
    empty: &'static str,
    offers: bool,
}

pub struct DiscoverPage {
    dir: PathBuf,
    lib: Option<Arc<Library>>,
    prefs: Preferences,
    games: Vec<Game>,
    feeds: BTreeMap<FeedKind, Feed>,
    feed_queue: VecDeque<FeedKind>,
    feed_retry: BTreeMap<FeedKind, u64>,
    art_queue: VecDeque<Product>,
    extended_refresh: bool,
    art_ready: BTreeSet<Product>,
    evicted_art: Vec<PathBuf>,
    search_results: Vec<Game>,
    search_retry: u64,
    ready: bool,
    saving: bool,
    dirty: bool,
    loading: bool,
    queued: VecDeque<Product>,
    shown: bool,
    filter: Option<Store>,
    focus: ShelfFocus,
    browse_scroll: ScrollHandle,
    shelf_scrolls: Vec<ScrollHandle>,
    retry_after: BTreeMap<Product, u64>,
    status: String,
    query: String,
    input: Entity<InputState>,
    selected: Option<Product>,
    settings: bool,
    wishlist: bool,
    nav: ListNav,
    layer: console::Layer,
    pending_return: Option<Store>,
    left_after_handoff: bool,
    _activation: Subscription,
}

impl EventEmitter<PageEvent> for DiscoverPage {}
impl console::layers::HasLayer for DiscoverPage {
    fn layer_mut(&mut self) -> &mut console::Layer {
        &mut self.layer
    }
}

impl DiscoverPage {
    pub fn new(ctx: PageCtx, lib: Option<Arc<Library>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dir = ctx.data_paths.root.join("experiment-discover");
        let input = fields::new_input(window, cx, "", tr!("Search Discover"));
        cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| match event {
            InputEvent::Change => {
                this.query = input.read(cx).value().to_string();
                this.search_results.clear();
                this.selected = None;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.search(cx),
            _ => {}
        })
        .detach();
        stores::watch(cx);
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if this.pending_return.is_some() {
                if !window.is_window_active() {
                    this.left_after_handoff = true;
                } else if this.left_after_handoff {
                    this.refresh_account(cx);
                }
            }
        });
        let read_dir = dir.clone();
        cx.spawn(async move |this, cx| {
            let (prefs, games, feeds, art) = cx
                .background_spawn(async move {
                    let prefs = json_store::read::<Preferences>(&read_dir.join("preferences.json"));
                    let games = json_store::read::<Vec<Game>>(&read_dir.join("listings.json"));
                    let feeds = json_store::read::<BTreeMap<FeedKind, Feed>>(&read_dir.join("feeds.json"));
                    let art = fixtures()
                        .into_iter()
                        .chain(games.as_ref().ok().into_iter().flatten().cloned())
                        .filter(|g| g.product.valid() && art_path(&read_dir, &g.product).is_file())
                        .map(|g| g.product)
                        .collect::<BTreeSet<_>>();
                    (prefs, games, feeds, art)
                })
                .await;
            this.update(cx, |this, cx| {
                match prefs {
                    Ok(prefs) => {
                        this.prefs = prefs;
                        this.ready = true;
                    }
                    Err(_) => this.status = tr!("Discover preferences could not be read").into(),
                }
                if let Ok(games) = games {
                    for game in games {
                        this.merge(game);
                    }
                }
                this.art_ready = art;
                this.feeds = feeds.unwrap_or_default();
                if let Some(feed) =
                    this.feeds.get(&FeedKind::EpicGiveaways).filter(|f| f.kind == FeedKind::EpicGiveaways && f.fresh(now())).cloned()
                {
                    for game in feed.giveaways {
                        if !this.games.iter().any(|g| g.product == game.product) {
                            this.merge(game);
                        }
                    }
                }
                // Discover, not app launch, is the bounded feed entry point.
                this.start_home(false, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(30)).await;
            if this
                .update(cx, |this, cx| {
                    if this.shown {
                        cx.notify();
                    }
                })
                .is_err()
            {
                break;
            }
        })
        .detach();
        Self {
            dir,
            lib,
            prefs: Preferences::default(),
            games: fixtures(),
            feeds: BTreeMap::new(),
            feed_queue: VecDeque::new(),
            feed_retry: BTreeMap::new(),
            art_queue: VecDeque::new(),
            extended_refresh: false,
            art_ready: BTreeSet::new(),
            evicted_art: Vec::new(),
            search_results: Vec::new(),
            search_retry: 0,
            ready: false,
            saving: false,
            dirty: false,
            loading: false,
            queued: VecDeque::new(),
            shown: true,
            filter: None,
            focus: ShelfFocus::default(),
            browse_scroll: ScrollHandle::new(),
            shelf_scrolls: Vec::new(),
            retry_after: BTreeMap::new(),
            status: String::new(),
            query: String::new(),
            input,
            selected: None,
            settings: false,
            wishlist: false,
            nav: ListNav::default(),
            layer: console::Layer::default(),
            pending_return: None,
            left_after_handoff: false,
            _activation: activation,
        }
    }

    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        if !shown {
            self.queued.clear();
            self.feed_queue.clear();
            self.art_queue.clear();
        } else if self.ready {
            self.start_home(false, cx);
        }
    }

    pub fn set_library(&mut self, lib: Option<Arc<Library>>, cx: &mut Context<Self>) {
        self.lib = lib;
        cx.notify();
    }

    pub fn modal(&self) -> bool {
        self.layer.is_open()
    }
    pub fn back(&mut self, cx: &mut Context<Self>) -> bool {
        if self.layer.is_open() {
            self.layer.close();
        } else if self.selected.take().is_some() || self.settings || self.wishlist {
            self.settings = false;
            self.wishlist = false;
            self.nav.reset();
            if self.ready {
                self.start_home(false, cx);
            }
        } else {
            return false;
        }
        cx.notify();
        true
    }

    fn visible(&self, store: Store, cx: &App) -> bool {
        self.ready && self.prefs.visible(store, stores::connected(store_page(store), cx))
    }

    fn games(&self, cx: &App) -> Vec<Game> {
        let q = self.query.trim().to_lowercase();
        let mut games: Vec<Game> = self
            .games
            .iter()
            .chain(self.search_results.iter().filter(|r| !self.games.iter().any(|g| g.product == r.product)))
            .filter(|g| {
                self.visible(g.product.store, cx)
                    && self.filter.is_none_or(|s| s == g.product.store)
                    && (!self.wishlist || self.prefs.wishlist.contains(&g.product))
                    && g.title.to_lowercase().contains(&q)
            })
            .cloned()
            .collect();
        games.sort_by_key(|g| !stores::connected(store_page(g.product.store), cx));
        games
    }

    fn merge(&mut self, game: Game) {
        if !game.product.valid() {
            return;
        }
        if let Some(existing) = self.games.iter_mut().find(|g| g.product == game.product) {
            *existing = game;
        } else {
            if self.games.len() >= 64 {
                let curated: BTreeSet<_> = fixtures().into_iter().map(|g| g.product).collect();
                let oldest = self
                    .games
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| {
                        !curated.contains(&g.product)
                            && self.selected.as_ref() != Some(&g.product)
                            && !self.prefs.wishlist.contains(&g.product)
                    })
                    .min_by_key(|(_, g)| g.checked_at)
                    .map(|(i, _)| i);
                let Some(index) = oldest else { return };
                let removed = self.games.remove(index);
                self.art_ready.remove(&removed.product);
                self.evicted_art.push(art_path(&self.dir, &removed.product));
            }
            self.games.push(game);
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        if self.loading
            || !self.shown
            || self.filter.is_some_and(|s| s != Store::Steam)
            || !self.visible(Store::Steam, cx)
            || self.query.trim().is_empty()
            || self.query.chars().count() > 100
        {
            return;
        }
        if self.search_retry > now() {
            self.status = tr!("Please wait before checking again").into();
            cx.notify();
            return;
        }
        let query = self.query.clone();
        self.loading = true;
        self.status = tr!("Searching Steam…").into();
        cx.spawn(async move |this, cx| {
            let search = query.clone();
            let result = cx.background_spawn(async move { Steam.search(&search) }).await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(results) => {
                        this.search_retry = now() + 5;
                        if this.query == query && this.visible(Store::Steam, cx) {
                            this.search_results = results;
                            this.status = tr!("Search results · Open a listing to verify type and price").into();
                        }
                    }
                    Err(e) => {
                        log::warn!("Discover Steam search failed: {e}");
                        this.search_retry = now() + 300;
                        this.status = tr!("Steam unavailable. Local results retained.").into();
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        if self.saving || !self.ready {
            return;
        }
        self.saving = true;
        self.dirty = false;
        let prefs = self.prefs.clone();
        let games: Vec<_> = self.games.iter().filter(|g| g.checked_at.is_some()).cloned().collect();
        let feeds = self.feeds.clone();
        let evicted_art = std::mem::take(&mut self.evicted_art);
        let dir = self.dir.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let result = json_store::write(&dir.join("preferences.json"), &prefs)
                        .and_then(|()| json_store::write(&dir.join("listings.json"), &games))
                        .and_then(|()| json_store::write(&dir.join("feeds.json"), &feeds));
                    if result.is_ok() {
                        for path in evicted_art {
                            let _ = std::fs::remove_file(path);
                        }
                    }
                    result
                })
                .await;
            this.update(cx, |this, cx| {
                this.saving = false;
                if result.is_err() {
                    this.status = tr!("Discover data could not be saved").into();
                }
                if this.dirty {
                    this.save(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn included(&self, store: Store, cx: &App) -> bool {
        self.visible(store, cx) && self.filter.is_none_or(|s| s == store)
    }

    fn feed_fresh(&self, kind: FeedKind) -> bool {
        self.feeds.get(&kind).is_some_and(|f| f.kind == kind && f.fresh(now()))
    }

    fn enqueue_product(&mut self, product: Product) {
        if product.valid() && !self.queued.contains(&product) && self.queued.len() < 32 {
            self.queued.push_back(product);
        }
    }

    fn enqueue_feed_products(&mut self, kind: FeedKind, cx: &App) {
        if !self.feed_fresh(kind) || !self.included(kind.store(), cx) {
            return;
        }
        let Some(feed) = self.feeds.get(&kind) else { return };
        let max_initial = match kind {
            FeedKind::SteamChart => 6,
            FeedKind::SteamStore => 3,
            FeedKind::GogDeals => 2,
            FeedKind::EpicGiveaways => 0,
        };
        let products: Vec<_> = feed
            .entries
            .iter()
            .filter(|e| self.extended_refresh || matches!(e.placement, Placement::Trending | Placement::Discount))
            .take(if self.extended_refresh { 32 } else { max_initial })
            .map(|e| e.product.clone())
            .collect();
        for product in products {
            self.enqueue_product(product);
        }
        let Some(feed) = self.feeds.get(&kind) else { return };
        for game in &feed.giveaways {
            if game.is_giveaway(now()) && !self.art_ready.contains(&game.product) && !self.art_queue.contains(&game.product) {
                self.art_queue.push_back(game.product.clone());
            }
        }
    }

    fn start_home(&mut self, extended: bool, cx: &mut Context<Self>) {
        if !self.ready || !self.shown {
            return;
        }
        self.extended_refresh = extended;
        self.feed_queue.clear();
        self.art_queue.clear();
        self.queued.clear();
        for kind in FeedKind::ALL {
            if self.included(kind.store(), cx) {
                if self.feed_fresh(kind) {
                    self.enqueue_feed_products(kind, cx);
                } else {
                    self.feed_queue.push_back(kind);
                }
            }
        }
        let curated = fixtures();
        // Only the featured pair and visible top shelves are loaded on
        // entry. Lower release/curated shelves are extended on Refresh.
        for game in curated {
            if self.included(game.product.store, cx) && (extended || matches!(game.product.id.as_str(), "1903340" | "2125022825")) {
                self.enqueue_product(game.product);
            }
        }
        self.next_listing(cx);
    }

    fn check_shelf(&mut self, cx: &mut Context<Self>) {
        self.start_home(true, cx);
    }

    fn next_listing(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        if !self.shown {
            self.queued.clear();
            self.feed_queue.clear();
            self.art_queue.clear();
            return;
        }
        while let Some(kind) = self.feed_queue.pop_front() {
            if self.visible(kind.store(), cx) && !self.feed_fresh(kind) && self.feed_retry.get(&kind).is_none_or(|until| *until <= now()) {
                self.fetch_feed(kind, cx);
                return;
            }
        }
        while let Some(product) = self.art_queue.pop_front() {
            if self.visible(product.store, cx) && !self.art_ready.contains(&product) {
                if let Some(url) = self.games.iter().find(|g| g.product == product && g.is_giveaway(now())).and_then(|g| g.art_url.clone())
                {
                    self.loading = true;
                    self.fetch_art(product, Some(url), cx);
                    return;
                }
            }
        }
        while let Some(product) = self.queued.pop_front() {
            if self.can_check(&product, cx) {
                self.check(product, cx);
                return;
            }
        }
        cx.notify();
    }

    fn fetch_feed(&mut self, kind: FeedKind, cx: &mut Context<Self>) {
        self.loading = true;
        self.status = format!("{} · {}", kind.store().name(), tr!("Refreshing discovery feeds…"));
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { kind.fetch(now()) }).await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(feed) => {
                        if kind == FeedKind::EpicGiveaways {
                            // A newly successful feed is authoritative: a
                            // removed promo must stop displaying $0 now.
                            for game in &mut this.games {
                                if game.product.store == Store::Epic && !feed.giveaways.iter().any(|g| g.product == game.product) {
                                    game.price = None;
                                    game.giveaway = None;
                                }
                            }
                            for game in &feed.giveaways {
                                this.merge(game.clone());
                            }
                        }
                        this.feeds.insert(kind, feed);
                        this.enqueue_feed_products(kind, cx);
                        this.status = tr!("Listing updated").into();
                        this.save(cx);
                    }
                    Err(e) => {
                        log::warn!("Discover {kind:?} feed unavailable: {e}");
                        this.feed_retry.insert(kind, now() + 300);
                        this.status = format!("{} · {}", kind.store().name(), tr!("Feed unavailable · Cached listings retained"));
                    }
                }
                this.next_listing(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn can_check(&self, product: &Product, cx: &App) -> bool {
        let time = now();
        self.shown
            && !self.loading
            && self.visible(product.store, cx)
            && matches!(product.store, Store::Steam | Store::Gog)
            && product.valid()
            && !self.retry_after.get(product).is_some_and(|until| *until > time)
            && !self.games.iter().any(|g| {
                &g.product == product
                    && g.checked_at.is_some_and(|t| t <= time && time - t < 3600)
                    && g.price_checked_at.is_some_and(|t| t <= time && time - t < 3600)
            })
    }

    fn check(&mut self, product: Product, cx: &mut Context<Self>) {
        if product.store == Store::Epic {
            if self.shown && self.visible(Store::Epic, cx) && !self.feed_fresh(FeedKind::EpicGiveaways) {
                self.feed_queue.push_front(FeedKind::EpicGiveaways);
                self.next_listing(cx);
            }
            return;
        }
        if !self.can_check(&product, cx) {
            return;
        }
        self.loading = true;
        self.status = format!("{} · {}", product.store.name(), tr!("Check listing"));
        cx.spawn(async move |this, cx| {
            let id = product.id.clone();
            let store = product.store;
            let result = cx
                .background_spawn(async move {
                    match store {
                        Store::Steam => Steam.product(&id, now()),
                        Store::Gog => Gog.product(&id, now()),
                        _ => Err("Provider unavailable".into()),
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(game) => {
                        let art_url = game.art_url.clone();
                        this.merge(game);
                        this.status = tr!("Listing updated").into();
                        this.save(cx);
                        if this.shown && this.visible(product.store, cx) {
                            if product.store == Store::Gog {
                                this.fetch_gog_price(product, art_url, cx);
                            } else {
                                this.fetch_art(product, art_url, cx);
                            }
                        } else {
                            this.loading = false;
                            this.next_listing(cx);
                        }
                    }
                    Err(e) => {
                        log::warn!("Discover {:?} listing failed: {e}", product.store);
                        let failed_store = product.store;
                        this.retry_after.insert(product, now() + 300);
                        // A non-game (e.g. chart hardware/tool) is not a
                        // provider outage. Continue with other bounded IDs.
                        this.loading = false;
                        this.status = format!("{} · {}", failed_store.name(), tr!("Price unavailable"));
                        this.next_listing(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn fetch_gog_price(&mut self, product: Product, art_url: Option<String>, cx: &mut Context<Self>) {
        let id = product.id.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { heronite_discover::gog_price(&id, now()) }).await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(price) => {
                        if let Some(game) = this.games.iter_mut().find(|g| g.product == product) {
                            game.price = price;
                            game.price_checked_at = Some(now());
                        }
                        this.save(cx);
                    }
                    Err(e) => {
                        log::warn!("Discover GOG Australian price unavailable: {e}");
                        this.retry_after.insert(product.clone(), now() + 300);
                    }
                }
                if this.shown && this.visible(product.store, cx) {
                    this.fetch_art(product, art_url, cx);
                } else {
                    this.loading = false;
                    this.next_listing(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn fetch_art(&mut self, product: Product, art_url: Option<String>, cx: &mut Context<Self>) {
        if self.art_ready.contains(&product) || !self.shown || !self.visible(product.store, cx) {
            self.loading = false;
            self.next_listing(cx);
            return;
        }
        let dir = self.dir.clone();
        cx.spawn(async move |this, cx| {
            let art_product = product.clone();
            let saved = cx
                .background_spawn(async move {
                    let path = art_path(&dir, &art_product);
                    let id = art_product.id;
                    let bytes = match art_product.store {
                        Store::Steam => {
                            let url = if id == "1903340" {
                                heronite_data::art::steam_hero_download_urls(&id)[1].clone()
                            } else {
                                art_url.unwrap_or_else(|| heronite_data::art::steam_hero_download_urls(&id)[1].clone())
                            };
                            heronite_discover::steam_artwork(&url, &id)
                        }
                        Store::Gog => art_url.as_deref().map_or_else(|| Err("No art".into()), heronite_discover::gog_artwork),
                        Store::Epic => art_url.as_deref().map_or_else(|| Err("No art".into()), heronite_discover::epic_artwork),
                        _ => Err("No art".into()),
                    };
                    bytes.is_ok_and(|bytes| {
                        heronite_images::validate_image(&bytes).is_ok()
                            && std::fs::create_dir_all(&dir).is_ok()
                            && heronite_data::temps::write_atomic(&path, &bytes, None).is_ok()
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                if saved {
                    this.art_ready.insert(product);
                }
                this.loading = false;
                this.next_listing(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_game(&mut self, product: Product, cx: &mut Context<Self>) {
        self.selected = Some(product.clone());
        self.queued.clear();
        self.feed_queue.clear();
        self.art_queue.clear();
        self.nav.reset();
        if self.loading && product.store != Store::Epic {
            self.queued.push_front(product);
        } else {
            self.check(product, cx);
        }
        cx.notify();
    }

    fn alternative_game(&self, game: &Game, cx: &App) -> Option<Game> {
        let product = alternative(&game.product)?;
        self.games.iter().find(|g| g.product == product && self.visible(product.store, cx)).cloned()
    }

    fn selected_game(&self, cx: &App) -> Option<Game> {
        let product = self.selected.as_ref()?;
        self.games.iter().chain(&self.search_results).find(|g| &g.product == product && self.visible(g.product.store, cx)).cloned()
    }

    fn game_price(game: &Game) -> String {
        if game.is_giveaway(now()) {
            return tr!("Free to keep").into();
        }
        if let Some(price) = game.current_price(now()) {
            return format!(
                "A${}.{:02}{}",
                price.final_price / 100,
                price.final_price % 100,
                if price.discount_percent > 0 { format!("  ·  −{}%", price.discount_percent) } else { String::new() }
            );
        }
        if game.price.is_some() || game.giveaway.is_some() {
            return tr!("Price expired — check store").into();
        }
        if game.free_to_play && game.product.store == Store::Steam && game.checked_at.is_some_and(|t| t <= now() && now() - t < 3600) {
            return tr!("Free to play").into();
        }
        tr!("Price unavailable").into()
    }

    fn claim_until(game: &Game) -> Option<String> {
        let end = game.giveaway.as_ref().filter(|_| game.is_giveaway(now()))?.ends_at;
        let dt = chrono::DateTime::from_timestamp(end as i64, 0)?;
        Some(tr!("Claim by {date} UTC", date = dt.format("%d %b %H:%M").to_string()))
    }

    fn ownership(&self, game: &Game) -> Option<(String, bool, bool)> {
        if game.checked_at.is_none() && !fixtures().iter().any(|g| g.product == game.product) {
            return None;
        }
        self.lib.as_ref().and_then(|lib| match game.product.store {
            Store::Steam => steam_owned(lib, &game.product.id),
            Store::Gog => gog_owned(lib, &game.product.id).map(|g| (g.key.clone(), g.store_installed(), false)),
            _ => None,
        })
    }

    fn action_label(&self, game: &Game) -> &'static str {
        match self.ownership(game) {
            Some((_, true, _)) => tr!("Play"),
            Some(_) => tr!("Install"),
            None if game.is_giveaway(now()) => tr!("Claim on official store"),
            None => tr!("View on official store"),
        }
    }

    fn action(&mut self, game: &Game, cx: &mut Context<Self>) {
        if !self.visible(game.product.store, cx) {
            return;
        }
        if self.ownership(game).is_some() {
            cx.emit(PageEvent::DiscoverProduct(game.product.clone()));
        } else {
            let connected = stores::connected(Page::Steam, cx);
            if connected && game.product.store == Store::Steam {
                crate::ui::open_external(&format!("steam://store/{}", game.product.id));
            } else {
                cx.open_url(&game.url());
            }
            self.pending_return = Some(game.product.store);
            self.left_after_handoff = false;
        }
        cx.notify();
    }

    fn refresh_account(&mut self, cx: &mut Context<Self>) {
        if let Some(store) = self.pending_return.take() {
            self.left_after_handoff = false;
            if self.visible(store, cx) && stores::connected(store_page(store), cx) {
                match store {
                    Store::Steam => {
                        if let Some(svc) = crate::services::steam_library_started(cx) {
                            svc.update(cx, |s, cx| s.sync_if_ready(cx));
                        }
                    }
                    Store::Epic => {
                        if let Some(svc) = crate::services::downloads_started(cx) {
                            svc.update(cx, |s, cx| s.refresh_library(cx));
                        }
                    }
                    Store::Gog => {
                        if let Some(svc) = crate::services::downloads_started(cx) {
                            svc.update(cx, |s, cx| s.store_refresh(crate::services::downloads::Store::Gog, true, false, cx));
                        }
                    }
                    _ => {}
                }
            }
            self.status = tr!("Refresh library").into();
            cx.notify();
        }
    }

    fn wish(&mut self, product: Product, cx: &mut Context<Self>) {
        if !self.games.iter().any(|g| g.product == product) {
            self.status = tr!("Verify this listing before adding it to the wishlist").into();
            cx.notify();
            return;
        }
        if self.prefs.wishlist.contains(&product) {
            self.prefs.wishlist.remove(&product);
        } else {
            self.prefs.wishlist.insert(product);
        }
        self.save(cx);
        cx.notify();
    }

    fn status_line(&self, game: &Game) -> String {
        match self.ownership(game) {
            Some((_, true, _)) => tr!("In Collection · Installed").into(),
            Some(_) => tr!("Owned · Not installed").into(),
            None => Self::game_price(game),
        }
    }

    fn chart_note(&self) -> Option<String> {
        let chart = self.feeds.get(&FeedKind::SteamChart).filter(|f| f.fresh(now()))?;
        let date = chrono::DateTime::from_timestamp(chart.rollup_date? as i64, 0)?;
        Some(tr!("Weekly chart · {date}", date = date.format("%d %b %Y").to_string()))
    }

    fn rank(&self, product: &Product) -> Option<u32> {
        self.feeds
            .get(&FeedKind::SteamChart)
            .filter(|f| f.fresh(now()))?
            .entries
            .iter()
            .find(|e| &e.product == product && e.placement == Placement::Trending)?
            .rank
    }

    fn home_shelves(&self, games: &[Game], cx: &App) -> Vec<HomeShelf> {
        let time = now();
        let row = |id, title, games, empty, offers| HomeShelf { id, title, games, empty, offers };
        let mut ranked: Vec<_> =
            games.iter().filter(|g| g.price_checked_at.is_some() && self.rank(&g.product).is_some()).cloned().collect();
        ranked.sort_by_key(|g| self.rank(&g.product));
        let mut offers: Vec<_> = games.iter().filter(|g| g.is_giveaway(time)).cloned().collect();
        let deals = |store| {
            let mut deals: VecDeque<_> = games
                .iter()
                .filter(|g| {
                    g.product.store == store
                        && g.current_price(time).is_some_and(|p| p.initial > 0 && p.final_price > 0 && p.discount_percent >= 20)
                })
                .cloned()
                .collect();
            deals.make_contiguous().sort_by_key(|g| std::cmp::Reverse(g.current_price(time).map_or(0, |p| p.discount_percent)));
            deals
        };
        let mut steam = deals(Store::Steam);
        let mut gog = deals(Store::Gog);
        let gog_first =
            games.iter().find(|g| matches!(g.product.store, Store::Gog | Store::Steam)).is_some_and(|g| g.product.store == Store::Gog);
        while !steam.is_empty() || !gog.is_empty() {
            // Interleave official storefronts rather than suggesting that a
            // deeper discount on an unrelated edition is a "best price".
            let pair = if gog_first { [gog.pop_front(), steam.pop_front()] } else { [steam.pop_front(), gog.pop_front()] };
            offers.extend(pair.into_iter().flatten());
        }
        let curated: BTreeSet<_> = fixtures().into_iter().map(|g| g.product).collect();
        let subset = |f: fn(&Game) -> bool| games.iter().filter(|g| f(g)).cloned().collect::<Vec<_>>();
        let mut shelves = vec![
            row(
                "discover-trending",
                tr!("Trending · Steam most played worldwide"),
                ranked,
                if self.loading && self.feed_fresh(FeedKind::SteamChart) {
                    tr!("Refreshing discovery feeds…")
                } else {
                    tr!("No current verified chart")
                },
                false,
            ),
            row("discover-offers", tr!("Offers & giveaways"), offers, tr!("No verified current discounts or giveaways"), true),
            row(
                "discover-featured",
                tr!("Curated picks · not a ranking"),
                games.iter().filter(|g| curated.contains(&g.product)).cloned().collect(),
                tr!("No enabled listings"),
                false,
            ),
            row(
                "discover-giveaways",
                tr!("Free-to-keep giveaways"),
                subset(|g| g.is_giveaway(now())),
                tr!("No current verified giveaways"),
                true,
            ),
            row("discover-new", tr!("New releases"), subset(recent_release), tr!("No verified recent releases"), false),
            row(
                "discover-upcoming",
                tr!("Upcoming releases"),
                subset(|g| g.checked_at.is_some() && g.upcoming),
                tr!("No verified upcoming releases"),
                false,
            ),
            row(
                "discover-local",
                tr!("Local multiplayer & controllers"),
                subset(|g| g.controllers || g.local_multiplayer),
                tr!("Check a listing to verify support"),
                false,
            ),
        ];
        let steam = self.included(Store::Steam, cx);
        let gog = self.included(Store::Gog, cx);
        let epic = self.included(Store::Epic, cx);
        shelves.retain(|row| match row.id {
            "discover-trending" | "discover-local" => steam,
            "discover-giveaways" => epic,
            "discover-offers" => steam || gog || epic,
            "discover-featured" | "discover-upcoming" | "discover-new" => steam || gog,
            _ => true,
        });
        shelves
    }

    fn spotlight(&self, games: &[Game]) -> Option<Game> {
        // Curated hero, not a claim that this is the most popular game.
        games
            .iter()
            .find(|g| matches!(g.product.id.as_str(), "1903340" | "2125022825"))
            .or_else(|| games.iter().find(|g| g.is_giveaway(now())))
            .or_else(|| games.first())
            .cloned()
    }

    fn price_block(&self, game: &Game, original: bool, show_owned: bool) -> Div {
        let current = game.current_price(now());
        let owned = show_owned && self.ownership(game).is_some();
        let was = original && !owned && current.is_some_and(|p| p.discount_percent > 0 && p.initial > p.final_price);
        let status = if !owned && !game.is_giveaway(now()) {
            current.map_or_else(|| Self::game_price(game), |p| format!("A${}.{:02}", p.final_price / 100, p.final_price % 100))
        } else if owned {
            self.status_line(game)
        } else {
            Self::game_price(game)
        };
        div()
            .flex()
            .items_center()
            .gap(px(7.))
            .min_w_0()
            .when(was, |d| {
                d.child(
                    div()
                        .text_color(rgba(0xffffff99))
                        .line_through()
                        .text_size(px(12.))
                        .child(current.map(|p| format!("A${}.{:02}", p.initial / 100, p.initial % 100)).unwrap_or_default()),
                )
            })
            .child(div().font_weight(theme::W_BOLD).text_color(rgb(0xffffff)).child(status))
    }

    fn artwork(&self, game: &Game) -> PathBuf {
        art_path(&self.dir, &game.product)
    }

    fn title(&self, text: impl Into<SharedString>, size: f32) -> Div {
        div().font_family(theme::font_heading()).font_weight(theme::W_BOLD).text_size(px(size)).child(text.into())
    }

    fn card(&self, game: &Game, focused: bool, offer: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let product = game.product.clone();
        let current = game.current_price(now());
        let giveaway = game.is_giveaway(now());
        let owned = self.ownership(game);
        let badge = if giveaway {
            Some(tr!("Free to keep").to_string())
        } else if owned.is_some() {
            Some(self.action_label(game).into())
        } else if current.is_some_and(|p| p.discount_percent > 0) {
            current.map(|p| format!("−{}%", p.discount_percent))
        } else {
            None
        };
        div()
            .id(SharedString::from(format!("discover-card-{:?}-{}", game.product.store, game.product.id)))
            .relative()
            .w(if console::active() { u(if offer { 272. } else { 225. }) } else { px(if offer { 260. } else { 218. }) })
            .h(if console::active() { u(if offer { 110. } else { 132. }) } else { px(if offer { 112. } else { 132. }) })
            .flex_none()
            .rounded(px(12.))
            .border_2()
            .border_color(if focused { theme::accent().into() } else { theme::ink_a(0.14) })
            .overflow_hidden()
            .bg(theme::accent_tint())
            .hover(|d| d.bg(theme::accent_tint()))
            .cursor_pointer()
            .when(self.art_ready.contains(&game.product), |d| {
                d.child(img(self.artwork(game)).absolute().inset_0().size_full().object_fit(ObjectFit::Cover))
            })
            .child(div().absolute().inset_0().bg(linear_gradient(
                180.,
                linear_color_stop(theme::black_a(0.02), 0.),
                linear_color_stop(theme::black_a(0.9), 1.),
            )))
            .children(self.rank(&product).map(|r| {
                div()
                    .absolute()
                    .top(px(8.))
                    .left(px(8.))
                    .rounded(px(5.))
                    .px(px(8.))
                    .py(px(4.))
                    .bg(theme::black_a(0.78))
                    .text_color(rgb(0xffffff))
                    .font_weight(theme::W_BOLD)
                    .text_size(px(12.))
                    .child(format!("#{r}"))
            }))
            .children(badge.map(|label| {
                div()
                    .absolute()
                    .top(px(8.))
                    .right(px(8.))
                    .rounded(px(5.))
                    .px(px(8.))
                    .py(px(4.))
                    .bg(if owned.is_some() || giveaway || current.is_some_and(|p| p.discount_percent > 0) {
                        theme::accent().into()
                    } else {
                        theme::black_a(0.78)
                    })
                    .text_color(if owned.is_some() || giveaway || current.is_some_and(|p| p.discount_percent > 0) {
                        theme::on_accent()
                    } else {
                        rgb(0xffffff)
                    })
                    .font_weight(theme::W_BOLD)
                    .text_size(px(12.))
                    .child(label)
            }))
            .child(
                div()
                    .absolute()
                    .left(px(10.))
                    .right(px(10.))
                    .bottom(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_color(rgb(0xffffff))
                    .child(self.title(game.title.clone(), 16.).truncate())
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .text_size(px(12.))
                            .child(game.product.store.name())
                            .child(self.price_block(game, offer, true)),
                    )
                    .children(Self::claim_until(game).map(|expiry| div().text_size(px(11.)).text_color(rgba(0xffffffe0)).child(expiry))),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.open_game(product.clone(), cx)))
    }

    fn shelf(&self, id: &'static str, label: &'static str, games: &[Game], empty: &'static str, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(9.))
            .child(
                div().flex().items_center().justify_between().child(self.title(label, 21.)).children(
                    (id == "discover-trending")
                        .then(|| self.chart_note())
                        .flatten()
                        .map(|note| div().text_size(px(12.)).text_color(theme::text_muted()).child(note)),
                ),
            )
            .when(games.is_empty(), |d| d.child(div().text_color(theme::text_muted()).child(empty)))
            .when(!games.is_empty(), |d| {
                d.child(
                    div()
                        .id(id)
                        .flex()
                        .gap(px(12.))
                        .w_full()
                        .overflow_x_scroll()
                        .children(games.iter().map(|g| self.card(g, false, id == "discover-offers" || id == "discover-giveaways", cx))),
                )
            })
    }

    fn hero(&self, game: &Game, focused: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let product = game.product.clone();
        let wished = self.prefs.wishlist.contains(&product);
        let wishlist_product = product.clone();
        div()
            .id("discover-hero")
            .relative()
            .w_full()
            .h(if console::active() { u(220.) } else { px(242.) })
            .rounded(px(16.))
            .border_2()
            .border_color(if focused { theme::accent().into() } else { theme::ink_a(0.14) })
            .overflow_hidden()
            .bg(theme::accent_tint())
            .when(self.art_ready.contains(&game.product), |d| {
                d.child(img(self.artwork(game)).absolute().inset_0().size_full().object_fit(ObjectFit::Cover))
            })
            .child(div().absolute().inset_0().bg(linear_gradient(
                90.,
                linear_color_stop(theme::black_a(0.88), 0.),
                linear_color_stop(theme::black_a(0.08), 1.),
            )))
            .child(
                div()
                    .absolute()
                    .left(px(26.))
                    .right(px(26.))
                    .bottom(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .text_color(rgb(0xffffff))
                    .child(div().text_size(px(13.)).child(tr!("CURATED SPOTLIGHT · EXPERIMENT")))
                    .child(self.title(game.title.clone(), 38.).max_w(px(740.)).truncate())
                    .when(!game.description.is_empty(), |d| {
                        d.child(
                            div()
                                .max_w(px(620.))
                                .text_size(px(14.))
                                .truncate()
                                .child(game.description.replace("&quot;", "\"").replace("&amp;", "&")),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .text_size(px(16.))
                            .child(game.product.store.name())
                            .child(self.price_block(game, true, true))
                            .children(game.current_price(now()).filter(|p| p.discount_percent > 0 && !game.is_giveaway(now())).map(|p| {
                                div()
                                    .bg(theme::accent())
                                    .text_color(theme::on_accent())
                                    .rounded(px(5.))
                                    .px(px(8.))
                                    .py(px(4.))
                                    .font_weight(theme::W_BOLD)
                                    .child(format!("−{}%", p.discount_percent))
                            })),
                    )
                    .children(Self::claim_until(game).map(|expiry| div().text_size(px(12.)).child(expiry)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .rounded(px(8.))
                                    .px(px(22.))
                                    .py(px(10.))
                                    .bg(theme::accent())
                                    .text_color(theme::on_accent())
                                    .child(tr!("View game")),
                            )
                            .child(
                                button(
                                    "discover-hero-wish",
                                    ButtonKind::Glass,
                                    if wished { tr!("Remove from wishlist") } else { tr!("Add to wishlist") },
                                )
                                .text_color(rgb(0xffffff))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.wish(wishlist_product.clone(), cx);
                                })),
                            ),
                    ),
            )
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.open_game(product.clone(), cx)))
    }

    fn desktop(&mut self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap(px(13.)).w_full();
        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().min_w(px(150.)).child(fields::search_box(&self.input)))
            .when(self.included(Store::Steam, cx), |d| {
                d.child(
                    button("discover-search", ButtonKind::Glass, tr!("Search Steam"))
                        .on_click(cx.listener(|this, _, _, cx| this.search(cx))),
                )
            })
            .child(button("discover-settings", ButtonKind::Glass, tr!("Stores & filters")).on_click(cx.listener(|this, _, _, cx| {
                this.settings = !this.settings;
                this.selected = None;
                if !this.settings {
                    this.start_home(false, cx);
                }
                cx.notify();
            })))
            .child(button("discover-wish", ButtonKind::Glass, tr!("Wishlist")).on_click(cx.listener(|this, _, _, cx| {
                this.wishlist = !this.wishlist;
                this.selected = None;
                this.settings = false;
                cx.notify();
            })))
            .child(
                button("discover-load-shelf", ButtonKind::Glass, tr!("Refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.check_shelf(cx))),
            );
        body = body.child(toolbar);
        let mut chips = div().flex().flex_wrap().gap(px(6.));
        for store in std::iter::once(None).chain(self.store_rows(cx).into_iter().map(Some)) {
            let selected = self.filter == store;
            chips = chips.child(
                button(
                    format!("discover-filter-{store:?}"),
                    if selected { ButtonKind::Primary } else { ButtonKind::Glass },
                    store.map_or(tr!("All stores"), Store::name),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.filter = store;
                    this.selected = None;
                    this.settings = false;
                    this.start_home(false, cx);
                    cx.notify();
                })),
            );
        }
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(chips.flex_1())
                .child(div().flex_none().text_size(px(12.)).text_color(theme::text_muted()).child("AUD")),
        );
        if self.loading || !self.status.is_empty() {
            body = body.child(div().text_size(px(12.)).text_color(theme::text_muted()).child(self.status.clone()));
        }
        if self.pending_return.is_some() {
            body = body.child(
                button("discover-return", ButtonKind::Glass, tr!("Refresh library"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_account(cx))),
            );
        }
        if !self.ready {
            return body.child(tr!("Loading preferences…"));
        }
        if self.settings {
            let rows = self.settings_rows(cx);
            return body.children(rows.into_iter().map(|row| {
                let id = row.id.clone();
                let text = match row.value {
                    Value::Toggle(on) => format!("{}  ·  {}", row.label, if on { tr!("On") } else { tr!("Off") }),
                    _ => row.label.to_string(),
                };
                let text = row.desc.as_ref().map_or(text.clone(), |d| format!("{text}  ·  {d}"));
                button(SharedString::from(format!("desktop-{id}")), ButtonKind::Glass, text)
                    .on_click(cx.listener(move |this, _, _, cx| this.setting(id.as_ref(), cx)))
            }));
        }
        if let Some(game) = self.selected_game(cx) {
            let wish = game.product.clone();
            let check = game.product.clone();
            let wished = self.prefs.wishlist.contains(&wish);
            let action = game.clone();
            return body
                .child(button("discover-back", ButtonKind::Glass, tr!("Back")).on_click(cx.listener(|this, _, _, cx| {
                    this.back(cx);
                })))
                .child(self.hero(&game, false, cx))
                .child(self.title(game.title.clone(), 28.))
                .child(div().text_color(theme::text_muted()).child(format!("{} · {}", game.product.store.name(), game.release)))
                .child(game.description.clone())
                .child(self.title(tr!("Official offers"), 21.))
                .child(self.price_block(&game, true, false))
                .children(Self::claim_until(&game).map(|expiry| div().child(expiry)))
                .child(
                    game.price_checked_at
                        .or(game.checked_at)
                        .and_then(|t| chrono::DateTime::from_timestamp(t as i64, 0))
                        .map(|t| format!("{} UTC", t.format("%Y-%m-%d %H:%M")))
                        .unwrap_or_else(|| tr!("Not checked").into()),
                )
                .child(self.title(tr!("Alternative storefront offers"), 21.))
                .children(self.alternative_game(&game, cx).map(|alt| {
                    let product = alt.product.clone();
                    button("discover-alt", ButtonKind::Glass, format!("{} · {}", alt.product.store.name(), Self::game_price(&alt)))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_game(product.clone(), cx)))
                }))
                .when(self.alternative_game(&game, cx).is_none(), |d| d.child(tr!("No verified alternatives")))
                .child(tr!("Prices and availability may change."))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            button("discover-action", ButtonKind::Primary, self.action_label(&game))
                                .on_click(cx.listener(move |this, _, _, cx| this.action(&action, cx))),
                        )
                        .child(
                            button(
                                "discover-add",
                                ButtonKind::Glass,
                                if wished { tr!("Remove from wishlist") } else { tr!("Add to wishlist") },
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.wish(wish.clone(), cx))),
                        )
                        .child(
                            button("discover-price", ButtonKind::Glass, tr!("Check listing"))
                                .on_click(cx.listener(move |this, _, _, cx| this.check(check.clone(), cx))),
                        ),
                );
        }
        let games = self.games(cx);
        if self.wishlist || !self.query.trim().is_empty() {
            return body.child(self.shelf(
                "discover-results",
                if self.wishlist { tr!("Wishlist") } else { tr!("Search results") },
                &games,
                tr!("No matching games"),
                cx,
            ));
        }
        if let Some(game) = self.spotlight(&games) {
            body = body.child(self.hero(&game, false, cx));
        }
        for row in self.home_shelves(&games, cx) {
            body = body.child(self.shelf(row.id, row.title, &row.games, row.empty, cx));
        }
        body.child(self.title(tr!("Explore storefronts"), 21.)).child(div().flex().flex_wrap().gap(px(8.)).children(
            self.store_rows(cx).into_iter().filter(|s| self.filter.is_none_or(|f| f == *s)).map(|store| {
                button(
                    SharedString::from(format!("discover-store-{store:?}")),
                    ButtonKind::Glass,
                    format!("{} · {}", store.name(), self.store_status(store, cx)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.visible(store, cx) {
                        cx.open_url(store.website());
                    }
                }))
            }),
        ))
    }

    fn store_status(&self, store: Store, cx: &App) -> &'static str {
        if store == Store::Xbox && !cfg!(windows) {
            tr!("Windows PC subscription · Website only")
        } else if store == Store::Xbox || store == Store::Amazon {
            tr!("Subscription / claim website")
        } else if stores::connected(store_page(store), cx) {
            tr!("Connected")
        } else {
            tr!("Not connected")
        }
    }

    fn store_rows(&self, cx: &App) -> Vec<Store> {
        let mut stores: Vec<_> = Store::ALL.into_iter().filter(|s| self.visible(*s, cx)).collect();
        stores.sort_by_key(|s| !stores::connected(store_page(*s), cx));
        stores
    }

    fn settings_rows(&self, cx: &App) -> Vec<Row> {
        let mut rows = vec![Row::toggle("connected", tr!("Connected only"), self.prefs.connected_only)];
        for store in Store::ALL {
            let connected = stores::connected(store_page(store), cx);
            let detail = if store == Store::Epic {
                tr!("Free-to-keep giveaways")
            } else if matches!(store, Store::Gog | Store::Steam) {
                tr!("Australian prices & offers")
            } else if store == Store::Xbox && !cfg!(windows) {
                tr!("Website only · PC Game Pass requires Windows")
            } else {
                tr!("Official website only · No verified live feed")
            };
            rows.push(
                Row::toggle(format!("enable:{store:?}"), store.name(), !self.prefs.disabled.contains(&store))
                    .desc(format!("{} · {detail}", if connected { tr!("Connected") } else { tr!("Not connected") })),
            );
        }
        rows
    }

    fn setting(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.ready {
            return;
        }
        if id == "connected" {
            self.prefs.connected_only = !self.prefs.connected_only;
        } else if let Some(store) = Store::ALL.into_iter().find(|s| id == format!("enable:{s:?}")) {
            if !self.prefs.disabled.remove(&store) {
                self.prefs.disabled.insert(store);
            }
        }
        if self.filter.is_some_and(|s| !self.visible(s, cx)) {
            self.filter = None;
        }
        let visible: Vec<_> = Store::ALL.into_iter().filter(|s| self.visible(*s, cx)).collect();
        self.queued.retain(|p| visible.contains(&p.store));
        self.art_queue.retain(|p| visible.contains(&p.store));
        self.feed_queue.retain(|kind| visible.contains(&kind.store()));
        self.save(cx);
        cx.notify();
    }

    fn console_rows(&self, cx: &App) -> Vec<Row> {
        if !self.ready {
            return vec![Row::info("loading", tr!("Loading preferences…"), "")];
        }
        if self.settings {
            return self.settings_rows(cx);
        }
        if let Some(game) = self.selected_game(cx) {
            let mut rows = vec![
                Row::header(game.title.clone()),
                Row::info("price", game.product.store.name(), Self::game_price(&game)),
                Row::info(
                    "checked",
                    tr!("Last checked (UTC)"),
                    game.price_checked_at
                        .or(game.checked_at)
                        .and_then(|t| chrono::DateTime::from_timestamp(t as i64, 0))
                        .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
                        .unwrap_or_else(|| tr!("Not checked").into()),
                ),
                Row::info("release", tr!("Release"), game.release.clone()),
                Row::action("action", self.action_label(&game)).desc(self.status_line(&game)),
                Row::action("check", tr!("Check listing")),
                Row::action(
                    "wish",
                    if self.prefs.wishlist.contains(&game.product) { tr!("Remove from wishlist") } else { tr!("Add to wishlist") },
                ),
            ];
            if let Some(expiry) = Self::claim_until(&game) {
                rows.insert(2, Row::info("expiry", tr!("Free to keep"), expiry));
            }
            rows.push(Row::header(tr!("Alternative storefront offers")));
            if let Some(alt) = self.alternative_game(&game, cx) {
                rows.push(Row::action("alternative", alt.product.store.name()).desc(Self::game_price(&alt)));
            } else {
                rows.push(Row::info("alternative-none", tr!("No verified alternatives"), ""));
            }
            return rows;
        }
        Vec::new()
    }

    fn browse_rows(&self, cx: &App) -> Vec<BrowseRow> {
        let row = |title, items, empty| BrowseRow { title, items, empty };
        let mut controls = vec![
            BrowseItem::Control("search", tr!("Search")),
            BrowseItem::Control("settings", tr!("Stores & filters")),
            BrowseItem::Control("wishlist", if self.wishlist { tr!("All games") } else { tr!("Wishlist") }),
        ];
        if [Store::Steam, Store::Gog, Store::Epic].into_iter().any(|s| self.included(s, cx)) {
            controls.push(BrowseItem::Control("load", tr!("Refresh")));
        }
        if self.pending_return.is_some() {
            controls.push(BrowseItem::Control("return", tr!("Refresh library")));
        }
        let mut rows = vec![row("", controls, "")];
        let stores = self.store_rows(cx);
        rows.push(row(
            "",
            std::iter::once(BrowseItem::Filter(None)).chain(stores.iter().map(|s| BrowseItem::Filter(Some(*s)))).collect(),
            "",
        ));
        let games = self.games(cx);
        let browsing = !self.wishlist && self.query.trim().is_empty();
        if browsing {
            // Keep the hero row structurally stable while asynchronously
            // populating the shelves, preserving controller focus.
            rows.push(row("", self.spotlight(&games).map(BrowseItem::Hero).into_iter().collect(), ""));
            for shelf in self.home_shelves(&games, cx) {
                rows.push(row(shelf.title, shelf.games.into_iter().map(|g| BrowseItem::Card(g, shelf.offers)).collect(), shelf.empty));
            }
            rows.push(row(
                tr!("Explore storefronts"),
                stores.into_iter().filter(|s| self.filter.is_none_or(|f| f == *s)).map(BrowseItem::Store).collect(),
                tr!("No enabled storefronts"),
            ));
        } else {
            rows.push(row(
                if self.wishlist { tr!("Wishlist") } else { tr!("Search results") },
                games.into_iter().map(|g| BrowseItem::Card(g, false)).collect(),
                tr!("No matching games"),
            ));
        }
        rows
    }

    fn browse_activate(&mut self, item: BrowseItem, window: &mut Window, cx: &mut Context<Self>) {
        match item {
            BrowseItem::Control(id, _) => self.activate(id, window, cx),
            BrowseItem::Filter(store) => {
                self.filter = store;
                self.selected = None;
                self.focus.column = 0;
                self.start_home(false, cx);
            }
            BrowseItem::Hero(game) | BrowseItem::Card(game, _) => self.open_game(game.product, cx),
            BrowseItem::Store(store) => {
                if self.visible(store, cx) {
                    cx.open_url(store.website());
                }
            }
        }
        cx.notify();
    }

    fn browse_button(&self, item: &BrowseItem, focused: bool, id: String, cx: &mut Context<Self>) -> AnyElement {
        match item {
            BrowseItem::Hero(game) => self.hero(game, focused, cx).into_any_element(),
            BrowseItem::Card(game, offer) => self.card(game, focused, *offer, cx).into_any_element(),
            _ => {
                let label = match item {
                    BrowseItem::Control(_, label) => (*label).into(),
                    BrowseItem::Filter(store) => store.map_or(tr!("All stores"), Store::name).into(),
                    BrowseItem::Store(store) => format!("{} · {}", store.name(), self.store_status(*store, cx)),
                    _ => unreachable!(),
                };
                let active = matches!(item, BrowseItem::Filter(store) if *store == self.filter);
                let action = item.clone();
                button(id, if active { ButtonKind::Primary } else { ButtonKind::Glass }, label)
                    .flex_none()
                    .border_2()
                    .border_color(if focused { theme::accent().into() } else { theme::ink_a(0.) })
                    .on_click(cx.listener(move |this, _, window, cx| this.browse_activate(action.clone(), window, cx)))
                    .into_any_element()
            }
        }
    }

    fn render_browse_console(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let rows = self.browse_rows(cx);
        let lengths: Vec<usize> = rows.iter().map(|r| r.items.len()).collect();
        self.focus.clamp(&lengths);
        self.shelf_scrolls.resize_with(rows.len(), ScrollHandle::new);
        let focus = self.focus;
        div()
            .id("discover-tv-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.browse_scroll)
            .flex()
            .flex_col()
            .gap(u(10.))
            .children(rows.iter().enumerate().map(|(i, row)| {
                let mut area = div().flex().flex_col().flex_none().gap(u(6.)).w_full();
                if !row.title.is_empty() {
                    area = area.child(
                        div().flex().items_center().justify_between().child(self.title(row.title, 21.)).children(
                            (row.title == tr!("Trending · Steam most played worldwide"))
                                .then(|| self.chart_note())
                                .flatten()
                                .map(|note| div().text_size(px(12.)).text_color(theme::text_muted()).child(note)),
                        ),
                    );
                }
                if row.items.is_empty() {
                    return area.child(div().text_color(theme::text_muted()).child(row.empty));
                }
                let row_view = div()
                    .id(format!("discover-tv-row-{i}"))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(u(10.))
                    .overflow_x_scroll()
                    .track_scroll(&self.shelf_scrolls[i])
                    .children(row.items.iter().enumerate().map(|(j, item)| {
                        self.browse_button(
                            item,
                            focus.row == i && focus.column == j && !self.layer.is_open(),
                            format!("discover-tv-item-{i}-{j}"),
                            cx,
                        )
                    }));
                area.child(row_view)
            }))
    }

    fn browse_pad(&mut self, pad: Pad, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if pad == Pad::Y {
            self.activate("search", window, cx);
            return true;
        }
        let rows = self.browse_rows(cx);
        let lengths: Vec<_> = rows.iter().map(|r| r.items.len()).collect();
        self.focus.clamp(&lengths);
        match pad {
            Pad::Up => self.focus.move_by(&lengths, -1, 0),
            Pad::Down => self.focus.move_by(&lengths, 1, 0),
            Pad::Left => self.focus.move_by(&lengths, 0, -1),
            Pad::Right => self.focus.move_by(&lengths, 0, 1),
            Pad::A => {
                if let Some(item) = rows.get(self.focus.row).and_then(|r| r.items.get(self.focus.column)).cloned() {
                    self.browse_activate(item, window, cx);
                }
                return true;
            }
            _ => return false,
        }
        self.browse_scroll.scroll_to_item(self.focus.row);
        if let Some(scroll) = self.shelf_scrolls.get(self.focus.row) {
            scroll.scroll_to_item(self.focus.column);
        }
        cx.notify();
        true
    }

    fn activate(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match id {
            "search" => {
                console::layers::open_osk(&mut self.layer, tr!("Search Discover"), &self.query, window, cx, |this, text, window, cx| {
                    this.query = text.clone();
                    this.search_results.clear();
                    this.input.update(cx, |i, cx| i.set_value(text, window, cx));
                    this.nav.reset();
                    this.search(cx);
                })
            }
            "settings" => {
                self.settings = true;
                self.nav.reset();
            }
            "wishlist" => {
                self.wishlist = !self.wishlist;
                self.nav.reset();
            }
            "load" => self.check_shelf(cx),
            "return" => self.refresh_account(cx),
            "alternative" => {
                if let Some(alt) = self.selected_game(cx).and_then(|g| self.alternative_game(&g, cx)) {
                    self.open_game(alt.product, cx);
                }
            }
            "action" | "check" | "wish" => {
                if let Some(game) = self.selected_game(cx) {
                    match id {
                        "action" => self.action(&game, cx),
                        "check" => self.check(game.product, cx),
                        _ => self.wish(game.product, cx),
                    }
                }
            }
            _ => {
                if let Some(id) = id.strip_prefix("game:").and_then(|id| id.rsplit(':').next()) {
                    if let Some(game) = self.games(cx).into_iter().find(|g| g.product.id == id) {
                        self.open_game(game.product, cx);
                    }
                } else if let Some(store) = self.store_rows(cx).into_iter().find(|s| id == format!("store:{s:?}")) {
                    cx.open_url(store.website());
                }
            }
        }
        cx.notify();
    }

    fn render_console(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let content = if self.settings || self.selected_game(cx).is_some() || !self.ready {
            let rows = self.console_rows(cx);
            let list = self.nav.render_cards("discover-console-list", &rows, !self.layer.is_open());
            let game = self.selected_game(cx);
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap(u(16.))
                .children(game.as_ref().map(|g| {
                    div()
                        .w(u(420.))
                        .flex()
                        .flex_col()
                        .gap(u(16.))
                        .child(self.hero(g, false, cx))
                        .child(g.description.clone())
                        .child(g.release.clone())
                }))
                .child(div().flex_1().min_w_0().child(list))
                .into_any_element()
        } else {
            self.render_browse_console(cx).into_any_element()
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(u(58.))
                    .px(u(46.))
                    .gap(u(24.))
                    .child(kit::wordmark(&stores::title().to_uppercase()))
                    .child(stores::console_tabs(Page::Discover))
                    .child(div().flex_1())
                    .child(kit::clock()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(u(8.))
                    .flex_1()
                    .min_h_0()
                    .px(u(36.))
                    .pb(u(12.))
                    .child(
                        div().flex().items_center().justify_between().child(self.title(tr!("Discover"), 28.)).child(
                            div()
                                .flex()
                                .items_center()
                                .gap(u(12.))
                                .text_color(theme::text_muted())
                                .text_size(px(13.))
                                .when(!self.status.is_empty(), |d| d.child(self.status.clone()))
                                .child(tr!("Australia · AUD · Experimental")),
                        ),
                    )
                    .child(content),
            )
            .children(self.layer.view())
            .into_any_element()
    }
}

impl Render for DiscoverPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if console::active() {
            return self.render_console(cx);
        }
        let body = self.desktop(cx);
        stores::sheet("discover-page", Page::Discover, tr!("Your next game · Experimental storefront · Australia"), cx, body)
            .into_any_element()
    }
}

impl PadTarget for DiscoverPage {
    fn on_pad(&mut self, pad: Pad, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.layer.pad(pad, window, cx) {
            cx.notify();
            return true;
        }
        if pad == Pad::B && self.back(cx) {
            return true;
        }
        if let Some(next) = stores::switch(Page::Discover, pad) {
            cx.emit(PageEvent::Navigate(next));
            return true;
        }
        if !self.settings && self.selected_game(cx).is_none() && self.ready {
            return self.browse_pad(pad, window, cx);
        }
        let rows = self.console_rows(cx);
        let used = match self.nav.on_pad(pad, &rows) {
            Outcome::Activate(id) => {
                self.activate(id.as_ref(), window, cx);
                true
            }
            Outcome::Changed(id, Value::Toggle(_)) => {
                self.setting(id.as_ref(), cx);
                true
            }
            Outcome::Ignored => false,
            _ => true,
        };
        cx.notify();
        used
    }
    fn hints(&self, cx: &App) -> Vec<Hint> {
        self.layer.hints(cx).unwrap_or_else(|| {
            vec![
                console::hint(Btn::A, tr!("Select")),
                console::hint(Btn::B, tr!("Back")),
                console::hint(Btn::Bumpers, tr!("Stores")),
                console::hint(Btn::Y, tr!("Search")),
            ]
        })
    }
}
