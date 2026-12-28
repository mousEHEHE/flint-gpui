use gpui::prelude::*;
use gpui::{div, AnyElement, App, Context, Entity, FocusHandle, Focusable, Window};
use gpui_component::{
    button::Button,
    h_flex,
    input::{InputEvent, InputState, Textarea, TextareaState},
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
};
use secrecy::SecretString;
use zeroize::Zeroizing;

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::preferences::{Preferences, RememberUnlock};
use crate::touch_id::{self, TouchIdError, METHOD_NAME};
use crate::trf;
use crate::ui::rems_from_px;
use crate::ui::{controls, lock_screen, VaultState};

const RECOVERY_WORD_COUNT: usize = 24;

/// What has to be typed before a locked vault can be deleted. There is no
/// password to ask for: this is for someone who lost it.
const DELETE_WORD: &str = "DELETE";

fn is_delete_confirmed(typed: &str) -> bool {
    typed.trim() == DELETE_WORD
}

/// Why the recovery form cannot be submitted yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecoveryProblem {
    WordCount,
    EmptyPassword,
    EmptyConfirmation,
    PasswordMismatch,
}

impl RecoveryProblem {
    fn message(self) -> &'static str {
        match self {
            Self::WordCount => tr("Enter all 24 words of the recovery phrase."),
            Self::EmptyPassword => tr("Choose a new password."),
            Self::EmptyConfirmation => tr("Type the new password again to confirm it."),
            Self::PasswordMismatch => tr("Passwords do not match."),
        }
    }
}

fn recovery_word_count(phrase: &str) -> usize {
    phrase.split_whitespace().count()
}

/// The first thing wrong with the recovery form, or `None` when it can be sent.
fn recovery_problem(
    phrase: &str,
    new_password: &str,
    confirmation: &str,
) -> Option<RecoveryProblem> {
    if recovery_word_count(phrase) != RECOVERY_WORD_COUNT {
        return Some(RecoveryProblem::WordCount);
    }
    if new_password.is_empty() {
        return Some(RecoveryProblem::EmptyPassword);
    }
    if confirmation.is_empty() {
        return Some(RecoveryProblem::EmptyConfirmation);
    }
    if new_password != confirmation {
        return Some(RecoveryProblem::PasswordMismatch);
    }
    None
}

enum Step {
    PasswordForm,
    PasswordWorking,
    TouchIdWorking,
    RememberedWorking,
    RecoveryForm,
    RecoveryWorking,
    DeleteForm,
}

pub struct UnlockView {
    focus_handle: FocusHandle,
    vault_state: Entity<VaultState>,
    step: Step,
    password: Entity<InputState>,
    phrase_input: Entity<TextareaState>,
    new_password: Entity<InputState>,
    confirm_password: Entity<InputState>,
    delete_word: Entity<InputState>,
    error: Option<String>,
    /// Shown as a red field border and a text until the user types.
    is_password_wrong: bool,
    /// Asked of the system each time the screen shows, not on every frame.
    is_touch_id_available: bool,
    /// The "next time" box under the password, shown while the setting is off.
    is_touch_id_wanted: bool,
    /// Flint started before Windows Hello said whether it is there.
    is_touch_id_offer_waiting: bool,
}

