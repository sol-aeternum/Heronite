# Discover iteration 3 — responsiveness, ownership and spotlight

Experimental branch only; feature gate remains off by default. This iteration
retains the verified Australian pricing sources from [iteration 2](DISCOVER-FEEDS.md)
and does not expand the provider set. The previous AppImage was tested by
Julian on CachyOS: official storefront redirects were correct, but cold
loading and artwork appeared too slow; the isolated profile could not see
his actual Steam library.

## Changes

- Cache reads remain on a worker and cached content is available before
  requests. A cold view reserves the hero and visible shelf heights using
  placeholders instead of a blank canvas. No invented game metadata/prices.
- The former single `loading` flag serialized all four feeds, every
  product verification, GOG's extra price resource, and artwork (including
  decoding and writing the file). It also constructed a new TLS agent and
  native trust store per request. This meant an early slow asset delayed
  unrelated prices and the first hero. Metadata now has one lane per
  provider (three maximum), with a 175 ms completion cooldown per lane;
  artwork has two lanes total, at most one per provider. Exact listing
  freshness and per-product/per-feed retries remain; 429/503 pauses the
  provider for 60 seconds, and other failures back off for five minutes
  per feed/product/asset. A filter, selection, search, wishlist or page exit
  discards obsolete queued work; already-started blocking HTTP calls may
  finish and cache source-validated results but cannot issue obsolete followups.
- Share two immutable, thread-safe HTTP agents for metadata and artwork,
  with separate original request timeouts and native certificate validation.
  First hero art and first-screen candidate art are prioritized; verified
  art downloads are decoded/resized and atomically written on a worker
  (960×450, or 1280×480 for the original cinematic Steam feature). Cache
  records/decoded art are bounded and independent of Collection.
- By default existing exact owned base games and the three previously
  verified same-game alternate store IDs are suppressed from the featured,
  discount, release, and curated recommendations. They remain in worldwide
  Trending with original ranks. Neither a title match nor alternate-store
  identity is a license/entitlement; Play/Install requires the existing
  actionable exact Collection/account mapping. An owned snapshot without
  a verified launch mapping is labelled Owned, launch availability
  unverified. Unknown ownership stays unknown. Store filters still work.
  Settings > Stores & filters > Hide owned games from recommendations
  restores commercial visibility. Wishlist/search are explicit user intent,
  so their owned games remain visible.
- A stable, verified spotlight carousel admits up to five distinct eligible
  games based on the existing curated pair, current giveaways, paid
  discounts and verified free-to-play chart entries. It shows fewer than
  three if insufficient current verified picks exist; no placeholder
  promoted as a real game. Use the on-screen previous/next arrows or
  D-pad Left/Right while the console hero is focused. Auto-advance after
  nine idle seconds only with full motion enabled, active window, no pointer
  hover and no controller focus on the hero. Navigation resets the timer.
  No motion transition or layout-height change.
- Steam's base-game appdetails `dlc[]` is only a candidate enumeration.
  Exact child appdetails must return `type:dlc`, exact child app ID,
  `fullgame.appid` matching the exact verified owned parent ID, and a fresh,
  positive AUD discount. Bundles, soundtracks, software, unrelated parents,
  unknown entitlements and already-owned DLC are never recommended.
  For now this shelf requires an explicit complete DLC-inventory snapshot:
  Steam's existing owned-game integration explicitly excludes DLC, hence
  a missing library entry is not proof of non-ownership. No GOG or Epic DLC
  assumptions. At most three explicitly checked owned parents and three
  candidate DLC per parent are admitted per bounded refresh.
- Friends activity remains separate/unimplemented. The existing chart
  is labelled global weekly most-played, not a friends feed.

## Read-only Steam ownership testing

Use the next preview's isolated launcher, without pointing it at your real
Heronite profile or copying any production files. Create a new small JSON
file **yourself** with numeric Steam app IDs from your verified library.
Use only permanent owned base-game IDs, not family-shared games. Example
**fixture only**, not a claim about your own account:

```json
{
  "steam_owned_app_ids": [730, 620, 1091500],
  "steam_owned_dlc": {
    "1091500": [1495710]
  }
}
```

