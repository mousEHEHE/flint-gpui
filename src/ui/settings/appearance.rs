use gpui::prelude::*;
use gpui::{div, App, Context, Entity, SharedString, Window};
use gpui_component::{
    h_flex,
    select::Select,
    slider::{Slider, SliderEvent, SliderState},
    v_flex, Sizable as _,
};

use crate::preferences::{
    AppIcon, Pane, Preferences, TerminalScheme, ThemePreference, DEFAULT_UI_FONT_SIZE,
    MAX_PANE_TRANSPARENCY,
};
use crate::theme::ThemeLibrary;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::rems_from_px;
use crate::ui::theme_preview;

use super::common::{
    count_set, findable, is_modified, note_line, reset_to_default, row, with_reset,
};
use super::view::{InstalledTerminalFonts, SettingsView};
use super::SettingsSection;
use crate::ui::controls::{self, group, Choice, ListSelect, SelectChoice, TabStop as _};

pub(super) const PANES: [(Pane, &str); 4] = [
    (Pane::Sidebar, "Sidebar"),
    (Pane::Content, "Content"),
    (Pane::SidePanel, "Side panel"),
    (Pane::Terminal, "Terminal"),
];

impl SettingsView {
    pub(super) fn render_appearance(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mode = cx.global::<Preferences>().theme;
        let mut theme_rows = vec![findable(
            "Theme",
            controls::block(render_theme_modes(cx)).children(terminal_scheme_note(cx)),
        )
        .into_any_element()];
        if mode != ThemePreference::Light {
            theme_rows.push(self.render_theme_grid(false, cx).into_any_element());
        }
        if mode != ThemePreference::Dark {
            theme_rows.push(self.render_theme_grid(true, cx).into_any_element());
        }
        if cfg!(any(target_os = "macos", windows)) {
            let icons = with_reset(
                "app-icon-reset",
                is_modified(cx, |p| p.app_icon),
                |_, cx| {
                    reset_to_default(cx, |p, default| p.app_icon = default.app_icon);
                    crate::app_icon::apply(cx);
                    cx.refresh_windows();
                },
                render_app_icons(cx),
                cx,
            );
            theme_rows.push(
                row(
                    "App icon",
                    Some("Auto follows the light or dark mode".into()),
                    icons,
                )
                .into_any_element(),
            );
        }
        theme_rows.push(self.render_theme_files(cx).into_any_element());

        v_flex()
            .child(group("Theme", theme_rows))
            .child(group("Window", self.render_window_rows(cx)))
            .child(group("Interface", self.render_interface_rows(window, cx)))
            .child(self.render_advanced(window, cx))
            .child(group("", vec![render_reset_all(cx).into_any_element()]))
    }

    fn render_theme_grid(&self, is_light: bool, cx: &mut Context<Self>) -> gpui::Div {
        let (label, reset_id, toggle_id, description) = if is_light {
            (
                "Light theme",
                "light-theme-reset",
                "light-themes-toggle",
                "Used in light mode",
            )
        } else {
            (
                "Dark theme",
                "dark-theme-reset",
                "dark-themes-toggle",
                "Used in dark mode",
            )
        };
        let chosen = Preferences::theme_id(is_light, cx);
        let is_open = self.is_every_theme_shown;

        let library = cx.default_global::<ThemeLibrary>();
        let mut themes = library.previews(is_light);
        let count = themes.len();
        let current = library
            .preview_or_default(&chosen, is_light)
            .map_or(chosen.as_str(), |theme| theme.id.as_str());
        if !is_open {
            themes = collapsed(themes, |theme| theme.id == current);
        }
        let grid = theme_preview::grid(&themes, current, move |id, _, cx| {
            crate::theme::set_theme_choice(is_light, id.to_string(), cx)
        });

        let toggle = (count > COLLAPSED_THEMES).then(|| {
            let label = if is_open {
                "Show fewer".to_string()
            } else {
                format!("Show all {count} themes")
            };
            controls::quiet_button(toggle_id, label).on_click(cx.listener(|this, _, _, cx| {
                this.is_every_theme_shown = !this.is_every_theme_shown;
                cx.notify();
            }))
        });
        let control = with_reset(
            reset_id,
            chosen != default_theme_id(is_light),
            move |_, cx| crate::theme::set_theme_choice(is_light, default_theme_id(is_light), cx),
            div().children(toggle),
            cx,
        );
        v_flex()
            .child(row(label, Some(description.into()), control))
            .child(
                div()
                    .px(rems_from_px(controls::ROW_INSET))
                    .pb(rems_from_px(12.))
                    .child(grid),
            )
    }

