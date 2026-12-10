# Discover pre-alpha 4 — independent purchasing region and display currency

This is an opt-in product experiment on `experiment/discover-storefront`,
not a Reliquary release. Previous milestone:
`940769346f8d4de231d90c84c3e4763b723f4873`. The experiment remains off
unless `HERONITE_EXPERIMENT_DISCOVER=1`. No catalogue crawl or changes
to the Collection, its metadata cache, or upstream integration are intended.

## Pricing and comparison

- Default display USD. Purchasing country is an independent preference:
  AU (default, matching the Australian test scenario) or US. More purchasing
  countries need verified country/currency contracts and taxes/availability
  evidence before adding them. This is not automatic geolocation or an account
  country override. Choose the country where the storefront account can
  legally buy; the store determines final eligibility and checkout.
- Supported display currencies are USD, AUD, EUR, GBP and CAD. Desktop has
  the native selector; console has controller-accessible choices in Stores &
  filters. Preferences persist separately from actual storefront offers.
- All prices remain their original integer minor units; source product,
  country-specific cache file, currency, check date and expiry are preserved.
  AU retains the previous cache names, US has separate listing/feed files.
  Country changes remove old offers from the visible state immediately and
  obsolete in-flight metadata results cannot repopulate it. Switching display
  currency never fetches a different country's commercial offers.
