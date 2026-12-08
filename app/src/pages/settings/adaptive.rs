//! Adaptive Covers are a library preference, not a theme property. The
//! desktop Appearance and Console mode pages expose the same settings as
//! the TV's Console mode rows; fixed cover-aspect and tile-shape choices
//! stay intact and take effect again when Adaptive Covers is switched off.

use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::prelude::*;
use gpui_kit::*;
use heronite_data::adaptive_covers::{AdaptiveCoverPreference as Preference, AdaptiveCoverSettings};
use heronite_data::{settings, Library};
use heronite_i18n::tr;
use heronite_metadata::platforms;

use super::SettingsPage;
use crate::console::list::{Outcome, Row, Value};
use crate::ui::adaptive_covers::{choices, index, override_at, override_index, select_options};
use crate::ui::controls::{caption, card, row, toggle_row};
use crate::ui::fields::select_field;

const ENABLED: &str = "adaptive.enabled";
const GLOBAL: &str = "adaptive.global";
const SYSTEM_PREFIX: &str = "adaptive.system.";

#[derive(Default)]
pub(super) struct State {
    open: Option<String>,
    systems: BTreeSet<String>,
}

impl State {
    /// Resolve once when the settings page receives a library, rather than
    /// walking the library on every controller press or render.
    pub(super) fn set_library(&mut self, lib: &Library) {
        self.systems = lib.games.iter().filter_map(|g| platforms::emulated_system_id(g).map(str::to_owned)).collect();
    }

    /// Include saved systems even if the user currently has no games for
    /// one. This also makes the built-in suggested preferences editable.
    fn names(&self, prefs: &AdaptiveCoverSettings) -> Vec<(String, String)> {
        let catalog: BTreeMap<_, _> = heronite_emulation::catalog::emulator_definitions()
            .iter()
            .flat_map(|d| d.profiles.iter())
            .map(|p| (p.platform_id.as_str(), p.platform_name.as_str()))
            .collect();
        let suggested = AdaptiveCoverSettings::default();
        let ids: BTreeSet<&str> =
            self.systems.iter().chain(prefs.systems.keys()).chain(suggested.systems.keys()).map(String::as_str).collect();
        let mut names: Vec<_> = ids
            .into_iter()
            .map(|id| {
                let name = catalog.get(id).copied().or_else(|| platforms::by_id(id).map(|p| p.name)).unwrap_or(id);
                (id.to_owned(), name.to_owned())
            })
            .collect();
        names.sort_by_key(|(id, name)| (name.to_lowercase(), id.clone()));
        names
    }
}

fn description() -> &'static str {
    tr!("Mix portrait, square and landscape artwork in the console Grid, Shelves and Cinema layouts. Fixed shapes are kept when this is off.")
}

fn global_description() -> &'static str {
    tr!("Used unless a system or an individual game has its own preference.")
}

fn system_description() -> &'static str {
    tr!("Game settings can override the shape for individual games.")
}

fn rows(d: &SettingsPage) -> Vec<Row> {
    let prefs = &d.settings.adaptive_covers;
    let mut rows = vec![
        Row::toggle(ENABLED, tr!("Enable Adaptive Covers"), prefs.enabled).desc(description()),
        Row::choice(GLOBAL, tr!("Default cover shape"), choices(None), index(prefs.global)).desc(global_description()),
    ];
    rows.extend(d.adaptive.names(prefs).into_iter().map(|(id, name)| {
        Row::choice(
            format!("{SYSTEM_PREFIX}{id}"),
            name,
            choices(Some(tr!("Use global default"))),
            override_index(prefs.systems.get(&id).copied()),
        )
        .desc(system_description())
    }));
    rows
}

