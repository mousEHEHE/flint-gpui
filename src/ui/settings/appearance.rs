use gpui::prelude::*;
use gpui::{div, App, Context, Entity, SharedString, Window};
use gpui_component::{
    h_flex,
    slider::{Slider, SliderEvent, SliderState},
    v_flex, ActiveTheme as _, IconName,
};

use crate::core_errors::tr_error;
use crate::i18n::{self, tr, Language, TRANSLATIONS};
use crate::preferences::{
    AppIcon, HostListStyle, Pane, Preferences, TabsPlacement, TerminalScheme, ThemePreference,
    DEFAULT_UI_FONT_SIZE, MAX_PANE_TRANSPARENCY,
};
use crate::theme::ThemeLibrary;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::context_menu::{ContextMenuItem, PopoverMenu};
use crate::ui::rems_from_px;
use crate::ui::theme_preview;
use crate::{key, trf, trn};

use super::common::{
    count_set, findable, is_modified, note_line, reset_to_default, row, with_reset,
};
use super::view::{InstalledTerminalFonts, SettingsView};
use super::SettingsSection;
use crate::ui::controls::{self, group, Choice, SelectChoice, TabStop as _};

pub(super) const PANES: [(Pane, &str); 4] = [
    (Pane::Sidebar, key!("Sidebar")),
    (Pane::Content, key!("Content")),
    (Pane::SidePanel, key!("Side panel")),
    (Pane::Terminal, key!("Terminal")),
];

impl SettingsView {
    pub(super) fn render_appearance(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        v_flex()
            .child(group(tr("Theme"), self.render_theme_rows(cx)))
            .child(group(tr("Layout"), render_layout_rows(cx)))
            .child(group(
                tr("Interface"),
                self.render_interface_rows(window, cx),
            ))
            .child(self.render_advanced(window, cx))
    }

    fn render_theme_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mode = cx.global::<Preferences>().theme;
        let modes = [
            ThemePreference::Dark,
            ThemePreference::Light,
            ThemePreference::System,
        ];
        let mode_switch = controls::segmented(
            "theme-mode",
            modes.map(|mode| (mode, mode.label().into())).to_vec(),
            Some(mode),
            set_theme_preference,
        );
        // Whether each grid is the light one.
        let grids: &[bool] = match mode {
            ThemePreference::Dark => &[false],
            ThemePreference::Light => &[true],
            ThemePreference::System => &[false, true],
        };
        let is_open = self.is_every_theme_shown;
        let (mut shown, mut others) = (Vec::new(), Vec::new());
        for is_light in grids.iter().copied() {
            let chosen = Preferences::theme_id(is_light, cx);
            let library = cx.default_global::<ThemeLibrary>();
            let current = library
                .preview_or_default(&chosen, is_light)
                .map_or(chosen.as_str(), |theme| theme.id.as_str());
            let mut themes = library.previews(is_light);
            themes.sort_by_key(|theme| {
                FIRST_THEMES
                    .iter()
                    .position(|id| theme.id == *id)
                    .unwrap_or(FIRST_THEMES.len())
            });
            let (first, rest) = split_themes(themes, is_open, |theme| theme.id == current);
            let label = (grids.len() > 1).then(|| theme_label(is_light));
            shown.push(findable(
                theme_label(is_light),
                theme_cards(label, &first, current, is_light),
            ));
            if !rest.is_empty() {
                others.push(theme_cards(label, &rest, current, is_light));
            }
        }

