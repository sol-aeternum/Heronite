//! Opt-in native Discover experiment. All state and cache files are private
//! to this page; the Collection is only read, and actions go through its host.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use futures::StreamExt;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use heronite_data::{json_store, Library};
use heronite_discover::{
    alternative, fixtures, Currency, Feed, FeedKind, FxRates, Game, Gog, OwnershipSnapshot, Placement, Preferences, Product, Provider,
    Region, ShelfFocus, Steam, Store,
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

fn verified_art_url(game: &Game) -> Option<String> {
    game.art_url.clone().or_else(|| {
        (game.product.store == Store::Steam && game.product.valid() && game.checked_at.is_some())
            .then(|| heronite_data::art::steam_hero_download_urls(&game.product.id)[1].clone())
    })
}

fn region_file(dir: &std::path::Path, region: Region, kind: &str) -> PathBuf {
    // Preserve the original Australian cache; US data never overwrites it.
    let name = if region == Region::Australia { format!("{kind}.json") } else { format!("{kind}-{}.json", region.country()) };
    dir.join(name)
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

fn store_url(store: Store, region: Region) -> &'static str {
    if store == Store::Xbox && region == Region::UnitedStates {
        "https://www.xbox.com/en-US/xbox-game-pass/pc-game-pass"
    } else {
        store.website()
    }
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

/// Installed or account access is not necessarily a permanent license.
fn checked_recently(stamp: Option<&str>, max_age: i64) -> bool {
    let Some(stamp) = stamp.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()) else { return false };
    (0..=max_age).contains(&(now() as i64 - stamp.timestamp()))
}

pub(crate) fn gog_verified(lib: &Library, cx: &App) -> bool {
    // Logout intentionally retains installed entries. Only a successful
    // refresh of the current account in this process can verify entitlement.
    crate::services::downloads_started(cx).is_some_and(|svc| {
        let st = svc.read(cx).store(crate::services::downloads::Store::Gog);
        st.account.logged_in
            && !st.account.expired
            && !st.logging_in
            && !st.refreshing
            && st.library_verified_at.is_some_and(|time| {
                let Ok(time) = time.duration_since(UNIX_EPOCH) else { return false };
                let Some(stamp) = lib.gog_library_checked_at().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()) else {
                    return false;
                };
                checked_recently(lib.gog_library_checked_at(), 86400) && (time.as_secs() as i64 - stamp.timestamp()).abs() <= 300
            })
    })
}

pub(crate) fn steam_owned(lib: &Library, id: &str, cx: &App) -> Option<(String, bool, bool)> {
    use crate::services::steam_library::SteamState;
    let active = crate::services::steam_library_started(cx).is_some_and(|svc| svc.read(cx).state() == SteamState::Connected);
    if !active || !checked_recently(lib.steam_library_checked_at(), 3600) {
        return None;
    }
    let access = lib.owned_steam_product(id)?;
    // Never use Collection's heuristic cross-store SteamLink/twin.
    lib.games
        .iter()
        .find(|g| !g.hidden && g.family.is_none() && g.steam_link.is_none() && g.steam_launch_id.as_deref() == Some(id))
        .map(|g| (g.key.clone(), access.installed, false))
}

#[derive(Clone)]
enum BrowseItem {
    Control(&'static str, &'static str),
    Filter(Option<Store>),
    Hero(Game),
    HeroPlaceholder,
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

#[derive(Clone)]
enum MetaWork {
    Feed(FeedKind),
    Product(Product, Option<Product>),
    GogPrice(Product),
    Search(String),
}

enum MetaResult {
    Feed(Feed),
    Product(Box<Game>),
    GogPrice(Option<heronite_discover::Price>),
    Search(Vec<Game>),
}

fn load_snapshot() -> OwnershipSnapshot {
    let Some(path) = std::env::var_os("HERONITE_DISCOVER_STEAM_SNAPSHOT") else { return OwnershipSnapshot::default() };
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        log::warn!("Discover ownership snapshot must be an absolute path");
        return OwnershipSnapshot::default();
    }
    let read = || -> Result<OwnershipSnapshot, String> {
        use std::io::Read;
        let mut contents = Vec::new();
        let meta = std::fs::symlink_metadata(&path).map_err(|_| "Cannot stat ownership snapshot")?;
        if !meta.is_file() || meta.len() > 128 * 1024 {
            return Err("Ownership snapshot must be a small regular file".into());
        }
        let file = std::fs::File::open(path).map_err(|_| "Cannot open ownership snapshot")?;
        file.take(128 * 1024 + 1).read_to_end(&mut contents).map_err(|_| "Cannot read ownership snapshot")?;
        OwnershipSnapshot::parse(&contents)
    };
    match read() {
        Ok(snapshot) => snapshot,
        Err(e) => {
            log::warn!("Discover: {e}");
            OwnershipSnapshot::default()
        }
    }
}

