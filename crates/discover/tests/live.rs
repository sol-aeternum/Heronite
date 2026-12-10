//! Explicit network contract checks; never part of the default test run.
use heronite_discover::{Gog, Provider, Steam, Store};

#[test]
#[ignore = "explicit live source contract check"]
fn steam_search_has_only_unpriced_exact_candidates() {
    let games = Steam.search("portal 2").unwrap();
    assert!(games.iter().any(|g| g.product.store == Store::Steam && g.product.id == "620"));
    assert!(games.len() <= 12 && games.iter().all(|g| g.price.is_none() && g.checked_at.is_none()));
}

#[test]
#[ignore = "explicit live source contract check"]
fn gog_product_has_exact_id_and_official_handoff_but_no_aud_price() {
    let game = Gog.product("1453375253", 100).unwrap();
    assert_eq!(game.product.store, Store::Gog);
    assert_eq!(game.product.id, "1453375253");
    assert_eq!(game.url(), "https://www.gog.com/game/stardew_valley");
    assert!(game.price.is_none());
}

fn current_time() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

#[test]
#[ignore = "explicit live source contract check"]
fn live_steam_chart_and_australian_store_indices() {
    use heronite_discover::{FeedKind, Placement};
    let now = current_time();
    let chart = FeedKind::SteamChart.fetch(now).unwrap();
    assert!(chart.fresh(now));
    assert!(!chart.entries.is_empty() && chart.entries.len() <= 8);
    assert!(chart.entries.iter().all(|e| e.rank.is_some() && e.placement == Placement::Trending));
    let store = FeedKind::SteamStore.fetch(now).unwrap();
    assert!(store.entries.iter().any(|e| e.placement == Placement::Discount));
    assert!(store.entries.iter().all(|e| e.rank.is_none() && e.product.valid()));
}

#[test]
#[ignore = "explicit live source contract check"]
fn live_epic_giveaways_only_current_verified_aud_claims() {
    use heronite_discover::FeedKind;
    let now = current_time();
    let feed = FeedKind::EpicGiveaways.fetch(now).unwrap();
    assert!(feed.fresh(now));
    for game in &feed.giveaways {
        assert!(game.is_giveaway(now));
        assert!(game.current_price(now).is_some_and(|p| p.currency == "AUD" && p.final_price == 0));
        assert!(game.url().starts_with("https://store.epicgames.com/p/"));
    }
}

#[test]
#[ignore = "explicit live source contract check"]
fn live_gog_australian_price_is_exact() {
    use heronite_discover::FeedKind;
    let feed = FeedKind::GogDeals.fetch(current_time()).unwrap();
    assert!(!feed.entries.is_empty() && feed.entries.len() <= 4);
    assert!(feed.entries.iter().all(|e| e.product.store == Store::Gog && e.product.valid()));
    let price = heronite_discover::gog_price("1453375253", current_time()).unwrap().unwrap();
    assert_eq!(price.currency, "AUD");
    assert!(price.initial >= price.final_price && price.final_price > 0);
}

#[test]
#[ignore = "explicit live source contract check"]
fn live_steam_dlc_independently_verifies_exact_parent() {
    let now = current_time();
    let base = Steam.product("1091500", now).unwrap();
    assert!(base.dlc_candidates.iter().any(|p| p.id == "2138330"));
    let dlc = Steam::dlc("2138330", &base.product, now).unwrap();
    assert_eq!(dlc.product.id, "2138330");
    assert_eq!(dlc.dlc_parent, Some(base.product));
    assert!(dlc.current_price(now).is_none_or(|p| p.currency == "AUD" && p.initial >= p.final_price));
}

#[test]
#[ignore = "explicit live regional source contract check"]
fn live_us_source_contracts_do_not_confuse_display_currency_with_region() {
    use heronite_discover::{gog_price_region, FeedKind, Region};
    let now = current_time();
    let region = Region::UnitedStates;
    let steam = Steam::product_region("1903340", now, region).unwrap();
    let gog = gog_price_region("2125022825", now, region).unwrap().unwrap();
    assert_eq!(steam.current_price(now).unwrap().currency, "USD");
    assert_eq!(gog.currency, "USD");
    assert!(steam.region_url(region).ends_with("?cc=us"));
    assert!(steam.region_url(Region::Australia).ends_with("?cc=au"));
    for kind in [FeedKind::SteamStore, FeedKind::GogDeals, FeedKind::EpicGiveaways] {
        let feed = kind.fetch_region(now, region).unwrap();
        assert!(feed.fresh(now));
        assert!(feed.giveaways.iter().all(|g| g.current_price(now).is_some_and(|p| p.currency == "USD")));
    }
}
