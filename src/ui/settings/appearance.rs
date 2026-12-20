use gpui::prelude::*;
use gpui::{div, App, Context, Entity, Hsla, SharedString, Window};
use gpui_component::{
    h_flex,
    select::Select,
    slider::{Slider, SliderEvent, SliderState},
    v_flex, Icon, IconName, Sizable as _,
};

use crate::preferences::{
    AppIcon, HostSubtitle, Pane, PanelSection, Preferences, ThemePreference, DEFAULT_UI_FONT_SIZE,
    MAX_PANE_TRANSPARENCY, RECENT_HOSTS_LIMITS,
};
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::rems_from_px;

use super::common::{is_modified, reset_to_default, with_reset};
use super::view::{InstalledTerminalFonts, SettingsView};
use crate::ui::controls::{self, group, row, Choice, ListSelect, SelectChoice};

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
        let mut theme_rows = vec![
            controls::block(render_theme_modes(cx)).into_any_element(),
            self.theme_row(false, cx).into_any_element(),
            self.theme_row(true, cx).into_any_element(),
        ];
        if cfg!(target_os = "macos") {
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
                    Some("Auto follows the macOS appearance".into()),
                    icons,
                )
                .into_any_element(),
            );
        }
        theme_rows.push(render_theme_files(cx).into_any_element());

        v_flex()
            .child(group("Theme", theme_rows))
            .child(group("Window", self.render_window_rows(window, cx)))
            .child(group("Interface", self.render_interface_rows(window, cx)))
            .child(group("Sidebar", self.render_sidebar_options(cx)))
            .child(group("Server panel", render_panel_section_options(cx)))
            .child(group("", vec![render_reset_all(cx).into_any_element()]))
    }

    fn theme_row(&self, is_light: bool, cx: &mut Context<Self>) -> gpui::Div {
        let (label, id, description) = if is_light {
            ("Light theme", "light-theme-reset", "Used in light mode")
        } else {
            ("Dark theme", "dark-theme-reset", "Used in dark mode")
        };
        let dropdown = self.theme_dropdown(is_light, cx);
        let control = with_reset(
            id,
            Preferences::theme_id(is_light, cx) != default_theme_id(is_light),
            move |_, cx| crate::theme::set_theme_choice(is_light, default_theme_id(is_light), cx),
            dropdown,
            cx,
        );
        row(label, Some(description.into()), control)
    }

    fn render_window_rows(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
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
            rows.push(self.render_pane_disclosure(cx).into_any_element());
            if self.is_pane_translucency_open {
                rows.extend(self.render_pane_sliders(window, cx));
            }
        }
        rows
    }

    fn render_pane_disclosure(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_open = self.is_pane_translucency_open;
        let chevron = if is_open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let is_any_set = Preferences::pane_transparency(cx).is_any_set();
        let toggle = div()
            .id("pane-translucency-toggle")
            .focusable()
            .tab_stop(true)
            .size(rems_from_px(26.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems_from_px(crate::theme::control_radius()))
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(|s| s.border_color(crate::theme::accent()))
            .text_color(crate::theme::muted_gray())
            .cursor_pointer()
            .hover(|s| s.bg(crate::theme::element_hover()))
            .child(Icon::new(chevron).size(rems_from_px(13.)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.is_pane_translucency_open = !this.is_pane_translucency_open;
                cx.notify();
            }));
        row(
            "Adjust panes separately",
            Some(
                "How see-through each pane is. The same number looks the same on every pane. \
                 Themes set the starting values."
                    .into(),
            ),
            with_reset(
                "pane-translucency-reset",
                is_any_set,
                |_, cx| crate::theme::reset_pane_transparency(cx),
                toggle,
                cx,
            ),
        )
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

    fn theme_dropdown(&self, is_light: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let current = Preferences::theme_id(is_light, cx);
        let choices = cx
            .default_global::<crate::theme::ThemeLibrary>()
            .choices(is_light)
            .into_iter()
            .map(|(id, name)| {
                let is_current = id == current;
                Choice::new(name, is_current, move |_, cx| {
                    crate::theme::set_theme_choice(is_light, id.clone(), cx)
                })
            })
            .collect();
        let id = if is_light {
            "light-theme"
        } else {
            "dark-theme"
        };
        self.dropdown(id, choices, cx)
    }

    fn render_interface_rows(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let fonts = cx
            .try_global::<InstalledTerminalFonts>()
            .and_then(|fonts| fonts.0.as_ref().map(|fonts| fonts.all.clone()))
            .unwrap_or_default();

        let ui_current: SharedString = cx
            .global::<Preferences>()
            .ui_font_family
            .clone()
            .unwrap_or_default()
            .into();
        let ui_items = font_choices("System default", None, &fonts);
        self.ui_font_select.sync(ui_items, &ui_current, window, cx);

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
        let scale = self.ui_scale_dropdown(cx);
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
            row(
                "Data font",
                Some(
                    "Addresses, paths and sizes. Lists every installed family; pick a \
                     monospaced one."
                        .into(),
                ),
                data_font_control,
            )
            .into_any_element(),
        ]
    }

    fn ui_scale_dropdown(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = Preferences::ui_scale(cx);
        let percent = |scale: f32| format!("{}%", (scale * 100.).round());
        let steps = match current {
            Some(scale) => with_current(crate::theme::UI_SCALE_STEPS, scale),
            None => crate::theme::UI_SCALE_STEPS.to_vec(),
        };
        let choices = std::iter::once(None)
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
            .collect();
        self.dropdown("ui-scale", choices, cx)
    }

    fn render_sidebar_options(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let is_recent_shown = Preferences::is_recent_hosts_shown(cx);
        let recent_limit = Preferences::recent_hosts_limit(cx);
        let subtitle = Preferences::host_subtitle(cx);

        let subtitle_choices = HostSubtitle::ALL
            .into_iter()
            .map(|choice| {
                Choice::new(choice.label(), choice == subtitle, move |_, cx| {
                    Preferences::update(cx, |prefs| prefs.host_subtitle = choice)
                })
            })
            .collect();
        let subtitle_dropdown = self.dropdown("sidebar-subtitle", subtitle_choices, cx);

        let mut rows = vec![switch_row(
            "sidebar-recent",
            "Show recent hosts",
            Some("A list of the hosts you opened last"),
            |p| p.is_recent_hosts_shown,
            |p, is_on| p.is_recent_hosts_shown = is_on,
            cx,
        )];
        if is_recent_shown {
            let limit = controls::segmented(
                "sidebar-recent-limit",
                RECENT_HOSTS_LIMITS
                    .into_iter()
                    .map(|limit| (limit, limit.to_string().into()))
                    .collect(),
                Some(recent_limit),
                |limit, _, cx| Preferences::update(cx, |prefs| prefs.recent_hosts_limit = limit),
            );
            let limit = with_reset(
                "sidebar-recent-limit-reset",
                recent_limit != Preferences::default().recent_hosts_limit,
                |_, cx| {
                    reset_to_default(cx, |p, default| {
                        p.recent_hosts_limit = default.recent_hosts_limit
                    })
                },
                limit,
                cx,
            );
            rows.push(
                row(
                    "Recent hosts",
                    Some("How many the Recent list keeps".into()),
                    limit,
                )
                .into_any_element(),
            );
        }
        let subtitle_control = with_reset(
            "sidebar-subtitle-reset",
            is_modified(cx, |p| p.host_subtitle),
            |_, cx| reset_to_default(cx, |p, default| p.host_subtitle = default.host_subtitle),
            subtitle_dropdown,
            cx,
        );
        rows.push(
            row(
                "Next to a host's name",
                Some("The grey text after each host in the sidebar".into()),
                subtitle_control,
            )
            .into_any_element(),
        );
        rows.push(switch_row(
            "sidebar-compact",
            "Compact rows",
            Some("Shorter rows fit more hosts"),
            |p| p.is_sidebar_compact,
            |p, is_on| p.is_sidebar_compact = is_on,
            cx,
        ));
        rows.push(switch_row(
            "sidebar-icons-colored",
            "Coloured host icons",
            Some("Show distro icons in their own colours in the sidebar"),
            |p| p.is_sidebar_icons_colored,
            |p, is_on| p.is_sidebar_icons_colored = is_on,
            cx,
        ));
        rows.push(switch_row(
            "sidebar-section-groups",
            "Show groups",
            Some("Folders of hosts"),
            |p| p.is_sidebar_groups_shown,
            |p, is_on| p.is_sidebar_groups_shown = is_on,
            cx,
        ));
        rows.push(switch_row(
            "sidebar-section-pinned",
            "Show pinned",
            Some("Hosts you starred"),
            |p| p.is_sidebar_pinned_shown,
            |p, is_on| p.is_sidebar_pinned_shown = is_on,
            cx,
        ));
        rows.push(switch_row(
            "sidebar-feedback",
            "Show the feedback button",
            None,
            |p| p.is_feedback_button_shown,
            |p, is_on| p.is_feedback_button_shown = is_on,
            cx,
        ));
        rows
    }
}

