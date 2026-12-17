//! Optional enrichment for a confirmed LaunchBox record. This path never
//! enters native store/title recovery, media lookup, or source match merging.

use super::model::DateEvidence;
use super::*;
use crate::launchbox::index::ReleaseIdentity;
use crate::platforms::launchbox_platforms_for_system;
use chrono::{Datelike, NaiveDate};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RomSeries {
    Matched { id: u64, series: String },
    Ambiguous,
}

/// Verified against GameDB's /platforms/all.json. The first LaunchBox
/// platform is the primary machine. Do not silently include sibling machines
/// grouped under a single catalogue profile (e.g. Famicom Disk System).
fn platform_id(system: &str, launchbox: &str) -> Option<u32> {
    if launchbox_platforms_for_system(system).first().copied() != Some(launchbox) {
        return None;
    }
    Some(match system {
        "nintendo_nes" => 18,
        "nintendo_super_nes" => 19,
        "nintendo_gameboy" => 33,
        "nintendo_gameboycolor" => 22,
        "nintendo_gameboyadvance" => 24,
        "nintendo_64" => 4,
        "nintendo_ds" => 20,
        "nintendo_3ds" => 37,
        "nintendo_gamecube" => 21,
        "nintendo_wii" => 5,
        "nintendo_wiiu" => 41,
        "nintendo_switch" => 130,
        "nintendo_virtualboy" => 87,
        "sega_genesis" => 29,
        "sega_32x" => 30,
        "sega_cd" => 78,
        "sega_master_system" => 64,
        "sega_gamegear" => 35,
        "sega_saturn" => 32,
        "sega_dreamcast" => 23,
        "sega_sg1000" => 84,
        "sony_playstation" => 7,
        "sony_playstation2" => 8,
        "sony_playstation3" => 9,
        "sony_playstation4" => 48,
        "sony_psp" => 38,
        "sony_psvita" => 46,
        "microsoft_xbox" => 11,
        "microsoft_xbox360" => 12,
        "nec_turbografx_16" => 86,
        "nec_pcfx" => 274,
        "snk_neogeopocket" => 119,
        "snk_neogeo_cd" => 136,
        "bandai_wonderswan" => 57,
        "atari_2600" => 59,
        "atari_5200" => 66,
        "atari_7800" => 60,
        "atari_lynx" => 61,
        "atari_jaguar" => 62,
        "atari_st" => 63,
        "coleco_vision" => 68,
        "mattel_intellivision" => 67,
        "vectrex" => 70,
        "3do" => 50,
        "arcade" => 52,
        "commodore_64" => 15,
        "commodore_amiga" => 16,
        "amstrad_cpc" => 25,
        "sinclair_zxspectrum" => 26,
        "microsoft_msx" => 27,
        _ => return None,
    })
}

struct ReleaseDate {
    year: i32,
    day: Option<NaiveDate>,
}

fn release_date(released: &str) -> Option<ReleaseDate> {
    let day = NaiveDate::parse_from_str(released, "%Y-%m-%d").ok();
    let year = match day {
        Some(d) => d.year(),
        None if released.len() == 4 => released.parse().ok()?,
        None => return None,
    };
    (1900..=2999).contains(&year).then_some(ReleaseDate { year, day })
}

fn offline_fallback(e: &anyhow::Error) -> bool {
    crate::http::is_unreachable(e) || crate::http::busy_for(e).is_some()
}

const MAX_CACHED_DETAIL: u64 = 4 * 1024 * 1024;

fn cached_detail<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let file = std::fs::File::open(path)?;
    anyhow::ensure!(file.metadata()?.len() <= MAX_CACHED_DETAIL, "Oversized GameDB cached detail");
    Ok(serde_json::from_reader(file)?)
}

fn missing_platform_columns(path: &Path) -> Result<bool> {
    // Inspect the raw keys, even for an expired offline file. New typed cache
    // rows serialize an explicitly unknown platform as null. Old rows lost
    // the column entirely and may become usable on the next online lookup.
    let value: serde_json::Value = cached_detail(path)?;
    Ok(value["release_dates"].as_array().is_some_and(|rows| rows.iter().any(|r| r.get("platform").is_none())))
}

impl Gate {
    fn rom_bucket(&mut self, ctx: &SourceContext<'_>, key: &str, offline: bool) -> Result<Arc<Bucket>> {
        if !offline && !self.cooling_down() {
            match self.bucket(ctx, key) {
                Err(e) if offline_fallback(&e) => {}
                answer => return answer,
            }
        }
        self.title_cache
            .offline(&root(ctx).join("buckets").join(format!("{key}.json")))
            .ok_or_else(|| anyhow::anyhow!("GameDB bucket {key} unavailable offline"))
    }

