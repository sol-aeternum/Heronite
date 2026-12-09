//! Which sources a game of the Collection can have achievements on, and
//! what each source needs to find it.

use std::collections::HashMap;
use std::path::PathBuf;

use heronite_data::{AppPaths, CollectionGame, DataPaths, Library};

use crate::model::{LocalPin, Source};
use crate::prefs::Prefs;

/// One source to read for a game.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceTarget {
    Steam {
        app_id: String,
    },
    Gog {
        product_id: String,
    },
    /// Epic games by legendary's app name (the sandbox comes from its metadata).
    Epic {
        app_name: String,
    },
    Retro(RetroTarget),
    Local(LocalTarget),
    Trophies(TrophyTarget),
}

/// The emulator that keeps a console game's trophies in its own files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrophyEmulator {
    Rpcs3,
    ShadPs4,
    Xenia,
}

impl TrophyEmulator {
    pub fn source(self) -> Source {
        match self {
            TrophyEmulator::Rpcs3 => Source::Rpcs3,
            TrophyEmulator::ShadPs4 => Source::ShadPs4,
            TrophyEmulator::Xenia => Source::Xenia,
        }
    }

    /// The emulator of a game, by the Collection's emulator name, else by
    /// its platform.
    fn of(emulator_name: &str, platform_id: &str) -> Option<TrophyEmulator> {
        let name = emulator_name.to_ascii_lowercase();
        if name.contains("rpcs3") {
            return Some(TrophyEmulator::Rpcs3);
        }
        if name.contains("shadps4") {
            return Some(TrophyEmulator::ShadPs4);
        }
        if name.contains("xenia") {
            return Some(TrophyEmulator::Xenia);
        }
        match platform_id {
            "sony_playstation3" => Some(TrophyEmulator::Rpcs3),
            "sony_playstation4" => Some(TrophyEmulator::ShadPs4),
            "microsoft_xbox360" => Some(TrophyEmulator::Xenia),
            _ => None,
        }
    }
}

/// A console game whose emulator keeps its trophies (RPCS3, shadPS4) or
/// achievements (Xenia) in its own files.
#[derive(Debug, Clone, PartialEq)]
pub struct TrophyTarget {
    pub emulator: TrophyEmulator,
    /// The game's files (an `EBOOT.BIN`, a `default.xex`, an image), the
    /// one picked to play first. Only absolute paths.
    pub roms: Vec<PathBuf>,
    pub title: String,
    /// The Collection's emulator: its executable and Flatpak tell where it
    /// keeps its files.
    pub emulator_id: Option<String>,
}

/// Where a game that keeps its achievements in its own files may have them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LocalTarget {
    /// For its launch settings (the Wine prefix, `SteamAppId`).
    pub app_name: String,
    /// The executable's folder, then the install folder (absolute, no repeats).
    pub folders: Vec<PathBuf>,
    /// The Wine prefix of a game imported from Lutris, Bottles or Faugus.
    pub launcher_prefix: Option<PathBuf>,
    /// The Steam app id the Collection knows: a hint, used only when the
    /// game's files confirm it.
    pub steam_app_id: Option<String>,
    /// The choice made by hand (filled in from the copy at refresh).
    pub pin: Option<LocalPin>,
}

/// What identifies a ROM on RetroAchievements.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RetroTarget {
    /// The ROM files, the one picked to play first. Only absolute paths.
    pub roms: Vec<PathBuf>,
    /// The Collection's platform id (`sony_playstation2`), when it is a real one.
    pub platform_id: Option<String>,
    /// Platform names of the metadata (`PlayStation 2`).
    pub platforms: Vec<String>,
    pub title: String,
    /// The game picked by hand for a ROM no set matches.
    pub pinned_game_id: Option<u32>,
}

impl SourceTarget {
    pub fn source(&self) -> Source {
        match self {
            SourceTarget::Steam { .. } => Source::Steam,
            SourceTarget::Gog { .. } => Source::Gog,
            SourceTarget::Epic { .. } => Source::Epic,
            SourceTarget::Retro(_) => Source::RetroAchievements,
            SourceTarget::Local(_) => Source::Local,
            SourceTarget::Trophies(t) => t.emulator.source(),
        }
    }
}

