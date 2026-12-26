use gpui::prelude::*;
use gpui::{div, px, ClipboardItem, Context, SharedString, Window};
#[cfg(unix)]
use gpui::{App, Entity};
#[cfg(unix)]
use gpui_component::input::InputEvent;
use gpui_component::{
    button::{Button, ButtonVariants as _},
    dialog::{DialogAction, DialogFooter, DialogHeader, DialogTitle},
    h_flex,
    input::{InputState, Textarea},
    v_flex, Disableable as _, Icon, IconName, WindowExt as _,
};
use uuid::Uuid;

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::ui::dialog_chrome;
use crate::ui::server_form::read_key_file;
use crate::ui::{rems_from_px, scaled_px};
use crate::vault::{SshKey, SshKeySummary, VaultError};
use crate::{trf, trn};

use super::common::{back_button, field_label, fmt_relative, list_title};
#[cfg(unix)]
use super::common::{findable, wide_row};
use super::trash_pane::KEPT_NOTE;
use super::view::{SettingsMode, SettingsView, SettingsViewEvent};
use crate::ui::controls::{self, group, page_title, row, TabStop as _};
#[cfg(unix)]
use crate::{preferences::Preferences, ssh_agents, ui::controls::Choice};

#[cfg(unix)]
const SSH_AGENT_MENU: &str = "ssh-agent";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum PemSource {
    File,
    Paste,
}

