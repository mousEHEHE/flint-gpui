use gpui::prelude::*;
use gpui::{
    div, AnyElement, App, Context, Div, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    Stateful, Window,
};
use gpui_component::{button::Button, h_flex, v_flex, Icon, IconName};

use crate::i18n::tr;
use crate::preferences::{Preferences, ThemePreference};
use crate::theme::ThemeLibrary;
use crate::ui::controls;
use crate::ui::sync_picture::{self, sync_picture};
use crate::ui::update_service::UpdateService;
use crate::ui::{lock_screen, rems_from_px, settings, theme_preview};

const COLUMN_WIDTH: f32 = 400.;
const LAYOUT_PICTURE_WIDTH: f32 = 264.;
const LAYOUT_GAP: f32 = 24.;
/// The rest are in Settings: nobody compares a dozen themes before the first host.
const SHOWN_THEMES: usize = 4;
const THEME_GAP: f32 = 16.;
/// The row of themes is as wide as the two layouts over it.
const THEME_PICTURE_WIDTH: f32 = (2. * LAYOUT_PICTURE_WIDTH + LAYOUT_GAP
    - (SHOWN_THEMES as f32 - 1.) * THEME_GAP)
    / SHOWN_THEMES as f32;
const STORAGE_CARD_WIDTH: f32 = 280.;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Screen {
    Look,
    Storage,
}

const SCREENS: [Screen; 2] = [Screen::Look, Screen::Storage];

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
}

impl EventEmitter<OnboardingEvent> for OnboardingView {}

impl Focusable for OnboardingView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl OnboardingView {
    /// Takes no focus: `RootView` focuses the lock screen that shows.
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.observe_global::<Preferences>(|_, cx| cx.notify())
            .detach();
        Self {
            focus_handle: cx.focus_handle(),
            screen: Screen::Look,
        }
    }

    /// Called when the vault was deleted.
    pub fn restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show(Screen::Look, window, cx);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    fn show(&mut self, screen: Screen, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = screen;
        self.focus(window, cx);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The storage screen has its own two buttons.
        if self.screen == Screen::Storage || event.keystroke.key != "enter" || event.is_held {
            return;
        }
        // Enter presses a focused control, so only the root may continue.
        if !self.focus_handle.is_focused(window) {
            return;
        }
        self.show(Screen::Storage, window, cx);
    }

    fn render_look(&self, cx: &mut Context<Self>) -> Page {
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
        let body = v_flex()
            .py(rems_from_px(4.))
            .gap(rems_from_px(20.))
            .items_center()
            .child(render_layouts(cx))
            .child(mode_switch)
            .child(render_themes(cx));
        let top = page_top()
            .child(lock_screen::header(
                tr("Welcome to flint"),
                Some(tr("Pick a look. You can change it any time in Settings.")),
            ))
            .child(lock_screen::scroll_area("onboarding-look", body).flex_1());
        let bottom = div().flex_none().w(rems_from_px(COLUMN_WIDTH)).child(
            lock_screen::primary_button("onboarding-continue")
                .child(lock_screen::enter_label(tr("Continue")))
                .on_click(
                    cx.listener(|this, _, window, cx| this.show(Screen::Storage, window, cx)),
                ),
        );
        Page { top, bottom }
    }

    fn render_storage(&self, window: &mut Window, cx: &mut Context<Self>) -> Page {
        let finish = |wants_sign_in| {
            cx.listener(move |_, _, _, cx| {
                // One more question right after the setup would be a step of it.
                UpdateService::global(cx).update(cx, |service, _| service.postpone_question());
                cx.emit(OnboardingEvent::Finished { wants_sign_in })
            })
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
            [tr("No account"), tr("One encrypted file on your disk")],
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

    fn render_page(&mut self, screen: Screen, window: &mut Window, cx: &mut Context<Self>) -> Page {
        match screen {
            Screen::Look => self.render_look(cx),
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
        let was_look = turn.from == Screen::Look as usize;
        let back_presence = turn.presence(self.screen != Screen::Look, !was_look);
        let back = (back_presence > 0.).then(|| {
            lock_screen::footer_link("onboarding-back", "", tr("Back"))
                .opacity(back_presence)
                .on_click(cx.listener(|this, _, window, cx| this.show(Screen::Look, window, cx)))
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

/// The two layouts of the window, in the colours of the theme that shows.
fn render_layouts(cx: &mut App) -> Div {
    let is_on_top = cx.global::<Preferences>().is_termius_layout();
    let is_light = crate::theme::is_light();
    let chosen = Preferences::theme_id(is_light, cx);
    let theme = cx
        .default_global::<ThemeLibrary>()
        .preview_or_default(&chosen, is_light);
    let Some(theme) = theme else { return div() };
    let layouts = [
        (false, "layout-side", tr("Tabs on the side")),
        (true, "layout-top", tr("Tabs on top, like Termius")),
    ];
    h_flex()
        .gap(rems_from_px(LAYOUT_GAP - 2. * theme_preview::CARD_EDGE))
        .children(layouts.map(|(is_termius, id, label)| {
            let picture = match is_termius {
                true => theme_preview::miniature_on_top(theme, LAYOUT_PICTURE_WIDTH),
                false => theme_preview::miniature(theme, LAYOUT_PICTURE_WIDTH),
            };
            let is_current = is_termius == is_on_top;
            theme_preview::card(id, theme, picture, LAYOUT_PICTURE_WIDTH, label, is_current)
                .on_click(move |_, _, cx| {
                    Preferences::update(cx, |prefs| prefs.set_termius_layout(is_termius))
                })
        }))
}

/// The first themes of the appearance that shows.
fn render_themes(cx: &mut App) -> Div {
    let is_light = crate::theme::is_light();
    let chosen = Preferences::theme_id(is_light, cx);
    let library = cx.default_global::<ThemeLibrary>();
    let current = library
        .preview_or_default(&chosen, is_light)
        .map_or(chosen.as_str(), |theme| theme.id.as_str());
    let mut themes = library.previews(is_light);
    themes.truncate(SHOWN_THEMES);
    theme_preview::grid(
        &themes,
        current,
        THEME_PICTURE_WIDTH,
        THEME_GAP,
        move |id, _, cx| crate::theme::set_theme_choice(is_light, id.to_string(), cx),
    )
}

fn storage_card(
    picture: Div,
    title: &'static str,
    points: [&'static str; 2],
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
