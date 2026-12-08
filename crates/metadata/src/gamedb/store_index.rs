//! The optional GameDB v1 native-ID index locates records; their detail
//! responses are still the authority for store identity.

use std::collections::{btree_map::Entry, BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{
    de::{DeserializeOwned, MapAccess, Visitor},
    Deserialize, Deserializer, Serialize,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{root, save, Gate, OwnId, SourceContext, MAX_EXACT_NATIVE, MISS_FRESH};

const ROUTE: &str = "/store-index/v1";
const MANIFEST_LIMIT: u64 = 64 * 1024;
const SHARD_LIMIT: u64 = 2 * 1024 * 1024;
const SUPPRESS_FOR: Duration = Duration::from_secs(30);
const SUPPRESSION_LIMIT: u64 = SHARD_LIMIT * 4;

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
        // IDs in a shard are canonical decimal ASCII, not merely strings
        // that happen to parse as an integer.
        let max = match self {
            Self::Steam => u64::from(u32::MAX),
            Self::Gog => u64::MAX,
        };
        !uid.starts_with('0') && uid.bytes().all(|b| b.is_ascii_digit()) && uid.parse::<u64>().is_ok_and(|id| (1..=max).contains(&id))
    }
}

fn shard_of(uid: &str) -> String {
    format!("{:02x}", Sha256::digest(uid.as_bytes())[0])
}

struct Key {
    store: Store,
    uid: String,
    shard: String,
}

impl Key {
    fn from_own(own: OwnId) -> Option<Self> {
        let (store, id) = match own {
            OwnId::Steam(id) => (Store::Steam, u64::from(id)),
            OwnId::Gog(id) => (Store::Gog, id),
        };
        if id == 0 {
            return None;
        }
        let uid = id.to_string();
        let shard = shard_of(&uid);
        Some(Self { store, uid, shard })
    }

    fn shard_route(&self) -> String {
        format!("{ROUTE}/{}/{}.json", self.store.name(), self.shard)
    }

    fn shard_path(&self, dir: &Path) -> PathBuf {
        dir.join(self.store.name()).join(format!("{}.json", self.shard))
    }
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    schema_version: u32,
    shards_per_store: u32,
    shard_algorithm: String,
    partial: bool,
    // Decode the requested store independently: an absent or malformed
    // GOG entry cannot invalidate a compatible Steam entry (or vice versa).
    stores: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Coverage {
    external_game_source_id: u32,
    uid_count: u64,
}

impl Manifest {
    fn compatible(&self) -> bool {
        self.schema_version == 1 && self.shards_per_store == 256 && self.shard_algorithm == "uid-sha256-first-byte-hex" && !self.partial
    }

    fn covers(&self, store: Store) -> bool {
        self.stores
            .get(store.name())
            .and_then(|value| Coverage::deserialize(value).ok())
            .is_some_and(|coverage| coverage.external_game_source_id == store.source() && coverage.uid_count > 0)
    }

    fn validated(mut self) -> Option<Self> {
        if !self.compatible() {
            return None;
        }
        let (steam, gog) = (self.covers(Store::Steam), self.covers(Store::Gog));
        self.stores.retain(|store, _| (store == "steam" && steam) || (store == "gog" && gog));
        (!self.stores.is_empty()).then_some(self)
    }
}

#[derive(Default, Serialize)]
#[serde(transparent)]
struct Shard(BTreeMap<String, Value>);

impl<'de> Deserialize<'de> for Shard {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct ShardVisitor;

        impl<'de> Visitor<'de> for ShardVisitor {
            type Value = Shard;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map from native UIDs to GameDB candidate arrays")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> std::result::Result<Shard, M::Error> {
                let mut entries = BTreeMap::new();
                while let Some((uid, entry)) = map.next_entry::<String, Value>()? {
                    match entries.entry(uid) {
                        Entry::Vacant(slot) => {
                            slot.insert(entry);
                        }
                        Entry::Occupied(mut slot) => {
                            // Never let JSON's ordinary last-wins duplicate
                            // key handling discard a competing candidate set.
                            slot.insert(Value::Null);
                        }
                    }
                }
                Ok(Shard(entries))
            }
        }

        deserializer.deserialize_map(ShardVisitor)
    }
}

pub(super) enum Candidates {
    Missing,
    /// A present entry is malformed or too large to check completely.
    Invalid,
    Ids(Vec<u64>),
}

fn valid_ids(entry: &Value) -> bool {
    entry.as_array().is_some_and(|ids| ids.iter().all(|id| id.as_u64().is_some_and(|n| n > 0)))
}

