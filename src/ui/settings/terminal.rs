use std::path::Path;

use flint_core::shell_setup::{BASH_COMMAND_MARKS, ZSH_COMMAND_MARKS};
use gpui::prelude::*;
use gpui::{div, Anchor, App, ClipboardItem, Context, Hsla, SharedString, Window};
use gpui_component::{h_flex, v_flex, WindowExt as _};

use crate::core_errors::tr_error;
use crate::i18n::{group_thousands, tr};
use crate::preferences::{
    Preferences, TerminalBell, TerminalCursorShape, TerminalFont, TerminalScheme,
    DEFAULT_TERMINAL_FONT_SIZE, TERMINAL_KEEPALIVE_SECS, TERMINAL_LINE_HEIGHTS, TERMINAL_PADDINGS,
    TERMINAL_SCROLLBACK_LINES,
};
use crate::trf;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::keymap;
use crate::ui::rems_from_px;
use crate::ui::save_output::failed;
use crate::ui::terminal_palette::TerminalColors;

use super::appearance::font_choices;
use super::common::{
    count_set, findable, is_modified, reset_to_default, row, wide_row, with_reset,
};
use super::view::{InstalledTerminalFonts, SettingsView};
use super::SettingsSection;
use crate::ui::controls::{self, group, Choice, ListSelect};

/// One dropdown entry per value; picking one stores it with `set`.
fn choices<T: Copy + PartialEq + 'static>(
    values: &[T],
    current: T,
    label: impl Fn(T) -> String,
    set: fn(&mut Preferences, T),
) -> Vec<Choice> {
    values
        .iter()
        .map(|&value| {
            Choice::new(label(value), value == current, move |_, cx| {
                Preferences::update(cx, |prefs| set(prefs, value))
            })
        })
        .collect()
}

