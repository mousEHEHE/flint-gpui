//! Which tiles the terminal grid has, which one has the keys, and which ones get what is
//! typed in the others. It knows terminals by id only; `terminal_grid` has the terminals.

use std::collections::HashSet;

use gpui::EntityId;

use crate::ui::grid_layout::{Border, Direction, Pane, Rect, TileId};

pub(crate) const MAX_TILES: usize = 16;

#[derive(Default)]
pub(crate) struct Tiles {
    layout: Option<Pane>,
    active: Option<TileId>,
    maximized: Option<TileId>,
    /// The tiles switched on for typing into several, each with the terminal it had then: the
    /// one a reconnect puts there is not switched on.
    receivers: HashSet<(TileId, EntityId)>,
}

impl Tiles {
    /// Lay out `terminals` unless there is a layout from before. `front` gets the keys.
    pub(crate) fn open(&mut self, terminals: &[TileId], front: Option<TileId>) {
        if self.layout.is_none() {
            let count = terminals.len().min(MAX_TILES);
            self.layout = Pane::even(&terminals[..count]);
        }
        let tiles = self.all();
        self.active = front
            .filter(|tile| tiles.contains(tile))
            .or(self.active)
            .or(tiles.first().copied());
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.layout.is_none()
    }

    pub(crate) fn all(&self) -> Vec<TileId> {
        self.layout.as_ref().map(Pane::tiles).unwrap_or_default()
    }

    pub(crate) fn is_full(&self) -> bool {
        self.all().len() >= MAX_TILES
    }

    pub(crate) fn active(&self) -> Option<TileId> {
        self.active
    }

    pub(crate) fn maximized(&self) -> Option<TileId> {
        self.maximized
    }

    /// The tiles on screen and where.
    pub(crate) fn shown(&self) -> Vec<(TileId, Rect)> {
        match (self.maximized, &self.layout) {
            (Some(tile), _) => vec![(tile, Rect::WHOLE)],
            (None, Some(layout)) => layout.rects(),
            (None, None) => Vec::new(),
        }
    }

    /// The borders that can be dragged.
    pub(crate) fn borders(&self) -> Vec<Border> {
        match (self.maximized, &self.layout) {
            (None, Some(layout)) => layout.borders(),
            _ => Vec::new(),
        }
    }

    pub(crate) fn move_border(&mut self, border: usize, x: f32, y: f32) {
        let Some(layout) = &mut self.layout else {
            return;
        };
        if let Some(ratio) = layout.borders().get(border).map(|b| b.ratio_at(x, y)) {
            layout.set_ratio(border, ratio);
        }
    }

    pub(crate) fn tile_evenly(&mut self) {
        self.layout = Pane::even(&self.all());
    }

    pub(crate) fn activate(&mut self, tile: TileId) {
        if self.all().contains(&tile) {
            self.active = Some(tile);
        }
    }

    pub(crate) fn activate_neighbour(&mut self, direction: Direction) {
        if self.maximized.is_some() {
            return;
        }
        let next = self
            .active
            .zip(self.layout.as_ref())
            .and_then(|(active, layout)| layout.neighbour(active, direction));
        self.active = next.or(self.active);
    }

    /// Give `new` half the room of `beside`. `false` when the grid is full.
    pub(crate) fn add(&mut self, new: TileId, beside: TileId) -> bool {
        if self.is_full() {
            return false;
        }
        match &mut self.layout {
            Some(layout) => layout.split(beside, new),
            None => self.layout = Some(Pane::Leaf(new)),
        }
        self.maximized = None;
        true
    }

    /// Bring `tile` on screen and give it the keys. `false` when the grid has no room for it.
    pub(crate) fn show(&mut self, tile: TileId) -> bool {
        let Some(active) = self.active else {
            return false;
        };
        if !self.all().contains(&tile) && !self.add(tile, active) {
            return false;
        }
        if self.maximized != Some(tile) {
            self.maximized = None;
        }
        self.active = Some(tile);
        true
    }