    fn render_window_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut rows = Vec::new();
        if crate::theme::can_blur() {
            let translucency = with_reset(
                "translucency-reset",
                is_modified(cx, |p| p.translucency),
                |window, cx| {
                    let amount = Preferences::default().translucency;
                    crate::theme::set_translucency(amount, window, cx)
                },
                render_translucency(cx),
                cx,
            );
            rows.push(
                row(
                    "Translucency",
                    Some(
                        "How much of the desktop shows through. Off makes the window solid.".into(),
                    ),
                    translucency,
                )
                .into_any_element(),
            );
        }
        rows
    }

    fn render_advanced(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let mut rows = Vec::new();
        if crate::theme::can_blur() {
            let title = row(
                "Adjust panes separately",
                Some(
                    "How see-through each pane is. The same number looks the same on every pane. \
                     Themes set the starting values."
                        .into(),
                ),
                with_reset(
                    "pane-translucency-reset",
                    Preferences::pane_transparency(cx).is_any_set(),
                    |_, cx| crate::theme::reset_pane_transparency(cx),
                    div(),
                    cx,
                ),
            );
            rows.push(title.into_any_element());
            rows.extend(self.render_pane_sliders(window, cx));
        }
        rows.push(self.render_mono_font_row(window, cx));
        let changed = advanced_changes(cx.global::<Preferences>(), crate::theme::can_blur());
        self.advanced_group(SettingsSection::Appearance, changed, rows, cx)
    }

    fn render_mono_font_row(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let fonts = installed_fonts(cx);
        let data_current: SharedString = cx
            .global::<Preferences>()
            .mono_font_family
            .clone()
            .unwrap_or_default()
            .into();
        let data_items = font_choices(
            "Bundled (Cascadia Code)",
            Some(crate::theme::DEFAULT_MONO_FONT),
            &fonts,
        );
        self.data_font_select
            .sync(data_items, &data_current, window, cx);

        let data_font_control = with_reset(
            "data-font-reset",
            is_modified(cx, |p| p.mono_font_family.clone()),
            |_, cx| {
                reset_to_default(cx, |p, default| {
                    p.mono_font_family = default.mono_font_family
                });
                crate::theme::apply_fonts(cx);
                cx.refresh_windows();
            },
            font_select(&self.data_font_select, "data-font-select", "Search fonts"),
            cx,
        );
        row(
            "Monospaced font",
            Some(
                "Addresses, paths and file sizes in lists and panels. The terminal has \
                 its own font. Lists every installed family; pick a monospaced one."
                    .into(),
            ),
            data_font_control,
        )
        .into_any_element()
    }

    /// The sliders follow the preference, so Reset and a theme reload move them too.
    fn render_pane_sliders(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let is_master_off = Preferences::translucency(cx) == 0;
        PANES
            .iter()
            .zip(&self.pane_sliders)
            .map(|((pane, label), (_, state))| {
                let amount = crate::theme::pane_transparency(*pane, cx);
                if slider_amount(state.read(cx).value().start()) != amount {
                    state.update(cx, |state, cx| {
                        state.set_value(f32::from(amount), window, cx)
                    });
                }
                let value = format!("{amount}%");
                row(
                    *label,
                    None,
                    h_flex()
                        .gap(rems_from_px(10.))
                        .items_center()
                        .child(
                            Slider::new(state)
                                .disabled(is_master_off)
                                .w(rems_from_px(160.)),
                        )
                        .child(
                            div()
                                .w(rems_from_px(36.))
                                .text_right()
                                .text_size(rems_from_px(12.))
                                .text_color(crate::theme::muted_gray())
                                .child(value),
                        ),
                )
                .into_any_element()
            })
            .collect()
    }

    fn render_interface_rows(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let fonts = installed_fonts(cx);
        let ui_current: SharedString = cx
            .global::<Preferences>()
            .ui_font_family
            .clone()
            .unwrap_or_default()
            .into();
        let ui_items = font_choices(
            if cfg!(target_os = "macos") {
                "System default"
            } else {
                "Inter (default)"
            },
            None,
            &fonts,
        );
        self.ui_font_select.sync(ui_items, &ui_current, window, cx);

        let size = Preferences::ui_font_size(cx);
        let set_size = |size: f32, cx: &mut App| {
            Preferences::set_ui_font_size(size, cx);
            crate::theme::apply_ui_scale(cx);
        };
        let size_control = with_reset(
            "ui-font-size-reset",
            size != DEFAULT_UI_FONT_SIZE,
            move |_, cx| set_size(DEFAULT_UI_FONT_SIZE, cx),
            controls::stepper("ui-font-size", format!("{size} px"), move |is_up, _, cx| {
                set_size(if is_up { size + 1. } else { size - 1. }, cx)
            }),
            cx,
        );
        let scale = self.dropdown("ui-scale", ui_scale_choices(cx), cx);
        let scale_control = with_reset(
            "ui-scale-reset",
            is_modified(cx, |p| p.ui_scale),
            |_, cx| crate::theme::set_ui_scale(Preferences::default().ui_scale, cx),
            scale,
            cx,
        );
        let ui_font_control = with_reset(
            "ui-font-reset",
            is_modified(cx, |p| p.ui_font_family.clone()),
            |_, cx| {
                reset_to_default(cx, |p, default| p.ui_font_family = default.ui_font_family);
                crate::theme::apply_fonts(cx);
                crate::theme::apply_ui_scale(cx);
            },
            font_select(&self.ui_font_select, "ui-font-select", "Search fonts"),
            cx,
        );

        vec![
            row(
                "Interface size",
                Some("Scales the whole window. Auto follows the display.".into()),
                scale_control,
            )
            .into_any_element(),
            row(
                "Interface font",
                Some("Menus, labels and buttons".into()),
                ui_font_control,
            )
            .into_any_element(),
            row(
                "Interface font size",
                Some("Text size at 100% interface size".into()),
                size_control,
            )
            .into_any_element(),
        ]
    }

    /// The themes folder, import, copy, share, and what went wrong reading the folder.
    fn render_theme_files(&self, cx: &mut Context<Self>) -> gpui::Div {
        let problems = theme_problems(cx.default_global::<ThemeLibrary>());
        let buttons = h_flex()
            .flex_wrap()
            .px(rems_from_px(controls::ROW_INSET))
            .pb(rems_from_px(12.))
            .gap(rems_from_px(8.))
            .child(
                controls::quiet_button("theme-import", "Import theme…")
                    .on_click(cx.listener(|this, _, window, cx| this.import_theme(window, cx))),
            )
            .child(
                controls::quiet_button("themes-folder", "Open themes folder")
                    .on_click(|_, _, cx| crate::theme::open_themes_folder(cx)),
            )
            .child(
                controls::quiet_button("theme-duplicate", "Duplicate & edit")
                    .on_click(cx.listener(|this, _, window, cx| this.duplicate_theme(window, cx))),
            )
            .child(
                controls::quiet_button("theme-share", "Share…")
                    .on_click(cx.listener(|this, _, window, cx| this.share_theme(window, cx))),
            );
        v_flex()
            .child(row("Theme files", None, div()))
            .child(buttons)
            .children(note_line(&self.theme_file_note))
            .when_some(problems, |el, text| {
                el.child(
                    div()
                        .px(rems_from_px(controls::ROW_INSET))
                        .pb(rems_from_px(10.))
                        .text_size(rems_from_px(11.5))
                        .text_color(crate::theme::warning())
                        .child(text),
                )
            })
    }
}

