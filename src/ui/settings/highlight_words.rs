//! The words coloured in the terminal, a row of Settings > Terminal.

use flint_core::highlight::{HighlightColor, HighlightRule, MAX_RULES};
use gpui::prelude::*;
use gpui::{div, Context, Entity, Window};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{h_flex, tooltip::Tooltip, v_flex, Disableable as _, Icon, IconName};

use super::common::findable;
use super::view::SettingsView;
use crate::i18n::tr;
use crate::key;
use crate::preferences::Preferences;
use crate::ui::controls::{self, Choice, TrPlaceholder as _};
use crate::ui::rems_from_px;
use crate::ui::server_session::capitalize_first;

pub(super) struct HighlightRow {
    input: Entity<InputState>,
    /// What is saved. Its pattern is empty until a good one is typed.
    rule: HighlightRule,
    is_bad: bool,
}

fn saved_rules(rows: &[HighlightRow]) -> impl Iterator<Item = &HighlightRule> {
    rows.iter()
        .map(|row| &row.rule)
        .filter(|rule| !rule.pattern.is_empty())
}

fn common_rules() -> Vec<HighlightRule> {
    [
        (r"\b(error|failed|fatal|denied)\b", HighlightColor::Red),
        (r"\b(warn|warning|warnings)\b", HighlightColor::Yellow),
        (r"\b(ok|success|done)\b", HighlightColor::Green),
    ]
    .map(|(pattern, color)| HighlightRule {
        pattern: pattern.into(),
        color,
    })
    .into()
}

fn color_name(color: HighlightColor) -> &'static str {
    match color {
        HighlightColor::Red => tr("Red"),
        HighlightColor::Yellow => tr("Yellow"),
        HighlightColor::Green => tr("Green"),
        HighlightColor::Blue => tr("Blue"),
        HighlightColor::Magenta => tr("Magenta"),
        HighlightColor::Cyan => tr("Cyan"),
    }
}

impl SettingsView {
    pub(super) fn render_highlight_words(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        self.sync_highlight_rows(window, cx);
        let label = tr("Highlight words");
        let rules: Vec<_> = (0..self.highlight_rows.len())
            .map(|ix| self.render_highlight_rule(ix, cx))
            .collect();
        let add = controls::quiet_button("highlight-add", tr("Add"))
            .disabled(rules.len() >= MAX_RULES)
            .on_click(cx.listener(|this, _, window, cx| this.add_highlight_row(window, cx)));
        let add_common = rules.is_empty().then(|| {
            controls::quiet_button("highlight-add-common", tr("Add common words")).on_click(
                |_, _, cx| {
                    Preferences::update(cx, |prefs| prefs.terminal_highlights = common_rules())
                },
            )
        });
        let description = controls::description_text(tr(
            "Gives words a color in the terminal. Regular expressions work too.",
        ));
        let content = controls::block(
            v_flex()
                .child(controls::row_label(label))
                .child(description),
        )
        .children(rules)
        .child(
            h_flex()
                .flex_wrap()
                .gap(rems_from_px(8.))
                .child(add)
                .children(add_common),
        );
        findable(label, content)
    }

    fn render_highlight_rule(&self, ix: usize, cx: &mut Context<Self>) -> gpui::Div {
        let row = &self.highlight_rows[ix];
        let view = cx.weak_entity();
        let colors = HighlightColor::ALL
            .into_iter()
            .map(|color| {
                let view = view.clone();
                Choice::new(color_name(color), color == row.rule.color, move |_, cx| {
                    view.update(cx, |this, cx| this.set_highlight_color(ix, color, cx))
                        .ok();
                })
            })
            .collect();
        let remove = controls::icon_button(
            ("highlight-remove", ix),
            Icon::new(IconName::Close),
            false,
            cx,
        )
        // The icon, not the edge of its button, ends the row.
        .relative()
        .left(rems_from_px(7.))
        .tooltip(|window, cx| Tooltip::new(tr("Remove")).build(window, cx))
        .on_click(
            cx.listener(move |this, _, window, cx| this.remove_highlight_row(ix, window, cx)),
        );
        let field = controls::text_field(&row.input).font_family(crate::theme::mono_font());
        v_flex()
            .gap(rems_from_px(4.))
            .child(
                h_flex()
                    .gap(rems_from_px(8.))
                    .child(div().flex_1().min_w_0().child(field))
                    .child(
                        h_flex()
                            .flex_none()
                            // As wide as the longest name, so the fields end in one line.
                            .min_w(rems_from_px(104.))
                            .justify_end()
                            .child(self.dropdown(format!("highlight-color-{ix}"), colors, cx)),
                    )
                    .child(remove),
            )
            .children(
                row.is_bad
                    .then(|| controls::error_text(capitalize_first(tr("bad pattern")), cx)),
            )
    }

