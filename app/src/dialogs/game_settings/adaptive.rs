//! A game's optional Adaptive Covers override, shared by the desktop and
//! console versions of Game Settings. Saving only this setting doesn't
//! alter the game's metadata, pictures or fixed-shape cover preferences.

use gpui_kit::prelude::*;
use gpui_kit::*;
use heronite_data::adaptive_covers::AdaptiveCoverPreference as Preference;
use heronite_data::settings;

use super::GameSettingsDialog;
use crate::console::list::Row;
use crate::dialogs::DialogEvent;
use crate::ui::adaptive_covers::{game_choices, game_description, game_title, override_at, override_index, select_options};
use crate::ui::controls::row;
use crate::ui::fields::select_field;

pub(super) const ID: &str = "adaptive-game-cover";

impl GameSettingsDialog {
    pub(super) fn save_adaptive_override(&mut self, index: usize, cx: &mut Context<Self>) {
        if index > Preference::ALL.len() {
            return;
        }
        let value = override_at(index);
        match settings::save_adaptive_game_cover(&self.ctx.data_paths, &self.game.key, value) {
            Ok(saved) => {
                self.adaptive_override = saved.adaptive_covers.games.get(&self.game.key).copied();
                self.error.clear();
                cx.emit(DialogEvent::Changed);
            }
            Err(err) => self.error = format!("{err:#}"),
        }
        cx.notify();
    }

    pub(super) fn adaptive_cover_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let index = override_index(self.adaptive_override);
        let options = game_choices();
        let value = options.get(index).cloned().unwrap_or_default();
        let field = select_field(
            ID,
            None,
            value,
            false,
            self.adaptive_open,
            select_options(options, index),
            cx,
            |d, _, cx| {
                d.adaptive_open = !d.adaptive_open;
                cx.notify();
            },
            |d, index, _, cx| {
                d.adaptive_open = false;
                d.save_adaptive_override(index, cx);
            },
        );
        row(game_title(), Some(game_description()), div().w(px(220.)).child(field)).into_any_element()
    }

    pub(super) fn console_adaptive_row(&self) -> Row {
        Row::choice(ID, game_title(), game_choices(), override_index(self.adaptive_override)).desc(game_description())
    }
}