/// How many values under "Advanced" differ from the defaults. The panes are
/// only offered where the window can blur.
fn advanced_changes(prefs: &Preferences, can_blur: bool) -> usize {
    let default = Preferences::default();
    let panes = PANES.map(|(pane, _)| can_blur && prefs.pane_transparency.get(pane).is_some());
    count_set(&panes) + count_set(&[prefs.mono_font_family != default.mono_font_family])
}

fn installed_fonts(cx: &App) -> Vec<String> {
    cx.try_global::<InstalledTerminalFonts>()
        .and_then(|fonts| fonts.0.as_ref().map(|fonts| fonts.all.clone()))
        .unwrap_or_default()
}

pub(crate) fn ui_scale_choices(cx: &App) -> Vec<Choice> {
    let current = Preferences::ui_scale(cx);
    let percent = |scale: f32| format!("{}%", (scale * 100.).round());
    let steps = match current {
        Some(scale) => with_current(crate::theme::UI_SCALE_STEPS, scale),
        None => crate::theme::UI_SCALE_STEPS.to_vec(),
    };
    std::iter::once(None)
        .chain(steps.into_iter().map(Some))
        .map(|choice| {
            let label = match choice {
                None => format!("Auto ({})", percent(crate::theme::auto_ui_scale_now())),
                Some(scale) => percent(scale),
            };
            Choice::new(label, current == choice, move |_, cx| {
                crate::theme::set_ui_scale(choice, cx)
            })
        })
        .collect()
}

