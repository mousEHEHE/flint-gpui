use gpui::prelude::*;
use gpui::{
    div, AnyElement, App, Context, Div, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    Stateful, Window,
};
use gpui_component::{button::Button, checkbox::Checkbox, h_flex, v_flex, Icon, IconName};

use crate::i18n::tr;
use crate::preferences::{Preferences, ThemePreference, UpdateChecks, UsedFeature, USED_FEATURES};
use crate::theme::ThemeLibrary;
use crate::ui::controls::{self, row, ListSelect, OpenDropdown};
use crate::ui::sync_picture::{self, sync_picture};
use crate::ui::update_service::UpdateService;
use crate::ui::{lock_screen, rems_from_px, settings, theme_preview};

const COLUMN_WIDTH: f32 = 400.;
/// Rows need room for a label and a control side by side.
const ROWS_WIDTH: f32 = 560.;
const MAX_THEME_COLUMNS: f32 = 4.;
/// Kept free on each side of the theme grid.
const THEMES_MARGIN: f32 = 80.;
const STORAGE_CARD_WIDTH: f32 = 280.;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Screen {
    Theme,
    Terminal,
    Basics,
    Features,
    Storage,
}

const SCREENS: [Screen; 5] = [
    Screen::Theme,
    Screen::Terminal,
    Screen::Basics,
    Screen::Features,
    Screen::Storage,
];

/// A step in two parts: the bottom keeps its place when the next one has the same.
struct Page {
    top: Div,
    bottom: Div,
}

pub enum OnboardingEvent {
    Finished { wants_sign_in: bool },
}

/// Shown while there is no vault, before the create screen.
pub struct OnboardingView {
    focus_handle: FocusHandle,
    screen: Screen,
    is_update_check_on: bool,
    terminal_font_select: ListSelect,
    open_dropdown: OpenDropdown,
}

impl EventEmitter<OnboardingEvent> for OnboardingView {}

impl Focusable for OnboardingView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn is_update_check_stored_on(cx: &App) -> bool {
    Preferences::update_checks(cx) == Some(UpdateChecks::OnStart)
}