pub(super) fn desktop(d: &SettingsPage, cx: &mut Context<SettingsPage>) -> Div {
    let mut elements = rows(d).into_iter().map(|r| match r.value {
        Value::Toggle(on) => toggle_row(r.id, r.label, r.desc.as_deref(), on)
            .on_click(cx.listener(move |d, _, _, cx| {
                let res = settings::save_adaptive_enabled(&d.ctx.data_paths, !on);
                d.saved(res, cx);
            }))
            .into_any_element(),
        Value::Choice { options, index } => {
            let id = r.id.to_string();
            let value = options.get(index).cloned().unwrap_or_default();
            let toggle = id.clone();
            let pick = id.clone();
            let field = select_field(
                &id,
                None,
                value,
                false,
                d.adaptive.open.as_deref() == Some(&id),
                select_options(options, index),
                cx,
                move |d, _, cx| {
                    d.adaptive.open = (d.adaptive.open.as_deref() != Some(&toggle)).then(|| toggle.clone());
                    cx.notify();
                },
                move |d, index, _, cx| {
                    d.adaptive.open = None;
                    save_choice(d, &pick, index, cx);
                },
            );
            let desc = if id.starts_with(SYSTEM_PREFIX) { None } else { r.desc.as_deref() };
            row(r.label, desc, div().w(px(200.)).child(field)).into_any_element()
        }
        _ => unreachable!("only toggle and choice rows in Adaptive Covers"),
    });
    let general: Vec<_> = elements.by_ref().take(2).collect();
    let systems: Vec<_> = elements.collect();
    div()
        .flex()
        .flex_col()
        .child(card(general))
        .when(!systems.is_empty(), |d| d.child(caption(tr!("System cover shapes"))).child(card(systems)))
}

pub(super) fn console_rows(d: &SettingsPage) -> Vec<Row> {
    let mut rows = rows(d);
    if rows.len() > 2 {
        rows.insert(2, Row::group("adaptive.systems", tr!("System cover shapes")).always_folds().desc(system_description()));
        for r in &mut rows[3..] {
            r.parent = Some("adaptive.systems".into());
        }
    }
    rows
}

fn save_choice(d: &mut SettingsPage, id: &str, index: usize, cx: &mut Context<SettingsPage>) -> bool {
    let res = if id == GLOBAL {
        let Some(preference) = Preference::ALL.get(index).copied() else { return true };
        settings::save_adaptive_global_cover(&d.ctx.data_paths, preference)
    } else if let Some(system) = id.strip_prefix(SYSTEM_PREFIX) {
        if index > Preference::ALL.len() {
            return true;
        }
        settings::save_adaptive_system_cover(&d.ctx.data_paths, system, override_at(index))
    } else {
        return false;
    };
    d.saved(res, cx);
    true
}

pub(super) fn apply(d: &mut SettingsPage, outcome: &Outcome, cx: &mut Context<SettingsPage>) -> bool {
    match outcome {
        Outcome::Changed(id, Value::Toggle(on)) if id.as_ref() == ENABLED => {
            let res = settings::save_adaptive_enabled(&d.ctx.data_paths, *on);
            d.saved(res, cx);
            true
        }
        Outcome::Changed(id, Value::Choice { index, .. }) => save_choice(d, id, *index, cx),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui_kit::*` brings gpui's test macro into scope.
    use core::prelude::v1::test;

    #[test]
    fn suggested_systems_remain_editable_after_an_override_is_removed() {
        let mut prefs = AdaptiveCoverSettings::default();
        prefs.systems.clear();
        let state = State::default();
        let names = state.names(&prefs);
        for suggested in AdaptiveCoverSettings::default().systems.keys() {
            assert!(names.iter().any(|(id, _)| id == suggested));
        }
    }

    #[test]
    fn system_rows_include_library_systems_and_saved_overrides_without_duplicates() {
        let mut prefs = AdaptiveCoverSettings::default();
        prefs.systems.insert("sega_cd".into(), Preference::Square);
        let state = State {
            systems: ["sony_playstation", "sega_cd", "custom_platform"].into_iter().map(str::to_owned).collect(),
            ..Default::default()
        };
        let names = state.names(&prefs);
        for system in ["sony_playstation", "sega_cd", "custom_platform"] {
            assert_eq!(names.iter().filter(|(id, _)| id == system).count(), 1);
        }
        assert!(names.windows(2).all(|pair| pair[0].1.to_lowercase() <= pair[1].1.to_lowercase()));
    }
}