fn default_theme_id(is_light: bool) -> String {
    let default = Preferences::default();
    if is_light {
        default.light_theme
    } else {
        default.dark_theme
    }
}

fn render_reset_all(cx: &App) -> gpui::Div {
    let button = controls::danger_button("appearance-reset-all", "Reset all", true, cx).on_click(
        |_, window, cx| {
            let question = Question {
                title: "Reset all appearance settings?".into(),
                message: "Theme, window and interface settings go back to their defaults.".into(),
                preview: None,
                confirm_label: "Reset".into(),
                is_danger: true,
            };
            confirm_dialog::ask(question, window, cx, reset_appearance);
        },
    );
    row("Reset all appearance settings", None, button)
}

fn reset_appearance(window: &mut Window, cx: &mut App) {
    reset_to_default(cx, |p, default| {
        p.theme = default.theme;
        p.dark_theme = default.dark_theme;
        p.light_theme = default.light_theme;
        p.app_icon = default.app_icon;
        p.translucency = default.translucency;
        p.pane_transparency = default.pane_transparency;
        p.ui_scale = default.ui_scale;
        p.ui_font_family = default.ui_font_family;
        p.ui_font_size = default.ui_font_size;
        p.mono_font_family = default.mono_font_family;
    });
    apply_appearance(window, cx);
}

/// Repaints after many appearance settings changed at once.
pub(crate) fn apply_appearance(window: &mut Window, cx: &mut App) {
    crate::theme::apply_fonts(cx);
    let theme = cx.global::<Preferences>().theme;
    crate::theme::apply_preference(theme, Some(window), cx);
    window.set_background_appearance(crate::theme::window_background(cx));
    crate::app_icon::apply(cx);
    crate::theme::apply_ui_scale(cx);
}

/// Applies a theme choice everywhere and remembers it.
pub(crate) fn set_theme_preference(pref: ThemePreference, window: &mut Window, cx: &mut App) {
    Preferences::update(cx, |prefs| prefs.theme = pref);
    crate::theme::apply_preference(pref, Some(window), cx);
}

/// Why the terminal stays the same after a theme change.
fn terminal_scheme_note(cx: &App) -> Option<gpui::Div> {
    let scheme = Preferences::terminal_scheme(cx);
    (scheme != TerminalScheme::FollowTheme).then(|| {
        controls::description_text(format!(
            "The terminal keeps its own colours ({}). Change that in Settings, Terminal, \
             Color scheme.",
            scheme.label()
        ))
    })
}

