# Discover: experimental storefront

> **Historical first slice.** See [Discover — second experimental slice](DISCOVER-FEEDS.md) for the current feed coverage, Australian offers, layout and verification.

**Branch:** `experiment/discover-storefront` — forked from `integration/reliquary` at
`5378595b382009a3343a243a4474979a49685595`. This is a review-only prototype,
not a Reliquary deployment or an upstream proposal.

## Try the vertical slice

Discover is deliberately off by default. Set the environment switch on the
process (not the global system environment):

```sh
HERONITE_EXPERIMENT_DISCOVER=1 cargo run -p heronite
```

Open **Stores → Discover**. All previous Stores account pages are still
available; in console mode LB/RB cycles through them as before. To open the
experiment directly for a smoke test, also set `HERONITE_DEBUG_PAGE=discover`;
`HERONITE_DEBUG_CONSOLE=1` selects the controller-first presentation.

The concept supplied on 9 December 2026 informed the full-width cinematic
spotlight, artwork-forward horizontal shelves, storefront chips, badges,
separate offers and controller hints. The concept's amounts, rankings,
ownership status and giveaway end times are **not** data sources. The
spotlight and seed set are explicitly curated, not trending.

- Select a game to check its listing and open details. Use the official-store
  button for unowned products; use the existing Collection's own Play /
  Install route for exactly identified owned products.
- The initial visit checks one visible featured listing. The **Check curated
  shelf** action checks the small seed set sequentially; it is not a crawler.
  Search is local as you type, with a deliberate Steam online search (Enter /
  Search Steam, or console OSK Done). Search hits have no price until a
  base-game product detail has been validated.
- **Stores & filters** has a persistent Connected only toggle and individual
  enable/disable switches for all ten stores. The chips choose the current
  view; the filter does not edit account settings. Connected stores sort
  ahead of disconnected ones where account state is available.
- The wishlist persists exact store product IDs, independently of the
  Collection. Separate Steam and GOG products can both be wished.
- Prices are Australian dollars only. Details show last checked in UTC.
  Stale/unavailable prices are never made into discounts. No expiry is
  inferred from the last-checked timestamp.
- Console: D-pad navigates the two-dimensional shelf grid, A opens, B
  returns, Y opens the OSK, LB/RB changes the existing Stores page. The
  selected card is outlined and the focused shelf is scrolled into view.

## Source contracts and capability matrix

Review date: **2026-12-09**. `Live` means a read-only listing contract
implemented and its public response inspected, not a commercial agreement
with that storefront. `Lookup` means only known product IDs, not a global
catalogue feed. Public reachability is not proof of a supported or licensed
production API; Valve/GOG terms and artwork redistribution rights need a
specific review before any release. No authenticated scraping, account
credentials, access-restriction bypasses, affiliate-link changes, payment
handling, purchases, or automatic claims are used.

| Store | Catalogue / search | Releases | Popularity | Regional price | Free-to-keep | Subscription | Handoff |
|---|---|---|---|---|---|---|---|
| Steam | Live lookup + bounded search | Per-listing metadata | No | Live AUD when supplied | No | No | Exact app page; Steam URI when connected, browser otherwise |
| GOG | Live known-ID lookup; no online search | Per-listing metadata | No | No verified AUD price contract | No | No | Exact official product card |
| Epic Games | No | No | No | No | No | No | Official store |
| Amazon Games | No | No | No | No | No | Website only | Official claim/subscription site |
| itch.io | No | No | No | No | No | No | Official catalogue |
| Xbox / PC Game Pass | No | No | No | No | No | Website only, not ownership | Australian PC Game Pass site; Windows only for PC installs |
| Battle.net | No | No | No | No | No | No | Official shop |
| EA | No | No | No | No | No | No | Official games site |
| Ubisoft | No | No | No | No | No | No | Official shop |
| Rockstar | No | No | No | No | No | No | Official shop |

### Verified contracts, provenance and gaps

