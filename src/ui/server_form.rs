use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use gpui::prelude::*;
use gpui::{
    deferred, div, px, svg, Anchor, AnyElement, App, Context, Entity, EventEmitter, FocusHandle,
    Focusable, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, SharedString, Task, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Enter, Input, InputEvent, InputState, Textarea, TextareaState},
    radio::{Radio, RadioGroup},
    v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::core_errors::tr_error;
use crate::i18n::{tr, tr_in};
use crate::preferences::Preferences;
use crate::ui::context_menu::{ContextMenuItem, PopoverMenu};
use crate::ui::controls::{self, OpenDropdown, TabStop as _, TrPlaceholder as _};
use crate::{key, trf, trn};

gpui::actions!(server_form, [SaveForm]);

pub const KEY_CONTEXT: &str = "ServerForm";
use crate::ui::rems_from_px;

use crate::connection::{is_loopback_bind, ForwardKind};
use crate::ssh_target::{find_saved_jump_host, parse_host_field, web_link_host, SshTarget};
use crate::text_encoding::{TextEncoding, TEXT_ENCODINGS};
use crate::totp::TotpSecret;
use crate::ui::VaultState;
use crate::vault::{
    AuthMethod, HostSnippet, PortForward, ProxyChoice, ProxyDefSummary, ServerEntry,
    ServerEntrySummary, VaultError,
};
use crate::x11_forward::X_SERVER;

#[derive(Clone, Copy)]
pub enum FormMode {
    Add,
    Edit { id: Uuid, created_at: i64 },
}

// Boxing would move the entry's credentials onto the heap for no real gain:
// the event is emitted once per save.
#[allow(clippy::large_enum_variant)]
pub enum FormEvent {
    /// `should_connect`: "Save & connect", or Enter on a new host.
    Saved {
        entry: ServerEntry,
        should_connect: bool,
    },
    Cancelled,
    /// Add the key to the host's authorized_keys, signing in with the saved login.
    ExportKeyToHost {
        host: Uuid,
        key: Uuid,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum AuthMode {
    Password,
    PrivateKey,
    Agent,
}

/// What is sent to the shell after every connect.
#[derive(Clone, Copy, PartialEq)]
enum Startup {
    None,
    /// Typed in the form, kept as one of the host's own snippets.
    Command,
    Shared(Uuid),
}

#[derive(Clone, PartialEq)]
enum FormState {
    Main,
    AddingKey,
    EditingForward,
}

#[derive(Clone, PartialEq)]
enum PemSource {
    File,
    Paste,
}

/// What the user can change in the form. No `Debug`: it holds the password.
#[derive(PartialEq)]
struct FormValues {
    texts: Vec<Zeroizing<String>>,
    auth_mode: AuthMode,
    key_id: Option<Uuid>,
    jump_id: Option<Uuid>,
    startup: Startup,
    forward_agent: bool,
    is_tmux: bool,
    is_legacy: bool,
    text_encoding: Option<String>,
    forward_x11: bool,
    color: Option<u8>,
    proxy: ProxyChoice,
    tag_names: Vec<String>,
    /// As debug text: `PortForward` has no `PartialEq`.
    forwards: String,
}

pub struct ServerFormView {
    /// The values the form opened with.
    initial: Option<FormValues>,
    /// The forward editor's fields as it opened.
    initial_forward: Vec<String>,
    focus_handle: FocusHandle,
    mode: FormMode,
    form_state: FormState,

    auth_mode: AuthMode,

    name_input: Entity<InputState>,
    host_input: Entity<InputState>,
    /// Host text as of the last change, to tell a paste from typing.
    last_host_value: String,
    port_input: Entity<InputState>,
    user_input: Entity<InputState>,
    pass_input: Entity<InputState>,
    totp_input: Entity<InputState>,
    /// Few hosts need it, so the field stands open only with a secret or after a click.
    is_totp_open: bool,
    /// Keeps the code next to the secret current, while there is one.
    code_clock: Option<Task<()>>,

    vault_state: Entity<VaultState>,
    selected_key_id: Option<Uuid>,
    open_dropdown: OpenDropdown,

    /// Host this one is tunnelled through; `None` = connect directly.
    selected_jump_id: Option<Uuid>,

    startup: Startup,
    startup_command: Entity<TextareaState>,
    notes_input: Entity<TextareaState>,
    /// The host's own snippet the command edits; `None` makes a new one.
    startup_command_id: Option<Uuid>,
    /// Carried through, so that a save keeps the ones made in the server panel.
    host_snippets: Vec<HostSnippet>,
    forward_agent: bool,
    is_tmux: bool,
    is_legacy: bool,
    text_encoding: Option<String>,
    forward_x11: bool,
    /// Kept as it is when a newer build chose one this build does not know.
    color: Option<u8>,
    proxy: ProxyChoice,
    proxy_command_input: Entity<InputState>,
    /// The jump host, the startup snippet and the forwards are folded away
    /// unless the host uses one of them.
    is_advanced_open: bool,

    /// Folder path as typed/picked ("infra / web"); empty = ungrouped.
    /// Resolved to group ids on submit, creating missing folders.
    group_input: Entity<InputState>,
    /// Committed tag chips. The input below them holds the not-yet-committed
    /// text; Enter or a suggestion click moves it here.
    tag_names: Vec<String>,
    tag_input: Entity<InputState>,
    /// Keyboard-highlighted row in the group / tag suggestion popups. `None` means
    /// the list isn't entered: the user is still typing. Index into
    /// [`Self::group_suggestions`] / [`Self::tag_suggestions`].
    group_highlight: Option<usize>,
    tag_highlight: Option<usize>,

    // Mirrors the add-key form in `settings::view`; worth extracting once a third
    // copy shows up.
    addkey_name: Entity<InputState>,
    addkey_pem_source: PemSource,
    addkey_file_path: Option<PathBuf>,
    addkey_paste: Entity<TextareaState>,
    addkey_passphrase: Entity<InputState>,
    /// The selected/pasted key is encrypted, so the passphrase field is shown
    /// and required. It stays hidden for unencrypted keys.
    addkey_encrypted: bool,
    addkey_error: Option<String>,

    /// Port forwards for this host, edited here and saved with the entry.
    /// A forward is meaningless without the host it tunnels through.
    forwards: Vec<PortForward>,
    /// Row being edited in the forward editor; `None` while adding a new one.
    editing_forward: Option<usize>,
    forward_kind: ForwardKind,
    forward_name: Entity<InputState>,
    forward_bind_port: Entity<InputState>,
    forward_target_host: Entity<InputState>,
    forward_target_port: Entity<InputState>,
    /// Listen on every interface instead of loopback. Off unless the user
    /// clicks it: it opens the tunnel to everyone on the network.
    forward_bind_public: bool,
    forward_auto_start: bool,
    forward_error: Option<String>,

    error: Option<String>,
    /// Something the user should know before saving that is not a mistake.
    warning: Option<String>,
}

impl EventEmitter<FormEvent> for ServerFormView {}

impl Focusable for ServerFormView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ServerFormView {
    pub fn new(
        mode: FormMode,
        prefill: Option<ServerEntry>,
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&vault_state, |this, _, cx| {
            if matches!(this.auth_mode, AuthMode::PrivateKey) && this.selected_key_id.is_none() {
                let keys = this
                    .vault_state
                    .read(cx)
                    .manager()
                    .and_then(|vm| vm.list_keys().ok())
                    .unwrap_or_default();
                if let Some(latest) = keys.into_iter().max_by_key(|k| k.created_at) {
                    this.selected_key_id = Some(latest.id);
                }
            }
            cx.notify();
        })
        .detach();

        let (label, host, port, user, password, auth_mode, selected_key_id) = match &prefill {
            None => (
                String::new(),
                String::new(),
                "22".to_string(),
                vault_state
                    .read(cx)
                    .manager()
                    .and_then(|vm| vm.list_entries().ok())
                    .and_then(|entries| usual_user(&entries))
                    .unwrap_or_default(),
                String::new(),
                AuthMode::Password,
                None,
            ),
            Some(e) => {
                let (am, pw, kid) = match &e.auth {
                    AuthMethod::Password(p) => (AuthMode::Password, p.clone(), None),
                    AuthMethod::PrivateKey { key_id } => {
                        (AuthMode::PrivateKey, String::new(), Some(*key_id))
                    }
                    AuthMethod::Agent => (AuthMode::Agent, String::new(), None),
                };
                // A name that only repeats the address was filled in for a
                // host saved without one: show it empty, so a new address
                // renames the host too.
                let label = if e.label == e.host {
                    String::new()
                } else {
                    e.label.clone()
                };
                (
                    label,
                    e.host.clone(),
                    e.port.to_string(),
                    e.username.clone(),
                    pw,
                    am,
                    kid,
                )
            }
        };

        let host_snippets = prefill
            .as_ref()
            .map(|e| e.snippets.clone())
            .unwrap_or_default();
        let startup_id = prefill.as_ref().and_then(|e| e.startup_snippet);
        let own_startup = startup_id.and_then(|id| host_snippets.iter().find(|s| s.id == id));
        let startup = match (startup_id, own_startup) {
            (None, _) => Startup::None,
            (Some(_), Some(_)) => Startup::Command,
            (Some(id), None) => Startup::Shared(id),
        };
        let startup_command_id = own_startup.map(|s| s.id);
        let command = own_startup.map(|s| s.script.clone()).unwrap_or_default();
        let startup_command = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .placeholder("cd /srv/app")
                .default_value(SharedString::from(command))
        });