/// Dark, Light and System as small pictures of the window in the theme each
/// would use.
fn render_theme_modes(cx: &mut Context<SettingsView>) -> gpui::Div {
    let current = cx.global::<Preferences>().theme;
    let dark_id = Preferences::theme_id(false, cx);
    let light_id = Preferences::theme_id(true, cx);
    let library = cx.default_global::<ThemeLibrary>();
    let dark = library.preview_or_default(&dark_id, false);
    let light = library.preview_or_default(&light_id, true);
    h_flex().gap(rems_from_px(12.)).children(
        [
            ThemePreference::Dark,
            ThemePreference::Light,
            ThemePreference::System,
        ]
        .into_iter()
        .enumerate()
        .filter_map(|(ix, pref)| {
            let picture = match pref {
                ThemePreference::Dark => theme_preview::miniature(dark?, MODE_WIDTH),
                ThemePreference::Light => theme_preview::miniature(light?, MODE_WIDTH),
                ThemePreference::System => {
                    theme_preview::split_miniature(dark?, light?, MODE_WIDTH)
                }
            };
            let card =
                theme_preview::card(("theme-mode", ix), picture, pref.label(), pref == current);
            Some(card.on_click(move |_, window, cx| set_theme_preference(pref, window, cx)))
        }),
    )
}

const MODE_WIDTH: f32 = 116.;
const COLLAPSED_THEMES: usize = 6;

/// The first few, with the current one in the last place if it is further down.
fn collapsed<T: Copy>(mut items: Vec<T>, is_current: impl Fn(T) -> bool) -> Vec<T> {
    let current = items
        .iter()
        .copied()
        .skip(COLLAPSED_THEMES)
        .find(|item| is_current(*item));
    items.truncate(COLLAPSED_THEMES);
    if let Some(current) = current {
        items[COLLAPSED_THEMES - 1] = current;
    }
    items
}

/// Auto and each icon as a small picture, marked like the theme modes.
fn render_app_icons(cx: &App) -> gpui::Div {
    let current = Preferences::app_icon(cx);
    h_flex().gap(rems_from_px(12.)).children(
        [
            AppIcon::Auto,
            AppIcon::Graphite,
            AppIcon::Night,
            AppIcon::Light,
        ]
        .into_iter()
        .enumerate()
        .map(|(ix, icon)| {
            let is_current = icon == current;
            let picture = crate::app_icon::asset_path(icon);
            v_flex()
                .id(("app-icon", ix))
                .tab_stop_ring()
                .rounded(rems_from_px(crate::theme::control_radius()))
                .items_center()
                .gap(rems_from_px(6.))
                .cursor_pointer()
                .text_size(rems_from_px(12.))
                .text_color(if is_current {
                    crate::theme::text()
                } else {
                    crate::theme::muted_gray()
                })
                .child(
                    div()
                        .p(rems_from_px(2.))
                        .rounded(rems_from_px(crate::theme::control_radius() + 2.))
                        .map(|el| {
                            if is_current {
                                el.border(rems_from_px(1.5))
                                    .border_color(crate::theme::accent())
                            } else {
                                el.border_1().border_color(gpui::transparent_black())
                            }
                        })
                        .child(gpui::img(picture).size(rems_from_px(40.))),
                )
                .child(icon.label())
                .on_click(move |_, _, cx| {
                    Preferences::update(cx, |prefs| prefs.app_icon = icon);
                    crate::app_icon::apply(cx);
                    cx.refresh_windows();
                })
        }),
    )
}

