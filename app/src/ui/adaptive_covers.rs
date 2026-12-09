//! Labels and option ordering for Adaptive Covers on the desktop and TV.

use gpui_kit::SharedString;
use heronite_data::adaptive_covers::AdaptiveCoverPreference as Preference;
use heronite_i18n::{tr, trc};

pub(crate) fn label(preference: Preference) -> &'static str {
    match preference {
        Preference::Portrait => tr!("Portrait"),
        Preference::Square => trc!("shape", "Square"),
        Preference::Landscape => tr!("Landscape"),
        Preference::OriginalAspect => tr!("Original Aspect"),
    }
}

pub(crate) fn index(preference: Preference) -> usize {
    Preference::ALL.iter().position(|p| *p == preference).unwrap_or_default()
}

/// Inheritance is always the first option in an override picker. Unlike
/// selecting a shape, selecting it removes the override from settings.
pub(crate) fn override_index(preference: Option<Preference>) -> usize {
    preference.map_or(0, |p| index(p) + 1)
}

pub(crate) fn override_at(index: usize) -> Option<Preference> {
    index.checked_sub(1).and_then(|i| Preference::ALL.get(i)).copied()
}

pub(crate) fn choices(inherit: Option<&str>) -> Vec<SharedString> {
    inherit.into_iter().map(SharedString::from).chain(Preference::ALL.into_iter().map(|p| label(p).into())).collect()
}

pub(crate) fn select_options(choices: Vec<SharedString>, selected: usize) -> Vec<(SharedString, bool)> {
    choices.into_iter().enumerate().map(|(i, label)| (label, i == selected)).collect()
}

pub(crate) fn game_title() -> &'static str {
    tr!("Adaptive cover shape")
}

pub(crate) fn game_description() -> &'static str {
    tr!("Only applies in Adaptive Covers mode. Inherit the system or global preference, or choose a shape for this game.")
}

pub(crate) fn game_choices() -> Vec<SharedString> {
    choices(Some(tr!("Use system or global default")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_override_round_trips_through_a_picker() {
        assert_eq!(override_at(override_index(None)), None);
        for shape in Preference::ALL {
            assert_eq!(override_at(override_index(Some(shape))), Some(shape));
        }
        assert_eq!(choices(Some("Inherit")).len(), Preference::ALL.len() + 1);
        assert_eq!(choices(None).len(), Preference::ALL.len());
    }
}