        let notes = prefill
            .as_ref()
            .and_then(|e| e.notes.clone())
            .unwrap_or_default();
        let notes_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .tr_placeholder(
                    key!("What this server is for, links, how to get root"),
                    window,
                    cx,
                )
                .default_value(SharedString::from(notes))
        });

        let addkey_paste = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(6)
                .placeholder("-----BEGIN OPENSSH PRIVATE KEY-----")
        });
        // Pasting an encrypted key should reveal the passphrase field at once.
        cx.subscribe(&addkey_paste, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.addkey_pem_source == PemSource::Paste {
                this.refresh_addkey_encrypted(cx);
                cx.notify();
            }
        })
        .detach();

        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .tr_placeholder(key!("Defaults to the host"), window, cx)
                .default_value(SharedString::from(label))
        });
        let host_input = cx.new(|cx| {
            InputState::new(window, cx)
                .tr_placeholder(key!("host or user@host:port"), window, cx)
                .default_value(SharedString::from(host))
        });

        let port_input =
            cx.new(|cx| InputState::new(window, cx).default_value(SharedString::from(port)));
        let proxy_command = prefill
            .as_ref()
            .and_then(|e| e.proxy_command.clone())
            .unwrap_or_default();
        let proxy_command_input = cx.new(|cx| {
            InputState::new(window, cx)
                .tr_placeholder(
                    key!("e.g. cloudflared access ssh --hostname %h"),
                    window,
                    cx,
                )
                .default_value(SharedString::from(proxy_command))
        });
        let user_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("user")
                .default_value(SharedString::from(user))
        });
        let pass_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .tr_placeholder(key!("Can be left empty"), window, cx)
                .default_value(SharedString::from(password))
        });

        let totp = prefill.as_ref().and_then(|e| e.totp.clone());
        let is_totp_open = totp.is_some();
        let totp_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .tr_placeholder(
                    key!("Secret or otpauth:// link, if the host asks for a code"),
                    window,
                    cx,
                )
                .default_value(SharedString::from(totp.unwrap_or_default()))
        });
        cx.subscribe(&totp_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.follow_code(cx);
            }
        })
        .detach();

        for input in [
            &name_input,
            &host_input,
            &port_input,
            &user_input,
            &pass_input,
            &totp_input,
        ] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } if matches!(this.form_state, FormState::Main) => {
                    this.submit_primary(cx)
                }
                // The list's draft row and the footer's buttons follow the text.
                InputEvent::Change => cx.notify(),
                _ => {}
            })
            .detach();
        }

        cx.subscribe_in(
            &host_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.split_pasted_host(false, window, cx);
                }
            },
        )
        .detach();
        // Typed in full once focus leaves, so it is safe to split then.
        let host_focus = host_input.read(cx).focus_handle(cx);
        cx.on_blur(&host_focus, window, |this, window, cx| {
            this.split_pasted_host(true, window, cx);
        })
        .detach();
        let last_host_value = host_input.read(cx).value().to_string();

        let (group_text, tag_names) = match &prefill {
            None => (String::new(), Vec::new()),
            Some(e) => {
                let vm = vault_state.read(cx).manager();
                let group_text = e
                    .group
                    .and_then(|gid| {
                        vm.and_then(|vm| {
                            vm.list_group_paths()
                                .into_iter()
                                .find(|(id, _)| *id == gid)
                                .map(|(_, path)| path)
                        })
                    })
                    .unwrap_or_default();
                let all_tags = vm.map(|vm| vm.list_tags()).unwrap_or_default();
                let tag_names = e
                    .tags
                    .iter()
                    .filter_map(|tid| all_tags.iter().find(|t| t.id == *tid))
                    .map(|t| t.name.clone())
                    .collect();
                (group_text, tag_names)
            }
        };
        let group_input = cx.new(|cx| {
            InputState::new(window, cx)
                .tr_placeholder(key!("Pick or type, a/b nests"), window, cx)
                .default_value(SharedString::from(group_text))
        });
        let tag_input = cx.new(|cx| {
            InputState::new(window, cx).tr_placeholder(
                key!("Type a tag and press Enter"),
                window,
                cx,
            )
        });
        // Suggestion lists follow the text live; a new query drops any highlight
        // so the user is back to "just typing" until they press Down again.
        // (Enter / arrow handling lives in the pickers' `capture_key_down`.)
        for input in [&group_input, &tag_input] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.group_highlight = None;
                    this.tag_highlight = None;
                    cx.notify();
                }
            })
            .detach();
        }

        let mut this = Self {
            initial: None,
            initial_forward: Vec::new(),
            focus_handle: cx.focus_handle(),
            mode,
            form_state: FormState::Main,
            auth_mode,
            name_input,
            host_input,
            last_host_value,
            port_input,
            user_input,
            pass_input,
            totp_input,
            is_totp_open,
            code_clock: None,
            vault_state,
            selected_key_id,
            open_dropdown: OpenDropdown::default(),
            selected_jump_id: prefill.as_ref().and_then(|e| e.jump_host),
            startup,
            startup_command,
            notes_input,
            startup_command_id,
            host_snippets,
            forward_agent: prefill.as_ref().is_some_and(|e| e.forward_agent),
            is_tmux: prefill.as_ref().is_some_and(|e| e.is_tmux),
            is_legacy: prefill.as_ref().is_some_and(|e| e.is_legacy),
            text_encoding: prefill.as_ref().and_then(|e| e.text_encoding.clone()),
            forward_x11: prefill.as_ref().is_some_and(|e| e.forward_x11),
            color: prefill.as_ref().and_then(|e| e.color),
            proxy: prefill.as_ref().map(|e| e.proxy).unwrap_or_default(),
            proxy_command_input,
            is_advanced_open: prefill.as_ref().is_some_and(|e| {
                e.jump_host.is_some()
                    || e.startup_snippet.is_some()
                    || !e.forwards.is_empty()
                    || e.forward_agent
                    || e.is_tmux
                    || e.is_legacy
                    || e.text_encoding.is_some()
                    || e.forward_x11
                    || e.proxy != ProxyChoice::Default
                    || e.proxy_command.is_some()
            }),
            group_input,
            tag_names,
            tag_input,
            group_highlight: None,
            tag_highlight: None,
            addkey_name: cx.new(|cx| {
                InputState::new(window, cx).tr_placeholder(key!("e.g. Production key"), window, cx)
            }),
            addkey_pem_source: PemSource::File,
            addkey_file_path: None,
            addkey_paste,
            addkey_encrypted: false,
            addkey_passphrase: cx.new(|cx| {
                InputState::new(window, cx).masked(true).tr_placeholder(
                    key!("Passphrase"),
                    window,
                    cx,
                )
            }),
            addkey_error: None,
            forwards: prefill
                .as_ref()
                .map(|e| e.forwards.clone())
                .unwrap_or_default(),
            editing_forward: None,
            forward_kind: ForwardKind::Local,
            forward_name: cx.new(|cx| {
                InputState::new(window, cx).tr_placeholder(key!("e.g. Postgres"), window, cx)
            }),
            forward_bind_port: cx.new(|cx| InputState::new(window, cx).placeholder("8080")),
            forward_target_host: cx.new(|cx| {
                InputState::new(window, cx).tr_placeholder(key!("hostname or IP"), window, cx)
            }),
            forward_target_port: cx.new(|cx| InputState::new(window, cx).placeholder("5432")),
            forward_bind_public: false,
            forward_auto_start: false,
            forward_error: None,
            error: None,
            warning: None,
        };
        this.initial = Some(this.values(cx));
        this.follow_code(cx);
        this.update_tag_hint(window, cx);
        this
    }

    /// Beside a tag the field is too narrow for the long hint.
    fn update_tag_hint(&self, window: &mut Window, cx: &mut Context<Self>) {
        let hint = match self.tag_names.is_empty() {
            true => tr("Type a tag and press Enter"),
            false => tr("New tag"),
        };
        self.tag_input
            .update(cx, |input, cx| input.set_placeholder(hint, window, cx));
    }

    /// `None` without a secret, and for a team host, which never has one.
    fn code_secret(&self, cx: &App) -> Option<Zeroizing<String>> {
        let text = Zeroizing::new(self.totp_input.read(cx).value().trim().to_string());
        (!text.is_empty() && !self.is_team_host(cx)).then_some(text)
    }

    fn follow_code(&mut self, cx: &mut Context<Self>) {
        let has_code = self
            .code_secret(cx)
            .is_some_and(|text| TotpSecret::parse(&text).is_ok());
        self.code_clock = has_code.then(|| {
            cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            })
        });
    }

    fn values(&self, cx: &App) -> FormValues {
        let texts = [
            &self.name_input,
            &self.host_input,
            &self.port_input,
            &self.user_input,
            &self.pass_input,
            &self.totp_input,
            &self.proxy_command_input,
            &self.group_input,
            &self.tag_input,
        ]
        .map(|input| input.read(cx).value())
        .into_iter()
        .chain([&self.startup_command, &self.notes_input].map(|area| area.read(cx).value()))
        .map(|text| Zeroizing::new(text.to_string()))
        .collect();
        FormValues {
            texts,
            auth_mode: self.auth_mode,
            // Picked on its own when the mode changes; it counts only in that mode.
            key_id: self
                .selected_key_id
                .filter(|_| self.auth_mode == AuthMode::PrivateKey),
            jump_id: self.selected_jump_id,
            startup: self.startup,
            forward_agent: self.forward_agent,
            is_tmux: self.is_tmux,
            is_legacy: self.is_legacy,
            text_encoding: self.text_encoding.clone(),
            forward_x11: self.forward_x11,
            color: self.color,
            proxy: self.proxy,
            tag_names: self.tag_names.clone(),
            forwards: format!("{:?}", self.forwards),
        }
    }

    /// Whether closing the form would lose something the user entered.
    pub fn has_changes(&self, cx: &App) -> bool {
        let is_editor_changed = match self.form_state {
            FormState::Main => false,
            FormState::AddingKey => {
                self.addkey_file_path.is_some()
                    || !self.addkey_name.read(cx).value().is_empty()
                    || !self.addkey_paste.read(cx).value().is_empty()
                    || !self.addkey_passphrase.read(cx).value().is_empty()
            }
            FormState::EditingForward => self.forward_values(cx) != self.initial_forward,
        };
        is_editor_changed || self.initial.as_ref() != Some(&self.values(cx))
    }

    fn forward_values(&self, cx: &App) -> Vec<String> {
        [
            &self.forward_name,
            &self.forward_bind_port,
            &self.forward_target_host,
            &self.forward_target_port,
        ]
        .map(|input| input.read(cx).value().to_string())
        .into_iter()
        .chain([
            format!("{:?}", self.forward_kind),
            self.forward_bind_public.to_string(),
            self.forward_auto_start.to_string(),
        ])
        .collect()
    }

    /// Put the keys in the host field. Called once the dialog is open: the
    /// dialog takes the focus when it opens and gives it back to whatever
    /// had it before, so focusing earlier would hand it to a field that is
    /// gone after the dialog closes.
    pub fn focus_host(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.host_input
            .update(cx, |input, cx| input.focus(window, cx));
    }

    pub fn is_edit(&self) -> bool {
        matches!(self.mode, FormMode::Edit { .. })
    }

    /// The new host as typed so far, for the list's draft row. `None` while editing.
    pub fn draft(&self, cx: &App) -> Option<ServerEntrySummary> {
        if self.is_edit() {
            return None;
        }
        let target = self.typed_target(cx);
        let username = target
            .as_ref()
            .and_then(|target| target.user.clone())
            .unwrap_or_else(|| self.user_input.read(cx).value().trim().to_string());
        let port = target
            .as_ref()
            .and_then(|target| target.port)
            .or_else(|| self.port_input.read(cx).value().trim().parse().ok())
            .unwrap_or(22);
        // The same path the list shows: "a/b" is the folder "a / b".
        let group_path = self
            .group_input
            .read(cx)
            .value()
            .split('/')
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
        Some(ServerEntrySummary {
            id: Uuid::nil(),
            label: self.name_input.read(cx).value().trim().to_string(),
            host: self.typed_host(cx),
            port,
            username,
            os: None,
            last_opened_at: None,
            group_name: (!group_path.is_empty()).then_some(group_path),
            tag_names: self.tag_names.clone(),
            proxy: self.proxy,
            team_name: None,
        })
    }

    /// Show a message the form could not know about: a vault write the
    /// caller made on our behalf and the vault refused.
    pub fn set_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.error = Some(message);
        self.warning = None;
        cx.notify();
    }

    /// Show a caution about what saving will do. The form is fine as it is;
    /// the caller decides what a second Save means.
    pub fn set_warning(&mut self, message: String, cx: &mut Context<Self>) {
        self.warning = Some(message);
        self.error = None;
        cx.notify();
    }

    /// Pasting `ssh user@host -p 2222` or `user@host:2222` into the host field
    /// moves each part to its own field. Typed text is left alone: splitting
    /// `host:2` mid-word would send the rest of the port into the host name.
    fn split_pasted_host(&mut self, is_done: bool, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.host_input.read(cx).value().to_string();
        let previous = std::mem::replace(&mut self.last_host_value, value.clone());
        if !is_done && inserted_char_count(&previous, &value) < 2 {
            return;
        }
        let Some(target) = parse_host_field(&value) else {
            return;
        };

        // `set_value` does not emit `Change`, so this does not run again.
        self.last_host_value = target.host.clone();
        self.host_input.update(cx, |input, cx| {
            input.set_value(target.host.clone(), window, cx)
        });
        if let Some(user) = target.user {
            self.user_input
                .update(cx, |input, cx| input.set_value(user, window, cx));
        }
        if let Some(port) = target.port {
            self.port_input.update(cx, |input, cx| {
                input.set_value(port.to_string(), window, cx)
            });
        }
        if let Some(jump_id) = target.jump.and_then(|jump| self.saved_jump_host(&jump, cx)) {
            self.selected_jump_id = Some(jump_id);
        }
        cx.notify();
    }

    /// The saved host a pasted `-J` value names, if this host may jump through it.
    fn saved_jump_host(&self, jump: &str, cx: &App) -> Option<Uuid> {
        let own_id = match &self.mode {
            FormMode::Add => None,
            FormMode::Edit { id, .. } => Some(*id),
        };
        let candidates = self
            .vault_state
            .read(cx)
            .manager()?
            .list_jump_candidates(own_id);
        find_saved_jump_host(&candidates, jump)
    }

    /// With one saved key there is nothing to choose.
    fn select_only_key(&mut self, cx: &App) {
        if self.auth_mode != AuthMode::PrivateKey || self.selected_key_id.is_some() {
            return;
        }
        let keys = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_keys().ok())
            .unwrap_or_default();
        if let [only] = keys.as_slice() {
            self.selected_key_id = Some(only.id);
        }
    }

    fn is_valid(&self, cx: &App) -> bool {
        self.missing_hint(cx).is_none()
    }

    /// Move the tag input's text into the chip list (deduplicated,
    /// case-insensitive) and clear the input.
    fn commit_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.tag_input.read(cx).value().trim().to_string();
        if value.is_empty() {
            return;
        }
        if !self
            .tag_names
            .iter()
            .any(|t| t.eq_ignore_ascii_case(&value))
        {
            self.tag_names.push(value);
        }
        self.tag_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.update_tag_hint(window, cx);
        self.tag_highlight = None;
        cx.notify();
    }

    /// Existing folder paths matching the typed group text.
    /// Shared by the renderer and the keyboard handler so row indices line up.
    fn group_suggestions(&self, cx: &App) -> Vec<String> {
        let group_text = self.group_input.read(cx).value().trim().to_string();
        self.vault_state
            .read(cx)
            .manager()
            .map(|vm| vm.list_group_paths())
            .unwrap_or_default()
            .into_iter()
            .map(|(_, path)| path)
            .filter(|p| {
                group_text.is_empty() || p.to_lowercase().contains(&group_text.to_lowercase())
            })
            .filter(|p| !p.eq_ignore_ascii_case(&group_text))
            .take(5)
            .collect()
    }

    /// Existing tags matching the typed text and not already on this server.
    /// Shared by the renderer and the keyboard handler so row indices line up.
    fn tag_suggestions(&self, cx: &App) -> Vec<String> {
        let tag_text = self.tag_input.read(cx).value().trim().to_string();
        self.vault_state
            .read(cx)
            .manager()
            .map(|vm| vm.list_tags())
            .unwrap_or_default()
            .into_iter()
            .map(|t| t.name)
            .filter(|t| !self.tag_names.iter().any(|s| s.eq_ignore_ascii_case(t)))
            .filter(|t| tag_text.is_empty() || t.to_lowercase().contains(&tag_text.to_lowercase()))
            .take(5)
            .collect()
    }

    /// Replace the group field with a picked suggestion and leave the list.
    fn set_group(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.group_input.update(cx, |s, cx| {
            s.set_value(SharedString::from(value), window, cx)
        });
        self.group_highlight = None;
        cx.notify();
    }

    /// Add an existing tag as a chip (deduplicated) and clear the input.
    fn add_tag(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tag_names.iter().any(|t| t.eq_ignore_ascii_case(&name)) {
            self.tag_names.push(name);
        }
        self.tag_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.update_tag_hint(window, cx);
        self.tag_highlight = None;
        cx.notify();
    }

    /// Keyboard control for the group suggestion popup. Down enters/steps the
    /// list, Up steps back and out the top, Enter accepts the highlighted folder,
    /// Esc leaves the list. Plain typing falls through to the input untouched.
    fn on_group_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.shift {
            return;
        }
        match event.keystroke.key.as_str() {
            "down" => {
                let suggestions = self.group_suggestions(cx);
                if suggestions.is_empty() {
                    return;
                }
                let next = match self.group_highlight {
                    None => 0,
                    Some(i) => (i + 1).min(suggestions.len() - 1),
                };
                self.group_highlight = Some(next);
                cx.stop_propagation();
                cx.notify();
            }
            "up" => {
                match self.group_highlight {
                    None => return,
                    Some(0) => self.group_highlight = None,
                    Some(i) => self.group_highlight = Some(i - 1),
                }
                cx.stop_propagation();
                cx.notify();
            }
            "enter" | "return" => {
                if let Some(i) = self.group_highlight {
                    if let Some(value) = self.group_suggestions(cx).get(i).cloned() {
                        self.set_group(value, window, cx);
                        cx.stop_propagation();
                    }
                }
            }
            "escape" if self.group_highlight.is_some() => {
                self.group_highlight = None;
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }

    /// Enter in the tag field: the highlighted suggestion, or else the typed text.
    fn accept_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let highlighted = self
            .tag_highlight
            .and_then(|i| self.tag_suggestions(cx).get(i).cloned());
        match highlighted {
            Some(name) => self.add_tag(name, window, cx),
            None => self.commit_tag(window, cx),
        }
    }

    /// Keyboard control for the tag suggestion popup. Down enters/steps the list,
    /// Up steps back and out the top, Enter accepts the highlighted tag (or, with
    /// nothing highlighted, commits the typed text), Esc leaves the list.
    fn on_tag_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.shift {
            return;
        }
        match event.keystroke.key.as_str() {
            "down" => {
                let suggestions = self.tag_suggestions(cx);
                if suggestions.is_empty() {
                    return;
                }
                let next = match self.tag_highlight {
                    None => 0,
                    Some(i) => (i + 1).min(suggestions.len() - 1),
                };
                self.tag_highlight = Some(next);
                cx.stop_propagation();
                cx.notify();
            }
            "up" => {
                match self.tag_highlight {
                    None => return,
                    Some(0) => self.tag_highlight = None,
                    Some(i) => self.tag_highlight = Some(i - 1),
                }
                cx.stop_propagation();
                cx.notify();
            }
            "enter" | "return" => {
                self.accept_tag(window, cx);
                cx.stop_propagation();
            }
            "escape" if self.tag_highlight.is_some() => {
                self.tag_highlight = None;
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }

    /// Resolve the typed group path and tag chips to vault ids, creating
    /// missing folders/tags. "/" in the group field nests folders. Text left
    /// in the tag input counts as one more tag so it isn't lost on save.
    fn resolve_group_and_tags(
        &self,
        cx: &mut Context<Self>,
    ) -> Result<(Option<Uuid>, Vec<Uuid>), VaultError> {
        let group_text = self.group_input.read(cx).value().trim().to_string();
        let mut tag_names = self.tag_names.clone();
        let pending = self.tag_input.read(cx).value().trim().to_string();
        if !pending.is_empty() && !tag_names.iter().any(|t| t.eq_ignore_ascii_case(&pending)) {
            tag_names.push(pending);
        }

        self.vault_state.update(cx, |vs, _| {
            let Some(vm) = vs.manager_mut() else {
                return Ok((None, Vec::new()));
            };
            let mut group: Option<Uuid> = None;
            for segment in group_text
                .split('/')
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                group = Some(vm.find_or_create_group(segment, group)?);
            }
            let mut tags = Vec::new();
            for name in &tag_names {
                tags.push(vm.find_or_create_tag(name)?);
            }
            Ok::<_, VaultError>((group, tags))
        })
    }

    /// `user@host:port` or a web link typed into the host field by hand: a paste
    /// is split at once, typed text only here. It wins over the user and port fields.
    fn typed_target(&self, cx: &App) -> Option<SshTarget> {
        parse_host_field(self.host_input.read(cx).value().trim())
    }

    fn bad_address_port(&self, cx: &App) -> Option<String> {
        bad_address_port(self.host_input.read(cx).value().trim()).map(str::to_string)
    }

    /// Enter: "Save & connect" for a new host, "Save" for an edited one.
    fn submit_primary(&mut self, cx: &mut Context<Self>) {
        let should_connect = !self.is_edit();
        self.submit(should_connect, cx);
    }

    fn submit(&mut self, should_connect: bool, cx: &mut Context<Self>) {
        if !self.is_valid(cx) {
            return;
        }

        // Pasted values often carry invisible whitespace (stray \r, \n, spaces).
        // Host/port/username can never legitimately contain any whitespace, so
        // strip all of it; the display name only gets leading/trailing trimmed.
        let typed = self.typed_target(cx);
        let host = match &typed {
            Some(target) => target.host.clone(),
            None => strip_whitespace(&self.host_input.read(cx).value()),
        };
        // Without a name the host is saved under its address. The vault and
        // its messages expect a name, so it is filled in rather than left
        // empty; the form shows it empty again (see `new`), so it follows the
        // address when that is edited.
        let label = match self.name_input.read(cx).value().trim() {
            "" => host.clone(),
            name => name.to_string(),
        };
        let port: u16 = match typed.as_ref().and_then(|target| target.port) {
            Some(port) => port,
            None => strip_whitespace(&self.port_input.read(cx).value())
                .parse()
                .unwrap_or(22),
        };
        let username = match typed.and_then(|target| target.user) {
            Some(user) => user,
            None => strip_whitespace(&self.user_input.read(cx).value()),
        };

        let auth = match self.auth_mode {
            AuthMode::Password => {
                AuthMethod::Password(self.pass_input.read(cx).value().to_string())
            }
            AuthMode::PrivateKey => {
                let Some(key_id) = self.selected_key_id else {
                    self.error = Some(tr("Select a key or add a new one.").to_string());
                    cx.notify();
                    return;
                };
                AuthMethod::PrivateKey { key_id }
            }
            AuthMode::Agent => AuthMethod::Agent,
        };

        let totp = self.code_secret(cx);
        if let Some(Err(message)) = totp.as_ref().map(|text| TotpSecret::parse(text)) {
            self.error = Some(trf!(
                "One-time code secret: {message}",
                message = tr_error(message)
            ));
            cx.notify();
            return;
        }
        let totp = totp.map(|text| text.to_string());

        let (group, tags) = match self.resolve_group_and_tags(cx) {
            Ok(resolved) => resolved,
            Err(e) => {
                tracing::error!(?e, "failed to save the host's group or tags");
                self.error = Some(trf!(
                    "Could not save the group or tags: {e}",
                    e = tr_error(&e)
                ));
                cx.notify();
                return;
            }
        };

        let (startup_snippet, snippets) = self.startup_and_snippets(cx);
        let notes = self.notes_input.read(cx).value().trim().to_string();
        let notes = (!notes.is_empty()).then_some(notes);
        let now = crate::ui::sidebar::unix_now();
        let entry = match &self.mode {
            FormMode::Add => ServerEntry {
                id: Uuid::new_v4(),
                label,
                host,
                port,
                username,
                auth,
                notes: notes.clone(),
                os: None,
                last_opened_at: None,
                host_key_fingerprint: None,
                last_remote_dir: None,
                last_local_dir: None,
                group,
                tags,
                proxy: self.proxy,
                jump_host: self.selected_jump_id,
                forwards: self.forwards.clone(),
                startup_snippet,
                snippets,
                forward_agent: self.forward_agent,
                proxy_command: self.proxy_command(cx),
                color: self.color,
                totp,
                is_tmux: self.is_tmux,
                had_extras: false,
                is_legacy: self.is_legacy,
                text_encoding: self.text_encoding.clone(),
                forward_x11: self.forward_x11,
                had_legacy: false,
                created_at: now,
                updated_at: now,
            },
            FormMode::Edit { id, created_at } => ServerEntry {
                id: *id,
                label,
                host,
                port,
                username,
                auth,
                notes: notes.clone(),
                // Carried over from the stored entry on save (see app_view).
                os: None,
                last_opened_at: None,
                host_key_fingerprint: None,
                last_remote_dir: None,
                last_local_dir: None,
                group,
                tags,
                proxy: self.proxy,
                jump_host: self.selected_jump_id,
                forwards: self.forwards.clone(),
                startup_snippet,
                snippets,
                forward_agent: self.forward_agent,
                proxy_command: self.proxy_command(cx),
                color: self.color,
                totp,
                is_tmux: self.is_tmux,
                had_extras: false,
                is_legacy: self.is_legacy,
                text_encoding: self.text_encoding.clone(),
                forward_x11: self.forward_x11,
                had_legacy: false,
                created_at: *created_at,
                updated_at: now,
            },
        };

        cx.emit(FormEvent::Saved {
            entry,
            should_connect,
        });
    }

    /// The startup choice as the entry stores it. A typed command goes into
    /// the host's own snippets; an emptied one is removed from them.
    fn startup_and_snippets(&self, cx: &App) -> (Option<Uuid>, Vec<HostSnippet>) {
        let mut snippets = self.host_snippets.clone();
        let startup = match self.startup {
            Startup::None => None,
            Startup::Shared(id) => Some(id),
            Startup::Command => {
                let script = self.startup_command.read(cx).value().trim().to_string();
                if script.is_empty() {
                    if let Some(id) = self.startup_command_id {
                        snippets.retain(|s| s.id != id);
                    }
                    None
                } else {
                    let id = self.startup_command_id.unwrap_or_else(Uuid::new_v4);
                    match snippets.iter_mut().find(|s| s.id == id) {
                        Some(snippet) => snippet.script = script,
                        None => snippets.push(HostSnippet {
                            id,
                            name: "On connect".to_string(),
                            script,
                        }),
                    }
                    Some(id)
                }
            }
        };
        (startup, snippets)
    }

    /// Re-detect whether the currently chosen/pasted key is encrypted, which
    /// controls the passphrase field's visibility.
    fn refresh_addkey_encrypted(&mut self, cx: &Context<Self>) {
        let pem = match self.addkey_pem_source {
            PemSource::File => self
                .addkey_file_path
                .as_ref()
                .and_then(|p| read_key_file(p).ok()),
            PemSource::Paste => Some(self.addkey_paste.read(cx).value().to_string()),
        };
        self.addkey_encrypted = pem
            .as_deref()
            .map(crate::ssh::key_is_encrypted)
            .unwrap_or(false);
    }

    fn save_inline_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.addkey_name.read(cx).value().to_string();
        if name.trim().is_empty() {
            self.addkey_error = Some(tr("Name is required.").to_string());
            cx.notify();
            return;
        }

        let pem = match self.addkey_pem_source {
            PemSource::File => {
                let Some(ref path) = self.addkey_file_path else {
                    self.addkey_error = Some(tr("Choose a key file first.").to_string());
                    cx.notify();
                    return;
                };
                match read_key_file(path) {
                    Ok(content) => content,
                    Err(message) => {
                        self.addkey_error = Some(message);
                        cx.notify();
                        return;
                    }
                }
            }
            PemSource::Paste => {
                let v = self.addkey_paste.read(cx).value().to_string();
                if v.trim().is_empty() {
                    self.addkey_error = Some(tr("Paste the PEM key content.").to_string());
                    cx.notify();
                    return;
                }
                v
            }
        };

        let passphrase = {
            let v = self.addkey_passphrase.read(cx).value().to_string();
            if v.is_empty() {
                None
            } else {
                Some(v)
            }
        };

        // Clear passphrase errors before the vault's generic "invalid key".
        match crate::ssh::check_key_passphrase(&pem, passphrase.as_deref()) {
            Some(crate::ssh::KeyIssue::MissingPassphrase) => {
                self.addkey_encrypted = true;
                self.addkey_error =
                    Some(tr("This key is encrypted. Enter its passphrase.").to_string());
                cx.notify();
                return;
            }
            Some(crate::ssh::KeyIssue::WrongPassphrase) => {
                self.addkey_error = Some(tr("Wrong passphrase for this key.").to_string());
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
            Some(Ok(new_id)) => {
                self.selected_key_id = Some(new_id);
                self.form_state = FormState::Main;
                self.addkey_error = None;
                self.addkey_file_path = None;
                self.addkey_pem_source = PemSource::File;
                self.addkey_encrypted = false;
                self.addkey_name
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.addkey_paste
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.addkey_passphrase
                    .update(cx, |s, cx| s.set_value("", window, cx));
            }
            Some(Err(VaultError::InvalidKey(msg))) => {
                self.addkey_error = Some(trf!("Invalid key: {msg}", msg = tr_error(&msg)));
            }
            Some(Err(e)) => {
                tracing::error!(?e, "failed to add key");
                self.addkey_error = Some(trf!("Could not save the key: {e}", e = tr_error(&e)));
            }
            None => {}
        }
        cx.notify();
    }
}

