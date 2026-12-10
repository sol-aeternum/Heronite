//! GameDB's native store index: every Steam and GOG uid the catalogue links,
//! sharded by the first byte of the uid's SHA-256. It names a game's record
//! directly, without downloading the large title buckets. A uid the complete
//! index lacks is on no record, so no title search can verify it either.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{value::RawValue, Value};
use sha2::{Digest, Sha256};

use super::{root, save, Gate, OwnId, MAX_EXACT_NATIVE, MISS_FRESH};
use crate::sources::SourceContext;

/// How long a supported manifest with valid requested-store coverage is believed.
const RECHECK: Duration = Duration::from_secs(24 * 60 * 60);

// Local cache version, not the wire schema. Previously a missing `partial`
// was deserialized as false and written back; even a fresh old manifest may
// therefore claim completeness it never had, as may shards fetched with it.
pub(super) fn cache_dir(ctx: &SourceContext<'_>) -> PathBuf {
    root(ctx).join("store-index-v2")
}

const RETRY: Duration = Duration::from_secs(30);

#[derive(Deserialize, Serialize)]
struct Manifest {
    schema_version: u32,
    shards_per_store: u32,
    shard_algorithm: String,
    partial: bool,
    // Keep each store's raw value independently. Malformed coverage for one
    // must not invalidate the other, and duplicate fields may not be hidden
    // by a lossy JSON Value conversion.
    stores: Entries<Box<RawValue>>,
}

#[derive(Deserialize)]
struct Coverage {
    external_game_source_id: u32,
    uid_count: u64,
}

impl Manifest {
    fn supported(&self) -> bool {
        self.schema_version == 1 && self.shards_per_store == 256 && self.shard_algorithm == "uid-sha256-first-byte-hex" && !self.partial
    }

    fn covers(&self, store: Store) -> bool {
        self.stores
            .0
            .get(store.name())
            .and_then(Option::as_ref)
            .and_then(|value| serde_json::from_str::<Coverage>(value.get()).ok())
            .is_some_and(|coverage| coverage.external_game_source_id == store.source() && coverage.uid_count > 0)
    }
}

#[derive(Clone, Copy)]
enum Store {
    Steam,
    Gog,
}

impl Store {
    fn name(self) -> &'static str {
        match self {
            Self::Steam => "steam",
            Self::Gog => "gog",
        }
    }

    fn source(self) -> u32 {
        match self {
            Self::Steam => 1,
            Self::Gog => 5,
        }
    }

    fn valid_uid(self, uid: &str) -> bool {
        let max = match self {
            Self::Steam => u64::from(u32::MAX),
            Self::Gog => u64::MAX,
        };
        !uid.starts_with('0') && uid.bytes().all(|b| b.is_ascii_digit()) && uid.parse::<u64>().is_ok_and(|id| (1..=max).contains(&id))
    }
}

/// Duplicate JSON keys cannot be interpreted as a last-wins subset. Keep
/// the key but mark its value invalid, including when written to disk.
#[derive(Serialize)]
#[serde(transparent)]
struct Entries<T>(BTreeMap<String, Option<T>>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Entries<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct EntriesVisitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for EntriesVisitor<T> {
            type Value = Entries<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a map of unique keys to index entries")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> std::result::Result<Entries<T>, M::Error> {
                let mut rows = BTreeMap::new();
                while let Some((key, entry)) = map.next_entry::<String, T>()? {
                    match rows.entry(key) {
                        std::collections::btree_map::Entry::Vacant(slot) => {
                            slot.insert(Some(entry));
                        }
                        std::collections::btree_map::Entry::Occupied(mut slot) => {
                            slot.insert(None);
                        }
                    }
                }
                Ok(Entries(rows))
            }
        }
        deserializer.deserialize_map(EntriesVisitor(std::marker::PhantomData))
    }
}

type Shard = Entries<Value>;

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

fn ids(entry: &Option<Value>) -> Option<BTreeSet<u64>> {
    entry.as_ref()?.as_array()?.iter().map(|v| v.as_u64().filter(|id| *id > 0)).collect()
}

