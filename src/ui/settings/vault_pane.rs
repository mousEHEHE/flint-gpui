//! The Security section of Settings: lock the vault now, Touch ID or Windows
//! Hello, remembered unlock, change the
//! master password or the recovery phrase, and delete the vault.

use gpui::prelude::*;
use gpui::{div, App, Context, Entity, EventEmitter, Window};
use gpui_component::{
    h_flex,
    input::{InputEvent, InputState},
    v_flex, ActiveTheme as _, Disableable as _, Icon,
};
use secrecy::{ExposeSecret as _, SecretString};

use crate::account::{self, AccountError, Api};
use crate::preferences::{LockAfter, Preferences, RememberUnlock};
use crate::touch_id::METHOD_NAME;
use crate::ui::keymap;
use crate::ui::rems_from_px;
use crate::ui::VaultState;

use super::backup_form::BackupForm;
use super::common::{findable, row};
use super::teams_pane::{danger_text_button, form_text, labeled};
use crate::ui::controls::{self, block, description_text, group};
use crate::vault::{NewPasswordSlot, VaultError, VaultManager};

#[cfg(target_os = "macos")]
const TOUCH_ID_CAPTION: &str =
    "Unlock with your finger. Add a new finger later and you'll need the password once.";
#[cfg(not(target_os = "macos"))]
const TOUCH_ID_CAPTION: &str = "Unlock with your face, fingerprint or PIN.";