    pub(crate) fn close(&mut self, tile: TileId) {
        let Some(layout) = self.layout.take() else {
            return;
        };
        if self.active == Some(tile) {
            // The keys move to another tile without the user asking. They must not start to
            // go to several terminals by that.
            if !self.receivers.iter().any(|(receiver, _)| *receiver == tile) {
                self.receivers.clear();
            }
            self.active = layout.heir(tile);
        }
        if self.maximized == Some(tile) {
            self.maximized = None;
        }
        self.receivers.retain(|(receiver, _)| *receiver != tile);
        self.layout = layout.close(tile);
    }

    /// Close the tiles whose terminal is gone.
    pub(crate) fn retain(&mut self, is_open: impl Fn(TileId) -> bool) {
        for tile in self.all() {
            if !is_open(tile) {
                self.close(tile);
            }
        }
    }

    /// Show one tile alone, or all again. Either way typing into several ends.
    pub(crate) fn toggle_maximized(&mut self, tile: TileId) {
        self.receivers.clear();
        if self.maximized.take().is_none() && self.all().contains(&tile) {
            self.maximized = Some(tile);
            self.active = Some(tile);
        }
    }

    /// What does not outlive the grid's time on screen.
    pub(crate) fn hide(&mut self) {
        self.receivers.clear();
        self.maximized = None;
    }

    pub(crate) fn is_receiver(&self, tile: TileId, terminal: EntityId) -> bool {
        self.receivers.contains(&(tile, terminal))
    }

    pub(crate) fn has_receivers(&self) -> bool {
        !self.receivers.is_empty()
    }

    pub(crate) fn set_receiver(&mut self, tile: TileId, terminal: EntityId, is_on: bool) {
        // One tile alone on screen has no others to type into.
        if is_on && self.maximized.is_none() && self.all().contains(&tile) {
            self.receivers.insert((tile, terminal));
        } else {
            self.receivers.remove(&(tile, terminal));
        }
    }

    pub(crate) fn stop_typing(&mut self) {
        self.receivers.clear();
    }

