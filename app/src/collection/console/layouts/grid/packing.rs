//! Geometry of the adaptive grid, independent of images and the UI. The
//! sizes are known from the selected cover preferences and original art.
//! Pack the actual widths left to right, keeping every row the same height
//! and the input order unchanged (no backfilling with later games). Each
//! cover rests on the row's bottom baseline, even when shorter.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Tile {
    pub row: usize,
    pub x: f32,
    pub width: f32,
    pub height: f32,
    /// Offset from the top of the row's cover area to its own top edge.
    pub top: f32,
}

impl Tile {
    fn center(self) -> f32 {
        self.x + self.width / 2.
    }
}

#[derive(Debug, Default)]
pub(super) struct PackedRows {
    rows: Vec<Range<usize>>,
    tiles: Vec<Tile>,
}

impl PackedRows {
    pub fn new(sizes: impl IntoIterator<Item = (f32, f32)>, available: f32, gap: f32, row_h: f32) -> Self {
        let room = available.max(1.);
        let gap = gap.max(0.);
        let row_h = row_h.max(1.);
        let mut packed = Self::default();
        let mut start = 0;
        let mut end = 0.;
        for (i, (width, height)) in sizes.into_iter().enumerate() {
            // Sizing already constrains both dimensions to fit; keep
            // pathological inputs bounded as a last line of defense.
            let width = width.clamp(1., room);
            let width = if width.is_finite() { width } else { 1. };
            let height = height.clamp(1., row_h);
            let height = if height.is_finite() { height } else { row_h };
            let mut x = if i == start { 0. } else { end + gap };
            if i > start && x + width > room {
                packed.rows.push(start..i);
                start = i;
                x = 0.;
            }
            packed.tiles.push(Tile { row: packed.rows.len(), x, width, height, top: row_h - height });
            end = x + width;
        }
        if start < packed.tiles.len() {
            packed.rows.push(start..packed.tiles.len());
        }
        // The last line starts underneath its predecessor unless it needs more room.
        // Store actual tile positions so focus navigation and hit targets agree.
        let mut previous = 0.;
        for range in &packed.rows {
            let last = packed.tiles[range.end - 1];
            let width = last.x + last.width;
            let used = if range.end == packed.tiles.len() { width.max(previous) } else { width };
            let inset = (room - used).max(0.) * 0.5;
            for tile in &mut packed.tiles[range.clone()] {
                tile.x += inset;
            }
            previous = width;
        }
        packed
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn row(&self, row: usize) -> Range<usize> {
        self.rows[row].clone()
    }

    pub fn tile(&self, index: usize) -> Option<Tile> {
        self.tiles.get(index).copied()
    }

    pub fn row_inset(&self, row: usize) -> f32 {
        self.tiles[self.rows[row].start].x
    }

    /// Move to the tile whose center is closest in the row `delta` rows
    /// away. Clamp page movements at the ends; on the last row, Down stays
    /// on the current tile, instead of unexpectedly selecting its last game.
    pub fn vertical(&self, index: usize, delta: isize, aim: &mut Option<(usize, f32)>) -> usize {
        let Some(tile) = self.tile(index) else { return index };
        let target = tile.row.saturating_add_signed(delta).min(self.rows.len() - 1);
        if target == tile.row {
            return index;
        }
        let center = aim.filter(|(at, _)| *at == index).map_or_else(|| tile.center(), |(_, x)| x);
        let next = self
            .row(target)
            .min_by(|&a, &b| {
                let distance = |i: usize| (self.tiles[i].center() - center).abs();
                distance(a).total_cmp(&distance(b))
            })
            .unwrap_or(index);
        *aim = Some((next, center));
        next
    }

    /// Real elements are built for only the visible rows (with a little
    /// overscan) plus the focused row and its neighbors. In particular,
    /// don't build a placeholder element or request textures for every
    /// offscreen row when browsing a large library.
    pub fn active_rows(&self, first: usize, last: usize, focus: usize) -> Vec<usize> {
        if self.rows.is_empty() {
            return Vec::new();
        }
        let end = self.rows.len() - 1;
        let first = first.min(end);
        let last = last.min(end).max(first);
        let focus = focus.min(end);
        let mut active: Vec<_> = (first.saturating_sub(1)..=last).chain(focus.saturating_sub(1)..=(focus + 1).min(end)).collect();
        active.sort_unstable();
        active.dedup();
        active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Equal-height fixture for the width-based navigation tests.
    fn pack(widths: impl IntoIterator<Item = f32>, room: f32, gap: f32) -> PackedRows {
        PackedRows::new(widths.into_iter().map(|w| (w, 200.)), room, gap, 200.)
    }

    #[test]
    fn packs_mixed_shapes_in_order_with_exact_gaps_and_bottom_alignment() {
        let portrait = (100., 150.);
        let square = (117., 117.);
        let landscape = (136., 96.);
        let rows = PackedRows::new([portrait, square, landscape, portrait, landscape, square], 380., 10., 150.);
        assert_eq!(rows.row_count(), 2);
        assert_eq!(rows.row(0), 0..3);
        assert_eq!(rows.row(1), 3..6);
        assert_eq!(rows.tile(0), Some(Tile { row: 0, x: 3.5, width: 100., height: 150., top: 0. }));
        assert_eq!(rows.tile(1), Some(Tile { row: 0, x: 113.5, width: 117., height: 117., top: 33. }));
        assert_eq!(rows.tile(2), Some(Tile { row: 0, x: 240.5, width: 136., height: 96., top: 54. }));
        assert_eq!(rows.tile(3).unwrap().x, 3.5);
        assert_eq!(rows.tile(5).unwrap().x, 259.5);
        // Shorter tiles still navigate by their actual horizontal centers.
        assert_eq!(rows.vertical(1, 1, &mut None), 4);
        assert_eq!(rows.vertical(2, 1, &mut None), 5);
        assert_eq!(rows.vertical(4, -1, &mut None), 1);
        for i in 0..6 {
            let t = rows.tile(i).unwrap();
            assert_eq!(t.top + t.height, 150., "tile {i} rests on the common baseline");
        }
    }

    #[test]
    fn rows_center_inside_the_available_width_and_short_tails_line_up() {
        for (tail, expected) in [(vec![100.], 35.), (vec![100., 80.], 35.), (vec![200., 80.], 15.)] {
            let rows = pack([120., 120.].into_iter().chain(tail), 320., 10.);
            assert_eq!(rows.row_inset(0), 35.);
            assert_eq!(rows.row_inset(1), expected);
            assert_eq!(rows.tile(2).unwrap().x, expected);
        }
        assert_eq!(pack([100.], 320., 10.).row_inset(0), 110.);
        let resized = pack([120., 120., 100.], 380., 10.);
        assert_eq!(resized.row_count(), 1);
        assert_eq!(resized.row_inset(0), 10.);
    }

    #[test]
    fn vertical_aim_survives_rows_pages_and_a_single_tile_then_resets_on_horizontal_moves() {
        // Three small covers, two large ones, three small ones, then a single cover.
        let rows = pack([100., 100., 100., 200., 100., 100., 100., 100., 160.], 330., 10.);
        let mut aim = None;
        let mut i = 1;
        for delta in [1, 1, 1, -1, -1, -1] {
            i = rows.vertical(i, delta, &mut aim);
        }
        assert_eq!(i, 1);
        assert_eq!(rows.vertical(1, 1, &mut aim), 3);
        // A right press to tile 4 starts a new column.
        assert_eq!(rows.vertical(4, -1, &mut aim), 2);
        assert_eq!(rows.vertical(1, 3, &mut aim), 8);
        assert_eq!(rows.vertical(8, -3, &mut aim), 1);
    }

    #[test]
    fn navigation_uses_centered_coordinates_and_preserves_a_mixed_width_column() {
        let rows = pack([130., 70., 120., 170., 160., 185., 160., 120., 100., 110.].into_iter().cycle().take(70), 410., 10.);
        for start in rows.row(4) {
            let mut aim = None;
            let mut i = start;
            for delta in [1, 1, 1, 3, -3, -1, -1, -1] {
                i = rows.vertical(i, delta, &mut aim);
            }
            assert_eq!(i, start);
        }
        // Without the row offsets the second cover would aim at tile 2.
        let shifted = pack([80., 80., 180., 80.], 340., 10.);
        assert_eq!(shifted.vertical(1, 1, &mut None), 3);
    }

    #[test]
    fn fits_exactly_then_starts_a_new_row_without_backfilling() {
        let rows = pack([120., 170., 190., 40.], 300., 10.);
        assert_eq!(rows.row(0), 0..2);
        assert_eq!(rows.row(1), 2..4);
        let rows = pack([220., 120., 50.], 300., 10.);
        assert_eq!(rows.row(0), 0..1);
        assert_eq!(rows.row(1), 1..3);
    }

    #[test]
    fn vertical_navigation_uses_centers_not_column_indices() {
        // Centers: [55, 165, 275] then [110, 270] then [55, 165, 275].
        let rows = pack([100., 100., 100., 200., 100., 100., 100., 100.], 330., 10.);
        assert_eq!(rows.row_count(), 3);
        assert_eq!(rows.vertical(2, 1, &mut None), 4);
        assert_eq!(rows.vertical(4, -1, &mut None), 2);
        assert_eq!(rows.vertical(0, 1, &mut None), 3);
        assert_eq!(rows.vertical(3, 1, &mut None), 5);
        assert_eq!(rows.vertical(4, 1, &mut None), 7);
        assert_eq!(rows.vertical(5, 1, &mut None), 5);
        assert_eq!(rows.vertical(2, -1, &mut None), 2);
    }

    #[test]
    fn ties_choose_the_first_tile_in_input_order() {
        // First row's only cover is centered over the gap in the next row.
        let rows = pack([210., 100., 100.], 210., 10.);
        assert_eq!(rows.vertical(0, 1, &mut None), 1);
    }

    #[test]
    fn jumps_across_rows_and_clamps_on_short_last_row() {
        let rows = pack([100.; 11], 320., 10.);
        assert_eq!(rows.row_count(), 4);
        assert_eq!(rows.vertical(2, 3, &mut None), 10);
        assert_eq!(rows.vertical(10, -3, &mut None), 1);
        assert_eq!(rows.vertical(0, 99, &mut None), 9);
        assert_eq!(rows.vertical(9, -99, &mut None), 0);
    }

    #[test]
    fn empty_and_very_narrow_viewports_are_safe() {
        let empty = pack([], 500., 10.);
        assert_eq!(empty.row_count(), 0);
        assert!(empty.active_rows(10, 30, 0).is_empty());
        assert_eq!(empty.vertical(0, 1, &mut None), 0);

        let narrow = pack([100., 150., 210.], 0., 10.);
        assert_eq!(narrow.row_count(), 3);
        assert_eq!(narrow.tile(2).unwrap().width, 1.);
        assert_eq!(narrow.vertical(0, 2, &mut None), 2);
        let invalid = pack([f32::NAN, 0., -1.], 500., 10.);
        assert_eq!(invalid.tile(0).unwrap().width, 1.);
        assert_eq!(invalid.tile(1).unwrap().width, 1.);
        assert_eq!(invalid.tile(2).unwrap().width, 1.);
    }

    #[test]
    fn wide_art_keeps_its_capped_dimensions_in_a_row_of_its_own() {
        // The sizing calculation has fitted even the very wide artwork
        // into the available width without stretching it.
        let rows = PackedRows::new([(100., 150.), (280., 14.), (150., 150.), (100., 150.)], 280., 10., 150.);
        assert_eq!(rows.row(0), 0..1);
        assert_eq!(rows.row(1), 1..2);
        assert_eq!(rows.tile(1), Some(Tile { row: 1, x: 0., width: 280., height: 14., top: 136. }));
        assert_eq!(rows.row(2), 2..4);
    }

    #[test]
    fn narrower_room_repacks_actual_sizes_and_keeps_the_baseline() {
        let wide = PackedRows::new([(100., 150.), (117., 117.), (136., 96.)], 380., 10., 150.);
        let narrow = PackedRows::new([(100., 150.), (117., 117.), (120., 84.)], 120., 10., 150.);
        assert_eq!(wide.row_count(), 1);
        assert_eq!(narrow.row_count(), 3);
        assert_eq!(narrow.tile(2), Some(Tile { row: 2, x: 0., width: 120., height: 84., top: 66. }));
        let invalid_height = PackedRows::new([(100., 300.), (100., f32::NAN), (100., 0.)], 380., 10., 150.);
        assert_eq!(invalid_height.tile(0).unwrap().height, 150.);
        assert_eq!(invalid_height.tile(1).unwrap().height, 150.);
        assert_eq!(invalid_height.tile(2).unwrap().height, 1.);
    }

    #[test]
    fn resize_and_filtered_reordered_keys_repack_deterministically() {
        let widths = [100., 200., 150., 200.];
        let wide = pack(widths, 500., 10.);
        let narrow = pack(widths, 300., 10.);
        assert_eq!(wide.row_count(), 2);
        assert_eq!(narrow.row_count(), 4);
        let filtered = pack([widths[3], widths[0], widths[2]], 300., 10.);
        let again = pack([widths[3], widths[0], widths[2]], 300., 10.);
        assert_eq!(filtered.rows, again.rows);
        assert_eq!(filtered.tiles, again.tiles);
        assert_eq!(filtered.tile(0).unwrap().width, 200.);
        assert_eq!(filtered.tile(1).unwrap().width, 100.);
        assert_eq!(filtered.tile(2).unwrap().width, 150.);
    }

    #[test]
    fn a_large_library_has_bounded_active_rows_even_far_from_focus() {
        let rows = PackedRows::new([(100., 200.), (150., 150.), (200., 110.)].into_iter().cycle().take(100_000), 1200., 10., 200.);
        assert!(rows.row_count() > 10_000);
        let active = rows.active_rows(4000, 4007, 20);
        assert_eq!(active, [19, 20, 21, 3999, 4000, 4001, 4002, 4003, 4004, 4005, 4006, 4007]);
        assert_eq!(rows.active_rows(0, 2, 1), [0, 1, 2]);
        let end = rows.row_count() - 1;
        assert_eq!(rows.active_rows(usize::MAX, usize::MAX, end), [end - 1, end]);
    }
}
