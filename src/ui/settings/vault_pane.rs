//! The Security section of Settings: lock the vault now, Touch ID or Windows
//! Hello, remembered unlock, change the
//! master password or the recovery phrase, and delete the vault.

use gpui::prelude::*;
use gpui::{App, Context, Entity, EventEmitter, Window};
use gpui_component::{
    input::{InputEvent, InputState},
    v_flex, ActiveTheme as _, Disableable as _, Icon,
};
use secrecy::{ExposeSecret as _, SecretString};

use crate::account::{self, AccountError, Api};
use crate::core_errors::tr_error;
use crate::i18n::{tr, tr_in};
use crate::preferences::{LockAfter, Preferences, RememberUnlock};
use crate::touch_id::METHOD_NAME;
use crate::trf;
use crate::ui::keymap;
use crate::ui::rems_from_px;
use crate::ui::VaultState;

use super::backup_form::{BackupForm, RestoreRequested};
use super::common::{findable, row};
use super::teams_pane::{danger_text_button, form_text, labeled};
use crate::ui::controls::{self, block, group, Choice, OpenDropdown};
use crate::vault::{NewPasswordSlot, VaultError, VaultManager};

pub enum VaultPaneEvent {
    LockRequested,
    RestoreRequested,
}

/// Why the change-password form cannot be sent yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PasswordChangeProblem {
    EmptyCurrent,
    EmptyNew,
    EmptyConfirmation,
    Mismatch,
    Unchanged,
}

impl PasswordChangeProblem {
    fn message(self) -> &'static str {
        match self {
            Self::EmptyCurrent => tr("Enter your current password."),
            Self::EmptyNew => tr("Choose a new password."),
            Self::EmptyConfirmation => tr("Type the new password again to confirm it."),
            Self::Mismatch => tr("The new passwords do not match."),
            Self::Unchanged => tr("The new password is the same as the current one."),
        }
    }
}

/// The first thing wrong with the form, or `None` when it can be sent.
/// Whether `current` is the right password is only known after the KDF runs.
fn password_change_problem(
    current: &str,
    new: &str,
    confirmation: &str,
) -> Option<PasswordChangeProblem> {
    if current.is_empty() {
        return Some(PasswordChangeProblem::EmptyCurrent);
    }
    if new.is_empty() {
        return Some(PasswordChangeProblem::EmptyNew);
    }
    if confirmation.is_empty() {
        return Some(PasswordChangeProblem::EmptyConfirmation);
    }
    if new != confirmation {
        return Some(PasswordChangeProblem::Mismatch);
    }
    if new == current {
        return Some(PasswordChangeProblem::Unchanged);
    }
    None
}

/// The sync session that has to hear about a password change: `Ok(None)` for
/// a vault that does not sync, `Err` with the reason when the account cannot
/// take the change right now. Changing only the local password then would
/// leave the account on the old one.
fn account_session(vault: &VaultManager) -> Result<Option<String>, &'static str> {
    let Some(state) = vault.sync_state() else {
        return Ok(None);
    };
    if vault.recovery_job().is_some() {
        return Err(tr(
            "The account is still being updated after the recovery. Try again shortly.",
        ));
    }
    match &state.session_token {
        Some(token) => Ok(Some(token.clone())),
        None => Err(tr(
            "Sign in to sync again first (Settings, Sync), then change the password.",
        )),
    }
}

enum ChangeStatus {
    Idle,
    Working,
    Changed,
    Failed(String),
}

pub struct VaultPane {
    vault_state: Entity<VaultState>,
    current_password: Entity<InputState>,
    new_password: Entity<InputState>,
    confirm_password: Entity<InputState>,
    status: ChangeStatus,
    is_password_form_open: bool,
    is_phrase_form_open: bool,
    /// The password typed to confirm a new recovery phrase.
    phrase_password: Entity<InputState>,
    phrase_error: Option<String>,
    is_making_phrase: bool,
    is_confirming_delete: bool,
    delete_password: Entity<InputState>,
    delete_error: Option<String>,
    is_deleting: bool,
    touch_id_error: Option<String>,
    is_saving_touch_id: bool,
    is_touch_id_available: bool,
    backup_form: Entity<BackupForm>,
    open_dropdown: OpenDropdown,
}