impl SettingsView {
    pub(super) fn render_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        v_flex()
            .child(render_terminal_preview(cx).mt(rems_from_px(34.)))
            .child(group(
                tr("Text"),
                self.render_terminal_text_rows(window, cx),
            ))
            .child(group(tr("Cursor"), self.render_terminal_cursor_rows(cx)))
            .child(group(
                tr("Behavior"),
                self.render_terminal_behavior_rows(cx),
            ))
            .child(group(tr("Typing"), render_terminal_typing(cx)))
            .child(self.render_terminal_advanced(cx))
    }

    fn render_terminal_text_rows(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let font_select = render_terminal_font_select(&mut self.terminal_font_select, window, cx);
        let font_control = with_reset(
            "terminal-font-reset",
            is_modified(cx, |p| p.terminal_font_family.clone()),
            |_, cx| reset_to_default(cx, |p, d| p.terminal_font_family = d.terminal_font_family),
            font_select,
            cx,
        );

        let current_scheme = Preferences::terminal_scheme(cx);
        let scheme_choices = TerminalScheme::ALL
            .into_iter()
            .map(|scheme| {
                Choice::new(scheme.label(), scheme == current_scheme, move |_, cx| {
                    Preferences::update(cx, |prefs| prefs.terminal_scheme = scheme)
                })
            })
            .collect();

        let size_control = with_reset(
            "terminal-font-size-reset",
            Preferences::terminal_font_size(cx) != DEFAULT_TERMINAL_FONT_SIZE,
            |_, cx| Preferences::set_terminal_font_size(DEFAULT_TERMINAL_FONT_SIZE, cx),
            render_terminal_font_size(cx),
            cx,
        );

        vec![
            row(tr("Font"), None, font_control).into_any_element(),
            row(tr("Size"), zoom_hint(cx), size_control).into_any_element(),
            row(
                tr("Colors"),
                None,
                with_reset(
                    "terminal-scheme-reset",
                    is_modified(cx, |p| p.terminal_scheme),
                    |_, cx| reset_to_default(cx, |p, d| p.terminal_scheme = d.terminal_scheme),
                    self.dropdown("terminal-scheme", scheme_choices, cx),
                    cx,
                ),
            )
            .into_any_element(),
            self.render_highlight_words(window, cx).into_any_element(),
        ]
    }

    fn render_terminal_cursor_rows(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        vec![
            row(
                tr("Shape"),
                None,
                with_reset(
                    "terminal-cursor-shape-reset",
                    is_modified(cx, |p| p.terminal_cursor_shape),
                    |_, cx| {
                        reset_to_default(cx, |p, d| {
                            p.terminal_cursor_shape = d.terminal_cursor_shape
                        })
                    },
                    self.dropdown("terminal-cursor-shape", cursor_shape_choices(cx), cx),
                    cx,
                ),
            )
            .into_any_element(),
            row(
                tr("Blinking"),
                None,
                with_reset(
                    "terminal-cursor-blink-reset",
                    is_modified(cx, |p| p.is_terminal_cursor_blinking),
                    |_, cx| {
                        reset_to_default(cx, |p, d| {
                            p.is_terminal_cursor_blinking = d.is_terminal_cursor_blinking
                        })
                    },
                    controls::switch(
                        "terminal-cursor-blink",
                        Preferences::is_terminal_cursor_blinking(cx),
                        |is_on, _, cx| {
                            Preferences::update(cx, |prefs| {
                                prefs.is_terminal_cursor_blinking = is_on
                            })
                        },
                    ),
                    cx,
                ),
            )
            .into_any_element(),
        ]
    }

    fn render_terminal_behavior_rows(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let bell_choices = choices(
            &[TerminalBell::Off, TerminalBell::Visual],
            Preferences::terminal_bell(cx),
            |bell| match bell {
                TerminalBell::Off => tr("Off").to_string(),
                TerminalBell::Visual => tr("Flash").to_string(),
            },
            |prefs, bell| prefs.terminal_bell = bell,
        );
        let mut rows = vec![
            row(
                tr("Bell"),
                Some(
                    tr(
                        "Flash flashes the terminal, and puts a dot on its tab when it is out of \
                 sight.",
                    )
                    .into(),
                ),
                with_reset(
                    "terminal-bell-reset",
                    is_modified(cx, |p| p.terminal_bell),
                    |_, cx| reset_to_default(cx, |p, d| p.terminal_bell = d.terminal_bell),
                    self.dropdown("terminal-bell", bell_choices, cx),
                    cx,
                ),
            )
            .into_any_element(),
            render_command_marks_row(cx).into_any_element(),
            render_command_notice_row(cx).into_any_element(),
            render_recording_row(cx).into_any_element(),
        ];
        if Preferences::is_session_recording(cx) {
            rows.push(render_recording_folder_row(cx).into_any_element());
        }
        rows
    }

    fn render_terminal_advanced(&self, cx: &mut Context<Self>) -> gpui::Div {
        let line_height_choices = choices(
            &TERMINAL_LINE_HEIGHTS,
            Preferences::terminal_line_height(cx),
            |height| format!("{height:.1}"),
            |prefs, height| prefs.terminal_line_height = height,
        );
        let padding_choices = choices(
            &TERMINAL_PADDINGS,
            Preferences::terminal_padding(cx),
            |padding| format!("{padding} px"),
            |prefs, padding| prefs.terminal_padding = padding,
        );

        let scrollback_choices = choices(
            &TERMINAL_SCROLLBACK_LINES,
            Preferences::terminal_scrollback_lines(cx),
            |lines| trf!("{lines} lines", lines = group_thousands(lines)),
            |prefs, lines| prefs.terminal_scrollback_lines = lines,
        );
        let keepalive_choices = choices(
            &TERMINAL_KEEPALIVE_SECS,
            Preferences::terminal_keepalive_secs(cx),
            |secs| match secs {
                0 => tr("Off").to_string(),
                secs => trf!("Every {secs} s", secs = secs),
            },
            |prefs, secs| prefs.terminal_keepalive_secs = secs,
        );
        let mut rows = vec![
            row(
                tr("Line height"),
                None,
                with_reset(
                    "terminal-line-height-reset",
                    is_modified(cx, |p| p.terminal_line_height),
                    |_, cx| {
                        reset_to_default(cx, |p, d| p.terminal_line_height = d.terminal_line_height)
                    },
                    self.dropdown("terminal-line-height", line_height_choices, cx),
                    cx,
                ),
            )
            .into_any_element(),
            row(
                tr("Padding"),
                None,
                with_reset(
                    "terminal-padding-reset",
                    is_modified(cx, |p| p.terminal_padding),
                    |_, cx| reset_to_default(cx, |p, d| p.terminal_padding = d.terminal_padding),
                    self.dropdown("terminal-padding", padding_choices, cx),
                    cx,
                ),
            )
            .into_any_element(),
            row(
                tr("Scrollback"),
                Some(tr("Lines kept per terminal. Applies to new terminals.").into()),
                with_reset(
                    "terminal-scrollback-reset",
                    is_modified(cx, |p| p.terminal_scrollback_lines),
                    |_, cx| {
                        reset_to_default(cx, |p, d| {
                            p.terminal_scrollback_lines = d.terminal_scrollback_lines
                        })
                    },
                    self.dropdown("terminal-scrollback", scrollback_choices, cx),
                    cx,
                ),
            )
            .into_any_element(),
            row(
                tr("Keepalive"),
                Some(
                    tr(
                        "How often flint checks that the server still answers. Applies to new \
                     connections.",
                    )
                    .into(),
                ),
                with_reset(
                    "terminal-keepalive-reset",
                    is_modified(cx, |p| p.terminal_keepalive_secs),
                    |_, cx| {
                        reset_to_default(cx, |p, d| {
                            p.terminal_keepalive_secs = d.terminal_keepalive_secs
                        })
                    },
                    self.dropdown("terminal-keepalive", keepalive_choices, cx),
                    cx,
                ),
            )
            .into_any_element(),
        ];
        if cfg!(target_os = "macos") {
            rows.push(
                row(
                    tr("Use Option as Meta"),
                    Some(
                        tr("Option+key sends Esc+key instead of typing the character your keyboard \
                         layout gives.")
                            .into(),
                    ),
                    with_reset(
                        "terminal-option-meta-reset",
                        is_modified(cx, |p| p.is_option_meta),
                        |_, cx| reset_to_default(cx, |p, d| p.is_option_meta = d.is_option_meta),
                        controls::switch(
                            "terminal-option-meta",
                            Preferences::is_option_meta(cx),
                            |is_meta, _, cx| {
                                Preferences::update(cx, |prefs| prefs.is_option_meta = is_meta)
                            },
                        ),
                        cx,
                    ),
                )
                .into_any_element(),
            );
        }
        let changed = advanced_changes(cx.global::<Preferences>());
        self.advanced_group(
            SettingsSection::Terminal,
            changed,
            rows,
            render_reset_all(cx),
            cx,
        )
    }
}