impl Render for ServerFormView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sub_view = match self.form_state {
            FormState::Main => None,
            FormState::AddingKey => Some(self.render_add_key_inline(cx).into_any_element()),
            FormState::EditingForward => Some(self.render_forward_editor(cx).into_any_element()),
        };
        if let Some(sub_view) = sub_view {
            // Escape steps back to the form, as the Back button does.
            return div()
                .size_full()
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                        cx.stop_propagation();
                        this.form_state = FormState::Main;
                        this.addkey_error = None;
                        this.forward_error = None;
                        cx.notify();
                    }
                }))
                .child(sub_view)
                .into_any_element();
        }

        let theme = cx.theme();
        let fg = theme.foreground;
        let muted_fg = crate::theme::muted_gray();
        let danger = theme.danger;
        let list_hover = crate::theme::field();
        let inner_radius = rems_from_px(6.);

        let is_edit = matches!(self.mode, FormMode::Edit { .. });
        let is_valid = self.is_valid(cx);
        let footer_message = self
            .error
            .clone()
            .map(|msg| (msg, danger))
            .or_else(|| self.warning.clone().map(|msg| (msg, theme.warning)));

        let keys = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_keys().ok())
            .unwrap_or_default();
        let keys_empty = keys.is_empty();
        let is_missing = self
            .selected_key_id
            .map(|id| !keys.iter().any(|k| k.id == id))
            .unwrap_or(false);
        let export_target = match self.mode {
            FormMode::Edit { id, .. } => self
                .selected_key_id
                .filter(|_| !is_missing)
                .map(|key| (id, key)),
            FormMode::Add => None,
        };

        let jump_field = self.render_jump_picker(cx);
        let proxy_field = self.render_proxy_picker(cx);
        let startup_field = self.render_startup_snippet_picker(cx);

        let group_focused = self
            .group_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let group_suggestions = self.group_suggestions(cx);
        let group_highlight = self.group_highlight;

        let group_field = v_flex()
            .relative()
            .gap(rems_from_px(6.))
            .capture_key_down(cx.listener(Self::on_group_key))
            // Enter is a key binding, so it never reaches the key handler above.
            .on_action(cx.listener(|this, _: &Enter, window, cx| {
                let highlighted = this
                    .group_highlight
                    .and_then(|i| this.group_suggestions(cx).get(i).cloned());
                if let Some(value) = highlighted {
                    this.set_group(value, window, cx);
                }
            }))
            .child(
                field_box(group_focused, false, cx)
                    .child(Input::new(&self.group_input).appearance(false).px_0()),
            )
            .when(group_focused && !group_suggestions.is_empty(), |el| {
                el.child(suggestion_popup(
                    v_flex()
                        .p(rems_from_px(4.))
                        .rounded(rems_from_px(9.))
                        .border_1()
                        .border_color(crate::theme::float_border())
                        .bg(crate::theme::pop_surface())
                        .children(group_suggestions.into_iter().enumerate().map(|(ix, path)| {
                            let value = path.clone();
                            h_flex()
                                .id(("group-suggestion", ix))
                                .h(rems_from_px(30.))
                                .px(rems_from_px(8.))
                                .gap(rems_from_px(8.))
                                .items_center()
                                .rounded(inner_radius)
                                .text_size(rems_from_px(13.))
                                .text_color(fg)
                                .cursor_pointer()
                                .hover(move |s| s.bg(list_hover))
                                .when(group_highlight == Some(ix), |s| s.bg(list_hover))
                                // mouse-down, not click: must run before the
                                // input loses focus and the list unmounts.
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                        this.set_group(value.clone(), window, cx);
                                    }),
                                )
                                .child(
                                    svg()
                                        .path("icons/folder.svg")
                                        .size(rems_from_px(14.))
                                        .text_color(muted_fg),
                                )
                                .child(path)
                        })),
                ))
            });

        let tag_focused = self.tag_input.read(cx).focus_handle(cx).is_focused(window);
        let tag_text = self.tag_input.read(cx).value().trim().to_string();
        let tag_suggestions = self.tag_suggestions(cx);
        let tag_highlight = self.tag_highlight;
        // A tag already on this host is not in the suggestions, but it is not new.
        let exact_match = tag_suggestions
            .iter()
            .chain(self.tag_names.iter())
            .any(|t| t.eq_ignore_ascii_case(&tag_text));

        let chips = h_flex().flex_wrap().gap(rems_from_px(5.)).children(
            self.tag_names.iter().enumerate().map(|(ix, name)| {
                h_flex()
                    .h(rems_from_px(20.))
                    .pl(rems_from_px(7.))
                    .pr(rems_from_px(2.))
                    .gap(rems_from_px(4.))
                    .items_center()
                    .rounded(rems_from_px(6.))
                    .border_1()
                    .border_color(crate::theme::border())
                    .bg(crate::theme::field())
                    .text_size(rems_from_px(13.))
                    .text_color(fg)
                    .child(format!("#{name}"))
                    .child(
                        div()
                            .id(("tag-remove", ix))
                            .tab_stop_ring()
                            .size(rems_from_px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(rems_from_px(4.))
                            .text_color(muted_fg)
                            .cursor_pointer()
                            .hover(move |s| s.bg(list_hover).text_color(fg))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.tag_names.remove(ix);
                                this.update_tag_hint(window, cx);
                                cx.notify();
                            }))
                            .child(Icon::new(IconName::Close).size(rems_from_px(12.))),
                    )
            }),
        );

        let tags_field = v_flex()
            .relative()
            .gap(rems_from_px(6.))
            .capture_key_down(cx.listener(Self::on_tag_key))
            // The same as for the group field: Enter comes as an action.
            .on_action(cx.listener(|this, _: &Enter, window, cx| this.accept_tag(window, cx)))
            .child(
                field_box(tag_focused, false, cx)
                    .flex_wrap()
                    .gap(rems_from_px(4.))
                    // Padding only with chips, so the empty field is as high as Group's.
                    .when(!self.tag_names.is_empty(), |el| {
                        el.py(rems_from_px(4.)).child(chips)
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(rems_from_px(60.))
                            .child(Input::new(&self.tag_input).appearance(false).px_0()),
                    ),
            )
            .when(
                tag_focused
                    && (!tag_suggestions.is_empty() || (!tag_text.is_empty() && !exact_match)),
                |el| {
                    el.child(suggestion_popup(
                        v_flex()
                            .p(rems_from_px(4.))
                            .rounded(rems_from_px(9.))
                            .border_1()
                            .border_color(crate::theme::float_border())
                            .bg(crate::theme::pop_surface())
                            // "Create" row first when the text is a new tag.
                            .when(!tag_text.is_empty() && !exact_match, |el| {
                                el.child(
                                    h_flex()
                                        .id("tag-create")
                                        .h(rems_from_px(30.))
                                        .px(rems_from_px(8.))
                                        .items_center()
                                        .rounded(inner_radius)
                                        .text_size(rems_from_px(13.))
                                        .text_color(fg)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(list_hover))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _: &MouseDownEvent, window, cx| {
                                                this.commit_tag(window, cx);
                                            }),
                                        )
                                        .child(trf!("Create \"#{tag_text}\"", tag_text = tag_text)),
                                )
                            })
                            .children(tag_suggestions.into_iter().enumerate().map(|(ix, name)| {
                                let value = name.clone();
                                h_flex()
                                    .id(("tag-suggestion", ix))
                                    .h(rems_from_px(30.))
                                    .px(rems_from_px(8.))
                                    .items_center()
                                    .rounded(inner_radius)
                                    .text_size(rems_from_px(13.))
                                    .text_color(fg)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(list_hover))
                                    .when(tag_highlight == Some(ix), |s| s.bg(list_hover))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                            this.add_tag(value.clone(), window, cx);
                                        }),
                                    )
                                    .child(format!("#{name}"))
                            })),
                    ))
                },
            );

        let auth_body: gpui::AnyElement = match self.auth_mode {
            AuthMode::Password => field_box(
                self.pass_input.read(cx).focus_handle(cx).is_focused(window),
                false,
                cx,
            )
            .child(
                Input::new(&self.pass_input)
                    .mask_toggle()
                    .appearance(false)
                    .px_0(),
            )
            .into_any_element(),

            AuthMode::PrivateKey => {
                let display_label = match self.selected_key_id {
                    None if keys_empty => tr("No keys yet").to_string(),
                    None => tr("Select a key…").to_string(),
                    Some(id) => keys
                        .iter()
                        .find(|k| k.id == id)
                        .map(|k| format!("{} · {}", k.name, k.key_type))
                        .unwrap_or_else(|| tr("(missing key)").to_string()),
                };

                let label_color = if self.selected_key_id.is_some() {
                    fg
                } else {
                    muted_fg
                };

                let key_choices = keys
                    .iter()
                    .map(|key| (key.id, format!("{} · {}", key.name, key.key_type)))
                    .collect();

                v_flex()
                    .gap(rems_from_px(6.))
                    .child(self.dropdown(
                        "key-dropdown",
                        display_label,
                        label_color,
                        key_choices,
                        |this, key| this.selected_key_id = Some(key),
                        cx,
                    ))
                    .when(is_missing, |el| {
                        el.child(
                            div()
                                .text_size(rems_from_px(12.))
                                .text_color(danger)
                                .child(tr("This host's key was deleted. Pick another one.")),
                        )
                    })
                    .child(
                        h_flex()
                            .child(
                                Button::new("add-new-key-link")
                                    .ghost()
                                    .small()
                                    .h(controls::button_height())
                                    .icon(IconName::Plus)
                                    .child(tr("New key"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.form_state = FormState::AddingKey;
                                        this.addkey_error = None;
                                        cx.notify();
                                    })),
                            )
                            .when_some(export_target, |row, (host, key)| {
                                row.child(export_key_button(host, key, cx))
                            }),
                    )
                    .into_any_element()
            }

            AuthMode::Agent => div()
                .py(rems_from_px(5.))
                .text_size(rems_from_px(12.))
                .text_color(muted_fg)
                .child(if cfg!(windows) {
                    tr("Keys are provided by the system SSH agent. The \
                     'OpenSSH Authentication Agent' service must be running \
                     and hold your keys (ssh-add).")
                } else {
                    tr(
                        "Keys are provided by the SSH agent chosen in Settings, SSH keys. \
                     Load them into the system agent (SSH_AUTH_SOCK) with ssh-add.",
                    )
                })
                .into_any_element(),
        };

        let auth_switch = segmented(
            "auth-mode",
            &[
                (AuthMode::Password, tr("Password")),
                (AuthMode::PrivateKey, tr("SSH key")),
                (AuthMode::Agent, tr("Agent")),
            ],
            self.auth_mode,
            cx,
            |this, mode, cx| {
                this.auth_mode = mode;
                this.select_only_key(cx);
                cx.notify();
            },
        );

        let is_focused = |input: &Entity<InputState>, cx: &App| {
            input.read(cx).focus_handle(cx).is_focused(window)
        };
        let port_text = strip_whitespace(&self.port_input.read(cx).value());
        let port_error = (!port_text.is_empty()
            && port_text.parse::<u16>().map(|p| p < 1).unwrap_or(true))
        .then_some(tr("The port is a number from 1 to 65535."));
        // A port not typed yet is only a hint in the footer.
        let is_address_port_bad = self
            .bad_address_port(cx)
            .is_some_and(|port| !port.is_empty());
        let is_port_bad = port_error.is_some();
        let port_error = port_error
            .or(is_address_port_bad.then_some(tr("The port is a number from 1 to 65535.")));
        // Host first: a pasted `ssh user@host -p 2222` there is split across the three.
        let address_field = |label: &'static str, input: &Entity<InputState>, is_error: bool| {
            labeled(
                label,
                field_box(is_focused(input, cx), is_error, cx)
                    .font_family(crate::theme::mono_font())
                    .text_size(rems_from_px(13.))
                    .font_weight(gpui::FontWeight::NORMAL)
                    .child(Input::new(input).appearance(false).px_0()),
            )
        };
        let address_group = v_flex()
            .child(section_label(tr("Address"), true))
            .child(
                h_flex()
                    .gap(rems_from_px(8.))
                    .items_start()
                    .child(
                        address_field(tr("Host"), &self.host_input, is_address_port_bad)
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        address_field(tr("Port"), &self.port_input, is_port_bad)
                            .w(rems_from_px(64.))
                            .flex_none(),
                    )
                    .child(
                        address_field(tr("User"), &self.user_input, false)
                            .w(rems_from_px(116.))
                            .flex_none(),
                    ),
            )
            .child(
                div()
                    .mt(rems_from_px(6.))
                    .text_size(rems_from_px(12.))
                    .text_color(port_error.map_or(crate::theme::text_dim(), |_| danger))
                    .child(
                        port_error
                            .unwrap_or(tr("Paste an ssh command here to fill host, port and user")),
                    ),
            );

        let form = cx.entity().downgrade();
        let color_field = crate::ui::host_color::swatches(self.color, move |color, _, cx| {
            form.update(cx, |this, cx| {
                this.color = color;
                cx.notify();
            })
            .ok();
        });
        let details_group = v_flex()
            .child(section_label(tr("Details"), false))
            .child(labeled(
                tr("Name"),
                field_box(is_focused(&self.name_input, cx), false, cx)
                    .child(Input::new(&self.name_input).appearance(false).px_0()),
            ))
            .child(
                h_flex()
                    .mt(rems_from_px(12.))
                    .gap(rems_from_px(8.))
                    .items_start()
                    .child(labeled(tr("Group"), group_field).flex_1().min_w_0())
                    .child(labeled(tr("Tags"), tags_field).flex_1().min_w_0()),
            )
            .child(labeled(tr("Color"), color_field).mt(rems_from_px(12.)))
            .child(
                labeled(
                    tr("Notes"),
                    Textarea::new(&self.notes_input)
                        .h(rems_from_px(76.))
                        .bg(crate::theme::field()),
                )
                .mt(rems_from_px(12.)),
            );

        let sign_in_group = v_flex()
            .child(section_label(tr_in("section", "Sign in"), false))
            .child(auth_switch)
            .child(div().mt(rems_from_px(10.)).child(auth_body))
            .when(!self.is_team_host(cx), |el| {
                el.child(self.render_code_secret(window, cx).mt(rems_from_px(12.)))
            });

        let is_advanced_open = self.is_advanced_open;
        let advanced_toggle = h_flex()
            .id("advanced-toggle")
            .tab_stop_ring()
            .mt(rems_from_px(22.))
            .mx(rems_from_px(-8.))
            .h(rems_from_px(30.))
            .px(rems_from_px(8.))
            .gap(rems_from_px(6.))
            .items_center()
            .rounded(rems_from_px(crate::theme::row_radius()))
            .cursor_pointer()
            .hover(|s| s.bg(crate::theme::row_hover()))
            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                this.is_advanced_open = !this.is_advanced_open;
                cx.notify();
            }))
            .child(
                Icon::new(if is_advanced_open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(rems_from_px(12.))
                .text_color(crate::theme::text_dim()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(rems_from_px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(crate::theme::muted_gray())
                    .child(tr("Advanced")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .text_size(rems_from_px(12.))
                    .text_color(crate::theme::text_dim())
                    .child(self.advanced_summary(cx).join(" \u{00B7} ")),
            );

        let fields = v_flex()
            .id("server-form-fields")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            // An open panel stays where its field was and is not clipped by
            // the pane, so it closes rather than float over the header.
            .on_scroll_wheel(cx.listener(|this, _, _, cx| {
                this.open_dropdown = OpenDropdown::default();
                cx.notify();
            }))
            .px(rems_from_px(20.))
            .pt(rems_from_px(6.))
            .pb(rems_from_px(20.))
            .child(address_group)
            .child(sign_in_group)
            .child(details_group)
            .child(advanced_toggle)
            .when(is_advanced_open, |el| {
                el.child(
                    v_flex()
                        .pt(rems_from_px(4.))
                        .gap(rems_from_px(12.))
                        .child(
                            h_flex()
                                .gap(rems_from_px(8.))
                                .items_start()
                                .child(div().flex_1().min_w_0().child(jump_field))
                                .child(div().flex_1().min_w_0().child(startup_field)),
                        )
                        .when(self.startup == Startup::Command, |el| {
                            el.child(self.render_startup_command())
                        })
                        .children(proxy_field)
                        .child(self.render_proxy_command(cx))
                        .child(self.render_agent_forwarding(cx))
                        .when(self.is_x11_shown(cx), |el| el.child(self.render_x11(cx)))
                        .child(self.render_tmux(cx))
                        .when(self.is_old_encryption_shown(cx), |el| {
                            el.child(self.render_old_encryption(cx))
                                .child(self.render_text_encoding(cx))
                        })
                        .child(self.render_forwards_section(cx)),
                )
            });

        // An empty form says nothing; once a host is typed, what is missing shows.
        let has_host = !strip_whitespace(&self.host_input.read(cx).value()).is_empty();
        let footer_note = footer_message.or_else(|| {
            self.missing_hint(cx)
                .filter(|_| has_host && port_error.is_none())
                .map(|hint| (hint.to_string(), crate::theme::text_dim()))
        });

        v_flex()
            .key_context(KEY_CONTEXT)
            .size_full()
            .on_action(cx.listener(|this, _: &SaveForm, _, cx| this.submit_primary(cx)))
            // Capture: a text field would take Escape first. The group and tag
            // suggestions use it themselves and are checked here.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key != "escape" || event.keystroke.modifiers.modified() {
                    return;
                }
                if this.group_highlight.is_some() || this.tag_highlight.is_some() {
                    return;
                }
                cx.stop_propagation();
                cx.emit(FormEvent::Cancelled);
            }))
            .child(fields)
            .child(self.render_footer(is_edit, is_valid, footer_note, cx))
            .into_any_element()
    }
}