pub enum VaultPaneEvent {
    LockRequested,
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
            Self::EmptyCurrent => "Enter your current password.",
            Self::EmptyNew => "Choose a new password.",
            Self::EmptyConfirmation => "Type the new password again to confirm it.",
            Self::Mismatch => "The new passwords do not match.",
            Self::Unchanged => "The new password is the same as the current one.",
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
        return Err("The account is still being updated after the recovery. Try again shortly.");
    }
    match &state.session_token {
        Some(token) => Ok(Some(token.clone())),
        None => Err("Sign in to sync again first (Settings, Sync), then change the password."),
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
                    this.touch_id_error = Some(format!("{METHOD_NAME} was not turned on: {e}"));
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

    fn render_remember_unlock(&self, cx: &Context<Self>) -> impl IntoElement {
        let pane = cx.entity().downgrade();
        controls::segmented(
            "vault-remember-unlock",
            RememberUnlock::ALL
                .into_iter()
                .map(|choice| (choice, choice.label().into()))
                .collect(),
            Some(Preferences::remember_unlock(cx)),
            move |choice, _, cx| {
                pane.update(cx, |this, cx| this.set_remember_unlock(choice, cx))
                    .ok();
            },
        )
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
                format!("Unlock with {METHOD_NAME}"),
                Some(TOUCH_ID_CAPTION.into()),
                toggle,
            ))
            .children(self.touch_id_error.clone().map(|message| {
                controls::status_line(message, cx.theme().danger)
                    .px(rems_from_px(14.))
                    .pb(rems_from_px(10.))
            }));
        // The search calls it Touch ID on Windows too.
        findable("Unlock with Touch ID", content).into_any_element()
    }

    /// Replace the recovery phrase. The new one takes over the window until
    /// the user confirms they saved it, as after a recovery.
    fn make_new_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_making_phrase {
            return;
        }
        let password = SecretString::new(self.phrase_password.read(cx).value().to_string());
        if password.expose_secret().is_empty() {
            self.phrase_error = Some("Enter your master password.".into());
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
                        Some("Wrong master password.".to_string())
                    }
                    Some(Err(e)) if is_on_server => Some(format!(
                        "Your account now takes the phrase shown, but this device could not \
                         save it ({e}). Write it down: this device still opens with the old one."
                    )),
                    Some(Err(e)) => Some(format!("The recovery phrase was not changed: {e}")),
                    None => Some(
                        "The vault was locked first, so the new phrase was not saved. If it \
                         syncs, the account no longer takes the old phrase: make a new \
                         phrase again."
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
            self.delete_error = Some("Enter your master password.".into());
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
            Err(VaultError::InvalidPassword) => return Err("Wrong master password.".into()),
            Err(e) => return Err(format!("The vault was not deleted: {e}")),
        }
        // The lock screen has its own way to delete; this one was asked for
        // on a vault that has been locked since, so it is dropped.
        if self.vault_state.read(cx).manager().is_none() {
            return Err("The vault was locked first, so it was not deleted.".into());
        }
        crate::ui::root_view::delete_vault(&self.vault_state, cx)
            .map_err(|e| format!("The vault was not deleted: {e}"))
    }

    fn render_delete(&self, cx: &mut Context<Self>) -> gpui::Div {
        let caption = "Deletes every host, key and snippet on this device and closes all \
                       sessions. A synced account keeps its copy. Without sync this cannot be \
                       undone.";

        if !self.is_confirming_delete {
            return controls::row(
                "Delete vault",
                Some(caption.into()),
                danger_text_button("vault-delete", "Delete vault…", cx).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.is_confirming_delete = true;
                        this.delete_password
                            .update(cx, |state, cx| state.focus(window, cx));
                        cx.notify();
                    },
                )),
            );
        }
        let cancel = controls::quiet_button("vault-delete-cancel", "Cancel")
            .disabled(self.is_deleting)
            .on_click(cx.listener(|this, _, window, cx| {
                this.is_confirming_delete = false;
                this.delete_error = None;
                this.delete_password
                    .update(cx, |state, cx| state.set_value("", window, cx));
                cx.notify();
            }));
        let delete = danger_text_button("vault-delete-confirm", "Delete vault", cx)
            .icon(Icon::empty().path("icons/trash.svg"))
            .loading(self.is_deleting)
            .disabled(self.is_deleting)
            .on_click(cx.listener(|this, _, window, cx| {
                this.delete_vault(window, cx);
            }));
        block(form_text(caption))
            .child(labeled(
                "Enter your master password to confirm.",
                controls::text_field(&self.delete_password).mask_toggle(),
            ))
            .children(
                self.delete_error
                    .clone()
                    .map(|message| controls::status_line(message, cx.theme().danger)),
            )
            .child(controls::dialog_footer(cancel, delete))
    }

    fn close_password_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [
            &self.current_password,
            &self.new_password,
            &self.confirm_password,
        ] {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.is_password_form_open = false;
        self.status = ChangeStatus::Idle;
        cx.notify();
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
                self.status = ChangeStatus::Failed("Wrong current password.".into());
                self.current_password
                    .update(cx, |state, cx| state.focus(window, cx));
            }
            Some(Err(e)) if is_out_of_step(&e) => {
                self.status = ChangeStatus::Failed(
                    "The sync account has a different password than this vault. Sign out \
                     under Settings, Sync and sign in again with the account's password."
                        .into(),
                );
            }
            Some(Err(AccountError::Api(api))) if api.is_session_ended() => {
                self.status = ChangeStatus::Failed(
                    "The sync account signed this device out. Sign in again (Settings, Sync), \
                     then change the password."
                        .into(),
                );
            }
            Some(Err(e)) => {
                self.status = ChangeStatus::Failed(format!("The password was not changed: {e}"));
            }
            None => {
                self.status = ChangeStatus::Failed(
                    "The vault was locked first, so its password was not changed. If it \
                     syncs, the account already has the new one: sign out under Settings, \
                     Sync and sign in again with the new password."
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
        let lock_caption: gpui::SharedString = match keymap::label("app.lock", cx) {
            Some(keys) => {
                format!("Locks flint right away. Open sessions keep running. {keys}").into()
            }
            None => "Locks flint right away. Open sessions keep running.".into(),
        };
        let mut lock_rows = vec![row(
            "Lock now",
            Some(lock_caption),
            controls::quiet_button("vault-lock-now", "Lock now").on_click(cx.listener(
                |_, _, _, cx| {
                    cx.emit(VaultPaneEvent::LockRequested);
                },
            )),
        )
        .into_any_element()];
        lock_rows.push(
            row(
                "Lock after",
                Some("Without a key press or a mouse move in flint.".into()),
                controls::segmented(
                    "lock-after",
                    LockAfter::ALL
                        .map(|choice| (choice, choice.label().into()))
                        .to_vec(),
                    Some(Preferences::lock_after(cx)),
                    |choice, _, cx| Preferences::update(cx, |prefs| prefs.lock_after = choice),
                ),
            )
            .into_any_element(),
        );
        lock_rows.push(
            row(
                "Lock when the computer sleeps",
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
            findable(
                "Remember unlock",
                wide_row(
                    "Remember unlock",
                    "From your next unlock, flint starts without asking for the password until \
                     the time runs out. Until then, anyone who can use your account on this \
                     computer can open your hosts and keys. Locking the vault ends it.",
                    self.render_remember_unlock(cx),
                ),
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
                "Master password changed. Use it the next time you unlock.",
                crate::theme::text(),
            )),
            ChangeStatus::Failed(message) => {
                Some(controls::status_line(message.clone(), cx.theme().danger))
            }
        };
        if !self.is_password_form_open {
            let open = controls::quiet_button("vault-password-open", "Change…").on_click(
                cx.listener(|this, _, window, cx| {
                    this.is_password_form_open = true;
                    this.status = ChangeStatus::Idle;
                    this.current_password
                        .update(cx, |state, cx| state.focus(window, cx));
                    cx.notify();
                }),
            );
            return v_flex()
                .child(controls::row(
                    "Master password",
                    Some("Unlocks the vault on this computer".into()),
                    open,
                ))
                .children(status_line.map(|line| {
                    line.px(rems_from_px(controls::ROW_INSET))
                        .pb(rems_from_px(10.))
                }));
        }
        let cancel = controls::quiet_button("vault-password-cancel", "Cancel")
            .disabled(is_working)
            .on_click(cx.listener(|this, _, window, cx| this.close_password_form(window, cx)));
        let field = |label: &'static str, input: &Entity<InputState>| {
            labeled(label, controls::text_field(input).mask_toggle())
        };
        let change = controls::primary_button(
            "vault-change-password",
            if is_working {
                "Changing…"
            } else {
                "Change password"
            },
        )
        .loading(is_working)
        .disabled(is_working)
        .on_click(cx.listener(|this, _, window, cx| {
            this.submit(window, cx);
        }));
        block(form_text(
            "Your recovery phrase keeps working. Other synced devices will ask you to sign in \
             again.",
        ))
        .child(field("Current password", &self.current_password))
        .child(field("New password", &self.new_password))
        .child(field("Confirm new password", &self.confirm_password))
        .children(status_line)
        .child(controls::dialog_footer(cancel, change))
    }

    fn render_phrase(&self, cx: &mut Context<Self>) -> gpui::Div {
        let caption = "Makes a new 24-word phrase. The old one stops working everywhere.";
        if !self.is_phrase_form_open {
            let open = controls::quiet_button("vault-phrase-open", "New phrase…").on_click(
                cx.listener(|this, _, window, cx| {
                    this.is_phrase_form_open = true;
                    this.phrase_password
                        .update(cx, |state, cx| state.focus(window, cx));
                    cx.notify();
                }),
            );
            return controls::row("Recovery phrase", Some(caption.into()), open);
        }
        let cancel = controls::quiet_button("vault-phrase-cancel", "Cancel")
            .disabled(self.is_making_phrase)
            .on_click(cx.listener(|this, _, window, cx| {
                this.is_phrase_form_open = false;
                this.phrase_error = None;
                this.phrase_password
                    .update(cx, |state, cx| state.set_value("", window, cx));
                cx.notify();
            }));
        let make = controls::quiet_button("vault-new-phrase", "Make a new recovery phrase")
            .loading(self.is_making_phrase)
            .disabled(self.is_making_phrase)
            .on_click(cx.listener(|this, _, window, cx| {
                this.make_new_phrase(window, cx);
            }));
        block(form_text(caption))
            .child(labeled(
                "Master password",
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

/// A row whose long description runs under the title at the full text
/// width, so the control keeps its place at the end of the first line.
fn wide_row(
    label: &'static str,
    description: &'static str,
    control: impl IntoElement,
) -> impl IntoElement {
    v_flex()
        .min_h(rems_from_px(44.))
        .px(rems_from_px(14.))
        .py(rems_from_px(8.))
        .child(
            h_flex()
                .gap(rems_from_px(24.))
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(rems_from_px(13.))
                        .text_color(crate::theme::text())
                        .child(label),
                )
                .child(control),
        )
        .child(description_text(description))
}

impl Render for VaultPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .child(group("Lock", self.render_lock_rows(cx)))
            .child(group(
                "Password and recovery",
                vec![
                    findable("Master password", self.render_password(cx)).into_any_element(),
                    findable("Recovery phrase", self.render_phrase(cx)).into_any_element(),
                ],
            ))
            .child(group(
                "Backup",
                vec![findable("Export to a file", self.backup_form.clone()).into_any_element()],
            ))
            .child(group(
                "Delete vault",
                vec![findable("Delete vault", self.render_delete(cx)).into_any_element()],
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