A `steam_owned_dlc` key is your explicit assertion that you checked your
complete DLC inventory for that particular owned Steam base app. List
each owned DLC's numeric Steam app ID; an empty array means checked none
owned. Omit any parent whose DLC ownership you have not fully checked.
Do not include usernames, account IDs, tokens, credentials, file paths,
games not owned, or any other fields. The reader rejects unknown keys,
non-regular files, malformed IDs and oversized snapshots. The only data
read is the explicitly selected file; no scanning Steam or parsing
credentials. The snapshot is never written back or copied into Collection.
A snapshot does not sign in Steam or authorize Play/Install.

```sh
HERONITE_DISCOVER_STEAM_SNAPSHOT="/absolute/path/to/steam-owned.json" ./launch-discover-preview.sh desktop
HERONITE_DISCOVER_STEAM_SNAPSHOT="/absolute/path/to/steam-owned.json" ./launch-discover-preview.sh console
```

Restart the preview after editing the snapshot. Omit the variable to
disable it. The existing account integration remains authoritative where
it provides an actionable exact product mapping. Snapshot is a testing
aid; don't authenticate or claim/purchase within the isolated preview.

### Observed Steam public contracts (10 December 2026)

Public, unauthenticated exact Australian appdetails for base 1091500
(Cyberpunk 2077) returned `type:game` and DLC candidate IDs 2138330,
1495710 and 2060310. Child 2138330 (Phantom Liberty) independently returned
`type:dlc`, `steam_appid:2138330`, `fullgame.appid:"1091500"` and
AUD 4495 → 2697 cents, 40% discount. Only the exact child/parent listing
is allowed; this price was observed at a point in time, not guaranteed.
No new provider or authenticated scraping was introduced; the provisional
consumer redistribution rights limitations in the previous report still apply.

## Deliberately separate next milestone: pricing awareness

Keep exact verified store IDs and edition/DRM distinctions. Implement
USD display default with an independent purchasing-region selector,
persistent display currency, native regional prices where supported and
clearly estimated exchange conversions (rate source and check time).
Rank only like-for-like offers in one purchase region, and show cheapest
verified offer, storefront comparison and exact savings, without
overriding ownership-first actions or hiding unavailable prices. This
iteration retains AUD/Australia and the existing exact alternative detail
offers; it does not invent conversion or availability. Provider expansion
and commercial terms review remain future work.

## Native measurements — same cloud machine and fixture

Comparison used the previously delivered **4c061529 AppImage** (extracted)
and the newly built x86-64 quick-profile release-semantics binary (opt level
1, stripped), on the same Debian 13 cloud instance, Xvfb 1672×941, software
Vulkan, proxy/trust configuration, four public feeds from three disconnected stores, and the same four-game dummy Collection/Steam cache
(Counter-Strike 2 installed, Portal 2 installed, Cyberpunk 2077 and Clair
Obscur owned/uninstalled). No actual account or credentials.
Cold cleared only the isolated Discover cache; warm reused it. The
profile's existing library, runtime and GPU caches were kept; no compiler
was running during timed trials. Hero hovered during sampling to prevent
rotation. Sampling period ~0.25 s plus image capture cost; usable layout
and visible hero art sampled from rendered X11 pixels, first offer and
art arrival from cache writes. Visible first-screen art time is final
visible cards' latest file arrival (including partially visible final
offer); this is an upper bound/proxy for the final texture draw, not
instrumented GPU presentation latency. Peak RSS sampled from process
status, excludes compositor. Direct AppRun/binary start excludes the
wrapper's extraction overhead. These are small observational samples,
not hardware benchmarks or a performance SLA.

| Metric | Before cold | After cold | Before warm | After warm |
|---|---:|---:|---:|---:|
| First usable rendered layout | 2.13 s | 0.91 s | 0.52 s | 1.23 s |
| First verified offer cache | 2.34 s | 1.14 s | immediate cached | immediate cached |
| First cached artwork | 4.24 s | 1.75 s | immediate cached | immediate cached |
| First visible hero art | 5.13 s | 2.45 s | 1.20 s | 2.34 s |
| All visible first-screen art files | 10.59 s | 5.52 s | immediate cached | immediate cached |
| Peak RSS | 268.2 MiB | 227.9 MiB | 292.2 MiB | 234.0 MiB |
| Discover HTTP requests | ~33 | 28 | ~1 | 1 |
| Rejected listing | 1 | 1 | 1 | 1 |