/// The keys that change the size too, unless the user took one of them away.
fn zoom_hint(cx: &App) -> Option<SharedString> {
    let bigger = keymap::label("terminal.font_bigger", cx)?;
    let smaller = keymap::label("terminal.font_smaller", cx)?;
    Some(
        trf!(
            "{bigger} and {smaller} change it too",
            bigger = bigger,
            smaller = smaller
        )
        .into(),
    )
}

/// How many values under "Advanced" differ from the defaults.
fn advanced_changes(prefs: &Preferences) -> usize {
    let default = Preferences::default();
    count_set(&[
        prefs.terminal_line_height != default.terminal_line_height,
        prefs.terminal_padding != default.terminal_padding,
        prefs.terminal_scrollback_lines != default.terminal_scrollback_lines,
        prefs.terminal_keepalive_secs != default.terminal_keepalive_secs,
        cfg!(target_os = "macos") && prefs.is_option_meta != default.is_option_meta,
    ])
}

pub(crate) fn render_terminal_font_select(
    select: &mut ListSelect,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Div {
    let fonts = cx
        .try_global::<InstalledTerminalFonts>()
        .and_then(|fonts| fonts.0.as_ref().map(|fonts| fonts.all.clone()))
        .unwrap_or_default();
    // The first entry is the font of the fixed list, used when no family is picked.
    let listed = Preferences::terminal_font(cx);
    let default_label = if listed == TerminalFont::CascadiaCode {
        tr("Bundled (Cascadia Code)")
    } else {
        listed.family()
    };
    let font_items = font_choices(default_label, Some(listed.family()), &fonts);
    let current_font: SharedString = Preferences::terminal_font_family(cx)
        .unwrap_or_default()
        .into();
    select.sync(font_items, &current_font, window, cx);
    controls::font_dropdown(select, "terminal-font-select", window, cx)
}

pub(crate) fn render_terminal_font_size(cx: &App) -> gpui::Div {
    let size = Preferences::terminal_font_size(cx);
    controls::stepper(
        "terminal-font-size",
        format!("{size} px"),
        move |is_up, _, cx| {
            Preferences::set_terminal_font_size(if is_up { size + 1. } else { size - 1. }, cx)
        },
    )
}

pub(crate) fn cursor_shape_choices(cx: &App) -> Vec<Choice> {
    choices(
        &TerminalCursorShape::ALL,
        Preferences::terminal_cursor_shape(cx),
        |shape| shape.label().to_string(),
        |prefs, shape| prefs.terminal_cursor_shape = shape,
    )
}

pub(crate) fn render_copy_on_select(cx: &App) -> gpui_component::switch::Switch {
    controls::switch(
        "terminal-copy-on-select",
        Preferences::is_copy_on_select(cx),
        |is_on, _, cx| Preferences::update(cx, |prefs| prefs.is_copy_on_select = is_on),
    )
}

fn render_terminal_typing(cx: &App) -> Vec<gpui::AnyElement> {
    vec![
        row(
            tr("Suggest commands from history"),
            Some(tr("Reads the host's shell history when a session connects").into()),
            with_reset(
                "terminal-suggestions-reset",
                is_modified(cx, |p| p.is_suggestions_enabled),
                |_, cx| {
                    reset_to_default(cx, |p, d| {
                        p.is_suggestions_enabled = d.is_suggestions_enabled
                    })
                },
                controls::switch(
                    "terminal-suggestions",
                    Preferences::is_suggestions_enabled(cx),
                    |is_enabled, _, cx| {
                        Preferences::update(cx, |prefs| prefs.is_suggestions_enabled = is_enabled)
                    },
                ),
                cx,
            ),
        )
        .into_any_element(),
        row(
            tr("Copy on select"),
            None,
            with_reset(
                "terminal-copy-on-select-reset",
                is_modified(cx, |p| p.is_copy_on_select),
                |_, cx| reset_to_default(cx, |p, d| p.is_copy_on_select = d.is_copy_on_select),
                render_copy_on_select(cx),
                cx,
            ),
        )
        .into_any_element(),
    ]
}

/// The buttons are for a shell on this computer, or a host flint should not change.
fn render_command_marks_row(cx: &App) -> gpui::Div {
    let keys = ["terminal.previous_command", "terminal.next_command"]
        .into_iter()
        .filter_map(|id| keymap::label(id, cx));
    let copy = |id: &'static str, label: &'static str, line: &'static str| {
        controls::quiet_button(id, label)
            .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(line.into())))
    };
    let label = tr("Jump between commands");
    let content = wide_row(
        controls::label_with_keys(label, keys),
        tr(
            "Needs command marks. To set them up on a host, right-click its terminal. Or add this \
             line to the end of .bashrc (bash 4.4 or newer) or .zshrc yourself. fish 4 does it by \
             itself.",
        ),
        h_flex()
            .gap(rems_from_px(8.))
            .child(copy("marks-bash", tr("Copy for bash"), BASH_COMMAND_MARKS))
            .child(copy("marks-zsh", tr("Copy for zsh"), ZSH_COMMAND_MARKS)),
    );
    findable(label, content)
}