fn invalid_shard(key: &Key, shard: &Shard) -> Option<Unavailable> {
    let mut malformed = false;
    // Compact numeric keys; response bytes bound the size of this set, and
    // it lives only as long as the route's short suppression window.
    let mut incomplete = Vec::new();
    for (uid, entry) in &shard.0 {
        if !key.store.valid_uid(uid) || shard_of(uid) != key.shard {
            malformed = true;
            continue;
        }
        if !valid_ids(entry) {
            malformed = true;
            incomplete.push(uid.parse::<u64>().expect("validated UID"));
        } else if entry.as_array().is_some_and(|ids| ids.len() > MAX_EXACT_NATIVE) && matches!(entry_candidates(entry), Candidates::Invalid)
        {
            // Even a valid, over-limit entry cannot turn into a readable
            // subset during suppression of a different malformed entry.
            incomplete.push(uid.parse::<u64>().expect("validated UID"));
        }
    }
    if malformed {
        incomplete.sort_unstable();
        Some(Unavailable::Malformed(incomplete))
    } else {
        None
    }
}

fn candidates(key: &Key, shard: &Shard) -> Candidates {
    shard.0.get(&key.uid).map_or(Candidates::Missing, entry_candidates)
}

fn entry_candidates(entry: &Value) -> Candidates {
    let Some(values) = entry.as_array() else { return Candidates::Invalid };
    let mut ids = BTreeSet::new();
    for value in values {
        let Some(id) = value.as_u64().filter(|id| *id > 0) else { return Candidates::Invalid };
        ids.insert(id);
        if ids.len() > MAX_EXACT_NATIVE {
            return Candidates::Invalid;
        }
    }
    if ids.is_empty() {
        Candidates::Missing
    } else {
        Candidates::Ids(ids.into_iter().collect())
    }
}

/// A pretty-printed cached file can be larger than its HTTP response;
/// still bound reads, including a file replaced between stat and open.
fn fresh_bounded<T: DeserializeOwned>(path: &Path, limit: u64, age: Duration) -> Option<(T, Duration)> {
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    let remaining = age.checked_sub(meta.modified().ok()?.elapsed().ok()?)?;
    if meta.len() > limit || remaining.is_zero() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(())?;
    Some((serde_json::from_slice(&bytes).ok()?, remaining))
}

fn fresh_index<T: DeserializeOwned>(path: &Path, network_limit: u64) -> Option<T> {
    fresh_bounded(path, network_limit * 4, MISS_FRESH).map(|(value, _)| value)
}

#[derive(Serialize, Deserialize)]
enum Unavailable {
    Missing,
    /// A malformed shard is optional discovery failure for other UIDs but
    /// a known malformed candidate entry cannot establish uniqueness.
    Malformed(Vec<u64>),
}

impl Unavailable {
    fn valid(&self) -> bool {
        match self {
            Self::Missing => true,
            Self::Malformed(ids) => ids.first().is_none_or(|id| *id > 0) && ids.windows(2).all(|pair| pair[0] < pair[1]),
        }
    }

    fn candidates(&self, key: &Key) -> Candidates {
        match self {
            Self::Malformed(incomplete) if key.uid.parse::<u64>().is_ok_and(|uid| incomplete.binary_search(&uid).is_ok()) => {
                Candidates::Invalid
            }
            _ => Candidates::Missing,
        }
    }
}

#[derive(Default)]
pub(super) struct StoreIndex {
    // Share short route-level suppression across games and brief restarts.
    // Markers never enter the ordinary seven-day discovery cache; retain an
    // in-memory copy even if writing a marker failed. A real HTTP cooldown
    // is the gate's responsibility and is never saved here.
    unavailable: BTreeMap<PathBuf, (Instant, Unavailable)>,
}

impl StoreIndex {
    fn suppressed(&mut self, path: &Path) -> Option<&Unavailable> {
        let now = Instant::now();
        self.unavailable.retain(|_, (until, _)| *until > now);
        if !self.unavailable.contains_key(path) {
            let (reason, remaining) = fresh_bounded::<Unavailable>(path, SUPPRESSION_LIMIT, SUPPRESS_FOR)?;
            if !reason.valid() {
                return None;
            }
            // Restarts inherit the original marker deadline, not a fresh
            // suppression period each time the file is read.
            self.unavailable.insert(path.to_owned(), (now + remaining, reason));
        }
        self.unavailable.get(path).map(|(_, reason)| reason)
    }

    fn suppress(&mut self, path: PathBuf, reason: Unavailable) {
        save(&path, &reason);
        self.unavailable.insert(path, (Instant::now() + SUPPRESS_FOR, reason));
    }
}

