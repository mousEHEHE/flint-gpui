//! Cmd+F search bar for the terminal.
//!
//! The bar sits over the top-right corner of the terminal. Typing highlights
//! every hit on the visible rows; Enter / Shift+Enter walk all hits in the whole
//! scrollback and scroll them into view. The matching itself happens in the shell
//! worker, which owns the terminal buffer: see [`flint_core::term_emulator`].

use flint_core::term_emulator::BadPattern;
use gpui::prelude::*;
use gpui::{actions, div, AnyElement, App, Context, Entity, Focusable as _, KeyBinding, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _,
};

use crate::i18n::tr;
use crate::preferences::Preferences;
use crate::theme as flint_theme;
use crate::ui::controls::TrPlaceholder as _;
use crate::ui::rems_from_px;
use crate::ui::terminal_view::TerminalView;
use crate::{key, trf};

actions!(
    terminal_search,
    [ToggleSearch, SearchNext, SearchPrev, CloseSearch]
);

/// Key context of the bar. It lives on the bar itself, not on the terminal, so
/// Enter and Escape only mean "step" and "close" while the field has focus.
const CONTEXT: &str = "TerminalSearch";

pub fn init(cx: &mut App) {
    // The input field binds enter/escape too, but for a single-line input it
    // lets them through, so these still fire and consume them before the
    // terminal's raw key handler can send them to the remote shell.
    cx.bind_keys([
        KeyBinding::new("enter", SearchNext, Some(CONTEXT)),
        KeyBinding::new("shift-enter", SearchPrev, Some(CONTEXT)),
        KeyBinding::new("escape", CloseSearch, Some(CONTEXT)),
    ]);
}

#[derive(Default)]
pub struct SearchState {
    pub is_open: bool,
    input: Option<Entity<InputState>>,
    /// Mirror of the field's text, so read paths don't need `cx` and stale
    /// replies from the worker can be told apart from current ones.
    query: String,
    /// 1-based position of the match the user stepped to; 0 = not stepped yet.
    position: usize,
    /// Matches in the whole buffer. `None` = not counted (yet, or at all,
    /// because the session ended), which must not be shown as "no matches".
    total: Option<Result<usize, BadPattern>>,
    /// The query is a regular expression. Kept while the terminal lives.
    is_regex: bool,
}

impl SearchState {
    /// Whether a reply of the worker still belongs to what is searched now.
    fn is_current(&self, query: &str, is_regex: bool) -> bool {
        self.query == query && self.is_regex == is_regex
    }

    fn has_matches(&self) -> bool {
        matches!(self.total, Some(Ok(total)) if total > 0)
    }

    /// Text on the right of the field: how many hits there are, and which one the
    /// user is on once they start stepping. Stays empty while the count is
    /// unknown, so a session that ended mid-search claims nothing.
    fn status(&self) -> String {
        if self.query.is_empty() {
            return String::new();
        }
        match (self.position, self.total) {
            (_, None) => String::new(),
            (_, Some(Err(BadPattern))) => tr("bad pattern").to_string(),
            (_, Some(Ok(0))) => tr("no matches").to_string(),
            (0, Some(Ok(total))) => trf!("{total} found", total = total),
            (position, Some(Ok(total))) => format!("{position}/{total}"),
        }
    }
}

impl TerminalView {
    pub(crate) fn on_toggle_search(
        &mut self,
        _: &ToggleSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Always open and focus, never close. On macOS the field swallows Cmd+F
        // itself, so a "toggle" would only ever fire with the terminal focused,
        // where closing the bar is not what the user is asking for. Escape
        // closes it.
        self.suggestions.close();
        let input = self.search_input(window, cx);
        input.update(cx, |state, cx| state.focus(window, cx));
        self.search.is_open = true;
        cx.notify();
    }

    pub(crate) fn on_search_next(
        &mut self,
        _: &SearchNext,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_search(true, cx);
    }

    pub(crate) fn on_search_prev(
        &mut self,
        _: &SearchPrev,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_search(false, cx);
    }

    pub(crate) fn on_close_search(
        &mut self,
        _: &CloseSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_search(window, cx);
    }

    fn search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(input) = &self.search.input {
            return input.clone();
        }

