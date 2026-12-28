use std::mem;

use gpui::prelude::*;
use gpui::{
    div, AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Subscription,
    Window,
};
use gpui_component::{
    button::Button,
    h_flex,
    input::{InputEvent, InputState},
};
use secrecy::SecretString;
use zeroize::Zeroizing;

use crate::account::GitHubStep;
use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::touch_id::{self, METHOD_NAME};
use crate::trf;
use crate::ui::password_strength::strength_meter;
use crate::ui::sync_service::{SignIn, SyncService};
use crate::ui::{controls, lock_screen, rems_from_px, VaultState};

enum Step {
    Form,
    Working,
}

enum Mode {
    Plain,
    Account,
}

/// `SignIn` without the GitHub answer.
#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Idle,
    Browser,
    Password,
    Working,
}

fn stage(sign_in: &SignIn) -> Stage {
    match sign_in {
        SignIn::Idle => Stage::Idle,
        SignIn::Browser => Stage::Browser,
        SignIn::Password(_) => Stage::Password,
        SignIn::Working(_) => Stage::Working,
    }
}

fn is_new_account(sign_in: &SignIn) -> bool {
    match sign_in {
        SignIn::Password(step) | SignIn::Working(step) => step.is_new,
        SignIn::Idle | SignIn::Browser => false,
    }
}

pub enum CreateVaultEvent {
    /// Back to the choice between a local vault and an account.
    WentBack,
}

pub struct CreateVaultView {
    focus_handle: FocusHandle,
    vault_state: Entity<VaultState>,
    step: Step,
    mode: Mode,
    password: Entity<InputState>,
    confirm: Entity<InputState>,
    account_password: Entity<InputState>,
    error: Option<String>,
    /// So focus moves only when the stage changes.
    last_stage: Stage,
    is_touch_id_available: bool,
    /// The switch; `RootView` takes it along until the vault is open.
    is_touch_id_wanted: bool,
    _sync_observer: Subscription,
}

impl EventEmitter<CreateVaultEvent> for CreateVaultView {}

