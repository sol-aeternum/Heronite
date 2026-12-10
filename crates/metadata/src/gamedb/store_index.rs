//! GameDB's native store index: every Steam and GOG uid the catalogue links,
//! sharded by the first byte of the uid's SHA-256. It names a game's record
//! directly, without downloading the large title buckets. A uid the complete
//! index lacks is on no record, so no title search can verify it either.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{root, save, Gate, OwnId, MAX_EXACT_NATIVE, MISS_FRESH};
use crate::sources::SourceContext;

/// How long the manifest (or its absence) is believed before asking again.
const RECHECK: Duration = Duration::from_secs(24 * 60 * 60);

/// Every field defaults, so a manifest of another layout reads as
/// unsupported (and is remembered) rather than failing every lookup.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Manifest {
    schema_version: u32,
    shards_per_store: u32,
    shard_algorithm: String,
    partial: bool,
    stores: BTreeMap<String, serde_json::Value>,
}

impl Manifest {
    fn supported(&self) -> bool {
        self.schema_version == 1 && self.shards_per_store == 256 && self.shard_algorithm == "uid-sha256-first-byte-hex"
    }
}

#[derive(Serialize)]
#[serde(transparent)]
struct Shard(BTreeMap<String, serde_json::Value>);

impl<'de> Deserialize<'de> for Shard {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct ShardVisitor;
        impl<'de> serde::de::Visitor<'de> for ShardVisitor {
            type Value = Shard;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a map of store IDs to candidate arrays")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> std::result::Result<Shard, M::Error> {
                let mut rows = BTreeMap::new();
                while let Some((uid, entry)) = map.next_entry::<String, serde_json::Value>()? {
                    match rows.entry(uid) {
                        std::collections::btree_map::Entry::Vacant(slot) => {
                            slot.insert(entry);
                        }
                        std::collections::btree_map::Entry::Occupied(mut slot) => {
                            slot.insert(serde_json::Value::Null);
                        }
                    }
                }
                Ok(Shard(rows))
            }
        }
        deserializer.deserialize_map(ShardVisitor)
    }
}

pub(super) enum Indexed {
    /// The catalogue records that list this uid.
    Ids(Vec<u64>),
    /// The complete index has no record for this uid.
    Absent,
    /// No usable index: the title buckets are searched instead.
    Unknown,
    /// A present UID cannot be verified completely.
    Invalid,
}

fn shard_of(uid: &str) -> String {
    format!("{:02x}", Sha256::digest(uid.as_bytes())[0])
}

// The disk cache is pretty-printed; bound reads too, allowing overhead
// compared with the bounded wire payload.
fn fresh<T: serde::de::DeserializeOwned>(path: &Path, age: Duration, max_bytes: u64) -> Option<T> {
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if meta.modified().ok()?.elapsed().ok()? >= age || meta.len() > max_bytes {
        return None;
    }
    let mut body = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut body).ok()?;
    (body.len() as u64 <= max_bytes).then_some(())?;
    serde_json::from_slice(&body).ok()
}

fn ids(entry: &serde_json::Value) -> Option<BTreeSet<u64>> {
    entry.as_array()?.iter().map(|v| v.as_u64().filter(|id| *id > 0)).collect()
}

impl Gate {
    /// A missing or unsupported manifest is remembered too (as `null`).
    fn manifest(&mut self, ctx: &SourceContext<'_>) -> Result<Option<Manifest>> {
        let path = root(ctx).join("store-index").join("manifest.json");
        if let Some(known) = fresh::<Option<Manifest>>(&path, RECHECK, 256 * 1024) {
            return Ok(known);
        }
        let manifest = self.optional_json::<Manifest>(ctx, "/store-index/v1/manifest.json", 64 * 1024)?.filter(Manifest::supported);
        save(&path, &manifest);
        Ok(manifest)
    }

    /// Optional route/payload failures fall back to titles. A host cooldown
    /// remains in force so incomplete discovery cannot become a cached guess.
    pub(super) fn indexed(&mut self, ctx: &SourceContext<'_>, own: OwnId) -> Result<Indexed> {
        let Some(manifest) = self.manifest(ctx)? else { return Ok(Indexed::Unknown) };
        let (store, uid) = match own {
            OwnId::Steam(id) => ("steam", id.to_string()),
            OwnId::Gog(id) => ("gog", id.to_string()),
        };
        // Old manifests may omit coverage; accept their positive records,
        // but do not infer completeness for an explicitly uncovered store.
        if !manifest.stores.is_empty() {
            let source = if store == "steam" { 1 } else { 5 };
            if !manifest
                .stores
                .get(store)
                .is_some_and(|v| v["external_game_source_id"].as_u64() == Some(source) && v["uid_count"].as_u64().is_some_and(|n| n > 0))
            {
                return Ok(Indexed::Unknown);
            }
        }
        let shard = shard_of(&uid);
        let path = root(ctx).join("store-index").join(store).join(format!("{shard}.json"));
        // The null cache marker is short-lived; valid shards use the
        // maintainer's regular freshness interval. Parse each file once.
        let cached = fresh::<Option<Shard>>(&path, MISS_FRESH, 16 * 1024 * 1024);
        let rows = match cached {
            Some(Some(rows)) => rows,
            Some(None)
                if path
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|m| m.elapsed().ok())
                    .is_some_and(|age| age < Duration::from_secs(30)) =>
            {
                return Ok(Indexed::Unknown)
            }
            _ => match self.optional_json::<Shard>(ctx, &format!("/store-index/v1/{store}/{shard}.json"), 4 * 1024 * 1024)? {
                Some(rows) => {
                    save(&path, &rows);
                    rows
                }
                None => {
                    save(&path, &Option::<Shard>::None);
                    return Ok(Indexed::Unknown);
                }
            },
        };
        Ok(match rows.0.get(&uid) {
            Some(entry) => {
                let Some(ids) = ids(entry) else {
                    return Ok(Indexed::Invalid);
                };
                if ids.len() > MAX_EXACT_NATIVE {
                    Indexed::Invalid
                } else {
                    Indexed::Ids(ids.into_iter().collect())
                }
            }
            None if manifest.partial || rows.0.values().any(|entry| ids(entry).is_none()) => Indexed::Unknown,
            None => Indexed::Absent,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{ids, shard_of, Shard};

    #[test]
    fn duplicate_uid_keys_and_malformed_values_do_not_hide_candidates() {
        let shard: Shard = serde_json::from_str(r#"{"400":[71],"400":[72],"635":[73,73],"1192":[74,0]}"#).unwrap();
        assert!(ids(&shard.0["400"]).is_none());
        assert_eq!(ids(&shard.0["635"]).unwrap().into_iter().collect::<Vec<_>>(), [73]);
        assert!(ids(&shard.0["1192"]).is_none());
    }

    #[test]
    fn shards_by_the_first_byte_of_the_uid_sha256() {
        // As published: Steam app 292030 is in store-index/v1/steam/97.json.
        assert_eq!(shard_of("292030"), "97");
        assert_eq!(shard_of("620").len(), 2);
    }
}