/// Fallback notes first, then the count and the first few skipped entries.
fn theme_problems(library: &ThemeLibrary) -> Option<String> {
    let mut lines = library.notes.clone();
    if !library.warnings.is_empty() {
        let shown: Vec<String> = library
            .warnings
            .iter()
            .take(3)
            .map(|w| match w.key.as_str() {
                "" => format!("{} {}", w.file, w.reason),
                key => format!("{}: \"{key}\" {}", w.file, w.reason),
            })
            .collect();
        let count = library.warnings.len();
        let noun = if count == 1 { "problem" } else { "problems" };
        lines.push(format!(
            "{count} {noun} in theme files, skipped: {}",
            shown.join("; ")
        ));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn slider_amount(value: f32) -> u8 {
    value.round().clamp(0., f32::from(MAX_PANE_TRANSPARENCY)) as u8
}

/// Writes the pane's amount on every drag step that changes it.
pub(super) fn pane_slider(pane: Pane, cx: &mut Context<SettingsView>) -> Entity<SliderState> {
    let amount = crate::theme::pane_transparency(pane, cx);
    let state = cx.new(|_| {
        SliderState::new()
            .min(0.)
            .max(f32::from(MAX_PANE_TRANSPARENCY))
            .step(1.)
            .default_value(f32::from(amount))
    });
    cx.subscribe(&state, move |_, _, event: &SliderEvent, cx| {
        let SliderEvent::Change(value) = event else {
            return;
        };
        let amount = slider_amount(value.start());
        if crate::theme::pane_transparency(pane, cx) != amount {
            crate::theme::set_pane_transparency(pane, amount, cx);
        }
    })
    .detach();
    state
}

/// 0 is "Off": an opaque window with solid panes.
pub(crate) fn render_translucency(cx: &App) -> gpui::Div {
    let current = Preferences::translucency(cx);
    controls::segmented(
        "translucency",
        with_current([0u8, 25, 50, 75, 100], current)
            .into_iter()
            .map(|amount| {
                let label = match amount {
                    0 => "Off".to_string(),
                    n => n.to_string(),
                };
                (amount, label.into())
            })
            .collect(),
        Some(current),
        crate::theme::set_translucency,
    )
}

/// The steps plus a hand-edited value between them, so it shows as picked.
fn with_current<T: Copy + PartialOrd>(steps: impl IntoIterator<Item = T>, current: T) -> Vec<T> {
    let mut values: Vec<T> = steps.into_iter().collect();
    if !values.contains(&current) {
        let at = values.partition_point(|value| *value < current);
        values.insert(at, current);
    }
    values
}

/// The interface and monospace font lists: every family, the default first.
pub(super) fn font_choices(
    default_label: &'static str,
    default_font: Option<&'static str>,
    fonts: &[String],
) -> Vec<SelectChoice> {
    let default = SelectChoice {
        label: default_label.into(),
        value: SharedString::default(),
        font: default_font.map(SharedString::from),
    };
    std::iter::once(default)
        .chain(
            fonts
                .iter()
                .filter(|family| Some(family.as_str()) != default_font)
                .map(|family| SelectChoice {
                    label: family.clone().into(),
                    value: family.clone().into(),
                    font: Some(family.clone().into()),
                }),
        )
        .collect()
}

/// Hundreds of families: a searchable list that only draws the rows in view.
fn font_select(select: &ListSelect, id: &'static str, search: &'static str) -> impl IntoElement {
    div().w(rems_from_px(controls::CONTROL_WIDTH)).child(
        controls::styled_as_dropdown(Select::new(&select.state))
            .id(id)
            .small()
            .menu_width(rems_from_px(280.))
            .search_placeholder(search),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folded_changes_are_counted() {
        let mut prefs = Preferences::default();
        assert_eq!(advanced_changes(&prefs, true), 0);
        prefs.mono_font_family = Some("Menlo".into());
        prefs.pane_transparency.set(Pane::Sidebar, 10);
        assert_eq!(advanced_changes(&prefs, true), 2);
        assert_eq!(advanced_changes(&prefs, false), 1);
    }

    #[test]
    fn the_current_theme_stays_in_the_collapsed_grid() {
        let all: Vec<u8> = (0..9).collect();
        assert_eq!(collapsed(all.clone(), |n| n == 2), [0, 1, 2, 3, 4, 5]);
        assert_eq!(collapsed(all, |n| n == 8), [0, 1, 2, 3, 4, 8]);
        assert_eq!(collapsed(vec![0, 1], |n| n == 1), [0, 1]);
    }

    #[test]
    fn a_hand_edited_value_shows_between_the_steps() {
        assert_eq!(with_current([0u8, 25, 50], 33), vec![0, 25, 33, 50]);
        assert_eq!(with_current([0u8, 25, 50], 25), vec![0, 25, 50]);
        assert_eq!(with_current([1.0f32, 1.5], 2.0), vec![1.0, 1.5, 2.0]);
    }
}
