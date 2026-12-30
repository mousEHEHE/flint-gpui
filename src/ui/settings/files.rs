use gpui::prelude::*;
use gpui::{div, App, Context, Entity, Window};
use gpui_component::{input::InputState, v_flex};

use crate::i18n::tr;
use crate::preferences::Preferences;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::rems_from_px;

use super::common::{findable, is_modified, reset_to_default, row, wide_row, with_reset};
use super::view::SettingsView;
use crate::ui::controls::{self, group, Choice};

impl SettingsView {
    pub(super) fn render_files(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let reset = render_reset_all(self.editor_command.clone(), cx);
        v_flex()
            .child(group(tr("Server tabs"), vec![render_shown_on_open(cx)]))
            .child(group(
                tr("Editing remote files"),
                self.render_editor_rows(cx),
            ))
            .child(group("", vec![reset.into_any_element()]))
    }

    fn render_editor_rows(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let current = Preferences::editor_command(cx);
        let presets = ["vim", "vi", "nvim", "nano"];
        let input = self.editor_command.clone();
        let mut choices: Vec<Choice> = presets
            .into_iter()
            .map(|preset| {
                let input = input.clone();
                Choice::new(preset, preset == current, move |window, cx| {
                    input.update(cx, |input, cx| input.set_value(preset, window, cx));
                    Preferences::update(cx, |prefs| prefs.editor_command = preset.to_string());
                })
            })
            .collect();
        if !presets.contains(&current.as_str()) {
            choices.push(Choice::new(current, true, |_, _| {}));
        }
        let preset_control = self.dropdown("terminal-editor", choices, cx);

        vec![
            findable(
                tr("Editor command"),
                wide_row(
                controls::row_label(tr("Editor command")),
                tr(
                    "Runs on the host from a file's right-click menu. The file goes in place of \
                     {path}, or at the end.",
                ),
                with_reset(
                    "terminal-editor-reset",
                    is_modified(cx, |p| p.editor_command.clone()),
                    move |window, cx| {
                        reset_to_default(cx, |p, d| p.editor_command = d.editor_command);
                        let command = Preferences::editor_command(cx);
                        input.update(cx, |input, cx| input.set_value(command, window, cx));
                    },
                    div()
                        .w(rems_from_px(controls::CONTROL_WIDTH))
                        .child(controls::text_field(&self.editor_command)),
                    cx,
                ),
            ))
            .into_any_element(),
            row(tr("Common editors"), None, preset_control).into_any_element(),
            row(
                tr("Open files in this editor on double-click and Enter"),
                Some(tr("Images, archives and other binary files still open on this computer").into()),
                with_reset(
                    "terminal-editor-default-reset",
                    is_modified(cx, |p| p.is_editor_default_open),
                    |_, cx| {
                        reset_to_default(cx, |p, d| {
                            p.is_editor_default_open = d.is_editor_default_open
                        })
                    },
                    controls::switch(
                        "terminal-editor-default",
                        Preferences::is_editor_default_open(cx),
                        |is_default, _, cx| {
                            Preferences::update(cx, |prefs| {
                                prefs.is_editor_default_open = is_default
                            })
                        },
                    ),
                    cx,
                ),
            )
            .into_any_element(),
        ]
    }
}

fn render_shown_on_open(cx: &App) -> gpui::AnyElement {
    row(
        tr("Show files when a server opens"),
        Some(tr("Off: only the terminal opens, and the Files button shows them").into()),
        with_reset(
            "files-on-open-reset",
            is_modified(cx, |p| p.is_files_shown_on_open),
            |_, cx| {
                reset_to_default(cx, |p, d| {
                    p.is_files_shown_on_open = d.is_files_shown_on_open
                })
            },
            controls::switch(
                "files-on-open",
                Preferences::is_files_shown_on_open(cx),
                |is_shown, _, cx| {
                    Preferences::update(cx, |prefs| prefs.is_files_shown_on_open = is_shown)
                },
            ),
            cx,
        ),
    )
    .into_any_element()
}

fn render_reset_all(editor_input: Entity<InputState>, cx: &App) -> gpui::Div {
    let button = controls::danger_button("files-reset-all", tr("Reset all"), true, cx).on_click(
        move |_, window, cx| {
            let editor_input = editor_input.clone();
            let question = Question {
                title: tr("Reset all file settings?").into(),
                message: tr("The settings on this page go back to their defaults.").into(),
                preview: None,
                confirm_label: tr("Reset").into(),
                is_danger: true,
            };
            confirm_dialog::ask(question, window, cx, move |window, cx| {
                reset_files(&editor_input, window, cx)
            });
        },
    );
    row(tr("Reset all file settings"), None, button)
}

fn reset_files(editor_input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    reset_to_default(cx, |p, d| {
        p.editor_command = d.editor_command;
        p.is_editor_default_open = d.is_editor_default_open;
        p.is_files_shown_on_open = d.is_files_shown_on_open;
    });
    let command = Preferences::editor_command(cx);
    editor_input.update(cx, |input, cx| input.set_value(command, window, cx));
}
