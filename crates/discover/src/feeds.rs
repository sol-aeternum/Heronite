//! Bounded public provider feeds for the opt-in experiment. A feed candidate
//! is not a product: Steam app IDs must pass the existing appdetails check.
//! Epic offers are verified in the promotion feed itself.

use super::{download_art, hex_id, http_agent, valid_slug, Game, Price, Product, Region, Store};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum FeedKind {
    SteamChart,
    SteamStore,
    GogDeals,
    EpicGiveaways,
}

impl FeedKind {
    pub const ALL: [Self; 4] = [Self::EpicGiveaways, Self::SteamChart, Self::SteamStore, Self::GogDeals];
    pub fn store(self) -> Store {
        match self {
            Self::SteamChart | Self::SteamStore => Store::Steam,
            Self::GogDeals => Store::Gog,
            Self::EpicGiveaways => Store::Epic,
        }
    }
    pub fn ttl(self) -> u64 {
        match self {
            Self::EpicGiveaways => 900,
            _ => 3600,
        }
    }

    pub fn fetch(self, now: u64) -> Result<Feed, String> {
        self.fetch_region(now, Region::Australia)
    }

    pub fn fetch_region(self, now: u64, region: Region) -> Result<Feed, String> {
        let country = region.country();
        let currency = region.currency();
        let locale = region.locale();
        let url = match self {
            Self::SteamChart => "https://api.steampowered.com/ISteamChartsService/GetMostPlayedGames/v1/".into(),
            Self::SteamStore => format!("https://store.steampowered.com/api/featuredcategories?cc={country}&l=english"),
            Self::GogDeals => format!("https://catalog.gog.com/v1/catalog?limit=12&order=desc:discount&productType=in:game&countryCode={country}&currencyCode={currency}&locale=en-US"),
            Self::EpicGiveaways => format!("https://store-site-backend-static.ak.epicgames.com/freeGamesPromotions?locale={locale}&country={country}&allowCountries={country}"),
        };
        let value = response(&url, 512 * 1024)?;
        let feed = match self {
            Self::SteamChart => parse_chart(&value, now),
            Self::SteamStore => parse_steam_store_region(&value, now, region),
            Self::GogDeals => parse_gog_deals_region(&value, now, region),
            Self::EpicGiveaways => parse_epic_region(&value, now, region),
        };
        feed.ok_or_else(|| "Invalid discovery feed response".into())
    }
}

