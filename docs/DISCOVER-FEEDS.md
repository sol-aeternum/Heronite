# Discover — second experimental slice: Australian offers and live discovery

This extends `experiment/discover-storefront` only, building on commit
`0c9db230b7c2a77f10e6bf26e1906dbb9c7dc5d7`. The experiment remains
disabled by default (`HERONITE_EXPERIMENT_DISCOVER=1` to opt in), and
all existing store account pages and Collection services remain separate.
No upstream merge, PR, or Reliquary deployment is intended.

The original [vertical-slice report](DISCOVER-EXPERIMENT.md) is retained
as the historical first review. **This document supersedes its feed
coverage matrix, request schedule, limitations and recommendation.**

## UI direction

Desktop and controller-first console share the same feed, price,
ownership, cache and shelf model. The hierarchy now follows the supplied
concept more closely:

1. Compact store/filter/search/region controls and refresh; no full-width
   refresh panel displacing the spotlight.
2. Cinematic feature with store, verified regional price, original price
   when discounted, accent discount, view and wishlist actions.
3. **Trending · Steam most played worldwide**, with Valve's dated weekly
   rollup and the original source ranks (not renumbered after filtering).
4. **Offers & giveaways**, putting genuine active free-to-keep offers
   first, then interleaving verified Steam and GOG discounts rather than
   comparing unrelated games as a global price ranking.
5. Curated, current free-to-keep, recent releases, upcoming and local
   multiplayer/controller shelves below. A known empty state is not a
   fabricated result.

The grid uses Heronite's existing typography, palette, artwork loading,
focus outlines, scroll handles and controller hooks. Console LB/RB
continues to switch the account pages; D-pad/A/B/Y navigates Discover.
Both views use the same exact product and wishlist identity. The region
is explicitly **Australia / AUD**, not inferred from a user's language.
The existing launch/download services remain responsible for verified
Steam and GOG ownership. Epic's claim is an explicit **official product
page handoff**; no automatic claim or store authentication is used.

## Updated provider capability matrix

| Provider | Catalogue/search | Release discovery | Popularity / charts | AU offers | Free to keep | Handoff |
|---|---|---|---|---|---|---|
| Steam | Verified app-ID lookup; bounded search | Regional storefront candidate feed, then exact app details | Weekly worldwide most played, original ranks | Exact app details with AUD price | Not inferred from zero price or free-to-play | Steam URI when connected; official app page otherwise |
| GOG | Exact lookup, regional discount candidate feed | Product release/preorder metadata | No asserted ranking | Exact AU product price subresource | No verified claim feed | Exact official product card |
| Epic Games | Active promotion base-game offers only, not a global catalogue | No | No | Verified AUD zero-price timed giveaway only | Active offer + positive original AUD + zero final AUD + exact explicit promotion window | Exact official product-home claim flow |
| Amazon Games | No verified feed | No | No | No | Website only | Official claim/subscription site |
| itch.io | No verified feed | No | No | No | No | Official catalogue |
| Xbox / PC Game Pass | No verified feed | No | No | No | No | Australian subscription site; Windows PC install only |
| Battle.net | No verified feed | No | No | No | No | Official shop |
| EA | No verified feed | No | No | No | No | Official games page |
| Ubisoft | No verified feed | No | No | No | No | Official shop |
| Rockstar | No verified feed | No | No | No | No | Official shop |

A public reachable response is **not** proof of a documented commercial
redisplay licence. All newly observed contracts are provisional,
read-only, opt-in experimental sources; provider approval/terms and
artwork rights still need review before general distribution.

## Verified source contracts (9 December 2026)

### Steam – chart and Australian offerings