        let mut rows = vec![v_flex()
            .child(row(tr("Mode"), None, mode_switch))
            .children(shown)
            .children(terminal_scheme_note(cx))
            .into_any_element()];
        if !others.is_empty() {
            let grids = grids.to_vec();
            let is_changed = grids.iter().any(|is_light| {
                Preferences::theme_id(*is_light, cx) != default_theme_id(*is_light)
            });
            let toggle = controls::quiet_button(
                "other-themes-toggle",
                if is_open { tr("Hide") } else { tr("Show") },
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.is_every_theme_shown = !this.is_every_theme_shown;
                cx.notify();
            }));
            let control = with_reset(
                "theme-reset",
                is_changed,
                move |_, cx| {
                    for is_light in grids.iter().copied() {
                        crate::theme::set_theme_choice(is_light, default_theme_id(is_light), cx);
                    }
                },
                toggle,
                cx,
            );
            rows.push(
                v_flex()
                    .child(row(tr("Other themes"), None, control))
                    .when(is_open, |el| el.children(others))
                    .into_any_element(),
            );
        }
        rows.push(self.render_theme_files(cx).into_any_element());
        if crate::theme::can_blur() {
            rows.push(self.render_transparency(cx).into_any_element());
        }
        rows
    }

    /// The slider follows the preference, like those of the panes.
    fn render_transparency(&self, cx: &mut Context<Self>) -> gpui::Div {
        let amount = Preferences::translucency(cx);
        let control = with_reset(
            "translucency-reset",
            is_modified(cx, |p| p.translucency),
            |window, cx| {
                let amount = Preferences::default().translucency;
                crate::theme::set_translucency(amount, window, cx)
            },
            slider_control(
                "translucency",
                &self.transparency_slider,
                if amount == 0 {
                    tr("Off").into()
                } else {
                    format!("{amount}%").into()
                },
                false,
                move |step, window, cx| {
                    crate::theme::set_translucency(amount.saturating_add_signed(step), window, cx)
                },
                cx,
            ),
            cx,
        );
        row(tr("Window transparency"), None, control)
    }

    fn render_advanced(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        // Before a slider is drawn, so that Reset and a theme reload move it too.
        self.sync_sliders(window, cx);
        let mut rows = Vec::new();
        if crate::theme::can_blur() {
            let title = row(
                tr("Adjust panes separately"),
                Some(tr("The same number looks the same on every pane").into()),
                with_reset(
                    "pane-translucency-reset",
                    Preferences::pane_transparency(cx).is_any_set(),
                    |_, cx| crate::theme::reset_pane_transparency(cx),
                    div(),
                    cx,
                ),
            );
            rows.push(title.into_any_element());
            rows.extend(self.render_pane_sliders(cx));
        }
        rows.push(self.render_mono_font_row(window, cx));
        let changed = advanced_changes(cx.global::<Preferences>(), crate::theme::can_blur());
        let reset_all = render_reset_all(cx);
        self.advanced_group(SettingsSection::Appearance, changed, rows, reset_all, cx)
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
            tr("Bundled (Cascadia Code)"),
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
            controls::font_dropdown(&self.data_font_select, "data-font-select", window, cx),
            cx,
        );
        row(
            tr("Monospaced font"),
            Some(tr("Addresses, paths and file sizes in lists and panels").into()),
            data_font_control,
        )
        .into_any_element()
    }

    fn sync_sliders(&self, window: &mut Window, cx: &mut Context<Self>) {
        let transparency = [(&self.transparency_slider, Preferences::translucency(cx))];
        let panes: Vec<_> = self
            .pane_sliders
            .iter()
            .map(|(pane, state)| (state, crate::theme::pane_transparency(*pane, cx)))
            .collect();
        for (state, amount) in transparency.into_iter().chain(panes) {
            if slider_amount(state.read(cx).value().start()) != amount {
                state.update(cx, |state, cx| {
                    state.set_value(f32::from(amount), window, cx)
                });
            }
        }
    }

    fn render_pane_sliders(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let is_master_off = Preferences::translucency(cx) == 0;
        PANES
            .iter()
            .zip(&self.pane_sliders)
            .map(|((pane, label), (_, state))| {
                let amount = crate::theme::pane_transparency(*pane, cx);
                let control = slider_control(
                    label,
                    state,
                    format!("{amount}%").into(),
                    is_master_off,
                    move |step, _, cx| {
                        let amount = amount.saturating_add_signed(step);
                        crate::theme::set_pane_transparency(
                            *pane,
                            amount.min(MAX_PANE_TRANSPARENCY),
                            cx,
                        )
                    },
                    cx,
                );
                row(tr(label), None, control).into_any_element()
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
                tr("System default")
            } else {
                tr("Inter (default)")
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
            controls::font_dropdown(&self.ui_font_select, "ui-font-select", window, cx),
            cx,
        );

        let mut rows = vec![
            row(tr("Language"), language_note(), self.render_language(cx)).into_any_element(),
            row(tr("Scale"), None, scale_control).into_any_element(),
            row(tr("Font"), None, ui_font_control).into_any_element(),
            row(tr("Text size"), None, size_control).into_any_element(),
        ];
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
            rows.push(row(tr("App icon"), None, icons).into_any_element());
        }
        rows
    }

    /// Each language under its own name, so that anyone finds the way back.
    fn render_language(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = cx.global::<Preferences>().language;
        let choice = |language: Language, name: &'static str| {
            Choice::new(name, language == current, move |window, cx| {
                Preferences::update(cx, |prefs| prefs.language = language);
                apply_language(window, cx);
            })
        };
        let mut choices = vec![
            choice(Language::System, tr("System")),
            choice(Language::English, "English"),
        ];
        let translations = TRANSLATIONS.iter();
        choices.extend(translations.map(|known| choice(known.language, known.name)));
        self.dropdown("ui-language", choices, cx)
    }

    /// The themes folder, import, copy, share, and what went wrong reading the folder.
    fn render_theme_files(&self, cx: &mut Context<Self>) -> gpui::Div {
        let problems = theme_problems(cx.default_global::<ThemeLibrary>());
        let import = controls::quiet_button("theme-import", tr("Import…"))
            .on_click(cx.listener(|this, _, window, cx| this.import_theme(window, cx)));
        let control = h_flex()
            .gap(rems_from_px(8.))
            .child(import)
            .child(self.render_theme_menu(cx));
        v_flex()
            .child(row(tr("Your themes"), None, control))
            .children(note_line(&self.theme_file_note))
            .when_some(problems, |el, text| {
                el.child(
                    div()
                        .pb(rems_from_px(10.))
                        .text_size(rems_from_px(12.))
                        .text_color(crate::theme::warning())
                        .child(text),
                )
            })
    }

    fn render_theme_menu(&self, cx: &mut Context<Self>) -> PopoverMenu {
        const MENU: &str = "theme-menu";
        let is_open = self.open_dropdown.is_open(MENU);
        let view = cx.entity();
        let close = move |cx: &mut App| {
            view.update(cx, |this, cx| {
                this.open_dropdown.set_open(MENU.into(), false);
                cx.notify();
            })
        };
        let item = |id: &'static str,
                    label: &'static str,
                    pick: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let (view, close) = (cx.entity(), close.clone());
            ContextMenuItem::new(id, label, move |_, window, cx| {
                close(cx);
                view.update(cx, |this, cx| pick(this, window, cx));
            })
        };
        let items = [
            item("themes-folder", tr("Open themes folder"), |_, _, cx| {
                crate::theme::open_themes_folder(cx)
            }),
            item(
                "theme-duplicate",
                tr("Duplicate & edit"),
                Self::duplicate_theme,
            ),
            item("theme-share", tr("Share…"), Self::share_theme),
        ];
        let trigger =
            controls::icon_button("theme-menu-trigger", IconName::Ellipsis.into(), false, cx)
                .bg(crate::theme::element())
                .border_1()
                .border_color(controls::control_edge())
                .text_color(crate::theme::text())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_dropdown.set_open(MENU.into(), !is_open);
                    cx.notify();
                }));
        PopoverMenu::new(MENU, is_open, trigger)
            .items(items)
            .on_dismiss(move |_, _, cx| close(cx))
    }
}

