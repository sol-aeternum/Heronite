//! Experimental storefront data. Never writes to the Collection or metadata cache.

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
    time::Duration,
};

mod feeds;
mod pricing;
pub use feeds::*;
pub use pricing::*;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum Store {
    Steam,
    Epic,
    Gog,
    Amazon,
    Itch,
    Xbox,
    BattleNet,
    Ea,
    Ubisoft,
    Rockstar,
}

impl Store {
    pub const ALL: [Self; 10] = [
        Self::Steam,
        Self::Epic,
        Self::Gog,
        Self::Amazon,
        Self::Itch,
        Self::Xbox,
        Self::BattleNet,
        Self::Ea,
        Self::Ubisoft,
        Self::Rockstar,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Steam => "Steam",
            Self::Epic => "Epic Games",
            Self::Gog => "GOG",
            Self::Amazon => "Amazon Games",
            Self::Itch => "itch.io",
            Self::Xbox => "Xbox / PC Game Pass",
            Self::BattleNet => "Battle.net",
            Self::Ea => "EA",
            Self::Ubisoft => "Ubisoft",
            Self::Rockstar => "Rockstar Games",
        }
    }
    pub fn website(self) -> &'static str {
        match self {
            Self::Steam => "https://store.steampowered.com/",
            Self::Epic => "https://store.epicgames.com/",
            Self::Gog => "https://www.gog.com/",
            Self::Amazon => "https://gaming.amazon.com/",
            Self::Itch => "https://itch.io/games",
            Self::Xbox => "https://www.xbox.com/en-AU/xbox-game-pass/pc-game-pass",
            Self::BattleNet => "https://shop.battle.net/",
            Self::Ea => "https://www.ea.com/games",
            Self::Ubisoft => "https://store.ubisoft.com/",
            Self::Rockstar => "https://store.rockstargames.com/",
        }
    }
    pub fn capabilities(self) -> Capabilities {
        Capabilities {
            catalogue: matches!(self, Self::Steam | Self::Gog | Self::Epic),
            search: self == Self::Steam,
            releases: matches!(self, Self::Steam | Self::Gog),
            prices: matches!(self, Self::Steam | Self::Gog | Self::Epic),
            popularity: self == Self::Steam,
            giveaways: self == Self::Epic,
            subscriptions: false,
            handoff: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub catalogue: bool,
    pub search: bool,
    pub releases: bool,
    pub popularity: bool,
    pub prices: bool,
    pub giveaways: bool,
    pub subscriptions: bool,
    pub handoff: bool,
}

/// Exact store product identity; never use a title as a join key.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Product {
    pub store: Store,
    pub id: String,
}

impl Product {
    /// Canonical, path-safe native identifier. Epic combines namespace and offer
    /// ID, never a title, slug, or Legendary app name.
    pub fn valid(&self) -> bool {
        match self.store {
            Store::Steam => self.id.parse::<u32>().is_ok_and(|n| n > 0 && n.to_string() == self.id),
            Store::Gog => self.id.parse::<u64>().is_ok_and(|n| n > 0 && n.to_string() == self.id),
            Store::Epic => self.id.split_once('-').is_some_and(|(namespace, offer)| hex_id(namespace) && hex_id(offer)),
            _ => false,
        }
    }
}

fn hex_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Price {
    pub currency: String,
    pub initial: u64,
    pub final_price: u64,
    pub discount_percent: u64,
    pub checked_at: u64,
    pub expires_at: Option<u64>,
}