- [Public Valve chart response](https://api.steampowered.com/ISteamChartsService/GetMostPlayedGames/v1/):
  HTTP 200 returned `response.rollup_date` and `ranks[]` with numeric
  `rank`, `appid`, `last_week_rank` and `peak_in_game`. The observed
  rollup was 8 December 2026 UTC. Its first three were IDs 730, 570 and
  578080. This is the global most-played chart, **not an Australian
  sales chart or a growth calculation**. The original rank is retained
  even when an entry is excluded.
- [Australian Store candidate index](https://store.steampowered.com/api/featuredcategories?cc=au&l=english):
  HTTP 200, `status:1`, `specials.items`, `new_releases.items`,
  `coming_soon.items`. Observed specials included Cyberpunk 2077
  (1091500), Project Zomboid (108600) and Red Dead Redemption (2668510).
  Indexed data is **not** a sufficient product-type/price contract.
  Fetch the existing exact `appdetails?appids=<id>&cc=au&l=english`
  contract once per admitted candidate, and require matching numeric
  app ID, base game and AUD price overview. Skip non-games, DLC,
  bundles, unverified product types and adult-only sexual content.
  The chart actually contained Wallpaper Engine (431960), type
  `"game"` but software-specific genres 51, 53, 55 and 57; the
  experimental game shelf excludes software genres without renumbering
  later ranks. A missing price is not a zero-price offer. A verified
  Steam `is_free` is labelled **Free to play**, never free-to-keep.
- [Valve Web API terms](https://steamcommunity.com/dev/apiterms)
  and [Steamworks documentation](https://partner.steamgames.com/doc/webapi_overview)
  were reachable. The public chart and store endpoints are not
  established as documented consumer offers redistribution APIs.
  No key is used or embedded; no rate-limit bypass, private endpoints,
  authenticated scraping or catalog-wide crawling.
- Exact app details also supply `header_image`. Modern Steam CDN
  headers use `store_item_assets/steam/apps/<appid>/<hex hash>/header.jpg`;
  allow only the returned exact app ID, known Steam CDN hosts, expected
  hexadecimal hash and optional numeric cache-buster. Retain existing
  legacy artwork for the curated spotlight. This restored chart art
  that was unavailable via legacy header URLs.

### GOG – Australian regional prices and deals

- [Regional exact product price](https://api.gog.com/products/2125022825/prices?countryCode=AU):
  HTTP 200. Require both exact returned self link
  `/api/products/<id>/prices?countryCode=AU` and exact product link.
  `_embedded.prices[]` contains multiple currencies. Accept exactly
  one row where `currency.code == "AUD"` and both `basePrice` and
  `finalPrice` are integer minor-unit strings suffixed ` AUD`.
  No conversion from USD. Reject malformed, ambiguous, wrong-region,
  zero-final or inverted prices. Derive a whole-percent discount
  by rounding from the exact integer amounts, not from marketing copy.
  Examples actually observed: product 2125022825 (Clair Obscur) was
  6995 → 5595 AUD cents; 1453375253 (Stardew Valley) was 1699 →
  1699; 1456460669 (Baldur's Gate 3) was 8995 → 8995. These are
  point-in-time values, **not guaranteed current prices**. No expiry is
  supplied, so do not invent one.
- [Australian GOG catalogue candidates](https://catalog.gog.com/v1/catalog?limit=12&order=desc:discount&productType=in:game&countryCode=AU&currencyCode=AUD&locale=en-US):
  HTTP 200, returned `products[]` with numeric-string ID,
  `productType:game`, `price.baseMoney.currency:AUD` and
  `price.finalMoney.currency:AUD`. The observed discount-ordered
  page included Alice VR (1170675521) and Outward Definitive Edition
  (1091409855). It is a bounded candidate page only; no rank or price
  is copied from the index. Revalidate exact `api.gog.com/products/<id>`
  with `game_type:game` and the exact regional prices subresource
  before displaying a discount. The three previously verified GameDB
  exact-ID alternatives remain separate products.
- [GOG developer documentation](https://docs.gog.com/) was reachable;
  no explicit supported public regional consumer price redistribution
  contract was established. GOG price and art follow-ups are separately
  gated on current provider enablement.

### Epic – active free-to-keep, not a catalogue or an entitlement

- [Public AU promotion feed](https://store-site-backend-static.ak.epicgames.com/freeGamesPromotions?locale=en-AU&country=AU&allowCountries=AU):
  HTTP 200; `data.Catalog.searchStore.elements[]`. The observed
  response contained **Strange Antiquities**, exact namespace
  `ca2e8ee2cacc4b69abd275a50422b010`, offer ID
  `72bd05148adb4e2cacb8b2efaa4c0297`, base game, active status,
  `freegames` and `games/edition/base` categories, AUD original
  2499, final 0, discount 2499, voucher 0, decimals 2.
  Its active percentage window was 3 December 2026 16:00 UTC to
  10 December 2026 16:00 UTC, `discountPercentage:0` (remaining
  percentage, not the markdown). Require all those predicates,
  exact namespace+offer identity, an unambiguous official
  product-home slug and a single active timed window. Clamp expiry
  to offer expiry when supplied. Reject future windows, expired
  windows, regular free-to-play, voucher/claim-code deals, DLC, bundles,
  subscription benefits and unverified mystery-game placeholders.
  Other feed entries in the sample contained current paid discounts
  or future paid discounts, not free-to-keep. Do not treat them as gifts.
- The official [product page](https://store.epicgames.com/p/strange-antiquities-e37660)
  was reachable (HTTP 200), and [Epic's free games page](https://store.epicgames.com/en-US/free-games)
  was reachable. Use the unambiguous feed product-home slug, not an
  automated claim or payment flow. The bound cache has a 15-minute
  trust window and the exact provider expiry: at either limit, hide
  current claim badges/$0 and don't promote it in the giveaway shelf.
  A new successful feed immediately invalidates removed promotions.
  Save the offer and namespace separately from any Collection entry;
  Legendary's existing library app name is **not** the same ID.
  Discover cannot yet prove Epic entitlements from this offer mapping.
  On return, request only the already-connected Epic account library
  refresh, using the existing service, not a full-library refresh.
- The supplied promotional wide image is an official CDN URL under
  `cdn1.epicgames.com`; an 800×450 resize query returned an 83 kB
  JPEG (original PNG 3.94 MB). Only exact allowlisted HTTPS artwork
  hosts/paths and fixed resize parameters; no modification of claim
  or offer links. All media is subject to size validation and a cap.
  [Epic terms](https://www.epicgames.com/site/en-US/tos) were reachable,
  but no explicit documented public EGS promotion-feed redisplay licence
  was verified. Retain experimental status pending appropriate approval.

### Optional aggregator

The IsThereAnyDeal [documentation](https://docs.isthereanydeal.com/) and
[terms](https://isthereanydeal.com/terms/) again returned HTTP 403 on
this review. Current terms, user/installation key registration,
attribution, region coverage and required offer-link handling remain
unverified. Do **not** bypass access restrictions, hardcode a shared key,
or integrate until those obligations are known. GameDB remains
metadata/verified exact ID provenance, not a live price source.

## Request and state bounds

- Four public index/feed calls maximum on first Discover visit (Epic,
  Steam chart, regional Steam storefront, GOG deal candidates), only
  if enabled, in the current filter and stale. No calls at application
  startup while Discover is unopened. One request/phase at a time on
  worker threads; price and art phases check visibility again.
- Upper shelves hydrate at most 6 chart candidates, 3 Steam specials,
  2 GOG deals, the 2 featured products and up to 6 active giveaway
  records (from a capped feed), with exact validation before display.
  Explicit Refresh extends the bounded sets (8 chart, 5 specials,
  2 new releases, 2 upcoming, 4 GOG sale candidates and the existing
  curated set). No pagination or whole-catalogue crawl.
- 12s feed/product/price timeout, 8s artwork timeout, capped bodies
  (512 KiB feeds, 64 KiB GOG prices, 2 MiB artwork and product details).
  No redirects, credentials or arbitrary network URL fetching.
  Existing platform trust store validation remains enabled.
- Steam/GOG offers and index results are fresh for one hour; Epic
  claims for 15 minutes or the actual end date, whichever is first.
  Weekly chart rollup must itself be no older than 14 days and not
  in the future. A 30s UI-only redraw expires badges while visible;
  it does not make a network request. Reentry or explicit Refresh
  rechecks stale feeds. A five-minute per-feed or per-product failure
  delay applies. A failing candidate or feed cannot suppress the
  other independent providers.
- Persistent data stays within `<HERONITE_DATA_DIR>/experiment-discover/`.
  `feeds.json` holds separate bounded source snapshots; existing
  `listings.json`, `preferences.json` and artwork remain compatible.
  Maximum 64 product records, evicting only non-curated, non-wishlisted,
  non-selected oldest candidates; discard the corresponding generated
  art when successfully saving. Existing Collection data is read-only.
  Disabled/filtered/hidden providers stop queued follow-ups. An
  already-sent request may finish safely; no follow-up if disabled.
  The shelf layout also hides capability-inapplicable chart, offer and
  release rows; official storefront exploration remains available.
- Prices, product identity, DRM/store distinctions and source times are
  not inherited across products. Unknown/expired/unavailable offers
  remain visibly unknown. No purchasing/claiming within Heronite.

## Verification and native captures

Captured the actual Linux desktop and console presentations at 1672×941
on 9 December 2026, using isolated fixture ownership (not real accounts)
and fresh live feed data. The native app obtained four manifests and 13
verified listings, with 13 artwork files. The chart retained ranks
1, 2, 3, 5 and 6; software at rank 4 was excluded without blocking
other provider work. See the independent Steam and GOG prices for Clair
Obscur (A$67.16 and A$55.95), Cyberpunk 2077 at A$26.98,
and the Epic Strange Antiquities free-to-keep offer (original A$24.99,
ends 10 December at 16:00 UTC). These are recorded observations, not
guarantees of availability when viewed later.

- [Desktop landing](discover-screenshots/v2-desktop.png)
- [Console landing with keyboard-driven controller focus](discover-screenshots/v2-console.png)
- [Desktop alternative AU offers](discover-screenshots/v2-offers-detail.png)
- [Desktop giveaway detail and official action](discover-screenshots/v2-giveaway-detail.png)
- [Epic-only capability filter](discover-screenshots/v2-epic-filter.png)
- [Disabled live providers; other storefront handoffs remain](discover-screenshots/v2-disabled.png)
- [Offline with deliberately expired cache](discover-screenshots/v2-offline.png)

Native checks: disconnected accounts still show offers; installed CS2
and owned/uninstalled PUBG show different actions; console D-pad-equivalent
keyboard input selected a chart card and opened the giveaway detail.
The Epic-only filter removed the Steam chart and Steam search control.
With all three live providers disabled and stale cache, both discovery
cache hashes stayed unchanged and no provider errors were logged.
With an offline proxy and the providers reenabled, all four feed requests
failed independently, but cached curated metadata/art and ownership
remained usable, while expired prices, ranks and claim badges disappeared.
Without the feature flag the Discover debug route did not open and the
normal four-game Collection remained visible. The local Collection and
Steam/GOG account library fixture hashes were unchanged. The sideload
fixture gained only normal existing startup cover metadata; stripping
the two added art fields reproduced its original exact hash. No
discovery entries were added to ownership, and no claim, purchase,
install, or actual account refresh was triggered.

Formatting passed (`cargo fmt --all -- --check`), strict Clippy passed
for heronite, heronite-discover and heronite-i18n with all targets and
`-D warnings`, and the native heronite dev build completed. The Cloud
verification used a local extracted Linux dependency toolchain, disabled
dev debug info and package dev optimisation to fit available resources.
14 Discover unit tests, 511 existing data tests, and 7 localisation
tests passed (532 total); 6 explicitly enabled network contract tests
also passed. Physical controller hardware, Windows, real account
ownership refresh, actual claim and purchase handoffs remain untested.

## Recommendation

Continue the UX experiment: unlike the first slice, this can present
genuine weekly chart data, two independently checked regional paid
offer providers and a time-limited free-to-keep feed. This is not yet
a production go/no-go recommendation: provider licensing and stable
contract review, additional verified storefront coverage, regional
expiry/price collection with the user's consent, physical controllers,
Windows and real account claim/return tests are still outstanding.
