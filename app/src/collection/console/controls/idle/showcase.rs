//! Optional Attract caption. Keep the title and metadata on the committed
//! slide so the cross-fade chooses the whole caption in one step.

use gpui_kit::prelude::*;
use gpui_kit::*;
use heronite_data::CollectionGame;

use super::super::super::hero::{fit_words, fitted_title, logo_element};
use crate::console::kit::{self, u};
use crate::console::look;
use crate::theme;

#[derive(Clone, Default, IntoElement)]
pub(super) struct Showcase {
    title: SharedString,
    system: Option<SharedString>,
    genre: Option<SharedString>,
    pub(super) logo: Option<ImageSource>,
}

impl Showcase {
    pub(super) fn new(title: SharedString, game: Option<&CollectionGame>, system: Option<&String>) -> Self {
        // Details assumes PC for an unknown platform. Only show a real one.
        let platforms = game.into_iter().flat_map(|g| &g.metadata).flat_map(|m| &m.platforms);
        let installed = game.into_iter().flat_map(|g| &g.game.install.platform);
        let system = first_label(system.into_iter().chain(platforms).chain(installed));
        let genre = game.and_then(|g| first_label(&g.details.genres));
        Self { title, system: system.map(|s| s.to_uppercase().into()), genre: genre.map(|s| s.to_owned().into()), logo: None }
    }

    pub(super) fn size() -> (f32, f32) {
        let width = (kit::vw() * 0.385).min(600.);
        (width, width * 0.30)
    }
}

impl RenderOnce for Showcase {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let side = u(kit::vw() * 0.063);
        let mut caption = div().absolute().left(side).right(side).bottom(relative(0.096)).flex().flex_col().items_start().gap(u(8.));
        if !self.title.is_empty() || self.logo.is_some() {
            let (width, height) = Self::size();
            let name = match self.logo {
                Some(src) => logo_element(src, width, height, window),
                None => {
                    let size = fitted_title(54., self.title.chars().count());
                    let limit = u(width * 1.35);
                    let title = fit_words(&self.title, 2, limit, u(size), look::fonts().0, window);
                    kit::title(title, size).text_color(white()).max_w(limit).line_clamp(2).into_any_element()
                }
            };
            caption = caption.child(name).children(showcase_facts(self.system.as_deref(), self.genre.as_deref()));
        }
        div()
            .absolute()
            .inset_0()
            .bg(linear_gradient(90., linear_color_stop(theme::black_a(0.32), 0.), linear_color_stop(theme::black_a(0.), 0.55)))
            .child(caption)
            .children(showcase_clock(side))
    }
}

fn showcase_clock(side: Pixels) -> Option<Div> {
    let clock = look::ClockParts::at(chrono::Local::now())?;
    let size = (kit::vw() * 0.065).min(54.);
    let label = |text: String| div().text_size(u(size * 0.43)).line_height(u(size * 0.5)).text_color(theme::white_a(0.94)).child(text);
    // Shade the corner from a zero-height line, fading into the art at the
    // left and bottom. The shadow stays behind the type even on white skies.
    let shadow = BoxShadow::new(px(0.), px(0.), theme::black_a(0.88)).blur_radius(u(size * 1.42)).spread_radius(u(size * 2.9));
    let shade = div().absolute().left(u(size * 1.3)).right(-side).top(u(-size * 0.6)).h(px(0.)).shadow(vec![shadow]);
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
            .child(shade)
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(u(size * 0.15))
                    .child(div().font_family(theme::FONT_MONO).text_size(u(size)).line_height(u(size)).child(clock.time))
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

fn first_label<'a>(values: impl IntoIterator<Item = &'a String>) -> Option<&'a str> {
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
    fn showcase_skips_empty_metadata() {
        assert_eq!(super::first_label(&["  ".into(), " Arcade ".into(), "PC".into()]), Some("Arcade"));
        assert_eq!(super::first_label(&[" ".into()]), None);
        assert!(super::showcase_facts(None, None).is_none());
    }
}