/// A switch row with its reset button.
fn switch_row(
    id: &'static str,
    label: &'static str,
    description: Option<&'static str>,
    get: fn(&Preferences) -> bool,
    set: fn(&mut Preferences, bool),
    cx: &App,
) -> gpui::AnyElement {
    let is_on = get(cx.global::<Preferences>());
    let switch = controls::switch(id, is_on, move |is_on, _, cx| {
        Preferences::update(cx, |prefs| set(prefs, is_on))
    });
    let control = with_reset(
        SharedString::from(format!("{id}-reset")),
        is_on != get(&Preferences::default()),
        move |_, cx| reset_to_default(cx, |prefs, default| set(prefs, get(&default))),
        switch,
        cx,
    );
    row(label, description.map(SharedString::from), control).into_any_element()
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
                message: "Theme, window, interface, sidebar and server panel settings go \
                          back to their defaults."
                    .into(),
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
        p.is_recent_hosts_shown = default.is_recent_hosts_shown;
        p.recent_hosts_limit = default.recent_hosts_limit;
        p.host_subtitle = default.host_subtitle;
        p.is_sidebar_compact = default.is_sidebar_compact;
        p.is_sidebar_icons_colored = default.is_sidebar_icons_colored;
        p.is_sidebar_groups_shown = default.is_sidebar_groups_shown;
        p.is_sidebar_pinned_shown = default.is_sidebar_pinned_shown;
        p.is_feedback_button_shown = default.is_feedback_button_shown;
        p.hidden_panel_sections = default.hidden_panel_sections;
    });
    apply_appearance(window, cx);
}

