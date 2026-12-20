use gpui::prelude::*;
use gpui::{div, App, Context, Entity, Hsla, SharedString, Window};
use gpui_component::{h_flex, input::InputState, select::Select, v_flex, Sizable as _};

use crate::preferences::{
    Preferences, TerminalBell, TerminalCursorShape, TerminalFont, TerminalScheme,
    DEFAULT_TERMINAL_FONT_SIZE, TERMINAL_KEEPALIVE_SECS, TERMINAL_LINE_HEIGHTS, TERMINAL_PADDINGS,
    TERMINAL_SCROLLBACK_LINES,
};
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::rems_from_px;
use crate::ui::terminal_palette::TerminalColors;

use super::appearance::font_choices;
use super::common::{is_modified, reset_to_default, with_reset};
use super::view::{InstalledTerminalFonts, SettingsView};
use crate::ui::controls::{self, group, row, Choice, ListSelect};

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
            .child(render_terminal_preview(cx).mt(rems_from_px(20.)))
            .child(group("Text", self.render_terminal_text_rows(window, cx)))
            .child(group("Cursor", self.render_terminal_cursor_rows(cx)))
            .child(group("Behavior", self.render_terminal_behavior_rows(cx)))
            .child(group("Typing", render_terminal_typing(cx)))
            .child(group(
                "Editing remote files",
                self.render_terminal_editor(cx),
            ))
            .child(group(
                "",
                vec![render_reset_all(self.editor_command.clone(), cx).into_any_element()],
            ))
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
            row(
                "Font",
                Some("Lists every installed family; pick a monospaced one.".into()),
                font_control,
            )
            .into_any_element(),
            row(
                "Font size",
                Some("Shared by every terminal. The zoom shortcuts change it too.".into()),
                size_control,
            )
            .into_any_element(),
            row(
                "Line height",
                Some("Row height as a multiple of the font size".into()),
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
                "Padding",
                Some("Space between the edges of the terminal and its text".into()),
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
                "Color scheme",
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
        ]
    }

    fn render_terminal_cursor_rows(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        vec![
            row(
                "Shape",
                Some("Apps such as vim can ask for another shape while they run.".into()),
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
                "Blink",
                Some("Only while the terminal has the keyboard".into()),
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
                TerminalBell::Off => "Off".to_string(),
                TerminalBell::Visual => "Flash".to_string(),
            },
            |prefs, bell| prefs.terminal_bell = bell,
        );
        let scrollback_choices = choices(
            &TERMINAL_SCROLLBACK_LINES,
            Preferences::terminal_scrollback_lines(cx),
            |lines| format!("{} lines", group_thousands(lines)),
            |prefs, lines| prefs.terminal_scrollback_lines = lines,
        );
        let keepalive_choices = choices(
            &TERMINAL_KEEPALIVE_SECS,
            Preferences::terminal_keepalive_secs(cx),
            |secs| match secs {
                0 => "Off".to_string(),
                secs => format!("Every {secs} s"),
            },
            |prefs, secs| prefs.terminal_keepalive_secs = secs,
        );
        vec![
            row(
                "Bell",
                Some(
                    "Flash flashes the terminal, and puts a dot on its tab when it is out of \
                     sight."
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
            row(
                "Scrollback",
                Some("Lines kept per terminal. Applies to new terminals.".into()),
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
                "Keepalive",
                Some(
                    "How often flint checks that the server still answers. Applies to new \
                     connections."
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
        ]
    }

    fn render_terminal_editor(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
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
            row("Presets", None, preset_control).into_any_element(),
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
        "Bundled (Cascadia Code)"
    } else {
        listed.family()
    };
    let font_items = font_choices(default_label, Some(listed.family()), &fonts);
    let current_font: SharedString = Preferences::terminal_font_family(cx)
        .unwrap_or_default()
        .into();
    select.sync(font_items, &current_font, window, cx);
    div().w(rems_from_px(controls::CONTROL_WIDTH)).child(
        Select::new(&select.state)
            .id("terminal-font-select")
            .small()
            .menu_width(rems_from_px(280.))
            .search_placeholder("Search fonts"),
    )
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
    let mut rows = vec![
        row(
            "Suggest commands from history",
            Some(
                "Shows matching commands as you type. Reads the host's shell history when a \
                 session connects."
                    .into(),
            ),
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
            "Copy on select",
            Some("Selecting text with the mouse copies it to the clipboard.".into()),
            with_reset(
                "terminal-copy-on-select-reset",
                is_modified(cx, |p| p.is_copy_on_select),
                |_, cx| reset_to_default(cx, |p, d| p.is_copy_on_select = d.is_copy_on_select),
                render_copy_on_select(cx),
                cx,
            ),
        )
        .into_any_element(),
    ];
    if cfg!(target_os = "macos") {
        rows.push(
            row(
                "Use Option as Meta",
                Some(
                    "Option+key sends Esc+key instead of typing the character your keyboard \
                     layout gives."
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
    rows
}

fn render_reset_all(editor_input: Entity<InputState>, cx: &App) -> gpui::Div {
    let button = controls::danger_button("terminal-reset-all", "Reset all", true, cx).on_click(
        move |_, window, cx| {
            let editor_input = editor_input.clone();
            let question = Question {
                title: "Reset all terminal settings?".into(),
                message: "Text, cursor, behavior, typing and editor settings go back to their \
                          defaults."
                    .into(),
                preview: None,
                confirm_label: "Reset".into(),
                is_danger: true,
            };
            confirm_dialog::ask(question, window, cx, move |window, cx| {
                reset_terminal(&editor_input, window, cx)
            });
        },
    );
    row("Reset all terminal settings", None, button)
}

fn reset_terminal(editor_input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    reset_to_default(cx, |p, d| {
        p.terminal_font_size = d.terminal_font_size;
        p.terminal_font = d.terminal_font;
        p.terminal_font_family = d.terminal_font_family;
        p.terminal_scheme = d.terminal_scheme;
        p.terminal_line_height = d.terminal_line_height;
        p.terminal_padding = d.terminal_padding;
        p.terminal_cursor_shape = d.terminal_cursor_shape;
        p.is_terminal_cursor_blinking = d.is_terminal_cursor_blinking;
        p.terminal_bell = d.terminal_bell;
        p.terminal_scrollback_lines = d.terminal_scrollback_lines;
        p.terminal_keepalive_secs = d.terminal_keepalive_secs;
        p.is_suggestions_enabled = d.is_suggestions_enabled;
        p.is_copy_on_select = d.is_copy_on_select;
        p.is_option_meta = d.is_option_meta;
        p.editor_command = d.editor_command;
        p.is_editor_default_open = d.is_editor_default_open;
    });
    let command = Preferences::editor_command(cx);
    editor_input.update(cx, |input, cx| input.set_value(command, window, cx));
}

/// A few made-up lines in the terminal's colours, font and size, so a change
/// shows here at once.
fn group_thousands(number: usize) -> String {
    match number {
        0..1_000 => number.to_string(),
        _ => format!("{},{:03}", number / 1_000, number % 1_000),
    }
}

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
        .child(
            div()
                .absolute()
                .top(rems_from_px(10.))
                .right(rems_from_px(12.))
                .font_family(crate::theme::ui_font())
                .text_size(rems_from_px(11.))
                .text_color(dim)
                .child("Preview"),
        )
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