impl Gate {
    fn index_covers(&mut self, ctx: &SourceContext<'_>, dir: &Path, store: Store) -> Result<bool> {
        let path = dir.join("manifest.json");
        if fresh_index::<Manifest>(&path, MANIFEST_LIMIT).is_some_and(|manifest| manifest.compatible() && manifest.covers(store)) {
            return Ok(true);
        }
        // A manifest supporting one store but not the other remains useful
        // for the first. Suppress retries of the uncovered store separately,
        // without hiding a newly repaired manifest for it for seven days.
        let marker = dir.join("unavailable/manifest.json");
        let store_marker = |store: Store| dir.join("unavailable/manifest").join(format!("{}.json", store.name()));
        if self.store_index.suppressed(&marker).is_some() || self.store_index.suppressed(&store_marker(store)).is_some() {
            return Ok(false);
        }
        let manifest =
            self.optional_json::<Manifest>(ctx, &format!("{ROUTE}/manifest.json"), MANIFEST_LIMIT)?.and_then(Manifest::validated);
        let Some(manifest) = manifest else {
            self.store_index.suppress(marker, Unavailable::Missing);
            return Ok(false);
        };
        let covered = manifest.covers(store);
        save(&path, &manifest);
        for store in [Store::Steam, Store::Gog] {
            if !manifest.covers(store) {
                self.store_index.suppress(store_marker(store), Unavailable::Missing);
            }
        }
        Ok(covered)
    }

