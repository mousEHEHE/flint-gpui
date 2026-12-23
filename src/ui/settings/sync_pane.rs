//! The Sync section of Settings: sign in with GitHub, see whether the vault
//! is in step with the account, sign out.

use gpui::prelude::*;
use gpui::{div, App, Context, Entity, SharedString, Window};
use gpui_component::{
    button::Button,
    h_flex,
    input::{InputEvent, InputState},
    v_flex, ActiveTheme as _, Disableable as _, Icon,
};
use secrecy::SecretString;
use uuid::Uuid;

use crate::account::api::DeviceSession;
use crate::account::{self, AccountError, Api};
use crate::preferences::Preferences;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::rems_from_px;
use crate::ui::sync_service::{SignIn, SyncService};
use crate::ui::VaultState;
use crate::vault::VaultError;

use super::ago;
use super::common::{findable, row};
use super::teams_pane::{danger_text_button, form_text, icon_button, labeled};
use crate::ui::controls::{self, block, description_text, group};

pub struct SyncPane {
    vault_state: Entity<VaultState>,
    service: Entity<SyncService>,
    password: Entity<InputState>,
    /// The devices signed in to the account; `None` until the server answered.
    devices: Option<Vec<DeviceSession>>,
    /// The device being signed out right now.
    signing_out: Option<Uuid>,
    is_loading_devices: bool,
    device_error: Option<String>,
    is_confirming_delete: bool,
    delete_password: Entity<InputState>,
    is_deleting: bool,
    delete_error: Option<String>,
}

