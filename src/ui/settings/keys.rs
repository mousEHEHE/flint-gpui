use std::io::Read as _;
use std::path::Path;

use flint_core::certificate::{CertificateSummary, Validity};
use flint_core::local_time::date_and_minute;
use gpui::prelude::*;
#[cfg(unix)]
use gpui::Entity;
use gpui::{div, App, ClipboardItem, Context, SharedString, Window};
#[cfg(unix)]
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{h_flex, input::Textarea, v_flex, Disableable as _, Icon, IconName};
use uuid::Uuid;

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::name_dialog::{self, NameRequest};
use crate::ui::rems_from_px;
use crate::ui::server_form::read_key_file;
use crate::ui::sidebar::unix_now;
use crate::vault::{SshKey, SshKeySummary, VaultError};
use crate::{key, trf, trn};

use super::common::{back_button, field_label, fmt_relative, list_title};
#[cfg(unix)]
use super::common::{findable, wide_row};
use super::trash_pane::KEPT_NOTE;
use super::view::{SettingsMode, SettingsView, SettingsViewEvent};
use super::SettingsSection;
use crate::ui::controls::{self, group, page_title, row, TabStop as _};
#[cfg(unix)]
use crate::{preferences::Preferences, ssh_agents, ui::controls::Choice};

#[cfg(unix)]
const SSH_AGENT_MENU: &str = "ssh-agent";

const CERTIFICATE_NOTE: &str = key!("A file like id_ed25519-cert.pub, signed by your company's CA. A short-lived one has to be replaced here when it expires; an SSH agent is better for those.");
/// With the key it must fit in one synced record, 64 KB.
const MAX_CERTIFICATE_BYTES: u64 = 32 * 1024;
/// A certificate can name 256 of them.
const MAX_SHOWN_PRINCIPALS: usize = 5;