    /// Switch off the ones that ended, lost their connection or were replaced.
    pub(crate) fn keep_receivers(&mut self, is_live: impl Fn(TileId, EntityId) -> bool) {
        self.receivers.retain(|(tile, view)| is_live(*tile, *view));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(count: usize) -> (Tiles, Vec<TileId>) {
        let ids: Vec<TileId> = (0..count).map(|_| TileId::next()).collect();
        let mut tiles = Tiles::default();
        tiles.open(&ids, None);
        (tiles, ids)
    }

    fn terminal(id: u64) -> EntityId {
        EntityId::from(id)
    }

    /// Switch every tile on; tile `n` has the terminal `n + 1`.
    fn switch_all_on(tiles: &mut Tiles, ids: &[TileId]) {
        for (n, id) in ids.iter().enumerate() {
            tiles.set_receiver(*id, terminal(n as u64 + 1), true);
        }
    }

    #[test]
    fn the_first_open_tiles_up_to_sixteen_and_later_ones_keep_the_layout() {
        let (mut tiles, ids) = opened(20);
        assert_eq!(tiles.all(), ids[..16]);
        assert_eq!(tiles.active(), Some(ids[0]));
        assert!(!tiles.add(ids[16], ids[0]), "it is full");

        tiles.close(ids[3]);
        tiles.open(&ids, Some(ids[5]));
        assert_eq!(tiles.all().len(), 15);
        assert_eq!(tiles.active(), Some(ids[5]));
        // One that has no tile does not take the keys.
        tiles.open(&ids, Some(ids[19]));
        assert_eq!(tiles.active(), Some(ids[5]));
    }

    #[test]
    fn the_last_tile_closing_empties_the_grid_and_it_can_be_opened_again() {
        let (mut tiles, ids) = opened(2);
        tiles.retain(|tile| tile == ids[1]);
        assert_eq!(tiles.active(), Some(ids[1]));
        tiles.retain(|_| false);
        assert!(tiles.is_empty() && tiles.active().is_none());
        tiles.open(&ids, None);
        assert_eq!(tiles.all(), ids);
    }

    #[test]
    fn nothing_joins_the_typing_by_itself() {
        let (mut tiles, ids) = opened(2);
        switch_all_on(&mut tiles, &ids);
        let new = TileId::next();
        assert!(tiles.add(new, ids[0]));
        assert!(!tiles.is_receiver(new, terminal(3)));
        // The same tile with the terminal of a new connection.
        assert!(!tiles.is_receiver(ids[1], terminal(9)));
        tiles.keep_receivers(|tile, view| tile != ids[1] || view == terminal(9));
        assert!(!tiles.is_receiver(ids[1], terminal(2)));
        assert!(tiles.is_receiver(ids[0], terminal(1)));
    }

    #[test]
    fn maximizing_leaving_and_stopping_end_the_typing() {
        let (mut tiles, ids) = opened(3);
        for end in [
            (|tiles, id| tiles.toggle_maximized(id)) as fn(&mut Tiles, TileId),
            |tiles, _| tiles.hide(),
            |tiles, _| tiles.stop_typing(),
        ] {
            switch_all_on(&mut tiles, &ids);
            assert!(tiles.has_receivers());
            end(&mut tiles, ids[1]);
            assert!(!tiles.has_receivers());
            tiles.hide();
        }
        tiles.toggle_maximized(ids[1]);
        assert_eq!(tiles.shown().len(), 1);
        switch_all_on(&mut tiles, &ids);
        assert!(!tiles.has_receivers(), "the others are out of sight");
        tiles.toggle_maximized(ids[1]);
        assert_eq!(tiles.shown().len(), 3);
    }

    #[test]
    fn a_tile_out_of_sight_is_shown_if_there_is_room() {
        let (mut tiles, ids) = opened(17);
        assert!(!tiles.show(ids[16]), "it is full");
        assert_eq!(tiles.active(), Some(ids[0]));
        tiles.close(ids[3]);
        assert!(tiles.show(ids[16]));
        assert_eq!(tiles.active(), Some(ids[16]));

        // Behind another tile that fills the grid.
        tiles.toggle_maximized(ids[0]);
        assert!(tiles.show(ids[1]));
        assert_eq!(tiles.active(), Some(ids[1]));
        assert_eq!(tiles.shown().len(), 16);
    }

    #[test]
    fn a_closing_tile_does_not_hand_the_keys_to_the_group() {
        let (mut tiles, ids) = opened(3);
        switch_all_on(&mut tiles, &ids[1..]);
        assert_eq!(tiles.active(), Some(ids[0]));
        // The keys went to this tile alone. Its shell ends, and one of the group is next.
        tiles.close(ids[0]);
        assert!(!tiles.has_receivers());

        // One of the group closes: the rest goes on.
        let (mut tiles, ids) = opened(3);
        switch_all_on(&mut tiles, &ids);
        tiles.close(ids[0]);
        assert!(tiles.is_receiver(ids[1], terminal(2)));
        // Another one closes that does not have the keys.
        tiles.close(ids[2]);
        assert!(tiles.is_receiver(ids[1], terminal(2)));
    }

    #[test]
    fn the_keys_move_between_tiles_but_not_under_a_maximized_one() {
        let (mut tiles, ids) = opened(4);
        tiles.activate_neighbour(Direction::Right);
        assert_eq!(tiles.active(), Some(ids[1]));
        tiles.activate_neighbour(Direction::Right);
        assert_eq!(tiles.active(), Some(ids[1]), "the edge");
        tiles.toggle_maximized(ids[1]);
        tiles.activate_neighbour(Direction::Down);
        assert_eq!(tiles.active(), Some(ids[1]));
        // Its terminal ends: the others are back.
        tiles.close(ids[1]);
        assert_eq!(tiles.shown().len(), 3);
    }
}
