//! Typing into several terminals of the grid at once: what is passed on, to which of them,
//! and what the user is told about it. Only the user's own keys, text and pastes come here.

use gpui::{Keystroke, Modifiers};

use crate::i18n::tr;
use crate::trn;
use crate::ui::confirm_dialog::Question;
use crate::ui::grid_layout::TileId;
use crate::ui::terminal_view::paste_preview;

/// What the user typed. Not its bytes: those depend on the modes of each terminal.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Typed {
    Key(Keystroke),
    Text(String),
    Paste(String),
}

impl Typed {
    pub(crate) fn tab(is_shift: bool) -> Self {
        Self::Key(Keystroke {
            key: "tab".to_string(),
            modifiers: Modifiers {
                shift: is_shift,
                ..Modifiers::default()
            },
            key_char: None,
        })
    }
}

/// A tile on screen, as far as typing is concerned.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TypingTile {
    pub(crate) id: TileId,
    /// The user switched it on.
    pub(crate) is_receiver: bool,
    pub(crate) is_asking_password: bool,
}

impl TypingTile {
    fn takes_part(&self) -> bool {
        self.is_receiver && !self.is_asking_password
    }
}

/// The other terminals that get what is typed in `from`. None when `from` is not switched on
/// itself, or asks for a password.
pub(crate) fn others(from: TileId, tiles: &[TypingTile]) -> Vec<TileId> {
    if !tiles
        .iter()
        .any(|tile| tile.id == from && tile.takes_part())
    {
        return Vec::new();
    }
    tiles
        .iter()
        .filter(|tile| tile.id != from && tile.takes_part())
        .map(|tile| tile.id)
        .collect()
}

/// Says where the keys go now. `None` while no tile is switched on.
pub(crate) fn note(active: TileId, tiles: &[TypingTile]) -> Option<String> {
    let receivers = tiles.iter().filter(|tile| tile.is_receiver);
    let marked = receivers.clone().count();
    if marked == 0 {
        return None;
    }
    let waiting = receivers.filter(|tile| tile.is_asking_password).count();
    let active_tile = tiles.iter().find(|tile| tile.id == active);
    Some(match active_tile {
        Some(tile) if tile.takes_part() => {
            let reached = others(active, tiles).len() + 1;
            let typing = trn!(
                reached,
                "Typing into {count} terminal",
                "Typing into {count} terminals"
            );
            if waiting == 0 {
                return Some(typing);
            }
            let left_out = trn!(
                waiting,
                "{count} asks for a password and gets nothing",
                "{count} ask for a password and get nothing"
            );
            format!("{typing}. {left_out}")
        }
        Some(tile) if tile.is_receiver => {
            tr("This terminal asks for a password. Keys go nowhere else").to_string()
        }
        _ => trn!(
            marked,
            "Keys go to this terminal only. {count} other switched on",
            "Keys go to this terminal only. {count} others switched on"
        ),
    })
}

/// Asked before `lines` of a paste run as commands: in `running` of `count` terminals.
pub(crate) fn paste_question(text: &str, count: usize, running: usize) -> Question {
    let lines = text.trim_end_matches(['\r', '\n']).lines().count();
    let (title, message) = if count == 1 {
        (
            tr("Paste several lines?").to_string(),
            trn!(
                lines,
                "The shell will run each of the {count} lines as a command.",
                "The shell will run each of the {count} lines as a command."
            ),
        )
    } else {
        let message = match running == count {
            true => trn!(
                lines,
                "Each of them will run each of the {count} lines as a command.",
                "Each of them will run each of the {count} lines as a command."
            ),
            false => trn!(
                lines,
                "{running} of them will run each of the {count} lines as a command.",
                "{running} of them will run each of the {count} lines as a command.",
                running = running
            ),
        };
        let title = trn!(
            count,
            "Paste into {count} terminal?",
            "Paste into {count} terminals?"
        );
        (title, message)
    };
    Question {
        title: title.into(),
        message: message.into(),
        preview: Some(paste_preview(text).into()),
        confirm_label: tr("Paste").into(),
        is_danger: count > 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(is_receiver: bool, is_asking_password: bool) -> TypingTile {
        TypingTile {
            id: TileId::next(),
            is_receiver,
            is_asking_password,
        }
    }

    #[test]
    fn keys_reach_the_switched_on_tiles_only() {
        let tiles = [
            tile(true, false),
            tile(false, false),
            tile(true, false),
            tile(true, true),
        ];
        let [a, off, b, asking] = tiles.map(|tile| tile.id);
        assert_eq!(others(a, &tiles), [b]);
        assert_eq!(others(b, &tiles), [a]);
        assert!(others(off, &tiles).is_empty(), "it is not switched on");
        assert!(others(asking, &tiles).is_empty(), "a password stays there");
        assert!(others(TileId::next(), &tiles).is_empty(), "not on screen");
    }

    #[test]
    fn the_note_counts_who_gets_the_keys() {
        let mut tiles = [tile(true, false), tile(false, false), tile(true, false)];
        let [a, off, _] = tiles.map(|tile| tile.id);
        assert_eq!(note(a, &tiles).as_deref(), Some("Typing into 2 terminals"));
        assert_eq!(
            note(off, &tiles).as_deref(),
            Some("Keys go to this terminal only. 2 others switched on")
        );
        tiles[2].is_asking_password = true;
        assert_eq!(
            note(a, &tiles).as_deref(),
            Some("Typing into 1 terminal. 1 asks for a password and gets nothing")
        );
        let asking = tiles[2].id;
        assert_eq!(
            note(asking, &tiles).as_deref(),
            Some("This terminal asks for a password. Keys go nowhere else")
        );
        assert_eq!(note(off, &[tiles[1]]), None);
    }

    #[test]
    fn the_paste_question_says_how_many_terminals_get_it() {
        let ask = |count, running| {
            let question = paste_question("a\nb\n", count, running);
            (question.title.to_string(), question.message.to_string())
        };
        assert_eq!(
            ask(1, 1),
            (
                "Paste several lines?".to_string(),
                "The shell will run each of the 2 lines as a command.".to_string()
            )
        );
        let (title, message) = ask(10, 3);
        assert_eq!(title, "Paste into 10 terminals?");
        assert!(message.starts_with("3 of them will run each of the 2 lines"));
        assert!(ask(10, 10).1.starts_with("Each of them"));
    }
}