fn render_command_notice_row(cx: &App) -> gpui::Div {
    row(
        tr("Notify when a command finishes"),
        Some(
            tr(
                "When flint is in the background and the command ran for at least 10 seconds. \
                 Needs command marks.",
            )
            .into(),
        ),
        with_reset(
            "terminal-command-notice-reset",
            is_modified(cx, |p| p.is_command_notice_on),
            |_, cx| reset_to_default(cx, |p, d| p.is_command_notice_on = d.is_command_notice_on),
            controls::switch(
                "terminal-command-notice",
                Preferences::is_command_notice_on(cx),
                |is_on, _, cx| Preferences::update(cx, |prefs| prefs.is_command_notice_on = is_on),
            ),
            cx,
        ),
    )
}

fn render_recording_row(cx: &App) -> gpui::Div {
    row(
        tr("Record server sessions"),
        Some(
            tr(
                "Saves what servers print to text files, not encrypted. Programs that take the \
                 whole screen, like vim and tmux, are left out.",
            )
            .into(),
        ),
        with_reset(
            "terminal-recording-reset",
            is_modified(cx, |p| p.is_session_recording),
            |_, cx| reset_to_default(cx, |p, d| p.is_session_recording = d.is_session_recording),
            controls::switch(
                "terminal-recording",
                Preferences::is_session_recording(cx),
                |is_on, _, cx| Preferences::update(cx, |prefs| prefs.is_session_recording = is_on),
            ),
            cx,
        ),
    )
}

