//! Explicit, field-limited repairs of existing native GameDB matches.

use anyhow::{ensure, Context, Result};
use heronite_data::json_store;
use heronite_data::library::metadata_key;
use heronite_data::models::{CollectionGameMetadata, LocalMetaFile, MetadataFile};
use serde_json::Value;

use super::MetadataService;
use crate::gamedb::{NativeFields, OwnId, ID};
use crate::record;
use crate::sources::SourceContext;
use crate::types::release_year;

/// One changed library entry. Absent new values mean the field was kept.
#[derive(Debug, PartialEq, Eq)]
pub struct NativeGameDbChange {
    pub key: String,
    pub series: Option<String>,
    pub old_release_date: Option<String>,
    pub release_date: Option<String>,
}

#[derive(PartialEq, Eq)]
struct NativeMatch {
    detail_id: u64,
    store_id: OwnId,
}

impl NativeMatch {
    fn from_record(key: &str, md: &CollectionGameMetadata, library: &LocalMetaFile) -> Option<Self> {
        let overlay = library.games.get(&md.app_name);
        let title = overlay.map(|m| m.title.as_str()).filter(|s| !s.is_empty()).or(md.title.as_deref());
        if key != metadata_key(&md.runner, &md.app_name)
            || title.is_some_and(|s| record::marked_no_match(md, s))
            || record::is_not_on(md, ID)
        {
            return None;
        }
        let detail_id: u64 = record::source_match(md, ID)?.id.parse().ok()?;
        // The catalogue uses IGDB IDs. A separately selected remake/edition
        // cannot silently supply the original release date of this one.
        if detail_id == 0 || md.igdb_id.is_some_and(|id| id.get() > 0.0 && id.get() != detail_id as f64) {
            return None;
        }
        let store_id = OwnId::for_backfill(md, overlay)?;
        Some(Self { detail_id, store_id })
    }
}

fn editable(md: &CollectionGameMetadata, field: &str) -> bool {
    !record::is_locked(md, field) && md.field_sources.get(field).is_none_or(|s| s != "manual")
}

fn needs_series(md: &CollectionGameMetadata) -> bool {
    md.series.as_deref().is_none_or(|s| s.trim().is_empty()) && editable(md, "series")
}

fn may_refresh_date(md: &CollectionGameMetadata) -> bool {
    // Legacy dates without provenance may be hand-entered.
    editable(md, "releaseDate")
        && (md.release_date.as_deref().is_none_or(|s| s.trim().is_empty())
            || md.field_sources.get("releaseDate").is_some_and(|s| !s.is_empty()))
}

fn changes(key: &str, md: &CollectionGameMetadata, fields: &NativeFields, series: bool, dates: bool) -> Option<NativeGameDbChange> {
    let series = fields.series.as_ref().filter(|_| series && needs_series(md)).cloned();
    let date = fields.release_date.as_ref().filter(|date| {
        dates
            && may_refresh_date(md)
            && md.release_date.as_ref() != Some(date)
            // A year-only release can correct the year, but must not erase
            // a more precise date already known within that same year.
            && !(date.len() == 4 && date.parse::<i32>().ok() == release_year(md.release_date.as_deref()))
    });
    (series.is_some() || date.is_some()).then(|| NativeGameDbChange {
        key: key.to_owned(),
        series,
        old_release_date: md.release_date.clone(),
        release_date: date.cloned(),
    })
}

impl MetadataService {
    /// Preview or apply a backfill of missing series and, optionally, original
    /// dates. A missing detail may be fetched and cached during either pass.
    /// Apply only patches the two fields and their provenance, in one write.
    pub fn backfill_native_gamedb(&self, refresh_dates: bool, apply: bool) -> Result<Vec<NativeGameDbChange>> {
        let settings = self.metadata_settings();
        ensure!(crate::sources::is_on(&settings, ID), "Enable GameDB in metadata sources before backfilling verified matches");
        let enabled = |field| self.sources().field_order(&settings, field).iter().any(|s| s == ID);
        let series = enabled("series");
        let dates = refresh_dates && enabled("releaseDate");
        let library: LocalMetaFile = json_store::read(&self.paths.local_meta())?;
        let metadata_path = self.paths.metadata();
        let metadata: MetadataFile = json_store::read(&metadata_path)?;
        let ctx = SourceContext::new(&self.paths, &self.http);
        let mut pending = Vec::new();
        for (key, md) in &metadata.games {
            if !(series && needs_series(md) || dates && may_refresh_date(md)) {
                continue;
            }
            let Some(identity) = NativeMatch::from_record(key, md, &library) else { continue };
            let Some(fields) = self
                .gamedb
                .native_fields(&ctx, identity.detail_id, identity.store_id)
                .with_context(|| format!("Reading verified GameDB detail {}", identity.detail_id))?
            else {
                continue;
            };
            if let Some(change) = changes(key, md, &fields, series, dates) {
                pending.push((identity, change));
            }
        }
        if !apply || pending.is_empty() {
            return Ok(pending.into_iter().map(|(_, change)| change).collect());
        }

        // Recheck identity, locks, values and provenance after all network
        // work. Patch the raw JSON so sparse/legacy records keep their shape.
        let library: LocalMetaFile = json_store::read(&self.paths.local_meta())?;
        json_store::update_value_if_changed(&metadata_path, |file| {
            let mut applied = Vec::new();
            for (identity, mut change) in pending {
                let Some(row) = file.get_mut("games").and_then(|g| g.get_mut(&change.key)) else { continue };
                let md: CollectionGameMetadata = serde_json::from_value(row.clone())?;
                if NativeMatch::from_record(&change.key, &md, &library).as_ref() != Some(&identity) {
                    continue;
                }
                if !needs_series(&md) {
                    change.series = None;
                }
                if !may_refresh_date(&md)
                    || md.release_date != change.old_release_date
                    || md.field_sources.get("releaseDate") != metadata.games[&change.key].field_sources.get("releaseDate")
                {
                    change.release_date = None;
                }
                if change.series.is_none() && change.release_date.is_none() {
                    continue;
                }
                for (field, value) in [("series", &change.series), ("releaseDate", &change.release_date)] {
                    if let Some(value) = value {
                        row[field] = Value::String(value.clone());
                        row["fieldSources"][field] = Value::String(ID.into());
                    }
                }
                applied.push(change);
            }
            Ok(applied)
        })
    }
}