/// The first row sets the two under it at once.
fn render_layout_rows(cx: &App) -> Vec<gpui::AnyElement> {
    let prefs = cx.global::<Preferences>();
    let termius = controls::switch(
        "termius-layout",
        prefs.is_termius_layout(),
        |is_on, _, cx| Preferences::update(cx, |prefs| prefs.set_termius_layout(is_on)),
    );
    let tabs = controls::segmented(
        "tabs-placement",
        TabsPlacement::ALL
            .map(|place| (place, place.label().into()))
            .to_vec(),
        Some(prefs.tabs_placement),
        |place, _, cx| Preferences::update(cx, |prefs| prefs.tabs_placement = place),
    );
    let hosts = controls::segmented(
        "host-list-style",
        HostListStyle::ALL
            .map(|style| (style, style.label().into()))
            .to_vec(),
        Some(prefs.host_list_style),
        |style, _, cx| Preferences::update(cx, |prefs| prefs.host_list_style = style),
    );
    vec![
        row(
            tr("Termius-like layout"),
            Some(tr("Tabs along the top and hosts as cards").into()),
            termius,
        )
        .into_any_element(),
        row(tr("Tabs"), None, tabs).into_any_element(),
        row(tr("Host list"), None, hosts).into_any_element(),
    ]
}

