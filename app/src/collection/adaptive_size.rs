//! Shared adaptive-cover sizing. Ratios describe the chosen image/frame;
//! optional physical packaging hints only affect size, never aspect.
//! The hints are approximate common retail box fronts, not a database of
//! actual boxes (which vary by region, edition and release).

/// Reference DVD-style game case.
const DVD_AREA: u32 = 135 * 190;
const PORTRAIT_RATIO: f32 = 2. / 3.;

/// Nominal front area in square mm for a known canonical emulated system.
/// Keep a short list of recognisable retail packages; a PC game or unknown
/// system uses the shape-only balance rather than a speculative measurement.
pub(super) fn nominal_box_area(system: Option<&str>) -> Option<u32> {
    let (w, h) = match system? {
        "nintendo_gameboy" => (128, 128),
        "nintendo_gameboyadvance" => (125, 125),
        "nintendo_ds" | "nintendo_3ds" => (135, 125),
        "sony_playstation" | "sega_dreamcast" => (142, 125),
        "nintendo_super_nes" | "nintendo_64" => (190, 127),
        "nintendo_switch" => (105, 170),
        "sony_psp" => (105, 177),
        "sony_psvita" => (105, 135),
        "sony_playstation2" | "microsoft_xbox" | "microsoft_xbox360" | "nintendo_gamecube" | "nintendo_wii" | "nintendo_wiiu" => (135, 190),
        "sony_playstation3" | "sony_playstation4" => (135, 171),
        _ => return None,
    };
    Some(w * h)
}

/// Balance the visual mass of mixed box fronts while preserving their
/// width / height. The row budget is the portrait frame's full height;
/// constant-height header/name-bar chrome is excluded from the scale.
/// Wider covers are shorter, continuously (not just by family), and
/// narrower originals never grow taller than the reference portrait.
///
/// On known systems a nominal box area can shrink the image further
/// (particularly smaller handheld boxes). The area-derived height cap
/// preserves the chosen aspect, even when a regional box has different
/// proportions. It never enlarges a box beyond the shape-only balance.
/// If the resulting width cannot fit, reduce the art's height too.
///
/// Console layouts always leave a positive art-height budget above any chrome.
pub(super) fn cover_size(ratio: f32, row_h: f32, room: f32, chrome: f32, box_area: Option<u32>) -> (f32, f32) {
    let ratio = if ratio.is_finite() && ratio > 0. { ratio } else { PORTRAIT_RATIO };
    let room = if room > 0. { room } else { 1. };
    let art_budget = (row_h - chrome).max(0.);
    let balance = (PORTRAIT_RATIO / ratio).powf(0.6).min(1.);
    let physical = box_area.filter(|area| *area > 0).map_or(1., |area| ((area as f32 / DVD_AREA as f32) * PORTRAIT_RATIO / ratio).sqrt());
    let art_h = (art_budget * balance.min(physical)).min(room / ratio);
    ((ratio * art_h).min(room), (art_h + chrome).min(row_h))
}

#[cfg(test)]
mod tests {
    use super::{cover_size, nominal_box_area};

    fn near(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 0.01, "{actual} vs {expected}");
    }

    #[test]
    fn shape_only_balance_never_forces_original_artwork_aspects() {
        let cases = [
            ("portrait", 2. / 3., 150., 225.),
            ("square", 1., 176.41, 176.41),
            ("landscape", 7. / 5., 201.83, 144.16),
            ("wide original", 1.8, 223.17, 123.98),
            ("narrow original", 0.5, 112.5, 225.),
        ];
        let portrait_area = 150. * 225.;
        for (name, ratio, width, height) in cases {
            let (w, h) = cover_size(ratio, 225., 1000., 0., None);
            near(w, width);
            near(h, height);
            near(w / h, ratio);
            assert!(w * h <= portrait_area + 0.01, "{name} must not dominate the portrait's visual mass");
        }
    }

    #[test]
    fn smaller_packages_shrink_square_handheld_art_more_than_shape_alone() {
        let square = |system| cover_size(1., 225., 1000., 0., nominal_box_area(system));
        let gba = square(Some("nintendo_gameboyadvance"));
        let ds = square(Some("nintendo_ds"));
        let ps1 = square(Some("sony_playstation"));
        let unknown = square(None);
        near(gba.0, 143.39);
        near(ds.0, 149.01);
        near(ps1.0, 152.83);
        for (w, h) in [gba, ds, ps1, unknown] {
            near(w, h);
        }
        assert!(gba.1 < ds.1 && ds.1 < ps1.1 && ps1.1 < unknown.1);
    }

    #[test]
    fn physical_hints_preserve_dvd_and_landscape_balance_and_never_enlarge() {
        let portrait = |system| cover_size(2. / 3., 225., 1000., 0., nominal_box_area(system));
        assert_eq!(portrait(None), (150., 225.));
        assert_eq!(portrait(Some("pc_windows")), portrait(None));
        assert_eq!(portrait(Some("sony_playstation2")), portrait(None));
        assert_eq!(portrait(Some("microsoft_xbox")), portrait(None));
        assert_eq!(portrait(Some("nintendo_gamecube")), portrait(None));
        assert!(portrait(Some("sony_psvita")).1 < portrait(Some("sony_psp")).1);
        assert!(portrait(Some("sony_psp")).1 < portrait(None).1);
        assert_eq!(nominal_box_area(Some("sega_dreamcast")), nominal_box_area(Some("sony_playstation")));
        let switch = portrait(Some("nintendo_switch"));
        near(switch.1, 187.70);
        near(switch.0 / switch.1, 2. / 3.);
        let landscape = |system| cover_size(1.4, 225., 1000., 0., nominal_box_area(system));
        assert_eq!(landscape(Some("nintendo_super_nes")), landscape(None));
        assert_eq!(landscape(Some("nintendo_64")), landscape(None));
        // A different Original Aspect still determines the shape, not the
        // nominal system package (e.g. a regional portrait box).
        let (w, h) = cover_size(0.61, 225., 1000., 0., nominal_box_area(Some("nintendo_super_nes")));
        near(w / h, 0.61);
        assert!(h <= 225.);
        assert_eq!(cover_size(0.5, 225., 1000., 0., Some(1_000_000)), cover_size(0.5, 225., 1000., 0., None));
        assert_eq!(nominal_box_area(Some("retroarch")), None, "emulator names are not system ids");
        assert_eq!(nominal_box_area(Some("gba")), None, "aliases must already be resolved");
    }

    #[test]
    fn chrome_keeps_its_thickness_and_width_caps_reduce_the_art_proportionally() {
        let ratio = 7. / 5.;
        for chrome in [0., 22., 28., 50.] {
            let (w, h) = cover_size(ratio, 225., 1000., chrome, None);
            near(h - chrome, (225. - chrome) * 0.6407202);
            near(w / (h - chrome), ratio);

            let (w, h) = cover_size(ratio, 225., 60., chrome, nominal_box_area(Some("nintendo_gameboyadvance")));
            near(w, 60.);
            near(h - chrome, 60. / ratio);
            near(w / (h - chrome), ratio);
            assert!(h <= 225.);
        }
    }

    #[test]
    fn pathological_aspects_and_very_small_viewports_stay_contained() {
        for bad in [0., -1., f32::NAN, f32::INFINITY] {
            assert_eq!(cover_size(bad, 225., 300., 0., None), (150., 225.));
        }
        let (w, h) = cover_size(12.5, 225., 2., 50., None);
        near(w, 2.);
        near(h, 50.16);
        near(w / (h - 50.), 12.5);
        assert!(w <= 2. && h <= 225.);
    }
}