impl EventEmitter<VaultPaneEvent> for VaultPane {}

impl VaultPane {
    pub fn new(
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let masked_input = |window: &mut Window, cx: &mut Context<Self>| {
            let input = cx.new(|cx| InputState::new(window, cx).masked(true));
            cx.subscribe_in(&input, window, Self::on_input).detach();
            input
        };

        let delete_password = cx.new(|cx| InputState::new(window, cx).masked(true));
        cx.subscribe_in(
            &delete_password,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.delete_vault(window, cx);
                }
            },
        )
        .detach();

        let backup_form = cx.new(|cx| BackupForm::new(vault_state.clone(), window, cx));
        cx.subscribe(&backup_form, |_, _, _: &RestoreRequested, cx| {
            cx.emit(VaultPaneEvent::RestoreRequested)
        })
        .detach();
        Self {
            vault_state,
            backup_form,
            current_password: masked_input(window, cx),
            new_password: masked_input(window, cx),
            confirm_password: masked_input(window, cx),
            status: ChangeStatus::Idle,
            is_password_form_open: false,
            is_phrase_form_open: false,
            phrase_password: cx.new(|cx| InputState::new(window, cx).masked(true)),
            phrase_error: None,
            is_making_phrase: false,
            is_confirming_delete: false,
            delete_password,
            delete_error: None,
            is_deleting: false,
            touch_id_error: None,
            is_saving_touch_id: false,
            is_touch_id_available: crate::touch_id::is_available(),
            open_dropdown: OpenDropdown::default(),
        }
    }

    fn on_input(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => self.submit(window, cx),
            // The message describes what was typed before; it is stale now.
            InputEvent::Change if !matches!(self.status, ChangeStatus::Working) => {
                self.status = ChangeStatus::Idle;
                cx.notify();
            }
            _ => {}
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.status, ChangeStatus::Working) {
            return;
        }

        let secret =
            |input: &Entity<InputState>| SecretString::new(input.read(cx).value().to_string());
        let current = secret(&self.current_password);
        let new = secret(&self.new_password);
        let confirmation = secret(&self.confirm_password);

        if let Some(problem) = password_change_problem(
            current.expose_secret(),
            new.expose_secret(),
            confirmation.expose_secret(),
        ) {
            self.status = ChangeStatus::Failed(problem.message().into());
            cx.notify();
            return;
        }

        let Some(vault) = self.vault_state.read(cx).manager() else {
            return;
        };
        let slot = vault.password_slot();
        let session = match account_session(vault) {
            Ok(session) => session,
            Err(reason) => {
                self.status = ChangeStatus::Failed(reason.into());
                cx.notify();
                return;
            }
        };

        self.status = ChangeStatus::Working;
        cx.notify();

        let (tx, rx) = async_channel::bounded::<Result<NewPasswordSlot, AccountError>>(1);

        // Argon2id runs twice in here, once per password.
        std::thread::spawn(move || {
            let rewrapped = slot
                .rewrap(&current, &new)
                .map_err(AccountError::from)
                .and_then(|new_slot| {
                    // The account first: if it refuses, nothing has changed anywhere.
                    if let Some(session) = session {
                        let change = new_slot.account_change(slot.kdf_params());
                        account::change_password(&Api::shared(), &session, &change)?;
                    }
                    Ok(new_slot)
                });
            let _ = tx.try_send(rewrapped);
        });

        let vault_state = self.vault_state.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(rewrapped) = rx.recv().await else {
                return;
            };
            cx.update(|window, cx| {
                // Installed here and not by the pane: closing Settings while
                // the KDF runs must not drop a change the user asked for.
                let outcome = install_password_slot(&vault_state, rewrapped, cx);
                this.update(cx, |this, cx| this.show_outcome(outcome, window, cx))
                    .ok();
            })
            .ok();
        })
        .detach();
    }

    fn set_touch_id(&mut self, is_enabled: bool, cx: &mut Context<Self>) {
        self.touch_id_error = None;
        if !is_enabled {
            crate::touch_id::delete_key();
            Preferences::update(cx, |prefs| prefs.is_touch_id_enabled = false);
            tracing::info!("{METHOD_NAME} unlock turned off");
            cx.notify();
            return;
        }
        self.is_saving_touch_id = true;
        cx.notify();
        let enabling = crate::touch_id::enable(&self.vault_state, cx);
        cx.spawn(async move |this, cx| {
            let result = enabling.await;
            this.update(cx, |this, cx| {
                this.is_saving_touch_id = false;
                if let Err(e) = result {
                    tracing::error!(?e, "failed to turn on {METHOD_NAME} unlock");
                    this.touch_id_error = Some(trf!(
                        "{METHOD_NAME} was not turned on: {e}",
                        METHOD_NAME = METHOD_NAME,
                        e = tr_error(&e)
                    ));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_remember_unlock(&mut self, choice: RememberUnlock, cx: &mut Context<Self>) {
        Preferences::update(cx, |prefs| prefs.remember_unlock = choice);
        // Only an unlock that asked for the password starts a new period.
        crate::touch_id::forget_remembered();
        tracing::info!(?choice, "remember unlock changed");
        cx.notify();
    }

    fn dropdown(
        &self,
        id: &'static str,
        choices: Vec<Choice>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        controls::view_dropdown(
            id,
            choices,
            &self.open_dropdown,
            |this: &mut Self| &mut this.open_dropdown,
            cx,
        )
    }

    fn render_remember_unlock(&self, cx: &Context<Self>) -> impl IntoElement {
        let current = Preferences::remember_unlock(cx);
        let choices = RememberUnlock::ALL
            .into_iter()
            .map(|choice| {
                let pane = cx.entity().downgrade();
                Choice::new(choice.label(), choice == current, move |_, cx| {
                    pane.update(cx, |this, cx| this.set_remember_unlock(choice, cx))
                        .ok();
                })
            })
            .collect();
        self.dropdown("vault-remember-unlock", choices, cx)
    }

    fn render_touch_id(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let pane = cx.entity().downgrade();
        let toggle = controls::switch(
            "vault-touch-id",
            Preferences::is_touch_id_enabled(cx),
            move |is_on, _, cx| {
                pane.update(cx, |this, cx| this.set_touch_id(is_on, cx))
                    .ok();
            },
        )
        .disabled(self.is_saving_touch_id);
        let content = v_flex()
            .child(controls::row(
                trf!("Unlock with {METHOD_NAME}", METHOD_NAME = METHOD_NAME),
                None,
                toggle,
            ))
            .children(self.touch_id_error.clone().map(|message| {
                controls::status_line(message, cx.theme().danger).pb(rems_from_px(10.))
            }));
        // The search calls it Touch ID on Windows too.
        findable(tr("Unlock with Touch ID"), content).into_any_element()
    }

    /// Replace the recovery phrase. The new one takes over the window until
    /// the user confirms they saved it, as after a recovery.
    fn make_new_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_making_phrase {
            return;
        }
        let password = SecretString::new(self.phrase_password.read(cx).value().to_string());
        if password.expose_secret().is_empty() {
            self.phrase_error = Some(tr("Enter your master password.").into());
            cx.notify();
            return;
        }
        let Some(vault) = self.vault_state.read(cx).manager() else {
            return;
        };
        let slot = vault.password_slot();
        let session = match account_session(vault) {
            Ok(session) => session,
            Err(reason) => {
                self.phrase_error = Some(reason.into());
                cx.notify();
                return;
            }
        };
        self.phrase_password
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.is_making_phrase = true;
        self.phrase_error = None;
        cx.notify();

        // The server takes the new phrase before this device saves it.
        let is_on_server = session.is_some();
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let made =
                account::new_recovery_phrase(&Api::shared(), session.as_deref(), &slot, &password);
            let _ = tx.try_send(made);
        });

        let vault_state = self.vault_state.clone();
        cx.spawn(async move |this, cx| {
            let Ok(made) = rx.recv().await else { return };
            let installed = match made {
                Ok((slot, phrase)) => vault_state.update(cx, |vault_state, cx| {
                    cx.notify();
                    show_new_phrase(vault_state, slot, phrase, is_on_server)
                }),
                Err(e) => Some(Err(e)),
            };
            this.update(cx, |this, cx| {
                this.is_making_phrase = false;
                this.phrase_error = match installed {
                    // A new phrase is often made after a leak: start needs the password again.
                    Some(Ok(())) => {
                        crate::touch_id::forget_remembered();
                        this.is_phrase_form_open = false;
                        None
                    }
                    Some(Err(AccountError::Vault(VaultError::InvalidPassword))) => {
                        Some(tr("Wrong master password.").to_string())
                    }
                    Some(Err(e)) if is_on_server => Some(trf!(
                        "Your account now takes the phrase shown, but this device could not \
                         save it ({e}). Write it down: this device still opens with the old one.",
                        e = tr_error(&e)
                    )),
                    Some(Err(e)) => Some(trf!(
                        "The recovery phrase was not changed: {e}",
                        e = tr_error(&e)
                    )),
                    None => Some(
                        tr(
                            "The vault was locked first, so the new phrase was not saved. If it \
                         syncs, the account no longer takes the old phrase: make a new \
                         phrase again.",
                        )
                        .to_string(),
                    ),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Check the master password, then delete the vault. Nothing of this pane
    /// is left after a deletion: `RootView` closes Settings with the rest.
    fn delete_vault(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_deleting {
            return;
        }
        let password = SecretString::new(self.delete_password.read(cx).value().to_string());
        if password.expose_secret().is_empty() {
            self.delete_error = Some(tr("Enter your master password.").into());
            cx.notify();
            return;
        }
        let Some(vault) = self.vault_state.read(cx).manager() else {
            return;
        };
        let slot = vault.password_slot();
        self.delete_password
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.is_deleting = true;
        self.delete_error = None;
        cx.notify();

        let (tx, rx) = async_channel::bounded(1);
        // Argon2id is slow, so the check runs off the main thread.
        std::thread::spawn(move || {
            let checked = slot.open(&password).map(|_| ());
            let _ = tx.try_send(checked);
        });

        cx.spawn(async move |this, cx| {
            let Ok(checked) = rx.recv().await else { return };
            this.update(cx, |this, cx| {
                this.is_deleting = false;
                this.delete_error = this.delete_checked_vault(checked, cx).err();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The second half of `delete_vault`, back on the main thread.
    fn delete_checked_vault(
        &mut self,
        checked: Result<(), VaultError>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        match checked {
            Ok(()) => {}
            Err(VaultError::InvalidPassword) => return Err(tr("Wrong master password.").into()),
            Err(e) => return Err(trf!("The vault was not deleted: {e}", e = tr_error(&e))),
        }
        // The lock screen has its own way to delete; this one was asked for
        // on a vault that has been locked since, so it is dropped.
        if self.vault_state.read(cx).manager().is_none() {
            return Err(tr("The vault was locked first, so it was not deleted.").into());
        }
        crate::ui::root_view::delete_vault(&self.vault_state, cx)
            .map_err(|e| trf!("The vault was not deleted: {e}", e = tr_error(&e)))
    }

    fn render_delete(&self, cx: &mut Context<Self>) -> gpui::Div {
        let caption = tr(
            "Deletes every host, key and snippet on this device and closes all \
                       sessions. A synced account keeps its copy. Without sync this cannot be \
                       undone.",
        );

        if !self.is_confirming_delete {
            return controls::row(
                tr("Delete vault"),
                Some(tr("Without sync this cannot be undone").into()),
                danger_text_button("vault-delete", tr("Delete…"), cx).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.is_confirming_delete = true;
                        this.delete_password
                            .update(cx, |state, cx| state.focus(window, cx));
                        cx.notify();
                    },
                )),
            );
        }
        let cancel = controls::quiet_button("vault-delete-cancel", tr("Cancel"))
            .disabled(self.is_deleting)
            .on_click(cx.listener(|this, _, window, cx| this.close_delete_form(window, cx)));
        let delete = controls::danger_action("vault-delete-confirm", tr("Delete vault"))
            .icon(Icon::empty().path("icons/trash.svg"))
            .loading(self.is_deleting)
            .disabled(self.is_deleting)
            .on_click(cx.listener(|this, _, window, cx| {
                this.delete_vault(window, cx);
            }));
        block(controls::row_label(tr("Delete vault")))
            .child(form_text(caption))
            .child(labeled(
                tr("Enter your master password to confirm."),
                controls::text_field(&self.delete_password).mask_toggle(),
            ))
            .children(
                self.delete_error
                    .clone()
                    .map(|message| controls::status_line(message, cx.theme().danger)),
            )
            .child(controls::dialog_footer(cancel, delete))
    }

    fn clear_password_form(&self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [
            &self.current_password,
            &self.new_password,
            &self.confirm_password,
        ] {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
    }

    fn close_password_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_password_form(window, cx);
        self.is_password_form_open = false;
        self.status = ChangeStatus::Idle;
        cx.notify();
    }

    fn close_phrase_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_phrase_form_open = false;
        self.phrase_error = None;
        self.phrase_password
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    fn close_delete_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_confirming_delete = false;
        self.delete_error = None;
        self.delete_password
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    /// The page is left. A form whose work still runs stays, without what was typed, and says
    /// how it ended.
    pub(super) fn close_forms(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.status, ChangeStatus::Working) {
            self.clear_password_form(window, cx);
        } else if self.is_password_form_open {
            self.close_password_form(window, cx);
        }
        // These two empty their field when the work starts.
        if !self.is_making_phrase {
            self.close_phrase_form(window, cx);
        }
        if !self.is_deleting {
            self.close_delete_form(window, cx);
        }
        self.backup_form
            .update(cx, |form, cx| form.leave(window, cx));
    }

    /// `None` means the vault was locked before the change could be saved.
    fn show_outcome(
        &mut self,
        outcome: Option<Result<(), AccountError>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The local check runs first, so a refusal from the account means the
        // two no longer share a password: an earlier change reached the
        // account and was not saved here.
        let is_out_of_step = |e: &AccountError| matches!(e, AccountError::Api(api) if api.code() == Some("wrong_password"));
        match outcome {
            Some(Ok(())) => {
                crate::touch_id::forget_remembered();
                self.close_password_form(window, cx);
                self.status = ChangeStatus::Changed;
            }
            Some(Err(AccountError::Vault(VaultError::InvalidPassword))) => {
                self.status = ChangeStatus::Failed(tr("Wrong current password.").into());
                self.current_password
                    .update(cx, |state, cx| state.focus(window, cx));
            }
            Some(Err(e)) if is_out_of_step(&e) => {
                self.status = ChangeStatus::Failed(
                    tr(
                        "The sync account has a different password than this vault. Sign out \
                     under Settings, Sync and sign in again with the account's password.",
                    )
                    .into(),
                );
            }
            Some(Err(AccountError::Api(api))) if api.is_session_ended() => {
                self.status = ChangeStatus::Failed(
                    tr(
                        "The sync account signed this device out. Sign in again (Settings, Sync), \
                     then change the password.",
                    )
                    .into(),
                );
            }
            Some(Err(e)) => {
                self.status = ChangeStatus::Failed(trf!(
                    "The password was not changed: {e}",
                    e = tr_error(&e)
                ));
            }
            None => {
                self.status = ChangeStatus::Failed(
                    tr(
                        "The vault was locked first, so its password was not changed. If it \
                     syncs, the account already has the new one: sign out under Settings, \
                     Sync and sign in again with the new password.",
                    )
                    .into(),
                );
            }
        }
        cx.notify();
    }
}

/// Save the new recovery slot and hand the window to the phrase screen.
/// `None` when the vault is no longer open; nothing is written then.
/// A phrase the server already took is shown even if saving it here fails: it is the only copy.
fn show_new_phrase(
    vault_state: &mut VaultState,
    slot: crate::vault::NewRecoverySlot,
    phrase: crate::vault::RecoveryPhrase,
    is_on_server: bool,
) -> Option<Result<(), AccountError>> {
    let vault = vault_state.manager_mut()?;
    let saved = vault
        .install_recovery_slot(slot)
        .map_err(AccountError::from);
    if saved.is_err() && !is_on_server {
        return Some(saved);
    }
    if let VaultState::Unlocked { manager } = std::mem::replace(vault_state, VaultState::Locked) {
        *vault_state = VaultState::AwaitingPhraseConfirmation {
            manager,
            phrase,
            is_rotation: true,
        };
    }
    Some(saved)
}

/// Save a re-wrapped password slot into the open vault. `None` when the vault
/// is no longer open; nothing is written then and the old password stays.
fn install_password_slot(
    vault_state: &Entity<VaultState>,
    rewrapped: Result<NewPasswordSlot, AccountError>,
    cx: &mut App,
) -> Option<Result<(), AccountError>> {
    let outcome = match rewrapped {
        Ok(slot) => vault_state.update(cx, |vault_state, _| {
            let vault = vault_state.manager_mut()?;
            Some(
                vault
                    .install_password_slot(slot)
                    .map_err(AccountError::from),
            )
        }),
        Err(e) => Some(Err(e)),
    };
    match &outcome {
        Some(Ok(())) => tracing::info!("master password changed"),
        Some(Err(AccountError::Vault(VaultError::InvalidPassword))) => {
            tracing::debug!("master password change refused: wrong current password");
        }
        Some(Err(e)) => tracing::error!(?e, "failed to change the master password"),
        None => tracing::warn!("vault locked before the new master password was saved"),
    }
    outcome
}

impl VaultPane {
    fn render_lock_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let lock = controls::quiet_button("vault-lock-now", tr_in("button", "Lock"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(VaultPaneEvent::LockRequested)));
        let lock_now = controls::labelled_row(
            controls::label_with_keys(tr("Lock now"), keymap::label("app.lock", cx)),
            Some(tr("Open sessions keep running").into()),
            lock,
        );
        let mut lock_rows = vec![findable(tr("Lock now"), lock_now).into_any_element()];
        let lock_after = Preferences::lock_after(cx);
        let idle_choices = LockAfter::ALL
            .into_iter()
            .map(|choice| {
                Choice::new(choice.label(), choice == lock_after, move |_, cx| {
                    Preferences::update(cx, |prefs| prefs.lock_after = choice)
                })
            })
            .collect();
        let idle = self.dropdown("lock-after", idle_choices, cx);
        lock_rows.push(row(tr("When idle"), None, idle).into_any_element());
        lock_rows.push(
            row(
                tr("When the computer sleeps"),
                None,
                controls::switch(
                    "lock-on-sleep",
                    Preferences::is_locked_on_sleep(cx),
                    |is_on, _, cx| {
                        Preferences::update(cx, |prefs| prefs.is_locked_on_sleep = is_on)
                    },
                ),
            )
            .into_any_element(),
        );
        if self.is_touch_id_available || Preferences::is_touch_id_enabled(cx) {
            lock_rows.push(self.render_touch_id(cx));
        }
        lock_rows.push(
            row(
                tr("Remember unlock"),
                Some(tr("Until the time runs out, anyone on this computer can open flint").into()),
                self.render_remember_unlock(cx),
            )
            .into_any_element(),
        );
        lock_rows
    }

    fn render_password(&self, cx: &mut Context<Self>) -> gpui::Div {
        let is_working = matches!(self.status, ChangeStatus::Working);
        let status_line = match &self.status {
            ChangeStatus::Idle | ChangeStatus::Working => None,
            ChangeStatus::Changed => Some(controls::status_line(
                tr("Master password changed. Use it the next time you unlock."),
                crate::theme::text(),
            )),
            ChangeStatus::Failed(message) => {
                Some(controls::status_line(message.clone(), cx.theme().danger))
            }
        };
        if !self.is_password_form_open {
            let open = controls::quiet_button("vault-password-open", tr("Change…")).on_click(
                cx.listener(|this, _, window, cx| {
                    this.is_password_form_open = true;
                    this.status = ChangeStatus::Idle;
                    this.current_password
                        .update(cx, |state, cx| state.focus(window, cx));
                    cx.notify();
                }),
            );
            return v_flex()
                .child(controls::row(tr("Master password"), None, open))
                .children(status_line.map(|line| line.pb(rems_from_px(10.))));
        }
        let cancel = controls::quiet_button("vault-password-cancel", tr("Cancel"))
            .disabled(is_working)
            .on_click(cx.listener(|this, _, window, cx| this.close_password_form(window, cx)));
        let field = |label: &'static str, input: &Entity<InputState>| {
            labeled(label, controls::text_field(input).mask_toggle())
        };
        let change = controls::primary_button(
            "vault-change-password",
            if is_working {
                tr("Changing…")
            } else {
                tr("Change password")
            },
        )
        .loading(is_working)
        .disabled(is_working)
        .on_click(cx.listener(|this, _, window, cx| {
            this.submit(window, cx);
        }));
        block(controls::row_label(tr("Master password")))
            .child(form_text(tr(
                "Your recovery phrase keeps working. Other synced devices will ask you to sign in \
             again.",
            )))
            .child(field(tr("Current password"), &self.current_password))
            .child(field(tr("New password"), &self.new_password))
            .child(field(tr("Confirm new password"), &self.confirm_password))
            .children(status_line)
            .child(controls::dialog_footer(cancel, change))
    }

    fn render_phrase(&self, cx: &mut Context<Self>) -> gpui::Div {
        let caption = tr("Makes a new 24-word phrase. The old one stops working everywhere.");
        if !self.is_phrase_form_open {
            let open = controls::quiet_button("vault-phrase-open", tr("New phrase…")).on_click(
                cx.listener(|this, _, window, cx| {
                    this.is_phrase_form_open = true;
                    this.phrase_password
                        .update(cx, |state, cx| state.focus(window, cx));
                    cx.notify();
                }),
            );
            return controls::row(
                tr("Recovery phrase"),
                Some(tr("The old phrase stops working at once").into()),
                open,
            );
        }
        let cancel = controls::quiet_button("vault-phrase-cancel", tr("Cancel"))
            .disabled(self.is_making_phrase)
            .on_click(cx.listener(|this, _, window, cx| this.close_phrase_form(window, cx)));
        let make = controls::quiet_button("vault-new-phrase", tr("Make a new recovery phrase"))
            .loading(self.is_making_phrase)
            .disabled(self.is_making_phrase)
            .on_click(cx.listener(|this, _, window, cx| {
                this.make_new_phrase(window, cx);
            }));
        block(controls::row_label(tr("Recovery phrase")))
            .child(form_text(caption))
            .child(labeled(
                tr("Master password"),
                controls::text_field(&self.phrase_password).mask_toggle(),
            ))
            .children(
                self.phrase_error
                    .clone()
                    .map(|message| controls::status_line(message, cx.theme().danger)),
            )
            .child(controls::dialog_footer(cancel, make))
    }
}

impl Render for VaultPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .child(group(tr("Lock"), self.render_lock_rows(cx)))
            .child(group(
                tr("Password and recovery"),
                vec![
                    findable(tr("Master password"), self.render_password(cx)).into_any_element(),
                    findable(tr("Recovery phrase"), self.render_phrase(cx)).into_any_element(),
                ],
            ))
            .child(group(
                tr("Data"),
                vec![
                    findable(tr("Backup"), self.backup_form.clone()).into_any_element(),
                    findable(tr("Delete vault"), self.render_delete(cx)).into_any_element(),
                ],
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_complete_form_has_no_problem() {
        assert_eq!(password_change_problem("old", "new", "new"), None);
    }

    #[test]
    fn the_current_password_is_asked_for_first() {
        assert_eq!(
            password_change_problem("", "", "other"),
            Some(PasswordChangeProblem::EmptyCurrent)
        );
    }

    #[test]
    fn an_empty_new_password_is_a_problem_even_when_both_fields_agree() {
        assert_eq!(
            password_change_problem("old", "", ""),
            Some(PasswordChangeProblem::EmptyNew)
        );
    }

    #[test]
    fn the_new_password_must_be_confirmed() {
        assert_eq!(
            password_change_problem("old", "new", ""),
            Some(PasswordChangeProblem::EmptyConfirmation)
        );
        assert_eq!(
            password_change_problem("old", "new", "nwe"),
            Some(PasswordChangeProblem::Mismatch)
        );
    }

    #[test]
    fn the_new_password_must_differ_from_the_current_one() {
        assert_eq!(
            password_change_problem("same", "same", "same"),
            Some(PasswordChangeProblem::Unchanged)
        );
    }

    #[test]
    fn a_typo_in_the_confirmation_is_reported_before_an_unchanged_password() {
        assert_eq!(
            password_change_problem("same", "same", "sane"),
            Some(PasswordChangeProblem::Mismatch)
        );
    }
}
