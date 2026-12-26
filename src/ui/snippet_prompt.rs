//! The dialog that asks for a snippet's variables before it runs, with a live
//! preview of what will be sent.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{div, App, Context, Entity, Focusable as _, SharedString, Window};
use gpui_component::{
    h_flex,
    input::{InputEvent, InputState},
    v_flex, Disableable as _, WindowExt as _,
};

use crate::i18n::tr;
use crate::preferences::Preferences;
use crate::trf;
use crate::ui::{controls, dialog_chrome, rems_from_px, scaled_px, DIALOG_WIDE};
use flint_core::snippet_variables::{is_usable_value, Piece, Template};

pub struct SnippetQuestion {
    pub template: Template,
    /// The host it will run on.
    pub host: String,
    /// One per variable of the template, in its order.
    pub initial: Vec<String>,
    /// The user started this snippet. A question that comes up by itself
    /// takes no keys: they were meant for the terminal.
    pub is_asked_for: bool,
}

/// What the dialog ended with.
pub enum SnippetAnswer {
    Run {
        script: String,
        values: Vec<(String, String)>,
    },
    Cancelled,
}

type OnAnswer = Rc<dyn Fn(SnippetAnswer, &mut Window, &mut App)>;

struct SnippetPrompt {
    template: Template,
    host: String,
    fields: Vec<(String, Entity<InputState>)>,
    on_answer: OnAnswer,
}

/// `on_answer` may get a `Cancelled` after a `Run`; it means nothing then.
pub fn ask(
    question: SnippetQuestion,
    window: &mut Window,
    cx: &mut App,
    on_answer: impl Fn(SnippetAnswer, &mut Window, &mut App) + 'static,
) {
    let fields: Vec<_> = question
        .template
        .variables
        .iter()
        .zip(question.initial)
        .map(|(variable, value)| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
            (variable.name.clone(), input)
        })
        .collect();
    let first_empty = fields
        .iter()
        .position(|(_, input)| input.read(cx).value().is_empty())
        .unwrap_or(0);
    let first_input = fields.get(first_empty).map(|(_, input)| input.clone());
    let view = cx.new(|cx| {
        for (_, input) in &fields {
            cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
        }
        SnippetPrompt {
            template: question.template,
            host: question.host,
            fields,
            on_answer: Rc::new(on_answer),
        }
    });

    window.open_dialog(cx, move |dialog, _, cx| {
        let (submitted, closed) = (view.clone(), view.clone());
        dialog_chrome(dialog)
            .w(scaled_px(DIALOG_WIDE, cx))
            // Enter ends up here. Outside the fields it was not an answer.
            .on_ok(move |_, window, cx| {
                submitted.read(cx).is_field_focused(window, cx) && run(&submitted, window, cx)
            })
            .on_close(move |_, window, cx| cancel(&closed, window, cx))
            .child(view.clone())
    });
    // After the dialog opened, which takes the focus itself.
    if let Some(input) = first_input.filter(|_| question.is_asked_for) {
        input.update(cx, |input, cx| {
            input.select_all(window, cx);
            input.focus(window, cx);
        });
    }
}

/// Whether the snippet was sent, so the dialog can close.
fn run(view: &Entity<SnippetPrompt>, window: &mut Window, cx: &mut App) -> bool {
    let prompt = view.read(cx);
    if !prompt.can_run(cx) {
        return false;
    }
    let values = prompt.values(cx);
    let script = prompt.template.fill(|name| value_of(&values, name));
    let on_answer = prompt.on_answer.clone();
    on_answer(SnippetAnswer::Run { script, values }, window, cx);
    true
}

fn cancel(view: &Entity<SnippetPrompt>, window: &mut Window, cx: &mut App) {
    let on_answer = view.read(cx).on_answer.clone();
    on_answer(SnippetAnswer::Cancelled, window, cx);
}

fn value_of<'a>(values: &'a [(String, String)], name: &str) -> &'a str {
    values
        .iter()
        .find(|(known, _)| known == name)
        .map(|(_, value)| value.as_str())
        .unwrap_or_default()
}

impl SnippetPrompt {
    fn values(&self, cx: &App) -> Vec<(String, String)> {
        self.fields
            .iter()
            .map(|(name, input)| (name.clone(), input.read(cx).value().to_string()))
            .collect()
    }