impl Focusable for CreateVaultView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CreateVaultView {
    pub fn new(
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let password = masked_input(tr("Password"), window, cx);
        let confirm = masked_input(tr("Confirm password"), window, cx);
        let account_password = masked_input(tr("Account password"), window, cx);

        cx.subscribe_in(&password, window, Self::on_input).detach();
        cx.subscribe_in(&confirm, window, Self::on_input).detach();
        cx.subscribe_in(&account_password, window, Self::on_input)
            .detach();

        // Windows answers late.
        let availability = touch_id::availability();
        cx.spawn(async move |this, cx| {
            let Ok(is_available) = availability.recv().await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.is_touch_id_available = is_available;
                cx.notify();
            })
            .ok();
        })
        .detach();

        let service = SyncService::global(cx);
        let last_stage = stage(&service.read(cx).sign_in);
        let sync_observer = cx.observe_in(&service, window, Self::on_sync_changed);

        Self {
            focus_handle: cx.focus_handle(),
            vault_state,
            step: Step::Form,
            mode: Mode::Plain,
            password,
            confirm,
            account_password,
            error: None,
            last_stage,
            is_touch_id_available: touch_id::is_available(),
            is_touch_id_wanted: false,
            _sync_observer: sync_observer,
        }
    }

    /// Put the cursor in the password field. Called by `RootView` when the create
    /// screen first appears so the user can type straight away.
    pub fn focus_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_touch_id_available = touch_id::is_available();
        self.password
            .update(cx, |state, cx| state.focus(window, cx));
    }

    pub fn is_touch_id_wanted(&self) -> bool {
        self.is_touch_id_wanted
    }

    /// Called once the vault exists, so the master password does not linger.
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_inputs(window, cx);
        self.mode = Mode::Plain;
        self.step = Step::Form;
        self.error = None;
        self.is_touch_id_wanted = false;
    }

    /// Also opens GitHub in the browser.
    pub fn start_account_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = Mode::Account;
        self.error = None;
        self.is_touch_id_available = touch_id::is_available();
        self.clear_inputs(window, cx);
        SyncService::global(cx).update(cx, |service, cx| service.start_sign_in(cx));
        cx.notify();
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        SyncService::global(cx).update(cx, |service, cx| service.cancel_sign_in(cx));
        self.clear(window, cx);
        cx.emit(CreateVaultEvent::WentBack);
    }

    /// Not while a vault is being made, and not while the only copy of a new
    /// account's recovery phrase is in a vault that is not saved yet.
    fn can_go_back(&self, cx: &App) -> bool {
        let service = SyncService::global(cx).read(cx);
        matches!(self.step, Step::Form)
            && !matches!(service.sign_in, SignIn::Working(_))
            && !service.has_unsaved_vault()
    }

    fn clear_inputs(&self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [&self.password, &self.confirm, &self.account_password] {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
    }

    fn on_sync_changed(
        &mut self,
        service: Entity<SyncService>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let service = service.read(cx);
        let stage = stage(&service.sign_in);
        let is_new = is_new_account(&service.sign_in);
        let has_error = service.sign_in_error.is_some();
        let was = mem::replace(&mut self.last_stage, stage);
        // A sign-in from Settings must not focus this hidden view.
        if !matches!(self.mode, Mode::Account) {
            return;
        }

        let reached_password = stage == Stage::Password && was != Stage::Password;
        let failed = stage == Stage::Password && was == Stage::Working;
        if reached_password || failed {
            self.focus_account_field(is_new, window, cx);
        }
        // Sign-in cancelled in the browser.
        if stage == Stage::Idle && !has_error && was != Stage::Working {
            self.go_back(window, cx);
        }
        cx.notify();
    }

    fn focus_account_field(&self, is_new: bool, window: &mut Window, cx: &mut Context<Self>) {
        let input = if is_new {
            &self.password
        } else {
            &self.account_password
        };
        input.update(cx, |state, cx| state.focus(window, cx));
    }

    fn on_input(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::Change) {
            self.error = None;
            cx.notify();
            return;
        }
        if !matches!(event, InputEvent::PressEnter { .. }) {
            return;
        }
        match self.mode {
            Mode::Plain if matches!(self.step, Step::Form) => self.submit(window, cx),
            Mode::Account => self.submit_account(window, cx),
            Mode::Plain => {}
        }
    }

    fn checked_new_password(&self, cx: &App) -> Result<String, &'static str> {
        let password = self.password.read(cx).value().to_string();
        let confirm = Zeroizing::new(self.confirm.read(cx).value().to_string());
        if password.is_empty() {
            return Err(tr("Password cannot be empty."));
        }
        if confirm.is_empty() {
            return Err(tr("Type the new password again to confirm it."));
        }
        if password != *confirm {
            return Err(tr("Passwords do not match."));
        }
        Ok(password)
    }

    /// The field of a new password that keeps it from being accepted.
    fn focus_unfinished(&self, window: &mut Window, cx: &mut App) {
        let input = if self.password.read(cx).value().is_empty() {
            &self.password
        } else {
            &self.confirm
        };
        input.update(cx, |state, cx| state.focus(window, cx));
    }

    fn checked_account_password(&self, cx: &App) -> Result<String, &'static str> {
        let password = self.account_password.read(cx).value().to_string();
        if password.is_empty() {
            return Err(tr("Password cannot be empty."));
        }
        Ok(password)
    }

    fn submit_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let service = SyncService::global(cx);
        let SignIn::Password(step) = &service.read(cx).sign_in else {
            return;
        };
        let is_new = step.is_new;
        let checked = if is_new {
            self.checked_new_password(cx)
        } else {
            self.checked_account_password(cx)
        };
        self.error = None;
        let password = match checked {
            Ok(password) => password,
            Err(e) => {
                self.error = Some(e.into());
                if is_new {
                    self.focus_unfinished(window, cx);
                } else {
                    self.focus_account_field(false, window, cx);
                }
                cx.notify();
                return;
            }
        };
        service.update(cx, |service, cx| {
            service.create_vault_with_account(SecretString::new(password), cx);
        });
        self.clear_inputs(window, cx);
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pw = match self.checked_new_password(cx) {
            Ok(pw) => pw,
            Err(e) => {
                self.error = Some(e.into());
                self.focus_unfinished(window, cx);
                cx.notify();
                return;
            }
        };

        self.step = Step::Working;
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
                let secret = SecretString::new(pw);
                crate::vault::VaultManager::create(&path, &secret)
            })();
            let _ = tx.try_send(result);
        });

        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.recv().await else { return };
            this.update(cx, |this, cx| match result {
                Ok((manager, phrase)) => {
                    this.vault_state.update(cx, |vs, cx| {
                        *vs = VaultState::AwaitingPhraseConfirmation {
                            manager,
                            phrase,
                            is_rotation: false,
                        };
                        cx.notify();
                    });
                    this.step = Step::Form;
                }
                Err(e) => {
                    tracing::error!(?e, "vault creation failed");
                    this.step = Step::Form;
                    this.error = Some(trf!("Failed to create vault: {e}", e = tr_error(&e)));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

fn masked_input(
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .masked(true)
    })
}

impl CreateVaultView {
    fn render_plain(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if matches!(self.step, Step::Working) {
            return lock_screen::working(tr("Creating vault\u{2026}"));
        }
        lock_screen::marked_column(cx)
            .child(lock_screen::header(
                tr("Create vault"),
                Some(tr(
                    "Pick a master password. It locks your hosts and keys, and nobody can \
                     reset it for you.",
                )),
            ))
            .child(self.render_new_password(window, cx))
            .children(self.render_touch_id(cx))
            .child(lock_screen::error_line(self.error.as_deref(), cx))
            .child(
                lock_screen::primary_button("create-vault")
                    .child(lock_screen::enter_label(tr("Create vault")))
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
            .into_any_element()
    }

    /// The two fields of a new master password.
    fn render_new_password(&self, window: &Window, cx: &App) -> Div {
        lock_screen::column()
            .child(lock_screen::field(&self.password, true, window, cx))
            .child(strength_meter(&self.password.read(cx).value(), cx))
            .child(lock_screen::field(&self.confirm, true, window, cx))
    }

    fn render_touch_id(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.is_touch_id_available {
            return None;
        }
        let view = cx.entity();
        let switch = controls::switch(
            "create-touch-id",
            self.is_touch_id_wanted,
            move |is_on, _, cx| {
                view.update(cx, |this, cx| {
                    this.is_touch_id_wanted = is_on;
                    cx.notify();
                })
            },
        );
        Some(
            h_flex()
                .h(rems_from_px(28.))
                .justify_between()
                .text_size(rems_from_px(13.))
                .text_color(crate::theme::text())
                .child(trf!("Unlock with {METHOD_NAME}", METHOD_NAME = METHOD_NAME))
                .child(switch),
        )
    }

    fn footer(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let back = self.can_go_back(cx).then(|| {
            lock_screen::footer_link("create-back", "", tr("Back"))
                .on_click(cx.listener(|this, _, window, cx| this.go_back(window, cx)))
        });
        lock_screen::setup_footer(lock_screen::PASSWORD_STEP, back, window, cx)
    }

    fn render_account(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let service = SyncService::global(cx).read(cx);
        let error = self.error.clone().or_else(|| service.sign_in_error.clone());
        match &service.sign_in {
            SignIn::Browser => self.render_browser(cx),
            SignIn::Password(step) if step.is_new => {
                let login = step.github_login.clone();
                self.render_new_account(&login, error, window, cx)
            }
            SignIn::Password(step) => {
                let login = step.github_login.clone();
                self.render_existing_account(&login, error, window, cx)
            }
            SignIn::Working(step) => lock_screen::working(working_label(step)),
            SignIn::Idle => match error {
                Some(error) => self.render_retry(&error, cx),
                // For a moment only: the sync observer goes back.
                None => self.render_plain(window, cx),
            },
        }
    }

    fn render_browser(&self, cx: &App) -> AnyElement {
        lock_screen::marked_column(cx)
            .child(lock_screen::header(
                tr("Continue in your browser"),
                Some(tr(
                    "Sign in to GitHub there, then come back. GitHub only tells flint who you are.",
                )),
            ))
            .into_any_element()
    }

    fn render_existing_account(
        &self,
        login: &str,
        error: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = crate::theme::muted_gray();
        lock_screen::marked_column(cx)
            .child(lock_screen::header(
                trf!("Sign in as @{login}", login = login),
                Some(tr(
                    "Enter your flint account password. This device's vault will open with it, \
                     and your account's recovery phrase works here too.",
                )),
            ))
            .child(lock_screen::field(&self.account_password, true, window, cx))
            .children(self.render_touch_id(cx))
            .child(lock_screen::error_line(error.as_deref(), cx))
            .child(self.submit_button("account-sign-in", tr("Sign in"), cx))
            .child(lock_screen::note(
                tr(
                    "Don't have your recovery phrase? After signing in, make a new one in \
                 Settings, Security.",
                ),
                muted,
            ))
            .into_any_element()
    }

    fn render_new_account(
        &self,
        login: &str,
        error: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        lock_screen::marked_column(cx)
            .child(lock_screen::header(
                trf!("Create a flint account for @{login}", login = login),
                Some(tr(
                    "Pick a master password. It locks this vault and its synced copy, and \
                     nobody can reset it for you. The recovery phrase comes next.",
                )),
            ))
            .child(self.render_new_password(window, cx))
            .children(self.render_touch_id(cx))
            .child(lock_screen::error_line(error.as_deref(), cx))
            .child(self.submit_button("account-create", tr("Create account"), cx))
            .into_any_element()
    }

    fn render_retry(&self, error: &str, cx: &mut Context<Self>) -> AnyElement {
        let column = lock_screen::marked_column(cx)
            .child(lock_screen::header(tr("Sign in with GitHub"), None))
            .child(lock_screen::error(error, cx));
        // Only a retry: the new account's recovery phrase lives only in this
        // unsaved vault.
        if SyncService::global(cx).read(cx).has_unsaved_vault() {
            return column
                .child(
                    lock_screen::primary_button("account-save-again")
                        .child(tr("Try again"))
                        .on_click(cx.listener(|_, _, _, cx| {
                            SyncService::global(cx)
                                .update(cx, |service, cx| service.save_unsaved_vault(cx));
                        })),
                )
                .into_any_element();
        }
        column
            .child(
                lock_screen::primary_button("account-retry")
                    .child(tr("Try again"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.start_account_sign_in(window, cx)),
                    ),
            )
            .into_any_element()
    }

    fn submit_button(
        &self,
        id: &'static str,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Button {
        lock_screen::primary_button(id)
            .child(lock_screen::enter_label(label))
            .on_click(cx.listener(|this, _, window, cx| this.submit_account(window, cx)))
    }
}

fn working_label(step: &GitHubStep) -> &'static str {
    if step.is_new {
        tr("Creating your account\u{2026}")
    } else {
        tr("Signing in\u{2026}")
    }
}

impl Render for CreateVaultView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.mode {
            Mode::Plain => self.render_plain(window, cx),
            Mode::Account => self.render_account(window, cx),
        };
        let footer = self.footer(window, cx);
        let turn = lock_screen::turn(lock_screen::PASSWORD_STEP, window, cx);
        let content = turn.moved(div().child(content), false, window);
        let content = lock_screen::scroll_area("create-vault-form", content);
        lock_screen::screen(content, Some(footer), window)
    }
}