/// Offered before the other built-in themes, the dark ones and the light ones.
const FIRST_THEMES: [&str; 8] = [
    "glass-dark",
    "graphite",
    "midnight",
    "nord",
    "glass-light",
    "github-light",
    "one-light",
    "paper",
];
/// As many cards as fit in one row of the page.
const SHOWN_THEMES: usize = 4;
/// One of four pictures across the page.
const PICTURE_WIDTH: f32 = 141.;

/// The themes always in view and the rest, behind "Show". While the rest is hidden the
/// current one takes the last place in view; with all of them open nothing moves on a pick.
fn split_themes<T: Copy>(
    mut themes: Vec<T>,
    is_open: bool,
    is_current: impl Fn(T) -> bool,
) -> (Vec<T>, Vec<T>) {
    let current = themes.iter().position(|theme| is_current(*theme));
    if let Some(at) = current.filter(|at| !is_open && *at >= SHOWN_THEMES) {
        themes.swap(SHOWN_THEMES - 1, at);
    }
    let rest = themes.split_off(themes.len().min(SHOWN_THEMES));
    (themes, rest)
}

fn theme_label(is_light: bool) -> &'static str {
    if is_light {
        tr("Light theme")
    } else {
        tr("Dark theme")
    }
}

fn theme_cards(
    label: Option<&'static str>,
    themes: &[&crate::theme::ThemePreview],
    current: &str,
    is_light: bool,
) -> gpui::Div {
    let label = label.map(|label| {
        div()
            .pb(rems_from_px(8.))
            .text_size(rems_from_px(12.))
            .text_color(crate::theme::muted_gray())
            .child(label)
    });
    let grid = theme_preview::grid(themes, current, PICTURE_WIDTH, 14., move |id, _, cx| {
        crate::theme::set_theme_choice(is_light, id.to_string(), cx)
    });
    v_flex()
        .pt(rems_from_px(4.))
        .pb(rems_from_px(12.))
        .children(label)
        .child(grid)
}

/// A slider and its value. The library's slider takes no keys, so left and right move it here.
fn slider_control(
    id: &'static str,
    state: &Entity<SliderState>,
    value: SharedString,
    is_disabled: bool,
    on_step: impl Fn(i8, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let knob = cx.theme().switch_thumb;
    h_flex()
        .id(id)
        .gap(rems_from_px(12.))
        .items_center()
        .rounded(rems_from_px(crate::theme::control_radius()))
        .border_1()
        .border_color(gpui::transparent_black())
        .when(!is_disabled, |el| {
            el.tab_stop_ring().on_key_down(move |event, window, cx| {
                let step = match event.keystroke.key.as_str() {
                    "left" => -5,
                    "right" => 5,
                    _ => return,
                };
                cx.stop_propagation();
                on_step(step, window, cx);
            })
        })
        .child(
            Slider::new(state)
                .disabled(is_disabled)
                .bg(crate::theme::accent())
                .text_color(knob)
                .w(rems_from_px(150.)),
        )
        .child(
            div()
                .min_w(rems_from_px(38.))
                .whitespace_nowrap()
                .text_right()
                .text_size(rems_from_px(13.))
                .text_color(crate::theme::text())
                .child(value),
        )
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
                None => trf!(
                    "Auto ({percent})",
                    percent = percent(crate::theme::auto_ui_scale_now())
                ),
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
    let button = controls::danger_button("appearance-reset-all", tr("Reset all"), true, cx)
        .on_click(|_, window, cx| {
            let question = Question {
                title: tr("Reset all appearance settings?").into(),
                message: tr("Theme, window and interface settings go back to their defaults.")
                    .into(),
                preview: None,
                confirm_label: tr("Reset").into(),
                is_danger: true,
            };
            confirm_dialog::ask(question, window, cx, reset_appearance);
        });
    row(tr("Reset all appearance settings"), None, button)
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
        p.tabs_placement = default.tabs_placement;
        p.host_list_style = default.host_list_style;
    });
    apply_appearance(window, cx);
}

/// Repaints after many appearance settings changed at once.
pub(crate) fn apply_appearance(window: &mut Window, cx: &mut App) {
    crate::theme::apply_fonts(cx);
    let theme = cx.global::<Preferences>().theme;
    crate::theme::apply_preference(theme, Some(window), cx);
    crate::theme::apply_window_background(window, cx);
    crate::app_icon::apply(cx);
    crate::theme::apply_ui_scale(cx);
}