/// The sources of a game, the one it plays from first. A game of another
/// store that is also owned on Steam gets Steam after its own store.
pub fn targets_of(game: &CollectionGame) -> Vec<SourceTarget> {
    let meta = game.meta.as_deref();
    let source = meta.map(|m| m.source.as_str()).unwrap_or("");
    let mut out = Vec::new();
    match game.runner.as_str() {
        "legendary" => out.push(SourceTarget::Epic { app_name: game.app_name.clone() }),
        "gog" => out.push(SourceTarget::Gog { product_id: game.app_name.clone() }),
        _ => {}
    }
    if source == "steam" {
        if let Some(id) = game.steam_app_id.clone().filter(|id| !id.is_empty()) {
            out.push(SourceTarget::Steam { app_id: id });
        }
    }
    if is_emulated(game) {
        let roms = rom_paths(game);
        if !roms.is_empty() {
            let platform_id = meta.and_then(|m| m.platform_id.clone()).filter(|p| !p.is_empty() && p != "other");
            out.push(SourceTarget::Retro(RetroTarget {
                roms,
                platform_id,
                platforms: game.details.platforms.clone(),
                title: game.title.clone(),
                pinned_game_id: None,
            }));
        }
    }
    if let Some(link) = &game.steam_link {
        if !out.iter().any(|t| matches!(t, SourceTarget::Steam { .. })) {
            out.push(SourceTarget::Steam { app_id: link.app_id.clone() });
        }
    }
    out
}

fn is_emulated(game: &CollectionGame) -> bool {
    game.meta.as_deref().is_some_and(|m| m.source == "emulator") || game.launch_kind.as_deref() == Some("emulator")
}

/// The ROM files of an emulated game, the one picked to play first. Only
/// absolute paths, no repeats.
fn rom_paths(game: &CollectionGame) -> Vec<PathBuf> {
    let meta = game.meta.as_deref();
    meta.and_then(|m| m.selected_rom_path.as_deref())
        .into_iter()
        .chain(meta.and_then(|m| m.roms.as_ref()).into_iter().flatten().map(|r| r.path.as_str()))
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .fold(Vec::new(), |mut v, p| {
            if !v.contains(&p) {
                v.push(p);
            }
            v
        })
}

/// The trophies target of a game RPCS3, shadPS4 or Xenia plays.
fn trophy_target(game: &CollectionGame) -> Option<TrophyTarget> {
    if !is_emulated(game) {
        return None;
    }
    let meta = game.meta.as_deref()?;
    let emulator = TrophyEmulator::of(meta.emulator_name.as_deref().unwrap_or(""), meta.platform_id.as_deref().unwrap_or(""))?;
    Some(TrophyTarget {
        emulator,
        roms: rom_paths(game),
        title: game.title.clone(),
        emulator_id: meta.emulator_id.clone().filter(|id| !id.is_empty()),
    })
}

/// [`targets_of`] with the options: game files (off by default) add the
/// [`LocalTarget`], after the game's own store and before its Steam copy;
/// emulator trophies (on by default) add the [`TrophyTarget`] of a console
/// game first.
pub fn targets_with(game: &CollectionGame, prefs: &Prefs) -> Vec<SourceTarget> {
    let mut out = targets_of(game);
    if prefs.emulator_trophies {
        if let Some(trophies) = trophy_target(game) {
            out.insert(0, SourceTarget::Trophies(trophies));
        }
    }
    if prefs.game_files {
        if let Some(local) = local_target(game) {
            let at = out.iter().position(|t| matches!(t, SourceTarget::Steam { .. })).unwrap_or(out.len());
            out.insert(at, SourceTarget::Local(local));
        }
    }
    out
}

/// A game that may keep its achievements in its own files: started from its
/// executable, not through the Steam client nor as an emulator's ROM.
fn plays_its_own_files(source: &str, launch_kind: &str, via_steam: bool) -> bool {
    !(via_steam || matches!(source, "steam" | "emulator") || matches!(launch_kind, "steam-uri" | "emulator"))
}

