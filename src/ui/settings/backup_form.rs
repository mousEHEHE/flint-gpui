//! "Export" on the Security page: the personal vault as one encrypted file.

use gpui::prelude::*;
use gpui::{Context, Entity, Window};
use gpui_component::{
    input::{InputEvent, InputState},
    v_flex, ActiveTheme as _, Disableable as _,
};
use secrecy::{ExposeSecret as _, SecretString};

use crate::preferences::Preferences;
use crate::touch_id::{self, METHOD_NAME};
use crate::ui::controls::{self, block};
use crate::ui::import_view::plural;
use crate::ui::rems_from_px;
use crate::ui::VaultState;
use crate::vault::backup::{BACKUP_EXTENSION, MIN_BACKUP_PASSWORD_CHARS};
use crate::vault::VaultError;

use super::teams_pane::{form_text, labeled};

/// The first thing wrong with the new password, or `None`.
fn password_problem(password: &str, confirmation: &str) -> Option<String> {
    if password.chars().count() < MIN_BACKUP_PASSWORD_CHARS {
        return Some(format!(
            "The backup password needs at least {MIN_BACKUP_PASSWORD_CHARS} characters."
        ));
    }
    (password != confirmation).then(|| "The backup passwords do not match.".to_string())
}

enum Status {
    Idle,
    Working,
    Saved(String),
    Failed(String),
}

pub struct BackupForm {
    vault_state: Entity<VaultState>,
    vault_password: Entity<InputState>,
    password: Entity<InputState>,
    confirmation: Entity<InputState>,
    is_open: bool,
    /// Asked when the form opens: the answer comes from the system.
    can_use_touch_id: bool,
    status: Status,
}

impl BackupForm {
    pub fn new(
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let masked_input = |window: &mut Window, cx: &mut Context<Self>| {
            let input = cx.new(|cx| InputState::new(window, cx).masked(true));
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.export(window, cx);
                }
            })
            .detach();
            input
        };
        // The typed passwords do not outlive the open vault.
        cx.observe_in(&vault_state, window, |this, vault_state, window, cx| {
            let is_working = matches!(this.status, Status::Working);
            if this.is_open && !is_working && vault_state.read(cx).manager().is_none() {
                this.close(window, cx);
            }
        })
        .detach();
        Self {
            vault_state,
            vault_password: masked_input(window, cx),
            password: masked_input(window, cx),
            confirmation: masked_input(window, cx),
            is_open: false,
            can_use_touch_id: false,
            status: Status::Idle,
        }
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_open = true;
        self.can_use_touch_id = Preferences::is_touch_id_enabled(cx) && touch_id::is_available();
        self.status = Status::Idle;
        self.vault_password
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn finish(&mut self, status: Status, window: &mut Window, cx: &mut Context<Self>) {
        let is_locked = self.vault_state.read(cx).manager().is_none();
        if is_locked || matches!(status, Status::Saved(_)) {
            self.close(window, cx);
        }
        self.status = status;
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [&self.vault_password, &self.password, &self.confirmation] {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.is_open = false;
        self.status = Status::Idle;
        cx.notify();
    }

    /// Check who asks, ask where to, then write. The records are read from the vault last, so
    /// one locked meanwhile gives nothing away.
    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.status, Status::Working) {
            return;
        }
        let secret =
            |input: &Entity<InputState>| SecretString::new(input.read(cx).value().to_string());
        let vault_password = secret(&self.vault_password);
        let password = secret(&self.password);
        let confirmation = secret(&self.confirmation);
        let is_vault_password_empty = vault_password.expose_secret().is_empty();
        let problem = if is_vault_password_empty && !self.can_use_touch_id {
            Some("Enter your master password.".to_string())
        } else {
            password_problem(password.expose_secret(), confirmation.expose_secret())
        };
        if let Some(problem) = problem {
            self.finish(Status::Failed(problem), window, cx);
            return;
        }
        let Some(vault) = self.vault_state.read(cx).manager() else {
            return;
        };
        let (slot, key) = (vault.password_slot(), vault.device_key());
        let kdf = slot.kdf_params().clone();
        let parent = touch_id::parent_window(window);
        self.status = Status::Working;
        cx.notify();

        let (tx, rx) = async_channel::bounded(1);
        // Argon2id and the Touch ID dialog both block.
        std::thread::spawn(move || {
            let confirmed = if is_vault_password_empty {
                touch_id::confirm(parent, &key).map_err(|e| format!("Not exported: {e}."))
            } else {
                slot.open(&vault_password).map(|_| ()).map_err(|e| match e {
                    VaultError::InvalidPassword => "Wrong master password.".to_string(),
                    e => format!("Not exported: {e}."),
                })
            };
            let _ = tx.try_send(confirmed);
        });

        let vault_state = self.vault_state.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(confirmed) = rx.recv().await else {
                return;
            };
            if let Err(problem) = confirmed {
                this.update_in(cx, |this, window, cx| {
                    this.finish(Status::Failed(problem), window, cx)
                })
                .ok();
                return;
            }
            let handle = rfd::AsyncFileDialog::new()
                .set_file_name(format!("flint.{BACKUP_EXTENSION}"))
                .add_filter("flint backup", &[BACKUP_EXTENSION])
                .save_file()
                .await;
            let Some(handle) = handle else {
                this.update_in(cx, |this, window, cx| this.finish(Status::Idle, window, cx))
                    .ok();
                return;
            };
            let path = handle.path().to_path_buf();
            let backup =
                vault_state.read_with(cx, |state, _| state.manager().map(|vm| vm.backup()));
            let status = match backup {
                None => Status::Failed("The vault was locked first, so nothing was saved.".into()),
                Some(backup) => {
                    let what = format!(
                        "{} and {}",
                        plural(backup.entries.len(), "host"),
                        plural(backup.keys.len(), "key")
                    );
                    let shown = path.display().to_string();
                    let written = cx
                        .background_executor()
                        .spawn(async move { backup.write(&path, &password, &kdf) })
                        .await;
                    match written {
                        Ok(()) => {
                            tracing::info!(path = %shown, "vault exported");
                            Status::Saved(format!("Saved {what} to {shown}"))
                        }
                        Err(e) => {
                            tracing::error!(?e, path = %shown, "failed to export the vault");
                            Status::Failed(format!("Could not save the file: {e}"))
                        }
                    }
                }
            };
            this.update_in(cx, |this, window, cx| this.finish(status, window, cx))
                .ok();
        })
        .detach();
    }

    fn render_row(&self, cx: &mut Context<Self>) -> gpui::Div {
        let open = controls::quiet_button("backup-open", "Export…")
            .on_click(cx.listener(|this, _, window, cx| this.open(window, cx)));
        let result = match &self.status {
            Status::Saved(note) => Some(controls::status_line(note.clone(), crate::theme::text())),
            Status::Failed(note) => Some(controls::status_line(note.clone(), cx.theme().danger)),
            _ => None,
        };
        v_flex()
            .child(controls::row(
                "Export to a file",
                Some(
                    "Your personal hosts, keys, snippets and proxies in one encrypted file. \
                     Import opens it again."
                        .into(),
                ),
                open,
            ))
            .children(result.map(|line| {
                line.px(rems_from_px(controls::ROW_INSET))
                    .pb(rems_from_px(10.))
            }))
    }
}