Before requests reconstructed from four successful manifests, 12
Steam/GOG product records, one rejected Steam chart candidate, three
GOG price subresources and 13 art files (33 total); the old build has no
per-request metric so this is an estimate. After requests directly counted
from new phase completion logs (28, one validation rejection for
non-game chart software, no network failures in this run). Warm still
retries the excluded chart candidate once per visit/session since the
negative verification cooldown is in memory. After cold persisted 11
listings and 11 resized artwork files instead of 13/13 because the
commercial filter suppressed already-owned/verified-alt base games.
After a snapshot was supplied, the DLC page independently fetched the
parent and checked two child candidates (the owned DLC candidate skipped);
one current discounted DLC displayed. Warm variance matters: both sampled
after-warm draws (1.37/2.39 s, then 1.23/2.34 s) were slower, despite cached prices and assets available
without waiting for network. Startup library and graphics scheduling
varied; do not claim universal warm-speed improvement. The next launcher
also caches the extracted private AppImage payload by checksum, reducing
repeated unpacking on warm starts. Actual CachyOS disk/GPU/network
performance still needs retesting on Julian's machine.

### Native captures

- [Before desktop](discover-screenshots/v3-before-desktop.png) and [before console](discover-screenshots/v3-before-console.png).
- [Cold skeleton](discover-screenshots/v3-cold-skeleton.png).
- [After desktop](discover-screenshots/v3-after-desktop.png) and [after console](discover-screenshots/v3-after-console.png).
- [Carousel with console focus](discover-screenshots/v3-console-carousel.png).
- [Discounted Phantom Liberty DLC with explicit snapshot](discover-screenshots/v3-dlc.png).
- [Offline with stale cache and disabled GOG/Epic](discover-screenshots/v3-offline.png).

Native interactive checks: desktop next-arrow moved from slide 1 to 2;
hero pixels stayed identical for >10 seconds with pointer hover and
changed to slide 3 after pointer left and eleven idle seconds.
Console keyboard-equivalent controller Down/Down/Right moved to slide
2 and retained identical hero pixels for >10 seconds with hero focus.
The hide-owned option persisted false when explicitly turned off.
With stale cache and GOG/Epic disabled, only three Steam requests
attempted; connection failures were contained, no stale ranks,
discounts, claim badges or DLC surfaced. Snapshot, Steam library and
sideload fixture SHA-256 hashes were unchanged during interactive tests.
No account sign-in, real installation/launch or transaction performed.

An additional cancellation fixture used a local stub proxy that delayed
each CONNECT by three seconds and then returned 502 (never forwarded to
any storefront). Selecting Epic-only while the prior Steam lane was
active kept the UI responsive; four Discover metadata attempts had
completed (one GOG, one Epic, two Steam including the already-started
second Steam request), and no further Steam/GOG attempts were made
after the filter change. The pure scope tests also cover successful
completion of an obsolete queued request and explicit alternate details.

## Verification

- Formatting and strict Clippy (quick profile, all targets, heronite,
  heronite-discover and heronite-i18n with `-D warnings`), locked native
  build. The release-only unused `Path` import in existing extension
  list code is now conditional on its already-debug-only usage; no
  behavior changes outside Discover.
- 19 Discover unit tests, 511 existing data tests, seven localisation
  tests (537 total) and seven explicit live contract tests. New fixture
  cases cover exact cross-store game suppression without entitlement
  merging, title/edition collisions, missing/disconnected ownership,
  complete vs absent DLC inventory, already-owned DLC, exact child
  and parent type, freshness, hidden/filtered queued work, carousel
  wrap and pause/reduced-motion behavior.
- Live contracts verified independently; actual hardware controller,
  real Steam account/sign-in and entitlement freshness, Windows and
  CachyOS performance, external handoff purchase/claim and installation
  were not exercised on the cloud. Julian previously verified redirect
  correctness for the prior prototype. This milestone preserves the
  existing handoff/action routes, no transactions.