    pub(super) fn index_candidates(&mut self, ctx: &SourceContext<'_>, own: OwnId) -> Result<Candidates> {
        let Some(key) = Key::from_own(own) else { return Ok(Candidates::Missing) };
        let dir = root(ctx).join("store-index/v1");
        if !self.index_covers(ctx, &dir, key.store)? {
            return Ok(Candidates::Missing);
        }
        let path = key.shard_path(&dir);
        if let Some(shard) = fresh_index::<Shard>(&path, SHARD_LIMIT).filter(|shard| invalid_shard(&key, shard).is_none()) {
            return Ok(candidates(&key, &shard));
        }
        let marker = key.shard_path(&dir.join("unavailable"));
        if let Some(reason) = self.store_index.suppressed(&marker) {
            return Ok(reason.candidates(&key));
        }
        let Some(shard) = self.optional_json::<Shard>(ctx, &key.shard_route(), SHARD_LIMIT)? else {
            self.store_index.suppress(marker, Unavailable::Missing);
            return Ok(Candidates::Missing);
        };
        if let Some(reason) = invalid_shard(&key, &shard) {
            // Never save or trust a readable subset of a malformed shard.
            // Independently working title routes are still useful where this
            // UID's entry is not itself ambiguous or incomplete.
            let result = reason.candidates(&key);
            self.store_index.suppress(marker, reason);
            return Ok(result);
        }
        save(&path, &shard);
        Ok(candidates(&key, &shard))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{Endpoints, Http};
    use heronite_data::paths::DataPaths;
    use serde_json::json;
    use std::time::SystemTime;

    fn manifest() -> Value {
        json!({
            "schema_version": 1,
            "shards_per_store": 256,
            "shard_algorithm": "uid-sha256-first-byte-hex",
            "partial": false,
            "stores": {
                "steam": {"external_game_source_id": 1,"uid_count": 2},
                "gog": {"external_game_source_id": 5,"uid_count": 2}
            }
        })
    }

    #[test]
    fn canonical_shard_vectors_and_own_id_bounds() {
        for (id, uid, shard) in [
            (OwnId::Steam(400), "400", "26"),
            (OwnId::Gog(1_207_664_643), "1207664643", "78"),
            (OwnId::Steam(u32::MAX), "4294967295", "f8"),
            (OwnId::Gog(u64::MAX), "18446744073709551615", "2c"),
            (OwnId::Steam(39), "39", "0b"),
        ] {
            let key = Key::from_own(id).unwrap();
            assert_eq!(key.uid, uid);
            assert_eq!(key.shard, shard);
        }
        let canonical = Key::from_own(OwnId::from_key("steam-000400").unwrap()).unwrap();
        assert_eq!((canonical.uid.as_str(), canonical.shard.as_str()), ("400", "26"));
        assert!(Key::from_own(OwnId::Steam(0)).is_none());
        assert!(Key::from_own(OwnId::Gog(0)).is_none());
        for malformed in ["steam-0", "gog-0", "steam-4294967296", "gog-18446744073709551616", "steam-+400", "steam-４００", "epic-400"] {
            assert!(OwnId::from_key(malformed).is_none(), "{malformed}");
        }
        for uid in ["", "0", "00400", "+400", "４００", "400 ", "4294967296"] {
            assert!(!Store::Steam.valid_uid(uid), "{uid}");
        }
        assert!(!Store::Gog.valid_uid("18446744073709551616"));
        assert!(Store::Gog.valid_uid("4294967296"));
    }

    #[test]
    fn manifest_checks_schema_and_independent_store_coverage() {
        let mut raw = manifest();
        for (field, invalid) in
            [("schema_version", json!(2)), ("shards_per_store", json!(128)), ("shard_algorithm", json!("modulo")), ("partial", json!(true))]
        {
            let original = std::mem::replace(&mut raw[field], invalid);
            assert!(serde_json::from_value::<Manifest>(raw.clone()).unwrap().validated().is_none());
            raw[field] = original;
        }
        for broken in [json!(null), json!({"external_game_source_id":1,"uid_count":4}), json!({"external_game_source_id":5,"uid_count":0})]
        {
            raw["stores"]["gog"] = broken;
            let parsed = serde_json::from_value::<Manifest>(raw.clone()).unwrap().validated().unwrap();
            assert!(parsed.covers(Store::Steam));
            assert!(!parsed.covers(Store::Gog));
            assert_eq!(parsed.stores.len(), 1);
        }
    }

    #[test]
    fn candidate_sets_are_deduplicated_and_never_truncated() {
        let key = Key::from_own(OwnId::Steam(400)).unwrap();
        let shard: Shard = serde_json::from_value(json!({"400":[71,7,71],"5560":[8]})).unwrap();
        assert!(invalid_shard(&key, &shard).is_none());
        assert!(matches!(candidates(&key, &shard), Candidates::Ids(ids) if ids == vec![7,71]));
        let duplicate: Shard = serde_json::from_value(json!({"400":vec![71; MAX_EXACT_NATIVE + 1]})).unwrap();
        assert!(matches!(candidates(&key, &duplicate), Candidates::Ids(ids) if ids == vec![71]));
        let over_limit: Shard = serde_json::from_value(json!({"400":(1..=MAX_EXACT_NATIVE+1).collect::<Vec<_>>()})).unwrap();
        assert!(matches!(candidates(&key, &over_limit), Candidates::Invalid));
        for broken in [json!([71, 0]), json!([71, "7"]), json!([71, -1]), json!([71, null]), json!(71)] {
            let shard = Shard(BTreeMap::from([("400".into(), broken)]));
            assert!(invalid_shard(&key, &shard).is_some());
            assert!(matches!(candidates(&key, &shard), Candidates::Invalid));
        }
        assert!(matches!(candidates(&key, &Shard::default()), Candidates::Missing));
    }

    #[test]
    fn malformed_shard_does_not_hide_conflicts_or_block_unrelated_legacy_search() {
        let key = Key::from_own(OwnId::Steam(400)).unwrap();
        let sibling = Key::from_own(OwnId::Steam(5560)).unwrap();
        let raw = r#"{"400":[71],"400":[7],"5560":[8]}"#;
        let shard: Shard = serde_json::from_str(raw).unwrap();
        let unavailable = invalid_shard(&key, &shard).unwrap();
        assert!(matches!(unavailable.candidates(&key), Candidates::Invalid));
        assert!(matches!(unavailable.candidates(&sibling), Candidates::Missing));
        let misplaced: Shard = serde_json::from_value(json!({"400":[71], "1":[9]})).unwrap();
        assert!(matches!(invalid_shard(&key, &misplaced).unwrap().candidates(&key), Candidates::Missing));
    }

    #[test]
    fn cached_paths_and_expiry_are_store_separated_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let http = Http::new(Endpoints::default());
        let ctx = SourceContext::new(&paths, &http);
        let dir = root(&ctx).join("store-index/v1");
        let mut gate = Gate { blocked: Some(Instant::now() + Duration::from_secs(300)), ..Default::default() };
        save(&dir.join("manifest.json"), &manifest());
        let steam = Key::from_own(OwnId::Steam(400)).unwrap();
        let gog = Key::from_own(OwnId::Gog(400)).unwrap();
        assert_eq!(steam.shard_route(), "/store-index/v1/steam/26.json");
        assert_eq!(gog.shard_route(), "/store-index/v1/gog/26.json");
        let steam_path = steam.shard_path(&dir);
        let gog_path = gog.shard_path(&dir);
        save(&steam_path, &json!({"400":[71],"5560":[7]}));
        assert!(matches!(gate.index_candidates(&ctx, OwnId::Steam(400)).unwrap(), Candidates::Ids(ids) if ids == vec![71]));
        assert!(matches!(gate.index_candidates(&ctx, OwnId::Steam(5560)).unwrap(), Candidates::Ids(ids) if ids == vec![7]));
        assert!(gate.index_candidates(&ctx, OwnId::Gog(400)).is_err(), "Steam cache cannot serve GOG");
        save(&gog_path, &json!({"400":[8]}));
        assert!(matches!(gate.index_candidates(&ctx, OwnId::Gog(400)).unwrap(), Candidates::Ids(ids) if ids == vec![8]));

        std::fs::File::open(&steam_path).unwrap().set_modified(SystemTime::now() - MISS_FRESH - Duration::from_secs(1)).unwrap();
        assert!(gate.index_candidates(&ctx, OwnId::Steam(400)).is_err(), "expired shards need a network lookup");
        std::fs::write(&steam_path, "not JSON").unwrap();
        assert!(gate.index_candidates(&ctx, OwnId::Steam(400)).is_err(), "corrupt shards need a network lookup");
        save(&steam_path, &json!({"400":[0,71]}));
        assert!(gate.index_candidates(&ctx, OwnId::Steam(400)).is_err(), "unvalidated shard cache cannot select a subset");
        std::fs::File::open(dir.join("manifest.json"))
            .unwrap()
            .set_modified(SystemTime::now() - MISS_FRESH - Duration::from_secs(1))
            .unwrap();
        assert!(gate.index_candidates(&ctx, OwnId::Gog(400)).is_err(), "expired manifests need a network lookup even for a fresh shard");
    }