impl Focusable for UnlockView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl UnlockView {
    pub fn new(
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("Master password"))
                .masked(true)
        });
        let phrase_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .submit_on_enter(true)
                .placeholder(tr("Recovery phrase"))
        });
        let new_password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("New password"))
                .masked(true)
        });
        let confirm_password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("Confirm new password"))
                .masked(true)
        });

        let delete_word = cx.new(|cx| {
            InputState::new(window, cx).placeholder(trf!(
                "Type {DELETE_WORD} to confirm",
                DELETE_WORD = DELETE_WORD
            ))
        });

        cx.subscribe_in(
            &password,
            window,
            |this, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::PressEnter { .. } if matches!(this.step, Step::PasswordForm) => {
                        this.submit_password(window, cx)
                    }
                    // The red border describes what was typed before.
                    InputEvent::Change => {
                        this.is_password_wrong = false;
                        cx.notify();
                    }
                    _ => {}
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &phrase_input,
            window,
            |this, _, event: &InputEvent, window, cx| this.on_recovery_event(event, window, cx),
        )
        .detach();

        cx.subscribe_in(
            &new_password,
            window,
            |this, _, event: &InputEvent, window, cx| this.on_recovery_event(event, window, cx),
        )
        .detach();

        cx.subscribe_in(
            &confirm_password,
            window,
            |this, _, event: &InputEvent, window, cx| this.on_recovery_event(event, window, cx),
        )
        .detach();

        cx.subscribe(&delete_word, Self::on_delete_input).detach();

        let availability = touch_id::availability();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(is_available) = availability.recv().await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.on_touch_id_availability(is_available, window, cx)
            })
            .ok();
        })
        .detach();

        Self {
            focus_handle: cx.focus_handle(),
            vault_state,
            step: Step::PasswordForm,
            password,
            phrase_input,
            new_password,
            confirm_password,
            delete_word,
            error: None,
            is_password_wrong: false,
            is_touch_id_available: touch_id::is_available(),
            // Off by default so an opt-out in Settings is never undone.
            is_touch_id_wanted: false,
            is_touch_id_offer_waiting: false,
        }
    }

    /// Put the cursor in the password field. Called by `RootView` whenever the
    /// unlock screen appears so the user can type straight away.
    pub fn focus_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_touch_id_available = touch_id::is_available();
        self.password
            .update(cx, |state, cx| state.focus(window, cx));
    }

    fn can_use_touch_id(&self, cx: &App) -> bool {
        self.is_touch_id_available && Preferences::is_touch_id_enabled(cx)
    }

    fn can_offer_touch_id(&self, cx: &App) -> bool {
        self.is_touch_id_available && !Preferences::is_touch_id_enabled(cx)
    }

    /// At the start of flint: a remembered unlock first, then the finger.
    pub fn unlock_on_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if Preferences::remember_unlock(cx) == RememberUnlock::Never {
            touch_id::forget_remembered();
            self.offer_touch_id(window, cx);
            return;
        }
        self.step = Step::RememberedWorking;
        cx.notify();
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.try_send(touch_id::open_remembered_vault());
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(manager) = rx.recv().await else { return };
            this.update_in(cx, |this, window, cx| {
                this.step = Step::PasswordForm;
                cx.notify();
                let Some(manager) = manager else {
                    this.offer_touch_id(window, cx);
                    return;
                };
                tracing::info!("vault unlocked with the remembered key");
                this.vault_state.update(cx, |vs, cx| {
                    *vs = VaultState::Unlocked { manager };
                    cx.notify();
                });
            })
            .ok();
        })
        .detach();
    }

    fn offer_touch_id(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_use_touch_id(cx) {
            self.unlock_with_touch_id(window, cx);
        } else {
            self.is_touch_id_offer_waiting = true;
        }
    }

    fn on_touch_id_availability(
        &mut self,
        is_available: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_touch_id_available = is_available;
        cx.notify();
        if std::mem::take(&mut self.is_touch_id_offer_waiting)
            && matches!(self.step, Step::PasswordForm)
        {
            self.offer_touch_id(window, cx);
        }
    }

    /// Back to an empty password form. `RootView` calls this once the vault
    /// opens: this view lives for the whole run and shows again on every lock,
    /// so it must not still hold the master password or a spinner by then.
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step = Step::PasswordForm;
        self.error = None;
        self.is_password_wrong = false;
        self.is_touch_id_offer_waiting = false;
        // A tick from an earlier unlock would turn the feature back on after the
        // user turned it off in Settings.
        self.is_touch_id_wanted = false;
        self.password
            .update(cx, |state, cx| state.set_masked(true, window, cx));
        self.phrase_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        for input in [
            &self.password,
            &self.new_password,
            &self.confirm_password,
            &self.delete_word,
        ] {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
        cx.notify();
    }

    fn submit_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pw = self.password.read(cx).value().to_string();
        self.is_password_wrong = false;

        if pw.is_empty() {
            self.error = Some(tr("Password cannot be empty.").into());
            self.password
                .update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
            return;
        }

        self.step = Step::PasswordWorking;
        self.error = None;
        cx.notify();
        let is_enabling_touch_id = self.can_offer_touch_id(cx) && self.is_touch_id_wanted;

        let (tx, rx) = async_channel::bounded::<
            Result<crate::vault::VaultManager, crate::vault::VaultError>,
        >(1);

        std::thread::spawn(move || {
            let result = (|| -> Result<_, crate::vault::VaultError> {
                let path = crate::vault::default_vault_path()?;
                let secret = SecretString::new(pw);
                crate::vault::VaultManager::unlock_with_password(&path, &secret)
            })();
            let _ = tx.try_send(result);
        });

        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.recv().await else { return };
            this.update_in(cx, |this, window, cx| match result {
                Ok(manager) => {
                    this.vault_state.update(cx, |vs, cx| {
                        *vs = VaultState::Unlocked { manager };
                        cx.notify();
                    });
                    touch_id::save_key_again(&this.vault_state, cx);
                    touch_id::remember_unlock(&this.vault_state, cx);
                    if is_enabling_touch_id {
                        touch_id::enable(&this.vault_state, cx).detach_and_log_err(cx);
                    }
                }
                Err(crate::vault::VaultError::InvalidPassword) => {
                    this.step = Step::PasswordForm;
                    this.is_password_wrong = true;
                    this.password
                        .update(cx, |state, cx| state.focus(window, cx));
                    cx.notify();
                }
                Err(e) => {
                    tracing::error!(?e, "vault unlock failed");
                    this.step = Step::PasswordForm;
                    this.error = Some(trf!("Failed to open vault: {e}", e = tr_error(&e)));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn unlock_with_touch_id(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step = Step::TouchIdWorking;
        self.error = None;
        self.is_password_wrong = false;
        cx.notify();

        let parent = touch_id::parent_window(window);
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.try_send(touch_id::open_vault(parent));
        });

        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.recv().await else { return };
            this.update_in(cx, |this, window, cx| {
                let error = match result {
                    Ok(manager) => {
                        tracing::info!("vault unlocked with {METHOD_NAME}");
                        this.vault_state.update(cx, |vs, cx| {
                            *vs = VaultState::Unlocked { manager };
                            cx.notify();
                        });
                        touch_id::remember_unlock(&this.vault_state, cx);
                        return;
                    }
                    Err(TouchIdError::Cancelled) => None,
                    // The next unlock with the password saves it again.
                    Err(TouchIdError::Stale) => {
                        tracing::warn!("the {METHOD_NAME} key no longer opens the vault");
                        touch_id::delete_key();
                        Some(trf!(
                            "{METHOD_NAME} no longer opens the vault. Unlock with the password \
                             to set it up again.",
                            METHOD_NAME = METHOD_NAME
                        ))
                    }
                    Err(e) => {
                        tracing::error!(?e, "{METHOD_NAME} unlock failed");
                        Some(trf!(
                            "{METHOD_NAME} failed: {e}",
                            METHOD_NAME = METHOD_NAME,
                            e = tr_error(&e)
                        ))
                    }
                };
                this.step = Step::PasswordForm;
                this.error = error;
                this.password
                    .update(cx, |state, cx| state.focus(window, cx));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn on_recovery_event(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.step, Step::RecoveryForm) {
            return;
        }
        match event {
            InputEvent::PressEnter { .. } => self.submit_recovery(window, cx),
            // The message describes what was typed before; it is stale now.
            InputEvent::Change => {
                self.error = None;
                cx.notify();
            }
            _ => {}
        }
    }

    fn recovery_problem(&self, cx: &App) -> Option<RecoveryProblem> {
        recovery_problem(
            self.phrase_input.read(cx).value().as_ref(),
            self.new_password.read(cx).value().as_ref(),
            self.confirm_password.read(cx).value().as_ref(),
        )
    }

    fn focus_problem(&self, problem: RecoveryProblem, window: &mut Window, cx: &mut App) {
        match problem {
            RecoveryProblem::WordCount => self
                .phrase_input
                .update(cx, |state, cx| state.focus(window, cx)),
            RecoveryProblem::EmptyPassword => self
                .new_password
                .update(cx, |state, cx| state.focus(window, cx)),
            RecoveryProblem::EmptyConfirmation | RecoveryProblem::PasswordMismatch => self
                .confirm_password
                .update(cx, |state, cx| state.focus(window, cx)),
        }
    }

    fn submit_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(problem) = self.recovery_problem(cx) {
            self.error = Some(problem.message().into());
            self.focus_problem(problem, window, cx);
            cx.notify();
            return;
        }

        let phrase_text = Zeroizing::new(self.phrase_input.read(cx).value().to_string());
        let new_pw = self.new_password.read(cx).value().to_string();

        // Collapse any whitespace (spaces, newlines, tabs) between words.
        let normalized =
            Zeroizing::new(phrase_text.split_whitespace().collect::<Vec<_>>().join(" "));

        let phrase =
            match crate::vault::RecoveryPhrase::from_words(&normalized) {
                Ok(p) => p,
                Err(_) => {
                    self.error = Some(
                    tr("This is not a valid recovery phrase. Check the spelling and order of the \
                     words.")
                        .into(),
                );
                    cx.notify();
                    return;
                }
            };

        self.step = Step::RecoveryWorking;
        self.error = None;
        cx.notify();

        let (tx, rx) = async_channel::bounded::<
            Result<
                (crate::vault::VaultManager, crate::vault::RecoveryPhrase),
                crate::vault::VaultError,
            >,
        >(1);

        std::thread::spawn(move || {
            let result = (|| -> Result<_, crate::vault::VaultError> {
                let path = crate::vault::default_vault_path()?;
                let secret = SecretString::new(new_pw);
                crate::vault::VaultManager::unlock_with_recovery(&path, &phrase, &secret)
            })();
            let _ = tx.try_send(result);
        });

        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.recv().await else { return };
            this.update(cx, |this, cx| match result {
                Ok((manager, new_phrase)) => {
                    touch_id::forget_remembered();
                    this.vault_state.update(cx, |vs, cx| {
                        *vs = VaultState::AwaitingPhraseConfirmation {
                            manager,
                            phrase: new_phrase,
                            is_rotation: true,
                        };
                        cx.notify();
                    });
                    this.step = Step::RecoveryForm;
                }
                Err(crate::vault::VaultError::InvalidRecoveryPhrase) => {
                    this.step = Step::RecoveryForm;
                    this.error = Some(
                        tr("Recovery phrase is incorrect. Check the words and their order.").into(),
                    );
                    cx.notify();
                }
                Err(e) => {
                    tracing::error!(?e, "vault recovery failed");
                    this.step = Step::RecoveryForm;
                    this.error = Some(trf!("Recovery failed: {e}", e = tr_error(&e)));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn on_delete_input(
        &mut self,
        _: Entity<InputState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.step, Step::DeleteForm) {
            return;
        }
        match event {
            InputEvent::PressEnter { .. } => self.delete_vault(cx),
            // The Delete button follows what is typed.
            InputEvent::Change => cx.notify(),
            _ => {}
        }
    }

    fn delete_vault(&mut self, cx: &mut Context<Self>) {
        if !is_delete_confirmed(self.delete_word.read(cx).value().as_ref()) {
            return;
        }
        // On success `RootView` clears this view and shows the create screen.
        if let Err(e) = crate::ui::root_view::delete_vault(&self.vault_state, cx) {
            self.error = Some(trf!("The vault was not deleted: {e}", e = tr_error(&e)));
            cx.notify();
        }
    }

    fn show_recovery_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.step, Step::PasswordForm) {
            return;
        }
        self.step = Step::RecoveryForm;
        self.error = None;
        self.phrase_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn render_password_form(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let can_use_touch_id = self.can_use_touch_id(cx);
        let danger = cx.theme().danger;
        let error = match &self.error {
            Some(error) => Some(error.as_str()),
            None => self.is_password_wrong.then(|| tr("Wrong password.")),
        };
        lock_screen::marked_column(cx)
            .child(lock_screen::header(tr("Welcome back"), None))
            .child(
                h_flex()
                    .gap(rems_from_px(6.))
                    .child(
                        div().flex_1().min_w_0().child(
                            lock_screen::field(&self.password, true, window, cx)
                                .when(self.is_password_wrong, |el| el.border_color(danger)),
                        ),
                    )
                    .when(can_use_touch_id, |el| {
                        el.child(
                            touch_id_button()
                                .tooltip(trf!("Unlock with {METHOD_NAME}", METHOD_NAME = METHOD_NAME))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.unlock_with_touch_id(window, cx)
                                })),
                        )
                    })
                    // Not set up yet: the same button turns it on for next time.
                    .when(!can_use_touch_id && self.can_offer_touch_id(cx), |el| {
                        el.child(
                            touch_id_button()
                                .selected(self.is_touch_id_wanted)
                                .when(self.is_touch_id_wanted, |button| {
                                    button.text_color(crate::theme::accent())
                                })
                                .tooltip(if self.is_touch_id_wanted {
                                    trf!("{METHOD_NAME} will open the vault next time. Click to cancel.", METHOD_NAME = METHOD_NAME)
                                } else {
                                    trf!("Open the vault with {METHOD_NAME} next time", METHOD_NAME = METHOD_NAME)
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.is_touch_id_wanted = !this.is_touch_id_wanted;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(lock_screen::error_line(error, cx))
            .child(
                lock_screen::primary_button("unlock-vault")
                    .child(lock_screen::enter_label(tr("Unlock")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if matches!(this.step, Step::PasswordForm) {
                            this.submit_password(window, cx);
                        }
                    })),
            )
            .into_any_element()
    }

    fn footer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let links = match self.step {
            Step::PasswordForm => vec![lock_screen::footer_link(
                "to-recovery",
                tr("Forgot password?"),
                tr("Use recovery phrase"),
            )
            .on_click(cx.listener(|this, _, window, cx| this.show_recovery_form(window, cx)))],
            Step::RecoveryForm => vec![
                lock_screen::footer_link("back-to-pw", tr("Back to"), tr("password unlock"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.step = Step::PasswordForm;
                        this.error = None;
                        this.password
                            .update(cx, |state, cx| state.focus(window, cx));
                        cx.notify();
                    })),
                lock_screen::footer_link(
                    "to-delete-vault",
                    tr("Lost the recovery phrase too?"),
                    tr("Delete this vault"),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.step = Step::DeleteForm;
                    this.error = None;
                    this.delete_word
                        .update(cx, |state, cx| state.focus(window, cx));
                    cx.notify();
                })),
            ],
            Step::DeleteForm => {
                vec![
                    lock_screen::footer_link("delete-vault-cancel", "", tr("Cancel")).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.step = Step::RecoveryForm;
                            this.error = None;
                            this.delete_word
                                .update(cx, |state, cx| state.set_value("", window, cx));
                            this.phrase_input
                                .update(cx, |state, cx| state.focus(window, cx));
                            cx.notify();
                        }),
                    ),
                ]
            }
            _ => return None,
        };
        Some(lock_screen::footer(links))
    }

    fn render_recovery_form(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let problem = self.recovery_problem(cx);
        let word_count = recovery_word_count(self.phrase_input.read(cx).value().as_ref());
        let word_count_color = if word_count == RECOVERY_WORD_COUNT {
            theme.success
        } else {
            crate::theme::muted_gray()
        };
        // The red error line already says it after a blocked Enter.
        let hint = problem
            .filter(|problem| *problem == RecoveryProblem::PasswordMismatch)
            .map(RecoveryProblem::message)
            .filter(|hint| self.error.as_deref() != Some(*hint));

        lock_screen::column()
            .child(lock_screen::header(
                tr("Recover vault"),
                Some(tr(
                    "Enter your 24-word recovery phrase and choose a new password.",
                )),
            ))
            .child(
                lock_screen::field_box(&self.phrase_input, window, cx)
                    .h(rems_from_px(72.))
                    // The text area has side padding of its own.
                    .px_0()
                    .items_start()
                    .child(Textarea::new(&self.phrase_input).appearance(false).h_full()),
            )
            .child(lock_screen::note(
                trf!(
                    "{word_count} / {RECOVERY_WORD_COUNT} words",
                    word_count = word_count,
                    RECOVERY_WORD_COUNT = RECOVERY_WORD_COUNT
                ),
                word_count_color,
            ))
            .child(lock_screen::field(&self.new_password, true, window, cx))
            .child(lock_screen::field(&self.confirm_password, true, window, cx))
            .children(self.error.as_deref().map(|e| lock_screen::error(e, cx)))
            .children(hint.map(|hint| lock_screen::note(hint, crate::theme::muted_gray())))
            .child(
                lock_screen::primary_button("recover")
                    .child(lock_screen::enter_label(tr("Recover")))
                    .on_click(cx.listener(|this, _, window, cx| this.submit_recovery(window, cx))),
            )
            .into_any_element()
    }

    fn render_delete_form(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let muted = crate::theme::muted_gray();
        let is_confirmed = is_delete_confirmed(self.delete_word.read(cx).value().as_ref());

        lock_screen::column()
            .child(lock_screen::header(
                tr("Delete vault"),
                Some(tr(
                    "Without the password or the recovery phrase this vault cannot be opened. \
                     Deleting it removes its hosts, keys and snippets from this device and \
                     closes open sessions.",
                )),
            ))
            .child(lock_screen::note(
                tr(
                    "Synced data stays in your account. To get it back, create a new vault with \
                 the same password and sign in to sync. The recovery phrase only opens this \
                 vault file, so it is of no use once the vault is deleted.",
                ),
                muted,
            ))
            .child(lock_screen::field(&self.delete_word, false, window, cx))
            .children(self.error.as_deref().map(|e| lock_screen::error(e, cx)))
            .child(
                controls::danger_action("delete-vault", tr("Delete vault"))
                    .w_full()
                    .when(!is_confirmed, |button| {
                        button
                            .disabled(true)
                            .bg(crate::theme::element())
                            .text_color(muted)
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.delete_vault(cx))),
            )
            .into_any_element()
    }
}