fn render_recording_folder_row(cx: &App) -> gpui::Div {
    let folder = Preferences::session_log_folder(cx);
    let shown = folder.as_ref().map(|path| path.display().to_string());
    let show = folder.map(|folder| {
        controls::quiet_button("terminal-recording-show", tr("Show"))
            .on_click(move |_, window, cx| show_recordings(&folder, window, cx))
    });
    let change = controls::quiet_button("terminal-recording-change", tr("Change…"))
        .on_click(|_, _, cx| pick_recording_folder(cx));
    row(
        tr("Folder"),
        shown.map(SharedString::from),
        with_reset(
            "terminal-recording-folder-reset",
            is_modified(cx, |p| p.session_log_folder.clone()),
            |_, cx| reset_to_default(cx, |p, d| p.session_log_folder = d.session_log_folder),
            h_flex().gap(rems_from_px(8.)).children(show).child(change),
            cx,
        ),
    )
}

fn show_recordings(folder: &Path, window: &mut Window, cx: &mut App) {
    // Nothing may be recorded yet.
    if let Err(e) = flint_core::session_log::create_folder(folder) {
        tracing::error!(?e, folder = %folder.display(), "failed to create the recordings folder");
        let message = trf!("Could not open the folder: {e}", e = tr_error(&e));
        window.push_notification(failed(message).placement(Anchor::BottomRight), cx);
        return;
    }
    cx.open_with_system(folder);
}

fn pick_recording_folder(cx: &mut App) {
    cx.spawn(async move |cx| {
        let handle = rfd::AsyncFileDialog::new().pick_folder().await;
        let Some(handle) = handle else { return };
        let Some(folder) = handle.path().to_str().map(str::to_string) else {
            tracing::warn!("the name of the picked folder is not Unicode");
            return;
        };
        cx.update(|cx| Preferences::update(cx, |prefs| prefs.session_log_folder = Some(folder)));
    })
    .detach();
}

fn render_reset_all(cx: &App) -> gpui::Div {
    let button = controls::danger_button("terminal-reset-all", tr("Reset all"), true, cx).on_click(
        |_, window, cx| {
            let question = Question {
                title: tr("Reset all terminal settings?").into(),
                message: tr(
                    "Text, cursor, behavior and typing settings go back to their defaults.",
                )
                .into(),
                preview: None,
                confirm_label: tr("Reset").into(),
                is_danger: true,
            };
            confirm_dialog::ask(question, window, cx, reset_terminal);
        },
    );
    row(tr("Reset all terminal settings"), None, button)
}