pub struct DiscoverPage {
    dir: PathBuf,
    lib: Option<Arc<Library>>,
    prefs: Preferences,
    rates: Option<FxRates>,
    fx_retry: u64,
    region_generation: u64,
    currency_open: bool,
    region_open: bool,
    art_audit_active: bool,
    textures: RefCell<crate::images::ImageStore>,
    visible_art: Rc<RefCell<BTreeSet<Product>>>,
    texture_requests: RefCell<BTreeMap<SharedString, (Product, Instant)>>,
    gog_account_verified: bool,
    steam_access_fresh: bool,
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
    meta_active: BTreeSet<Store>,
    art_active: BTreeSet<Product>,
    art_retry: BTreeMap<Product, u64>,
    provider_retry: BTreeMap<Store, u64>,
    price_queue: VecDeque<Product>,
    dlc_parents: BTreeMap<Product, Product>,
    snapshot: OwnershipSnapshot,
    pending_search: Option<String>,
    hero_product: Option<Product>,
    hero_hovered: bool,
    hero_window_active: bool,
    hero_interaction: Instant,
    started: Instant,
    layout_reported: bool,
    hero_art_reported: bool,
    offer_reported: bool,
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
        let started = Instant::now();
        let dir = ctx.data_paths.root.join("experiment-discover");
        let (textures, mut texture_rx) = crate::images::ImageStore::discover(dir.join("decoded"));
        cx.spawn(async move |this, cx| {
            while let Some(first) = texture_rx.next().await {
                let mut batch = vec![first];
                while let Ok(more) = texture_rx.try_recv() {
                    batch.push(more);
                }
                if this
                    .update(cx, |this, cx| {
                        for item in batch {
                            let id = match &item {
                                crate::images::Loaded::Texture((id, ..)) => Some(id.clone()),
                                _ => None,
                            };
                            this.textures.get_mut().on_loaded(item);
                            if let Some(id) = id {
                                if let Some((product, started)) = this.texture_requests.get_mut().remove(&id) {
                                    let failed = this.textures.get_mut().is_failed(&id);
                                    log::info!(
                                        "Discover decoded texture {id} {} ms {}",
                                        started.elapsed().as_millis(),
                                        if failed { "error" } else { "ready (not presented)" }
                                    );
                                    if failed && this.art_ready.remove(&product) {
                                        this.textures.get_mut().invalidate(&[Self::texture_prefix(&product)]);
                                        this.art_retry.insert(product, now() + 300);
                                    }
                                }
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let input = fields::new_input(window, cx, "", tr!("Search Discover"));
        cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| match event {
            InputEvent::Change => {
                this.query = input.read(cx).value().to_string();
                this.search_results.clear();
                this.selected = None;
                this.cancel_queued();
                if this.query.trim().is_empty() {
                    this.start_home(false, cx);
                }
                this.hero_interaction = Instant::now();
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.search(cx),
            _ => {}
        })
        .detach();
        stores::watch(cx);
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            this.hero_window_active = window.is_window_active();
            this.hero_interaction = Instant::now();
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
            let (prefs, games, feeds, art, snapshot, rates) = cx
                .background_spawn(async move {
                    let prefs = json_store::read::<Preferences>(&read_dir.join("preferences.json"));
                    let region = prefs.as_ref().map(|p| p.region).unwrap_or_default();
                    let games = json_store::read::<Vec<Game>>(&region_file(&read_dir, region, "listings"));
                    let feeds = json_store::read::<BTreeMap<FeedKind, Feed>>(&region_file(&read_dir, region, "feeds"));
                    let rates = json_store::read::<Option<FxRates>>(&read_dir.join("fx.json")).ok().flatten();
                    let art = fixtures()
                        .into_iter()
                        .chain(games.as_ref().ok().into_iter().flatten().cloned())
                        .filter(|g| g.product.valid() && art_path(&read_dir, &g.product).is_file())
                        .map(|g| g.product)
                        .collect::<BTreeSet<_>>();
                    (prefs, games, feeds, art, load_snapshot(), rates)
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
                this.snapshot = snapshot;
                this.update_entitlement(cx);
                this.rates = rates;
                this.check_fx(cx);
                log::info!("Discover cache ready in {} ms", this.started.elapsed().as_millis());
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
        let mut expiry_check = Instant::now();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if this
                .update(cx, |this, cx| {
                    if this.shown {
                        if heronite_discover::carousel_autoplay(
                            theme::animations(),
                            this.browsing() && this.hero_window_active,
                            this.hero_hovered,
                            console::active() && this.focus.row == 2,
                            this.hero_interaction.elapsed().as_secs(),
                        ) {
                            this.cycle_hero(1, cx);
                        }
                        // Refresh display expiry and retry relevant artwork only.
                        if expiry_check.elapsed() >= Duration::from_secs(30) {
                            expiry_check = Instant::now();
                            this.audit_art(cx);
                            this.check_fx(cx);
                            cx.notify();
                        }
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
            rates: None,
            fx_retry: 0,
            region_generation: 0,
            currency_open: false,
            region_open: false,
            art_audit_active: false,
            textures: RefCell::new(textures),
            visible_art: Rc::new(RefCell::new(BTreeSet::new())),
            texture_requests: RefCell::new(BTreeMap::new()),
            gog_account_verified: false,
            steam_access_fresh: false,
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
            meta_active: BTreeSet::new(),
            art_active: BTreeSet::new(),
            art_retry: BTreeMap::new(),
            provider_retry: BTreeMap::new(),
            price_queue: VecDeque::new(),
            dlc_parents: BTreeMap::new(),
            snapshot: OwnershipSnapshot::default(),
            pending_search: None,
            hero_product: None,
            hero_hovered: false,
            hero_window_active: window.is_window_active(),
            hero_interaction: Instant::now(),
            started,
            layout_reported: false,
            hero_art_reported: false,
            offer_reported: false,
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
            self.cancel_queued();
            self.hero_hovered = false;
        } else if self.ready {
            self.start_home(false, cx);
            self.audit_art(cx);
        }
    }

    pub fn set_library(&mut self, lib: Option<Arc<Library>>, cx: &mut Context<Self>) {
        self.lib = lib;
        self.update_entitlement(cx);
        if self.ready && self.browsing() {
            self.enqueue_owned_dlc(cx);
            self.next_listing(cx);
        }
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

    fn merge(&mut self, mut game: Game) {
        if game.price.as_ref().is_some_and(|p| p.currency != self.prefs.region.currency()) {
            game.price = None;
            game.price_checked_at = None;
            game.giveaway = None;
        }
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
                self.textures.get_mut().invalidate(&[Self::texture_prefix(&removed.product)]);
                self.evicted_art.push(art_path(&self.dir, &removed.product));
            }
            self.games.push(game);
        }
    }

    fn busy(&self) -> bool {
        !self.meta_active.is_empty() || !self.art_active.is_empty() || !self.feed_queue.is_empty() || !self.queued.is_empty()
    }

    fn browsing(&self) -> bool {
        self.shown && self.selected.is_none() && !self.settings && !self.wishlist && self.query.trim().is_empty()
    }

    fn cancel_queued(&mut self) {
        self.queued.clear();
        self.feed_queue.clear();
        self.art_queue.clear();
        self.price_queue.clear();
        self.pending_search = None;
    }

    fn wanted(&self, product: &Product, cx: &App) -> bool {
        heronite_discover::request_in_scope(
            product,
            self.shown,
            self.browsing(),
            self.filter,
            self.selected.as_ref(),
            self.visible(product.store, cx),
        )
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        if !self.shown || !self.included(Store::Steam, cx) || self.query.trim().is_empty() || self.query.chars().count() > 100 {
            return;
        }
        if self.search_retry > now() {
            self.status = tr!("Please wait before checking again").into();
            cx.notify();
            return;
        }
        self.cancel_queued();
        self.pending_search = Some(self.query.clone());
        self.next_listing(cx);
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
        let rates = self.rates.clone();
        let evicted_art = std::mem::take(&mut self.evicted_art);
        let dir = self.dir.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let result = json_store::write(&dir.join("preferences.json"), &prefs)
                        .and_then(|()| json_store::write(&region_file(&dir, prefs.region, "listings"), &games))
                        .and_then(|()| {
                            json_store::write(&region_file(&dir, prefs.region, "feeds"), &feeds)
                                .and_then(|()| json_store::write(&dir.join("fx.json"), &rates))
                        });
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

    fn enqueue_art(&mut self, product: Product, cx: &App) {
        if !self.wanted(&product, cx)
            || (!self.browsing() && self.selected.as_ref() != Some(&product))
            || self.art_ready.contains(&product)
            || self.art_active.contains(&product)
            || self.art_queue.contains(&product)
            || !heronite_discover::artwork_retry_due(
                now(),
                self.art_retry.get(&product).copied(),
                self.provider_retry.get(&product.store).copied(),
            )
        {
            return;
        }
        if self.games.iter().any(|g| {
            g.product == product
                && verified_art_url(g).is_some()
                && (!self.browsing() || self.commercially_eligible(g) || self.rank(&product).is_some() || self.eligible_dlc(g))
        }) {
            if self.spotlight(&self.games(cx)).is_some_and(|g| g.product == product) {
                self.art_queue.push_front(product);
            } else {
                self.art_queue.push_back(product);
            }
        }
    }

    fn enqueue_feed_products(&mut self, kind: FeedKind, cx: &App) {
        if !self.browsing() || !self.feed_fresh(kind) || !self.included(kind.store(), cx) {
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
            .filter(|e| e.placement == Placement::Trending || !self.prefs.hide_owned || !self.owned_base_or_alt(&e.product))
            .take(if self.extended_refresh { 32 } else { max_initial })
            .map(|e| e.product.clone())
            .collect();
        let freebies: Vec<_> = feed.giveaways.iter().filter(|g| g.is_giveaway(now())).map(|g| g.product.clone()).collect();
        for product in products {
            self.enqueue_product(product.clone());
            self.enqueue_art(product, cx);
        }
        for product in freebies {
            self.enqueue_art(product, cx);
        }
    }

    fn enqueue_owned_dlc(&mut self, cx: &App) {
        // A base app must be explicitly owned and the user must attest to a
        // complete DLC inventory for that exact base. No inference from a
        // missing library row, family sharing, a bundle or another DRM.
        if !self.browsing() || !self.included(Store::Steam, cx) {
            return;
        }
        let parents: Vec<Product> =
            self.snapshot.steam_owned_dlc.keys().take(3).map(|id| Product { store: Store::Steam, id: id.to_string() }).collect();
        let mut candidates = Vec::new();
        for parent in parents {
            if let Some(game) = self
                .games
                .iter()
                .find(|g| g.product == parent && g.dlc_catalog_checked && g.checked_at.is_some_and(|t| t <= now() && now() - t < 3600))
            {
                candidates.extend(
                    game.dlc_candidates
                        .iter()
                        .filter(|id| self.snapshot.missing_dlc(id, &parent))
                        .take(3)
                        .map(|id| (id.clone(), parent.clone())),
                );
            } else {
                self.enqueue_product(parent);
            }
        }
        for (id, parent) in candidates {
            self.dlc_parents.insert(id.clone(), parent);
            self.enqueue_product(id.clone());
            self.enqueue_art(id, cx);
        }
    }

    fn start_home(&mut self, extended: bool, cx: &mut Context<Self>) {
        if !self.ready || !self.browsing() {
            return;
        }
        self.extended_refresh = extended;
        self.hero_interaction = Instant::now();
        self.cancel_queued();
        // The first featured pair starts in parallel with Epic immediately;
        // cached art and feed entries remain usable while checks proceed.
        for game in fixtures() {
            if self.included(game.product.store, cx)
                && self.commercially_eligible(&game)
                && (extended || matches!(game.product.id.as_str(), "1903340" | "2125022825"))
            {
                self.enqueue_product(game.product.clone());
                self.enqueue_art(game.product, cx);
            }
        }
        for kind in FeedKind::ALL {
            if self.included(kind.store(), cx) {
                if self.feed_fresh(kind) {
                    self.enqueue_feed_products(kind, cx);
                } else {
                    self.feed_queue.push_back(kind);
                }
            }
        }
        self.enqueue_owned_dlc(cx);
        self.next_listing(cx);
    }

    fn check_shelf(&mut self, cx: &mut Context<Self>) {
        self.start_home(true, cx);
    }

    fn can_check(&self, product: &Product, cx: &App) -> bool {
        let time = now();
        self.wanted(product, cx)
            && matches!(product.store, Store::Steam | Store::Gog)
            && product.valid()
            && !self.retry_after.get(product).is_some_and(|until| *until > time)
            && !self.games.iter().any(|g| {
                &g.product == product
                    && g.checked_at.is_some_and(|t| t <= time && time - t < 3600)
                    && g.price_checked_at.is_some_and(|t| t <= time && time - t < 3600)
                    && (!product
                        .id
                        .parse::<u32>()
                        .is_ok_and(|id| product.store == Store::Steam && self.snapshot.steam_owned_dlc.contains_key(&id))
                        || g.dlc_catalog_checked)
                    && self.dlc_parents.get(product).is_none_or(|parent| g.dlc_parent.as_ref() == Some(parent))
            })
    }

    fn next_listing(&mut self, cx: &mut Context<Self>) {
        if !self.shown || !self.ready {
            self.cancel_queued();
            return;
        }
        // Independent lanes: at most one metadata request per store,
        // three total; artwork at most two jobs and one per store.
        for store in [Store::Steam, Store::Gog, Store::Epic] {
            if self.meta_active.contains(&store)
                || !self.visible(store, cx)
                || (!self.included(store, cx)
                    && !self.selected.as_ref().is_some_and(|p| p.store == store || alternative(p).is_some_and(|a| a.store == store)))
                || self.provider_retry.get(&store).is_some_and(|until| *until > now())
            {
                continue;
            }
            let mut work = None;
            if store == Store::Steam {
                if let Some(query) = self.pending_search.take().filter(|q| *q == self.query) {
                    work = Some(MetaWork::Search(query));
                }
            }
            if work.is_none() {
                // Prioritise the explicit selection or initial hero pair
                // before the rest of the index. No repeated warm checks.
                if let Some(i) = self.queued.iter().position(|p| {
                    p.store == store
                        && (self.selected.as_ref() == Some(p) || matches!(p.id.as_str(), "1903340" | "2125022825"))
                        && self.can_check(p, cx)
                }) {
                    let product = self.queued.remove(i).unwrap();
                    work = Some(MetaWork::Product(
                        product.clone(),
                        self.dlc_parents
                            .get(&product)
                            .cloned()
                            .or_else(|| self.games.iter().find(|g| g.product == product).and_then(|g| g.dlc_parent.clone())),
                    ));
                }
            }
            if work.is_none() {
                while let Some(i) = self.feed_queue.iter().position(|k| k.store() == store) {
                    let kind = self.feed_queue.remove(i).unwrap();
                    if (self.browsing() || self.selected.as_ref().is_some_and(|p| p.store == store))
                        && !self.feed_fresh(kind)
                        && self.feed_retry.get(&kind).is_none_or(|until| *until <= now())
                    {
                        work = Some(MetaWork::Feed(kind));
                        break;
                    }
                }
            }
            if work.is_none() {
                while let Some(i) = self.price_queue.iter().position(|p| p.store == store) {
                    let p = self.price_queue.remove(i).unwrap();
                    if self.wanted(&p, cx) {
                        work = Some(MetaWork::GogPrice(p));
                        break;
                    }
                }
            }
            if work.is_none() {
                while let Some(i) = self.queued.iter().position(|p| p.store == store) {
                    let p = self.queued.remove(i).unwrap();
                    if self.can_check(&p, cx) {
                        work = Some(MetaWork::Product(
                            p.clone(),
                            self.dlc_parents
                                .get(&p)
                                .cloned()
                                .or_else(|| self.games.iter().find(|g| g.product == p).and_then(|g| g.dlc_parent.clone())),
                        ));
                        break;
                    } else {
                        self.enqueue_art(p, cx);
                    }
                }
            }
            if let Some(work) = work {
                self.fetch_meta(store, work, cx);
            }
        }
        while self.art_active.len() < 2 {
            let Some(i) = self.art_queue.iter().position(|p| !self.art_active.iter().any(|a| a.store == p.store)) else { break };
            let p = self.art_queue.remove(i).unwrap();
            if self.wanted(&p, cx)
                && !self.art_ready.contains(&p)
                && heronite_discover::artwork_retry_due(now(), self.art_retry.get(&p).copied(), self.provider_retry.get(&p.store).copied())
            {
                if let Some(url) = self.games.iter().find(|g| g.product == p).and_then(verified_art_url) {
                    self.fetch_art(p, url, cx);
                }
            }
        }
        cx.notify();
    }

    fn fetch_meta(&mut self, store: Store, work: MetaWork, cx: &mut Context<Self>) {
        self.meta_active.insert(store);
        let region = self.prefs.region;
        let generation = self.region_generation;
        self.status = if matches!(&work, MetaWork::Search(_)) {
            tr!("Searching Steam…").into()
        } else {
            format!("{} · {}", store.name(), tr!("Refreshing discovery feeds…"))
        };
        cx.spawn(async move |this, cx| {
            let task = work.clone();
            let result = cx
                .background_spawn(async move {
                    let start = Instant::now();
                    let result = match task {
                        MetaWork::Feed(kind) => kind.fetch_region(now(), region).map(MetaResult::Feed),
                        MetaWork::Product(p, parent) => match (p.store, parent) {
                            (Store::Steam, Some(parent)) => Steam::dlc_region(&p.id, &parent, now(), region),
                            (Store::Steam, None) => Steam::product_region(&p.id, now(), region),
                            (Store::Gog, None) => Gog.product(&p.id, now()),
                            _ => Err("Provider unavailable".into()),
                        }
                        .map(|game| MetaResult::Product(Box::new(game))),
                        MetaWork::GogPrice(p) => heronite_discover::gog_price_region(&p.id, now(), region).map(MetaResult::GogPrice),
                        MetaWork::Search(query) => Steam::search_region(&query, region).map(MetaResult::Search),
                    };
                    log::info!(
                        "Discover request {store:?} metadata {} ms {}",
                        start.elapsed().as_millis(),
                        if result.is_ok() { "ok" } else { "error" }
                    );
                    result
                })
                .await;
            this.update(cx, |this, cx| {
                if this.region_generation != generation {
                    return;
                }
                if result.is_ok() {
                    this.status = tr!("Listing updated").into();
                }
                match result {
                    Ok(MetaResult::Feed(feed)) => {
                        let kind = feed.kind;
                        if kind == FeedKind::EpicGiveaways {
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
                        if let Some(p) = this.selected.clone().filter(|p| p.store == store) {
                            this.enqueue_art(p, cx);
                        }
                        this.save(cx);
                    }
                    Ok(MetaResult::Product(game)) => {
                        let p = game.product.clone();
                        this.merge(*game);
                        if this.wanted(&p, cx) {
                            if p.store == Store::Gog && !this.price_queue.contains(&p) {
                                this.price_queue.push_back(p.clone());
                            }
                            this.enqueue_art(p, cx);
                            this.enqueue_owned_dlc(cx);
                        }
                        this.save(cx);
                    }
                    Ok(MetaResult::GogPrice(price)) => {
                        if let MetaWork::GogPrice(p) = &work {
                            if let Some(game) = this.games.iter_mut().find(|g| &g.product == p) {
                                game.price = price;
                                game.price_checked_at = Some(now());
                            }
                        }
                        this.save(cx);
                    }
                    Ok(MetaResult::Search(results)) => {
                        this.search_retry = now() + 5;
                        if let MetaWork::Search(q) = &work {
                            if this.pending_search.as_ref() == Some(q) {
                                this.pending_search = None;
                            }
                            if this.shown && *q == this.query && this.included(Store::Steam, cx) {
                                this.search_results = results;
                                this.status = tr!("Search results · Open a listing to verify type and price").into();
                            }
                        }
                    }
                    Err(e) => {
                        log::warn!("Discover {store:?} metadata unavailable: {e}");
                        if e.starts_with("No verified ") || e.starts_with("Not a verified ") {
                            // Rejected candidates are not a provider outage;
                            // clear the refreshing status without a false error.
                            this.status = tr!("Listing updated").into();
                        } else {
                            this.status = format!("{} · {}", store.name(), tr!("Feed unavailable · Cached listings retained"));
                        }
                        if e.contains("429") || e.contains("503") {
                            this.provider_retry.insert(store, now() + 60);
                            this.queued.retain(|p| p.store != store);
                            this.feed_queue.retain(|k| k.store() != store);
                            this.price_queue.retain(|p| p.store != store);
                            this.art_queue.retain(|p| p.store != store);
                        }
                        match &work {
                            MetaWork::Feed(kind) => {
                                this.feed_retry.insert(*kind, now() + 300);
                            }
                            MetaWork::Product(p, _) | MetaWork::GogPrice(p) => {
                                this.retry_after.insert(p.clone(), now() + 300);
                            }
                            MetaWork::Search(q) => {
                                this.search_retry = now() + 300;
                                if this.query == *q && this.shown {
                                    this.status = tr!("Steam unavailable. Local results retained.").into();
                                }
                                if this.pending_search.as_ref() == Some(q) {
                                    this.pending_search = None;
                                }
                            }
                        }
                    }
                }
                // Artwork and other stores may progress immediately. Keep
                // this lane reserved for a small inter-request cooldown.
                this.next_listing(cx);
                cx.notify();
            })
            .ok();
            cx.background_executor().timer(Duration::from_millis(175)).await;
            this.update(cx, |this, cx| {
                this.meta_active.remove(&store);
                this.next_listing(cx);
            })
            .ok();
        })
        .detach();
    }

    fn check(&mut self, product: Product, cx: &mut Context<Self>) {
        if !self.wanted(&product, cx) {
            return;
        }
        if product.store == Store::Epic {
            if !self.feed_fresh(FeedKind::EpicGiveaways) && !self.feed_queue.contains(&FeedKind::EpicGiveaways) {
                self.feed_queue.push_front(FeedKind::EpicGiveaways);
            }
        } else if !self.queued.contains(&product) {
            self.queued.push_front(product.clone());
        }
        self.enqueue_art(product, cx);
        self.next_listing(cx);
    }

    fn fetch_art(&mut self, product: Product, art_url: String, cx: &mut Context<Self>) {
        self.art_active.insert(product.clone());
        let dir = self.dir.clone();
        cx.spawn(async move |this, cx| {
            let art_product = product.clone();
            let saved = cx
                .background_spawn(async move {
                    let start = Instant::now();
                    let path = art_path(&dir, &art_product);
                    let bytes = match art_product.store {
                        Store::Steam => {
                            let url = if art_product.id == "1903340" {
                                heronite_data::art::steam_hero_download_urls(&art_product.id)[1].clone()
                            } else {
                                art_url
                            };
                            heronite_discover::steam_artwork(&url, &art_product.id)
                        }
                        Store::Gog => heronite_discover::gog_artwork(&art_url),
                        Store::Epic => heronite_discover::epic_artwork(&art_url),
                        _ => Err("No art".into()),
                    };
                    let throttled = bytes.as_ref().err().is_some_and(|e| e.contains("429") || e.contains("503"));
                    let saved = bytes.is_ok_and(|bytes| {
                        use heronite_images::render::{render_to_file, RenderFit, RenderFormat, RenderSpec};
                        let raw = path.with_extension("download");
                        let (width, height) = if art_product.id == "1903340" { (1280, 480) } else { (960, 450) };
                        let result = std::fs::create_dir_all(&dir).is_ok()
                            && heronite_data::temps::write_atomic(&raw, &bytes, None).is_ok()
                            && render_to_file(
                                &raw,
                                &path,
                                &RenderSpec {
                                    width,
                                    height,
                                    fit: RenderFit::Cover,
                                    background: [16, 20, 24, 255],
                                    format: RenderFormat::Jpeg,
                                },
                            )
                            .is_ok();
                        let _ = std::fs::remove_file(raw);
                        result
                    });
                    log::info!(
                        "Discover request {:?} artwork {} ms {}",
                        art_product.store,
                        start.elapsed().as_millis(),
                        if saved { "ok" } else { "error" }
                    );
                    (saved, throttled)
                })
                .await;
            this.update(cx, |this, cx| {
                let (saved, throttled) = saved;
                this.art_active.remove(&product);
                if throttled {
                    this.provider_retry.insert(product.store, now() + 60);
                    this.queued.retain(|p| p.store != product.store);
                    this.feed_queue.retain(|k| k.store() != product.store);
                    this.price_queue.retain(|p| p.store != product.store);
                    this.art_queue.retain(|p| p.store != product.store);
                }
                if saved {
                    this.textures.get_mut().invalidate(&[Self::texture_prefix(&product)]);
                    this.art_ready.insert(product.clone());
                    this.art_retry.remove(&product);
                } else {
                    this.art_retry.insert(product.clone(), now() + 300);
                }
                this.next_listing(cx);
            })
            .ok();
        })
        .detach();
    }

    fn open_game(&mut self, product: Product, cx: &mut Context<Self>) {
        self.selected = Some(product.clone());
        self.cancel_queued();
        self.nav.reset();
        self.hero_interaction = Instant::now();
        self.hero_hovered = false;
        self.check(product.clone(), cx);
        if let Some(alt) = alternative(&product) {
            self.check(alt, cx);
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

    fn game_price(&self, game: &Game) -> String {
        if game.is_giveaway(now()) {
            return tr!("Free to keep").into();
        }
        if let Some(price) = game.current_price(now()) {
            return format!(
                "{}{}",
                self.display_price(price, price.final_price),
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

    fn display_price(&self, price: &heronite_discover::Price, cents: u64) -> String {
        heronite_discover::displayed(price, cents, self.prefs.currency, self.rates.as_ref(), now())
    }

    fn offer_text(&self, game: &Game, _cx: &App) -> String {
        let drm = match game.product.store {
            Store::Steam => "Steam",
            Store::Gog => "GOG · DRM-free",
            _ => game.product.store.name(),
        };
        let Some(price) = game.current_price(now()) else {
            let checked = game
                .price_checked_at
                .and_then(|t| chrono::DateTime::from_timestamp(t as i64, 0))
                .map(|d| format!(" · {}", d.format("%d %b %H:%M UTC")))
                .unwrap_or_default();
            return format!("{drm} · {}{checked}", self.game_price(game));
        };
        let native = heronite_discover::money(&price.currency, price.final_price);
        let shown = self.display_price(price, price.final_price);
        let checked = chrono::DateTime::from_timestamp(price.checked_at as i64, 0)
            .map(|d| d.format("%d %b %H:%M UTC").to_string())
            .unwrap_or_default();
        let fx = self.rates.as_ref().filter(|_| shown.starts_with('≈')).map(|r| format!(" · ECB {}", r.date)).unwrap_or_default();
        let amount = if shown == native { native } else { format!("{shown} ({native}){fx}") };
        format!("{drm} · {amount} · {checked}")
    }

    fn better_store(&self, game: &Game, cx: &App) -> Option<Store> {
        let alt = self.alternative_game(game, cx)?;
        heronite_discover::savings(game, &alt, self.prefs.region, now())?;
        (alt.current_price(now())?.final_price < game.current_price(now())?.final_price).then_some(alt.product.store)
    }

    fn comparison(&self, game: &Game, cx: &App) -> Option<String> {
        let alt = self.alternative_game(game, cx)?;
        let amount = heronite_discover::savings(game, &alt, self.prefs.region, now())?;
        let a = game.current_price(now())?;
        let b = alt.current_price(now())?;
        let store = if a.final_price < b.final_price { game.product.store } else { alt.product.store };
        Some(format!(
            "{} · {} · {} {}",
            tr!("Lowest verified listed price"),
            store.name(),
            tr!("Save"),
            heronite_discover::money(&a.currency, amount)
        ))
    }

    fn check_fx(&mut self, cx: &mut Context<Self>) {
        let time = now();
        if !self.ready
            || !self.shown
            || self.prefs.region.currency() == self.prefs.currency.code()
            || self.fx_retry > time
            || self.rates.as_ref().is_some_and(|r| r.fresh(time))
            || ![Store::Steam, Store::Gog, Store::Epic].into_iter().any(|s| self.visible(s, cx))
        {
            return;
        }
        self.fx_retry = time + 3600;
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { FxRates::fetch(now()) }).await;
            this.update(cx, |this, cx| {
                if let Ok(rates) = result {
                    this.rates = Some(rates);
                    this.save(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_currency(&mut self, currency: Currency, cx: &mut Context<Self>) {
        self.prefs.currency = currency;
        self.check_fx(cx);
        self.save(cx);
        cx.notify();
    }

    fn set_region(&mut self, region: Region, cx: &mut Context<Self>) {
        if region == self.prefs.region || !self.ready {
            return;
        }
        self.region_generation += 1;
        let generation = self.region_generation;
        self.prefs.region = region;
        self.ready = false;
        self.cancel_queued();
        // Wishlist identities/metadata survive a country change, never their
        // old commercial prices, claims or eligibility assertions.
        let wishlist: Vec<_> = self
            .games
            .iter()
            .filter(|g| self.prefs.wishlist.contains(&g.product))
            .cloned()
            .map(|mut g| {
                g.price = None;
                g.price_checked_at = None;
                g.giveaway = None;
                g.free_to_play = false;
                g
            })
            .collect();
        self.games = fixtures();
        for game in wishlist {
            self.merge(game);
        }
        self.feeds.clear();
        self.search_results.clear();
        self.retry_after.clear();
        self.feed_retry.clear();
        self.dlc_parents.clear();
        self.hero_product = None;
        let dir = self.dir.clone();
        cx.spawn(async move |this, cx| {
            let (games, feeds) = cx
                .background_spawn(async move {
                    (
                        json_store::read::<Vec<Game>>(&region_file(&dir, region, "listings")).unwrap_or_default(),
                        json_store::read::<BTreeMap<FeedKind, Feed>>(&region_file(&dir, region, "feeds")).unwrap_or_default(),
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                if generation != this.region_generation {
                    return;
                }
                for game in games {
                    this.merge(game);
                }
                this.feeds = feeds;
                this.ready = true;
                this.check_fx(cx);
                this.save(cx);
                this.start_home(false, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn audit_art(&mut self, cx: &mut Context<Self>) {
        if self.art_audit_active || !self.ready || !self.shown || !self.hero_window_active {
            return;
        }
        let mut products: Vec<_> = self.visible_art.borrow().iter().filter(|p| self.wanted(p, cx)).cloned().collect();
        if let Some(hero) = self.hero_product.as_ref() {
            products.sort_by_key(|p| p != hero);
        }
        // A late paint from the previous page can never escape the scope
        // guard, and this audit never walks the catalogue or refreshes feeds.
        if products.is_empty() {
            return;
        }
        self.art_audit_active = true;
        let dir = self.dir.clone();
        cx.spawn(async move |this, cx| {
            let files = cx
                .background_spawn(async move {
                    products
                        .into_iter()
                        .map(|p| {
                            let exists = art_path(&dir, &p).is_file();
                            (p, exists)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                this.art_audit_active = false;
                for (p, exists) in files {
                    if !this.wanted(&p, cx) || !this.visible_art.borrow().contains(&p) || this.art_active.contains(&p) {
                        continue;
                    }
                    if !exists {
                        this.art_ready.remove(&p);
                        this.textures.get_mut().invalidate(&[Self::texture_prefix(&p)]);
                    }
                    this.enqueue_art(p, cx);
                }
                this.next_listing(cx);
            })
            .ok();
        })
        .detach();
    }

    fn claim_until(game: &Game) -> Option<String> {
        let end = game.giveaway.as_ref().filter(|_| game.is_giveaway(now()))?.ends_at;
        let dt = chrono::DateTime::from_timestamp(end as i64, 0)?;
        Some(tr!("Claim by {date} UTC", date = dt.format("%d %b %H:%M").to_string()))
    }

    fn update_entitlement(&mut self, cx: &App) {
        self.gog_account_verified = self.lib.as_ref().is_some_and(|l| gog_verified(l, cx));
        self.steam_access_fresh = self.lib.as_ref().is_some_and(|l| checked_recently(l.steam_library_checked_at(), 3600))
            && crate::services::steam_library_started(cx)
                .is_some_and(|svc| svc.read(cx).state() == crate::services::steam_library::SteamState::Connected);
    }

    fn exact_owned(&self, product: &Product) -> bool {
        self.snapshot.owns(product)
            || self.lib.as_ref().is_some_and(|lib| match product.store {
                Store::Steam => false, // BIsOwned has no permanent entitlement/expiry contract.
                Store::Gog => self.gog_account_verified && lib.games.iter().any(|g| g.runner == "gog" && g.app_name == product.id),
                _ => false,
            })
    }

    fn owned_base_or_alt(&self, p: &Product) -> bool {
        self.exact_owned(p) || alternative(p).is_some_and(|p| self.exact_owned(&p))
    }

    fn commercially_eligible(&self, game: &Game) -> bool {
        heronite_discover::commercial_eligible(game, self.prefs.hide_owned, |p| self.exact_owned(p))
    }

    fn eligible_dlc(&self, game: &Game) -> bool {
        game.dlc_parent.as_ref().is_some_and(|p| self.snapshot.missing_dlc(&game.product, p))
            && !self.exact_owned(&game.product)
            && game.current_price(now()).is_some_and(|p| p.initial > 0 && p.final_price > 0 && p.discount_percent > 0)
    }

    fn ownership(&self, game: &Game) -> Option<(String, bool, bool)> {
        if game.dlc_parent.is_some() || (game.checked_at.is_none() && !fixtures().iter().any(|g| g.product == game.product)) {
            return None;
        }
        self.lib.as_ref().and_then(|lib| match game.product.store {
            Store::Steam if self.steam_access_fresh => {
                let access = lib.owned_steam_product(&game.product.id)?;
                lib.games
                    .iter()
                    .find(|g| {
                        !g.hidden && g.family.is_none() && g.steam_link.is_none() && g.steam_launch_id.as_deref() == Some(&game.product.id)
                    })
                    .map(|g| (g.key.clone(), access.installed, false))
            }
            Store::Gog => gog_owned(lib, &game.product.id)
                .filter(|g| g.store_installed() || self.gog_account_verified)
                .map(|g| (g.key.clone(), g.store_installed(), false)),
            _ => None,
        })
    }

    fn primary_game(&self, game: &Game, cx: &App) -> Game {
        if self.ownership(game).is_some() || self.exact_owned(&game.product) {
            return game.clone();
        }
        if let Some(alt) = self.alternative_game(game, cx) {
            if self.ownership(&alt).is_some() || self.exact_owned(&alt.product) || self.better_store(game, cx) == Some(alt.product.store) {
                return alt;
            }
        }
        game.clone()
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
                cx.open_url(&game.region_url(self.prefs.region));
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
            Some(_) if self.exact_owned(&game.product) => tr!("Owned · Not installed").into(),
            Some(_) => tr!("Steam library access · License duration unknown").into(),
            None if self.exact_owned(&game.product) => tr!("Owned · Launch availability unverified").into(),
            None if game.product.store == Store::Steam && self.lib.as_ref().is_some_and(|l| l.steam_shared_product(&game.product.id)) => {
                tr!("Family sharing · Not ownership").into()
            }
            None if game.product.store == Store::Steam
                && self.lib.as_ref().is_some_and(|l| l.owned_steam_product(&game.product.id).is_some()) =>
            {
                if self.steam_access_fresh {
                    tr!("Steam library access · License duration unknown").into()
                } else {
                    tr!("Cached Steam access · Not verified now").into()
                }
            }
            None if game.product.store == Store::Gog && self.lib.as_ref().is_some_and(|l| gog_owned(l, &game.product.id).is_some()) => {
                tr!("Cached GOG library · Ownership unverified").into()
            }
            None => self.game_price(game),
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
        let mut ranked: Vec<_> = games
            .iter()
            .filter(|g| g.dlc_parent.is_none() && g.price_checked_at.is_some() && self.rank(&g.product).is_some())
            .cloned()
            .collect();
        ranked.sort_by_key(|g| self.rank(&g.product));
        let commercial: Vec<_> = games.iter().filter(|g| self.commercially_eligible(g)).cloned().collect();
        let mut offers: Vec<_> = commercial.iter().filter(|g| g.is_giveaway(time)).cloned().collect();
        let deals = |store| {
            let mut deals: VecDeque<_> = commercial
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
        let subset = |f: fn(&Game) -> bool| commercial.iter().filter(|g| f(g)).cloned().collect::<Vec<_>>();
        let mut shelves = vec![
            row(
                "discover-trending",
                tr!("Trending · Steam most played worldwide"),
                ranked,
                if self.busy() && self.feed_fresh(FeedKind::SteamChart) {
                    tr!("Refreshing discovery feeds…")
                } else {
                    tr!("No current verified chart")
                },
                false,
            ),
            row("discover-offers", tr!("Offers & giveaways"), offers, tr!("No verified current discounts or giveaways"), true),
            row(
                "discover-dlc",
                tr!("Discounted DLC for your games"),
                games.iter().filter(|g| self.eligible_dlc(g)).cloned().collect(),
                tr!("No verified discounted DLC with known entitlement"),
                true,
            ),
            row(
                "discover-featured",
                tr!("Curated picks · not a ranking"),
                commercial.iter().filter(|g| curated.contains(&g.product)).cloned().collect(),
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
            "discover-dlc" => steam && !self.snapshot.steam_owned_dlc.is_empty(),
            "discover-giveaways" => epic,
            "discover-offers" => steam || gog || epic,
            "discover-featured" | "discover-upcoming" | "discover-new" => steam || gog,
            _ => true,
        });
        shelves
    }

    fn hero_candidates(&self, games: &[Game]) -> Vec<Game> {
        let mut candidates: Vec<_> = games
            .iter()
            .filter(|g| {
                self.commercially_eligible(g)
                    && g.checked_at.is_some_and(|t| t <= now() && now() - t < 3600)
                    && (g.current_price(now()).is_some() || (g.free_to_play && g.product.store == Store::Steam))
            })
            .cloned()
            .collect();
        candidates.sort_by_key(|g| {
            (
                !matches!(g.product.id.as_str(), "1903340" | "2125022825"),
                !g.is_giveaway(now()),
                std::cmp::Reverse(g.current_price(now()).map_or(0, |p| p.discount_percent)),
                g.product.clone(),
            )
        });
        let mut unique = BTreeSet::new();
        candidates.retain(|g| {
            if unique.contains(&g.product) {
                return false;
            }
            unique.insert(g.product.clone());
            if let Some(other) = alternative(&g.product) {
                unique.insert(other);
            }
            true
        });
        candidates.truncate(5);
        // Once visible, don't replace the current exact product while other
        // candidates arrive, unless it becomes ineligible (expiry/filter).
        if let Some(current) = &self.hero_product {
            if !candidates.iter().any(|g| &g.product == current) {
                if let Some(g) = games.iter().find(|g| {
                    &g.product == current
                        && self.commercially_eligible(g)
                        && g.checked_at.is_some_and(|t| t <= now() && now() - t < 3600)
                        && (g.current_price(now()).is_some() || g.free_to_play)
                }) {
                    candidates.retain(|candidate| alternative(&candidate.product).as_ref() != Some(current));
                    if candidates.len() == 5 {
                        candidates.pop();
                    }
                    candidates.insert(0, g.clone());
                }
            }
        }
        candidates
    }

    fn spotlight(&self, games: &[Game]) -> Option<Game> {
        let candidates = self.hero_candidates(games);
        candidates.iter().find(|g| Some(&g.product) == self.hero_product.as_ref()).cloned().or_else(|| candidates.into_iter().next())
    }

    fn cycle_hero(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.hero_interaction = Instant::now();
        let candidates = self.hero_candidates(&self.games(cx));
        if candidates.len() < 2 {
            return;
        }
        let i = candidates.iter().position(|g| Some(&g.product) == self.hero_product.as_ref()).unwrap_or(0);
        let next = heronite_discover::carousel_index(i, candidates.len(), delta).unwrap_or(0);
        self.hero_product = Some(candidates[next].product.clone());
        self.enqueue_art(candidates[next].product.clone(), cx);
        self.next_listing(cx);
        cx.notify();
    }

    fn hero_placeholder(&self) -> Div {
        div()
            .w_full()
            .h(if console::active() { u(220.) } else { px(242.) })
            .rounded(px(16.))
            .bg(theme::accent_tint())
            .flex()
            .flex_col()
            .justify_end()
            .p(px(26.))
            .gap(px(12.))
            .child(div().h(px(24.)).w(px(220.)).rounded(px(5.)).bg(theme::ink_a(0.1)))
            .child(
                self.title(
                    if self.busy() || !self.ready { tr!("Checking featured games…") } else { tr!("No verified featured games") },
                    26.,
                ),
            )
            .child(div().text_color(theme::text_muted()).child(tr!("Prices and availability may change. Checkout tax or fees may differ.")))
    }

    fn placeholder_card(&self, offer: bool) -> Div {
        div()
            .flex_none()
            .w(if console::active() { u(if offer { 272. } else { 225. }) } else { px(if offer { 260. } else { 218. }) })
            .h(if console::active() { u(if offer { 110. } else { 132. }) } else { px(if offer { 112. } else { 132. }) })
            .rounded(px(12.))
            .bg(theme::accent_tint())
            .flex()
            .flex_col()
            .justify_end()
            .p(px(12.))
            .gap(px(7.))
            .child(div().w(px(120.)).h(px(12.)).rounded(px(4.)).bg(theme::ink_a(0.12)))
            .child(div().w(px(74.)).h(px(8.)).rounded(px(4.)).bg(theme::ink_a(0.08)))
    }
    fn shelf_placeholder(&self, offer: bool) -> Div {
        div().flex().gap(px(12.)).overflow_hidden().children((0..5).map(|_| self.placeholder_card(offer)))
    }

    fn price_block(&self, game: &Game, original: bool, show_owned: bool) -> Div {
        let current = game.current_price(now());
        let owned = show_owned && self.exact_owned(&game.product);
        let was = original && !owned && current.is_some_and(|p| p.discount_percent > 0 && p.initial > p.final_price);
        let status = if !owned && !game.is_giveaway(now()) {
            current.map_or_else(|| self.game_price(game), |p| self.display_price(p, p.final_price))
        } else if owned {
            tr!("Owned").into()
        } else {
            self.game_price(game)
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
                        .child(current.map(|p| self.display_price(p, p.initial)).unwrap_or_default()),
                )
            })
            .child(div().font_weight(theme::W_BOLD).text_color(rgb(0xffffff)).child(status))
    }

    fn art_probe(&self, product: Product) -> impl IntoElement {
        let visible = self.visible_art.clone();
        canvas(
            move |bounds, window, _| {
                let mask = window.content_mask().bounds;
                if bounds.intersects(&mask) {
                    visible.borrow_mut().insert(product);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    fn texture_prefix(product: &Product) -> String {
        format!("discover:{:?}:{}:", product.store, product.id)
    }

    fn texture(&self, game: &Game, hero: bool) -> Option<ImageSource> {
        if !self.art_ready.contains(&game.product) {
            return None;
        }
        let (width, height, priority) = if hero { (1280, 480, 100) } else { (480, 260, 50) };
        let id: SharedString = format!("{}{}x{}", Self::texture_prefix(&game.product), width, height).into();
        let image = self.textures.borrow_mut().get_or_request(
            &id,
            || vec![heronite_images::ImageRef::File(self.artwork(game))],
            width,
            height,
            heronite_images::Variant::Cover,
            priority,
        );
        if image.is_none() {
            self.texture_requests.borrow_mut().entry(id).or_insert_with(|| (game.product.clone(), Instant::now()));
        }
        image.map(ImageSource::Render)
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
        } else if self.exact_owned(&game.product) {
            Some(tr!("Owned").into())
        } else if let Some(store) = self.better_store(game, cx) {
            Some(tr!("Less on {store}", store = store.name()).to_string())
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
            .children(self.texture(game, false).map(|source| img(source).absolute().inset_0().size_full().object_fit(ObjectFit::Cover)))
            .child(self.art_probe(game.product.clone()))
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
                            .text_size(if console::active() { u(15.) } else { px(12.) })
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
            .when(games.is_empty(), |d| {
                if self.busy() && matches!(id, "discover-trending" | "discover-offers") {
                    d.child(self.shelf_placeholder(id == "discover-offers"))
                } else {
                    d.child(div().text_color(theme::text_muted()).child(empty))
                }
            })
            .when(!games.is_empty(), |d| {
                d.child(
                    div()
                        .id(id)
                        .flex()
                        .gap(px(12.))
                        .w_full()
                        .overflow_x_scroll()
                        .children(
                            games
                                .iter()
                                .map(|g| self.card(g, false, matches!(id, "discover-offers" | "discover-giveaways" | "discover-dlc"), cx)),
                        )
                        .children(
                            (0..if self.busy() && matches!(id, "discover-trending" | "discover-offers") {
                                5usize.saturating_sub(games.len())
                            } else {
                                0
                            })
                                .map(|_| self.placeholder_card(id == "discover-offers")),
                        ),
                )
            })
    }

    fn hero(&self, game: &Game, focused: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let product = game.product.clone();
        let wished = self.prefs.wishlist.contains(&product);
        let wishlist_product = product.clone();
        let carousel = self.browsing();
        let candidates = if carousel { self.hero_candidates(&self.games(cx)) } else { Vec::new() };
        let slide = candidates.iter().position(|g| g.product == product).unwrap_or(0) + 1;
        div()
            .id("discover-hero")
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.hero_hovered = *hovered;
                this.hero_interaction = Instant::now();
                cx.notify();
            }))
            .relative()
            .w_full()
            .h(if console::active() { u(220.) } else { px(242.) })
            .rounded(px(16.))
            .border_2()
            .border_color(if focused { theme::accent().into() } else { theme::ink_a(0.14) })
            .overflow_hidden()
            .bg(theme::accent_tint())
            .children(self.texture(game, true).map(|source| img(source).absolute().inset_0().size_full().object_fit(ObjectFit::Cover)))
            .child(self.art_probe(game.product.clone()))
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
                    .when(carousel, |d| d.child(div().text_size(px(13.)).child(tr!("CURATED SPOTLIGHT · EXPERIMENT"))))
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
                    .children(self.better_store(game, cx).map(|store| {
                        div().font_weight(theme::W_BOLD).text_size(px(14.)).child(tr!("Less on {store}", store = store.name()))
                    }))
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
            .when(carousel && candidates.len() > 1, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(14.))
                        .right(px(14.))
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .bg(theme::black_a(0.7))
                        .rounded(px(10.))
                        .p(px(5.))
                        .child(button("discover-hero-prev", ButtonKind::Glass, "‹").on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.cycle_hero(-1, cx);
                        })))
                        .child(div().text_color(rgb(0xffffff)).child(format!("{slide} / {}", candidates.len())))
                        .child(button("discover-hero-next", ButtonKind::Glass, "›").on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.cycle_hero(1, cx);
                        }))),
                )
            })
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
                this.cancel_queued();
                if !this.settings {
                    this.start_home(false, cx);
                }
                cx.notify();
            })))
            .child(button("discover-wish", ButtonKind::Glass, tr!("Wishlist")).on_click(cx.listener(|this, _, _, cx| {
                this.wishlist = !this.wishlist;
                this.selected = None;
                this.settings = false;
                if this.wishlist {
                    this.cancel_queued();
                } else {
                    this.start_home(false, cx);
                }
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
                .child(div().text_size(px(12.)).text_color(theme::text_muted()).child(self.prefs.region.country()))
                .child(div().w(px(112.)).flex_none().child(fields::select_field(
                    "discover-currency",
                    None,
                    self.prefs.currency.code(),
                    !self.ready,
                    self.currency_open,
                    Currency::ALL.into_iter().map(|c| (c.code().into(), c == self.prefs.currency)).collect(),
                    cx,
                    |this, _, cx| {
                        this.currency_open = !this.currency_open;
                        cx.notify();
                    },
                    |this, i, _, cx| {
                        this.currency_open = false;
                        this.set_currency(Currency::ALL[i], cx);
                    },
                ))),
        );
        if self.prefs.currency.code() != self.prefs.region.currency() && !self.rates.as_ref().is_some_and(|r| r.fresh(now())) {
            body = body.child(
                div()
                    .text_color(theme::text_muted())
                    .text_size(px(12.))
                    .child(tr!("Reference rate unavailable · Showing native store currency")),
            );
        }
        if self.busy() || !self.status.is_empty() {
            body = body.child(div().text_size(px(12.)).text_color(theme::text_muted()).child(self.status.clone()));
        }
        if self.pending_return.is_some() {
            body = body.child(
                button("discover-return", ButtonKind::Glass, tr!("Refresh library"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_account(cx))),
            );
        }
        if !self.ready {
            return body
                .child(self.hero_placeholder())
                .child(self.title(tr!("Trending · Steam most played worldwide"), 21.))
                .child(self.shelf_placeholder(false))
                .child(self.title(tr!("Offers & giveaways"), 21.))
                .child(self.shelf_placeholder(true));
        }
        if self.settings {
            let rows = self.settings_rows(cx);
            return body
                .child(fields::select_field(
                    "discover-region",
                    Some(tr!("Purchasing country")),
                    self.prefs.region.country(),
                    !self.ready,
                    self.region_open,
                    Region::ALL.into_iter().map(|r| (r.country().into(), r == self.prefs.region)).collect(),
                    cx,
                    |this, _, cx| {
                        this.region_open = !this.region_open;
                        cx.notify();
                    },
                    |this, i, _, cx| {
                        this.region_open = false;
                        this.set_region(Region::ALL[i], cx);
                    },
                ))
                .children(rows.into_iter().filter(|row| row.id.as_ref() != "region" && row.id.as_ref() != "currency").map(|row| {
                    let id = row.id.clone();
                    let text = match row.value {
                        Value::Choice { options, index } => format!("{} · {} ▾", row.label, options[index]),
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
            let action = self.primary_game(&game, cx);
            let primary_label = self.action_label(&action);
            let selected = game.clone();
            let alternate = self.alternative_game(&game, cx);
            let actions = div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    button("discover-action", ButtonKind::Primary, format!("{} · {}", primary_label, action.product.store.name()))
                        .on_click(cx.listener(move |this, _, _, cx| this.action(&action, cx))),
                )
                .child(
                    button("discover-add", ButtonKind::Glass, if wished { tr!("Remove from wishlist") } else { tr!("Add to wishlist") })
                        .on_click(cx.listener(move |this, _, _, cx| this.wish(wish.clone(), cx))),
                )
                .child(button("discover-price", ButtonKind::Glass, tr!("Check listing")).on_click(cx.listener(move |this, _, _, cx| {
                    let p = check.clone();
                    this.check(p.clone(), cx);
                    if let Some(alt) = alternative(&p) {
                        this.check(alt, cx);
                    }
                })));
            return body
                .child(div().flex().child(button("discover-back", ButtonKind::Glass, tr!("Back")).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.back(cx);
                    },
                ))))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(18.))
                        .child(
                            div()
                                .relative()
                                .w(px(240.))
                                .h(px(108.))
                                .flex_none()
                                .rounded(px(8.))
                                .overflow_hidden()
                                .bg(theme::accent_tint())
                                .children(self.texture(&game, false).map(|source| img(source).size_full().object_fit(ObjectFit::Cover)))
                                .child(self.art_probe(game.product.clone())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .child(self.title(game.title.clone(), 28.))
                                .child(div().text_color(theme::text_muted()).child(game.release.clone()))
                                .child(actions),
                        ),
                )
                .child(game.description.clone())
                .when(game.dlc_parent.is_some(), |d| d.child(tr!("Downloadable content · Requires base game")))
                .when(self.exact_owned(&game.product) || self.ownership(&game).is_some(), |d| d.child(self.status_line(&game)))
                .when(!self.exact_owned(&game.product) && self.ownership(&game).is_none() && !self.eligible_dlc(&game), |d| {
                    d.child(tr!("Ownership could not be verified"))
                })
                .child(self.title(tr!("Official offers"), 21.))
                .children(
                    self.comparison(&game, cx)
                        .map(|note| div().bg(theme::accent_tint()).rounded(px(8.)).p(px(12.)).font_weight(theme::W_BOLD).child(note)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(theme::ink_a(0.04))
                        .child(div().flex_1().min_w_0().child(self.offer_text(&game, cx)))
                        .child(
                            button("discover-selected-offer", ButtonKind::Glass, game.product.store.name())
                                .on_click(cx.listener(move |this, _, _, cx| this.action(&selected, cx))),
                        ),
                )
                .children(alternate.as_ref().map(|alt| {
                    let product = alt.product.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(theme::ink_a(0.04))
                        .child(div().flex_1().min_w_0().child(self.offer_text(alt, cx)))
                        .child(
                            button("discover-alt", ButtonKind::Glass, alt.product.store.name())
                                .on_click(cx.listener(move |this, _, _, cx| this.open_game(product.clone(), cx))),
                        )
                }))
                .when(alternate.is_none(), |d| d.child(tr!("No verified alternatives")))
                .children(Self::claim_until(&game).map(|expiry| div().child(expiry)))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child(tr!("Prices and availability may change. Checkout tax or fees may differ.")),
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
        body = if let Some(game) = self.spotlight(&games) {
            body.child(self.hero(&game, false, cx))
        } else {
            body.child(self.hero_placeholder())
        };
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
                        cx.open_url(store_url(store, this.prefs.region));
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
        let mut rows = vec![
            Row::choice(
                "currency",
                tr!("Display currency"),
                Currency::ALL.iter().map(|c| c.code().into()).collect(),
                Currency::ALL.iter().position(|c| *c == self.prefs.currency).unwrap_or(0),
            ),
            Row::choice(
                "region",
                tr!("Purchasing country"),
                Region::ALL.iter().map(|r| r.country().into()).collect(),
                Region::ALL.iter().position(|r| *r == self.prefs.region).unwrap_or(0),
            )
            .desc(tr!("Use your real purchasing country")),
            Row::toggle("connected", tr!("Connected only"), self.prefs.connected_only),
            Row::toggle("hide-owned", tr!("Hide owned games from recommendations"), self.prefs.hide_owned),
        ];
        if !self.snapshot.steam_owned_app_ids.is_empty() {
            rows.push(Row::info(
                "snapshot",
                tr!("Steam ownership snapshot · Read-only"),
                self.snapshot.steam_owned_app_ids.len().to_string(),
            ));
        }
        for store in Store::ALL {
            let connected = stores::connected(store_page(store), cx);
            let detail = if store == Store::Epic {
                tr!("Free-to-keep giveaways")
            } else if matches!(store, Store::Gog | Store::Steam) {
                tr!("Regional prices & offers")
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
        if id == "currency" {
            let i = Currency::ALL.iter().position(|c| *c == self.prefs.currency).unwrap_or(0);
            self.set_currency(Currency::ALL[(i + 1) % Currency::ALL.len()], cx);
            return;
        } else if id == "region" {
            let i = Region::ALL.iter().position(|r| *r == self.prefs.region).unwrap_or(0);
            self.set_region(Region::ALL[(i + 1) % Region::ALL.len()], cx);
            return;
        } else if id == "hide-owned" {
            self.prefs.hide_owned = !self.prefs.hide_owned;
        } else if id == "connected" {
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
        self.price_queue.retain(|p| visible.contains(&p.store));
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
            let primary = self.primary_game(&game, cx);
            let mut rows = vec![
                Row::header(game.title.clone()),
                Row::action("action", format!("{} · {}", self.action_label(&primary), primary.product.store.name()))
                    .desc(self.status_line(&primary)),
                Row::header(tr!("Official offers")),
                Row::action("offer", game.product.store.name()).desc(self.offer_text(&game, cx)),
            ];
            if let Some(alt) = self.alternative_game(&game, cx) {
                rows.push(Row::action("alternative", alt.product.store.name()).desc(self.offer_text(&alt, cx)));
                if let Some(note) = self.comparison(&game, cx) {
                    rows.push(Row::info("best", note, ""));
                }
            } else {
                rows.push(Row::info("alternative-none", tr!("No verified alternatives"), ""));
            }
            if let Some(expiry) = Self::claim_until(&game) {
                rows.push(Row::info("expiry", tr!("Free to keep"), expiry));
            }
            if game.dlc_parent.is_some() {
                rows.push(Row::info("dlc-type", tr!("Downloadable content · Requires base game"), ""));
            }
            rows.push(Row::action("check", tr!("Check listing")));
            rows.push(Row::action(
                "wish",
                if self.prefs.wishlist.contains(&game.product) { tr!("Remove from wishlist") } else { tr!("Add to wishlist") },
            ));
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
            tr!("Browse offers by store"),
            std::iter::once(BrowseItem::Filter(None)).chain(stores.iter().map(|s| BrowseItem::Filter(Some(*s)))).collect(),
            "",
        ));
        let games = self.games(cx);
        let browsing = !self.wishlist && self.query.trim().is_empty();
        if browsing {
            // Keep the hero row structurally stable while asynchronously
            // populating the shelves, preserving controller focus.
            rows.push(row("", vec![self.spotlight(&games).map_or(BrowseItem::HeroPlaceholder, BrowseItem::Hero)], ""));
            if !self.ready {
                rows.push(row(tr!("Trending · Steam most played worldwide"), Vec::new(), ""));
                rows.push(row(tr!("Offers & giveaways"), Vec::new(), ""));
            } else {
                for shelf in self.home_shelves(&games, cx) {
                    rows.push(row(shelf.title, shelf.games.into_iter().map(|g| BrowseItem::Card(g, shelf.offers)).collect(), shelf.empty));
                }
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
            BrowseItem::HeroPlaceholder => {}
            BrowseItem::Store(store) => {
                if self.visible(store, cx) {
                    cx.open_url(store_url(store, self.prefs.region));
                }
            }
        }
        cx.notify();
    }

    fn browse_button(&self, item: &BrowseItem, focused: bool, id: String, cx: &mut Context<Self>) -> AnyElement {
        match item {
            BrowseItem::Hero(game) => self.hero(game, focused, cx).into_any_element(),
            BrowseItem::HeroPlaceholder => self.hero_placeholder().into_any_element(),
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
                if !row.title.is_empty() && i != 1 {
                    area = area.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(12.))
                            .child(self.title(row.title, 21.))
                            .children((row.items.len() > 5).then(|| {
                                div().text_size(u(14.)).text_color(theme::text_muted()).child(format!(
                                    "{} / {}  ›",
                                    if focus.row == i { focus.column + 1 } else { 1 },
                                    row.items.len()
                                ))
                            }))
                            .child(div().flex_1())
                            .children(
                                (row.title == tr!("Trending · Steam most played worldwide"))
                                    .then(|| self.chart_note())
                                    .flatten()
                                    .map(|note| div().text_size(px(12.)).text_color(theme::text_muted()).child(note)),
                            ),
                    );
                }
                if row.items.is_empty() {
                    if self.busy() && (row.title == tr!("Trending · Steam most played worldwide") || row.title == tr!("Offers & giveaways"))
                    {
                        return area.child(self.shelf_placeholder(row.title == tr!("Offers & giveaways")));
                    }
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
                if i == 1 {
                    area.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(9.))
                            .child(div().flex_none().text_size(u(13.)).text_color(theme::text_muted()).child(row.title))
                            .child(row_view.flex_1().min_w_0().w_auto()),
                    )
                } else {
                    area.child(row_view)
                }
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
        self.hero_interaction = Instant::now();
        if self.focus.row == 2 && self.browsing() && matches!(pad, Pad::Left | Pad::Right) {
            self.cycle_hero(if pad == Pad::Left { -1 } else { 1 }, cx);
            return true;
        }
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
                self.cancel_queued();
                self.nav.reset();
            }
            "wishlist" => {
                self.wishlist = !self.wishlist;
                if self.wishlist {
                    self.cancel_queued();
                } else {
                    self.start_home(false, cx);
                }
                self.nav.reset();
            }
            "load" => self.check_shelf(cx),
            "return" => self.refresh_account(cx),
            "alternative" => {
                if let Some(alt) = self.selected_game(cx).and_then(|g| self.alternative_game(&g, cx)) {
                    self.open_game(alt.product, cx);
                }
            }
            "action" | "offer" | "check" | "wish" => {
                if let Some(game) = self.selected_game(cx) {
                    match id {
                        "action" => self.action(&self.primary_game(&game, cx), cx),
                        "offer" => self.action(&game, cx),
                        "check" => {
                            let alt = alternative(&game.product);
                            self.check(game.product, cx);
                            if let Some(alt) = alt {
                                self.check(alt, cx);
                            }
                        }
                        _ => self.wish(game.product, cx),
                    }
                }
            }
            _ => {
                if let Some(store) = self.store_rows(cx).into_iter().find(|s| id == format!("store:{s:?}")) {
                    cx.open_url(store_url(store, self.prefs.region));
                }
            }
        }
        cx.notify();
    }

    fn render_console(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let content = if self.settings || self.selected_game(cx).is_some() {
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
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .h(u(210.))
                                .rounded(px(10.))
                                .overflow_hidden()
                                .bg(theme::accent_tint())
                                .children(self.texture(g, true).map(|source| img(source).size_full().object_fit(ObjectFit::Cover)))
                                .child(self.art_probe(g.product.clone())),
                        )
                        .child(div().text_color(theme::text_muted()).child(g.release.clone()))
                        .child(g.description.clone())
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
                                .child(format!(
                                    "{} · {} · {}",
                                    self.prefs.region.country(),
                                    self.prefs.currency.code(),
                                    tr!("Experimental")
                                )),
                        ),
                    )
                    .child(content),
            )
            .children(self.layer.view())
            .into_any_element()
    }
}

impl Render for DiscoverPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.visible_art.borrow_mut().clear();
        self.textures.get_mut().drop_evicted(window);
        self.update_entitlement(cx);
        if self.browsing() {
            self.hero_product = self.spotlight(&self.games(cx)).map(|g| g.product);
            if self.ready && !self.layout_reported {
                self.layout_reported = true;
                log::info!("Discover layout constructed (not presented) {} ms", self.started.elapsed().as_millis());
            }
            if !self.hero_art_reported && self.hero_product.as_ref().is_some_and(|p| self.art_ready.contains(p)) {
                self.hero_art_reported = true;
                log::info!("Discover hero path ready (not presented) {} ms", self.started.elapsed().as_millis());
            }
            if !self.offer_reported
                && self
                    .games(cx)
                    .iter()
                    .any(|g| self.commercially_eligible(g) && g.current_price(now()).is_some_and(|p| p.discount_percent > 0))
            {
                self.offer_reported = true;
                log::info!("Discover first verified offer {} ms", self.started.elapsed().as_millis());
            }
        }
        if console::active() {
            return self.render_console(cx);
        }
        let body = self.desktop(cx);
        stores::sheet("discover-page", Page::Discover, tr!("Your next game · Experimental storefront"), cx, body).into_any_element()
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
            Outcome::Changed(id, Value::Choice { index, .. }) => {
                match id.as_ref() {
                    "currency" => self.set_currency(Currency::ALL[index], cx),
                    "region" => self.set_region(Region::ALL[index], cx),
                    _ => {}
                }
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