impl ServerFormView {
    /// Cancel on the left; Save and the one filled button on the right.
    fn render_footer(
        &self,
        is_edit: bool,
        is_valid: bool,
        note: Option<(String, Hsla)>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let (fill, ink) = match is_valid {
            true => (theme.button_primary, theme.button_primary_foreground),
            // A dimmed primary cannot be read.
            false => (crate::theme::element(), crate::theme::muted_gray()),
        };
        let (hover, active) = (theme.button_primary_hover, theme.button_primary_active);
        let primary_label = if is_edit {
            tr("Save")
        } else {
            tr("Save & connect")
        };
        let primary = h_flex()
            .id("form-submit")
            .flex_none()
            .h(rems_from_px(28.))
            .pl(rems_from_px(11.))
            .pr(rems_from_px(4.))
            .gap(rems_from_px(8.))
            .items_center()
            .rounded(rems_from_px(crate::theme::row_radius()))
            .bg(fill)
            .text_size(rems_from_px(13.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(ink)
            .child(primary_label)
            .child(crate::ui::servers_view::key_chip(
                "\u{21B5}",
                ink.opacity(0.08),
                ink.opacity(0.55),
            ))
            .map(|button| {
                if is_valid {
                    button
                        .tab_stop_ring()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .active(move |s| s.bg(active))
                        .on_click(cx.listener(|this, _, _, cx| this.submit_primary(cx)))
                } else {
                    button
                }
            });
        let save_only = (!is_edit).then(|| {
            quiet_button("form-save", tr("Save"), is_valid, cx)
                .on_click(cx.listener(|this, _, _, cx| this.submit(false, cx)))
        });

        // TODO security: input widget internals not zeroizable, see SECURITY.md
        v_flex()
            .flex_none()
            .border_t(rems_from_px(crate::theme::border_width()))
            .border_color(crate::theme::seam())
            .when_some(note, |el, (message, color)| {
                el.child(
                    div()
                        .px(rems_from_px(20.))
                        .pt(rems_from_px(10.))
                        .text_size(rems_from_px(12.))
                        .text_color(color)
                        .child(message),
                )
            })
            .child(
                h_flex()
                    .px(rems_from_px(20.))
                    .py(rems_from_px(14.))
                    .gap(rems_from_px(8.))
                    .items_center()
                    .justify_between()
                    // Some languages need two rows.
                    .flex_wrap()
                    .child(
                        quiet_button("form-cancel", tr("Cancel"), true, cx)
                            .ml(rems_from_px(-8.))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(FormEvent::Cancelled))),
                    )
                    .child(
                        h_flex()
                            .gap(rems_from_px(8.))
                            .children(save_only)
                            .child(primary),
                    ),
            )
    }
}