fn reset_terminal(_: &mut Window, cx: &mut App) {
    reset_to_default(cx, |p, d| {
        p.terminal_font_size = d.terminal_font_size;
        p.terminal_font = d.terminal_font;
        p.terminal_font_family = d.terminal_font_family;
        p.terminal_scheme = d.terminal_scheme;
        p.terminal_highlights = d.terminal_highlights;
        p.terminal_line_height = d.terminal_line_height;
        p.terminal_padding = d.terminal_padding;
        p.terminal_cursor_shape = d.terminal_cursor_shape;
        p.is_terminal_cursor_blinking = d.is_terminal_cursor_blinking;
        p.terminal_bell = d.terminal_bell;
        p.is_command_notice_on = d.is_command_notice_on;
        p.terminal_scrollback_lines = d.terminal_scrollback_lines;
        p.terminal_keepalive_secs = d.terminal_keepalive_secs;
        p.is_suggestions_enabled = d.is_suggestions_enabled;
        p.is_copy_on_select = d.is_copy_on_select;
        p.is_option_meta = d.is_option_meta;
        p.is_session_recording = d.is_session_recording;
        p.session_log_folder = d.session_log_folder;
    });
}

/// A few made-up lines in the terminal's colours, font and size, so a change
/// shows here at once.
pub(crate) fn render_terminal_preview(cx: &App) -> gpui::Div {
    let colors = TerminalColors::current(cx);
    let font = crate::ui::terminal_element::terminal_font_family(cx);
    let size = Preferences::terminal_font_size(cx);
    let line_height = size * Preferences::terminal_line_height(cx);
    let padding = Preferences::terminal_padding(cx);
    let cell_width = size * 0.6;
    let (cursor_width, cursor_height) = match Preferences::terminal_cursor_shape(cx) {
        TerminalCursorShape::Block => (cell_width, line_height),
        TerminalCursorShape::Bar => (2., line_height),
        TerminalCursorShape::Underline => (cell_width, 2.),
    };
    let (red, green, yellow, blue, magenta, cyan, dim) = (
        colors.ansi(1),
        colors.ansi(2),
        colors.ansi(3),
        colors.ansi(4),
        colors.ansi(5),
        colors.ansi(6),
        colors.ansi(8),
    );
    let fg = colors.fg;
    let line = |spans: Vec<(&'static str, Hsla)>| {
        h_flex().children(
            spans
                .into_iter()
                .map(|(text, color)| div().text_color(color).child(text)),
        )
    };
    let prompt = |command: &'static str| {
        line(vec![
            ("you@web-1", green),
            (":", dim),
            ("~", blue),
            ("$ ", dim),
            (command, fg),
        ])
    };

    v_flex()
        .relative()
        .p(rems_from_px(padding))
        .rounded(rems_from_px(crate::theme::control_radius() + 2.))
        .border_1()
        .border_color(crate::theme::border())
        .bg(colors.bg)
        .overflow_hidden()
        .whitespace_nowrap()
        .font_family(font)
        .text_size(rems_from_px(size))
        .line_height(rems_from_px(line_height))
        .text_color(fg)
        .child(prompt("ls -l /srv/app"))
        .child(line(vec![
            ("drwxr-xr-x  2 deploy deploy 4096 ", blue),
            ("logs", blue),
        ]))
        .child(line(vec![
            ("-rwxr-xr-x", cyan),
            ("  1 deploy deploy 9.1M ", fg),
            ("server", green),
        ]))
        .child(prompt("systemctl status app"))
        .child(line(vec![("● ", green), ("app.service - demo app", fg)]))
        .child(line(vec![("   Active: ", fg), ("active (running)", green)]))
        .child(line(vec![
            ("   ", fg),
            ("warn", yellow),
            ("  slow query  ", fg),
            ("GET /api/hosts", magenta),
            ("  ", fg),
            ("err", red),
            ("  upstream timeout", fg),
        ]))
        .child(
            prompt("").child(
                v_flex()
                    .w(rems_from_px(cell_width))
                    .h(rems_from_px(line_height))
                    .justify_end()
                    .child(
                        div()
                            .w(rems_from_px(cursor_width))
                            .h(rems_from_px(cursor_height))
                            .bg(fg),
                    ),
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folded_changes_are_counted() {
        let mut prefs = Preferences::default();
        assert_eq!(advanced_changes(&prefs), 0);
        prefs.terminal_padding += 1.;
        prefs.terminal_keepalive_secs += 1;
        prefs.terminal_font_size += 1.;
        assert_eq!(advanced_changes(&prefs), 2);
    }
}