fn response(url: &str, limit: u64) -> Result<Value, String> {
    let mut response = http_agent(12)
        .get(url)
        .header("User-Agent", concat!("Heronite-Discover/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| e.to_string())?;
    let bytes = response.body_mut().with_config().limit(limit).read_to_vec().map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Placement {
    Trending,
    Discount,
    New,
    Upcoming,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FeedEntry {
    pub product: Product,
    pub placement: Placement,
    /// Actual weekly Valve rank, not position in the filtered shelf.
    pub rank: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Feed {
    pub kind: FeedKind,
    pub checked_at: u64,
    pub rollup_date: Option<u64>,
    pub entries: Vec<FeedEntry>,
    pub giveaways: Vec<Game>,
}

impl Feed {
    fn new(kind: FeedKind, now: u64) -> Self {
        Self { kind, checked_at: now, rollup_date: None, entries: Vec::new(), giveaways: Vec::new() }
    }

    pub fn fresh(&self, now: u64) -> bool {
        self.checked_at <= now
            && now - self.checked_at < self.kind.ttl()
            && (self.kind != FeedKind::SteamChart || self.rollup_date.is_some_and(|d| d <= now && now - d < 14 * 86400))
    }
}

fn steam_product(id: u64) -> Option<Product> {
    let product = Product { store: Store::Steam, id: id.to_string() };
    product.valid().then_some(product)
}

/// Steam's global weekly most-played chart (not an Australian sales chart).
pub fn parse_chart(body: &Value, now: u64) -> Option<Feed> {
    let chart = &body["response"];
    let date = chart["rollup_date"].as_u64()?;
    if date > now || now - date >= 14 * 86400 {
        return None;
    }
    let mut feed = Feed::new(FeedKind::SteamChart, now);
    feed.rollup_date = Some(date);
    let mut ids = BTreeSet::new();
    let mut ranks = BTreeSet::new();
    for row in chart["ranks"].as_array()?.iter().take(8) {
        let Some(product) = row["appid"].as_u64().and_then(steam_product) else {
            continue;
        };
        let Some(rank) = row["rank"].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|&n| n > 0) else {
            continue;
        };
        if ids.insert(product.clone()) && ranks.insert(rank) {
            feed.entries.push(FeedEntry { product, placement: Placement::Trending, rank: Some(rank) });
        }
    }
    feed.entries.sort_by_key(|e| e.rank);
    Some(feed)
}

/// Public Australian Store front page. A candidate can still be an add-on,
/// package, demo or hardware product. Never trust its displayed price or
/// release assertion until exact appdetails validates the base game.
pub fn parse_steam_store(body: &Value, now: u64) -> Option<Feed> {
    parse_steam_store_region(body, now, Region::Australia)
}

pub fn parse_steam_store_region(body: &Value, now: u64, region: Region) -> Option<Feed> {
    if body["status"].as_u64() != Some(1) {
        return None;
    }
    let mut feed = Feed::new(FeedKind::SteamStore, now);
    for (name, placement, limit) in
        [("specials", Placement::Discount, 5), ("new_releases", Placement::New, 2), ("coming_soon", Placement::Upcoming, 2)]
    {
        let mut seen = BTreeSet::new();
        for row in body[name]["items"].as_array()?.iter().take(limit) {
            if row["type"].as_u64() != Some(0) || row["currency"].as_str() != Some(region.currency()) {
                continue;
            }
            let Some(product) = row["id"].as_u64().and_then(steam_product) else {
                continue;
            };
            if seen.insert(product.clone()) {
                feed.entries.push(FeedEntry { product, placement, rank: None });
            }
        }
    }
    Some(feed)
}

/// A bounded candidate page from GOG's Australian catalogue. Do not use
/// the indexed price as an offer: validate exact product and /prices.
pub fn parse_gog_deals(body: &Value, now: u64) -> Option<Feed> {
    parse_gog_deals_region(body, now, Region::Australia)
}

pub fn parse_gog_deals_region(body: &Value, now: u64, region: Region) -> Option<Feed> {
    let mut feed = Feed::new(FeedKind::GogDeals, now);
    let mut seen = BTreeSet::new();
    for row in body["products"].as_array()?.iter().take(12) {
        if row["productType"].as_str() != Some("game")
            || row["price"]["baseMoney"]["currency"].as_str() != Some(region.currency())
            || row["price"]["finalMoney"]["currency"].as_str() != Some(region.currency())
            || row["price"]["discount"].as_str().is_none()
        {
            continue;
        }
        let Some(id) = row["id"].as_str() else {
            continue;
        };
        let product = Product { store: Store::Gog, id: id.into() };
        if product.valid() && seen.insert(product.clone()) {
            feed.entries.push(FeedEntry { product, placement: Placement::Discount, rank: None });
        }
        if feed.entries.len() == 4 {
            break;
        }
    }
    Some(feed)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Giveaway {
    pub starts_at: u64,
    pub ends_at: u64,
}

impl Giveaway {
    pub fn active(&self, now: u64) -> bool {
        self.starts_at <= now && now < self.ends_at
    }
}

fn timestamp(s: &Value) -> Option<u64> {
    let dt = chrono::DateTime::parse_from_rfc3339(s.as_str()?).ok()?;
    u64::try_from(dt.timestamp()).ok()
}

fn epic_art(url: &str) -> bool {
    let Some((host, path)) = url.strip_prefix("https://").and_then(|u| u.split_once('/')) else {
        return false;
    };
    matches!(host, "cdn1.epicgames.com" | "cdn2.epicgames.com" | "cdn2.unrealengine.com")
        && !path.is_empty()
        && path.len() <= 512
        && path.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
        && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b))
}

pub fn epic_artwork(url: &str) -> Result<Vec<u8>, String> {
    if !epic_art(url) {
        return Err("Invalid Epic artwork URL".into());
    }
    // Verified Epic CDN thumbnail transform; never modify offer links.
    // The original wide PNG can exceed our bounded artwork response cap.
    download_art(&format!("{url}?w=800&h=450&resize=1"))
}

/// Accept only the free-games channel's currently active, free-to-keep
/// base-game promotion, with exact AUD cents, zero voucher discount and an
/// unambiguous official product-home mapping. Upcoming mystery offers,
/// DLC, bundles, free-to-play, trials, and subscription benefits stay out.
pub fn parse_epic(body: &Value, now: u64) -> Option<Feed> {
    parse_epic_region(body, now, Region::Australia)
}

pub fn parse_epic_region(body: &Value, now: u64, region: Region) -> Option<Feed> {
    let mut feed = Feed::new(FeedKind::EpicGiveaways, now);
    let mut seen = BTreeSet::new();
    let elements = body["data"]["Catalog"]["searchStore"]["elements"].as_array()?;
    for item in elements.iter().take(64) {
        let game = parse_epic_game(item, now, region);
        if let Some(game) = game {
            if seen.insert(game.product.clone()) {
                feed.giveaways.push(game);
            }
        }
        if feed.giveaways.len() >= 6 {
            break;
        }
    }
    Some(feed)
}

fn parse_epic_game(item: &Value, now: u64, region: Region) -> Option<Game> {
    if item["offerType"].as_str()? != "BASE_GAME"
        || item["status"].as_str()? != "ACTIVE"
        || item["isCodeRedemptionOnly"].as_bool()?
        || !item["categories"].as_array()?.iter().any(|c| c["path"].as_str() == Some("freegames"))
        || !item["categories"].as_array()?.iter().any(|c| c["path"].as_str() == Some("games/edition/base"))
    {
        return None;
    }
    let namespace = item["namespace"].as_str().filter(|s| hex_id(s))?;
    let offer = item["id"].as_str().filter(|s| hex_id(s))?;
    let product = Product { store: Store::Epic, id: format!("{namespace}-{offer}") };
    let price = &item["price"]["totalPrice"];
    let initial = price["originalPrice"].as_u64()?;
    if price["currencyCode"].as_str()? != region.currency()
        || price["currencyInfo"]["decimals"].as_u64()? != 2
        || initial == 0
        || price["discountPrice"].as_u64()? != 0
        || price["voucherDiscount"].as_u64()? != 0
        || price["discount"].as_u64()? != initial
    {
        return None;
    }
    let mut windows = item["promotions"]["promotionalOffers"]
        .as_array()?
        .iter()
        .filter_map(|group| group["promotionalOffers"].as_array())
        .flatten()
        .filter_map(|offer| {
            let setting = &offer["discountSetting"];
            if setting["discountType"].as_str()? != "PERCENTAGE" || setting["discountPercentage"].as_u64()? != 0 {
                return None;
            }
            let mut g = Giveaway { starts_at: timestamp(&offer["startDate"])?, ends_at: timestamp(&offer["endDate"])? };
            if !item["expiryDate"].is_null() {
                g.ends_at = g.ends_at.min(timestamp(&item["expiryDate"])?);
            }
            g.active(now).then_some(g)
        });
    let giveaway = windows.next()?;
    // Multiple active windows are ambiguous.
    if windows.next().is_some() {
        return None;
    }
    let slugs: BTreeSet<&str> = item["offerMappings"]
        .as_array()?
        .iter()
        .filter(|m| m["pageType"].as_str() == Some("productHome"))
        .filter_map(|m| m["pageSlug"].as_str().filter(|s| valid_slug(s)))
        .collect();
    if slugs.len() != 1 {
        return None;
    }
    let slug = slugs.first()?.to_string();
    let art_url = item["keyImages"]
        .as_array()
        .and_then(|images| images.iter().find(|i| i["type"].as_str() == Some("OfferImageWide")))
        .and_then(|i| i["url"].as_str().filter(|url| epic_art(url)))
        .map(str::to_owned);
    Some(Game {
        product,
        title: item["title"].as_str()?.into(),
        description: item["description"].as_str().unwrap_or("").into(),
        release: String::new(),
        upcoming: false,
        free_to_play: false,
        controllers: false,
        local_multiplayer: false,
        price: Some(Price {
            currency: region.currency().into(),
            initial,
            final_price: 0,
            discount_percent: 100,
            checked_at: now,
            expires_at: Some(giveaway.ends_at),
        }),
        price_checked_at: Some(now),
        checked_at: Some(now),
        slug: Some(slug),
        art_url,
        giveaway: Some(giveaway),
        dlc_parent: None,
        dlc_candidates: Vec::new(),
        dlc_catalog_checked: false,
    })
}

/// GOG's exact-product regional price subresource, separate from product
/// metadata. Match both self and product links; accept only one AUD entry.
/// Amounts are integer minor units, not decimal strings or USD casts.
pub fn gog_price(id: &str, now: u64) -> Result<Option<Price>, String> {
    gog_price_region(id, now, Region::Australia)
}
pub fn gog_price_region(id: &str, now: u64, region: Region) -> Result<Option<Price>, String> {
    if !(Product { store: Store::Gog, id: id.into() }).valid() {
        return Err("Invalid product ID".into());
    }
    let value = response(&format!("https://api.gog.com/products/{id}/prices?countryCode={}", region.country()), 64 * 1024)?;
    Ok(parse_gog_price_region(&value, id, now, region))
}

pub fn parse_gog_price(d: &Value, id: &str, now: u64) -> Option<Price> {
    parse_gog_price_region(d, id, now, Region::Australia)
}
pub fn parse_gog_price_region(d: &Value, id: &str, now: u64, region: Region) -> Option<Price> {
    if d["_links"]["self"]["href"].as_str()? != format!("/api/products/{id}/prices?countryCode={}", region.country())
        || d["_links"]["product"]["href"].as_str()? != format!("https://api.gog.com/products/{id}")
    {
        return None;
    }
    let mut prices = d["_embedded"]["prices"].as_array()?.iter().filter(|p| p["currency"]["code"].as_str() == Some(region.currency()));
    let p = prices.next()?;
    if prices.next().is_some() {
        return None;
    }
    let cents = |v: &Value| {
        let s = v.as_str()?.strip_suffix(&format!(" {}", region.currency()))?;
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u64>().ok()
    };
    let initial = cents(&p["basePrice"])?;
    let final_price = cents(&p["finalPrice"])?;
    if initial == 0 || final_price > initial || final_price == 0 {
        return None;
    }
    // Rounded from the exact AUD minor units; no dependence on localized
    // price text or a cross-currency conversion.
    let discount_percent = (((initial - final_price) as u128 * 100 + initial as u128 / 2) / initial as u128) as u64;
    Some(Price { currency: region.currency().into(), initial, final_price, discount_percent, checked_at: now, expires_at: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chart_is_a_bounded_source_rank_not_filtered_position() {
        let now = 1_800_000_000;
        let mut input = json!({"response":{"rollup_date":now - 86400, "ranks":[
            {"rank":3,"appid":620}, {"rank":1,"appid":730}, {"rank":1,"appid":571},
            {"rank":4,"appid":620}, {"rank":4,"appid":0}, {"rank":7,"appid":570}
        ]}});
        let feed = parse_chart(&input, now).unwrap();
        assert_eq!(feed.entries.iter().map(|e| e.rank.unwrap()).collect::<Vec<_>>(), [1, 3, 7]);
        assert!(feed.fresh(now));
        assert!(!feed.fresh(now + 3600));
        input["response"]["rollup_date"] = json!(now + 1);
        assert!(parse_chart(&input, now).is_none());
        input["response"]["rollup_date"] = json!(now - 14 * 86400);
        assert!(parse_chart(&input, now).is_none());
    }

    #[test]
    fn steam_store_index_never_claims_a_product_price() {
        let raw = json!({"status":1, "specials":{"items":[
            {"type":0,"id":620,"currency":"AUD","final_price":0},
            {"type":1,"id":921,"currency":"AUD","final_price":0},
            {"type":0,"id":621,"currency":"USD"},
            {"type":0,"id":620,"currency":"AUD"}]},
            "new_releases":{"items":[{"type":0,"id":123,"currency":"AUD"}]},
            "coming_soon":{"items":[{"type":0,"id":456,"currency":"AUD"}]}});
        let feed = parse_steam_store(&raw, 100).unwrap();
        assert_eq!(feed.entries.len(), 3);
        assert_eq!(feed.entries[0].product.id, "620");
        assert_eq!(feed.entries[0].placement, Placement::Discount);
        assert!(feed.entries.iter().all(|e| e.rank.is_none()));
        assert!(feed.giveaways.is_empty());
    }

    fn epic_offer() -> Value {
        json!({
            "offerType":"BASE_GAME","status":"ACTIVE","isCodeRedemptionOnly":false,
            "namespace":"0123456789abcdef0123456789abcdef", "id":"abcdef0123456789abcdef0123456789",
            "title":"Example", "description":"Fixture", "expiryDate":null,
            "categories":[{"path":"freegames"},{"path":"games/edition/base"}],
            "offerMappings":[{"pageType":"productHome","pageSlug":"example"}],
            "price":{"totalPrice":{"originalPrice":2499,"discountPrice":0,"voucherDiscount":0,"discount":2499,
                "currencyCode":"AUD","currencyInfo":{"decimals":2}}},
            "promotions":{"promotionalOffers":[{"promotionalOffers":[{"startDate":"2026-12-03T16:00:00Z",
                "endDate":"2026-12-10T16:00:00Z","discountSetting":{"discountType":"PERCENTAGE","discountPercentage":0}}]}]}
        })
    }

    #[test]
    fn epic_promo_requires_current_exact_aud_free_to_keep_base_game() {
        let now = timestamp(&json!("2026-12-09T16:00:00Z")).unwrap();
        let raw = epic_offer();
        let game = parse_epic_game(&raw, now, Region::Australia).unwrap();
        assert!(game.product.valid());
        assert!(game.is_giveaway(now));
        assert_eq!(game.current_price(now).unwrap().initial, 2499);
        assert_eq!(game.url(), "https://store.epicgames.com/p/example");
        assert!(!game.is_giveaway(now + 900));
        assert!(game.current_price(now + 900).is_none());
        assert!(parse_epic_game(&raw, now + 86400, Region::Australia).is_none());
        assert!(parse_epic_game(&raw, now - 10 * 86400, Region::Australia).is_none());
        for (pointer, value) in [
            ("/offerType", json!("BUNDLE")),
            ("/status", json!("INACTIVE")),
            ("/isCodeRedemptionOnly", json!(true)),
            ("/price/totalPrice/currencyCode", json!("USD")),
            ("/price/totalPrice/currencyInfo/decimals", json!(0)),
            ("/price/totalPrice/originalPrice", json!(0)),
            ("/price/totalPrice/voucherDiscount", json!(2499)),
            ("/price/totalPrice/discountPrice", json!(1)),
            ("/offerMappings/0/pageSlug", json!("../unsafe")),
            ("/id", json!("../unsafe")),
            ("/categories/0/path", json!("games")),
            ("/promotions/promotionalOffers/0/promotionalOffers/0/discountSetting/discountPercentage", json!(20)),
        ] {
            let mut invalid = raw.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            assert!(parse_epic_game(&invalid, now, Region::Australia).is_none(), "{pointer}");
        }
        let mut feed = json!({"data":{"Catalog":{"searchStore":{"elements":[raw.clone(),raw]}}}});
        assert_eq!(parse_epic(&feed, now).unwrap().giveaways.len(), 1);
        feed["data"]["Catalog"]["searchStore"]["elements"] = json!([]);
        assert!(parse_epic(&feed, now).unwrap().giveaways.is_empty());
    }

    #[test]
    fn gog_catalogue_candidates_require_game_and_aud() {
        let item = json!({"id":"123","productType":"game","price":{"discount":"-50%",
            "baseMoney":{"currency":"AUD"},"finalMoney":{"currency":"AUD"}}});
        let mut invalid = item.clone();
        invalid["productType"] = json!("dlc");
        invalid["id"] = json!("124");
        let mut foreign = item.clone();
        foreign["id"] = json!("125");
        foreign["price"]["finalMoney"]["currency"] = json!("USD");
        let feed = parse_gog_deals(&json!({"products":[item.clone(), invalid, foreign, item]}), 100).unwrap();
        assert_eq!(feed.entries.len(), 1);
        assert_eq!(feed.entries[0].product.id, "123");
        assert!(feed.entries[0].rank.is_none());
    }

    #[test]
    fn gog_price_is_exact_region_cents_and_never_a_claim() {
        let raw = json!({"_links":{"self":{"href":"/api/products/123/prices?countryCode=AU"},
            "product":{"href":"https://api.gog.com/products/123"}},
            "_embedded":{"prices":[{"currency":{"code":"USD"},"basePrice":"999 USD","finalPrice":"10 USD"},
                {"currency":{"code":"AUD"},"basePrice":"6995 AUD","finalPrice":"5595 AUD"}]}});
        let price = parse_gog_price(&raw, "123", 100).unwrap();
        assert_eq!((price.initial, price.final_price, price.discount_percent), (6995, 5595, 20));
        assert_eq!(price.currency, "AUD");
        assert!(parse_gog_price_region(&raw, "123", 100, Region::UnitedStates).is_none());
        let mut us = raw.clone();
        us["_links"]["self"]["href"] = json!("/api/products/123/prices?countryCode=US");
        assert_eq!(parse_gog_price_region(&us, "123", 100, Region::UnitedStates).unwrap().final_price, 10);
        assert!(price.expires_at.is_none());
        assert!(parse_gog_price(&raw, "124", 100).is_none());
        let mut dup = raw.clone();
        dup["_embedded"]["prices"].as_array_mut().unwrap().push(raw["_embedded"]["prices"][1].clone());
        assert!(parse_gog_price(&dup, "123", 100).is_none());
        for bad in ["5595 USD", "55.95 AUD", "-1 AUD", "99999 AUD", "0 AUD"] {
            let mut invalid = raw.clone();
            invalid["_embedded"]["prices"][1]["finalPrice"] = json!(bad);
            assert!(parse_gog_price(&invalid, "123", 100).is_none());
        }
    }
}
