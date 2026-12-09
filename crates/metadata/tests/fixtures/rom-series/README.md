# ROM series benchmark

The benchmark calls the same missing-series service as the CLI with a temporary Heronite library, a real SQLite LaunchBox index built from the XML excerpt, and a loopback GameDB server. The server replays every exact-name competitor in the relevant buckets and the matching, platform, edition, release and collection fields of their details. Library keys and ROM paths are generated. All sample rows start with a confirmed LaunchBox ID and an empty series.

## Sample

From the 8 December 2026 LaunchBox archive, group games by GB, GBC, GBA, SNES, Genesis and PlayStation. In each group take the four lowest SHA-256 hashes of the decimal ASCII DatabaseID. This yields 24 entries, including undated, homebrew, ROM hack and unlicensed entries. Keep the three requested GBA games as a separate positive control so they do not inflate sample coverage. The LaunchBox archive SHA-256 was `aea2acf357f23f17fbb1ad1b1ce4a549b88d8796d69cd86f66d1a0e6cc95440c`. GameDB buckets and details were captured on 9 December 2026 and checked against revision `687f77a`. Only public catalogue facts are included. [LaunchBox archive](https://gamesdb.launchbox-app.com/Metadata.zip) · [GameDB](https://app.lizardbyte.dev/GameDB/)

Reproduce from the repository root. Both commands use the checked-in responses and temporary data folders.

```sh
cargo test --locked -p heronite-metadata --test integration gba_trilogy_sorts
cargo test --locked -p heronite-metadata --test integration benchmark_mixed_system_rom_series -- --ignored --nocapture
```

For a complete-payload replay, set `HERONITE_BENCH_GAMEDB_DIR` to a local snapshot of the same GameDB revision. The benchmark reads `buckets/{key}.json` and `games/{id}.json` for the keys in `catalogue.json`. It serves those files via the loopback server and retains the production 500 ms request interval. [Pinned GameDB data](https://github.com/LizardByte/GameDB/tree/687f77a130a757aa0bfabb7a9581efc49ecd50a4)

## GBA control

Series A–Z initially orders **Aria, Circle, Harmony**. After filling the three series values with Castlevania, it orders **Circle, Harmony, Aria** with the original LaunchBox dates. The test reloads the on-disk Collection and calls its production comparator both times.

| Game | LaunchBox | GameDB | LaunchBox date |
| --- | ---: | ---: | --- |
| Circle of the Moon | 3350 | 1132 | 2001-03-21 |
| Harmony of Dissonance | 5476 | 1133 | 2002-09-17 |
| Aria of Sorrow | 3349 | 1134 | 2003-05-06 |

One shared bucket and eight distinct details cover all three titles. The other five details represent modern consoles, PC or mobile releases.

## Mixed-system results

Both previews inspected 24 rows and proposed six fills (25%). Two rows (8.3%) had ambiguous series evidence. Dave Mirra Freestyle BMX has two collections and Wacky Races on GBC has only a franchise. Sixteen entries stayed unchanged, including four ROM hacks, a homebrew game, an unlicensed game and an unreleased game. Both runs left the library file byte-identical.

| Response bodies | Cold HTTP requests | Decoded bytes | Cold time | Offline time after reopening the service |
| --- | ---: | ---: | ---: | ---: |
| Checked-in fields | 15 buckets + 33 details | 10,757 | 23.74 s | 0.024 s |
| Complete public buckets and details | 15 buckets + 33 details | 2,323,070 | 24.03 s | 0.887 s |

The restarted service issued zero requests and returned the same proposals. The timings measure the debug-build service call after building the local LaunchBox index and loading the library. Complete buckets include unrelated names that the matcher must normalize and compare. The six fills were Pocket Family GB and Power Rangers on GB, Crazy Chicken on GBC, Strider and John Madden Football on Genesis, and NASCAR Racing on PlayStation.

## Planning a larger run

If 7,694 missing-series games have confirmed LaunchBox matches and the same mix as the sample, the observed rates project to about **1,920 fills and 640 ambiguous rows**. The six-system sample gives each system equal weight. Its dated share was 22/24, compared with 7,604/7,694 in the reported library. The actual system mix, release types, confirmed-ID share and cache contents determine coverage and cost.

For a cold run, estimate `eligible rows × 33 / 24` detail requests plus one request per distinct uncached title prefix. At the reported library size, that gives about 10,580 details. As a bucket-count scenario, the 10,844 dated, released LaunchBox games on the sampled systems span about 380 prefixes. With 380 bucket misses, the estimate is **10,960 requests**, or about **91 minutes** in request pacing. Six public detail requests averaged 0.12 s and six public bucket requests averaged 0.19 s from the benchmark machine. Including that transport time gives **about 1 hour 53 minutes**, plus local processing, any writes, retries and server backoff. Duplicate details and existing cache entries reduce requests. Linear scaling of the complete-payload offline replay gives about five minutes of lookup work for a fully cached library with the same mix. A bounded `fill-emulated-series --limit N --system ID` preview reports proposals and ambiguity for a local system before applying changes.
