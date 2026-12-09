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