    fn can_run(&self, cx: &App) -> bool {
        self.fields
            .iter()
            .all(|(_, input)| is_usable_value(&input.read(cx).value()))
    }

    fn is_field_focused(&self, window: &Window, cx: &App) -> bool {
        self.fields
            .iter()
            .any(|(_, input)| input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// The command as it stands: a value where there is one, else the
    /// variable itself.
    fn render_preview(&self, cx: &App) -> impl IntoElement {
        let values = self.values(cx);
        let parts = self.template.pieces.iter().map(|piece| match piece {
            Piece::Text(text) => (false, text.clone()),
            Piece::Variable { name, source } => match value_of(&values, name) {
                "" => (true, source.clone()),
                value => (true, value.to_string()),
            },
        });
        div()
            .id("snippet-preview")
            .max_h(rems_from_px(220.))
            .overflow_y_scroll()
            .child(controls::group_body(vec![controls::block(script_block(
                parts, cx,
            ))
            .into_any_element()]))
    }
}

impl Render for SnippetPrompt {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let closed = view.clone();
        let quit = controls::quiet_button("snippet-cancel", tr("Cancel")).on_click(
            move |_, window, cx| {
                cancel(&closed, window, cx);
                window.close_dialog(cx);
            },
        );
        let confirm = controls::primary_button("snippet-run", tr("Run"))
            .disabled(!self.can_run(cx))
            .on_click(move |_, window, cx| {
                if run(&view, window, cx) {
                    window.close_dialog(cx);
                }
            });
        let title = match self.fields.is_empty() {
            true => tr("Check the snippet"),
            false => tr("Fill in the snippet"),
        };
        let left_to_shell = (!self.template.left_to_shell.is_empty()).then(|| {
            let forms = self.template.left_to_shell.join(", ");
            let warning = trf!("flint cannot fill in {forms}. If it is empty on the host, the command runs without it.", forms = forms);
            controls::status_line(warning, crate::theme::warning())
        });
        v_flex()
            .gap(rems_from_px(10.))
            .child(controls::dialog_title(title))
            .child(controls::status_line(
                trf!("Runs on {host}.", host = self.host),
                crate::theme::text_dim(),
            ))
            .children(self.fields.iter().map(|(name, input)| {
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(controls::status_line(
                        name.clone(),
                        crate::theme::text_dim(),
                    ))
                    .child(controls::text_field(input))
            }))
            .child(self.render_preview(cx))
            .children(left_to_shell)
            .child(controls::dialog_footer(quit, confirm))
    }
}

/// A script in the terminal's font. The parts marked `true` are variables, or
/// the values that took their place; their plate shows blanks too.
pub fn script_block(parts: impl Iterator<Item = (bool, String)>, cx: &App) -> gpui::Div {
    v_flex()
        .text_size(rems_from_px(13.))
        .line_height(rems_from_px(18.))
        .font_family(Preferences::terminal_font(cx).family())
        .children(split_lines(parts).into_iter().map(|line| {
            h_flex()
                .flex_wrap()
                .items_baseline()
                .min_h(rems_from_px(18.))
                .children(line.into_iter().map(|(is_variable, text)| {
                    let text = SharedString::from(text);
                    match is_variable {
                        true => div()
                            .px(rems_from_px(3.))
                            .rounded(rems_from_px(3.))
                            .bg(crate::theme::element())
                            .text_color(crate::theme::text())
                            .child(text),
                        false => div().text_color(crate::theme::text_editor()).child(text),
                    }
                }))
        }))
}

fn split_lines(parts: impl Iterator<Item = (bool, String)>) -> Vec<Vec<(bool, String)>> {
    let mut lines = vec![Vec::new()];
    for (is_variable, text) in parts {
        for (index, piece) in text.split('\n').enumerate() {
            if index > 0 {
                lines.push(Vec::new());
            }
            if let Some(line) = lines.last_mut().filter(|_| !piece.is_empty()) {
                line.push((is_variable, piece.to_string()));
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_are_split_at_line_ends() {
        let part = |is_variable, text: &str| (is_variable, text.to_string());
        let parts = [part(false, "a\n\nb "), part(true, "X"), part(false, "\n")];
        assert_eq!(
            split_lines(parts.into_iter()),
            [
                vec![part(false, "a")],
                vec![],
                vec![part(false, "b "), part(true, "X")],
                vec![],
            ]
        );
    }
}