impl ServerFormView {
    /// A field that shows the current choice and opens a menu of the others.
    /// With nothing to choose from it stays closed.
    fn dropdown<T: Copy + 'static>(
        &self,
        id: &'static str,
        label: String,
        label_color: Hsla,
        choices: Vec<(T, String)>,
        on_pick: fn(&mut Self, T),
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let is_open = self.open_dropdown.is_open(id) && !choices.is_empty();
        let trigger = div()
            .id((id, 0usize))
            .tab_stop_ring()
            .w_full()
            .h(controls::field_height())
            .flex()
            .items_center()
            .px(rems_from_px(10.))
            .rounded(rems_from_px(7.))
            .border_1()
            .border_color(crate::theme::field_border())
            .bg(crate::theme::field())
            .cursor_pointer()
            .hover(|s| s.bg(crate::theme::element_hover()))
            .text_size(rems_from_px(13.))
            .text_color(label_color)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_dropdown.set_open(id.into(), !is_open);
                cx.notify();
            }))
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(div().min_w_0().truncate().child(label))
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(rems_from_px(14.))
                            .text_color(crate::theme::muted_gray()),
                    ),
            );
        let items = choices.into_iter().enumerate().map(|(ix, (value, label))| {
            ContextMenuItem::new(
                (id, ix + 1),
                label,
                cx.listener(move |this, _, _, cx| {
                    this.open_dropdown.set_open(id.into(), false);
                    on_pick(this, value);
                    cx.notify();
                }),
            )
        });
        PopoverMenu::new(id, is_open, trigger)
            .anchor(Anchor::TopLeft)
            .items(items)
            .on_dismiss(cx.listener(move |this, _, _, cx| {
                this.open_dropdown.set_open(id.into(), false);
                cx.notify();
            }))
    }

    /// What the folded "Advanced" section holds, in one line.
    fn advanced_summary(&self, cx: &App) -> Vec<String> {
        let vault = self.vault_state.read(cx).manager();
        // The same lookup as the jump field, so the two never disagree.
        let edited_id = match self.mode {
            FormMode::Edit { id, .. } => Some(id),
            FormMode::Add => None,
        };
        // Behind a jump host this host's own proxy is not used.
        let jump = match self.selected_jump_id {
            None => match self.proxy {
                ProxyChoice::Use(id) if !self.is_team_host(cx) => vault
                    .and_then(|vm| vm.get_proxy(id).ok())
                    .map(|proxy| trf!("Through proxy {name}", name = proxy.name))
                    .unwrap_or_else(|| tr("Through a removed proxy").to_string()),
                _ => tr("Direct connection").to_string(),
            },
            Some(id) => vault
                .map(|vm| vm.list_jump_candidates(edited_id))
                .and_then(|candidates| candidates.into_iter().find(|c| c.id == id))
                .map(|candidate| {
                    let name = if candidate.label.is_empty() {
                        candidate.host
                    } else {
                        candidate.label
                    };
                    trf!("Through {name}", name = name)
                })
                .unwrap_or_else(|| tr("Through a removed host").to_string()),
        };
        let forwards = match self.forwards.len() {
            0 => tr("No forwards").to_string(),
            n => trn!(n, "{count} forward", "{count} forwards"),
        };
        let startup = match self.startup {
            Startup::None => tr("No startup snippet").to_string(),
            Startup::Command => tr("Runs a command").to_string(),
            Startup::Shared(id) => vault
                .and_then(|vm| vm.list_snippets().ok())
                .and_then(|snippets| snippets.into_iter().find(|s| s.id == id))
                .map(|snippet| trf!("Runs {name}", name = snippet.name))
                .unwrap_or_else(|| tr("A removed snippet").to_string()),
        };
        let agent =
            (self.forward_agent && !self.is_team_host(cx)).then_some(tr("Forwards the agent"));
        let x11 = (self.forward_x11 && !self.is_team_host(cx)).then_some(tr("Shows its windows"));
        let proxy_command = self.proxy_command(cx).is_some().then_some("ProxyCommand");
        [jump, forwards, startup]
            .into_iter()
            .chain(agent.map(str::to_string))
            .chain(x11.map(str::to_string))
            .chain(proxy_command.map(str::to_string))
            .chain(self.is_tmux.then(|| tr("Opens in tmux").to_string()))
            .chain(self.is_legacy.then(|| tr("Old encryption").to_string()))
            .chain(self.text_encoding.as_deref().map(encoding_label))
            .collect()
    }

    /// The host as typed; a plain address has nothing to split, so it is not a target.
    fn typed_host(&self, cx: &App) -> String {
        self.typed_target(cx)
            .map(|target| target.host)
            .unwrap_or_else(|| self.host_input.read(cx).value().trim().to_string())
    }

    fn proxy_command(&self, cx: &App) -> Option<String> {
        let command = self.proxy_command_input.read(cx).value().trim().to_string();
        (!command.is_empty()).then_some(command)
    }

    fn render_proxy_command(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let note = if self.is_team_host(cx) {
            tr(
                "Not run for team hosts: anyone who edits the host could run anything on your \
             computer.",
            )
        } else {
            tr(
                "Runs on this computer and is the link to the host, as in OpenSSH. %h, %p and %r \
             are its address, port and user. Not used when the host is reached through a \
             jump host: then the jump host's own counts.",
            )
        };
        v_flex()
            .gap_1()
            .child(labeled(
                "ProxyCommand",
                controls::text_field(&self.proxy_command_input),
            ))
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(crate::theme::muted_gray())
                    .child(note),
            )
    }

    /// A team host is in a vault other people edit too.
    fn is_team_host(&self, cx: &App) -> bool {
        let FormMode::Edit { id, .. } = self.mode else {
            return false;
        };
        let vault = self.vault_state.read(cx).manager();
        vault.is_some_and(|vm| vm.is_team_record(id))
    }

    fn render_code_secret(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        if !self.is_totp_open {
            let add = quiet_button(
                "add-code-secret",
                tr("Add a one-time code\u{2026}"),
                true,
                cx,
            )
            .ml(rems_from_px(-8.))
            .on_click(cx.listener(|this, _, window, cx| {
                this.is_totp_open = true;
                this.totp_input
                    .update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
            }));
            return h_flex().child(add);
        }
        let secret = self
            .code_secret(cx)
            .and_then(|text| TotpSecret::parse(&text).ok());
        let code = secret.map(|secret| {
            let (code, left) = secret.code_at(SystemTime::now());
            h_flex()
                .flex_none()
                .gap(rems_from_px(8.))
                .font_family(crate::theme::mono_font())
                .text_size(rems_from_px(13.))
                .child(code.to_string())
                .child(
                    div()
                        .w(rems_from_px(36.))
                        .text_color(crate::theme::text_dim())
                        .child(trf!("{left} s", left = left)),
                )
        });
        let is_focused = self.totp_input.read(cx).focus_handle(cx).is_focused(window);
        let field = field_box(is_focused, false, cx).flex_1().min_w_0().child(
            Input::new(&self.totp_input)
                .mask_toggle()
                .appearance(false)
                .px_0(),
        );
        v_flex()
            .gap_1()
            .child(labeled(
                tr("One-time code secret"),
                h_flex().gap(rems_from_px(10.)).child(field).children(code),
            ))
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(crate::theme::muted_gray())
                    .child(tr(
                        "Fills in the code at sign-in. The password and the second factor then \
                         live in one vault.",
                    )),
            )
    }

    fn render_tmux(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_1()
            .child(
                Checkbox::new("always-tmux")
                    .checked(self.is_tmux)
                    .label(tr("Always open in tmux"))
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.is_tmux = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(crate::theme::muted_gray())
                    .child(tr(
                        "Programs in the terminal go on when the connection drops or you close \
                         the tab. Needs tmux on the host.",
                    )),
            )
    }

    fn is_old_encryption_shown(&self, cx: &App) -> bool {
        let had_it = self
            .initial
            .as_ref()
            .is_some_and(|form| form.is_legacy || form.text_encoding.is_some());
        let has_it = had_it || self.is_legacy || self.text_encoding.is_some();
        offers_old_encryption(cx.global::<Preferences>(), has_it)
    }

    fn render_old_encryption(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_1()
            .child(
                Checkbox::new("old-encryption")
                    .checked(self.is_legacy)
                    .label(tr("Allow old encryption"))
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.is_legacy = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(crate::theme::muted_gray())
                    .child(tr(
                        "For old routers and switches that know nothing newer. Weak: someone on \
                         the network could read the session.",
                    )),
            )
    }

    fn render_text_encoding(&self, cx: &Context<Self>) -> impl IntoElement {
        let (label, label_color) = match &self.text_encoding {
            None => ("UTF-8".to_string(), crate::theme::muted_gray()),
            Some(name) => (encoding_label(name), cx.theme().foreground),
        };
        let encodings = TEXT_ENCODINGS
            .iter()
            .map(|(encoding, label)| (Some(*encoding), label.to_string()));
        let choices = std::iter::once((None, "UTF-8".to_string()))
            .chain(encodings)
            .collect();
        v_flex()
            .gap(rems_from_px(6.))
            .child(field_label(tr("Text encoding")))
            .child(self.dropdown(
                "encoding-dropdown",
                label,
                label_color,
                choices,
                |this, encoding: Option<TextEncoding>| {
                    this.text_encoding = encoding.map(|encoding| encoding.name().to_string())
                },
                cx,
            ))
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(crate::theme::muted_gray())
                    .child(tr(
                        "For old servers whose terminal does not use UTF-8. Not used in tmux.",
                    )),
            )
    }

    fn render_agent_forwarding(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_team_host = self.is_team_host(cx);
        let note = if is_team_host {
            tr(
                "Not for team hosts: anyone who edits the host could use the agent of everyone \
             who connects to it.",
            )
        } else {
            tr(
                "Programs on the host, like git, can sign with the keys in your local SSH agent. \
             Anyone with root on the host can use them too, so turn it on only for hosts \
             you trust.",
            )
        };
        v_flex()
            .gap_1()
            .child(
                Checkbox::new("forward-agent")
                    .checked(self.forward_agent && !is_team_host)
                    .disabled(is_team_host)
                    .label(tr("Forward SSH agent"))
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.forward_agent = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(crate::theme::muted_gray())
                    .child(note),
            )
    }

    /// Also when the choice is hidden, a host that has it shows it.
    fn is_x11_shown(&self, cx: &App) -> bool {
        let had_it = self.initial.as_ref().is_some_and(|form| form.forward_x11);
        cx.global::<Preferences>().is_x11_shown || had_it || self.forward_x11
    }

    fn render_x11(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_team_host = self.is_team_host(cx);
        let note = match X_SERVER {
            _ if is_team_host => tr(
                "Not for team hosts: anyone who edits the host could see the windows of everyone \
                 who connects to it, and what they type.",
            )
            .to_string(),
            Some(program) => trf!(
                "For programs with windows, over X11. Needs {program} on this computer. The host \
                 can then see your other X11 windows and what you type in them, so turn it on \
                 only for hosts you trust.",
                program = program
            ),
            None => tr(
                "For programs with windows, over X11. Needs an X server on this computer. The \
                 host can then see your other X11 windows and what you type in them, so turn it \
                 on only for hosts you trust.",
            )
            .to_string(),
        };
        v_flex()
            .gap_1()
            .child(
                Checkbox::new("forward-x11")
                    .checked(self.forward_x11 && !is_team_host)
                    .disabled(is_team_host)
                    .label(tr("Show windows from the host"))
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.forward_x11 = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(crate::theme::muted_gray())
                    .child(note),
            )
    }

    /// Why "Add host" is greyed out, while it is.
    fn missing_hint(&self, cx: &App) -> Option<&'static str> {
        if strip_whitespace(&self.host_input.read(cx).value()).is_empty() {
            return Some(tr("Enter the host."));
        }
        let has_typed_user = self.typed_target(cx).is_some_and(|t| t.user.is_some());
        if !has_typed_user && strip_whitespace(&self.user_input.read(cx).value()).is_empty() {
            return Some(tr("Enter the user."));
        }
        let port = strip_whitespace(&self.port_input.read(cx).value());
        let is_port_bad = port.parse::<u16>().map(|p| p < 1).unwrap_or(true);
        if is_port_bad || self.bad_address_port(cx).is_some() {
            return Some(tr("The port is a number from 1 to 65535."));
        }
        match self.auth_mode {
            AuthMode::PrivateKey if self.selected_key_id.is_none() => {
                Some(tr("Choose a key or add one."))
            }
            _ => None,
        }
    }

    // Mirrors `SettingsView::render_add_key`.
    fn render_add_key_inline(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted_fg = crate::theme::muted_gray();

        let is_file = self.addkey_pem_source == PemSource::File;
        let source_idx = if is_file { 0usize } else { 1usize };

        let file_label = self
            .addkey_file_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| tr("No file selected").to_string());

        let pem_section: gpui::AnyElement = if is_file {
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    controls::quiet_button("addkey-choose-file", tr("Choose file…")).on_click(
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
                                    let current_name =
                                        this.addkey_name.read(cx).value().to_string();
                                    this.addkey_file_path = Some(path);
                                    this.refresh_addkey_encrypted(cx);
                                    if current_name.trim().is_empty() && !stem.is_empty() {
                                        this.addkey_name.update(cx, |s, cx| {
                                            s.set_value(SharedString::from(stem), window, cx);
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
                        .text_size(rems_from_px(12.))
                        .text_color(muted_fg)
                        .child(file_label),
                )
                .into_any_element()
        } else {
            Textarea::new(&self.addkey_paste)
                .h(rems_from_px(120.))
                .bg(crate::theme::field())
                .into_any_element()
        };

        v_flex()
            .id("addkey-form")
            .size_full()
            .px(rems_from_px(20.))
            .pt(rems_from_px(6.))
            .overflow_y_scroll()
            .pb(rems_from_px(20.))
            .gap(rems_from_px(10.))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(crate::ui::settings::view::back_button(
                        "addkey-back",
                        cx.listener(|this, _, _, cx| {
                            this.form_state = FormState::Main;
                            this.addkey_error = None;
                            cx.notify();
                        }),
                        cx,
                    ))
                    .child(sub_view_title(tr("Add SSH key"), cx)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label(tr("Name")))
                    .child(controls::text_field(&self.addkey_name)),
            )
            .child(
                v_flex().gap_1().child(field_label(tr("Key source"))).child(
                    RadioGroup::horizontal("addkey-source")
                        .selected_index(Some(source_idx))
                        .on_click(cx.listener(|this, ix: &usize, window, cx| {
                            if *ix == 0 && this.addkey_pem_source != PemSource::File {
                                this.addkey_pem_source = PemSource::File;
                                this.addkey_paste
                                    .update(cx, |s, cx| s.set_value("", window, cx));
                                this.refresh_addkey_encrypted(cx);
                                cx.notify();
                            }
                            if *ix == 1 && this.addkey_pem_source != PemSource::Paste {
                                this.addkey_pem_source = PemSource::Paste;
                                this.addkey_file_path = None;
                                this.refresh_addkey_encrypted(cx);
                                cx.notify();
                            }
                        }))
                        .child(Radio::new("addkey-src-file").label(tr("From file")))
                        .child(Radio::new("addkey-src-paste").label(tr("Paste"))),
                ),
            )
            .child(pem_section)
            .when(self.addkey_encrypted, |el| {
                el.child(
                    v_flex()
                        .gap_1()
                        .child(field_label(tr("Passphrase (key is encrypted)")))
                        .child(controls::text_field(&self.addkey_passphrase).mask_toggle()),
                )
            })
            .children(self.addkey_error.as_ref().map(|msg| {
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(theme.danger)
                    .child(msg.clone())
            }))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .mt_2()
                    .child(
                        Button::new("addkey-cancel")
                            .ghost()
                            .child(tr("Cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.form_state = FormState::Main;
                                this.addkey_error = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("addkey-save")
                            .primary()
                            .child(tr("Save key"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_inline_key(window, cx);
                            })),
                    ),
            )
    }
}