        let input = cx
            .new(|cx| InputState::new(window, cx).tr_placeholder(key!("Find\u{2026}"), window, cx));
        cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.set_search_query(input.read(cx).value().to_string(), cx);
            }
        })
        .detach();
        self.search.input = Some(input.clone());
        input
    }

    fn set_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.search.query = query.clone();
        self.search.position = 0;
        // The count keeps its old value until the worker replies: dropping it
        // here would flash a blank counter between the keystroke and the reply,
        // which on a long scrollback is long enough to see.
        if query.is_empty() {
            self.search.total = None;
        }
        cx.notify();

        let shell = self.shell.clone();
        let is_regex = self.search.is_regex;
        cx.spawn(async move |this, cx| {
            let total = shell.set_search(query.clone(), is_regex).await;
            let _ = this.update(cx, |view, cx| {
                // Typing while the worker was counting: the reply belongs to a
                // query that is already gone.
                if !view.search.is_current(&query, is_regex) {
                    return;
                }
                view.search.total = total;
                cx.notify();
            });
        })
        .detach();
    }

    /// Count the matches again after the buffer changed under the search.
    pub(crate) fn recount_search(&mut self, cx: &mut Context<Self>) {
        if self.search.query.is_empty() {
            return;
        }
        self.set_search_query(self.search.query.clone(), cx);
    }

    fn toggle_regex(&mut self, cx: &mut Context<Self>) {
        self.search.is_regex = !self.search.is_regex;
        self.recount_search(cx);
        cx.notify();
    }

    fn step_search(&mut self, forward: bool, cx: &mut Context<Self>) {
        // Nothing to step through, or the session is gone and the buffer can no
        // longer be searched.
        if !self.search.has_matches() {
            return;
        }

        let query = self.search.query.clone();
        let is_regex = self.search.is_regex;
        let shell = self.shell.clone();
        cx.spawn(async move |this, cx| {
            let progress = shell.step_search(forward).await;
            let _ = this.update(cx, |view, cx| {
                // Counting the whole scrollback takes a moment; by now the user
                // may have typed on, and these numbers belong to the old query.
                // A step into a bad pattern must not turn it into "no matches".
                if !view.search.is_current(&query, is_regex)
                    || matches!(view.search.total, Some(Err(_)))
                {
                    return;
                }
                let Some((position, total)) = progress else {
                    return;
                };
                view.search.position = position;
                view.search.total = Some(Ok(total));
                cx.notify();
            });
        })
        .detach();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.is_open = false;
        self.search.query.clear();
        self.search.position = 0;
        self.search.total = None;
        if let Some(input) = self.search.input.clone() {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }

        let shell = self.shell.clone();
        cx.spawn(async move |_, _| {
            shell.set_search(String::new(), false).await;
        })
        .detach();

        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn render_regex_toggle(&self, cx: &mut Context<Self>) -> Button {
        let is_on = self.search.is_regex;
        Button::new("search-regex")
            .ghost()
            .small()
            .size(rems_from_px(24.))
            .px_0()
            .selected(is_on)
            .toggled(is_on)
            .text_color(if is_on {
                cx.theme().foreground
            } else {
                flint_theme::text_dim()
            })
            .when(is_on, |button| button.bg(flint_theme::row_selected()))
            .child(".*")
            .tooltip(tr("Regular expression"))
            .on_click(cx.listener(|this, _, _window, cx| this.toggle_regex(cx)))
    }

    pub(crate) fn render_search_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.search.is_open {
            return None;
        }
        let input = self.search.input.as_ref()?;

        // Clicking the terminal (or switching tabs) takes focus away while the
        // bar stays open. Drop the focus ring there, or the bar keeps claiming
        // keys it no longer receives.
        let border = if input.read(cx).focus_handle(cx).is_focused(window) {
            flint_theme::accent()
        } else {
            flint_theme::float_border()
        };

        Some(
            h_flex()
                .key_context(CONTEXT)
                .on_action(cx.listener(Self::on_search_next))
                .on_action(cx.listener(Self::on_search_prev))
                .on_action(cx.listener(Self::on_close_search))
                .occlude()
                .absolute()
                .top(rems_from_px(8.))
                // Clear of the scrollbar's grab band on the right edge, or the
                // bar's hitbox would swallow clicks meant for the thumb.
                .right(rems_from_px(20. + Preferences::terminal_padding(cx)))
                .w(rems_from_px(320.))
                .h(rems_from_px(36.))
                .items_center()
                .gap(rems_from_px(4.))
                .pl(rems_from_px(10.))
                .pr(rems_from_px(4.))
                .map(crate::ui::float_chrome)
                .border_color(border)
                .child(
                    Icon::new(IconName::Search)
                        .size(rems_from_px(13.))
                        .text_color(flint_theme::text_dim()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(input).small().appearance(false)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(rems_from_px(12.))
                        .text_color(flint_theme::text_dim())
                        .child(self.search.status()),
                )
                .child(self.render_regex_toggle(cx))
                .child(
                    Button::new("search-prev")
                        .ghost()
                        .icon(IconName::ChevronUp)
                        .small()
                        .size(rems_from_px(24.))
                        .tooltip(tr("Previous match"))
                        .on_click(cx.listener(|this, _, _window, cx| this.step_search(false, cx))),
                )
                .child(
                    Button::new("search-next")
                        .ghost()
                        .icon(IconName::ChevronDown)
                        .small()
                        .size(rems_from_px(24.))
                        .tooltip(tr("Next match"))
                        .on_click(cx.listener(|this, _, _window, cx| this.step_search(true, cx))),
                )
                .child(
                    Button::new("search-close")
                        .ghost()
                        .icon(IconName::Close)
                        .small()
                        .size(rems_from_px(24.))
                        .tooltip(tr("Close"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_for_another_query_or_mode_is_stale() {
        let mut search = SearchState {
            query: "a.c".into(),
            ..SearchState::default()
        };
        assert!(search.is_current("a.c", false));
        assert!(!search.is_current("a.", false));
        assert!(!search.is_current("a.c", true));
        search.is_regex = true;
        assert!(!search.is_current("a.c", false));
        assert!(search.is_current("a.c", true));
    }

    #[test]
    fn a_bad_pattern_is_not_shown_as_no_matches() {
        let search = |total, position| SearchState {
            query: "a(".into(),
            total,
            position,
            ..SearchState::default()
        };
        let bad = search(Some(Err(BadPattern)), 0);
        assert_eq!(bad.status(), "bad pattern");
        assert!(!bad.has_matches());
        let none = search(Some(Ok(0)), 0);
        assert_eq!(none.status(), "no matches");
        assert!(!none.has_matches());
        assert_eq!(search(None, 0).status(), "");
        assert_eq!(search(Some(Ok(3)), 2).status(), "2/3");
        assert!(search(Some(Ok(3)), 0).has_matches());
    }
}