impl Price {
    pub fn fresh(&self, now: u64) -> bool {
        now.saturating_sub(self.checked_at) < 3600 && self.checked_at <= now && self.expires_at.is_none_or(|expiry| expiry > now)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Game {
    pub product: Product,
    pub title: String,
    pub description: String,
    pub release: String,
    pub upcoming: bool,
    #[serde(default)]
    pub free_to_play: bool,
    pub controllers: bool,
    pub local_multiplayer: bool,
    pub price: Option<Price>,
    #[serde(default)]
    pub price_checked_at: Option<u64>,
    pub checked_at: Option<u64>,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub art_url: Option<String>,
    #[serde(default)]
    pub giveaway: Option<Giveaway>,
    /// Only independently verified Steam DLC has a parent. Base game
    /// candidate IDs are not offers until their own appdetails confirms it.
    #[serde(default)]
    pub dlc_parent: Option<Product>,
    #[serde(default)]
    pub dlc_candidates: Vec<Product>,
    #[serde(default)]
    pub dlc_catalog_checked: bool,
}

impl Game {
    pub fn url(&self) -> String {
        self.region_url(Region::Australia)
    }

    pub fn region_url(&self, region: Region) -> String {
        if self.product.store == Store::Steam && self.product.id.parse::<u32>().is_ok() {
            format!("https://store.steampowered.com/app/{}/?cc={}", self.product.id, region.country().to_ascii_lowercase())
        } else if self.product.store == Store::Gog {
            self.slug
                .as_deref()
                .filter(|slug| valid_slug(slug))
                .map_or_else(|| Store::Gog.website().into(), |slug| format!("https://www.gog.com/game/{slug}"))
        } else if self.product.store == Store::Epic && self.product.valid() {
            self.slug
                .as_deref()
                .filter(|slug| valid_slug(slug))
                .map_or_else(|| Store::Epic.website().into(), |slug| format!("https://store.epicgames.com/p/{slug}"))
        } else {
            self.product.store.website().into()
        }
    }

    pub fn current_price(&self, now: u64) -> Option<&Price> {
        self.price.as_ref().filter(|p| {
            matches!(p.currency.as_str(), "AUD" | "USD") && p.fresh(now) && (self.product.store != Store::Epic || self.is_giveaway(now))
        })
    }

    pub fn is_giveaway(&self, now: u64) -> bool {
        self.product.store == Store::Epic
            && self.giveaway.as_ref().is_some_and(|g| g.active(now))
            && self.price.as_ref().is_some_and(|p| {
                matches!(p.currency.as_str(), "AUD" | "USD")
                    && p.initial > 0
                    && p.final_price == 0
                    && p.discount_percent == 100
                    && p.fresh(now)
                    && now.saturating_sub(p.checked_at) < 900
            })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Preferences {
    pub disabled: BTreeSet<Store>,
    pub connected_only: bool,
    pub wishlist: BTreeSet<Product>,
    pub hide_owned: bool,
    pub region: Region,
    pub currency: Currency,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            disabled: BTreeSet::new(),
            connected_only: false,
            wishlist: BTreeSet::new(),
            hide_owned: true,
            region: Region::default(),
            currency: Currency::default(),
        }
    }
}

/// Explicitly supplied user-maintained Steam IDs only. No login, account ID,
/// token, installation path, title, or production file is accepted.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnershipSnapshot {
    pub steam_owned_app_ids: BTreeSet<u32>,
    /// A key explicitly asserts the user checked the complete DLC inventory
    /// for that base app. An absent key means unknown, not unowned.
    #[serde(default)]
    pub steam_owned_dlc: BTreeMap<u32, BTreeSet<u32>>,
}

impl OwnershipSnapshot {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > 128 * 1024 {
            return Err("Ownership snapshot too large".into());
        }
        let snapshot: Self = serde_json::from_slice(bytes).map_err(|_| "Invalid ownership snapshot".to_string())?;
        if snapshot.steam_owned_app_ids.len() > 4096
            || snapshot.steam_owned_app_ids.contains(&0)
            || snapshot.steam_owned_dlc.len() > 128
            || snapshot.steam_owned_dlc.iter().any(|(parent, ids)| {
                !snapshot.steam_owned_app_ids.contains(parent) || ids.len() > 512 || ids.contains(&0) || ids.contains(parent)
            })
        {
            return Err("Invalid ownership snapshot IDs".into());
        }
        Ok(snapshot)
    }

    pub fn owns(&self, product: &Product) -> bool {
        product.store == Store::Steam
            && product.valid()
            && product
                .id
                .parse::<u32>()
                .is_ok_and(|id| self.steam_owned_app_ids.contains(&id) || self.steam_owned_dlc.values().any(|ids| ids.contains(&id)))
    }

    pub fn missing_dlc(&self, product: &Product, parent: &Product) -> bool {
        if product.store != Store::Steam || parent.store != Store::Steam || !self.owns(parent) || self.owns(product) {
            return false;
        }
        let (Ok(id), Ok(parent)) = (product.id.parse::<u32>(), parent.id.parse::<u32>()) else {
            return false;
        };
        self.steam_owned_dlc.get(&parent).is_some_and(|owned| !owned.contains(&id))
    }
}

impl Preferences {
    pub fn visible(&self, store: Store, connected: bool) -> bool {
        !self.disabled.contains(&store) && (!self.connected_only || connected)
    }
}

/// Commercial filtering can use verified game-equivalence, but never
/// promotes that equivalence into a store entitlement.
pub fn commercial_eligible(game: &Game, hide_owned: bool, owns: impl Fn(&Product) -> bool) -> bool {
    game.dlc_parent.is_none() && (!hide_owned || (!owns(&game.product) && !alternative(&game.product).as_ref().is_some_and(owns)))
}

/// Obsolete queued jobs must never issue follow-up requests. A selected
/// detail may request its exact known alternative even outside the filter.
pub fn request_in_scope(
    product: &Product,
    shown: bool,
    browsing: bool,
    filter: Option<Store>,
    selected: Option<&Product>,
    visible: bool,
) -> bool {
    shown
        && visible
        && ((browsing && filter.is_none_or(|s| s == product.store))
            || selected == Some(product)
            || selected.and_then(alternative).as_ref() == Some(product))
}

