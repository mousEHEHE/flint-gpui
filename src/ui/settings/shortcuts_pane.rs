//! The Shortcuts section of Settings: every command a shortcut can run, and
//! its chord. Click a chord, then press the new keys.

use gpui::prelude::*;
use gpui::{div, Context, Entity, Keystroke, ScrollHandle, Subscription, Window};
use gpui_component::{
    h_flex,
    input::{InputEvent, InputState},
    v_flex, Disableable as _,
};

use crate::i18n::tr;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::keymap::{self, Clash, Command, Group, COMMANDS};
use crate::ui::rems_from_px;
use crate::{key, trf};

use super::common::findable;
use crate::ui::controls::{self, TabStop as _, TrPlaceholder as _};

/// A recorded chord that is already taken, waiting for Replace or Cancel.
struct Conflict {
    id: &'static str,
    clash: Clash,
    chord: String,
}

pub struct ShortcutsPane {
    search: Entity<InputState>,
    /// The command whose chord the next key press sets.
    recording: Option<&'static str>,
    conflict: Option<Conflict>,
    page_scroll: ScrollHandle,
    _keystrokes: Subscription,
}

impl ShortcutsPane {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).tr_placeholder(key!("Filter shortcuts"), window, cx)
        });
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::Focus => this.stop_recording(cx),
            _ => {}
        })
        .detach();

        // Interceptors run before gpui matches key bindings, so no shortcut
        // fires while a new one is recorded.
        let pane = cx.weak_entity();
        let keystrokes = cx.intercept_keystrokes(move |event, _, cx| {
            let is_taken = pane
                .update(cx, |this, cx| this.record(&event.keystroke, cx))
                .unwrap_or(false);
            if is_taken {
                cx.stop_propagation();
            }
        });

        Self {
            search,
            recording: None,
            conflict: None,
            page_scroll: ScrollHandle::new(),
            _keystrokes: keystrokes,
        }
    }

    /// The settings search opens the page at one command, which the filter must not hide.
    pub(super) fn show_found(
        &mut self,
        page_scroll: ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.page_scroll = page_scroll;
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    /// Called when the page is left: the key interceptor is app-wide.
    pub fn stop_recording(&mut self, cx: &mut Context<Self>) {
        self.recording = None;
        self.conflict = None;
        cx.notify();
    }

    /// Escape cancels, Backspace or Delete removes the shortcut, and a chord
    /// sets it. Every key press is swallowed while recording.
    fn record(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.recording else {
            return false;
        };
        let is_plain = !keystroke.modifiers.modified();
        match keystroke.key.as_str() {
            "escape" if is_plain => self.recording = None,
            "backspace" | "delete" if is_plain => {
                self.recording = None;
                keymap::set_chord(id, None, cx);
            }
            _ => {
                let Some(chord) = keymap::recorded_chord(keystroke) else {
                    return true;
                };
                self.recording = None;
                match keymap::conflict(id, &chord, cx) {
                    Some(clash) => self.conflict = Some(Conflict { id, clash, chord }),
                    None => keymap::set_chord(id, Some(chord), cx),
                }
            }
        }
        cx.notify();
        true
    }

    fn toggle_recording(&mut self, id: &'static str, cx: &mut Context<Self>) {
        self.conflict = None;
        self.recording = if self.recording == Some(id) {
            None
        } else {
            Some(id)
        };
        cx.notify();
    }

    fn replace(&mut self, cx: &mut Context<Self>) {
        if let Some(Conflict {
            id,
            clash: Clash::Commands(others),
            chord,
        }) = self.conflict.take()
        {
            keymap::replace_chord(id, &others, chord, cx);
        }
        cx.notify();
    }

    fn reset(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        self.recording = None;
        self.conflict = None;
        keymap::reset(id, cx);
        cx.notify();
    }

    fn ask_to_reset_all(window: &mut Window, cx: &mut Context<Self>) {
        let question = Question {
            title: tr("Reset all shortcuts?").into(),
            message: tr("Every shortcut you changed goes back to its default.").into(),
            preview: None,
            confirm_label: tr("Reset").into(),
            is_danger: true,
        };
        let this = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |_, cx| {
            this.update(cx, |this, cx| this.reset(None, cx)).ok();
        });
    }

    fn render_group(
        &self,
        group: Group,
        commands: Vec<&'static Command>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let rows = commands
            .into_iter()
            .enumerate()
            .map(|(ix, command)| self.render_row(ix, command, cx).into_any_element())
            .collect();
        controls::group(tr(group.label()), rows).into_any_element()
    }

    fn render_row(
        &self,
        ix: usize,
        command: &'static Command,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = command.id;
        let content = v_flex()
            .min_h(rems_from_px(46.))
            .justify_center()
            .py(rems_from_px(8.))
            .gap(rems_from_px(4.))
            .child(
                h_flex()
                    .gap(rems_from_px(8.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(rems_from_px(13.))
                            .text_color(crate::theme::text())
                            .child(tr(command.label)),
                    )
                    .when(keymap::is_customized(id, cx), |el| {
                        el.child(
                            controls::quiet_button(("shortcut-reset", ix), tr("Reset")).on_click(
                                cx.listener(move |this, _, _, cx| this.reset(Some(id), cx)),
                            ),
                        )
                    })
                    .child(self.render_keys(command, cx)),
            )
            .children(self.row_note(command, cx));
        findable(tr(command.label), content)
    }

    /// The chord as keycaps. The whole group starts the recording.
    fn render_keys(&self, command: &'static Command, cx: &mut Context<Self>) -> impl IntoElement {
        let id = command.id;
        let keys = div()
            .id(gpui::SharedString::from(format!("shortcut-keys-{id}")))
            .tab_stop_ring()
            .flex_none()
            .flex()
            .items_center()
            .gap(rems_from_px(3.))
            .p(rems_from_px(2.))
            .rounded(rems_from_px(crate::theme::control_radius()))
            .cursor_default()
            .hover(|s| s.bg(crate::theme::element_hover()))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_recording(id, cx)));
        if self.recording == Some(id) {
            let accent = crate::theme::accent();
            return keys.child(keycap(tr("Press keys\u{2026}").into(), accent, accent));
        }
        let Some(label) = keymap::label(id, cx) else {
            return keys.child(keycap(
                "\u{2014}".into(),
                crate::theme::text_dim(),
                gpui::transparent_black(),
            ));
        };
        let color = if keymap::is_customized(id, cx) {
            crate::theme::text()
        } else {
            crate::theme::muted_gray()
        };
        keys.children(
            key_caps(&label)
                .into_iter()
                .map(|key| keycap(key, color, gpui::transparent_black())),
        )
    }

    /// What the row says under its label: the recording help, a conflict to
    /// settle, or a warning that the shell loses the key.
    fn row_note(&self, command: &Command, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let note = controls::status_line;
        if self.recording == Some(command.id) {
            let help = tr("Press the new shortcut. Esc cancels, Backspace removes it.");
            return Some(note(help.into(), crate::theme::text_dim()).into_any_element());
        }
        if let Some(conflict) = self.conflict.as_ref().filter(|c| c.id == command.id) {
            return Some(self.render_conflict(conflict, cx).into_any_element());
        }
        keymap::steals_from_terminal(command.id, cx).then(|| {
            let warning = tr("The terminal no longer gets these keys.").to_string();
            note(warning, crate::theme::warning()).into_any_element()
        })
    }

    fn render_conflict(&self, conflict: &Conflict, cx: &mut Context<Self>) -> impl IntoElement {
        let chord = Keystroke::parse(&conflict.chord)
            .map(|keystroke| keymap::format_chord(&keystroke, cfg!(target_os = "macos")))
            .unwrap_or_else(|_| conflict.chord.clone());
        let (text, can_replace) = match &conflict.clash {
            Clash::BuiltIn => (
                trf!("{chord} is used by a built-in key.", chord = chord),
                false,
            ),
            Clash::Commands(others) => {
                let labels: Vec<String> = others
                    .iter()
                    .map(|other| trf!("\u{201C}{name}\u{201D}", name = tr(other.label)))
                    .collect();
                (
                    trf!(
                        "{chord} is used by {commands}.",
                        chord = chord,
                        commands = labels.join(", ")
                    ),
                    true,
                )
            }
        };
        h_flex()
            .gap(rems_from_px(8.))
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(controls::status_line(text, crate::theme::warning())),
            )
            .child(
                controls::quiet_button("shortcut-conflict-cancel", tr("Cancel")).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.conflict = None;
                        cx.notify();
                    }),
                ),
            )
            .when(can_replace, |el| {
                el.child(
                    controls::primary_button("shortcut-conflict-replace", tr("Replace"))
                        .on_click(cx.listener(|this, _, _, cx| this.replace(cx))),
                )
            })
    }
}

