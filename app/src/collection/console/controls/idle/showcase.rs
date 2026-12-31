//! A committed Showcase slide always has a decoded logo. Extra facts are optional.

use std::sync::Arc;

use gpui_kit::prelude::*;
use gpui_kit::*;
use heronite_data::CollectionGame;

use super::super::super::art::ShowcaseRequest;
use super::super::super::hero::logo_element;
use crate::console::kit::{self, u};
use crate::console::look;
use crate::theme;

#[derive(Clone, IntoElement)]
pub(super) struct Showcase {
    system: Option<SharedString>,
    genre: Option<SharedString>,
    pub(super) logo: Arc<RenderImage>,
    pub(super) request: ShowcaseRequest,
}

impl Showcase {
    pub(super) fn new(request: ShowcaseRequest, logo: Arc<RenderImage>, game: Option<&CollectionGame>, system: Option<String>) -> Self {
        let genre = game.and_then(|g| first_label(g.genres()));
        Self { request, logo, system: system.map(|s| s.to_uppercase().into()), genre: genre.map(|s| s.to_owned().into()) }
    }

    // Fit keeps the transparent canvas. Use the same alpha floor as logo trimming.
    pub(super) fn visible(logo: &RenderImage) -> bool {
        logo.as_bytes(0).is_some_and(|px| px.as_chunks::<4>().0.iter().any(|p| p[3] >= 5))
    }

    pub(super) fn refresh(&mut self, logo: Option<ImageSource>) {
        let Some(ImageSource::Render(frame)) = logo else { return };
        if !Arc::ptr_eq(&frame, &self.logo) && Self::visible(&frame) {
            self.logo = frame;
        }
    }

    pub(super) fn size() -> (f32, f32) {
        let width = (kit::vw() * 0.385).min(600.);
        (width, width * 0.30)
    }
}

impl RenderOnce for Showcase {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let side = u(kit::vw() * 0.063);
        let (width, height) = Self::size();
        let caption = div()
            .absolute()
            .left(side)
            .right(side)
            .bottom(relative(0.096))
            .flex()
            .flex_col()
            .items_start()
            .gap(u(8.))
            .child(logo_element(ImageSource::Render(self.logo), width, height, window))
            .children(showcase_facts(self.system.as_deref(), self.genre.as_deref()));
        div()
            .absolute()
            .inset_0()
            .bg(linear_gradient(90., linear_color_stop(theme::black_a(0.32), 0.), linear_color_stop(theme::black_a(0.), 0.55)))
            .child(caption)
            .children(showcase_clock(side))
    }
}

pub(super) fn waiting() -> Div {
    div().absolute().inset_0().children(showcase_clock(u(kit::vw() * 0.063)))
}

fn showcase_clock(side: Pixels) -> Option<Div> {
    let clock = look::ClockParts::at(chrono::Local::now())?;
    let size = (kit::vw() * 0.065).min(54.);
    let label = |text| clock_text(text).text_size(u(size * 0.43)).line_height(u(size * 0.5)).text_color(theme::white_a(0.94));
    Some(
        div()
            .absolute()
            .top(relative(0.063))
            .right(side)
            .flex()
            .flex_col()
            .items_end()
            .whitespace_nowrap()
            .font_family("Rubik")
            .font_weight(theme::W_BOLD)
            .text_color(white())
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(u(size * 0.15))
                    .child(clock_text(clock.time).font_family(theme::FONT_MONO).text_size(u(size)).line_height(u(size)))
                    .children(clock.period.map(label)),
            )
            .children(clock.date.map(|date| {
                div()
                    .flex()
                    .items_center()
                    .gap(u(size * 0.2))
                    .child(div().w(u(size * 0.65)).h(u(2.)).rounded_full().bg(theme::console_focus()))
                    .child(label(date))
            })),
    )
}

// Feather the glyph edges with a slight downward bias. Only the foreground sets the size.
fn clock_text(text: String) -> Div {
    let text: SharedString = text.into();
    let shadow = |x, y, alpha| div().absolute().left(u(x)).top(u(y)).text_color(theme::black_a(alpha)).child(text.clone());
    let mut label = div().relative().child(shadow(0., -1.35, 0.16)).child(shadow(0., 2.1, 0.18));
    for side in [-1., 1.] {
        label = label.child(shadow(side * 1.45, 0.8, 0.21)).child(shadow(side * 0.75, -0.45, 0.29)).child(shadow(side * 0.75, 1.25, 0.34));
    }
    label.child(text)
}

