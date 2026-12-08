//! Adaptive cover preferences. These are presentation choices, independent
//! of the fixed desktop/console shapes and of the metadata cover families:
//! switching the mode on does not request new art or change provider orders.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::models::Extra;

/// Preferred cover frame. Original Aspect uses the picture's actual size,
/// not the aspect of any particular metadata picture family.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdaptiveCoverPreference {
    #[default]
    Portrait,
    Square,
    Landscape,
    OriginalAspect,
}

const RECOMMENDED_SYSTEMS: [(&str, AdaptiveCoverPreference); 5] = [
    ("sony_playstation", AdaptiveCoverPreference::Square),
    ("nintendo_gameboyadvance", AdaptiveCoverPreference::Square),
    ("nintendo_ds", AdaptiveCoverPreference::Square),
    ("nintendo_super_nes", AdaptiveCoverPreference::Landscape),
    ("nintendo_64", AdaptiveCoverPreference::Landscape),
];

impl AdaptiveCoverPreference {
    pub const ALL: [Self; 4] = [Self::Portrait, Self::Square, Self::Landscape, Self::OriginalAspect];

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Portrait => "portrait",
            Self::Square => "square",
            Self::Landscape => "landscape",
            Self::OriginalAspect => "originalAspect",
        }
    }

    /// Sensible fallback frame when original dimensions are not yet known,
    /// using the platform defaults, not an emulator or region guess.
    pub fn recommended(system_id: Option<&str>) -> Self {
        RECOMMENDED_SYSTEMS.iter().find(|(id, _)| Some(*id) == system_id).map_or(Self::Portrait, |(_, p)| *p)
    }

    /// Width divided by height for a fixed preference. Landscape uses a
    /// box-art-friendly 7:5 frame, not the wide banner family's 16:9.
    pub fn aspect(self) -> Option<f32> {
        match self {
            Self::Portrait => Some(2. / 3.),
            Self::Square => Some(1.),
            Self::Landscape => Some(7. / 5.),
            Self::OriginalAspect => None,
        }
    }
}

/// User-editable preferences, shared between adaptive layouts. The mode is
/// opt-in; keeping the preferences while disabled makes returning to fixed
/// shapes reversible. Systems are keyed by canonical platform id; games by
/// their Collection key (`runner_appName`). An absent override inherits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AdaptiveCoverSettings {
    pub enabled: bool,
    #[serde(deserialize_with = "read_preference")]
    pub global: AdaptiveCoverPreference,
    #[serde(deserialize_with = "read_overrides")]
    pub systems: BTreeMap<String, AdaptiveCoverPreference>,
    #[serde(deserialize_with = "read_overrides")]
    pub games: BTreeMap<String, AdaptiveCoverPreference>,
    #[serde(flatten)]
    pub extra: Extra,
}

// A future shape id should not make the entire library's settings unreadable.
// Unknown override values inherit; unknown global values use the default.
fn read_preference<'de, D: Deserializer<'de>>(d: D) -> Result<AdaptiveCoverPreference, D::Error> {
    let value = Value::deserialize(d)?;
    Ok(value.as_str().and_then(AdaptiveCoverPreference::parse).unwrap_or_default())
}

fn read_overrides<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, AdaptiveCoverPreference>, D::Error> {
    let value = Value::deserialize(d)?;
    Ok(value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, value)| Some((id.clone(), AdaptiveCoverPreference::parse(value.as_str()?)?)))
        .collect())
}

impl Default for AdaptiveCoverSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            global: AdaptiveCoverPreference::Portrait,
            systems: RECOMMENDED_SYSTEMS.into_iter().map(|(id, preference)| (id.to_owned(), preference)).collect(),
            games: BTreeMap::new(),
            extra: Default::default(),
        }
    }
}

impl AdaptiveCoverSettings {
    /// Game > emulated system > global. The caller resolves the system with
    /// Heronite's platform resolver, and supplies no system for PC games.
    /// This returns the retained choice even when the mode is disabled.
    pub fn preference(&self, game_key: &str, system_id: Option<&str>) -> AdaptiveCoverPreference {
        self.games.get(game_key).or_else(|| system_id.and_then(|id| self.systems.get(id))).copied().unwrap_or(self.global)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AdaptiveCoverPreference::*;

    #[test]
    fn opt_in_and_platform_defaults() {
        let p = AdaptiveCoverSettings::default();
        assert!(!p.enabled);
        assert_eq!(p.preference("steam_1", None), Portrait);
        assert_eq!(p.preference("sideload_dos", Some("pc_dos")), Portrait);
        for id in ["sony_playstation", "nintendo_gameboyadvance", "nintendo_ds"] {
            assert_eq!(p.preference("sideload_1", Some(id)), Square);
        }
        for id in ["nintendo_super_nes", "nintendo_64"] {
            assert_eq!(p.preference("sideload_1", Some(id)), Landscape);
        }
        assert_eq!(p.preference("sideload_1", Some("unknown")), Portrait);
        assert_eq!(Landscape.aspect(), Some(7. / 5.));
        assert_eq!(OriginalAspect.aspect(), None);
    }

    #[test]
    fn unknown_shape_values_do_not_break_library_settings() {
        let p: AdaptiveCoverSettings = serde_json::from_str(
            r#"{
            "enabled": true, "global": "futureShape",
            "games": {"unknown": "futureShape", "square": "square"}
        }"#,
        )
        .unwrap();
        assert_eq!(p.global, Portrait);
        assert_eq!(p.preference("unknown", Some("nintendo_64")), Landscape);
        assert_eq!(p.preference("square", Some("nintendo_64")), Square);
    }

    #[test]
    fn game_override_handles_regional_exceptions_and_inherits_when_reset() {
        let mut p = AdaptiveCoverSettings { enabled: true, global: OriginalAspect, ..Default::default() };
        assert_eq!(p.preference("sideload_snes_us", Some("nintendo_super_nes")), Landscape);
        // Super Famicom box art can be portrait; the Japanese copy alone
        // should show its original proportions, rather than the system frame.
        p.games.insert("sideload_sfc_jp".into(), OriginalAspect);
        assert_eq!(p.preference("sideload_sfc_jp", Some("nintendo_super_nes")), OriginalAspect);
        assert_eq!(p.preference("sideload_snes_us", Some("nintendo_super_nes")), Landscape);
        p.systems.insert("nintendo_super_nes".into(), Portrait);
        assert_eq!(p.preference("sideload_sfc_jp", Some("nintendo_super_nes")), OriginalAspect);
        p.games.remove("sideload_sfc_jp");
        assert_eq!(p.preference("sideload_sfc_jp", Some("nintendo_super_nes")), Portrait);
        p.systems.remove("nintendo_super_nes");
        assert_eq!(p.preference("sideload_sfc_jp", Some("nintendo_super_nes")), OriginalAspect);
        assert_eq!(p.preference("steam_1", None), OriginalAspect);
    }

    #[test]
    fn missing_systems_get_defaults_but_empty_map_inherits() {
        let read = |json: &str| serde_json::from_str::<AdaptiveCoverSettings>(json).unwrap();
        assert_eq!(read(r#"{"enabled":true}"#).preference("any", Some("nintendo_64")), Landscape);
        let p = read(r#"{"enabled":true,"global":"square","systems":{}}"#);
        assert!(p.systems.is_empty());
        assert_eq!(p.preference("any", Some("nintendo_64")), Square);
        assert_eq!(read(&serde_json::to_string(&p).unwrap()), p);
    }
}
