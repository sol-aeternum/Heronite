//! An explicit series-only pass for emulated games. The Collection supplies
//! the local system resolved with its configured emulator profiles. The local
//! LaunchBox index supplies the identity of the release to look up.

mod store;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::{ensure, Result};
use heronite_data::library::metadata_key;
use heronite_data::models::CollectionGameMetadata;
use heronite_data::source_prefs::{is_field_on, is_on};
use heronite_data::CollectionGame;

use self::store::flush;
use super::MetadataService;
use crate::gamedb::{self, rom::RomSeries};
use crate::launchbox::{self, index::ReleaseIdentity};
use crate::platforms::{rom_file, rom_series_extension_system, GAME_BOY, GAME_BOY_COLOR};
use crate::record::{self, SourceMatch};
use crate::sources::SourceContext;
use crate::types::{release_year, Lookup};
use crate::util::{normalize_title, re};

#[derive(Clone, Copy, Debug, Default)]
pub struct RomSeriesOptions {
    pub apply: bool,
    pub offline: bool,
    /// Maximum candidates to inspect, in caller-supplied order.
    pub limit: Option<usize>,
}

#[derive(Debug, Default)]
pub struct RomSeriesReport {
    pub emulated: usize,
    pub eligible: usize,
    pub inspected: usize,
    pub matched: usize,
    pub changed: usize,
    pub ambiguous: usize,
    pub unavailable: usize,
    /// Inspected candidates without a compatible release or a series.
    pub skipped: usize,
    pub cancelled: bool,
    /// Last key in the completed prefix. Pending writes have been flushed
    /// before a successful return from apply.
    pub resume_after: Option<String>,
    /// First game that still needs a lookup (temporary failure or offline cache miss).
    pub retry_key: Option<String>,
    /// Proposed changes in inspection order, including during preview.
    pub changes: Vec<(String, String)>,
}

// Batch the large metadata file. Cancellation flushes the partial batch;
// interruption leaves complete, retryable checkpoints on disk.
const MAX_CHECKPOINTS: usize = 32;

fn launchbox_match(md: &CollectionGameMetadata) -> Option<SourceMatch> {
    if md.series.as_deref().is_some_and(|s| !s.trim().is_empty())
        || md.field_sources.get("series").is_some_and(|s| s == "manual")
        || record::is_locked(md, "series")
        || record::no_match(md).is_some()
        || record::is_not_on(md, launchbox::SOURCE)
        || record::is_not_on(md, gamedb::ID)
    {
        return None;
    }
    record::source_match(md, launchbox::SOURCE).filter(|m| m.is_sure() && m.id.parse::<i64>().is_ok_and(|id| id > 0))
}

fn same_release(md: &CollectionGameMetadata, matched: &SourceMatch, lb: &ReleaseIdentity, game: &CollectionGame) -> bool {
    let Some(year) = release_year(lb.released.as_deref()) else { return false };
    let platform = launchbox::map::platform_name(&lb.platform);
    let compatible_platform = |p: &str| {
        if lb.platform == "Nintendo Game Boy Color" {
            // The LaunchBox mapper itself saved "Game Boy" for Color. The
            // combined import profile also seeded that singleton as "manual".
            // A monochrome override from a dedicated profile is a conflict.
            return p == lb.platform
                || p == "Game Boy Color"
                || (p == "Game Boy"
                    && md.platforms.len() == 1
                    && !record::is_locked(md, "platforms")
                    && md.field_sources.get("platforms").is_some_and(|source| {
                        source == launchbox::SOURCE
                            || (source == "manual" && game.meta.as_deref().is_some_and(|m| m.platform_id.as_deref() == Some(GAME_BOY)))
                    }));
        }
        p == platform || p == lb.platform
    };
    matched.title.as_ref().is_none_or(|s| normalize_title(s) == normalize_title(&lb.name) && gamedb::compatible_plus(s, &lb.name))
        && matched.year.is_none_or(|y| y == year)
        && md.release_date.as_deref().filter(|d| !d.trim().is_empty()).is_none_or(|date| release_year(Some(date)) == Some(year))
        && md.platforms.iter().all(|p| compatible_platform(p))
}

fn agrees_with_saved_ids(md: &CollectionGameMetadata, id: u64) -> bool {
    record::source_match(md, gamedb::ID).is_none_or(|m| m.id.parse::<u64>() == Ok(id))
        && md.igdb_id.is_none_or(|igdb| igdb.get() == 0.0 || igdb.get() == id as f64)
}