- **Steam.** [Valve Web API overview](https://partner.steamgames.com/doc/webapi_overview)
  and [terms](https://steamcommunity.com/dev/apiterms) were reachable. The
  public Store endpoints below are already used by Heronite's metadata layer,
  but are **not** documented as a supported commercial offers API in the
  Web API overview. Treat them as provisional opt-in prototype sources.
  `GET https://store.steampowered.com/api/storesearch/?term=portal&l=english&cc=au`
  returned an `items` array of app IDs, names and a regional price object.
  We intentionally ignore search prices and bundles; app search does not
  prove base-game type. Limit to twelve distinct numeric app IDs.
  `GET https://store.steampowered.com/api/appdetails?appids=620&cc=au&l=english`
  returned the exact `620` envelope, `success:true`, `type:"game"`,
  `steam_appid:620`, name Portal 2, release/controller categories and an
  AUD price overview. The same shape was checked for app IDs 1903340
  (Clair Obscur: Expedition 33), 413150 (Stardew Valley) and 1086940
  (Baldur's Gate 3). Require exact canonical ID and base-game type; discard
  DLC/unavailable envelopes, missing/malformed/foreign price blocks, and
  invalid discounts. `initial` and `final` are integer cents;
  `discount_percent` is preserved; no guaranteed expiry in this contract.
  No Steam ranking inferred. `is_free` isn't evidence of free-to-keep.
  Steam hero art uses Heronite's existing exact app-ID CDN convention
  (`library_hero.jpg`); verified app 1903340 image returned 200.
- **GOG.** [Official developer docs](https://docs.gog.com/) reachable,
  primarily SDK/integration material, not a consumer price-feed contract.
  Heronite already uses `api.gog.com/products/<id>` for product media.
  `GET https://api.gog.com/products/2125022825?expand=description`
  returned exact numeric `id`, `game_type:"game"`, title Clair Obscur:
  Expedition 33, `slug`, official product card, release/preorder data and
  GOG CDN background image. Likewise 1453375253 and 1456460669. Require
  exact ID and base-game type, use only validated slug and a fixed GOG
  image-host allowlist. Open the product card, never the checkout endpoint.
  Responses did not supply a verified Australian price/expiry contract.
  No fabricated GOG price, popularity or claim state.
- **GameDB.** The existing LizardByte catalogue is metadata only.
  [Native-ID manifest](https://app.lizardbyte.dev/GameDB/store-index/v1/manifest.json)
  was schema 1, non-partial, Steam source 1 and GOG source 5. Exact native
  Steam ID shards pointed to a single record; the full record's
  `external_games` contained both native IDs. We then checked the provider
  product contracts, including product type. Only these three pairs enter
  the curated alternatives table:
  | GameDB record | Steam app | GOG product |
  |---|---:|---:|
  | [305152](https://app.lizardbyte.dev/GameDB/games/305152.json) | 1903340 | 2125022825 |
  | [17000](https://app.lizardbyte.dev/GameDB/games/17000.json) | 413150 | 1453375253 |
  | [119171](https://app.lizardbyte.dev/GameDB/games/119171.json) | 1086940 | 1456460669 |

  **Rejected collision:** [record 26472](https://app.lizardbyte.dev/GameDB/games/26472.json)
  maps Steam 632470 to GOG 1497779763, but the GOG product is
  `game_type:"pack"`, Disco Elysium + Underrail. No alternative created.
  [Record 27832](https://app.lizardbyte.dev/GameDB/games/27832.json) for The
  Witcher has Steam 20900 but no corresponding GOG ID; no title join.
  The curated table is a point-in-time experiment, not a runtime GameDB
  crawl. Products stay separate with their own storefront/edition/DRM
  context and ownership; no cross-store inheritance of price or entitlement.
- **Epic:** [developer portal](https://dev.epicgames.com/docs/epic-games-store)
  reachable, but a public consumer catalogue/pricing/free-claim API contract
  wasn't verified. No private GraphQL/store scrape or automated claim.
  [Official storefront](https://store.epicgames.com/).
- **Amazon:** [Gaming](https://gaming.amazon.com/) reachable. Subscription
  claims are account-dependent; no verified public offer/entitlement API.
  Website only.
- **itch.io:** [API overview](https://itch.io/docs/api/overview) and
  [server-side API](https://itch.io/docs/api/serverside) reachable. The
  documented account/game API is not a verified regional global offer feed.
  A future opt-in official RSS/catalogue experiment is worth investigating,
  but no prices/claim state are asserted. [Official games](https://itch.io/games).
- **Xbox:** [Australian PC Game Pass](https://www.xbox.com/en-AU/xbox-game-pass/pc-game-pass)
  official site responded with a redirect; no verified public catalogue
  contract. Do not treat subscriptions as ownership. Linux cannot install
  Windows Xbox/PC Game Pass packages; native Xbox account management is not
  added on Linux.
- **Battle.net:** [developer documentation](https://develop.battle.net/documentation)
  reachable, game-data APIs are not a verified consumer shop price feed.
  [Official shop](https://shop.battle.net/) responded with a redirect.
- **EA / Ubisoft / Rockstar:** official consumer sites reachable
  ([EA](https://www.ea.com/games), [Ubisoft](https://store.ubisoft.com/),
  [Rockstar](https://store.rockstargames.com/)); no verified documented live
  regional offer APIs established. Retain existing client/account pages.

### IsThereAnyDeal evaluation

[Documentation](https://docs.isthereanydeal.com/),
[API](https://api.isthereanydeal.com/), and
[terms](https://isthereanydeal.com/terms/) returned HTTP 403 in this
environment. This is a blocker to confirming the **current** API terms,
attribution, key requirements, region coverage, rate limits, and permitted
redisplay. No requests with credentials or integration were attempted, and
no alternate access was used to bypass the restriction.

ITAD is a promising optional *offers*, not ownership, provider: a later
go/no-go spike should verify the current contract with the publisher, use
an explicit user/installation-level key kept out of the repository, confirm
whether a specific client needs registration or attribution, and display
all mandated attribution. Preserve required returned offer/affiliate links
verbatim, region AU, currency, original/final amount, expiry, and check time.
Only map verified exact game/shop/edition/DRM IDs; a title-only match or
bundle must stay separate. No shared key, inferred expiry, currency
conversion, altered URL, unauthorised data redistribution, or auto-buy.

## Architecture and isolation

`heronite-discover` is a small independent provider/model crate. Both GPUI
presentations share the page's state, capability checks, exact product
identity, result cache, actions and preferences. All experimental persistent
files live below `<HERONITE_DATA_DIR>/experiment-discover/`:
`preferences.json`, `listings.json`, and ID-keyed validated artwork. The
metadata scraper and Collection cache aren't used for live pricing;
existing artwork URL conventions are reused without changing their cache.
The only Collection data-layer change exposes the Steam-owned snapshot the
library already reads, read-only. The existing GOG runner/product ID is used
to verify GOG ownership, with no title join. Retaining the existing library
links does not mean a different store's game is owned. Steam Family shares
are excluded from ownership assertions. Hidden/removed Collection items
are not silently re-added by Discover.

Queries are asynchronous background work: one provider request in flight,
12-second listing/search timeout, 8-second artwork timeout, capped response
bodies, no redirects, bounded search and a maximum of 64 cached product
records. A successful listing is reused for one hour; failure has a
five-minute per-product cooldown. Search has a five-second success cooldown
and five-minute failure cooldown. Batch failure skips remaining products of
that provider and continues with the other eligible provider. Page-hidden
and disabled providers stop queued/follow-up requests; an already-sent
request may finish. Only explicit curated-shelf loading requests all seed
products, sequentially; no full-catalogue crawl. Cached/fallback seed
listings remain readable offline. Account return is detected from window
activation after a product handoff; a manual refresh is also offered if the
handoff did not change window focus. Only the relevant already-started
connected Steam or GOG service is requested to refresh; no full-library
refresh from Discover. Purchase/claim itself remains external and explicit.

## Deliberate limits and next recommendation

This is a **continue cautiously** recommendation for the UX and native
controller interaction, not a recommendation to integrate or deploy.
Continue only if access/terms and reliable regional offers can be verified.
The experimental provider table is not a pretend ten-store catalogue.
Trending, broad new/upcoming discovery, free-to-keep and subscription feeds
remain explicit empty states. New/upcoming/discount/controller shelves are
filtered from *verified listings*, not exhaustive feeds. GOG doesn't yet
have online search, price or verified controller categories. Alternatives
are the three reviewed pairs; other editions, DLC and bundles aren't
offered as equivalent games. Fixture listings don't assert ownership,
prices, rankings, release dates or discounts. No live login or real
purchase/claim was used in verification. The next slice should secure
provider contracts, expand capability-specific discovery without crawling,
and test with consenting real accounts and physical controllers on Linux
and Windows before a release decision.

## Verification (isolated Linux review fixture)

Native GPUI screenshots, captured at 1672×941 under Xvfb/llvmpipe; **not**
mocked browser renders. Ownership/install badges are intentionally simulated
by a disposable three-game account-library fixture (Portal 2 installed,
Hades owned on Steam, Stardew Valley owned on GOG). No credentials, real
account, actual installs or launches were used. Prices and art in the
online screenshots are the actual provider responses at capture, not the
concept numbers and not promises of current sale prices.

- [Desktop landing](discover-screenshots/desktop.png)
- [Controller-first landing, Portal 2 focused](discover-screenshots/console.png)
- [Desktop detail with verified GOG alternative](discover-screenshots/desktop-offers.png)
- [Console horizontal shelf scroll, GOG ownership](discover-screenshots/console-scroll.png)
- [Console detail](discover-screenshots/console-detail.png)
- [Disabled providers / empty capability shelves](discover-screenshots/desktop-disabled.png)
- [Offline cache with expired prices](discover-screenshots/desktop-offline.png)

| Verification | Result |
|---|---|
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy -p heronite -p heronite-discover -p heronite-data -p heronite-i18n --all-targets -- -D warnings` | PASS |
| `cargo test -p heronite-discover -p heronite-data -p heronite-i18n` | PASS: 511 data, 7 Discover, 4 localization, 3 localization coverage; intentional ignored tests omitted |
| `cargo test -p heronite-discover -- --ignored --nocapture` | PASS: 3 explicit live contracts (Steam exact detail, Steam bounded search, GOG exact product) |
| `cargo build -p heronite` | PASS (dev, debug info off and generic dependency optimization 0 for the review machine) |
| Native desktop launch + curated shelf | PASS: 7 Steam AUD listings and 3 GOG listings without asserted price, all 10 art files loaded |
| Details, exact alternative, persistent wishlist | PASS: selected Steam spotlight, wrote wishlist, switched to distinct GOG product, wishlist restored after restart |
| Disconnected accounts and enablement | PASS: Connected only and individual storefront toggles persisted; both live providers disabled in a stale-cache fixture produced empty shelves, without changing discovery cache |
| Offline and stale | PASS: process-specific unreachable proxy, stale fixture timestamps: Steam failed, then GOG was attempted and failed; cached artwork/listings remained visible and prices were marked expired, not promoted |
| Controller focus | PASS using Heronite's native keyboard-to-pad mapping: D-pad movement, horizontal focus reveal, A to detail, B back, Y opens OSK; LB/RB navigates the preserved account pages |
| Feature off | PASS: with switch unset, direct Discover debug route declined, Collection opened |
| Collection preservation | PASS: SHA-256 of original sideload library, local metadata, Steam owned snapshot and GOG library fixture unchanged after discovery and controller checks |

The machine initially rejected its outbound proxy certificate under the
bundled CA roots. Discover now uses the operating system's configured
certificate store via `rustls-native-certs`, with the standard WebPKI
fallback if no native roots are available. TLS verification remains on;
the final three live contract tests and native requests succeeded. Existing
Heronite metadata networking was not changed. Physical controller hardware,
Windows, genuine entitlements, actual install/play handoffs and real
storefront return/claim flows still need a consenting-account test.