    /// Takes over rules that changed elsewhere: a reset, an import, another device.
    fn sync_highlight_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = Preferences::terminal_highlights(cx).to_vec();
        if saved_rules(&self.highlight_rows).eq(&saved) {
            return;
        }
        self.highlight_rows = saved
            .into_iter()
            .map(|rule| Self::new_highlight_row(rule, window, cx))
            .collect();
    }

    fn new_highlight_row(
        rule: HighlightRule,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> HighlightRow {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .tr_placeholder(key!("Word or pattern"), window, cx)
                .default_value(rule.pattern.clone())
        });
        cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.note_highlight_typed(&input, cx);
            }
        })
        .detach();
        HighlightRow {
            input,
            is_bad: !rule.pattern.is_empty() && rule.compile().is_err(),
            rule,
        }
    }

    fn note_highlight_typed(&mut self, input: &Entity<InputState>, cx: &mut Context<Self>) {
        let Some(row) = self
            .highlight_rows
            .iter_mut()
            .find(|row| row.input == *input)
        else {
            return;
        };
        let typed = HighlightRule {
            pattern: input.read(cx).value().to_string(),
            color: row.rule.color,
        };
        row.is_bad = !typed.pattern.is_empty() && typed.compile().is_err();
        if row.is_bad {
            cx.notify();
            return;
        }
        row.rule = typed;
        self.save_highlights(cx);
    }

    fn save_highlights(&self, cx: &mut Context<Self>) {
        let rules = saved_rules(&self.highlight_rows).cloned().collect();
        Preferences::update(cx, |prefs| prefs.terminal_highlights = rules);
        cx.notify();
    }

    fn add_highlight_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rule = HighlightRule {
            pattern: String::new(),
            color: HighlightColor::Red,
        };
        let row = Self::new_highlight_row(rule, window, cx);
        row.input.update(cx, |input, cx| input.focus(window, cx));
        self.highlight_rows.push(row);
        cx.notify();
    }

    fn set_highlight_color(&mut self, ix: usize, color: HighlightColor, cx: &mut Context<Self>) {
        if let Some(row) = self.highlight_rows.get_mut(ix) {
            row.rule.color = color;
            self.save_highlights(cx);
        }
    }

    fn remove_highlight_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.highlight_rows.len() {
            return;
        }
        self.highlight_rows.remove(ix);
        // The focused button is gone, and Tab and Escape need a place to go on from.
        match self.highlight_rows.get(ix).or(self.highlight_rows.last()) {
            Some(row) => row.input.update(cx, |input, cx| input.focus(window, cx)),
            None => self.focus_handle.focus(window, cx),
        }
        self.save_highlights(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flint_core::highlight::Highlighter;
    use flint_core::term_emulator::TermEmulator;

    #[test]
    fn the_common_words_compile_and_match_whole_words() {
        let highlighter = Highlighter::new(&common_rules());
        let colors = |line: &str| {
            let mut emulator = TermEmulator::new(1, 80);
            emulator.advance(line.as_bytes());
            let ranges = highlighter.ranges(&emulator.snapshot());
            ranges.into_iter().map(|r| r.color).collect::<Vec<_>>()
        };
        use HighlightColor::*;
        assert_eq!(colors("Error: denied"), [Red, Red]);
        assert_eq!(colors("WARNING: ok"), [Yellow, Green]);
        assert!(colors("tokens abandoned").is_empty());
    }
}