fn first_label<'a>(values: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    values.into_iter().map(|s| s.trim()).find(|s| !s.is_empty())
}

fn showcase_facts(system: Option<&str>, genre: Option<&str>) -> Option<Div> {
    if system.is_none() && genre.is_none() {
        return None;
    }
    Some(
        div()
            .flex()
            .items_center()
            .w_full()
            .gap(u(14.))
            .children(system.map(|s| {
                kit::wordmark(s)
                    .text_size(u(17.))
                    .text_color(theme::white_a(0.95))
                    .flex_none()
                    .max_w(relative(if genre.is_some() { 0.5 } else { 1. }))
                    .truncate()
            }))
            .when(system.is_some() && genre.is_some(), |d| {
                d.child(div().flex_none().w(u(4.)).h(u(4.)).rounded_full().bg(theme::white_a(0.7)))
            })
            .children(genre.map(|g| div().min_w_0().text_size(u(19.)).text_color(theme::white_a(0.86)).truncate().child(g.to_owned()))),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn late_physical_art_only_replaces_the_visible_mark_and_never_clears_it() {
        use super::{Arc, ImageSource, RenderImage, Showcase};
        let logo = |alpha| {
            let pixels = image::RgbaImage::from_pixel(2, 2, image::Rgba([220, 40, 120, alpha]));
            Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(pixels)]))
        };
        let plain = logo(255);
        let composite = logo(255);
        let request = super::ShowcaseRequest::new(&"sample".into(), 1, (600, 180), (1920, 1080));
        let mut current = Showcase::new(request, plain.clone(), None, None);
        let outgoing = current.clone();
        current.refresh(None);
        assert!(Arc::ptr_eq(&plain, &current.logo));
        current.refresh(Some(ImageSource::Render(composite.clone())));
        current.refresh(Some(ImageSource::Render(logo(0))));
        assert!(Arc::ptr_eq(&composite, &current.logo));
        assert!(Arc::ptr_eq(&plain, &outgoing.logo));
    }

    #[test]
    fn showcase_labels_describe_the_installed_copy_and_skip_unknown_emulators() {
        use super::{Arc, RenderImage, Showcase, ShowcaseRequest};
        use heronite_data::organize::{GameExtras, Organize};
        use heronite_data::{json_store, DataPaths, Library};
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::at(dir.path());
        json_store::write(&paths.sideload_library(), &json!({"games":[{"app_name":"a","runner":"sideload","title":"A"}]})).unwrap();
        json_store::write(
            &paths.metadata(),
            &json!({"games":{"sideload:a":{"appName":"a","runner":"sideload","platforms":["PlayStation 4", "PC"],"genres":["Racing"]}}}),
        )
        .unwrap();
        let lib = Library::load(&paths).unwrap();
        let mut game = lib.get("sideload_a").unwrap().as_ref().clone();
        let mut extras = GameExtras::default();
        let label = |game: &heronite_data::CollectionGame, extras: &GameExtras| {
            let org = Organize { extras: Some(extras), ..Default::default() };
            let mark = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(image::RgbaImage::new(2, 2))]));
            let req = ShowcaseRequest::new(&"a".into(), 1, (600, 180), (1920, 1080));
            Showcase::new(req, mark, Some(game), org.copy_system(game))
        };
        Arc::make_mut(&mut game.game).install.platform = Some("linux".into());
        let linux = label(&game, &extras);
        assert_eq!(linux.system.as_deref(), Some("LINUX"));
        assert_eq!(linux.genre.as_deref(), Some("Racing"));
        game.launch_kind = Some("emulator".into());
        extras.systems.insert(game.key.clone(), "Saturn".into());
        assert_eq!(label(&game, &extras).system.as_deref(), Some("SATURN"));
        extras.systems.insert(game.key.clone(), "Other".into());
        assert!(label(&game, &extras).system.is_none());
        assert_eq!(linux.system.as_deref(), Some("LINUX"));
    }

    #[test]
    fn showcase_skips_empty_metadata() {
        assert_eq!(super::first_label(["  ", " Arcade ", "PC"]), Some("Arcade"));
        assert_eq!(super::first_label([" "]), None);
        assert!(super::showcase_facts(None, None).is_none());
    }
}