/// Repaints after many appearance settings changed at once.
pub(super) fn apply_appearance(window: &mut Window, cx: &mut App) {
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

/// Dark, Light and System as small pictures of the window in the colours each
/// would use.
fn render_theme_modes(cx: &mut Context<SettingsView>) -> gpui::Div {
    let current = cx.global::<Preferences>().theme;
    h_flex().gap(rems_from_px(16.)).children(
        [
            ThemePreference::Dark,
            ThemePreference::Light,
            ThemePreference::System,
        ]
        .into_iter()
        .enumerate()
        .map(|(ix, pref)| {
            let is_current = pref == current;
            let picture = match pref {
                ThemePreference::Dark => window_sketch(false).into_any_element(),
                ThemePreference::Light => window_sketch(true).into_any_element(),
                // Half of each: the side the system picks is the one in use.
                ThemePreference::System => h_flex()
                    .size_full()
                    .child(sketch_half(false))
                    .child(sketch_half(true))
                    .into_any_element(),
            };
            v_flex()
                .id(("theme-mode", ix))
                .focusable()
                .tab_stop(true)
                .items_center()
                .gap(rems_from_px(8.))
                .cursor_pointer()
                .text_size(rems_from_px(12.))
                .text_color(if is_current {
                    crate::theme::text()
                } else {
                    crate::theme::muted_gray()
                })
                .child(
                    div()
                        .w(rems_from_px(THUMB_WIDTH))
                        .h(rems_from_px(74.))
                        .rounded(rems_from_px(crate::theme::control_radius() + 2.))
                        .overflow_hidden()
                        .map(|el| {
                            if is_current {
                                el.border(rems_from_px(1.5))
                                    .border_color(crate::theme::accent())
                            } else {
                                el.border_1().border_color(crate::theme::border())
                            }
                        })
                        .child(picture),
                )
                .child(pref.label())
                .on_click(move |_, window, cx| set_theme_preference(pref, window, cx))
        }),
    )
}

const THUMB_WIDTH: f32 = 116.;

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
                .focusable()
                .tab_stop(true)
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

/// A window in the dark or light theme: a sidebar with rows, one selected,
/// and a page with a header block and lines.
fn window_sketch(is_light: bool) -> gpui::Div {
    let colors = crate::theme::window_sketch(is_light);
    let bar = |width: f32, color: Hsla| {
        div()
            .w(rems_from_px(width))
            .h(rems_from_px(3.))
            .rounded(rems_from_px(2.))
            .bg(color)
    };
    // overflow_hidden clips to a plain rectangle, so the picture rounds itself.
    let radius = rems_from_px(crate::theme::control_radius() + 1.);
    h_flex()
        .size_full()
        .items_stretch()
        .rounded(radius)
        .bg(colors.ground)
        .child(
            v_flex()
                .w(rems_from_px(34.))
                .flex_none()
                .rounded_l(radius)
                .bg(colors.sidebar)
                .px(rems_from_px(6.))
                .py(rems_from_px(8.))
                .gap(rems_from_px(5.))
                .child(bar(16., colors.line))
                .child(bar(22., colors.line_strong))
                .child(bar(18., colors.line))
                .child(bar(20., colors.line)),
        )
        .child(
            v_flex()
                .flex_1()
                .px(rems_from_px(8.))
                .py(rems_from_px(9.))
                .gap(rems_from_px(6.))
                .child(
                    div()
                        .h(rems_from_px(9.))
                        .rounded(rems_from_px(2.))
                        .bg(colors.line),
                )
                .child(bar(50., colors.line))
                .child(bar(40., colors.line))
                .child(bar(56., colors.line)),
        )
}

/// One half of the System picture: the left of the dark window or the right
/// of the light one.
fn sketch_half(is_light: bool) -> gpui::Div {
    div().relative().w_1_2().h_full().overflow_hidden().child(
        div()
            .absolute()
            .top_0()
            .when(!is_light, |el| el.left_0())
            .when(is_light, |el| el.right_0())
            .w(rems_from_px(THUMB_WIDTH))
            .h_full()
            .child(window_sketch(is_light)),
    )
}

/// The themes folder, export, and what went wrong reading the folder.
fn render_theme_files(cx: &mut Context<SettingsView>) -> gpui::Div {
    let problems = theme_problems(cx.default_global::<crate::theme::ThemeLibrary>());
    let buttons = h_flex()
        .gap(rems_from_px(8.))
        .child(
            controls::quiet_button("themes-folder", "Open themes folder")
                .on_click(|_, _, cx| crate::theme::open_themes_folder(cx)),
        )
        .child(
            controls::quiet_button("theme-export", "Export current theme…")
                .on_click(|_, _, cx| crate::theme::export_current_theme(cx)),
        );
    v_flex()
        .child(row("Theme files", None, buttons))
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

/// Fallback notes first, then the count and the first few skipped entries.
fn theme_problems(library: &crate::theme::ThemeLibrary) -> Option<String> {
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
fn render_translucency(cx: &App) -> gpui::Div {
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

/// Which blocks the server panel shows. The panel's own menu does the same.
fn render_panel_section_options(cx: &App) -> Vec<gpui::AnyElement> {
    PanelSection::ALL
        .into_iter()
        .enumerate()
        .map(|(ix, section)| {
            let is_shown = Preferences::is_panel_section_shown(section, cx);
            let toggle =
                controls::switch(("panel-section", ix), is_shown, move |is_shown, _, cx| {
                    Preferences::set_panel_section_shown(section, is_shown, cx)
                });
            let control = with_reset(
                ("panel-section-reset", ix),
                !is_shown,
                move |_, cx| Preferences::set_panel_section_shown(section, true, cx),
                toggle,
                cx,
            );
            row(section.label(), None, control).into_any_element()
        })
        .collect()
}

/// The interface and data font lists: every family, the default first.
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
        Select::new(&select.state)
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
    fn a_hand_edited_value_shows_between_the_steps() {
        assert_eq!(with_current([0u8, 25, 50], 33), vec![0, 25, 33, 50]);
        assert_eq!(with_current([0u8, 25, 50], 25), vec![0, 25, 50]);
        assert_eq!(with_current([1.0f32, 1.5], 2.0), vec![1.0, 1.5, 2.0]);
    }
}