impl ServerFormView {
    pub(crate) fn enter_add_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_forward = None;
        self.forward_kind = ForwardKind::Local;
        self.forward_bind_public = false;
        self.forward_auto_start = false;
        self.forward_error = None;
        self.fill_forward_fields("", "", "", "", window, cx);
        self.initial_forward = self.forward_values(cx);
        self.form_state = FormState::EditingForward;
        cx.notify();
    }

    fn enter_edit_forward(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(forward) = self.forwards.get(index).cloned() else {
            return;
        };
        self.editing_forward = Some(index);
        self.forward_kind = forward.kind;
        self.forward_bind_public = !is_loopback_bind(&forward.bind_address);
        self.forward_auto_start = forward.auto_start;
        self.forward_error = None;
        self.fill_forward_fields(
            &forward.name,
            &forward.bind_port.to_string(),
            &forward.target_host,
            &forward.target_port.to_string(),
            window,
            cx,
        );
        self.initial_forward = self.forward_values(cx);
        self.form_state = FormState::EditingForward;
        cx.notify();
    }

    fn fill_forward_fields(
        &self,
        name: &str,
        bind_port: &str,
        target_host: &str,
        target_port: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fields = [
            (&self.forward_name, name),
            (&self.forward_bind_port, bind_port),
            (&self.forward_target_host, target_host),
            (&self.forward_target_port, target_port),
        ];
        for (input, value) in fields {
            let value = SharedString::from(value.to_string());
            input.update(cx, |state, cx| state.set_value(value, window, cx));
        }
    }

    fn delete_forward(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.forwards.len() {
            self.forwards.remove(index);
            cx.notify();
        }
    }

    fn save_forward(&mut self, cx: &mut Context<Self>) {
        let bind_address = bind_address_for(self.forward_kind, self.forward_bind_public);
        let name = self.forward_name.read(cx).value().trim().to_string();
        let bind_port = strip_whitespace(&self.forward_bind_port.read(cx).value());
        let target_host = strip_whitespace(&self.forward_target_host.read(cx).value());
        let target_host = web_link_host(&target_host).unwrap_or(target_host);
        let target_port = strip_whitespace(&self.forward_target_port.read(cx).value());

        // A row cannot clash with itself while it is being edited.
        let others: Vec<PortForward> = self
            .forwards
            .iter()
            .enumerate()
            .filter(|(index, _)| Some(*index) != self.editing_forward)
            .map(|(_, forward)| forward.clone())
            .collect();

        let ports = validate_forward(
            self.forward_kind,
            &name,
            bind_address,
            &bind_port,
            &target_host,
            &target_port,
            &others,
        );
        let (bind_port, target_port) = match ports {
            Ok(ports) => ports,
            Err(message) => {
                self.forward_error = Some(message);
                cx.notify();
                return;
            }
        };

        // A SOCKS5 forward has no fixed target: every client names its own.
        let (target_host, target_port) = match self.forward_kind {
            ForwardKind::Dynamic => (String::new(), 0),
            _ => (target_host, target_port),
        };

        let edited = self
            .editing_forward
            .and_then(|index| self.forwards.get_mut(index));
        match edited {
            Some(forward) => {
                forward.name = name;
                forward.kind = self.forward_kind;
                forward.bind_address = bind_address.to_string();
                forward.bind_port = bind_port;
                forward.target_host = target_host;
                forward.target_port = target_port;
                forward.auto_start = self.forward_auto_start;
            }
            None => self.forwards.push(PortForward {
                id: Uuid::new_v4(),
                name,
                kind: self.forward_kind,
                bind_address: bind_address.to_string(),
                bind_port,
                target_host,
                target_port,
                auto_start: self.forward_auto_start,
            }),
        }

        self.form_state = FormState::Main;
        self.forward_error = None;
        cx.notify();
    }

    /// The jump-host field and its dropdown.
    fn render_jump_picker(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted_fg = crate::theme::muted_gray();
        let danger = theme.danger;

        // Every host that can sit in front of this one. The vault drops the
        // candidates that would close a loop or push the chain past the depth
        // cap, so anything offered here saves cleanly.
        let edited_id = match self.mode {
            FormMode::Edit { id, .. } => Some(id),
            FormMode::Add => None,
        };
        let jump_candidates = self
            .vault_state
            .read(cx)
            .manager()
            .map(|vm| vm.list_jump_candidates(edited_id))
            .unwrap_or_default();

        let selected_jump = self
            .selected_jump_id
            .map(|id| jump_candidates.iter().find(|c| c.id == id));
        let jump_label = match selected_jump {
            None => tr("Direct connection").to_string(),
            Some(Some(c)) => jump_option_label(c),
            Some(None) => tr("(missing host)").to_string(),
        };
        // The saved jump host is gone from the vault: the link is dead and
        // the host would fail to connect, so say it in the danger colour.
        let is_jump_missing = matches!(selected_jump, Some(None));
        let jump_label_color = if is_jump_missing {
            danger
        } else if self.selected_jump_id.is_some() {
            fg
        } else {
            muted_fg
        };
        // A dead link must stay clearable even when the vault offers nothing
        // else: the dropdown still carries its "Direct connection" row.
        let can_pick_jump = !jump_candidates.is_empty() || self.selected_jump_id.is_some();

        let choices = if can_pick_jump {
            std::iter::once((None, tr("Direct connection").to_string()))
                .chain(
                    jump_candidates
                        .iter()
                        .map(|candidate| (Some(candidate.id), jump_option_label(candidate))),
                )
                .collect()
        } else {
            Vec::new()
        };

        v_flex()
            .gap(rems_from_px(6.))
            .child(field_label(tr("Jump host")))
            .child(self.dropdown(
                "jump-dropdown",
                jump_label,
                jump_label_color,
                choices,
                |this, jump| this.selected_jump_id = jump,
                cx,
            ))
            .when(is_jump_missing, |el| {
                el.child(
                    div()
                        .text_size(rems_from_px(12.))
                        .text_color(danger)
                        .child(tr(
                            "That jump host was removed. Pick another, or go direct.",
                        )),
                )
            })
            .when(jump_candidates.is_empty() && !is_jump_missing, |el| {
                el.child(
                    div()
                        .text_size(rems_from_px(12.))
                        .text_color(muted_fg)
                        .child(tr("No other host can be used as a jump host yet.")),
                )
            })
            .into_any_element()
    }

    /// The proxy field and its dropdown, arranged like the jump picker. `None`
    /// for a team host, whose record must not get a proxy of this vault, and
    /// while there is nothing to choose from.
    fn render_proxy_picker(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.is_team_host(cx) {
            return None;
        }
        let vault = self.vault_state.read(cx).manager()?;
        let proxies = vault.list_proxies();
        let is_override_stored = self
            .initial
            .as_ref()
            .is_some_and(|initial| initial.proxy != ProxyChoice::Default);
        if proxies.is_empty() && !is_override_stored {
            return None;
        }

        let theme = cx.theme();
        let (fg, muted_fg, danger) = (theme.foreground, crate::theme::muted_gray(), theme.danger);
        // A new host is in no list of the rule yet, like the nil id.
        let host = match self.mode {
            FormMode::Edit { id, .. } => id,
            FormMode::Add => Uuid::nil(),
        };
        let by_rule = crate::ui::settings::rule_proxy(host, vault.proxy_routing(), &proxies);
        let choices = proxy_choices(by_rule, &proxies);
        let current = choices.iter().find(|(choice, _)| *choice == self.proxy);
        let is_missing = current.is_none();
        let label = current.map_or(tr("(missing proxy)").to_string(), |(_, label)| {
            label.clone()
        });
        let label_color = match self.proxy {
            _ if is_missing => danger,
            ProxyChoice::Default => muted_fg,
            _ => fg,
        };
        let (note, note_color) = if is_missing {
            (
                tr("That proxy was removed, so flint connects directly. Pick another."),
                danger,
            )
        } else {
            (
                tr("Used for the connection from this computer. A ProxyCommand below wins over it. \
                 Behind a jump host, the jump host's own proxy counts."),
                muted_fg,
            )
        };

        let field = v_flex()
            .gap(rems_from_px(6.))
            .child(field_label(tr("Proxy")))
            .child(self.dropdown(
                "proxy-dropdown",
                label,
                label_color,
                choices,
                |this, choice| this.proxy = choice,
                cx,
            ))
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(note_color)
                    .child(note),
            );

        Some(field.into_any_element())
    }

    /// The run-on-connect field and its dropdown, arranged like the jump
    /// picker: nothing, a command for this host, or a shared snippet.
    fn render_startup_snippet_picker(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted_fg = crate::theme::muted_gray();
        let danger = theme.danger;

        let mut snippets = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_snippets().ok())
            .unwrap_or_default();
        snippets.sort_by_key(|s| s.name.to_lowercase());

        let (label, label_color, is_missing) = match self.startup {
            Startup::None => (tr("None").to_string(), muted_fg, false),
            Startup::Command => (tr(COMMAND_OPTION).to_string(), fg, false),
            Startup::Shared(id) => match snippets.iter().find(|s| s.id == id) {
                Some(snippet) => (snippet.name.clone(), fg, false),
                None => (tr("(missing snippet)").to_string(), danger, true),
            },
        };

        let choices = [
            (Startup::None, tr("None").to_string()),
            (Startup::Command, tr(COMMAND_OPTION).to_string()),
        ]
        .into_iter()
        .chain(
            snippets
                .iter()
                .map(|snippet| (Startup::Shared(snippet.id), snippet.name.clone())),
        )
        .collect();

        v_flex()
            .gap(rems_from_px(6.))
            .child(field_label(tr("Run on connect")))
            .child(self.dropdown(
                "startup-dropdown",
                label,
                label_color,
                choices,
                |this, startup| this.startup = startup,
                cx,
            ))
            .when(is_missing, |el| {
                el.child(
                    div()
                        .text_size(rems_from_px(12.))
                        .text_color(danger)
                        .child(tr("That snippet was deleted. Pick another, or none.")),
                )
            })
            .when(
                matches!(self.startup, Startup::Shared(_)) && !is_missing,
                |el| {
                    el.child(
                        div()
                            .text_size(rems_from_px(12.))
                            .text_color(muted_fg)
                            .child(tr("Sent to the terminal after every connect.")),
                    )
                },
            )
            .into_any_element()
    }

    /// The command box under the run-on-connect field.
    fn render_startup_command(&self) -> impl IntoElement {
        v_flex()
            .gap(rems_from_px(6.))
            .child(
                Textarea::new(&self.startup_command)
                    .h(rems_from_px(76.))
                    .bg(crate::theme::field()),
            )
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(crate::theme::muted_gray())
                    .child(tr(
                        "Sent to the terminal after every connect. It belongs to this host \
                         and also shows under Snippets in the server panel.",
                    )),
            )
    }

    /// The list of saved forwards on the main form, with an add button.
    fn render_forwards_section(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted_fg = crate::theme::muted_gray();
        let count = self.forwards.len();
        let inner_radius = rems_from_px(8.);

        let rows = self.forwards.iter().enumerate().map(|(index, forward)| {
            let route = forward.spec().route_label();
            let is_first = index == 0;
            let is_last = index + 1 == count;
            h_flex()
                .id(("forward-row", index))
                .relative()
                .h(rems_from_px(48.))
                .items_center()
                .gap(rems_from_px(10.))
                .px(rems_from_px(12.))
                .when(is_first, |row| row.rounded_t(inner_radius))
                .when(is_last, |row| row.rounded_b(inner_radius))
                .hover(|s| s.bg(crate::theme::field()))
                .when(!is_first, |row| {
                    row.child(
                        div()
                            .absolute()
                            .top_0()
                            .left(rems_from_px(12.))
                            .right_0()
                            .h(px(1.))
                            .bg(crate::theme::border()),
                    )
                })
                .child(forward_kind_pill(forward.kind, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(rems_from_px(2.))
                        .child(
                            h_flex()
                                .gap(rems_from_px(6.))
                                .items_center()
                                .child(
                                    div()
                                        .text_size(rems_from_px(13.))
                                        .text_color(fg)
                                        .truncate()
                                        .child(SharedString::from(forward.name.clone())),
                                )
                                .when(!is_loopback_bind(&forward.bind_address), |el| {
                                    el.child(
                                        div()
                                            .text_size(rems_from_px(12.))
                                            .text_color(crate::theme::warning())
                                            .child(tr("public")),
                                    )
                                })
                                .when(forward.auto_start, |el| {
                                    el.child(
                                        div()
                                            .text_size(rems_from_px(12.))
                                            .text_color(muted_fg)
                                            .child(tr("auto")),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .font_family(crate::theme::mono_font())
                                .text_size(rems_from_px(12.))
                                .text_color(crate::theme::text_dim())
                                .truncate()
                                .child(SharedString::from(route)),
                        ),
                )
                .child(
                    Button::new(("forward-edit", index))
                        .ghost()
                        .small()
                        .h(rems_from_px(24.))
                        .child(tr("Edit"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.enter_edit_forward(index, window, cx);
                        })),
                )
                .child(
                    Button::new(("forward-delete", index))
                        .ghost()
                        .small()
                        .h(rems_from_px(24.))
                        .child(tr("Delete"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.delete_forward(index, cx);
                        })),
                )
        });

        v_flex()
            .gap(rems_from_px(6.))
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(field_label(tr("Port forwarding")))
                    .child(
                        Button::new("forward-add-link")
                            .ghost()
                            .small().h(controls::button_height())
                            .icon(IconName::Plus)
                            .child(tr("Add forward"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.enter_add_forward(window, cx);
                            })),
                    ),
            )
            .when(count > 0, |el| {
                el.child(
                    v_flex()
                        .rounded(rems_from_px(9.))
                        .border_1()
                        .border_color(crate::theme::border())
                        .bg(crate::theme::card())
                        .children(rows),
                )
            })
            .when(count == 0, |el| {
                el.child(
                    div()
                        .text_size(rems_from_px(12.))
                        .text_color(crate::theme::text_dim())
                        .child(tr("None. A forward opens a port here or on the host through this connection.")),
                )
            })
            .into_any_element()
    }

    /// Full-panel editor for one forward, in place of the main form.
    fn render_forward_editor(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted_fg = crate::theme::muted_gray();
        let danger = theme.danger;

        let kind = self.forward_kind;
        let is_dynamic = kind == ForwardKind::Dynamic;
        let is_remote = kind == ForwardKind::Remote;
        let is_public = self.forward_bind_public;
        let title = if self.editing_forward.is_some() {
            tr("Edit forward")
        } else {
            tr("Add forward")
        };

        let (private_label, public_label, public_warning) = if is_remote {
            (
                tr("Host loopback only (localhost)"),
                tr("All host interfaces (0.0.0.0)"),
                tr("Most hosts refuse this unless GatewayPorts is on in sshd_config."),
            )
        } else {
            (
                tr("This computer only (127.0.0.1)"),
                tr("Any network interface (0.0.0.0)"),
                tr("Anyone who can reach this machine on the network can use this tunnel."),
            )
        };

        const KINDS: [ForwardKind; 3] = [
            ForwardKind::Local,
            ForwardKind::Remote,
            ForwardKind::Dynamic,
        ];
        let kind_row = RadioGroup::horizontal("forward-kind")
            .selected_index(KINDS.iter().position(|option| *option == kind))
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                if let Some(option) = KINDS.get(*ix) {
                    this.forward_kind = *option;
                    cx.notify();
                }
            }))
            .child(Radio::new("forward-kind-local").label(tr("Local (-L)")))
            .child(Radio::new("forward-kind-remote").label(tr("Remote (-R)")))
            .child(Radio::new("forward-kind-dynamic").label("SOCKS5 (-D)"));

        let bind_row = RadioGroup::vertical("forward-bind")
            .selected_index(Some(is_public as usize))
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.forward_bind_public = *ix == 1;
                cx.notify();
            }))
            .child(Radio::new("forward-bind-private").label(private_label))
            .child(Radio::new("forward-bind-public").label(public_label));

        v_flex()
            .id("forward-form")
            .size_full()
            .px(rems_from_px(20.))
            .pt(rems_from_px(6.))
            .overflow_y_scroll()
            .pb(rems_from_px(20.))
            .gap(rems_from_px(10.))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(crate::ui::settings::view::back_button(
                        "forward-back",
                        cx.listener(|this, _, _, cx| {
                            this.form_state = FormState::Main;
                            this.forward_error = None;
                            cx.notify();
                        }),
                        cx,
                    ))
                    .child(sub_view_title(title, cx)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label(tr("Name")))
                    .child(controls::text_field(&self.forward_name)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label(tr("Direction")))
                    .child(kind_row),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label(if is_remote {
                        tr("Host listens on")
                    } else {
                        tr("Listen on")
                    }))
                    .child(bind_row)
                    .when(is_public, |el| {
                        el.child(
                            div()
                                .text_size(rems_from_px(12.))
                                .text_color(crate::theme::warning())
                                .child(public_warning),
                        )
                    }),
            )
            .child(
                v_flex()
                    .w(rems_from_px(80.))
                    .gap_1()
                    .child(field_label(tr("Port")))
                    .child(controls::text_field(&self.forward_bind_port)),
            )
            .when(!is_dynamic, |el| {
                el.child(
                    h_flex()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(field_label(if is_remote {
                                    tr("Forward to (on this computer)")
                                } else {
                                    tr("Forward to (from the host)")
                                }))
                                .child(controls::text_field(&self.forward_target_host)),
                        )
                        .child(
                            v_flex()
                                .w(rems_from_px(80.))
                                .gap_1()
                                .child(field_label(tr("Port")))
                                .child(controls::text_field(&self.forward_target_port)),
                        ),
                )
            })
            .when(is_dynamic, |el| {
                el.child(
                    div()
                        .text_size(rems_from_px(12.))
                        .text_color(muted_fg)
                        .child(tr(
                            "A SOCKS5 proxy has no fixed target: every client picks its own, \
                             and names are resolved on the host.",
                        )),
                )
            })
            .child(
                Checkbox::new("forward-auto-start")
                    .checked(self.forward_auto_start)
                    .label(tr("Start automatically on connect"))
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.forward_auto_start = *checked;
                        cx.notify();
                    })),
            )
            .children(self.forward_error.as_ref().map(|msg| {
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(danger)
                    .child(msg.clone())
            }))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .mt_2()
                    .child(
                        Button::new("forward-cancel")
                            .ghost()
                            .child(tr("Cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.form_state = FormState::Main;
                                this.forward_error = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("forward-save")
                            .primary()
                            .child(tr("Save forward"))
                            .on_click(cx.listener(|this, _, _, cx| this.save_forward(cx))),
                    ),
            )
    }
}