pub fn carousel_index(index: usize, length: usize, step: isize) -> Option<usize> {
    (length > 0).then(|| (index as isize + step).rem_euclid(length as isize) as usize)
}

/// A visible artwork retry cannot bypass either per-product or provider backoff.
pub fn artwork_retry_due(now: u64, retry_at: Option<u64>, provider_retry_at: Option<u64>) -> bool {
    retry_at.is_none_or(|t| t <= now) && provider_retry_at.is_none_or(|t| t <= now)
}

pub fn carousel_autoplay(motion_full: bool, browsing: bool, pointer_hover: bool, controller_hero_focus: bool, idle_secs: u64) -> bool {
    motion_full && browsing && !pointer_hover && !controller_hero_focus && idle_secs >= 9
}

pub trait Provider {
    fn store(&self) -> Store;
    fn capabilities(&self) -> Capabilities {
        self.store().capabilities()
    }
    fn product(&self, id: &str, now: u64) -> Result<Game, String>;
    fn search(&self, _query: &str) -> Result<Vec<Game>, String> {
        Err("Search not supported".into())
    }
}

// Honour the operating system's configured trust store (including
// administrator-installed corporate CAs); never disable TLS validation.
fn http_agent(timeout: u64) -> ureq::Agent {
    static METADATA: OnceLock<ureq::Agent> = OnceLock::new();
    static MEDIA: OnceLock<ureq::Agent> = OnceLock::new();
    let cache = if timeout <= 8 { &MEDIA } else { &METADATA };
    cache.get_or_init(|| build_http_agent(timeout)).clone()
}

fn build_http_agent(timeout: u64) -> ureq::Agent {
    use ureq::tls::{Certificate, RootCerts, TlsConfig};
    let native = rustls_native_certs::load_native_certs();
    let roots = if native.certs.is_empty() {
        RootCerts::WebPki
    } else {
        RootCerts::from(native.certs.iter().map(|c| Certificate::from_der(c.as_ref()).to_owned()))
    };
    ureq::Agent::config_builder()
        .tls_config(TlsConfig::builder().root_certs(roots).build())
        .timeout_global(Some(Duration::from_secs(timeout)))
        .max_redirects(0)
        .build()
        .into()
}

pub struct Steam;

impl Provider for Steam {
    fn store(&self) -> Store {
        Store::Steam
    }
    fn search(&self, query: &str) -> Result<Vec<Game>, String> {
        Self::search_region(query, Region::Australia)
    }
    fn product(&self, id: &str, now: u64) -> Result<Game, String> {
        Self::product_region(id, now, Region::Australia)
    }
}

impl Steam {
    pub fn search_region(query: &str, region: Region) -> Result<Vec<Game>, String> {
        if query.trim().is_empty() || query.chars().count() > 100 {
            return Ok(Vec::new());
        }
        let agent = http_agent(12);
        let mut response = agent
            .get("https://store.steampowered.com/api/storesearch/")
            .query("term", query)
            .query("cc", region.country().to_ascii_lowercase())
            .query("l", "english")
            .header("User-Agent", concat!("Heronite-Discover/", env!("CARGO_PKG_VERSION")))
            .call()
            .map_err(|e| e.to_string())?;
        let bytes = response.body_mut().with_config().limit(512 * 1024).read_to_vec().map_err(|e| e.to_string())?;
        let body: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        parse_search(&body).ok_or_else(|| "No search response".into())
    }

    pub fn product_region(id: &str, now: u64, region: Region) -> Result<Game, String> {
        if id.parse::<u32>().is_err() {
            return Err("Invalid app ID".into());
        }
        let body = steam_details(id, region)?;
        parse_steam_kind(&body, id, None, now, region).ok_or_else(|| "No verified base-game listing".into())
    }
}

impl Steam {
    pub fn dlc(id: &str, parent: &Product, now: u64) -> Result<Game, String> {
        Self::dlc_region(id, parent, now, Region::Australia)
    }
    pub fn dlc_region(id: &str, parent: &Product, now: u64, region: Region) -> Result<Game, String> {
        if parent.store != Store::Steam || !parent.valid() || !(Product { store: Store::Steam, id: id.into() }).valid() {
            return Err("Invalid DLC identity".into());
        }
        parse_steam_kind(&steam_details(id, region)?, id, Some(parent), now, region).ok_or_else(|| "No verified DLC listing".into())
    }
}

