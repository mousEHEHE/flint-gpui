//! How the tiles of the terminal grid, or the panes of a session, share the screen: a tree
//! of halves. Sizes are fractions of the whole.

use std::sync::atomic::{AtomicU64, Ordering};

use gpui::Axis;

/// Names a terminal's place. The terminal that a reconnect puts there takes it over.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct TileId(u64);

impl TileId {
    pub(crate) fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    pub(crate) fn number(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Rect {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

impl Rect {
    pub(crate) const WHOLE: Self = Self {
        x: 0.,
        y: 0.,
        width: 1.,
        height: 1.,
    };

    fn halves(self, axis: Axis, ratio: f32) -> (Self, Self) {
        let (mut first, mut second) = (self, self);
        match axis {
            Axis::Horizontal => {
                first.width *= ratio;
                second.x += first.width;
                second.width -= first.width;
            }
            Axis::Vertical => {
                first.height *= ratio;
                second.y += first.height;
                second.height -= first.height;
            }
        }
        (first, second)
    }

    /// How far `other` is in `direction`, and how long a side they share. `None` when it is
    /// not there.
    fn reach(self, other: Self, direction: Direction) -> Option<(f32, f32)> {
        const ROUNDING: f32 = 1e-4;
        let distance = match direction {
            Direction::Left => self.x - (other.x + other.width),
            Direction::Right => other.x - (self.x + self.width),
            Direction::Up => self.y - (other.y + other.height),
            Direction::Down => other.y - (self.y + self.height),
        };
        let shared = match direction {
            Direction::Left | Direction::Right => {
                (self.y + self.height).min(other.y + other.height) - self.y.max(other.y)
            }
            Direction::Up | Direction::Down => {
                (self.x + self.width).min(other.x + other.width) - self.x.max(other.x)
            }
        };
        (distance > -ROUNDING).then_some((distance.max(0.), shared))
    }
}

/// The line between the two halves of a split.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Border {
    /// `Horizontal` halves lie side by side.
    pub(crate) axis: Axis,
    /// Both halves together.
    pub(crate) area: Rect,
    pub(crate) ratio: f32,
}

impl Border {
    /// The ratio that puts the line under a point of the grid.
    pub(crate) fn ratio_at(&self, x: f32, y: f32) -> f32 {
        match self.axis {
            Axis::Horizontal => (x - self.area.x) / self.area.width,
            Axis::Vertical => (y - self.area.y) / self.area.height,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Split {
    axis: Axis,
    /// The first half's part of the whole.
    ratio: f32,
    first: Pane,
    second: Pane,
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Pane {
    Leaf(TileId),
    Split(Box<Split>),
}

impl Pane {
    /// Rows of tiles of the same size, as near to a square as they go. A row that is one
    /// tile short stretches the others.
    pub(crate) fn even(tiles: &[TileId]) -> Option<Self> {
        let columns = (tiles.len() as f32).sqrt().ceil().max(1.) as usize;
        let row_count = tiles.len().div_ceil(columns);
        let mut rest = tiles;
        let rows = (0..row_count).filter_map(|row| {
            let (tiles, below) = rest.split_at(rest.len().div_ceil(row_count - row));
            rest = below;
            stack(tiles.iter().copied().map(Self::Leaf), Axis::Horizontal)
        });
        stack(rows.collect::<Vec<_>>().into_iter(), Axis::Vertical)
    }

    /// In reading order, for tiles that were laid out evenly.
    pub(crate) fn tiles(&self) -> Vec<TileId> {
        self.rects().into_iter().map(|(tile, _)| tile).collect()
    }

    pub(crate) fn rects(&self) -> Vec<(TileId, Rect)> {
        let mut rects = Vec::new();
        self.walk(Rect::WHOLE, &mut |pane, area| {
            if let Self::Leaf(tile) = pane {
                rects.push((*tile, area));
            }
        });
        rects
    }

    pub(crate) fn borders(&self) -> Vec<Border> {
        let mut borders = Vec::new();
        self.walk(Rect::WHOLE, &mut |pane, area| {
            if let Self::Split(split) = pane {
                borders.push(Border {
                    axis: split.axis,
                    area,
                    ratio: split.ratio,
                });
            }
        });
        borders
    }

    fn walk(&self, area: Rect, visit: &mut impl FnMut(&Self, Rect)) {
        visit(self, area);
        if let Self::Split(split) = self {
            let (first, second) = area.halves(split.axis, split.ratio);
            split.first.walk(first, visit);
            split.second.walk(second, visit);
        }
    }

    /// Move the border at this position in `borders` under a point of the grid.
    pub(crate) fn move_border(&mut self, border: usize, x: f32, y: f32) {
        if let Some(ratio) = self.borders().get(border).map(|b| b.ratio_at(x, y)) {
            self.set_ratio(border, ratio);
        }
    }

    fn set_ratio(&mut self, border: usize, ratio: f32) {
        let mut left = border;
        if let Some(split) = self.split_at_position(&mut left) {
            split.ratio = ratio.clamp(0.1, 0.9);
        }
    }

    fn split_at_position(&mut self, left: &mut usize) -> Option<&mut Split> {
        let Self::Split(split) = self else {
            return None;
        };
        if *left == 0 {
            return Some(split);
        }
        *left -= 1;
        let Split { first, second, .. } = &mut **split;
        match first.split_at_position(left) {
            Some(found) => Some(found),
            None => second.split_at_position(left),
        }
    }

    /// The longer side of a tile when the whole is a window.
    pub(crate) fn longer_side(&self, tile: TileId) -> Axis {
        // A window is about this much wider than high.
        const WINDOW_SHAPE: f32 = 1.6;
        let mut rects = self.rects().into_iter();
        match rects.find(|(id, _)| *id == tile) {
            Some((_, area)) if area.width * WINDOW_SHAPE < area.height => Axis::Vertical,
            _ => Axis::Horizontal,
        }
    }

    /// Give half of the tile `at` to `new`.
    pub(crate) fn split(&mut self, at: TileId, new: TileId, axis: Axis) {
        self.replace(
            at,
            &Self::Split(Box::new(Split {
                axis,
                ratio: 0.5,
                first: Self::Leaf(at),
                second: Self::Leaf(new),
            })),
        );
    }

    fn replace(&mut self, tile: TileId, with: &Self) {
        match self {
            Self::Leaf(leaf) if *leaf == tile => *self = with.clone(),
            Self::Leaf(_) => {}
            Self::Split(split) => {
                split.first.replace(tile, with);
                split.second.replace(tile, with);
            }
        }
    }

    /// Exchange two tiles. One that has no place here takes the place of the other.
    pub(crate) fn swap(&mut self, a: TileId, b: TileId) {
        match self {
            Self::Leaf(leaf) if *leaf == a => *leaf = b,
            Self::Leaf(leaf) if *leaf == b => *leaf = a,
            Self::Leaf(_) => {}
            Self::Split(split) => {
                split.first.swap(a, b);
                split.second.swap(a, b);
            }
        }
    }

    /// The tile `step` places after `from`, past the ends too.
    pub(crate) fn step(&self, from: TileId, step: isize) -> Option<TileId> {
        let tiles = self.tiles();
        let at = tiles.iter().position(|tile| *tile == from)? as isize;
        let next = (at + step).rem_euclid(tiles.len() as isize);
        tiles.get(next as usize).copied()
    }

    /// The other half takes the room of a closed tile. `None` when it was the last one.
    pub(crate) fn close(self, tile: TileId) -> Option<Self> {
        match self {
            Self::Leaf(leaf) => (leaf != tile).then_some(Self::Leaf(leaf)),
            Self::Split(split) => {
                let Split {
                    axis,
                    ratio,
                    first,
                    second,
                } = *split;
                match (first.close(tile), second.close(tile)) {
                    (Some(first), Some(second)) => Some(Self::Split(Box::new(Split {
                        axis,
                        ratio,
                        first,
                        second,
                    }))),
                    (first, second) => first.or(second),
                }
            }
        }
    }

    /// The tile that takes over when `tile` closes: the first one in the other half.
    pub(crate) fn heir(&self, tile: TileId) -> Option<TileId> {
        let Self::Split(split) = self else {
            return None;
        };
        for (half, other) in [(&split.first, &split.second), (&split.second, &split.first)] {
            if half.tiles().contains(&tile) {
                return half.heir(tile).or(other.tiles().first().copied());
            }
        }
        None
    }

    /// The nearest tile in a direction; of several, the one with the longest shared side.
    pub(crate) fn neighbour(&self, from: TileId, direction: Direction) -> Option<TileId> {
        let rects = self.rects();
        let (_, start) = *rects.iter().find(|(tile, _)| *tile == from)?;
        let mut best: Option<(TileId, f32, f32)> = None;
        for (tile, rect) in rects.into_iter().filter(|(tile, _)| *tile != from) {
            let Some((distance, shared)) = start.reach(rect, direction) else {
                continue;
            };
            let is_better = best.is_none_or(|(_, best_distance, best_shared)| {
                let is_as_near = (distance - best_distance).abs() < 1e-4;
                distance < best_distance - 1e-4 || (is_as_near && shared > best_shared + 1e-4)
            });
            if is_better {
                best = Some((tile, distance, shared));
            }
        }
        best.map(|(tile, ..)| tile)
    }
}

/// Panes of the same size along `axis`.
fn stack(panes: impl DoubleEndedIterator<Item = Pane>, axis: Axis) -> Option<Pane> {
    let mut panes = panes.rev();
    let mut stacked = panes.next()?;
    for (after, first) in panes.enumerate() {
        stacked = Pane::Split(Box::new(Split {
            axis,
            ratio: 1. / (after + 2) as f32,
            first,
            second: stacked,
        }));
    }
    Some(stacked)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiles(count: u64) -> Vec<TileId> {
        (0..count).map(TileId).collect()
    }

    fn even(count: u64) -> Pane {
        Pane::even(&tiles(count)).unwrap()
    }

    /// The number of tiles in each row, top to bottom.
    fn rows(pane: &Pane) -> Vec<usize> {
        let mut tops: Vec<(f32, usize)> = Vec::new();
        for (_, rect) in pane.rects() {
            match tops.iter_mut().find(|(y, _)| (*y - rect.y).abs() < 1e-3) {
                Some((_, count)) => *count += 1,
                None => tops.push((rect.y, 1)),
            }
        }
        tops.into_iter().map(|(_, count)| count).collect()
    }

    #[test]
    fn even_tiling_fills_the_grid_with_rows_of_like_length() {
        assert_eq!(Pane::even(&[]), None);
        for (count, expected) in [
            (1, vec![1]),
            (2, vec![2]),
            (3, vec![2, 1]),
            (4, vec![2, 2]),
            (5, vec![3, 2]),
            (7, vec![3, 2, 2]),
            (10, vec![4, 3, 3]),
            (16, vec![4, 4, 4, 4]),
        ] {
            let pane = even(count);
            assert_eq!(rows(&pane), expected, "{count}");
            assert_eq!(pane.tiles(), tiles(count), "{count}");
            assert_eq!(pane.borders().len() as u64, count - 1);
            let covered: f32 = pane.rects().iter().map(|(_, r)| r.width * r.height).sum();
            assert!((covered - 1.).abs() < 1e-3, "{count}: {covered}");
            let row_height = 1. / expected.len() as f32;
            for (_, rect) in pane.rects() {
                assert!((rect.height - row_height).abs() < 1e-3, "{count}");
            }
        }
    }

    #[test]
    fn a_split_halves_the_longer_side() {
        let split = |pane: &mut Pane, at, new| {
            pane.split(TileId(at), TileId(new), pane.longer_side(TileId(at)))
        };
        let mut pane = even(1);
        split(&mut pane, 0, 1);
        assert_eq!(rows(&pane), [2]);
        split(&mut pane, 1, 2);
        split(&mut pane, 2, 3);
        // A quarter of the width is higher than wide.
        let rect = |tile| pane.rects().iter().find(|(id, _)| *id == tile).unwrap().1;
        assert_eq!(rect(TileId(2)).width, 0.25);
        assert_eq!(rect(TileId(3)).height, 0.5);

        let before = pane.clone();
        split(&mut pane, 9, 10);
        assert_eq!(pane, before, "no such tile");
    }

    #[test]
    fn a_swap_exchanges_two_tiles_or_puts_a_new_one_in() {
        let mut pane = even(3);
        pane.swap(TileId(0), TileId(2));
        assert_eq!(pane.tiles(), [TileId(2), TileId(1), TileId(0)]);
        pane.swap(TileId(1), TileId(7));
        assert_eq!(pane.tiles(), [TileId(2), TileId(7), TileId(0)]);
        pane.swap(TileId(7), TileId(7));
        assert_eq!(pane.tiles(), [TileId(2), TileId(7), TileId(0)]);
    }

    #[test]
    fn a_step_goes_round_the_tiles() {
        let pane = even(3);
        assert_eq!(pane.step(TileId(0), 1), Some(TileId(1)));
        assert_eq!(pane.step(TileId(2), 1), Some(TileId(0)));
        assert_eq!(pane.step(TileId(0), -1), Some(TileId(2)));
        assert_eq!(pane.step(TileId(9), 1), None);
    }

    #[test]
    fn closing_gives_the_room_to_the_other_half() {
        let pane = even(3);
        assert_eq!(pane.heir(TileId(0)), Some(TileId(1)));
        assert_eq!(pane.heir(TileId(2)), Some(TileId(0)));
        assert_eq!(pane.heir(TileId(9)), None);

        let pane = pane.close(TileId(0)).unwrap();
        assert_eq!(rows(&pane), [1, 1]);
        assert_eq!(pane.clone().close(TileId(9)), Some(pane.clone()));
        let pane = pane.close(TileId(1)).unwrap();
        assert_eq!(pane, Pane::Leaf(TileId(2)));
        assert_eq!(pane.heir(TileId(2)), None);
        assert_eq!(pane.close(TileId(2)), None);
    }

    #[test]
    fn the_neighbour_shares_a_side() {
        use Direction::*;
        // 0 1 2
        //  3 4
        let pane = even(5);
        let from = |tile, direction| pane.neighbour(TileId(tile), direction).map(|id| id.0);
        assert_eq!(from(0, Right), Some(1));
        assert_eq!(from(2, Left), Some(1));
        assert_eq!(from(0, Down), Some(3));
        assert_eq!(from(2, Down), Some(4));
        assert_eq!(from(3, Up), Some(0));
        assert_eq!(from(4, Up), Some(2));
        assert_eq!(from(3, Right), Some(4));
        for (tile, direction) in [(0, Left), (0, Up), (2, Right), (4, Down), (3, Left)] {
            assert_eq!(from(tile, direction), None, "{tile} {direction:?}");
        }
        assert_eq!(from(9, Left), None);
    }

    #[test]
    fn a_border_moves_its_own_split_only() {
        let mut pane = even(4);
        let is_upper_row = |border: &Border| border.axis == Axis::Horizontal && border.area.y == 0.;
        let upper = pane.borders().iter().position(is_upper_row).unwrap();
        let ratio = pane.borders()[upper].ratio_at(0.3, 0.2);
        pane.set_ratio(upper, ratio);
        let widths: Vec<f32> = pane.rects().iter().map(|(_, r)| r.width).collect();
        assert!((widths[0] - 0.3).abs() < 1e-3);
        assert_eq!(widths[2..], [0.5, 0.5]);

        // No tile can be squeezed away.
        pane.set_ratio(upper, -3.);
        assert_eq!(pane.borders()[upper].ratio, 0.1);
        let before = pane.clone();
        pane.set_ratio(99, 0.7);
        assert_eq!(pane, before);
    }
}