/// Where a forward listens. Loopback unless the user explicitly picked every
/// interface, which lets anyone on the network through the tunnel.
fn bind_address_for(kind: ForwardKind, is_public: bool) -> &'static str {
    match (kind, is_public) {
        (_, true) => "0.0.0.0",
        (ForwardKind::Remote, false) => "localhost",
        (_, false) => "127.0.0.1",
    }
}

/// Check one forward before it joins the list. Returns the parsed bind and
/// target ports. `others` is every other forward on this host, so two cannot
/// claim the same listening port.
fn validate_forward(
    kind: ForwardKind,
    name: &str,
    bind_address: &str,
    bind_port: &str,
    target_host: &str,
    target_port: &str,
    others: &[PortForward],
) -> Result<(u16, u16), String> {
    if name.is_empty() {
        return Err(tr("Give the forward a name.").to_string());
    }

    let bind_port: u16 = bind_port
        .parse()
        .map_err(|_| tr("The listen port must be a number from 1 to 65535.").to_string())?;
    // 0 asks the server to pick a port, which only makes sense for -R: a local
    // listener nobody knows the port of is useless.
    if bind_port == 0 && kind != ForwardKind::Remote {
        return Err(tr("The listen port must be a number from 1 to 65535.").to_string());
    }

    let target_port = match kind {
        // Every SOCKS5 client names its own target, so there is nothing here.
        ForwardKind::Dynamic => 0,
        _ => {
            if target_host.is_empty() {
                return Err(tr("Enter the host and port to forward to.").to_string());
            }
            match target_port.parse::<u16>() {
                Ok(port) if port > 0 => port,
                _ => {
                    return Err(tr("The target port must be a number from 1 to 65535.").to_string())
                }
            }
        }
    };

    // A -R forward listens on the server; the other two listen here, so only
    // forwards on the same side can collide.
    let is_local_side = kind != ForwardKind::Remote;
    let clash = bind_port != 0
        && others.iter().any(|other| {
            (other.kind != ForwardKind::Remote) == is_local_side
                && other.bind_address == bind_address
                && other.bind_port == bind_port
        });
    if clash {
        return Err(trf!(
            "Another forward already listens on {bind_address}:{bind_port}.",
            bind_address = bind_address,
            bind_port = bind_port
        ));
    }

    Ok((bind_port, target_port))
}

/// The labels `ForwardKind` has in flint-core, listed for the translation.
const _: [&str; 2] = [key!("Local"), key!("Remote")];

/// Small neutral pill showing a forward's direction. Mirrors the settings
/// screen's proxy pill.
fn forward_kind_pill(kind: ForwardKind, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .flex_none()
        .h(rems_from_px(16.))
        .px(rems_from_px(5.))
        .flex()
        .items_center()
        .rounded(rems_from_px(3.))
        .bg(crate::theme::element())
        .border_1()
        .border_color(theme.title_bar_border)
        .text_size(rems_from_px(11.))
        .text_color(theme.foreground)
        .child(tr(kind.display_label()))
}

/// What the proxy field offers. `by_rule` is what "Default" gives the host now.
pub(crate) fn proxy_choices(
    by_rule: Option<&ProxyDefSummary>,
    proxies: &[ProxyDefSummary],
) -> Vec<(ProxyChoice, String)> {
    let by_rule = by_rule.map_or(tr("direct"), |proxy| proxy.name.as_str());
    [
        (
            ProxyChoice::Default,
            trf!("Default ({by_rule})", by_rule = by_rule),
        ),
        (ProxyChoice::Direct, tr("Direct").to_string()),
    ]
    .into_iter()
    .chain(
        proxies
            .iter()
            .map(|proxy| (ProxyChoice::Use(proxy.id), proxy.name.clone())),
    )
    .collect()
}

/// One row of the jump-host picker. An imported host can carry an empty
/// label, so the address stands in for it rather than leaving a bare
/// separator with no name in front of it.
fn jump_option_label(candidate: &ServerEntrySummary) -> String {
    if candidate.label.is_empty() {
        return format!("{}:{}", candidate.host, candidate.port);
    }
    format!(
        "{} · {}:{}",
        candidate.label, candidate.host, candidate.port
    )
}

/// The port of an address `parse_host_field` cannot split because of it. A bare
/// IPv6 address has no port.
fn bad_address_port(address: &str) -> Option<&str> {
    if parse_host_field(address).is_some() {
        return None;
    }
    let host = address.rsplit_once('@').map_or(address, |(_, host)| host);
    let port = match host.strip_prefix('[') {
        Some(bracketed) => bracketed.split_once("]:")?.1,
        None => host.split_once(':')?.1,
    };
    (!port.contains(':') && !port.parse::<u16>().is_ok_and(|port| port > 0)).then_some(port)
}

/// Remove every whitespace character (spaces, tabs, and stray \r / \n from
/// pasted text). Used for fields that can never contain whitespace.
fn strip_whitespace(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The user name more than half of the saved hosts sign in with.
fn usual_user(entries: &[ServerEntrySummary]) -> Option<String> {
    entries
        .iter()
        .map(|entry| &entry.username)
        .find(|user| {
            let count = entries.iter().filter(|e| e.username == **user).count();
            !user.is_empty() && count * 2 > entries.len()
        })
        .cloned()
}

fn field_label(text: &'static str) -> impl IntoElement {
    div()
        .text_size(rems_from_px(12.))
        .text_color(crate::theme::muted_gray())
        .child(text)
}

const COMMAND_OPTION: &str = key!("Command for this host");

/// A field with its label above it.
fn labeled(label: &'static str, field: impl IntoElement) -> gpui::Div {
    v_flex()
        .gap(rems_from_px(6.))
        .child(field_label(label))
        .child(field)
}

/// Title of a view that takes the form's place, after its Back button.
fn sub_view_title(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .text_size(rems_from_px(15.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(cx.theme().foreground)
        .child(text)
}

/// Kept beside the form: until it is saved, the host still signs in the old way.
fn export_key_button(host: Uuid, key: Uuid, cx: &mut Context<ServerFormView>) -> Button {
    Button::new("export-key-to-host")
        .ghost()
        .small()
        .h(controls::button_height())
        .icon(Icon::empty().path("icons/key-round.svg"))
        .child(tr("Export to this host"))
        .tooltip(tr(
            "Sign in with the host's saved login and add this key to ~/.ssh/authorized_keys",
        ))
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(FormEvent::ExportKeyToHost { host, key });
        }))
}