impl SyncPane {
    pub fn new(
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let service = SyncService::global(cx);
        cx.observe(&service, |this, _, cx| {
            // Signed out: the list belonged to that session.
            if this.session_token(cx).is_none() {
                this.devices = None;
                this.device_error = None;
            }
            // Signed in while the pane was open: the list is still missing.
            // A failed load waits for the Retry button.
            let is_missing = this.devices.is_none() && this.device_error.is_none();
            if is_missing && !this.is_loading_devices {
                this.load_devices(None, cx);
            }
            cx.notify();
        })
        .detach();
        cx.observe(&vault_state, |_, _, cx| cx.notify()).detach();

        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        cx.subscribe_in(
            &password,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_password(window, cx);
                }
            },
        )
        .detach();

        let delete_password = cx.new(|cx| InputState::new(window, cx).masked(true));
        cx.subscribe_in(
            &delete_password,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.delete_account(window, cx);
                }
            },
        )
        .detach();

        let mut this = Self {
            vault_state,
            service,
            password,
            devices: None,
            signing_out: None,
            is_loading_devices: false,
            device_error: None,
            is_confirming_delete: false,
            delete_password,
            is_deleting: false,
            delete_error: None,
        };
        this.load_devices(None, cx);
        this
    }

    fn session_token(&self, cx: &Context<Self>) -> Option<String> {
        self.vault_state
            .read(cx)
            .manager()?
            .sync_state()?
            .session_token
            .clone()
    }

    /// Fetch the list of devices, after signing `sign_out` out of the account
    /// when one is given.
    fn load_devices(&mut self, sign_out: Option<Uuid>, cx: &mut Context<Self>) {
        let Some(token) = self.session_token(cx) else {
            return;
        };
        self.signing_out = sign_out;
        self.is_loading_devices = true;
        self.device_error = None;
        cx.notify();

        let asked_with = token.clone();
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let api = Api::shared();
            let devices = sign_out
                .map_or(Ok(()), |id| api.revoke_session(&token, id))
                .and_then(|()| api.sessions(&token));
            let _ = tx.try_send(devices);
        });
        cx.spawn(async move |this, cx| {
            let Ok(devices) = rx.recv().await else { return };
            this.update(cx, |this, cx| {
                this.signing_out = None;
                this.is_loading_devices = false;
                // Signed out or in again since: the answer is about another session.
                if this.session_token(cx).as_ref() != Some(&asked_with) {
                    this.load_devices(None, cx);
                    return;
                }
                match devices {
                    Ok(devices) => this.devices = Some(devices),
                    Err(e) => this.device_error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Delete the account on the server, then forget it here. The records
    /// stay in this vault.
    fn delete_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_deleting {
            return;
        }
        let password = self.delete_password.read(cx).value().to_string();
        let (Some(token), false) = (self.session_token(cx), password.is_empty()) else {
            return;
        };
        let Some(slot) = self
            .vault_state
            .read(cx)
            .manager()
            .map(|vault| vault.password_slot())
        else {
            return;
        };
        self.delete_password
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.is_deleting = true;
        self.delete_error = None;
        cx.notify();

        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let password = SecretString::new(password);
            let _ = tx.try_send(account::delete_account(
                &Api::shared(),
                &token,
                &slot,
                &password,
            ));
        });
        cx.spawn(async move |this, cx| {
            let Ok(deleted) = rx.recv().await else { return };
            this.update(cx, |this, cx| {
                this.is_deleting = false;
                match deleted {
                    Ok(()) => {
                        tracing::info!("sync account deleted");
                        this.is_confirming_delete = false;
                        this.devices = None;
                        this.service.update(cx, |service, cx| service.sign_out(cx));
                    }
                    Err(e) => this.delete_error = Some(delete_problem(&e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn submit_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let password = self.password.read(cx).value().to_string();
        if password.is_empty() {
            return;
        }
        self.password
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.service.update(cx, |service, cx| {
            service.submit_password(SecretString::new(password), cx);
        });
    }
}

fn delete_problem(error: &AccountError) -> String {
    match error {
        AccountError::Vault(VaultError::InvalidPassword) => "Wrong master password.".into(),
        AccountError::Api(api) if api.code() == Some("owns_teams") => {
            "You own a team. Delete it or hand it over first (Settings, Teams).".into()
        }
        other => format!("The account was not deleted: {other}"),
    }
}

impl SyncPane {
    fn render_devices(&self, cx: &mut Context<Self>) -> gpui::Div {
        let Some(devices) = &self.devices else {
            let Some(error) = self.device_error.clone() else {
                return group(
                    "Devices",
                    vec![row("Loading…", None, div()).into_any_element()],
                );
            };
            let retry = controls::quiet_button("devices-retry", "Retry")
                .on_click(cx.listener(|this, _, _, cx| this.load_devices(None, cx)));
            return group(
                "Devices",
                vec![row("The devices did not load", Some(error.into()), retry).into_any_element()],
            );
        };
        let rows = devices
            .clone()
            .into_iter()
            .enumerate()
            .map(|(ix, device)| self.render_device(ix, device, cx).into_any_element())
            .collect();
        group(format!("Devices · {}", devices.len()), rows).children(
            self.device_error
                .clone()
                .map(|e| controls::status_line(e, cx.theme().danger).mt(rems_from_px(6.))),
        )
    }

    /// A device; another one gets its sign-out button on hover or focus.
    fn render_device(&self, ix: usize, device: DeviceSession, cx: &mut Context<Self>) -> gpui::Div {
        let id = device.id;
        let device_name = device.device_name.clone();
        let row_group: SharedString = format!("sync-device-{ix}").into();
        // "2026-10-11T08:15:00Z": the day is enough here.
        let day: String = device.last_seen_at.chars().take(10).collect();
        let is_signing_out = self.signing_out == Some(id);
        let icon = match device.platform.to_lowercase().as_str() {
            "macos" | "windows" | "linux" => "icons/laptop.svg",
            _ => "icons/monitor.svg",
        };
        let tile = div()
            .flex_none()
            .size(rems_from_px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems_from_px(crate::theme::control_radius()))
            .bg(crate::theme::element())
            .border_1()
            .border_color(crate::theme::border())
            .child(
                Icon::empty()
                    .path(icon)
                    .size(rems_from_px(15.))
                    .text_color(crate::theme::muted_gray()),
            );

        let end: gpui::AnyElement = if device.is_current {
            div()
                .text_size(rems_from_px(12.))
                .text_color(crate::theme::muted_gray())
                .child("This device")
                .into_any_element()
        } else {
            let seen = div()
                .text_size(rems_from_px(12.))
                .text_color(crate::theme::text_dim())
                .child(if is_signing_out {
                    "Signing out…".to_string()
                } else {
                    format!("Last seen {day}")
                });
            let sign_out = icon_button(
                SharedString::from(format!("device-{id}")),
                Icon::empty().path("icons/x.svg"),
                "Sign out",
            )
            .loading(is_signing_out)
            .disabled(self.signing_out.is_some())
            .when(!is_signing_out, |el| el.opacity(0.))
            .group_hover(row_group.clone(), |s| s.opacity(1.))
            .focus_visible(|s| s.opacity(1.))
            .when(self.signing_out.is_none(), |el| {
                el.on_click(cx.listener(move |_, _, window, cx| {
                    let question = Question {
                        title: "Sign out this device?".into(),
                        message: format!(
                            "{device_name} stops syncing until someone signs in on it again. \
                             The hosts and keys already on it stay there."
                        )
                        .into(),
                        preview: None,
                        confirm_label: "Sign out".into(),
                        is_danger: true,
                    };
                    let this = cx.weak_entity();
                    confirm_dialog::ask(question, window, cx, move |_, cx| {
                        this.update(cx, |this, cx| this.load_devices(Some(id), cx))
                            .ok();
                    });
                }))
            });
            h_flex()
                .gap(rems_from_px(8.))
                .items_center()
                .child(seen)
                .child(sign_out)
                .into_any_element()
        };

        h_flex()
            .group(row_group)
            .min_h(rems_from_px(44.))
            .px(rems_from_px(14.))
            .py(rems_from_px(8.))
            .gap(rems_from_px(12.))
            .items_center()
            .child(tile)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(rems_from_px(13.))
                            .text_color(crate::theme::text())
                            .truncate()
                            .child(device.device_name),
                    )
                    .child(description_text(device.platform)),
            )
            .child(end)
    }

    /// Sign out and delete account, quiet and red, at the foot of the page.
    fn render_foot(&self, login: String, cx: &mut Context<Self>) -> gpui::Div {
        let foot = h_flex()
            .mt(rems_from_px(20.))
            .min_h(rems_from_px(44.))
            .px(rems_from_px(2.))
            .gap(rems_from_px(16.))
            .items_center()
            .child(
                danger_text_button("sync-sign-out", "Sign out", cx).on_click(cx.listener(
                    move |this, _, window, cx| {
                        let question = Question {
                            title: format!("Sign out of @{login}?").into(),
                            message: "This device stops syncing. To sync again, sign in with \
                                      GitHub and your master password. Every record stays in \
                                      this vault and in the account."
                                .into(),
                            preview: None,
                            confirm_label: "Sign out".into(),
                            is_danger: true,
                        };
                        let service = this.service.clone();
                        confirm_dialog::ask(question, window, cx, move |_, cx| {
                            service.update(cx, |service, cx| service.sign_out(cx))
                        });
                    },
                )),
            )
            .child(
                form_text("Signing out keeps every record in this vault and in the account.")
                    .flex_1(),
            )
            .when(!self.is_confirming_delete, |el| {
                el.child(
                    danger_text_button("account-delete", "Delete account…", cx).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.is_confirming_delete = true;
                            this.delete_password
                                .update(cx, |state, cx| state.focus(window, cx));
                            cx.notify();
                        }),
                    ),
                )
            });
        v_flex().child(foot).when(self.is_confirming_delete, |el| {
            el.child(self.render_delete(cx))
        })
    }

    fn render_delete(&self, cx: &mut Context<Self>) -> gpui::Div {
        let cancel = controls::quiet_button("account-delete-cancel", "Cancel")
            .disabled(self.is_deleting)
            .on_click(cx.listener(|this, _, window, cx| {
                this.is_confirming_delete = false;
                this.delete_error = None;
                this.delete_password
                    .update(cx, |state, cx| state.set_value("", window, cx));
                cx.notify();
            }));
        let delete = danger_text_button("account-delete-confirm", "Delete account", cx)
            .icon(Icon::empty().path("icons/trash.svg"))
            .loading(self.is_deleting)
            .disabled(self.is_deleting)
            .on_click(cx.listener(|this, _, window, cx| {
                this.delete_account(window, cx);
            }));
        let form = block(form_text(
            "This removes the account and everything stored for it on the server, and signs \
             out every device. The records in this vault stay. Enter your master password to \
             confirm.",
        ))
        .child(labeled(
            "Master password",
            controls::text_field(&self.delete_password).mask_toggle(),
        ))
        .children(
            self.delete_error
                .clone()
                .map(|e| controls::status_line(e, cx.theme().danger)),
        )
        .child(controls::dialog_footer(cancel, delete));
        group("Delete account", vec![form.into_any_element()])
    }

    /// The signed-in account: who, how the sync stands, the devices.
    fn render_account(&self, login: String, cx: &mut Context<Self>) -> gpui::Div {
        let service = self.service.read(cx);
        let (fg, danger) = (cx.theme().foreground, cx.theme().danger);
        let green = crate::theme::status_online();
        let dot = |color: gpui::Hsla| div().size(rems_from_px(7.)).rounded_full().bg(color);
        let status = match (&service.sync_error, service.is_syncing, service.last_synced) {
            (_, true, _) => h_flex().child("Syncing…").text_color(fg),
            (Some(error), _, _) => h_flex()
                .gap(rems_from_px(8.))
                .text_color(danger)
                .child(dot(danger))
                .child(format!("Last sync failed: {error}")),
            (None, _, Some(at)) => h_flex()
                .gap(rems_from_px(8.))
                .text_color(green)
                .child(dot(green))
                .child("Synced")
                .child(
                    div()
                        .text_color(crate::theme::text_dim())
                        .child(format!("· {}", ago(at))),
                ),
            (None, _, None) => h_flex().child("Not synced yet").text_color(fg),
        };
        let sync_now = controls::quiet_button("sync-now", "Sync now")
            .icon(Icon::empty().path("icons/rotate-cw.svg"))
            .disabled(service.is_syncing)
            .on_click(cx.listener(|this, _, _, cx| {
                this.service
                    .update(cx, |service, cx| service.refresh_all(cx));
            }));
        let status_row = h_flex()
            .min_h(rems_from_px(44.))
            .px(rems_from_px(14.))
            .py(rems_from_px(8.))
            .gap(rems_from_px(24.))
            .items_center()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        status
                            .text_size(rems_from_px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM),
                    )
                    .child(description_text(
                        "Changes sync on their own within a couple of minutes.",
                    )),
            )
            .child(sync_now);

        let avatar = div()
            .flex_none()
            .size(rems_from_px(44.))
            .rounded_full()
            .bg(crate::theme::element_active())
            .flex()
            .items_center()
            .justify_center()
            .text_size(rems_from_px(15.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(fg)
            .map(|el| match service.avatar.clone() {
                Some(image) => el.child(
                    gpui::img(image)
                        .size_full()
                        .rounded_full()
                        .object_fit(gpui::ObjectFit::Cover),
                ),
                None => el.child(initials(&login)),
            });
        let account = h_flex()
            .px(rems_from_px(14.))
            .py(rems_from_px(16.))
            .gap(rems_from_px(14.))
            .items_center()
            .child(avatar)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(rems_from_px(15.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child(format!("@{login}")),
                    )
                    .child(description_text("Signed in with GitHub")),
            );

        v_flex()
            .child(group("", vec![account.into_any_element()]))
            .child(group(
                "",
                vec![
                    findable("Sync now", status_row).into_any_element(),
                    render_auto_apply(cx).into_any_element(),
                ],
            ))
            .child(findable("Devices", self.render_devices(cx)))
            .child(findable("Delete account", self.render_foot(login, cx)))
    }
}

/// Only drawn while signed in: without sync no other device sends settings.
fn render_auto_apply(cx: &App) -> gpui::Div {
    row(
        "Apply settings from other devices automatically",
        Some(
            "With sync on, the theme, fonts, terminal and shortcuts follow you. Off, \
             flint asks first."
                .into(),
        ),
        controls::switch(
            "settings-auto-apply",
            cx.global::<Preferences>().is_settings_auto_applied,
            |is_on, _, cx| Preferences::update(cx, |prefs| prefs.is_settings_auto_applied = is_on),
        ),
    )
}

/// Up to two letters for the avatar: the first of each of the first two
/// parts of the login, so "alex-kim" gives "AK" and "alex" gives "A".
fn initials(login: &str) -> String {
    login
        .split(['-', '_', '.'])
        .filter_map(|part| part.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}

impl SyncPane {
    fn sign_in_button(&self, label: &'static str, cx: &mut Context<Self>) -> Button {
        controls::primary_button("sync-sign-in", label).on_click(cx.listener(|this, _, _, cx| {
            this.service
                .update(cx, |service, cx| service.start_sign_in(cx))
        }))
    }

    fn cancel_button(&self, cx: &mut Context<Self>) -> Button {
        controls::quiet_button("sync-cancel", "Cancel").on_click(cx.listener(|this, _, _, cx| {
            this.service
                .update(cx, |service, cx| service.cancel_sign_in(cx))
        }))
    }

    /// The master password step of signing in or creating the account.
    fn render_password_step(&self, cx: &mut Context<Self>) -> gpui::Div {
        let service = self.service.read(cx);
        let is_working = matches!(service.sign_in, SignIn::Working(_));
        let sign_in_error = service
            .sign_in_error
            .clone()
            .map(|e| controls::status_line(e, cx.theme().danger));
        let (SignIn::Password(step) | SignIn::Working(step)) = &service.sign_in else {
            return div();
        };
        let (title, text, action) = if step.is_new {
            (
                format!("Create a sync account for @{}", step.github_login),
                "Your master password will protect the synced copy as well: enter it to \
                 confirm. You will get a new recovery phrase, and the current one stops \
                 working.",
                "Create account",
            )
        } else {
            (
                format!("Sign in as @{}", step.github_login),
                "Enter the master password of your flint account. This vault switches \
                 to it: from now on it opens with that password and that account's \
                 recovery phrase. Hosts already here are kept and added to the account.",
                "Sign in",
            )
        };
        let submit = controls::primary_button("sync-submit-password", action)
            .loading(is_working)
            .disabled(is_working)
            .on_click(cx.listener(|this, _, window, cx| {
                this.submit_password(window, cx);
            }));
        card(
            v_flex()
                .gap(rems_from_px(8.))
                .child(heading(title))
                .child(form_text(text))
                .child(labeled(
                    "Master password",
                    controls::text_field(&self.password).mask_toggle(),
                ))
                .children(sign_in_error)
                .child(controls::dialog_footer(
                    self.cancel_button(cx).disabled(is_working),
                    submit,
                )),
        )
    }
}

fn heading(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(rems_from_px(13.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(crate::theme::text())
        .child(text.into())
}

fn card(content: gpui::Div) -> gpui::Div {
    group("", vec![block(content).into_any_element()])
}

impl Render for SyncPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let account = self.vault_state.read(cx).manager().and_then(|vault| {
            let state = vault.sync_state()?;
            Some((state.github_login.clone(), state.session_token.is_some()))
        });
        let service = self.service.read(cx);
        let (is_browser, is_password_step) = match service.sign_in {
            SignIn::Idle => (false, false),
            SignIn::Browser => (true, false),
            SignIn::Password(_) | SignIn::Working(_) => (false, true),
        };
        let sign_in_error = service
            .sign_in_error
            .clone()
            .map(|e| controls::status_line(e, cx.theme().danger));

        match (is_browser, is_password_step, account) {
            (true, _, _) => card(
                v_flex()
                    .gap(rems_from_px(8.))
                    .child(heading("Sign in with GitHub"))
                    .child(form_text(
                        "Finish signing in from your browser, then come back here. GitHub only \
                         tells flint who you are; it gets no access to your repositories.",
                    ))
                    .child(controls::dialog_footer(self.cancel_button(cx), div())),
            ),

            (false, true, _) => self.render_password_step(cx),

            (false, false, None) => v_flex()
                .child(
                    form_text(
                        "Same hosts, keys and snippets on every computer. Only your master \
                         password or recovery phrase can unlock them.",
                    )
                    .mt(rems_from_px(2.)),
                )
                .child(findable(
                    "Sign in with GitHub",
                    card(
                        v_flex()
                            .gap(rems_from_px(8.))
                            .child(crate::ui::lock_screen::sync_promise(cx))
                            .children(sign_in_error)
                            .child(controls::dialog_footer(
                                div(),
                                self.sign_in_button("Sign in with GitHub", cx),
                            )),
                    ),
                )),

            (false, false, Some((login, false))) => {
                let forget = controls::quiet_button("sync-sign-out", "Forget account").on_click(
                    cx.listener(|this, _, _, cx| {
                        this.service.update(cx, |service, cx| service.sign_out(cx))
                    }),
                );
                card(
                    v_flex()
                        .gap(rems_from_px(8.))
                        .child(heading(format!("Signed out of @{login}")))
                        .child(form_text(
                            "The account ended this device's session: its password was changed \
                             or the device was signed out from another one. Nothing was removed \
                             from this vault. Sign in again to continue syncing.",
                        ))
                        .children(sign_in_error)
                        .child(controls::dialog_footer(
                            forget,
                            self.sign_in_button("Sign in again", cx),
                        )),
                )
            }

            (false, false, Some((login, true))) => self.render_account(login, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::initials;

    #[test]
    fn initials_take_the_first_two_parts_of_the_login() {
        assert_eq!(initials("alex-kim"), "AK");
        assert_eq!(initials("alex"), "A");
        assert_eq!(initials("a_b.c"), "AB");
        assert_eq!(initials(""), "");
    }
}