impl Shard {
    /// Validate every key and array before trusting the shard as complete.
    /// A bad unrelated entry invalidates completeness and positive shortcuts;
    /// the queried entry is checked separately so it cannot hide ambiguity.
    fn complete(&self, store: Store, shard: &str) -> bool {
        self.0.iter().all(|(key, entry)| {
            store.valid_uid(key)
                && shard_of(key) == shard
                && entry
                    .as_ref()
                    .and_then(Value::as_array)
                    .is_some_and(|ids| !ids.is_empty() && ids.iter().all(|v| v.as_u64().is_some_and(|id| id > 0)))
        })
    }

    fn candidates(&self, uid: &str, complete: bool) -> Indexed {
        let target = self.0.get(uid);
        let candidates = match target {
            Some(entry) => {
                let Some(ids) = ids(entry) else { return Indexed::Invalid };
                if ids.len() > MAX_EXACT_NATIVE {
                    return Indexed::Invalid;
                }
                if ids.is_empty() {
                    return Indexed::Unknown;
                }
                Some(ids.into_iter().collect())
            }
            None => None,
        };
        if complete {
            candidates.map_or(Indexed::Absent, Indexed::Ids)
        } else {
            Indexed::Unknown
        }
    }
}

fn younger_than(path: &Path, age: Duration) -> bool {
    path.metadata().ok().and_then(|m| m.modified().ok()).and_then(|m| m.elapsed().ok()).is_some_and(|elapsed| elapsed < age)
}

impl Gate {
    /// Missing, malformed and unsupported manifests are remembered as null
    /// briefly. Valid complete manifests retain the maintainer's freshness.
    fn manifest(&mut self, ctx: &SourceContext<'_>, store: Store) -> Result<Option<Manifest>> {
        let path = cache_dir(ctx).join("manifest.json");
        match fresh::<Option<Manifest>>(&path, RECHECK, 256 * 1024) {
            Some(Some(manifest)) if manifest.supported() && (manifest.covers(store) || younger_than(&path, RETRY)) => {
                return Ok(Some(manifest))
            }
            Some(None) if younger_than(&path, RETRY) => return Ok(None),
            _ => {}
        }
        let manifest = self.optional_json::<Manifest>(ctx, "/store-index/v1/manifest.json", 64 * 1024)?.filter(Manifest::supported);
        save(&path, &manifest);
        Ok(manifest)
    }