impl SettingsView {
    fn enter_add_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_name
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.add_pem_source = PemSource::File;
        self.add_file_path = None;
        self.add_paste
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.add_passphrase
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.add_encrypted = false;
        self.add_error = None;
        self.mode = SettingsMode::AddKey;
        cx.notify();
    }

    /// Re-detect whether the chosen/pasted key is encrypted, which controls
    /// the passphrase field's visibility.
    pub(super) fn refresh_add_encrypted(&mut self, cx: &Context<Self>) {
        let pem = match self.add_pem_source {
            PemSource::File => self
                .add_file_path
                .as_ref()
                .and_then(|p| read_key_file(p).ok()),
            PemSource::Paste => Some(self.add_paste.read(cx).value().to_string()),
        };
        self.add_encrypted = pem
            .as_deref()
            .map(crate::ssh::key_is_encrypted)
            .unwrap_or(false);
    }

    fn save_key(&mut self, cx: &mut Context<Self>) {
        let name = self.add_name.read(cx).value().to_string();
        if name.trim().is_empty() {
            self.add_error = Some(tr("Name is required.").to_string());
            cx.notify();
            return;
        }

        let pem = match self.add_pem_source {
            PemSource::File => {
                let Some(ref path) = self.add_file_path else {
                    self.add_error = Some(tr("Choose a key file first.").to_string());
                    cx.notify();
                    return;
                };
                match read_key_file(path) {
                    Ok(content) => content,
                    Err(message) => {
                        self.add_error = Some(message);
                        cx.notify();
                        return;
                    }
                }
            }
            PemSource::Paste => {
                let pem = self.add_paste.read(cx).value().to_string();
                if pem.trim().is_empty() {
                    self.add_error = Some(tr("Paste the PEM key content.").to_string());
                    cx.notify();
                    return;
                }
                pem
            }
        };

        let passphrase = {
            let v = self.add_passphrase.read(cx).value().to_string();
            if v.is_empty() {
                None
            } else {
                Some(v)
            }
        };

        // Checked here because the vault would only say "invalid key".
        match crate::ssh::check_key_passphrase(&pem, passphrase.as_deref()) {
            Some(crate::ssh::KeyIssue::MissingPassphrase) => {
                self.add_encrypted = true;
                self.add_error =
                    Some(tr("This key is encrypted. Enter its passphrase.").to_string());
                cx.notify();
                return;
            }
            Some(crate::ssh::KeyIssue::WrongPassphrase) => {
                self.add_error = Some(tr("Wrong passphrase for this key.").to_string());
                cx.notify();
                return;
            }
            None => {}
        }

        let result = self.vault_state.update(cx, |vs, _| {
            vs.manager_mut()
                .map(|vm| vm.add_key(name.trim().to_string(), pem, passphrase))
        });

        match result {
            Some(Ok(_)) => {
                self.mode = SettingsMode::KeysList;
                self.add_error = None;
            }
            Some(Err(VaultError::InvalidKey(msg))) => {
                self.add_error = Some(trf!("Invalid key: {msg}", msg = tr_error(&msg)));
            }
            Some(Err(e)) => {
                tracing::error!(?e, "failed to add key");
                self.add_error = Some(trf!("Could not save the key: {e}", e = tr_error(&e)));
            }
            None => {}
        }
        cx.notify();
    }

    /// Opens the new key, whose page has its public key to copy.
    fn generate_key(&mut self, cx: &mut Context<Self>) {
        let result = self.vault_state.update(cx, |vs, cx| {
            let generated = vs
                .manager_mut()
                .map(|vm| vm.generate_key("New ed25519 key".to_string()));
            cx.notify();
            generated
        });
        match result {
            Some(Ok(id)) => {
                tracing::info!(%id, "ssh key generated");
                self.selected_key_id = Some(id);
            }
            Some(Err(e)) => tracing::error!(?e, "failed to generate a key"),
            None => {}
        }
        cx.notify();
    }

    fn apply_rename(&mut self, id: Uuid, new_name: String, cx: &mut Context<Self>) {
        let result = self.vault_state.update(cx, |vs, _| {
            vs.manager_mut().map(|vm| vm.rename_key(id, new_name))
        });
        if let Some(Err(e)) = result {
            tracing::error!(?e, "failed to rename key");
        }
        cx.notify();
    }

    fn confirm_delete(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let info = self.vault_state.read(cx).manager().map(|vm| {
            let name = vm.get_key(id).map(|k| k.name.clone()).unwrap_or_default();
            let usage = vm.servers_using_key(id);
            (name, usage)
        });
        let (key_name, usage) = info.unwrap_or_default();

        let msg = if usage.is_empty() {
            format!(
                "{} {}",
                trf!("Delete key \"{name}\"?", name = key_name),
                tr(KEPT_NOTE)
            )
        } else {
            let names: Vec<_> = usage.iter().map(|user| user.label.as_str()).collect();
            let is_single = usage.len() == 1;
            let used = trn!(
                usage.len(),
                "Key \"{name}\" is used by {count} host: {hosts}.",
                "Key \"{name}\" is used by {count} hosts: {hosts}.",
                name = key_name,
                hosts = names.join(", ")
            );
            let effect = if is_single {
                tr("That host won't connect until it gets another key.")
            } else {
                tr("Those hosts won't connect until they get another key.")
            };
            let kept = tr(KEPT_NOTE);
            format!("{used}\n{effect}\n{kept} {}", tr("Delete anyway?"))
        };

        let weak = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (w2, m2) = (weak.clone(), msg.clone());
            dialog_chrome(dialog).w(scaled_px(px(380.), cx)).child(
                v_flex()
                    .p(rems_from_px(12.))
                    .gap(rems_from_px(8.))
                    .child(DialogHeader::new().child(DialogTitle::new().child(tr("Delete key"))))
                    .child(div().text_sm().child(m2))
                    .child(
                        DialogFooter::new().child(
                            DialogAction::new().child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("del-cancel")
                                            .ghost()
                                            .child(tr("Cancel"))
                                            .on_click(|_, window, cx| window.close_dialog(cx)),
                                    )
                                    .child(
                                        Button::new("del-confirm")
                                            .danger()
                                            .child(tr("Delete"))
                                            .on_click(move |_, window, cx| {
                                                w2.update(cx, |this, cx| {
                                                    let result =
                                                        this.vault_state.update(cx, |vs, _| {
                                                            vs.manager_mut()
                                                                .map(|vm| vm.delete_key(id))
                                                        });
                                                    if let Some(Err(e)) = result {
                                                        tracing::error!(?e, "failed to delete key");
                                                    }
                                                    cx.notify();
                                                })
                                                .ok();
                                                window.close_dialog(cx);
                                            }),
                                    ),
                            ),
                        ),
                    ),
            )
        });
    }

    fn open_rename_dialog(
        &mut self,
        id: Uuid,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rename_input = cx
            .new(|cx| InputState::new(window, cx).default_value(SharedString::from(current_name)));
        let weak = cx.weak_entity();
        let ri = rename_input.clone();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (ri2, w2) = (ri.clone(), weak.clone());
            dialog_chrome(dialog).w(scaled_px(px(320.), cx)).child(
                v_flex()
                    .p(rems_from_px(12.))
                    .gap(rems_from_px(8.))
                    .child(DialogHeader::new().child(DialogTitle::new().child(tr("Rename key"))))
                    .child(controls::text_field(&ri2))
                    .child(
                        DialogFooter::new().child(
                            DialogAction::new().child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("rename-cancel")
                                            .ghost()
                                            .child(tr("Cancel"))
                                            .on_click(|_, window, cx| window.close_dialog(cx)),
                                    )
                                    .child(
                                        Button::new("rename-save")
                                            .primary()
                                            .child(tr("Save"))
                                            .on_click(move |_, window, cx| {
                                                let new_name =
                                                    ri2.read(cx).value().trim().to_string();
                                                if new_name.is_empty() {
                                                    return;
                                                }
                                                w2.update(cx, |this, cx| {
                                                    this.apply_rename(id, new_name, cx);
                                                })
                                                .ok();
                                                window.close_dialog(cx);
                                            }),
                                    ),
                            ),
                        ),
                    ),
            )
        });
    }

    pub(super) fn render_keys_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut all_keys: Vec<SshKeySummary> = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_keys().ok())
            .unwrap_or_default();
        all_keys.sort_by_key(|k| std::cmp::Reverse(k.created_at));

        let query = self.key_search.read(cx).value().trim().to_lowercase();
        let filtered: Vec<SshKeySummary> = all_keys
            .iter()
            .filter(|k| query.is_empty() || k.name.to_lowercase().contains(&query))
            .cloned()
            .collect();

        // Drop the selection if the key no longer exists.
        if let Some(id) = self.selected_key_id {
            if !all_keys.iter().any(|k| k.id == id) {
                self.selected_key_id = None;
            }
        }

        match self.selected_key_id {
            Some(id) => self.render_keys_detail_pane(id, cx).into_any_element(),
            None => self
                .render_keys_list_pane(&all_keys, &filtered, window, cx)
                .into_any_element(),
        }
    }

    fn render_keys_list_pane(
        &self,
        all_keys: &[SshKeySummary],
        filtered: &[SshKeySummary],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let head = controls::title_row(list_title(tr("SSH keys"), all_keys.len()))
            .child(controls::filter_field(&self.key_search, window, cx))
            .child(
                controls::quiet_button("generate-key-btn", tr("Generate"))
                    .tooltip(tr("Make a new ed25519 key in the vault"))
                    .on_click(cx.listener(|this, _, _, cx| this.generate_key(cx))),
            )
            .child(
                controls::primary_button("add-key-btn", tr("Add key"))
                    .icon(IconName::Plus)
                    .on_click(cx.listener(|this, _, window, cx| this.enter_add_key(window, cx))),
            );

        let rows: gpui::AnyElement = if filtered.is_empty() {
            let msg = if all_keys.is_empty() {
                tr("No keys yet")
            } else {
                tr("No keys match the filter")
            };
            group("", vec![controls::list_empty(msg).into_any_element()]).into_any_element()
        } else {
            let rows = filtered
                .iter()
                .enumerate()
                .map(|(ix, key)| self.render_key_row(ix, key, cx).into_any_element())
                .collect();
            group("", rows).into_any_element()
        };

        #[cfg(unix)]
        let rows = v_flex().child(rows).child(self.render_ssh_agent(cx));
        controls::page("keys-page", head, rows)
    }

    #[cfg(unix)]
    pub(super) fn new_ssh_agent_path(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let own_path = cx
            .global::<Preferences>()
            .ssh_agent
            .clone()
            .filter(|path| ssh_agents::known_name(path).is_none());
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("~/agent.sock")
                .default_value(own_path.unwrap_or_default())
        });
        cx.subscribe(&input, |_, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let path = input.read(cx).value().trim().to_string();
                Preferences::update(cx, |prefs| prefs.ssh_agent = Some(path));
                cx.notify();
            }
        })
        .detach();
        input
    }

    #[cfg(unix)]
    fn render_ssh_agent(&self, cx: &mut Context<Self>) -> gpui::Div {
        let current = cx.global::<Preferences>().ssh_agent.clone();
        let is_other = current
            .as_deref()
            .is_some_and(|path| ssh_agents::known_name(path).is_none());

        let help = tr(
            "Signs in with the keys it holds, and is the one agent forwarding uses. \
                    Only for this computer.",
        );
        let choice = controls::view_dropdown(
            SSH_AGENT_MENU,
            self.ssh_agent_choices(current.as_deref(), is_other),
            &self.open_dropdown,
            |this| &mut this.open_dropdown,
            cx,
        );
        let agent = wide_row(controls::row_label(tr("SSH agent")), help, choice);
        let mut rows = vec![findable(tr("SSH agent"), agent).into_any_element()];
        if is_other {
            let field = div()
                .w(rems_from_px(controls::CONTROL_WIDTH))
                .child(controls::text_field(&self.ssh_agent_path));
            rows.push(row(tr("Socket path"), None, field).into_any_element());
        }
        group(tr("Agent"), rows)
    }

    #[cfg(unix)]
    fn ssh_agent_choices(&self, current: Option<&str>, is_other: bool) -> Vec<Choice> {
        // Looked up only for the open menu: other apps' folders are none of our business.
        let mut agents = match self.open_dropdown.is_open(SSH_AGENT_MENU) {
            true => ssh_agents::installed(),
            false => Vec::new(),
        };
        // The chosen one stays in the list when its app is gone.
        if let Some((path, name)) = current.and_then(|p| Some((p, ssh_agents::known_name(p)?))) {
            if !agents.iter().any(|(_, known)| *known == path) {
                agents.push((name, path));
            }
        }

        let pick = |choice: Option<String>| {
            move |_: &mut Window, cx: &mut App| {
                let choice = choice.clone();
                Preferences::update(cx, |prefs| prefs.ssh_agent = choice);
            }
        };
        let mut choices = vec![Choice::new(
            tr("System agent"),
            current.is_none(),
            pick(None),
        )];
        for (name, path) in agents {
            let is_current = current == Some(path);
            choices.push(Choice::new(name, is_current, pick(Some(path.to_string()))));
        }
        let input = self.ssh_agent_path.clone();
        choices.push(Choice::new(
            tr("Other socket\u{2026}"),
            is_other,
            move |window, cx| {
                let mut typed = input.read(cx).value().trim().to_string();
                // A known path would only pick that agent again.
                if ssh_agents::known_name(&typed).is_some() {
                    typed.clear();
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                Preferences::update(cx, |prefs| prefs.ssh_agent = Some(typed));
            },
        ));
        choices
    }

    fn render_key_row(
        &self,
        ix: usize,
        key: &SshKeySummary,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = key.id;
        let in_use_count = self
            .vault_state
            .read(cx)
            .manager()
            .map(|vm| vm.servers_using_key(id).len())
            .unwrap_or(0);
        let usage = match in_use_count {
            0 => tr("unused").to_string(),
            n => trn!(n, "{count} host", "{count} hosts"),
        };
        let meta = trf!(
            "{usage} \u{b7} added {when}",
            usage = usage,
            when = fmt_relative(key.created_at)
        );
        controls::list_row(("key-row", ix), false)
            .tab_stop_ring()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_key_id = Some(id);
                cx.notify();
            }))
            .child(controls::list_name(key.name.clone()))
            .child(controls::list_mono(key.key_type.clone()))
            .child(controls::list_meta(meta))
    }

    fn render_keys_detail_pane(&mut self, id: Uuid, cx: &mut Context<Self>) -> impl IntoElement {
        let key: Option<SshKey> = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_key(id).ok())
            .cloned();
        match key {
            Some(key) => self.render_key_detail_body(key, cx).into_any_element(),
            None => {
                let head = controls::title_row(self.key_back_button(cx));
                controls::page(
                    "key-detail",
                    head,
                    group(
                        "",
                        vec![
                            controls::list_empty(tr("This key is no longer in the vault"))
                                .into_any_element(),
                        ],
                    ),
                )
                .into_any_element()
            }
        }
    }

    fn key_back_button(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        back_button(
            "key-back",
            cx.listener(|this, _, _, cx| {
                this.selected_key_id = None;
                cx.notify();
            }),
            cx,
        )
        .into_any_element()
    }

    fn render_key_detail_body(&mut self, key: SshKey, cx: &mut Context<Self>) -> impl IntoElement {
        let in_use = self
            .vault_state
            .read(cx)
            .manager()
            .map(|vm| vm.servers_using_key(key.id))
            .unwrap_or_default();
        let key_id = key.id;

        let rename = controls::icon_button(
            "key-rename",
            Icon::empty().path("icons/pen-line.svg"),
            false,
            cx,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            let name = this
                .vault_state
                .read(cx)
                .manager()
                .and_then(|vm| vm.get_key(key_id).ok())
                .map(|k| k.name.clone())
                .unwrap_or_default();
            this.open_rename_dialog(key_id, name, window, cx);
        }));
        let delete = controls::icon_button(
            "key-delete",
            Icon::empty().path("icons/trash.svg"),
            true,
            cx,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.confirm_delete(key_id, window, cx);
        }));
        let head = controls::title_row(
            h_flex()
                .min_w_0()
                .gap(rems_from_px(8.))
                .items_center()
                .child(self.key_back_button(cx))
                .child(page_title(key.name.clone()).truncate()),
        )
        .child(rename)
        .child(delete);

        let mono_value = |text: String| {
            div()
                .max_w(rems_from_px(400.))
                .truncate()
                .font_family(crate::theme::mono_font())
                .text_size(rems_from_px(12.))
                .text_color(crate::theme::text_dim())
                .child(text)
        };
        let key_rows = vec![
            row(tr("Type"), None, mono_value(key.key_type.clone())).into_any_element(),
            row(tr("Fingerprint"), None, mono_value(key.fingerprint.clone())).into_any_element(),
            row(
                tr("Added"),
                None,
                controls::list_meta(fmt_relative(key.created_at)),
            )
            .into_any_element(),
        ];

        let in_use_label = trf!("In use by \u{b7} {count}", count = in_use.len());
        let in_use_section = if in_use.is_empty() {
            let nobody = controls::list_empty(tr("Not bound to any host yet"));
            group(in_use_label, vec![nobody.into_any_element()])
        } else {
            let rows = in_use
                .iter()
                .map(|user| {
                    row(
                        user.label.clone(),
                        None,
                        controls::list_mono(format!("{}@{}", user.username, user.host)),
                    )
                    .into_any_element()
                })
                .collect();
            group(in_use_label, rows)
        };

        let content = v_flex()
            .child(group(tr("Key"), key_rows))
            .child(in_use_section)
            .child(group(
                tr("Public key"),
                vec![self.render_public_key(&key, cx).into_any_element()],
            ))
            .child(
                controls::description_text(tr("The private key stays encrypted in the vault."))
                    .mt(rems_from_px(4.)),
            );
        controls::page("key-detail", head, content)
    }

    fn render_public_key(&self, key: &SshKey, cx: &mut Context<Self>) -> impl IntoElement {
        let key_id = key.id;
        let pub_line_for_copy = if key.public_key.is_empty() {
            String::new()
        } else {
            format!("{} {}@flint", key.public_line(), key.name)
        };
        let pub_line = SharedString::from(if pub_line_for_copy.is_empty() {
            tr("(could not read the key)").to_string()
        } else {
            pub_line_for_copy.clone()
        });
        let has_public_key = !pub_line_for_copy.is_empty();

        let buttons = h_flex()
            .gap(rems_from_px(8.))
            .justify_end()
            .child(
                controls::quiet_button("pub-copy", tr("Copy"))
                    .icon(IconName::Copy)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if !pub_line_for_copy.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                pub_line_for_copy.clone(),
                            ));
                        }
                    })),
            )
            .child(
                controls::quiet_button("pub-export-to-host", tr("Export to host\u{2026}"))
                    .icon(Icon::empty().path("icons/key-round.svg"))
                    .tooltip(tr(
                        "Sign in to a host and add this key to its ~/.ssh/authorized_keys",
                    ))
                    .disabled(!has_public_key)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(SettingsViewEvent::AddKeyToHost(key_id));
                    })),
            );
        controls::block(
            div()
                .id("pubkey-body")
                .font_family(crate::theme::mono_font())
                .text_size(rems_from_px(12.))
                .text_color(crate::theme::text_editor())
                .child(pub_line),
        )
        .child(buttons)
    }

    fn set_pem_source(&mut self, source: PemSource, window: &mut Window, cx: &mut Context<Self>) {
        if self.add_pem_source == source {
            return;
        }
        // The other source's input no longer counts.
        match source {
            PemSource::File => self
                .add_paste
                .update(cx, |state, cx| state.set_value("", window, cx)),
            PemSource::Paste => self.add_file_path = None,
        }
        self.add_pem_source = source;
        self.refresh_add_encrypted(cx);
        cx.notify();
    }

    pub(super) fn render_add_key(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();

        let file_label = self
            .add_file_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| tr("No file selected").to_string());

        let is_file = self.add_pem_source == PemSource::File;

        let pem_section: gpui::AnyElement = if is_file {
            h_flex()
                .gap(rems_from_px(8.))
                .items_center()
                .child(
                    controls::quiet_button("choose-file", tr("Choose file…")).on_click(
                        cx.listener(|_this, _, window, cx| {
                            cx.spawn_in(window, async move |this, cx| {
                                let handle = rfd::AsyncFileDialog::new().pick_file().await;
                                let Some(handle) = handle else { return };
                                let path = handle.path().to_path_buf();
                                let stem = path
                                    .file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("")
                                    .to_string();
                                this.update_in(cx, |this, window, cx| {
                                    let current_name = this.add_name.read(cx).value().to_string();
                                    this.add_file_path = Some(path);
                                    this.refresh_add_encrypted(cx);
                                    if current_name.trim().is_empty() && !stem.is_empty() {
                                        let name = SharedString::from(stem);
                                        this.add_name.update(cx, |s, cx| {
                                            s.set_value(name, window, cx);
                                        });
                                    }
                                    cx.notify();
                                })
                                .ok();
                            })
                            .detach();
                        }),
                    ),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(rems_from_px(12.))
                        .text_color(crate::theme::text_dim())
                        .child(file_label),
                )
                .into_any_element()
        } else {
            Textarea::new(&self.add_paste)
                .h(rems_from_px(120.))
                .into_any_element()
        };

        let fields = v_flex()
            .max_w(rems_from_px(420.))
            .gap(rems_from_px(8.))
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label(tr("Name"), cx))
                    .child(controls::text_field(&self.add_name)),
            )
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label(tr("Key source"), cx))
                    .child(h_flex().child(controls::segmented(
                        "pem-source",
                        vec![
                            (PemSource::File, tr("From file").into()),
                            (PemSource::Paste, tr("Paste").into()),
                        ],
                        Some(self.add_pem_source),
                        move |source, window, cx| {
                            view.update(cx, |this, cx| this.set_pem_source(source, window, cx))
                                .ok();
                        },
                    ))),
            )
            .child(pem_section)
            // Most keys have no passphrase, so the field stays hidden until
            // the chosen key turns out to be encrypted.
            .when(self.add_encrypted, |el| {
                el.child(
                    v_flex()
                        .gap(rems_from_px(6.))
                        .child(field_label(tr("Passphrase (key is encrypted)"), cx))
                        .child(controls::text_field(&self.add_passphrase).mask_toggle()),
                )
            })
            .children(
                self.add_error
                    .as_ref()
                    .map(|msg| controls::error_text(msg.clone(), cx)),
            );
        let back = |this: &mut Self, cx: &mut Context<Self>| {
            this.mode = SettingsMode::KeysList;
            this.add_error = None;
            cx.notify();
        };
        let footer = controls::dialog_footer(
            controls::quiet_button("add-key-cancel", tr("Cancel"))
                .on_click(cx.listener(move |this, _, _, cx| back(this, cx))),
            controls::primary_button("add-key-save", tr("Save key"))
                .on_click(cx.listener(|this, _, _, cx| this.save_key(cx))),
        );
        let head = controls::title_row(
            h_flex()
                .gap(rems_from_px(8.))
                .items_center()
                .child(back_button(
                    "add-key-back",
                    cx.listener(move |this, _, _, cx| back(this, cx)),
                    cx,
                ))
                .child(page_title(tr("Add key"))),
        );
        controls::page(
            "add-key-form",
            head,
            v_flex()
                .child(group("", vec![controls::block(fields).into_any_element()]))
                .child(footer.mt(rems_from_px(16.))),
        )
    }
}