impl OnboardingView {
    /// Takes no focus: `RootView` focuses the lock screen that shows.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_global::<Preferences>(|_, cx| cx.notify())
            .detach();
        cx.observe_global::<settings::InstalledTerminalFonts>(|_, cx| cx.notify())
            .detach();
        Self {
            focus_handle: cx.focus_handle(),
            screen: Screen::Theme,
            is_update_check_on: is_update_check_stored_on(cx),
            terminal_font_select: settings::terminal_font_select_state(window, cx),
            open_dropdown: OpenDropdown::default(),
        }
    }

    /// Called when the vault was deleted.
    pub fn restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_update_check_on = is_update_check_stored_on(cx);
        self.show(Screen::Theme, window, cx);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    fn show(&mut self, screen: Screen, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = screen;
        self.open_dropdown = OpenDropdown::default();
        self.focus(window, cx);
        cx.notify();
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != Screen::Theme {
            self.show(SCREENS[self.screen as usize - 1], window, cx);
        }
    }

    fn go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen == Screen::Basics && crate::update::platform().is_some() {
            self.store_update_answer(cx);
        }
        // The storage screen has its own two buttons.
        if let Some(next) = SCREENS.get(self.screen as usize + 1) {
            self.show(*next, window, cx);
        }
    }

    fn store_update_answer(&self, cx: &mut Context<Self>) {
        let answer = if self.is_update_check_on {
            UpdateChecks::OnStart
        } else {
            UpdateChecks::Manual
        };
        UpdateService::global(cx).update(cx, |service, cx| service.set_update_checks(answer, cx));
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen == Screen::Storage || event.keystroke.key != "enter" || event.is_held {
            return;
        }
        // Enter presses a focused control, so only the root may continue.
        if !self.focus_handle.is_focused(window) {
            return;
        }
        self.go_on(window, cx);
    }

    fn render_theme(&self, window: &mut Window, cx: &mut Context<Self>) -> Page {
        let mode = cx.global::<Preferences>().theme;
        let modes = [
            ThemePreference::Dark,
            ThemePreference::Light,
            ThemePreference::System,
        ];
        let mode_switch = controls::segmented(
            "onboarding-theme-mode",
            modes.map(|mode| (mode, mode.label().into())).to_vec(),
            Some(mode),
            settings::set_theme_preference,
        );

        let window_width = f32::from(window.viewport_size().width) / crate::theme::rem_scale(cx);
        let columns =
            theme_preview::columns_that_fit(window_width - 2. * THEMES_MARGIN, MAX_THEME_COLUMNS);
        let mut grids = v_flex()
            .w(rems_from_px(theme_preview::grid_width(columns)))
            .py(rems_from_px(12.))
            .gap(rems_from_px(16.));
        if mode != ThemePreference::Light {
            grids = grids.child(render_theme_grid(false, mode, cx));
        }
        if mode != ThemePreference::Dark {
            grids = grids.child(render_theme_grid(true, mode, cx));
        }

        let top = page_top()
            .child(lock_screen::header(
                tr("Welcome to flint"),
                Some(tr(
                    "Pick a look. You can change it any time in Settings. No account needed.",
                )),
            ))
            .child(mode_switch)
            .child(
                // The lines show that the list goes on where it is cut.
                lock_screen::scroll_area("onboarding-themes", grids)
                    .flex_1()
                    .border_t_1()
                    .border_b_1()
                    .border_color(crate::theme::seam()),
            );
        Page {
            top,
            bottom: self.continue_button(window, cx),
        }
    }

    fn render_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Page {
        let shape = controls::view_dropdown(
            "onboarding-cursor-shape",
            settings::cursor_shape_choices(cx),
            &self.open_dropdown,
            |this: &mut Self| &mut this.open_dropdown,
            cx,
        );
        let font =
            settings::render_terminal_font_select(&mut self.terminal_font_select, window, cx);
        let rows = vec![
            row(tr("Font"), None, font).into_any_element(),
            row(
                tr("Text size"),
                None,
                settings::render_terminal_font_size(cx),
            )
            .into_any_element(),
            row(tr("Cursor shape"), None, shape).into_any_element(),
            row(
                tr("Copy on select"),
                None,
                settings::render_copy_on_select(cx),
            )
            .into_any_element(),
        ];
        let body = v_flex()
            .w(rems_from_px(ROWS_WIDTH))
            .gap(rems_from_px(12.))
            .child(settings::render_terminal_preview(cx))
            .child(controls::group_body(rows));
        let top = page_top()
            .child(lock_screen::header(tr("Set up your terminal"), None))
            .child(lock_screen::scroll_area("onboarding-terminal", body).flex_1());
        Page {
            top,
            bottom: self.continue_button(window, cx),
        }
    }

    fn render_basics(&self, window: &mut Window, cx: &mut Context<Self>) -> Page {
        let scale = controls::view_dropdown(
            "onboarding-ui-scale",
            settings::ui_scale_choices(cx),
            &self.open_dropdown,
            |this: &mut Self| &mut this.open_dropdown,
            cx,
        );
        let mut rows = vec![row(
            tr("Interface size"),
            Some(tr("Scales the whole window. Auto follows the display.").into()),
            scale,
        )
        .into_any_element()];
        let termius_layout = controls::switch(
            "onboarding-termius-layout",
            cx.global::<Preferences>().is_termius_layout(),
            |is_on, _, cx| Preferences::update(cx, |prefs| prefs.set_termius_layout(is_on)),
        );
        rows.push(
            row(
                tr("Termius-like layout"),
                Some(tr("Tabs along the top and hosts as cards").into()),
                termius_layout,
            )
            .into_any_element(),
        );
        if crate::theme::can_blur() {
            rows.push(
                row(
                    tr("Translucency"),
                    Some(tr("How much of the desktop shows through.").into()),
                    settings::render_translucency(cx),
                )
                .into_any_element(),
            );
        }
        if crate::update::platform().is_some() {
            let view = cx.entity();
            let switch = controls::switch(
                "onboarding-update-checks",
                self.is_update_check_on,
                move |is_on, _, cx| {
                    view.update(cx, |this, cx| {
                        this.is_update_check_on = is_on;
                        cx.notify();
                    })
                },
            );
            rows.push(
                row(
                    tr("Check for updates"),
                    Some(tr("On start and every 6 hours. It sends only your OS name.").into()),
                    switch,
                )
                .into_any_element(),
            );
        }
        let body = controls::group_body(rows).w(rems_from_px(ROWS_WIDTH));
        let top = page_top()
            .child(lock_screen::header(
                tr("A few basics"),
                Some(tr("You can change these any time in Settings.")),
            ))
            .child(lock_screen::scroll_area("onboarding-basics", body).flex_1());
        Page {
            top,
            bottom: self.continue_button(window, cx),
        }
    }

    fn render_features(&self, window: &mut Window, cx: &mut Context<Self>) -> Page {
        let prefs = cx.global::<Preferences>();
        let rows = USED_FEATURES
            .iter()
            .map(|feature| render_feature(feature, (feature.is_shown)(prefs)))
            .collect();
        let body = controls::group_body(rows).w(rems_from_px(ROWS_WIDTH));
        let top = page_top()
            .child(lock_screen::header(
                tr("What do you use?"),
                Some(tr(
                    "The rest stays out of your way. You can change this any time in Settings.",
                )),
            ))
            .child(lock_screen::scroll_area("onboarding-features", body).flex_1());
        Page {
            top,
            bottom: self.continue_button(window, cx),
        }
    }

    fn render_storage(&self, window: &mut Window, cx: &mut Context<Self>) -> Page {
        let finish = |wants_sign_in| {
            cx.listener(move |_, _, _, cx| cx.emit(OnboardingEvent::Finished { wants_sign_in }))
        };
        let (keep_local, sign_in) = (finish(false), finish(true));
        let trips = sync_picture::trips(window, cx);
        let is_light = crate::theme::is_light();
        let chosen = Preferences::theme_id(is_light, cx);
        let theme = cx
            .default_global::<ThemeLibrary>()
            .preview_or_default(&chosen, is_light);
        let local_picture = theme.map(|theme| theme_preview::miniature(theme, 150.));
        let sync_picture = theme.map(|theme| sync_picture(theme, trips));
        let local = storage_card(
            h_flex().children(local_picture),
            tr("Only this computer"),
            [
                tr("No account"),
                tr("One encrypted file on your disk"),
                tr("Every feature except sync and teams"),
            ],
            controls::quiet_button("onboarding-local", tr("Keep it local"))
                .w_full()
                .on_click(keep_local),
        );
        let synced = storage_card(
            h_flex().children(sync_picture),
            tr("All your computers"),
            [
                tr("Same hosts, keys and snippets"),
                tr("Encrypted here, so our server can't read them"),
                tr("Free, and lets you join teams"),
            ],
            lock_screen::primary_button("onboarding-sign-in")
                .icon(IconName::Github)
                .child(tr("Continue with GitHub"))
                .on_click(sign_in),
        );
        let cards = h_flex()
            .items_stretch()
            .gap(rems_from_px(16.))
            .child(local)
            .child(synced);
        let top = page_top()
            .child(lock_screen::header(
                tr("Where should your hosts live?"),
                Some(tr("You can turn sync on or off later in Settings.")),
            ))
            .child(lock_screen::scroll_area("onboarding-storage", cards).flex_1());
        let bottom = lock_screen::note(
            tr("Already use flint? Continue with GitHub and your hosts come back."),
            crate::theme::muted_gray(),
        )
        .flex_none();
        Page { top, bottom }
    }

    fn continue_button(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let turn = lock_screen::turn(self.screen as usize, window, cx);
        let was_theme = turn.from == Screen::Theme as usize;
        let defaults_presence = turn.presence(self.screen == Screen::Theme, was_theme);
        // Leaves the update question open: the app asks it later.
        let use_defaults = (defaults_presence > 0.).then(|| {
            lock_screen::footer_link("onboarding-defaults", tr("Use defaults"), "")
                .opacity(defaults_presence)
                .on_click(cx.listener(|this, _, window, cx| this.show(Screen::Storage, window, cx)))
        });
        v_flex()
            .flex_none()
            .w(rems_from_px(COLUMN_WIDTH))
            .gap(rems_from_px(10.))
            .items_center()
            .child(
                lock_screen::primary_button("onboarding-continue")
                    .child(lock_screen::enter_label(tr("Continue")))
                    .on_click(cx.listener(|this, _, window, cx| this.go_on(window, cx))),
            )
            // The same height on every step, so Continue stays in one place.
            .child(h_flex().h(rems_from_px(16.)).children(use_defaults))
    }

    fn render_page(&mut self, screen: Screen, window: &mut Window, cx: &mut Context<Self>) -> Page {
        match screen {
            Screen::Theme => self.render_theme(window, cx),
            Screen::Terminal => self.render_terminal(window, cx),
            Screen::Basics => self.render_basics(window, cx),
            Screen::Features => self.render_features(window, cx),
            Screen::Storage => self.render_storage(window, cx),
        }
    }

    /// The step that shows, over the one before it while that goes away.
    fn render_steps(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let turn = lock_screen::turn(self.screen as usize, window, cx);
        // The steps after these are in other views, so nothing is left of them.
        let before = SCREENS.get(turn.from).copied().filter(|_| turn.is_on());
        let is_bottom_new = self.screen == Screen::Storage || before == Some(Screen::Storage);

        let old = before.map(|before| {
            let page = self.render_page(before, window, cx);
            page_layer(before)
                .child(turn.moved(page.top, true, window))
                .child(page.bottom.opacity(turn.presence(false, is_bottom_new)))
        });
        let page = self.render_page(self.screen, window, cx);
        let new = page_layer(self.screen)
            // A click never lands on the step that goes away.
            .occlude()
            .child(turn.moved(page.top, false, window))
            .child(page.bottom.opacity(turn.presence(true, !is_bottom_new)));
        div().relative().size_full().children(old).child(new)
    }

    fn render_footer(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let turn = lock_screen::turn(self.screen as usize, window, cx);
        let was_theme = turn.from == Screen::Theme as usize;
        let back_presence = turn.presence(self.screen != Screen::Theme, !was_theme);
        let back = (back_presence > 0.).then(|| {
            lock_screen::footer_link("onboarding-back", "", tr("Back"))
                .opacity(back_presence)
                .on_click(cx.listener(|this, _, window, cx| this.go_back(window, cx)))
        });
        lock_screen::setup_footer(self.screen as usize, back, window, cx)
    }
}