/// Applies a theme choice everywhere and remembers it.
pub(crate) fn set_theme_preference(pref: ThemePreference, window: &mut Window, cx: &mut App) {
    Preferences::update(cx, |prefs| prefs.theme = pref);
    crate::theme::apply_preference(pref, Some(window), cx);
    crate::theme::apply_window_background(window, cx);
}

/// Why the terminal stays the same after a theme change.
fn terminal_scheme_note(cx: &App) -> Option<gpui::Div> {
    let scheme = Preferences::terminal_scheme(cx);
    (scheme != TerminalScheme::FollowTheme).then(|| {
        controls::description_text(trf!(
            "The terminal keeps its own colours ({scheme}). Change that in Settings, Terminal, \
             Colors.",
            scheme = scheme.label()
        ))
        .pb(rems_from_px(12.))
    })
}

/// Names the row in English too, for someone who cannot read the language it is in.
fn language_note() -> Option<SharedString> {
    (i18n::code() != "en").then(|| "Language".into())
}

pub(super) fn apply_language(window: &mut Window, cx: &mut App) {
    i18n::set(cx.global::<Preferences>().language);
    // The app menu is made again with the keys.
    crate::ui::keymap::apply(cx);
    gpui_component::Root::update(window, cx, |root, _, _| {
        root.text_style().font_fallbacks = crate::theme::font_fallbacks();
    });
    cx.refresh_windows();
}

/// Auto and each icon as a small picture, marked like the theme cards.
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
            let picture = crate::app_icon::picture(crate::app_icon::asset_path(icon), 40.);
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
                        .child(picture),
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
    let mut lines: Vec<String> = library.notes.iter().map(tr_error).collect();
    if !library.warnings.is_empty() {
        let shown: Vec<String> = library
            .warnings
            .iter()
            .take(3)
            .map(|w| match w.key.as_str() {
                "" => format!("{} {}", w.file, tr_error(&w.reason)),
                key => format!("{}: \"{key}\" {}", w.file, tr_error(&w.reason)),
            })
            .collect();
        lines.push(trn!(
            library.warnings.len(),
            "{count} problem in theme files, skipped: {shown}",
            "{count} problems in theme files, skipped: {shown}",
            shown = shown.join("; ")
        ));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn slider_amount(value: f32) -> u8 {
    value.round().clamp(0., f32::from(MAX_PANE_TRANSPARENCY)) as u8
}

/// Changes the window on every drag step that moves the value.
pub(super) fn transparency_slider(
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> Entity<SliderState> {
    let amount = Preferences::translucency(cx);
    let state = cx.new(|_| {
        SliderState::new()
            .min(0.)
            .max(100.)
            .step(1.)
            .default_value(f32::from(amount))
    });
    cx.subscribe_in(&state, window, |_, _, event: &SliderEvent, window, cx| {
        let SliderEvent::Change(value) = event else {
            return;
        };
        let amount = slider_amount(value.start());
        if Preferences::translucency(cx) != amount {
            crate::theme::set_translucency(amount, window, cx);
        }
    })
    .detach();
    state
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
                    0 => tr("Off").to_string(),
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
    fn the_current_theme_is_always_in_view() {
        let all: Vec<u8> = (0..7).collect();
        let split = |is_open, current| split_themes(all.clone(), is_open, |n| n == current);
        assert_eq!(split(false, 2), (vec![0, 1, 2, 3], vec![4, 5, 6]));
        assert_eq!(split(false, 5), (vec![0, 1, 2, 5], vec![4, 3, 6]));
        assert_eq!(split(true, 5), (vec![0, 1, 2, 3], vec![4, 5, 6]));
        assert_eq!(
            split_themes(vec![0, 1], false, |n| n == 1),
            (vec![0, 1], vec![])
        );
    }

    #[test]
    fn a_hand_edited_value_shows_between_the_steps() {
        assert_eq!(with_current([0u8, 25, 50], 33), vec![0, 25, 33, 50]);
        assert_eq!(with_current([0u8, 25, 50], 25), vec![0, 25, 50]);
        assert_eq!(with_current([1.0f32, 1.5], 2.0), vec![1.0, 1.5, 2.0]);
    }
}
