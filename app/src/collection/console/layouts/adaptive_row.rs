//! Design-pixel geometry for the variable-width and variable-height rows in
//! Shelves and Cinema. Positions use the exact balanced tile dimensions.

use gpui_kit::SharedString;

use super::CollectionView;
use crate::console::motion::{Glide, Goal};

/// The active cover's geometry, retained so a late image size or resize
/// reveals it after reflow, without fighting deliberate manual scrolling.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Focus {
    level: usize,
    index: usize,
    start: f32,
    end: f32,
    view: f32,
}

impl Focus {
    fn reflowed(self, previous: Option<Self>) -> bool {
        previous.is_none_or(|old| old.level != self.level || (old.index == self.index && old != self))
    }

    pub(super) fn update(slot: &mut Option<Self>, next: Option<Self>, glide: &Glide, fixed_index: usize, fixed_margin: f32) {
        let previous = std::mem::replace(slot, next);
        if let Some(next) = next {
            if next.reflowed(previous) {
                glide.go(Goal::RevealRange { start: next.start, end: next.end, margin: (next.end - next.start) * 0.6 });
            }
        } else if previous.is_some() {
            // Switching off the mode restores fixed tiles but not their old
            // scroll offset. Reveal the selected game in the fixed row.
            glide.go(Goal::Reveal { ix: fixed_index, margin: fixed_margin });
        }
    }
}

#[derive(Debug)]
pub(super) struct Row {
    /// Left edge, width and full height (design px).
    tiles: Vec<(f32, f32, f32)>,
}

impl Row {
    fn new(sizes: impl IntoIterator<Item = (f32, f32)>, gap: f32) -> Self {
        let mut x = 0.;
        let tiles = sizes
            .into_iter()
            .map(|(w, h)| {
                let tile = (x, w, h);
                x += w + gap;
                tile
            })
            .collect();
        Self { tiles }
    }

    fn width(&self, i: usize) -> f32 {
        self.tiles[i].1
    }

    pub(super) fn size(&self, i: usize) -> (f32, f32) {
        let (_, w, h) = self.tiles[i];
        (w, h)
    }

    pub(super) fn focus(&self, level: usize, index: usize, side: f32, view: f32) -> Focus {
        let (x, w, _) = self.tiles[index];
        Focus { level, index, start: x + side, end: x + side + w, view }
    }

    /// Load in the viewport and a little beyond it, plus the focus's neighbours.
    pub(super) fn loads(&self, i: usize, offset: f32, view: f32, side: f32, focus: usize) -> bool {
        let (x, w, _) = self.tiles[i];
        i.abs_diff(focus) <= 2 || (x + side + w >= offset - w && x + side <= offset + view + w)
    }

    fn center(&self, i: usize) -> f32 {
        let (x, w, _) = self.tiles[i];
        x + w / 2.
    }

    /// One page by distance rather than by an assumed number of equal covers.
    /// Leave roughly one cover of overlap and move at least one position.
    pub(super) fn page(&self, i: usize, back: bool, view: f32) -> usize {
        let last = self.tiles.len() - 1;
        let first_next = if back { i.saturating_sub(1) } else { (i + 1).min(last) };
        if first_next == i {
            return i;
        }
        let distance = (view - self.width(i)).max(0.);
        let target = self.center(i) + if back { -distance } else { distance };
        let candidates = if back { 0..=first_next } else { first_next..=last };
        candidates.min_by(|&a, &b| (self.center(a) - target).abs().total_cmp(&(self.center(b) - target).abs())).unwrap_or(i)
    }

    /// Scroll as little as possible to reveal the focused artwork at its actual width.
    pub(super) fn reveal(&self, i: usize, side: f32, view: f32, current: f32) -> f32 {
        let (left, w, _) = self.tiles[i];
        let x = side + left;
        let margin = (w * 0.6).min((view - w) / 2.).max(0.);
        if x - margin < current {
            (x - side).max(0.)
        } else if x + w + margin > current + view {
            (x + w + margin - view).max(0.)
        } else {
            current
        }
    }
}

impl CollectionView {
    pub(super) fn adaptive_row(&self, keys: &[SharedString], h: f32, gap: f32, room: f32, more: bool) -> Option<Row> {
        self.adaptive_covers_enabled().then(|| {
            // "View all" is a command card, not a cover. Keep its full
            // height so the icon and text stay legible on small shelves.
            let more = more.then_some((h.min(room.max(1.)), h));
            Row::new(keys.iter().map(|key| self.adaptive_tile_size(key, h, room)).chain(more), gap)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_after_reflow_without_overriding_navigation_or_manual_scroll() {
        let initial = Row::new([(120., 180.), (180., 160.), (260., 140.)], 20.);
        let focus = initial.focus(0, 1, 30., 500.);
        assert!(focus.reflowed(None));
        assert!(!focus.reflowed(Some(focus)));
        assert!(!initial.focus(0, 2, 30., 500.).reflowed(Some(focus)));
        assert!(initial.focus(0, 1, 30., 450.).reflowed(Some(focus)));
        assert!(Row::new([(180., 180.), (180., 160.), (260., 140.)], 20.).focus(0, 1, 30., 500.).reflowed(Some(focus)));
        assert!(initial.focus(1, 1, 30., 500.).reflowed(Some(focus)));
    }

    #[test]
    fn mixed_rows_measure_visibility_and_reveal_by_actual_width() {
        let row = Row::new([(120., 180.), (180., 160.), (260., 140.), (120., 180.), (180., 160.)], 20.);
        assert_eq!(row.tiles, [(0., 120., 180.), (140., 180., 160.), (340., 260., 140.), (620., 120., 180.), (760., 180., 160.)]);
        assert_eq!(row.size(2), (260., 140.));
        let offset = row.reveal(2, 30., 400., 0.);
        assert!(370. >= offset && 630. <= offset + 400.);
        assert_eq!(row.reveal(0, 30., 400., offset), 0.);
        assert!(row.loads(4, 700., 280., 30., 0));
        assert!(!row.loads(4, 0., 280., 30., 0));
    }

    #[test]
    fn page_moves_in_order_and_at_least_one_position_even_in_a_narrow_window() {
        let row = Row::new([(120., 180.), (180., 160.), (260., 140.), (120., 180.), (180., 160.)], 20.);
        assert_eq!(row.page(0, false, 500.), 2);
        assert_eq!(row.page(2, true, 500.), 1);
        assert_eq!(row.page(3, false, 30.), 4);
        assert_eq!(row.page(4, false, 500.), 4);
        assert_eq!(row.page(0, true, 500.), 0);
    }
}
