//! How hard a new master password is to guess, shown under its field.

use gpui::prelude::*;
use gpui::{div, relative, App, Div};
use gpui_component::{h_flex, v_flex, ActiveTheme as _};

use crate::i18n::tr;
use crate::ui::{lock_screen, rems_from_px};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Strength {
    Weak,
    Fair,
    Strong,
}

const FAIR_POINTS: f32 = 10.;
const STRONG_POINTS: f32 = 13.;

/// About one point per character. `None` for an empty password.
// shortcut: knows no common passwords or keyboard rows, add a word list if weak ones pass as fair
fn password_strength(password: &str) -> Option<Strength> {
    if password.is_empty() {
        return None;
    }
    let mut points = 0.;
    let mut previous = None;
    for character in password.chars() {
        points += character_points(character, previous);
        previous = Some(character);
    }
    let words = password
        .split(|character: char| !character.is_alphabetic())
        .filter(|word| word.chars().count() >= 3)
        .count();
    points += words.saturating_sub(1) as f32;

    Some(if points >= STRONG_POINTS {
        Strength::Strong
    } else if points >= FAIR_POINTS {
        Strength::Fair
    } else {
        Strength::Weak
    })
}

fn character_points(character: char, previous: Option<char>) -> f32 {
    // The same character again, or the next one of "abc" or "321".
    let is_predictable =
        previous.is_some_and(|previous| (previous as u32).abs_diff(character as u32) <= 1);
    if is_predictable || character.is_whitespace() {
        0.
    } else if character.is_alphabetic() {
        1.
    } else if character.is_numeric() {
        0.5
    } else {
        2.
    }
}

/// Keeps its height while the password is empty, so the form never jumps.
/// Never red: that is for errors, and every password is accepted.
pub fn strength_meter(password: &str, cx: &App) -> Div {
    let theme = cx.theme();
    let meter = v_flex()
        .h(rems_from_px(21.))
        .my(rems_from_px(-3.))
        .gap(rems_from_px(2.));
    let Some(strength) = password_strength(password) else {
        return meter.child(lock_screen::note(
            tr("Any password works. A few random words are best."),
            crate::theme::muted_gray(),
        ));
    };
    let (word, color, filled) = match strength {
        Strength::Weak => (tr("Weak"), theme.warning, 1. / 3.),
        Strength::Fair => (tr("Fair"), theme.warning, 2. / 3.),
        Strength::Strong => (tr("Strong"), theme.success, 1.),
    };
    let bar = div()
        .flex_none()
        .w_full()
        .h(rems_from_px(3.))
        .rounded_full()
        .bg(crate::theme::text_dim().opacity(0.25))
        .child(div().h_full().w(relative(filled)).rounded_full().bg(color));
    let hint = lock_screen::note(
        tr("Just a hint, any password works."),
        crate::theme::muted_gray(),
    );
    meter.child(bar).child(
        h_flex()
            .justify_between()
            .child(lock_screen::note(word, color))
            .child(hint),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_counts_and_easy_patterns_do_not() {
        assert_eq!(password_strength(""), None);
        for weak in ["1", "aaaaaaaaaaaa", "12345678", "password1", "Summer2024!"] {
            assert_eq!(password_strength(weak), Some(Strength::Weak), "{weak}");
        }
        assert_eq!(password_strength("correct horse"), Some(Strength::Fair));
        for strong in ["correct horse battery staple", "T7#kq9!Lm2$xWz8&"] {
            assert_eq!(
                password_strength(strong),
                Some(Strength::Strong),
                "{strong}"
            );
        }
    }
}
