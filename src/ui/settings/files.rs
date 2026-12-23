use gpui::prelude::*;
use gpui::{div, App, Context, Entity, Window};
use gpui_component::{input::InputState, v_flex};

use crate::preferences::Preferences;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::rems_from_px;

use super::common::{is_modified, reset_to_default, row, with_reset};
use super::view::SettingsView;
use crate::ui::controls::{self, group};

impl SettingsView {
    pub(super) fn render_files(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let reset = render_reset_all(self.editor_command.clone(), cx);
        v_flex()
            .child(group("Editing remote files", self.render_editor_rows(cx)))
            .child(group("", vec![reset.into_any_element()]))
    }

    fn render_editor_rows(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let current = Preferences::editor_command(cx);
        let presets = ["vim", "vi", "nvim", "nano"];
        let preset = presets.into_iter().find(|preset| *preset == current);
        let view = cx.entity().downgrade();
        let input = self.editor_command.clone();
        let preset_control = controls::segmented(
            "terminal-editor",
            presets.into_iter().map(|p| (p, p.into())).collect(),
            preset,
            move |preset, window, cx| {
                view.update(cx, |this, cx| {
                    this.editor_command
                        .update(cx, |input, cx| input.set_value(preset, window, cx));
                })
                .ok();
                Preferences::update(cx, |prefs| prefs.editor_command = preset.to_string());
            },
        );

        vec![
            row(
                "Editor command",
                Some(
                    "Runs on the host in a new terminal tab, from the right-click menu of a \
                     file. {path} marks where the file goes, as in sudoedit {path}. Without \
                     it the file goes at the end."
                        .into(),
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
            )
            .into_any_element(),
            row("Common editors", None, preset_control).into_any_element(),
            row(
                "Open files in this editor on double-click and Enter",
                Some(
                    "Images, archives and other binary files still open on this computer. \
                     Open and Open With stay in the right-click menu."
                        .into(),
                ),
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

fn render_reset_all(editor_input: Entity<InputState>, cx: &App) -> gpui::Div {
    let button = controls::danger_button("files-reset-all", "Reset all", true, cx).on_click(
        move |_, window, cx| {
            let editor_input = editor_input.clone();
            let question = Question {
                title: "Reset all file settings?".into(),
                message: "The editor settings go back to their defaults.".into(),
                preview: None,
                confirm_label: "Reset".into(),
                is_danger: true,
            };
            confirm_dialog::ask(question, window, cx, move |window, cx| {
                reset_files(&editor_input, window, cx)
            });
        },
    );
    row("Reset all file settings", None, button)
}

fn reset_files(editor_input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    reset_to_default(cx, |p, d| {
        p.editor_command = d.editor_command;
        p.is_editor_default_open = d.is_editor_default_open;
    });
    let command = Preferences::editor_command(cx);
    editor_input.update(cx, |input, cx| input.set_value(command, window, cx));
}