impl Render for UnlockView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let footer = self.footer(cx);
        let content = match self.step {
            Step::PasswordForm => self.render_password_form(window, cx),
            Step::PasswordWorking => lock_screen::working(tr("Unlocking\u{2026}")),
            Step::TouchIdWorking => lock_screen::working(trf!(
                "Waiting for {METHOD_NAME}\u{2026}",
                METHOD_NAME = METHOD_NAME
            )),
            Step::RememberedWorking => lock_screen::working(tr("Unlocking\u{2026}")),
            Step::RecoveryForm => self.render_recovery_form(window, cx),
            Step::RecoveryWorking => lock_screen::working(tr("Recovering\u{2026}")),
            Step::DeleteForm => self.render_delete_form(window, cx),
        };

        lock_screen::screen(content, footer, window)
    }
}

/// A square icon button as high as the field next to it.
fn touch_id_button() -> Button {
    Button::new("unlock-touch-id")
        .small()
        .outline()
        .rounded(gpui::px(crate::theme::control_radius()))
        .icon(Icon::empty().path("icons/fingerprint-pattern.svg"))
        .w(rems_from_px(30.))
        .h(rems_from_px(30.))
        // The icon has no label, so the hint must not make people wait.
        .tooltip_show_delay(std::time::Duration::from_millis(150))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phrase(words: usize) -> String {
        vec!["abandon"; words].join(" ")
    }

    #[test]
    fn a_complete_form_has_no_problem() {
        assert_eq!(recovery_problem(&phrase(24), "secret", "secret"), None);
    }

    #[test]
    fn the_phrase_must_have_exactly_24_words() {
        for words in [0, 23, 25] {
            assert_eq!(
                recovery_problem(&phrase(words), "secret", "secret"),
                Some(RecoveryProblem::WordCount),
                "{words} words"
            );
        }
    }

    #[test]
    fn words_are_counted_across_any_whitespace() {
        let pasted = phrase(24).replace(' ', " \n\t ");
        assert_eq!(recovery_word_count(&format!("  {pasted}\n")), 24);
    }

    #[test]
    fn an_empty_new_password_is_a_problem_even_when_both_fields_agree() {
        assert_eq!(
            recovery_problem(&phrase(24), "", ""),
            Some(RecoveryProblem::EmptyPassword)
        );
    }

    #[test]
    fn the_new_password_must_be_confirmed() {
        assert_eq!(
            recovery_problem(&phrase(24), "secret", ""),
            Some(RecoveryProblem::EmptyConfirmation)
        );
        assert_eq!(
            recovery_problem(&phrase(24), "secret", "secert"),
            Some(RecoveryProblem::PasswordMismatch)
        );
    }

    #[test]
    fn deleting_takes_the_exact_word() {
        assert!(is_delete_confirmed("DELETE"));
        assert!(is_delete_confirmed(" DELETE\n"));
        for typed in ["", "delete", "DELET", "DELETE it"] {
            assert!(!is_delete_confirmed(typed), "{typed:?}");
        }
    }

    #[test]
    fn the_phrase_is_reported_before_the_passwords() {
        assert_eq!(
            recovery_problem(&phrase(3), "", "other"),
            Some(RecoveryProblem::WordCount)
        );
    }
}