impl Render for BackupForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.is_open {
            return self.render_row(cx);
        }
        let is_working = matches!(self.status, Status::Working);
        let vault = self.vault_state.read(cx).manager();
        let left_out = vault.map_or(0, |vault| vault.team_record_count());
        let field = |label: String, input: &Entity<InputState>| {
            labeled(label, controls::text_field(input).mask_toggle())
        };
        let vault_label = if self.can_use_touch_id {
            format!("Master password, or leave it empty to use {METHOD_NAME}")
        } else {
            "Master password".to_string()
        };
        let cancel = controls::quiet_button("backup-cancel", "Cancel")
            .disabled(is_working)
            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let export = controls::primary_button("backup-export", "Export")
            .loading(is_working)
            .disabled(is_working)
            .on_click(cx.listener(|this, _, window, cx| this.export(window, cx)));
        let error = match &self.status {
            Status::Failed(message) => Some(message.clone()),
            _ => None,
        };
        block(form_text(
            "Anyone with the file and its password can read everything in it: your passwords, \
             private keys and code secrets.",
        ))
        .children((left_out > 0).then(|| {
            form_text(format!(
                "{} left out.",
                match left_out {
                    1 => "1 team record is".to_string(),
                    count => format!("{count} team records are"),
                }
            ))
        }))
        .child(field(vault_label, &self.vault_password))
        .child(field("New password for the file".into(), &self.password))
        .child(controls::description_text(format!(
            "At least {MIN_BACKUP_PASSWORD_CHARS} characters: whoever copies the file can try \
             passwords without a limit."
        )))
        .child(field("Repeat the new password".into(), &self.confirmation))
        .children(error.map(|message| controls::status_line(message, cx.theme().danger)))
        .child(controls::dialog_footer(cancel, export))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_password_is_long_and_typed_twice() {
        assert!(password_problem("ninechars", "ninechars")
            .unwrap()
            .contains("10 characters"));
        assert_eq!(password_problem("ten chars!", "ten chars!"), None);
        // Letters count, not bytes.
        assert!(password_problem("пароль", "пароль").is_some());
        assert!(password_problem("ten chars!", "ten chars?")
            .unwrap()
            .contains("do not match"));
    }
}