    fn rom_detail(&mut self, ctx: &SourceContext<'_>, id: u64, hit: &BucketHit, platform: u32, offline: bool) -> Result<Game> {
        let valid_title = |name: &str| normalize_title(name) == normalize_title(&hit.name) && compatible_plus(name, &hit.name);
        if !offline && !self.cooling_down() {
            match self.title_detail(ctx, id, hit, None, valid_title) {
                Ok(row) if row.needs_release_platforms(platform) && missing_platform_columns(&detail_path(ctx, id))? => {
                    // Old v1 detail files didn't serialize the release platform.
                    // A fresh fetch writes the column (even when null), so this
                    // upgrade is attempted only once per successful download.
                    let row = self
                        .fetch_detail(ctx, id)?
                        .filter(|r| valid_title(&r.name))
                        .ok_or(DetailConflict { id, reason: "bucket lists a missing or renamed game" })?;
                    return Ok(row);
                }
                Err(e) if offline_fallback(&e) => {}
                answer => return answer,
            }
        }
        let path = detail_path(ctx, id);
        let row: Game = cached_detail(&path)?;
        if row.needs_release_platforms(platform) && missing_platform_columns(&path)? {
            bail!("GameDB cached detail {id} needs release platform information from an online lookup");
        }
        if row.id != id || !valid_title(&row.name) {
            bail!("GameDB cached detail disagrees with title bucket for {id}");
        }
        Ok(row)
    }

    fn lookup_rom(
        &mut self,
        ctx: &SourceContext<'_>,
        title: &str,
        key: &str,
        platform: u32,
        release: ReleaseDate,
        offline: bool,
    ) -> Result<Option<RomSeries>> {
        let mut hits = BTreeMap::new();
        for prefix in BTreeSet::from([bucket_of(title), bucket_of(key)]) {
            for (id, hit) in self.rom_bucket(ctx, &prefix, offline)?.iter() {
                if *id != 0 && normalize_title(&hit.name) == key && compatible_plus(&hit.name, title) {
                    hits.insert(*id, hit.clone());
                    if hits.len() > MAX_CANDIDATES {
                        return Ok(Some(RomSeries::Ambiguous));
                    }
                }
            }
        }

        let mut eligible = Vec::new();
        for (id, hit) in hits {
            let row = self.rom_detail(ctx, id, &hit, platform, offline)?;
            if row.different_edition() {
                continue;
            }
            if !row.platforms.iter().any(|id| *id > 0) {
                return Ok(Some(RomSeries::Ambiguous));
            }
            if !row.platforms.contains(&platform) {
                continue;
            }
            match row.release_evidence(platform, release.year, release.day) {
                DateEvidence::Unknown => return Ok(Some(RomSeries::Ambiguous)),
                DateEvidence::OtherYear => continue,
                evidence => eligible.push((row, evidence)),
            }
        }
        if eligible.len() > 1 {
            // A different regional day eliminates a competitor only when
            // this release has an exact day match, and every competing row
            // has full dates in the LaunchBox year.
            if !eligible.iter().any(|(_, e)| *e == DateEvidence::SameDay) || eligible.iter().any(|(_, e)| *e == DateEvidence::YearOnly) {
                return Ok(Some(RomSeries::Ambiguous));
            }
            eligible.retain(|(_, e)| *e == DateEvidence::SameDay);
            if eligible.len() != 1 {
                return Ok(Some(RomSeries::Ambiguous));
            }
        }
        let Some((row, _)) = eligible.pop() else { return Ok(None) };
        if let Some(series) = row.confirmed_series() {
            return Ok(Some(RomSeries::Matched { id: row.id, series }));
        }
        Ok(row.series().2.then_some(RomSeries::Ambiguous))
    }
}

impl GameDbState {
    pub(crate) fn rom_series(&self, ctx: &SourceContext<'_>, system: &str, game: &ReleaseIdentity, offline: bool) -> Lookup<RomSeries> {
        let Some(platform) = platform_id(system, &game.platform) else { return Lookup::Skipped };
        let Some(release) = game.released.as_deref().and_then(release_date) else { return Lookup::Skipped };
        let title = game.name.trim();
        let key = normalize_title(title);
        if game.id <= 0
            || key.is_empty()
            || key.split_whitespace().any(|word| matches!(word, "remake" | "remaster" | "remastered" | "demake"))
        {
            return Lookup::Skipped;
        }
        match self.gate.lock().lookup_rom(ctx, title, &key, platform, release, offline) {
            Err(e) if e.is::<DetailConflict>() => Lookup::Found(RomSeries::Ambiguous),
            result => as_lookup(result),
        }
    }
}

#[cfg(test)]
mod tests;