fn system_for_rom<'a>(game: &CollectionGame, resolved: &'a str) -> Option<&'a str> {
    let local = game.meta.as_deref()?;
    let file = rom_file(local);
    // Check the dump before stripping tags: a retail LaunchBox title can
    // otherwise also be the cleaned name of a patched ROM.
    let modified =
        re!(r"(?i)(?:^|[^a-z0-9])(?:hacks?|hacked|homebrew|patched|prototype|unlicensed|unl|randomi[sz]ed)(?:$|[^a-z0-9])|\[h\d*\]");
    if [&local.title, &game.game.title].iter().any(|s| modified.is_match(s)) || file.as_deref().is_some_and(|f| modified.is_match(f)) {
        return None;
    }
    let extension_id = file.as_deref().and_then(rom_series_extension_system);
    let combined_color = resolved == GAME_BOY_COLOR
        && extension_id == Some(GAME_BOY_COLOR)
        && local.emulator_id.as_deref().is_some_and(|s| !s.trim().is_empty())
        && local.emulator_profile_id.as_deref().is_some_and(|s| !s.trim().is_empty());
    if local
        .platform_id
        .as_deref()
        .map(str::trim)
        .is_some_and(|id| !id.is_empty() && id != "other" && id != resolved && !(id == GAME_BOY && combined_color))
    {
        return None;
    }
    if extension_id.is_some_and(|id| id != resolved) {
        return None;
    }
    (!resolved.is_empty() && resolved != "other").then_some(resolved)
}

struct Change<'a> {
    key: String,
    matched: SourceMatch,
    release: ReleaseIdentity,
    id: u64,
    series: String,
    game: &'a CollectionGame,
}

impl MetadataService {
    /// Fill only missing series for confirmed LaunchBox games. Neither source
    /// match is altered. Preview and offline mode use the same resolver as apply.
    pub fn fill_emulated_series(
        &self,
        games: &[Arc<CollectionGame>],
        system_ids: &HashMap<String, String>,
        options: RomSeriesOptions,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<RomSeriesReport> {
        let ctx = SourceContext::new(&self.paths, &self.http);
        ensure!(is_on(ctx.settings(), launchbox::SOURCE), "Enable LaunchBox in Metadata settings.");
        ensure!(
            is_on(ctx.settings(), gamedb::ID) && is_field_on(ctx.settings(), gamedb::ID, "series"),
            "Enable GameDB and its series field in Metadata settings."
        );
        let mut report = RomSeriesReport::default();
        let mut seen = HashSet::new();
        let mut candidates = Vec::new();
        for game in games {
            if game.launch_kind.as_deref() != Some("emulator") || !seen.insert(game.metadata_key()) {
                continue;
            }
            report.emulated += 1;
            let Some(md) = game.metadata.as_deref() else { continue };
            let Some(matched) = launchbox_match(md) else { continue };
            let Some(system) = system_ids.get(&game.key).and_then(|id| system_for_rom(game, id)) else { continue };
            if md.app_name == game.app_name && metadata_key(&md.runner, &md.app_name) == game.metadata_key() {
                candidates.push((game, md, system, matched));
            }
        }
        report.eligible = candidates.len();
        let total = options.limit.unwrap_or(usize::MAX).min(report.eligible);
        if total > 0 {
            self.launchbox.require_release_types(&self.paths)?;
        }
        let checkpoint = total.div_ceil(MAX_CHECKPOINTS).max(128);
        let mut pending = Vec::new();
        for (game, md, system, matched) in candidates.into_iter().take(total) {
            if should_stop() {
                report.cancelled = true;
                break;
            }
            let key = game.metadata_key();
            report.inspected += 1;
            let Some(release) =
                self.launchbox.released_game(&self.paths, matched.id.parse()?)?.filter(|lb| same_release(md, &matched, lb, game))
            else {
                report.skipped += 1;
                report.resume_after = Some(key);
                continue;
            };
            match self.gamedb.rom_series(&ctx, system, &release, options.offline) {
                Lookup::Found(RomSeries::Matched { id, series }) if agrees_with_saved_ids(md, id) => {
                    report.matched += 1;
                    report.changes.push((key.clone(), series.clone()));
                    if options.apply {
                        pending.push(Change { key: key.clone(), matched, release, id, series, game });
                        if pending.len() >= checkpoint {
                            report.changed += flush(&self.paths.metadata(), &mut pending)?;
                        }
                    }
                }
                Lookup::Found(RomSeries::Ambiguous) => report.ambiguous += 1,
                Lookup::Unreachable => {
                    report.unavailable += 1;
                    report.retry_key = Some(key);
                    report.cancelled = should_stop();
                    break;
                }
                _ => report.skipped += 1,
            }
            report.resume_after = Some(key);
        }
        report.changed += flush(&self.paths.metadata(), &mut pending)?;
        Ok(report)
    }
}