/// A title in the same place on every step, and a middle that scrolls when the window
/// is too low for it.
fn page_top() -> Div {
    v_flex()
        .w_full()
        .flex_1()
        .min_h_0()
        .gap(rems_from_px(12.))
        .items_center()
}

/// The same id coming and going, so that what is on the step keeps its scroll place.
fn page_layer(screen: Screen) -> Stateful<Div> {
    v_flex()
        .id(("onboarding-step", screen as usize))
        .absolute()
        .inset_0()
        // In the smallest window the lists end in the middle of a row, so it shows that they go on.
        .pt(rems_from_px(4.))
        .pb(rems_from_px(10.))
        .gap(rems_from_px(12.))
        .items_center()
}

/// A click anywhere on the row toggles it, up to the edges of the card.
fn render_feature(feature: &'static UsedFeature, is_shown: bool) -> AnyElement {
    let toggle =
        move |cx: &mut App| Preferences::update(cx, |prefs| (feature.set_shown)(prefs, !is_shown));
    let checkbox = Checkbox::new(feature.id)
        .checked(is_shown)
        .accessibility_label(tr(feature.title))
        .on_click(move |_, _, cx| {
            // The row would toggle it back.
            cx.stop_propagation();
            toggle(cx);
        });
    row(
        tr(feature.title),
        Some(tr(feature.description).into()),
        checkbox,
    )
    .id(format!("{}-row", feature.id))
    .mx(rems_from_px(-controls::ROW_INSET))
    .px(rems_from_px(controls::ROW_INSET))
    .cursor_pointer()
    .on_click(move |_, _, cx| toggle(cx))
    .into_any_element()
}