fn steam_details(id: &str, region: Region) -> Result<serde_json::Value, String> {
    let agent = http_agent(12);
    let mut response = agent
        .get("https://store.steampowered.com/api/appdetails")
        .query("appids", id)
        .query("cc", region.country().to_ascii_lowercase())
        .query("l", "english")
        .header("User-Agent", concat!("Heronite-Discover/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| e.to_string())?;
    let bytes = response.body_mut().with_config().limit(2 * 1024 * 1024).read_to_vec().map_err(|e| e.to_string())?;
    let body: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    Ok(body)
}

/// Search is an index, not proof of base-game type or a live price. A
/// listing is validated with appdetails when the user opens it.
pub fn parse_search(body: &serde_json::Value) -> Option<Vec<Game>> {
    let items = body["items"].as_array()?;
    let mut ids = BTreeSet::new();
    Some(
        items
            .iter()
            .filter_map(|item| {
                if item["type"].as_str()? != "app" {
                    return None;
                }
                let id = u32::try_from(item["id"].as_u64()?).ok()?.to_string();
                if !ids.insert(id.clone()) {
                    return None;
                }
                Some(Game {
                    product: Product { store: Store::Steam, id },
                    title: item["name"].as_str()?.into(),
                    description: String::new(),
                    release: String::new(),
                    upcoming: false,
                    free_to_play: false,
                    controllers: false,
                    local_multiplayer: false,
                    price: None,
                    price_checked_at: None,
                    checked_at: None,
                    slug: None,
                    art_url: None,
                    giveaway: None,
                    dlc_parent: None,
                    dlc_candidates: Vec::new(),
                    dlc_catalog_checked: false,
                })
            })
            .take(12)
            .collect(),
    )
}

pub fn parse_steam(body: &serde_json::Value, id: &str, now: u64) -> Option<Game> {
    parse_steam_kind(body, id, None, now, Region::Australia)
}

pub fn parse_steam_dlc(body: &serde_json::Value, id: &str, parent: &Product, now: u64) -> Option<Game> {
    parse_steam_kind(body, id, Some(parent), now, Region::Australia)
}

fn parse_steam_kind(body: &serde_json::Value, id: &str, parent: Option<&Product>, now: u64, region: Region) -> Option<Game> {
    let result = body.get(id)?;
    if result["success"].as_bool() != Some(true) {
        return None;
    }
    let d = &result["data"];
    if d["type"].as_str()? != if parent.is_some() { "dlc" } else { "game" }
        || parent.is_some_and(|p| p.store != Store::Steam || !p.valid() || p.id == id
            || d["fullgame"]["appid"].as_str() != Some(p.id.as_str()))
        || d["steam_appid"].as_u64()?.to_string() != id
        || d["content_descriptors"]["ids"].as_array().is_some_and(|ids| ids.iter().any(|id| id.as_u64() == Some(3)))
        // Some chart entries (e.g. Wallpaper Engine) report type "game"
        // despite software-specific genres. Keep discovery game-only.
        || d["genres"].as_array().is_some_and(|genres| genres.iter().any(|g| {
            matches!(g["id"].as_str(), Some("51" | "52" | "53" | "54" | "55" | "56" | "57" | "58" | "59" | "60" | "61" | "84"))
        }))
    {
        return None;
    }
    let price = (|| {
        let p = &d["price_overview"];
        let currency = p["currency"].as_str()?;
        if currency != region.currency() {
            return None;
        }
        let initial = p["initial"].as_u64()?;
        let final_price = p["final"].as_u64()?;
        let discount_percent = p["discount_percent"].as_u64()?;
        if final_price > initial || discount_percent > 100 {
            return None;
        }
        Some(Price { currency: currency.into(), initial, final_price, discount_percent, checked_at: now, expires_at: None })
    })();
    let category = |ids: &[u64]| {
        d["categories"].as_array().is_some_and(|categories| categories.iter().any(|c| c["id"].as_u64().is_some_and(|id| ids.contains(&id))))
    };
    Some(Game {
        product: Product { store: Store::Steam, id: id.into() },
        title: d["name"].as_str()?.into(),
        // Short descriptions can contain markup; render as plain text, not HTML.
        description: d["short_description"].as_str().unwrap_or("").into(),
        release: d["release_date"]["date"].as_str().unwrap_or("").into(),
        upcoming: d["release_date"]["coming_soon"].as_bool().unwrap_or(false),
        free_to_play: d["is_free"].as_bool().unwrap_or(false),
        controllers: category(&[18, 28]),
        local_multiplayer: category(&[24, 37, 39]),
        price,
        price_checked_at: Some(now),
        checked_at: Some(now),
        slug: None,
        art_url: d["header_image"].as_str().filter(|url| valid_steam_header(url, id)).map(str::to_owned),
        giveaway: None,
        dlc_parent: parent.cloned(),
        dlc_candidates: if parent.is_none() {
            d["dlc"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| {
                    let n = u32::try_from(v.as_u64()?).ok()?;
                    (n > 0 && n.to_string() != id).then(|| Product { store: Store::Steam, id: n.to_string() })
                })
                .take(12)
                .collect()
        } else {
            Vec::new()
        },
        dlc_catalog_checked: parent.is_none(),
    })
}

/// Small explicitly curated starting set, not rankings or live offers.
pub fn fixtures() -> Vec<Game> {
    let mut games: Vec<Game> = [
        ("1903340", "Clair Obscur: Expedition 33"),
        ("620", "Portal 2"),
        ("413150", "Stardew Valley"),
        ("1145360", "Hades"),
        ("105600", "Terraria"),
        ("1245620", "ELDEN RING"),
        ("1086940", "Baldur's Gate 3"),
    ]
    .into_iter()
    .map(|(id, title)| fixture(Store::Steam, id, title, None))
    .collect();
    games.extend([
        fixture(Store::Gog, "2125022825", "Clair Obscur: Expedition 33", Some("clair_obscur_expedition_33")),
        fixture(Store::Gog, "1453375253", "Stardew Valley", Some("stardew_valley")),
        fixture(Store::Gog, "1456460669", "Baldur's Gate 3", Some("baldurs_gate_iii")),
    ]);
    games
}

fn fixture(store: Store, id: &str, title: &str, slug: Option<&str>) -> Game {
    Game {
        product: Product { store, id: id.into() },
        title: title.into(),
        description: String::new(),
        release: String::new(),
        upcoming: false,
        free_to_play: false,
        controllers: false,
        local_multiplayer: false,
        price: None,
        price_checked_at: None,
        checked_at: None,
        slug: slug.map(str::to_owned),
        art_url: None,
        giveaway: None,
        dlc_parent: None,
        dlc_candidates: Vec::new(),
        dlc_catalog_checked: false,
    }
}

/// Pairs verified against GameDB's native-ID index and exact details, plus
/// both stores' product contracts on 2026-12-09. Keep the products separate:
/// the mapping is for a detail-page alternative, not ownership or DRM joins.
/// Disco Elysium's indexed GOG record was a bundle and was rejected.
pub fn alternative(product: &Product) -> Option<Product> {
    const PAIRS: [(&str, &str); 3] = [("1903340", "2125022825"), ("413150", "1453375253"), ("1086940", "1456460669")];
    PAIRS.into_iter().find_map(|(steam, gog)| match product.store {
        Store::Steam if product.id == steam => Some(Product { store: Store::Gog, id: gog.into() }),
        Store::Gog if product.id == gog => Some(Product { store: Store::Steam, id: steam.into() }),
        _ => None,
    })
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty() && slug.len() <= 120 && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub struct Gog;

impl Provider for Gog {
    fn store(&self) -> Store {
        Store::Gog
    }
    fn product(&self, id: &str, now: u64) -> Result<Game, String> {
        if id.parse::<u64>().is_err() {
            return Err("Invalid product ID".into());
        }
        let agent = http_agent(12);
        let mut response = agent
            .get(format!("https://api.gog.com/products/{id}"))
            .query("expand", "description")
            .header("User-Agent", concat!("Heronite-Discover/", env!("CARGO_PKG_VERSION")))
            .call()
            .map_err(|e| e.to_string())?;
        let bytes = response.body_mut().with_config().limit(2 * 1024 * 1024).read_to_vec().map_err(|e| e.to_string())?;
        let body = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        parse_gog(&body, id, now).ok_or_else(|| "Not a verified GOG base game".into())
    }
}

pub fn parse_gog(d: &serde_json::Value, id: &str, now: u64) -> Option<Game> {
    if d["id"].as_u64()?.to_string() != id || d["game_type"].as_str()? != "game" {
        return None;
    }
    let slug = d["slug"].as_str().filter(|slug| valid_slug(slug))?;
    let art_url = d["images"]["background"].as_str().and_then(|url| {
        let url = format!("https:{}", url);
        valid_gog_art(&url).then_some(url)
    });
    Some(Game {
        product: Product { store: Store::Gog, id: id.into() },
        title: d["title"].as_str()?.into(),
        description: String::new(),
        release: d["release_date"].as_str().unwrap_or("").into(),
        upcoming: d["is_pre_order"].as_bool().unwrap_or(false),
        free_to_play: false,
        controllers: false,
        local_multiplayer: false,
        price: None,
        price_checked_at: None,
        checked_at: Some(now),
        slug: Some(slug.into()),
        art_url,
        giveaway: None,
        dlc_parent: None,
        dlc_candidates: Vec::new(),
        dlc_catalog_checked: false,
    })
}

fn valid_gog_art(url: &str) -> bool {
    let Some((host, path)) = url.strip_prefix("https://").and_then(|u| u.split_once('/')) else { return false };
    matches!(host, "images-1.gog-statics.com" | "images-2.gog-statics.com" | "images-3.gog-statics.com" | "images-4.gog-statics.com")
        && path.strip_suffix(".jpg").is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn gog_artwork(url: &str) -> Result<Vec<u8>, String> {
    if !valid_gog_art(url) {
        return Err("Invalid GOG artwork URL".into());
    }
    download_art(url)
}

/// The newer Steam catalogue uses a hashed file path in the exact product
/// header response. Permit only that product ID, known CDN hosts and an
/// optional numeric version timestamp, not arbitrary response URLs.
fn valid_steam_header(url: &str, id: &str) -> bool {
    let Some((host, path)) = url.strip_prefix("https://").and_then(|u| u.split_once('/')) else { return false };
    let (path, query) = path.split_once('?').map_or((path, None), |(p, q)| (p, Some(q)));
    if query.is_some_and(|q| !q.strip_prefix("t=").is_some_and(|n| !n.is_empty() && n.len() <= 20 && n.bytes().all(|b| b.is_ascii_digit())))
    {
        return false;
    }
    let legacy = format!("steam/apps/{id}/header.jpg");
    if host == "cdn.cloudflare.steamstatic.com" && path == legacy {
        return true;
    }
    if !matches!(host, "shared.akamai.steamstatic.com" | "shared.cloudflare.steamstatic.com") {
        return false;
    }
    let prefix = format!("store_item_assets/steam/apps/{id}/");
    let Some(hash) = path.strip_prefix(&prefix).and_then(|p| p.strip_suffix("/header.jpg")) else {
        return false;
    };
    matches!(hash.len(), 40 | 64) && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Exact hero or verified catalogue header art for the same Steam ID.
pub fn steam_artwork(url: &str, id: &str) -> Result<Vec<u8>, String> {
    if !(Product { store: Store::Steam, id: id.into() }).valid()
        || (url != format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{id}/library_hero.jpg") && !valid_steam_header(url, id))
    {
        return Err("Invalid Steam artwork URL".into());
    }
    download_art(url)
}

fn download_art(url: &str) -> Result<Vec<u8>, String> {
    let agent = http_agent(8);
    agent
        .get(url)
        .header("User-Agent", concat!("Heronite-Discover/", env!("CARGO_PKG_VERSION")))
        .call()
        .and_then(|mut r| r.body_mut().with_config().limit(2 * 1024 * 1024).read_to_vec())
        .map_err(|e| e.to_string())
}

/// Coordinates in the controller-first shelf grid. Empty rows are skipped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShelfFocus {
    pub row: usize,
    pub column: usize,
}

impl ShelfFocus {
    pub fn clamp(&mut self, lengths: &[usize]) {
        if lengths.get(self.row).copied().unwrap_or(0) == 0 {
            self.row = lengths.iter().position(|&n| n != 0).unwrap_or(0);
        }
        self.column = self.column.min(lengths.get(self.row).copied().unwrap_or(0).saturating_sub(1));
    }
    pub fn move_by(&mut self, lengths: &[usize], vertical: isize, horizontal: isize) {
        self.clamp(lengths);
        if vertical != 0 {
            let mut next = self.row as isize + vertical.signum();
            while next >= 0 && (next as usize) < lengths.len() {
                if lengths[next as usize] != 0 {
                    self.row = next as usize;
                    break;
                }
                next += vertical.signum();
            }
        }
        self.column = self.column.saturating_add_signed(horizontal);
        self.clamp(lengths);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn disabled_and_disconnected() {
        let mut pref = Preferences::default();
        assert!(Store::ALL.into_iter().all(|s| pref.visible(s, false)));
        pref.disabled.insert(Store::Steam);
        assert!(!pref.visible(Store::Steam, true));
        pref.connected_only = true;
        assert!(!pref.visible(Store::Gog, false));
        assert!(pref.visible(Store::Gog, true));
        assert!(!pref.visible(Store::Steam, true));
    }

    #[test]
    fn identity_and_regional_price_validation() {
        let mut raw = json!({"620":{"success":true,"data":{"type":"game","steam_appid":620,"name":"Portal 2","price_overview":{"currency":"AUD","initial":1000,"final":500,"discount_percent":50}}}});
        let game = parse_steam(&raw, "620", 100).unwrap();
        assert!(game.price.unwrap().fresh(200));
        assert!(!parse_steam(&raw, "620", 100).unwrap().price.unwrap().fresh(3700));
        raw["620"]["data"]["price_overview"]["currency"] = json!("USD");
        assert!(parse_steam(&raw, "620", 100).unwrap().price.is_none());
        assert_eq!(parse_steam_kind(&raw, "620", None, 100, Region::UnitedStates).unwrap().price.unwrap().currency, "USD");
        raw["620"]["data"]["type"] = json!("dlc");
        assert!(parse_steam(&raw, "620", 100).is_none());
        raw["620"]["data"]["type"] = json!("game");
        raw["620"]["data"]["steam_appid"] = json!(621);
        assert!(parse_steam(&raw, "620", 100).is_none());
        assert_ne!(Product { store: Store::Steam, id: "620".into() }, Product { store: Store::Gog, id: "620".into() });
    }

    #[test]
    fn steam_software_and_adult_only_apps_do_not_enter_verified_shelves() {
        let mut raw = json!({"431960":{"success":true,"data":{"type":"game","steam_appid":431960,"name":"Wallpaper Engine",
            "genres":[{"id":"4"},{"id":"51"},{"id":"57"}]}}});
        assert!(parse_steam(&raw, "431960", 1).is_none());
        raw["431960"]["data"]["genres"] = json!([{"id":"4"}]);
        raw["431960"]["data"]["content_descriptors"]["ids"] = json!([3]);
        assert!(parse_steam(&raw, "431960", 1).is_none());
        raw["431960"]["data"]["content_descriptors"]["ids"] = json!([]);
        raw["431960"]["data"]["is_free"] = json!(true);
        let game = parse_steam(&raw, "431960", 1).unwrap();
        assert!(game.free_to_play);
        assert!(!game.is_giveaway(1));
        assert!(game.current_price(1).is_none());
    }

    #[test]
    fn steam_header_art_requires_exact_id_and_allowlisted_path() {
        let url = "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/4262460/db8e0cf43c9475b96fb9446b4908de79fcb9f619/header.jpg?t=1795595062";
        assert!(valid_steam_header(url, "4262460"));
        assert!(!valid_steam_header(url, "4262461"));
        assert!(!valid_steam_header(&url.replace("shared.akamai.steamstatic.com", "example.com"), "4262460"));
        assert!(!valid_steam_header(&url.replace("header.jpg", "../../header.jpg"), "4262460"));
        assert!(!valid_steam_header(&format!("{url}&url=anything"), "4262460"));
    }

    #[test]
    fn controller_focus_skips_empty_shelves_and_clamps() {
        let mut focus = ShelfFocus { row: 0, column: 2 };
        let lengths = [3, 0, 1, 4];
        focus.move_by(&lengths, 1, 0);
        assert_eq!(focus, ShelfFocus { row: 2, column: 0 });
        focus.move_by(&lengths, 1, 0);
        focus.move_by(&lengths, 0, 9);
        assert_eq!(focus, ShelfFocus { row: 3, column: 3 });
        focus.move_by(&lengths, -1, 0);
        assert_eq!(focus, ShelfFocus { row: 2, column: 0 });
        focus.clamp(&[2, 0, 0]);
        assert_eq!(focus, ShelfFocus::default());
    }

    #[test]
    fn search_never_accepts_prices_or_merges_editions() {
        let result = json!({"items":[{"type":"app","id":1,"name":"Same","price":{"currency":"AUD","final":100}}, {"type":"app","id":2,"name":"Same"}, {"type":"bundle","id":3,"name":"Same"}, {"type":"app","id":1,"name":"Duplicate"}]});
        let games = parse_search(&result).unwrap();
        assert_eq!(games.len(), 2);
        assert_ne!(games[0].product, games[1].product);
        assert!(games.iter().all(|g| g.price.is_none() && g.checked_at.is_none()));
    }

    #[test]
    fn gog_bundle_never_becomes_an_alternative() {
        let mut raw = json!({"id":1497779763u64,"title":"Disco Elysium","game_type":"pack","slug":"disco_elysium_underrail"});
        assert!(parse_gog(&raw, "1497779763", 1).is_none());
        assert!(alternative(&Product { store: Store::Steam, id: "632470".into() }).is_none());
        raw["game_type"] = json!("game");
        assert!(parse_gog(&raw, "1497779763", 1).unwrap().price.is_none());
        assert!(parse_gog(&raw, "1497779764", 1).is_none());
        assert!(alternative(&Product { store: Store::Steam, id: "413150".into() })
            .is_some_and(|p| p.store == Store::Gog && p.id == "1453375253"));
    }

    #[test]
    fn expired_prices_never_display_as_current() {
        let price =
            Price { currency: "AUD".into(), initial: 100, final_price: 50, discount_percent: 50, checked_at: 20, expires_at: Some(30) };
        assert!(price.fresh(29));
        assert!(!price.fresh(30));
        assert!(!price.fresh(19));
    }

    #[test]
    #[ignore = "explicit live source contract check"]
    fn steam_live_contract() {
        let game = Steam.product("620", 100).unwrap();
        assert_eq!(game.title, "Portal 2");
        assert_eq!(game.product.id, "620");
        assert!(game.price.is_none_or(|p| p.currency == "AUD"));
    }

    #[test]
    fn fixtures_never_assert_prices_or_rankings() {
        assert!(fixtures().iter().all(|g| g.price.is_none() && g.checked_at.is_none()));
        assert!(Store::Epic.capabilities().giveaways && Store::Steam.capabilities().popularity);
    }
}

#[cfg(test)]
mod iteration_tests {
    use super::*;
    use serde_json::json;

    fn product(id: &str) -> Product {
        Product { store: Store::Steam, id: id.into() }
    }

    #[test]
    fn artwork_retry_respects_both_cooldowns() {
        assert!(!artwork_retry_due(299, Some(300), None));
        assert!(artwork_retry_due(300, Some(300), None));
        assert!(!artwork_retry_due(300, Some(300), Some(360)));
        assert!(artwork_retry_due(360, Some(300), Some(360)));
    }

    #[test]
    fn snapshot_and_exact_dlc_require_known_parent_and_inventory() {
        let s = OwnershipSnapshot::parse(br#"{"steam_owned_app_ids":[1091500,620],"steam_owned_dlc":{"1091500":[1495710]}}"#).unwrap();
        assert!(s.owns(&product("1091500")));
        assert!(s.owns(&product("1495710")));
        assert!(s.missing_dlc(&product("2138330"), &product("1091500")));
        assert!(!s.missing_dlc(&product("1495710"), &product("1091500")));
        assert!(!s.missing_dlc(&product("2138330"), &product("620")));
        assert!(!s.missing_dlc(&product("2138330"), &product("1903340")));
        assert!(OwnershipSnapshot::parse(br#"{"steam_owned_app_ids":[620],"token":"not allowed"}"#).is_err());
        assert!(OwnershipSnapshot::parse(br#"{"steam_owned_app_ids":[620],"steam_owned_dlc":{"1091500":[]}}"#).is_err());
        assert!(OwnershipSnapshot::parse(br#"{"steam_owned_app_ids":[0]}"#).is_err());
    }

    #[test]
    fn dlc_requires_exact_child_type_and_parent_and_valid_price() {
        let parent = product("1091500");
        let mut raw = json!({"2138330":{"success":true,"data":{"type":"dlc","steam_appid":2138330,
            "fullgame":{"appid":"1091500"},"name":"Phantom Liberty","price_overview":{"currency":"AUD","initial":4495,"final":2697,"discount_percent":40}}}});
        assert!(parse_steam(&raw, "2138330", 100).is_none());
        let dlc = parse_steam_dlc(&raw, "2138330", &parent, 100).unwrap();
        assert_eq!(dlc.dlc_parent, Some(parent.clone()));
        assert_eq!(dlc.current_price(100).unwrap().final_price, 2697);
        assert!(dlc.current_price(3700).is_none());
        assert!(parse_steam_dlc(&raw, "2138330", &product("620"), 100).is_none());
        raw["2138330"]["data"]["type"] = json!("bundle");
        assert!(parse_steam_dlc(&raw, "2138330", &parent, 100).is_none());
    }

    #[test]
    fn hide_owned_alternatives_does_not_join_entitlement() {
        let games = fixtures();
        let steam = games.iter().find(|g| g.product == product("1903340")).unwrap();
        let gog = games.iter().find(|g| g.product == alternative(&steam.product).unwrap()).unwrap();
        let owns = |p: &Product| p == &steam.product;
        assert!(!commercial_eligible(steam, true, owns));
        assert!(!commercial_eligible(gog, true, owns));
        assert!(!owns(&gog.product));
        assert!(commercial_eligible(steam, false, owns));
        assert!(commercial_eligible(gog, true, |_| false)); // disconnected/unknown
        let mut other = gog.clone();
        other.product.id = "999999".into();
        assert!(commercial_eligible(&other, true, owns)); // identical title but different ID
    }

    #[test]
    fn cancel_obsolete_followups_and_preserve_exact_detail() {
        let p = product("1903340");
        let alt = alternative(&p).unwrap();
        assert!(request_in_scope(&p, true, true, None, None, true));
        assert!(!request_in_scope(&p, false, true, None, None, true));
        assert!(!request_in_scope(&p, true, true, None, None, false));
        assert!(!request_in_scope(&p, true, true, Some(Store::Gog), None, true));
        assert!(!request_in_scope(&p, true, false, None, Some(&product("620")), true));
        assert!(request_in_scope(&alt, true, false, Some(Store::Steam), Some(&p), true));
        assert!(!request_in_scope(&alt, true, false, Some(Store::Steam), Some(&p), false));
    }

    #[test]
    fn carousel_wraps_and_pauses_for_interaction() {
        assert_eq!(carousel_index(0, 5, -1), Some(4));
        assert_eq!(carousel_index(4, 5, 1), Some(0));
        assert_eq!(carousel_index(0, 0, 1), None);
        assert!(carousel_autoplay(true, true, false, false, 9));
        assert!(!carousel_autoplay(false, true, false, false, 99));
        assert!(!carousel_autoplay(true, true, true, false, 99));
        assert!(!carousel_autoplay(true, true, false, true, 99));
        assert!(!carousel_autoplay(true, true, false, false, 8));
    }
}