fn keycap(text: gpui::SharedString, color: gpui::Hsla, border: gpui::Hsla) -> gpui::Div {
    div()
        .h(rems_from_px(20.))
        .min_w(rems_from_px(20.))
        .px(rems_from_px(5.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px(4.))
        .border_1()
        .border_color(border)
        .bg(crate::theme::element())
        .text_size(rems_from_px(12.))
        .text_color(color)
        .child(text)
}

/// "\u{2325}\u{2318}=" on macOS or "Ctrl+Shift+D" elsewhere, one entry per key.
fn key_caps(label: &str) -> Vec<gpui::SharedString> {
    if cfg!(target_os = "macos") {
        let symbols = "\u{2303}\u{2325}\u{21E7}\u{2318}";
        let split = label
            .char_indices()
            .find(|(_, c)| !symbols.contains(*c))
            .map_or(label.len(), |(ix, _)| ix);
        let (modifiers, key) = label.split_at(split);
        let mut caps: Vec<_> = modifiers.chars().map(|c| c.to_string().into()).collect();
        if !key.is_empty() {
            caps.push(key.to_string().into());
        }
        return caps;
    }
    // The key itself can be "+", as in "Ctrl++".
    let (rest, is_plus) = match label.strip_suffix('+') {
        Some(rest) => (rest, true),
        None => (label, false),
    };
    let mut caps: Vec<gpui::SharedString> = rest
        .split('+')
        .filter(|part| !part.is_empty())
        .map(|part| part.to_string().into())
        .collect();
    if is_plus {
        caps.push("+".into());
    }
    caps
}

fn matches_query(command: &Command, query: &str, cx: &gpui::App) -> bool {
    if query.is_empty() {
        return true;
    }
    let keys = keymap::label(command.id, cx).unwrap_or_default();
    [command.label, tr(command.label), &keys]
        .iter()
        .any(|text| text.to_lowercase().contains(query))
}

impl Render for ShortcutsPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let title_row = controls::title_row(controls::page_title(tr("Shortcuts")))
            .child(controls::filter_field(&self.search, window, cx))
            .child(
                controls::quiet_button("shortcuts-reset-all", tr("Reset all"))
                    .disabled(!keymap::has_customized(cx))
                    .on_click(cx.listener(|_, _, window, cx| Self::ask_to_reset_all(window, cx))),
            );

        let groups: Vec<_> = Group::ALL
            .into_iter()
            .filter_map(|group| {
                let commands: Vec<&'static Command> = COMMANDS
                    .iter()
                    .filter(|command| command.group == group && matches_query(command, &query, cx))
                    .collect();
                (!commands.is_empty()).then(|| self.render_group(group, commands, cx))
            })
            .collect();

        let nothing = groups.is_empty().then(|| {
            let text = controls::list_empty(tr("No shortcuts match"));
            controls::group("", vec![text.into_any_element()])
        });
        let content = v_flex().children(nothing);
        controls::page("shortcuts-page", title_row, content.children(groups))
            .track_scroll(&self.page_scroll)
    }
}