/// The game-files target of a game started from its own executable (not
/// through the Steam client, not an emulator's ROM), when it has a folder.
fn local_target(game: &CollectionGame) -> Option<LocalTarget> {
    let meta = game.meta.as_deref();
    let source = meta.map(|m| m.source.as_str()).unwrap_or("");
    if !plays_its_own_files(source, game.launch_kind.as_deref().unwrap_or(""), game.via_steam) {
        return None;
    }
    let exe = [
        meta.and_then(|m| m.remapped_executable.as_deref()),
        meta.and_then(|m| m.windows_executable.as_deref()),
        game.game.install.executable.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(PathBuf::from)
    .find(|p| p.is_absolute())
    .and_then(|p| p.parent().map(PathBuf::from));
    let installs = [meta.and_then(|m| m.windows_install_directory.as_deref()), game.game.install.install_path.as_deref()]
        .into_iter()
        .flatten()
        .map(PathBuf::from);
    let mut folders: Vec<PathBuf> = Vec::new();
    for f in exe.into_iter().chain(installs) {
        if f.is_absolute() && !folders.contains(&f) {
            folders.push(f);
        }
    }
    if folders.is_empty() {
        return None;
    }
    let launcher_prefix = meta
        .and_then(|m| m.extra.get(heronite_data::launchers::PREFIX_KEY))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let steam_app_id = game.steam_app_id.clone().or_else(|| game.steam_link.as_ref().map(|l| l.app_id.clone())).filter(|s| !s.is_empty());
    Some(LocalTarget { app_name: game.app_name.clone(), folders, launcher_prefix, steam_app_id, pin: None })
}

/// The order the sets of a game are shown in: the order of its targets.
pub fn order_of(targets: &[SourceTarget]) -> Vec<Source> {
    targets.iter().map(SourceTarget::source).collect()
}

/// The orders for repairing old index entries without refreshing their
/// sources. Hidden games have cached achievements too.
pub(crate) fn library_orders(paths: &DataPaths) -> anyhow::Result<HashMap<String, Vec<Source>>> {
    let library = Library::load_with(paths, true)?;
    let prefs = crate::prefs::read(&AppPaths::for_data(paths));
    Ok(library.games.iter().map(|game| (game.key.clone(), order_of(&targets_with(game, &prefs)))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_orders_follow_the_actual_targets_and_preferences_including_hidden_games() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path().join("data"));
        let app = AppPaths::for_data(&paths);
        let write = |path: PathBuf, doc: serde_json::Value| heronite_data::json_store::write(&path, &doc).unwrap();
        write(
            paths.sideload_library(),
            serde_json::json!({"games":[
                {"runner":"sideload","app_name":"rom","title":"ROM","install":{}},
                {"runner":"sideload","app_name":"pc","title":"PC","install":{}}
            ]}),
        );
        write(
            paths.local_meta(),
            serde_json::json!({"games":{
                "rom":{"appName":"rom","runner":"sideload","source":"emulator","launchKind":"emulator",
                    "emulatorName":"RPCS3","platformId":"sony_playstation3","selectedRomPath":dir.path().join("game.chd")},
                "pc":{"appName":"pc","runner":"sideload","source":"manual","launchKind":"executable",
                    "remappedExecutable":dir.path().join("game.exe")}
            }}),
        );
        write(paths.store_config(), serde_json::json!({"games":{"hidden":[{"appName":"rom","title":"ROM"}]}}));
        write(
            paths.steam_owned(),
            serde_json::json!({"games":[{"appId":"1","name":"PC"},{"appId":"2","name":"ROM"}],"updatedAt":"2026-01-02T03:04:05Z"}),
        );

        let order = library_orders(&paths).unwrap();
        assert_eq!(order["sideload_rom"], [Source::Rpcs3, Source::RetroAchievements]);
        assert_eq!(order["sideload_pc"], [Source::Steam]);
        assert!(!order.contains_key("sideload_missing"));
        assert!(!app.achievement_prefs().exists());

        // A user's enabled targets, not the presence of a cached provider,
        // decide which set the index will show.
        crate::prefs::write(&app, &Prefs { emulator_trophies: false, game_files: true, ..Prefs::default() }).unwrap();
        let order = library_orders(&paths).unwrap();
        assert_eq!(order["sideload_rom"], [Source::RetroAchievements]);
        assert_eq!(order["sideload_pc"], [Source::Local, Source::Steam]);
    }

    #[test]
    fn only_games_started_from_their_own_files_have_game_files() {
        assert!(plays_its_own_files("manual", "executable", false));
        assert!(plays_its_own_files("", "", false));
        assert!(plays_its_own_files("gog", "executable", false));
        assert!(!plays_its_own_files("steam", "executable", false), "a Steam game's achievements are Steam's");
        assert!(!plays_its_own_files("other", "steam-uri", false), "started through the Steam client");
        assert!(!plays_its_own_files("emulator", "emulator", false));
        assert!(!plays_its_own_files("gog", "executable", true), "plays through its Steam copy");
    }

    #[test]
    fn the_emulator_comes_from_its_name_then_the_platform() {
        assert_eq!(TrophyEmulator::of("RPCS3", ""), Some(TrophyEmulator::Rpcs3));
        assert_eq!(TrophyEmulator::of("shadPS4 (Qt)", "other"), Some(TrophyEmulator::ShadPs4));
        assert_eq!(TrophyEmulator::of("Xenia Edge", ""), Some(TrophyEmulator::Xenia));
        assert_eq!(TrophyEmulator::of("My PS3", "sony_playstation3"), Some(TrophyEmulator::Rpcs3));
        assert_eq!(TrophyEmulator::of("", "sony_playstation4"), Some(TrophyEmulator::ShadPs4));
        assert_eq!(TrophyEmulator::of("", "microsoft_xbox360"), Some(TrophyEmulator::Xenia));
        assert_eq!(TrophyEmulator::of("PCSX2", "sony_playstation2"), None);
        assert_eq!(TrophyEmulator::of("", ""), None);
    }
}