- Public ECB [daily EUR reference rates](https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml)
  are fetched asynchronously, with a 12-second timeout, 32 KiB limit, TLS
  verification, no redirects, and a one-hour retry interval. The observed
  reference date is displayed alongside converted values in detail. Integer
  fixed-point cross rates round once to cents, with an approximation marker.
  Reference rates are for information, not a payment/FX quote; if missing,
  malformed, future-dated or over four calendar days old, show actual local
  currency without inventing a rate. No card/payment processor is involved.
  [ECB reference-rate context](https://www.ecb.europa.eu/stats/policy_and_exchange_rates/euro_reference_exchange_rates/html/index.en.html).
- Comparison uses only the three independently verified native-ID pairs from
  iteration 2/3 (Clair Obscur, Stardew Valley, Baldur's Gate 3). Both products
  must have current positive native prices for the same purchasing country,
  independently verified base game listings, no DLC, upcoming/temporary free
  access or giveaways. Compare actual minor units before FX rounding. The
  best listed price and saving against the other listing can be shown even
  when one is a different DRM/platform option; rows retain native store,
  checkout price, and check date. This is not total checkout cost or
  guaranteed equivalence of store extras, DRM, achievements or platform
  support. An equal price is not advertised as a saving. Unmapped, stale,
  missing, disabled or unsupported offers are never ranked. Do not join by
  title. GameDB remains metadata, never live pricing or entitlement.
- Each eligible store's offer remains separate. The hero/card can indicate
  a better verified store; detail explicitly identifies the store and price.
  An actionable exact owned alternative is prioritized for Play/Install;
  otherwise the cheaper verified comparable offer can be the primary official
  handoff, with both stores still individually accessible. Store handoffs are still explicit; no purchase or automatic claim.

## Coverage and sources

All ten account/integration pages remain native. The existing matrix and
public source/rights limitations in [DISCOVER-FEEDS.md](DISCOVER-FEEDS.md)
still apply. No new commercial data provider or API key was introduced.

| Provider | AU & US listing contracts | Coverage |
| --- | --- | --- |
| Steam | Public appdetails/storesearch/featuredcategories country parameter, response currency validation; public Steam chart is global, not local sales | Verified base games, bounded search, chart, release candidates, regional prices, exact verified DLC |
| GOG | Public catalogue countryCode and currencyCode, exact product API, /prices self and product link validation, single matching currency row | Base games, discounts, prices; no full catalogue or search |
| Epic | Public country + allowCountries promotions endpoint, exact active base-game offer, native currency and claim window | Only verified free-to-keep promotions, not sale catalogue |
| Xbox / PC Game Pass | Official website only | Subscription, PC Game Pass Windows-only |
| Amazon Games | Official website only | Subscription/claim links |
| itch.io, Battle.net, EA, Ubisoft, Rockstar | Official websites only | No verified live offer feeds |
| ECB | Public daily reference-rate XML | Display conversion only; not a store or pricing aggregator |

The Steam/GOG/Epic public responses are observed contracts, not a promise
of stable licensed public commercial APIs. Product continuation requires
provider terms/rights review, caching limits, attribution, and regional
coverage. IsThereAnyDeal remains optional pending rights/key/attribution
review; do not put a shared secret into the client or modify offer links.

## Ownership evidence and safe testing

Steam's existing integration separates family from the client's BIsOwned
rows. The observed client API does **not** expose an independently verified
permanent license/expiry predicate. Fresh connected direct Steam IDs may
offer Play/Install (Steam decides license eligibility); they are labelled
library access, not necessarily ownership. Stale, closed, family-only,
manually installed and title-derived Collection twins cannot hide an offer
or authorize a guessed launch. Only explicit, validated and user-attested
permanent Steam snapshot IDs suppress commercial recommendations. Trending
retains owned games. DLC still needs exact verified parent and complete
snapshot inventory, never guessed missing entitlement or owned DLC ads.

GOG's account refresh returns current release IDs. Its logout intentionally
retains installed entries, so collection membership alone is insufficient.
Discover only considers the exact product owned after a successful normal
current-account refresh in the running process, with a matching fresh
library cache stamp. This process-local evidence is invalidated by sign-in/
logout and old refresh completion cannot establish verification for a new
account generation. Installed GOG remains Play where the existing exact
local launch route allows it, even after logout; it does not hide an ad
without verified account ownership. No new credential reads are added.

The preview is profile-isolated and deliberately does not see the real
account. For hands-on ownership filtering use the optional exact Steam
snapshot described in the preview README. Never copy credentials or set
`HERONITE_STEAM_DIR` to the production Steam directory: the existing
startup shortcut sweep can delete temporary files there and this override
is not an entitlement reader. For real library/account integration testing,
a user may explicitly use the normal existing account sign-in/refresh
inside an isolated test profile *on their own machine*, recognizing that
the normal integration writes that test profile and Steam client actions
may modify the real client. No actual login, production paths, or payment
in the cloud. The snapshot remains the safer read-only test.

## Artwork and responsiveness

Separate metadata/art network lanes and their bounds remain unchanged.
Artwork is local-only in the shared bounded image decoder/LRU with separate
Discover cache, hero-first priority, downsampled card textures and no
external URL requests from that loader. Logs distinguish cache readiness,
layout construction, and decoded GPUI texture creation (none imply first
actual frame). Rendered artwork bounds are recorded during clipped
prepaint; a 30-second coalesced audit while the page/window is visible
checks only currently visible products, with exact scope rechecked after
the background stat. Failed and deleted files are retried after the existing
per-product five-minute cooldown / provider backoff where applicable.
Failures in actual decoding invalidate the ready bit and texture generation.
No periodic full catalogue/library refresh; network remains bounded.

### Native captures

All images below are the actual native GPUI app, not edited mockups.
They show historical offers fetched from real providers at the indicated
check time, not prices promised at the time of reading this report.

- [Desktop landing](discover-screenshots/v4-desktop.png)
- [Desktop currency selector](discover-screenshots/v4-currency.png)
- [Desktop comparison](discover-screenshots/v4-desktop-detail.png)
- [Console landing](discover-screenshots/v4-console.png)
- [Console comparison, primary action focused](discover-screenshots/v4-console-detail.png)
- [Console settings](discover-screenshots/v4-console-settings.png)
- [Controller carousel](discover-screenshots/v4-console-carousel.png)
- [US purchasing country with AUD display](discover-screenshots/v4-console-us.png)

In the observed AU example, Steam listed Clair Obscur at AUD 67.16,
GOG at AUD 55.95. The display used the verified ECB 2026-12-09 rates
(approximately USD 44.27 versus USD 36.88), not the US storefront prices.
The comparison identified GOG and AUD 11.21 actual listed savings.
On switching the actual purchasing country to US, the independent native
prices were USD 47.99 and USD 39.99, respectively; this is distinct from
converting the Australian price. The AU listings and feed files were
byte-for-byte unchanged, and US files contained only USD native prices.
Switching display currency on the desktop while staying AU persisted
the selection and produced no extra commercial requests. Keyboard-
equivalent console currency and region controls persisted both
preferences and restored the prior AU cache on switching back.

## Matched performance observations

Exact previous packaged build 94076934 versus this native quick-profile
build, both with stripped binaries in extracted AppImage payloads.
Debian 13, single 1672×941 Xvfb display, software Vulkan (llvmpipe), same
isolated fixture and identical source assets on warm starts, no compiler
or other intentional workload. Three alternated matched warm process
launches plus two alternated matched cold Discover-cache launches, and a
separate same-process LB/RB-style page revisit for each warm run.
The cold runs retain the isolated application's configuration but remove
the Discover cache; real provider latency and promotions can vary.
The warm rate fixture is the actual verified ECB daily response, never an
invented FX rate. A fresh enough price and artwork remain available even
if a feed is being rechecked.

Raw data: [timings.json](discover-screenshots/v4-timings.json). Times are
wall seconds from extracted AppRun start unless shown in milliseconds.
Window map uses visible X11 window discovery. Pixel samples use clipped
hero and first-shelf image-region color diversity (checked against actual
captures), sampled at ~0.1s plus capture overhead. Layout observation is
the first sample after the app log; cache and layout *page* markers are
relative to Discover construction, not the process clock. The cache phase
includes worker queue, deserialization/stat and UI state application,
not a standalone disk read. New texture timing includes request queue,
decode/resize, worker delivery and GPUI texture creation, **not** GPU
presentation. Wrapper checksum/extraction is excluded here and separately
tested through the shipped entry point.

| Metric | Warm v3 median | Warm v4 median | Cold v3 median | Cold v4 median |
| --- | ---: | ---: | ---: | ---: |
| Window visible | 0.154s | 0.345s | 0.134s | 0.211s |
| Discover header pixels | 0.311s | 0.514s | 0.278s | 0.368s |
| Cache phase (page ms) | 167 | 178 | 155 | 175 |
| Layout constructed (page ms) | 178 | 194 | 163 | 180 |
| Hero pixels | 0.726s | 0.779s | 1.206s | 1.103s |
| First shelf artwork pixels | 0.726s | 0.779s | 2.083s | 2.302s |
| Same-process revisit hero pixels | 0.197s | 0.355s | — | — |
| RSS at sampling cutoff | 241.8 MiB | 218.4 MiB | 249.2 MiB | 223.2 MiB |
| Completed store metadata/art requests | 2 | 2 | 33 | 31.5 |

Warm hero ranges were 0.716–0.818s before and 0.533–1.197s after.
Window-map ranges 0.153–0.167s vs 0.141–0.544s account for much of the
variation before page creation. The paired median gap from observed
layout marker to actual hero pixels was 0.369s vs 0.265s warm and
0.865s vs 0.678s cold; this is not decoder-only latency. New warm hero
request-to-texture-ready was 89, 122 and 94ms. Steam rejected one
non-game candidate per warm run and an Epic promotion feed rechecked
where stale; completed requests are counted through the sampling cutoff
(cold at least six seconds), not an unbounded crawl. Rate requests are
separate from store requests (one bounded ECB check when cold and
conversion is needed). The candidate reduced memory and cold hero
median and narrowed layout-to-art gaps, but **did not prove a warm-start
speedup**; median same-process revisit and first cold shelf paint were
slower. Page revisit used actual E/Q keyboard LB/RB navigation to the
Steam account page and back, no new page/texture construction logs.
Small-sample/scheduler variation, software GPU and pixel sampling limit
precision. Repeat matched measurements on CachyOS/hardware before any
integration decision; instrument the app startup, disk worker and actual
GPU presentation separately if the user sees a persistent regression.

## Verification

- Locked quick-profile build of native app, Epic login helper and
  extension host, then project AppImage packaging with temporary Debian
  `libcap.so.2` and access-bit correction, no update metadata or signing.
- `cargo fmt --all --check`; strict Clippy with `--all-targets -- -D warnings`
  for heronite, heronite-data, heronite-discover and heronite-i18n.
- 511 data tests, 22 Discover tests and seven localization tests passed
  (540 normal tests; one pre-existing data test ignored). Nine explicit
  live contract tests passed, including AU and US Steam/GOG/Epic, Steam
  chart and DLC parent, and dated ECB rates.
- Existing tests preserve exact native identifiers, no title/edition
  merges, scoped requests and disabled provider gating, known DLC
  completeness and carousel focus. New tests cover region mismatch,
  cross-rate rounding and expiry/future dates, missing rate fallback,
  exact native price savings, and both artwork cooldown boundaries.
- Actual packaged launcher, desktop and console: currency dropdown, native
  comparison, keyboard Down/Down/Right/Left carousel, detail entry, Back,
  currency/region choice and LB/RB page revisit. Controller focus starts on
  the actionable primary row; no handoff, purchase or claim was executed.
- Deleted the **visible** isolated Counter-Strike 2 artwork file while
  the console page remained open; it was restored automatically after 28s
  with the same SHA-256 and exactly one new Steam artwork request, no
  metadata/network refresh. The decode log confirmed texture recreation.
  No need to reload the page. The 299/300-second failure and provider
  cooldown boundaries are covered by unit tests; a full five-minute
  network-failure wait and real 429 were not deliberately induced.
- Sanitized installed-only GOG fixture and explicit synthetic Steam
  permanent-ID/DLC inventory: [GOG install route primary](discover-screenshots/v4-fixture-installed.png)
  was Play (not executed), while the game remained eligible commercially
  because installed-only is not ownership. [DLC / trending fixture](discover-screenshots/v4-fixture-dlc.png)
  shows a synthetic owned trending ID and verified discounted Phantom
  Liberty with explicitly complete missing-DLC inventory; the owned base
  game was excluded from commercial shelves. The screenshot is an
  entitlement **fixture**, not evidence of the user's accounts.
  Snapshot and both GOG fixture library/installed files retained their
  exact SHA-256 hashes across the run.
- [Offline](discover-screenshots/v4-offline.png): expired listings/FX,
  disabled GOG/Epic, local refused proxy. Three bounded Steam metadata
  attempts failed, no GOG or Epic requests, no expired discounts, rankings
  or claims presented as current. Cached art and curated entries remained
  navigable. Long secondary error labels can still clip on narrow console
  cards; full listing status is available in detail. Real account sign-in,
  license expiry/free weekend, hardware controller, launch/install,
  user checkout, and real provider throttling were not exercised.

## Recommendation

Continue as an isolated pre-alpha. The first genuinely useful product
signal is a correct native cross-store comparison without forcing the user
into a US purchasing region, with an ownership-first action before
purchase choices. Artwork recovery is now observed without navigation.
Do not merge/release yet: warm/startup and page-revisit performance still
need repeated hardware measurements and stronger presentation instrumentation;
the Steam client read cannot assert permanent licenses, and additional
region/store coverage and commercial data rights must be verified before
production. Keep the verified ID map narrow rather than manufacture
coverage. The next design polish should shorten narrow-card unavailable/
expired statuses and test the existing couch layout on Julian's actual
display and controller.