    #[test]
    fn route_suppression_is_shared_temporary_and_does_not_override_fresh_cache() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        let http = Http::new(Endpoints::default());
        let ctx = SourceContext::new(&paths, &http);
        let dir = root(&ctx).join("store-index/v1");
        let manifest_path = dir.join("manifest.json");
        let manifest_marker = dir.join("unavailable/manifest.json");
        let shard_path = dir.join("steam/26.json");
        let shard_marker = dir.join("unavailable/steam/26.json");
        let blocked_gate = || Gate { blocked: Some(Instant::now() + Duration::from_secs(300)), ..Default::default() };
        let mut gate = blocked_gate();
        gate.store_index.suppress(manifest_marker.clone(), Unavailable::Missing);
        assert!(!manifest_path.exists(), "an absent optional route never writes discovery JSON");
        assert!(matches!(gate.index_candidates(&ctx, OwnId::Steam(400)).unwrap(), Candidates::Missing));
        // A new gate (restart) inherits the short route marker across both
        // stores, even though the original process had no manifest payload.
        let mut gate = blocked_gate();
        assert!(matches!(gate.index_candidates(&ctx, OwnId::Gog(400)).unwrap(), Candidates::Missing));
        let original_deadline = gate.store_index.unavailable[&manifest_marker].0;
        assert!(original_deadline <= Instant::now() + SUPPRESS_FOR);
        std::fs::File::open(&manifest_marker).unwrap().set_modified(SystemTime::now() - SUPPRESS_FOR - Duration::from_secs(1)).unwrap();
        let mut gate = blocked_gate();
        assert!(gate.index_candidates(&ctx, OwnId::Steam(400)).is_err(), "suppression expires and the host must be reprobed");
        save(&manifest_path, &manifest());
        gate.store_index.suppress(shard_marker.clone(), Unavailable::Malformed(vec![400]));
        assert!(!shard_path.exists(), "a malformed shard must not be saved as validated JSON");
        let mut gate = blocked_gate();
        assert!(matches!(gate.index_candidates(&ctx, OwnId::Steam(400)).unwrap(), Candidates::Invalid));
        assert!(matches!(gate.index_candidates(&ctx, OwnId::Steam(5560)).unwrap(), Candidates::Missing));
        assert!(gate.index_candidates(&ctx, OwnId::Gog(400)).is_err(), "a bad Steam shard must not suppress GOG's shard");
        assert!(gate.index_candidates(&ctx, OwnId::Steam(39)).is_err(), "a bad shard must not suppress other shards");
        save(&shard_path, &json!({"400":[71]}));
        assert!(matches!(gate.index_candidates(&ctx, OwnId::Steam(400)).unwrap(), Candidates::Ids(ids) if ids == vec![71]));
        std::fs::remove_file(&shard_path).unwrap();
        std::fs::write(&shard_marker, "corrupt marker").unwrap();
        assert!(blocked_gate().index_candidates(&ctx, OwnId::Steam(400)).is_err(), "corrupt markers must not suppress recovery");
    }
}