    /// Optional route/payload failures fall back to titles. A host cooldown
    /// remains in force so incomplete discovery cannot become a cached guess.
    pub(super) fn indexed(&mut self, ctx: &SourceContext<'_>, own: OwnId) -> Result<Indexed> {
        let (store, uid) = match own {
            OwnId::Steam(id) => (Store::Steam, id.to_string()),
            OwnId::Gog(id) => (Store::Gog, id.to_string()),
        };
        if !store.valid_uid(&uid) || !self.manifest(ctx, store)?.is_some_and(|manifest| manifest.covers(store)) {
            return Ok(Indexed::Unknown);
        }
        let shard = shard_of(&uid);
        let path = cache_dir(ctx).join(store.name()).join(format!("{shard}.json"));
        // Complete shards retain the maintainer's freshness interval.
        // Incomplete payloads keep invalid target markers for a short retry
        // window only, so a repaired shard can be read promptly. Validate
        // cache contents with exactly the same rules as the network.
        match fresh::<Option<Shard>>(&path, MISS_FRESH, 16 * 1024 * 1024) {
            Some(Some(rows)) => {
                let complete = rows.complete(store, &shard);
                if complete || younger_than(&path, RETRY) {
                    return Ok(rows.candidates(&uid, complete));
                }
            }
            Some(None) if younger_than(&path, RETRY) => return Ok(Indexed::Unknown),
            _ => {}
        }

        let rows = self.optional_json::<Shard>(ctx, &format!("/store-index/v1/{}/{shard}.json", store.name()), 4 * 1024 * 1024)?;
        let result = rows.as_ref().map_or(Indexed::Unknown, |rows| rows.candidates(&uid, rows.complete(store, &shard)));
        save(&path, &rows);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{Endpoints, Http};
    use heronite_data::paths::DataPaths;
    use serde_json::json;
    use std::time::{Instant, SystemTime};

    fn manifest() -> Value {
        json!({
            "schema_version":1,"shards_per_store":256,"shard_algorithm":"uid-sha256-first-byte-hex","partial":false,
            "stores":{"steam":{"external_game_source_id":1,"uid_count":2},"gog":{"external_game_source_id":5,"uid_count":1}}
        })
    }

    fn parse_manifest(raw: &Value) -> Option<Manifest> {
        serde_json::from_str::<Manifest>(&raw.to_string()).ok().filter(Manifest::supported)
    }

    #[test]
    fn manifest_requires_explicit_complete_v1_and_independent_coverage() {
        for field in ["schema_version", "shards_per_store", "shard_algorithm", "partial", "stores"] {
            let mut raw = manifest();
            raw.as_object_mut().unwrap().remove(field);
            assert!(parse_manifest(&raw).is_none(), "{field}");
        }
        for (field, bad) in [
            ("schema_version", json!(2)),
            ("shards_per_store", json!(128)),
            ("shard_algorithm", json!("modulo")),
            ("partial", json!(true)),
            ("partial", json!(null)),
            ("stores", json!([])),
        ] {
            let mut raw = manifest();
            raw[field] = bad;
            assert!(parse_manifest(&raw).is_none(), "{field}");
        }
        for bad in [
            json!(null),
            json!({}),
            json!({"external_game_source_id":5,"uid_count":0}),
            json!({"external_game_source_id":1,"uid_count":4}),
            json!({"external_game_source_id":5,"uid_count":"4"}),
        ] {
            let mut raw = manifest();
            raw["stores"]["gog"] = bad;
            let parsed = parse_manifest(&raw).unwrap();
            assert!(parsed.covers(Store::Steam));
            assert!(!parsed.covers(Store::Gog));
        }
        let mut raw = manifest();
        raw["stores"] = json!({});
        let parsed = parse_manifest(&raw).unwrap();
        assert!(!parsed.covers(Store::Steam) && !parsed.covers(Store::Gog));
        // Duplicate store or coverage keys cannot be last-wins evidence.
        let raw = r#"{"schema_version":1,"shards_per_store":256,"shard_algorithm":"uid-sha256-first-byte-hex","partial":false,"stores":{"steam":{"external_game_source_id":1,"uid_count":2,"uid_count":3},"gog":{"external_game_source_id":5,"uid_count":1}}}"#;
        let parsed: Manifest = serde_json::from_str(raw).unwrap();
        assert!(!parsed.covers(Store::Steam) && parsed.covers(Store::Gog));
        let raw = raw.replace(
            r#""steam":{"external_game_source_id":1,"uid_count":2,"uid_count":3}"#,
            r#""steam":{"external_game_source_id":1,"uid_count":2},"steam":{"external_game_source_id":1,"uid_count":3}"#,
        );
        let parsed: Manifest = serde_json::from_str(&raw).unwrap();
        assert!(!parsed.covers(Store::Steam) && parsed.covers(Store::Gog));
    }

    #[test]
    fn duplicate_uid_keys_and_malformed_values_do_not_hide_candidates() {
        let shard: Shard = serde_json::from_str(r#"{"400":[71],"400":[72],"635":[73,73],"1192":[74,0]}"#).unwrap();
        assert!(ids(&shard.0["400"]).is_none());
        assert_eq!(ids(&shard.0["635"]).unwrap().into_iter().collect::<Vec<_>>(), [73]);
        assert!(ids(&shard.0["1192"]).is_none());
        assert!(!shard.complete(Store::Steam, "26"));
        assert!(matches!(shard.candidates("400", false), Indexed::Invalid));
        assert!(matches!(shard.candidates("635", false), Indexed::Unknown));
        assert!(matches!(shard.candidates("5560", false), Indexed::Unknown));
        let roundtrip: Shard = serde_json::from_str(&serde_json::to_string(&shard).unwrap()).unwrap();
        assert!(matches!(roundtrip.candidates("400", false), Indexed::Invalid));
    }

    #[test]
    fn shard_completeness_and_bounded_candidate_sets() {
        for key in ["1", "0400", "+400", "400 ", "０４００", "4294967296", "18446744073709551616", "0", ""] {
            let shard: Shard = serde_json::from_value(json!({"400":[71],(key):[73]})).unwrap();
            assert!(!shard.complete(Store::Steam, "26"), "{key}");
            assert!(matches!(shard.candidates("400", false), Indexed::Unknown));
            assert!(matches!(shard.candidates("635", false), Indexed::Unknown));
        }
        let shard: Shard = serde_json::from_value(json!({"400":[71,71,72],"635":[73]})).unwrap();
        assert!(shard.complete(Store::Steam, "26"));
        assert!(matches!(shard.candidates("400", true), Indexed::Ids(ids) if ids == vec![71,72]));
        assert!(matches!(shard.candidates("1192", true), Indexed::Absent));
        let empty: Shard = serde_json::from_value(json!({})).unwrap();
        assert!(empty.complete(Store::Steam, "26"));
        assert!(matches!(empty.candidates("400", true), Indexed::Absent));
        let over: Shard = serde_json::from_value(json!({"400":(1..=MAX_EXACT_NATIVE+1).collect::<Vec<_>>()})).unwrap();
        assert!(matches!(over.candidates("400", true), Indexed::Invalid));
        let repeated: Shard = serde_json::from_value(json!({"400":vec![71;MAX_EXACT_NATIVE+1]})).unwrap();
        assert!(matches!(repeated.candidates("400", true), Indexed::Ids(ids) if ids == vec![71]));
        let empty_target: Shard = serde_json::from_value(json!({"400":[]})).unwrap();
        assert!(!empty_target.complete(Store::Steam, "26"));
        assert!(matches!(empty_target.candidates("400", false), Indexed::Unknown));
    }

    #[test]
    fn shards_by_the_first_byte_of_the_uid_sha256_and_store_bounds() {
        assert_eq!(shard_of("292030"), "97");
        for (uid, shard) in [("400", "26"), ("1207664643", "78"), ("4294967295", "f8"), ("18446744073709551615", "2c"), ("39", "0b")] {
            assert_eq!(shard_of(uid), shard);
        }
        assert!(Store::Steam.valid_uid("4294967295"));
        assert!(!Store::Steam.valid_uid("4294967296"));
        assert!(Store::Gog.valid_uid("4294967296"));
        assert!(Store::Gog.valid_uid("18446744073709551615"));
        assert!(!Store::Gog.valid_uid("18446744073709551616"));
        for uid in ["", "0", "00400", "+400", "４００", "400 "] {
            assert!(!Store::Steam.valid_uid(uid) && !Store::Gog.valid_uid(uid), "{uid}");
        }
    }

    #[test]
    fn cache_versions_bounds_and_incomplete_retry_are_independent() {
        let temp = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(temp.path());
        let http = Http::new(Endpoints::default());
        let ctx = SourceContext::new(&paths, &http);
        let mut gate = Gate { blocked: Some(Instant::now() + Duration::from_secs(300)), ..Default::default() };
        // Old permissive caches, including a falsely synthesized partial:false,
        // cannot be replayed under the new contract.
        save(&root(&ctx).join("store-index/manifest.json"), &manifest());
        save(&root(&ctx).join("store-index/steam/26.json"), &json!({"400":[71]}));
        assert!(gate.indexed(&ctx, OwnId::Steam(400)).is_err());

        let dir = cache_dir(&ctx);
        let manifest_path = dir.join("manifest.json");
        let steam = dir.join("steam/26.json");
        let gog = dir.join("gog/26.json");
        save(&manifest_path, &manifest());
        save(&steam, &json!({"400":[71],"635":[72]}));
        assert!(matches!(gate.indexed(&ctx, OwnId::Steam(400)).unwrap(), Indexed::Ids(ids) if ids == vec![71]));
        assert!(matches!(gate.indexed(&ctx, OwnId::Steam(1192)).unwrap(), Indexed::Absent));
        assert!(gate.indexed(&ctx, OwnId::Gog(400)).is_err(), "Steam cache cannot serve GOG");
        save(&gog, &json!({"400":[74]}));
        assert!(matches!(gate.indexed(&ctx, OwnId::Gog(400)).unwrap(), Indexed::Ids(ids) if ids == vec![74]));

        save(&steam, &json!({"400":[71],"635":[0]}));
        assert!(matches!(gate.indexed(&ctx, OwnId::Steam(400)).unwrap(), Indexed::Unknown));
        assert!(matches!(gate.indexed(&ctx, OwnId::Steam(635)).unwrap(), Indexed::Invalid));
        assert!(matches!(gate.indexed(&ctx, OwnId::Steam(1192)).unwrap(), Indexed::Unknown));
        let age = |path: &Path, duration: Duration| {
            // Windows needs a writable handle to set timestamps.
            std::fs::OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(SystemTime::now() - duration - Duration::from_secs(1))
                .unwrap();
        };
        age(&steam, RETRY);
        assert!(gate.indexed(&ctx, OwnId::Steam(400)).is_err(), "retry repaired incomplete shards promptly");
        save(&steam, &Option::<Shard>::None);
        assert!(matches!(gate.indexed(&ctx, OwnId::Steam(400)).unwrap(), Indexed::Unknown));
        age(&steam, RETRY);
        assert!(gate.indexed(&ctx, OwnId::Steam(400)).is_err(), "retry an unavailable shard");
        assert!(matches!(gate.indexed(&ctx, OwnId::Gog(400)).unwrap(), Indexed::Ids(_)));
        save(&steam, &json!({"400":[71]}));
        age(&steam, MISS_FRESH);
        assert!(gate.indexed(&ctx, OwnId::Steam(400)).is_err(), "expired shard");
        std::fs::File::create(&steam).unwrap().set_len(16 * 1024 * 1024 + 1).unwrap();
        assert!(gate.indexed(&ctx, OwnId::Steam(400)).is_err(), "oversized cached shard");
        std::fs::write(&steam, "not JSON").unwrap();
        assert!(gate.indexed(&ctx, OwnId::Steam(400)).is_err(), "corrupt cached shard");

        let mut raw = manifest();
        raw["stores"]["steam"]["uid_count"] = json!(0);
        save(&manifest_path, &raw);
        assert!(matches!(gate.indexed(&ctx, OwnId::Steam(400)).unwrap(), Indexed::Unknown));
        age(&manifest_path, RETRY);
        assert!(gate.indexed(&ctx, OwnId::Steam(400)).is_err(), "retry uncovered store");
        assert!(matches!(gate.indexed(&ctx, OwnId::Gog(400)).unwrap(), Indexed::Ids(_)), "valid other store stays cached");
        save(&manifest_path, &Option::<Manifest>::None);
        assert!(matches!(gate.indexed(&ctx, OwnId::Gog(400)).unwrap(), Indexed::Unknown));
        age(&manifest_path, RETRY);
        assert!(gate.indexed(&ctx, OwnId::Gog(400)).is_err(), "retry an unavailable manifest");
        save(&manifest_path, &manifest());
        age(&manifest_path, RECHECK);
        assert!(gate.indexed(&ctx, OwnId::Gog(400)).is_err(), "expired manifest");
        std::fs::File::create(&manifest_path).unwrap().set_len(256 * 1024 + 1).unwrap();
        assert!(gate.indexed(&ctx, OwnId::Gog(400)).is_err(), "oversized cached manifest");
    }
}