fn read_certificate_file(path: &Path) -> Result<String, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_CERTIFICATE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| trf!("Failed to read file: {e}", e = tr_error(&e)))?;
    if bytes.len() as u64 > MAX_CERTIFICATE_BYTES {
        return Err(tr("That file is too large to be a certificate.").to_string());
    }
    // What is no text is no certificate either: the vault says so.
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// How long it counts, and the names it may sign in as.
fn certificate_text(summary: &CertificateSummary, now: i64) -> String {
    let validity = match (summary.validity_at(now), summary.valid_until) {
        (Validity::Expired(at), _) => trf!("Expired on {date}", date = date_and_minute(at)),
        (Validity::NotYet(at), _) => trf!("Valid from {date}", date = date_and_minute(at)),
        (Validity::Valid, Some(at)) => trf!("Valid until {date}", date = date_and_minute(at)),
        (Validity::Valid, None) => tr("No end date").to_string(),
    };
    if summary.principals.is_empty() {
        return validity;
    }
    let shown = summary.principals.iter().take(MAX_SHOWN_PRINCIPALS);
    let mut names = shown.cloned().collect::<Vec<_>>().join(", ");
    if summary.principals.len() > MAX_SHOWN_PRINCIPALS {
        names.push_str(", \u{2026}");
    }
    format!("{validity} \u{b7} {names}")
}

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
                self.add_error = None;
            }
            Some(Err(e)) => {
                tracing::error!(?e, "failed to generate a key");
                self.add_error = Some(trf!("Could not save the key: {e}", e = tr_error(&e)));
            }
            None => {}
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

        let question = Question {
            title: tr("Delete key").into(),
            message: msg.into(),
            preview: None,
            confirm_label: tr("Delete").into(),
            is_danger: true,
        };
        let this = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |_, cx| {
            this.update(cx, |this, cx| {
                this.add_error = this.change_vault("delete key", |vm| vm.delete_key(id), cx);
                cx.notify();
            })
            .ok();
        });
    }

    fn open_rename_dialog(
        &mut self,
        id: Uuid,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = NameRequest {
            title: tr("Rename key"),
            initial: current_name,
            placeholder: tr("Name"),
            confirm_label: tr("Save"),
        };
        let this = cx.weak_entity();
        name_dialog::ask(request, window, cx, move |name, _, cx| {
            let error = this.update(cx, |this, cx| {
                this.add_error = None;
                cx.notify();
                this.change_vault("rename key", |vm| vm.rename_key(id, name.into()), cx)
            });
            error.ok().flatten().map_or(Ok(()), Err)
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
        let title = controls::title_row(list_title(tr("SSH keys"), all_keys.len()));
        let generate = controls::quiet_button("generate-key-btn", tr("Generate"))
            .tooltip(tr("Make a new ed25519 key in the vault"))
            .on_click(cx.listener(|this, _, _, cx| this.generate_key(cx)));
        let add = controls::primary_button("add-key-btn", tr("Add key"))
            .icon(IconName::Plus)
            .on_click(cx.listener(|this, _, window, cx| this.enter_add_key(window, cx)));

        let (head, rows) = if all_keys.is_empty() {
            let empty = controls::empty_state(
                SettingsSection::Keys.icon(),
                tr("No keys yet"),
                tr("The private key stays encrypted in the vault."),
                vec![add.into_any_element(), generate.into_any_element()],
            );
            (title, group("", vec![empty.into_any_element()]))
        } else {
            let filter = controls::filter_field(&self.key_search, window, cx);
            let head = title
                // Gives way where the labels of the buttons are long.
                .child(filter.flex_1().max_w(rems_from_px(200.)))
                .child(generate)
                .child(add);
            (head, self.render_key_rows(filtered, cx))
        };

        let rows = v_flex().children(self.key_error_line(cx)).child(rows);
        #[cfg(unix)]
        let rows = rows.child(self.render_ssh_agent(cx));
        controls::page("keys-page", head, rows)
    }

    fn render_key_rows(&self, filtered: &[SshKeySummary], cx: &mut Context<Self>) -> gpui::Div {
        let rows = if filtered.is_empty() {
            vec![controls::list_empty(tr("No keys match the filter")).into_any_element()]
        } else {
            filtered
                .iter()
                .enumerate()
                .map(|(ix, key)| self.render_key_row(ix, key, cx).into_any_element())
                .collect()
        };
        group("", rows)
    }

    /// Why the last change of a key was not saved.
    fn key_error_line(&self, cx: &App) -> Option<gpui::Div> {
        let error = self.add_error.clone()?;
        Some(controls::error_text(error, cx).mt(rems_from_px(12.)))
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
                this.add_error = None;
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
            .children(self.key_error_line(cx))
            .child(group(tr("Key"), key_rows))
            .child(in_use_section)
            .child(group(
                tr("Public key"),
                vec![
                    self.render_public_key(&key, cx).into_any_element(),
                    self.render_certificate(&key, cx).into_any_element(),
                ],
            ))
            .child(
                controls::description_text(tr("The private key stays encrypted in the vault."))
                    .mt(rems_from_px(8.)),
            );
        controls::page("key-detail", head, content)
    }

    fn render_certificate(&self, key: &SshKey, cx: &mut Context<Self>) -> impl IntoElement {
        let key_id = key.id;
        let (note, pick_label) = match key.certificate_summary() {
            None => (tr(CERTIFICATE_NOTE).to_string(), tr("Add\u{2026}")),
            Some(Ok(summary)) => (
                certificate_text(&summary, unix_now()),
                tr("Replace\u{2026}"),
            ),
            Some(Err(e)) => (
                trf!("Not used: {e}", e = tr_error(&e)),
                tr("Replace\u{2026}"),
            ),
        };
        let remove = key.certificate.is_some().then(|| {
            controls::quiet_button("certificate-remove", tr("Remove"))
                .on_click(cx.listener(move |this, _, _, cx| this.set_certificate(key_id, None, cx)))
        });
        let pick = controls::quiet_button("certificate-pick", pick_label).on_click(
            cx.listener(move |this, _, window, cx| this.pick_certificate(key_id, window, cx)),
        );
        let buttons = h_flex().gap(rems_from_px(8.)).child(pick).children(remove);
        row(tr("Certificate"), Some(note.into()), buttons)
    }

    fn pick_certificate(&mut self, key_id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let handle = rfd::AsyncFileDialog::new().pick_file().await;
            let Some(handle) = handle else { return };
            let path = handle.path().to_path_buf();
            let read = cx
                .background_executor()
                .spawn(async move { read_certificate_file(&path) })
                .await;
            this.update(cx, |this, cx| match read {
                Ok(text) => this.set_certificate(key_id, Some(text), cx),
                Err(message) => {
                    this.add_error = Some(message);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_certificate(&mut self, key_id: Uuid, text: Option<String>, cx: &mut Context<Self>) {
        self.add_error = self.change_vault(
            "set key certificate",
            |vm| vm.set_key_certificate(key_id, text),
            cx,
        );
        if self.add_error.is_none() {
            cx.emit(SettingsViewEvent::KeyCertificateChanged(key_id));
        }
        cx.notify();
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
                .bg(crate::theme::input_fill())
                .into_any_element()
        };

        let fields = v_flex()
            .gap(rems_from_px(8.))
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label(tr("Name")))
                    .child(controls::text_field(&self.add_name)),
            )
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label(tr("Key source")))
                    .child(
                        h_flex().child(
                            controls::segmented(
                                "pem-source",
                                vec![
                                    (PemSource::File, tr("From file").into()),
                                    (PemSource::Paste, tr("Paste").into()),
                                ],
                                Some(self.add_pem_source),
                                move |source, window, cx| {
                                    view.update(cx, |this, cx| {
                                        this.set_pem_source(source, window, cx)
                                    })
                                    .ok();
                                },
                            )
                            .h(controls::field_height()),
                        ),
                    ),
            )
            .child(pem_section)
            // Most keys have no passphrase, so the field stays hidden until
            // the chosen key turns out to be encrypted.
            .when(self.add_encrypted, |el| {
                el.child(
                    v_flex()
                        .gap(rems_from_px(6.))
                        .child(field_label(tr("Passphrase (key is encrypted)")))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_certificate_says_how_long_it_counts_and_for_whom() {
        let summary = |valid_from, valid_until, principals: &[&str]| CertificateSummary {
            key_id: "id".into(),
            principals: principals.iter().map(|name| name.to_string()).collect(),
            valid_from,
            valid_until,
        };
        let date = date_and_minute;
        let text = |from, until| certificate_text(&summary(from, until, &[]), 1000);
        assert_eq!(text(None, None), "No end date");
        assert_eq!(
            text(Some(1), Some(1001)),
            format!("Valid until {}", date(1001))
        );
        assert_eq!(text(None, Some(1000)), format!("Expired on {}", date(1000)));
        assert_eq!(text(Some(1001), None), format!("Valid from {}", date(1001)));

        let named = |names: &[&str]| certificate_text(&summary(None, None, names), 1000);
        assert_eq!(
            named(&["root", "deploy"]),
            "No end date \u{b7} root, deploy"
        );
        let many = named(&["a", "b", "c", "d", "e", "f"]);
        assert_eq!(many, "No end date \u{b7} a, b, c, d, e, \u{2026}");
    }

    #[test]
    fn a_file_too_large_for_a_certificate_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("id-cert.pub");
        std::fs::write(&path, vec![b'a'; MAX_CERTIFICATE_BYTES as usize]).unwrap();
        assert!(read_certificate_file(&path).is_ok());
        std::fs::write(&path, vec![b'a'; MAX_CERTIFICATE_BYTES as usize + 1]).unwrap();
        assert!(read_certificate_file(&path).is_err());
    }
}