/// A small uppercase heading over one group of fields, as in the inspector.
fn section_label(text: &'static str, is_first: bool) -> gpui::Div {
    div()
        .mt(rems_from_px(if is_first { 0. } else { 22. }))
        .mb(rems_from_px(8.))
        .h(rems_from_px(20.))
        .flex()
        .items_center()
        .text_size(rems_from_px(12.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(crate::theme::muted_gray())
        .child(text)
}

/// The filled box around a text field: a hairline, the accent once focused,
/// the danger colour while its value is wrong.
fn field_box(is_focused: bool, is_error: bool, cx: &App) -> gpui::Div {
    let border = if is_error {
        cx.theme().danger
    } else if is_focused {
        crate::theme::accent()
    } else {
        crate::theme::field_border()
    };
    h_flex()
        .min_h(rems_from_px(30.))
        .px(rems_from_px(9.))
        .items_center()
        .rounded(rems_from_px(crate::theme::control_radius()))
        .bg(crate::theme::field())
        .border(rems_from_px(crate::theme::border_width().max(1.)))
        .border_color(border)
        .text_size(rems_from_px(13.))
}

/// A text button with no fill until hovered; greyed and inert when `is_enabled` is false.
fn quiet_button(
    id: &'static str,
    label: &'static str,
    is_enabled: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let fg = cx.theme().foreground;
    h_flex()
        .id(id)
        .flex_none()
        .h(rems_from_px(28.))
        .px(rems_from_px(8.))
        .items_center()
        .rounded(rems_from_px(crate::theme::row_radius()))
        .text_size(rems_from_px(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(crate::theme::muted_gray())
        .map(|button| {
            if is_enabled {
                button
                    .tab_stop_ring()
                    .cursor_pointer()
                    .hover(move |s| s.bg(crate::theme::element_hover()).text_color(fg))
                    .active(|s| s.bg(crate::theme::element_active()))
            } else {
                button.opacity(0.4)
            }
        })
        .child(label)
}

/// A row of options of which one is chosen, drawn as one segmented control.
fn segmented<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: &[(T, &'static str)],
    selected: T,
    cx: &Context<ServerFormView>,
    on_pick: impl Fn(&mut ServerFormView, T, &mut Context<ServerFormView>) + Clone + 'static,
) -> impl IntoElement {
    let fg = cx.theme().foreground;
    h_flex()
        .w_full()
        .h(rems_from_px(30.))
        .p(rems_from_px(2.))
        .gap(rems_from_px(2.))
        .rounded(rems_from_px(crate::theme::control_radius() + 1.))
        .bg(crate::theme::field())
        .children(options.iter().enumerate().map(|(ix, &(value, label))| {
            let is_selected = value == selected;
            let on_pick = on_pick.clone();
            div()
                .id((id, ix))
                // A tab stop: Enter or Space on it picks it, like a radio.
                .focusable()
                .tab_stop(true)
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(rems_from_px(5.))
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(|s| s.border_color(crate::theme::accent()))
                .text_size(rems_from_px(12.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .cursor_pointer()
                .when(is_selected, |el| {
                    el.bg(crate::theme::element()).text_color(fg)
                })
                .when(!is_selected, |el| {
                    el.text_color(crate::theme::text_dim())
                        .hover(move |s| s.text_color(fg))
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| on_pick(this, value, cx)))
        }))
}

/// How many characters one edit put in, going from `before` to `after`.
/// Typing gives 0 or 1; a paste gives more, also when it replaced a selection.
fn inserted_char_count(before: &str, after: &str) -> usize {
    let before: Vec<char> = before.chars().collect();
    let after: Vec<char> = after.chars().collect();
    let shorter = before.len().min(after.len());
    let prefix = before
        .iter()
        .zip(&after)
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = before
        .iter()
        .rev()
        .zip(after.iter().rev())
        .take(shorter - prefix)
        .take_while(|(a, b)| a == b)
        .count();
    after.len() - prefix - suffix
}

/// Private keys are a few kilobytes. The cap keeps a file picked by mistake
/// (a disk image) from being read into memory on the UI thread.
const MAX_KEY_FILE_BYTES: u64 = 1024 * 1024;

pub(crate) fn read_key_file(path: &Path) -> Result<String, String> {
    let size = std::fs::metadata(path)
        .map_err(|e| trf!("Failed to read file: {e}", e = tr_error(&e)))?
        .len();
    if size > MAX_KEY_FILE_BYTES {
        return Err(tr("That file is too large to be a key.").to_string());
    }
    std::fs::read_to_string(path).map_err(|e| trf!("Failed to read file: {e}", e = tr_error(&e)))
}

/// Where a dropdown panel stacks: with gpui-component's own popups
/// (`POPUP_PRIORITY`), above dialogs and below tooltips.
const DROPDOWN_PRIORITY: usize = 100;

/// Hangs a suggestion list under its field, over the form, so it moves nothing.
/// The field's column must be `relative`.
fn suggestion_popup(list: gpui::Div) -> impl IntoElement {
    div()
        .absolute()
        .top_full()
        .left_0()
        .w_full()
        .pt(rems_from_px(4.))
        .child(deferred(list.occlude()).with_priority(DROPDOWN_PRIORITY))
}

/// A name from a newer version shows as it is.
fn encoding_label(name: &str) -> String {
    TEXT_ENCODINGS
        .iter()
        .find(|(encoding, _)| encoding.name() == name)
        .map_or(name, |(_, label)| label)
        .to_string()
}

/// A host that has it must show it, also to someone who hid the choice.
fn offers_old_encryption(preferences: &Preferences, has_it: bool) -> bool {
    preferences.is_old_servers_shown || has_it
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forward(kind: ForwardKind, bind_address: &str, bind_port: u16) -> PortForward {
        PortForward {
            id: Uuid::new_v4(),
            name: "existing".into(),
            kind,
            bind_address: bind_address.into(),
            bind_port,
            target_host: "127.0.0.1".into(),
            target_port: 3000,
            auto_start: false,
        }
    }

    #[test]
    fn old_encryption_is_offered_when_it_was_chosen_or_the_host_has_it() {
        let hidden = Preferences::default();
        let shown = Preferences {
            is_old_servers_shown: true,
            ..Preferences::default()
        };
        assert!(!offers_old_encryption(&hidden, false));
        assert!(offers_old_encryption(&hidden, true));
        assert!(offers_old_encryption(&shown, false));
    }

    #[test]
    fn an_encoding_shows_by_its_known_name_and_a_newer_one_as_stored() {
        assert_eq!(encoding_label("IBM866"), "CP866");
        assert_eq!(encoding_label("KOI9-X"), "KOI9-X");
    }

    #[test]
    fn a_changed_field_makes_the_form_differ_from_how_it_opened() {
        let values = || FormValues {
            texts: vec![Zeroizing::new("web-1".to_string())],
            auth_mode: AuthMode::Agent,
            key_id: None,
            jump_id: None,
            startup: Startup::None,
            forward_agent: false,
            forward_x11: false,
            is_tmux: false,
            is_legacy: false,
            text_encoding: None,
            color: None,
            proxy: ProxyChoice::Default,
            tag_names: Vec::new(),
            forwards: String::new(),
        };
        assert!(values() == values());
        let rerouted = FormValues {
            proxy: ProxyChoice::Direct,
            ..values()
        };
        assert!(rerouted != values());
        let renamed = FormValues {
            texts: vec![Zeroizing::new("web-2".to_string())],
            ..values()
        };
        assert!(renamed != values());
        let colored = FormValues {
            color: Some(0),
            ..values()
        };
        assert!(colored != values());
        let in_tmux = FormValues {
            is_tmux: true,
            ..values()
        };
        assert!(in_tmux != values());
        let old_server = FormValues {
            is_legacy: true,
            ..values()
        };
        assert!(old_server != values());
        let encoded = FormValues {
            text_encoding: Some("KOI8-R".into()),
            ..values()
        };
        assert!(encoded != values());
        let with_x11 = FormValues {
            forward_x11: true,
            ..values()
        };
        assert!(with_x11 != values());
        let mut rule = forward(ForwardKind::Local, "127.0.0.1", 8080);
        let before = FormValues {
            forwards: format!("{:?}", [&rule]),
            ..values()
        };
        rule.auto_start = true;
        let after = FormValues {
            forwards: format!("{:?}", [&rule]),
            ..values()
        };
        assert!(before != after);
    }

    #[test]
    fn the_default_proxy_choice_names_what_the_rule_gives() {
        use crate::vault::{ProxyKind, ProxyMode, ProxyRouting};
        let office = ProxyDefSummary {
            id: Uuid::new_v4(),
            name: "Office".into(),
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".into(),
            port: 1080,
            has_auth: false,
        };
        let (listed, other) = (Uuid::new_v4(), Uuid::new_v4());
        let proxies = [office];
        let default_label = |host, mode, default_proxy| {
            let routing = ProxyRouting {
                default_proxy,
                mode,
                server_set: vec![listed],
            };
            let by_rule = crate::ui::settings::rule_proxy(host, &routing, &proxies);
            proxy_choices(by_rule, &proxies)[0].1.clone()
        };
        let office = Some(proxies[0].id);
        let (via, direct) = ("Default (Office)", "Default (direct)");
        assert_eq!(default_label(other, ProxyMode::AllExcept, office), via);
        assert_eq!(default_label(listed, ProxyMode::AllExcept, office), direct);
        assert_eq!(
            default_label(other, ProxyMode::OnlySelected, office),
            direct
        );
        assert_eq!(default_label(listed, ProxyMode::OnlySelected, office), via);
        assert_eq!(default_label(other, ProxyMode::AllExcept, None), direct);

        // A removed proxy is not among the choices, so the field says so.
        let removed = ProxyChoice::Use(Uuid::new_v4());
        assert!(proxy_choices(None, &proxies)
            .iter()
            .all(|(choice, _)| *choice != removed));
    }

    #[test]
    fn a_new_host_starts_with_the_user_most_hosts_have() {
        let hosts = |users: &[&str]| -> Vec<ServerEntrySummary> {
            users
                .iter()
                .map(|user| ServerEntrySummary {
                    id: Uuid::new_v4(),
                    label: String::new(),
                    host: "h".to_string(),
                    port: 22,
                    username: user.to_string(),
                    os: None,
                    last_opened_at: None,
                    group_name: None,
                    tag_names: Vec::new(),
                    proxy: crate::vault::ProxyChoice::Default,
                    team_name: None,
                })
                .collect()
        };
        let usual = |users: &[&str]| usual_user(&hosts(users));
        assert_eq!(
            usual(&["root", "deploy", "deploy"]).as_deref(),
            Some("deploy")
        );
        assert_eq!(usual(&["root", "deploy"]), None);
        assert_eq!(usual(&["", "", "root"]), None);
        assert_eq!(usual(&[]), None);
    }

    fn validate(
        kind: ForwardKind,
        bind_port: &str,
        target_host: &str,
        target_port: &str,
    ) -> Result<(u16, u16), String> {
        validate_forward(
            kind,
            "db",
            "127.0.0.1",
            bind_port,
            target_host,
            target_port,
            &[],
        )
    }

    #[test]
    fn local_and_remote_forwards_need_a_target() {
        assert!(validate(ForwardKind::Local, "8080", "", "5432").is_err());
        assert!(validate(ForwardKind::Remote, "8080", "", "5432").is_err());
        assert!(validate(ForwardKind::Local, "8080", "db.internal", "").is_err());
        assert!(validate(ForwardKind::Local, "8080", "db.internal", "0").is_err());
        assert_eq!(
            validate(ForwardKind::Local, "8080", "db.internal", "5432"),
            Ok((8080, 5432))
        );
    }

    #[test]
    fn a_bad_port_in_the_address_is_found_and_ipv6_is_left_alone() {
        for (address, port) in [
            ("10.0.0.9:99999", "99999"),
            ("root@web:0", "0"),
            ("web:", ""),
            ("[::1]:99999", "99999"),
            ("ssh root@web:ssh", "ssh"),
        ] {
            assert_eq!(bad_address_port(address), Some(port), "{address}");
        }
        for (address, host, port) in [
            ("::1", "::1", None),
            ("fe80::1", "fe80::1", None),
            ("[::1]:22", "::1", Some(22)),
            ("[fe80::1]", "fe80::1", None),
            ("web:2222", "web", Some(2222)),
            ("web", "web", None),
        ] {
            assert_eq!(bad_address_port(address), None, "{address}");
            let target = parse_host_field(address);
            assert_eq!(target.as_ref().and_then(|t| t.port), port, "{address}");
            assert_eq!(target.map_or(address.to_string(), |t| t.host), host);
        }
    }

    #[test]
    fn typing_inserts_at_most_one_character() {
        assert_eq!(inserted_char_count("", "w"), 1);
        assert_eq!(inserted_char_count("web", "web:"), 1);
        assert_eq!(inserted_char_count("wb", "web"), 1);
        assert_eq!(inserted_char_count("web", "we"), 0);
        assert_eq!(inserted_char_count("web", "web"), 0);
        // One key over a selection.
        assert_eq!(inserted_char_count("web.example.com", "w"), 0);
        assert_eq!(inserted_char_count("aaa", "aaaa"), 1);
    }

    #[test]
    fn a_paste_inserts_more_than_one_character() {
        assert_eq!(inserted_char_count("", "deploy@web:2222"), 15);
        assert_eq!(inserted_char_count("old.example.com", "root@new"), 8);
        assert_eq!(inserted_char_count("web", "web:2222"), 5);
    }

    #[test]
    fn a_socks5_forward_needs_no_target() {
        assert_eq!(
            validate(ForwardKind::Dynamic, "1080", "", ""),
            Ok((1080, 0))
        );
    }

    #[test]
    fn the_listen_port_must_be_a_real_port() {
        assert!(validate(ForwardKind::Local, "65536", "db", "5432").is_err());
        assert!(validate(ForwardKind::Local, "eighty", "db", "5432").is_err());
        assert!(validate(ForwardKind::Local, "", "db", "5432").is_err());
        // 0 means "you pick one", which only a server can do.
        assert!(validate(ForwardKind::Local, "0", "db", "5432").is_err());
        assert_eq!(
            validate(ForwardKind::Remote, "0", "127.0.0.1", "3000"),
            Ok((0, 3000))
        );
    }

    #[test]
    fn a_key_file_over_the_size_cap_is_refused_without_reading_it() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("id_ed25519");
        std::fs::write(&small, "-----BEGIN OPENSSH PRIVATE KEY-----\n").unwrap();
        assert_eq!(
            read_key_file(&small).as_deref(),
            Ok("-----BEGIN OPENSSH PRIVATE KEY-----\n"),
        );

        let large = dir.path().join("disk.img");
        std::fs::File::create(&large)
            .unwrap()
            .set_len(MAX_KEY_FILE_BYTES + 1)
            .unwrap();
        assert_eq!(
            read_key_file(&large),
            Err("That file is too large to be a key.".to_string()),
        );
    }

    #[test]
    fn a_forward_needs_a_name() {
        let unnamed = validate_forward(ForwardKind::Dynamic, "", "127.0.0.1", "1080", "", "", &[]);
        assert!(unnamed.is_err());
    }

    #[test]
    fn two_forwards_cannot_listen_on_the_same_address_and_port() {
        let taken = [forward(ForwardKind::Local, "127.0.0.1", 8080)];
        let clash = validate_forward(
            ForwardKind::Dynamic,
            "socks",
            "127.0.0.1",
            "8080",
            "",
            "",
            &taken,
        );
        assert!(clash.is_err());

        // A different port, a different address, and the server side are all fine.
        let free_port = validate_forward(
            ForwardKind::Local,
            "other",
            "127.0.0.1",
            "8081",
            "db",
            "5432",
            &taken,
        );
        assert!(free_port.is_ok());
        let other_address = validate_forward(
            ForwardKind::Local,
            "other",
            "0.0.0.0",
            "8080",
            "db",
            "5432",
            &taken,
        );
        assert!(other_address.is_ok());
        let server_side = validate_forward(
            ForwardKind::Remote,
            "other",
            "127.0.0.1",
            "8080",
            "db",
            "5432",
            &taken,
        );
        assert!(server_side.is_ok());
    }

    #[test]
    fn the_bind_address_is_loopback_unless_the_user_asks_otherwise() {
        assert_eq!(bind_address_for(ForwardKind::Local, false), "127.0.0.1");
        assert_eq!(bind_address_for(ForwardKind::Dynamic, false), "127.0.0.1");
        // -R binds on the server, where loopback is spelled the OpenSSH way.
        assert_eq!(bind_address_for(ForwardKind::Remote, false), "localhost");
        assert_eq!(bind_address_for(ForwardKind::Local, true), "0.0.0.0");
        assert_eq!(bind_address_for(ForwardKind::Remote, true), "0.0.0.0");
        for kind in [
            ForwardKind::Local,
            ForwardKind::Remote,
            ForwardKind::Dynamic,
        ] {
            assert!(is_loopback_bind(bind_address_for(kind, false)));
            assert!(!is_loopback_bind(bind_address_for(kind, true)));
        }
    }
}