fn storage_card(
    picture: Div,
    title: &'static str,
    points: [&'static str; 3],
    button: Button,
) -> Div {
    v_flex()
        .w(rems_from_px(STORAGE_CARD_WIDTH))
        .p(rems_from_px(16.))
        .gap(rems_from_px(14.))
        .rounded(rems_from_px(crate::theme::control_radius() + 2.))
        .border_1()
        .border_color(crate::theme::card_edge())
        .bg(crate::theme::card())
        .child(picture.h(rems_from_px(96.)).items_center().justify_center())
        .child(
            div()
                .text_size(rems_from_px(15.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(crate::theme::text())
                .child(title),
        )
        .child(
            v_flex()
                .flex_1()
                .gap(rems_from_px(6.))
                .text_size(rems_from_px(12.))
                .text_color(crate::theme::muted_gray())
                .children(points.map(|point| {
                    h_flex()
                        .items_start()
                        .gap(rems_from_px(6.))
                        .child(
                            Icon::new(IconName::Check)
                                .size(rems_from_px(13.))
                                .mt(rems_from_px(1.))
                                .text_color(crate::theme::accent()),
                        )
                        .child(div().flex_1().min_w_0().child(point))
                })),
        )
        .child(button)
}

/// Every theme of one appearance, with a label while both are on screen.
fn render_theme_grid(is_light: bool, mode: ThemePreference, cx: &mut App) -> Div {
    let chosen = Preferences::theme_id(is_light, cx);
    let library = cx.default_global::<ThemeLibrary>();
    let current = library
        .preview_or_default(&chosen, is_light)
        .map_or(chosen.as_str(), |theme| theme.id.as_str());
    let grid = theme_preview::grid(
        &library.previews(is_light),
        current,
        theme_preview::CARD_PICTURE_WIDTH,
        theme_preview::CARD_GAP,
        move |id, _, cx| crate::theme::set_theme_choice(is_light, id.to_string(), cx),
    );
    let label = if is_light {
        tr("Light theme")
    } else {
        tr("Dark theme")
    };
    v_flex()
        .when(mode == ThemePreference::System, |el| {
            el.child(controls::group_label(label))
        })
        .child(grid)
}

impl Render for OnboardingView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.render_steps(window, cx);
        let footer = self.render_footer(window, cx);
        lock_screen::screen(content, Some(footer), window)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_step_to_the_first_vault_has_its_own_dot() {
        for (ix, screen) in SCREENS.into_iter().enumerate() {
            assert_eq!(screen as usize, ix);
        }
        assert_eq!(lock_screen::PASSWORD_STEP, SCREENS.len());
        assert_eq!(lock_screen::PHRASE_STEP, lock_screen::PASSWORD_STEP + 1);
        assert_eq!(lock_screen::SETUP_STEPS, lock_screen::PHRASE_STEP + 1);
    }
}
