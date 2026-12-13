use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{
    actions, div, px, App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    Hsla, KeyBinding, SharedString, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    dialog::{DialogAction, DialogFooter, DialogHeader, DialogTitle},
    h_flex,
    input::{InputEvent, InputState, Textarea, TextareaState},
    searchable_list::SearchableVec,
    select::{Select, SelectEvent, SelectState},
    slider::{Slider, SliderEvent, SliderState},
    v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _,
};
use uuid::Uuid;

use crate::preferences::{
    HostSubtitle, Pane, PanelSection, Preferences, TerminalFont, TerminalScheme, ThemePreference,
    UpdateChecks, DEFAULT_EDITOR_COMMAND, DEFAULT_TERMINAL_FONT_SIZE, DEFAULT_UI_FONT_SIZE,
    MAX_PANE_TRANSPARENCY, RECENT_HOSTS_LIMITS,
};
use crate::ui::server_form::read_key_file;
use crate::ui::sync_service::SyncService;
use crate::ui::terminal_palette::TerminalColors;
use crate::ui::update_service::UpdateService;
use crate::ui::{dialog_chrome, VaultState};
use crate::ui::{rems_from_px, scaled_px};
use crate::vault::{
    ProxyAuth, ProxyChoice, ProxyDefSummary, ProxyKind, ProxyMode, ProxyRouting,
    ServerEntrySummary, Snippet, SnippetBody, SshKey, SshKeySummary, VaultError,
};

use super::shortcuts_pane::ShortcutsPane;
use super::sync_pane::SyncPane;
use super::teams_pane::{OpenSync, TeamsPane};
use super::vault_pane::{VaultPane, VaultPaneEvent};
use super::SettingsSection;
use crate::ui::controls::{
    self, group, page_title, row, Choice, ListSelect, SelectChoice, SelectList,
};

actions!(settings, [CloseSettings]);

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", CloseSettings, Some("Settings"))]);
    list_terminal_fonts(cx);
}

/// The fonts this machine has. `None` until the list is ready.
struct InstalledTerminalFonts(Option<InstalledFonts>);

struct InstalledFonts {
    /// Every family, sorted, for the interface font.
    all: Vec<String>,
    /// The monospaced ones out of the terminal's list. The data font offers
    /// `all`: telling a monospaced family apart needs every face loaded.
    monospaced: Vec<TerminalFont>,
}

impl gpui::Global for InstalledTerminalFonts {}

/// Listing the system fonts takes tens of milliseconds, too long to do on
/// the UI thread when Settings opens. It runs once, in the background.
fn list_terminal_fonts(cx: &mut App) {
    cx.set_global(InstalledTerminalFonts(None));
    let text_system = cx.text_system().clone();
    cx.spawn(async move |cx| {
        let fonts = cx
            .background_executor()
            .spawn(async move {
                let mut all = text_system.all_font_names();
                let monospaced = TerminalFont::available(&all);
                all.retain(|name| !name.starts_with('.'));
                all.sort();
                all.dedup();
                InstalledFonts { all, monospaced }
            })
            .await;
        cx.update(|cx| cx.set_global(InstalledTerminalFonts(Some(fonts))));
    })
    .detach();
}

pub enum SettingsViewEvent {
    Close,
    /// The page in front changed; the sidebar marks its row.
    SectionShown(SettingsSection),
    LockRequested,
    RunSnippet(Uuid),
    /// Put this key's public half into `authorized_keys` on a host the user picks.
    AddKeyToHost(Uuid),
    /// Show the dialog of the newer build.
    ViewUpdate,
}

#[derive(Clone, Copy, PartialEq)]
enum PemSource {
    File,
    Paste,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SnippetEditMode {
    View,
    Edit,
}

#[derive(Clone, Copy)]
enum SettingsMode {
    Vault,
    Sync,
    Teams,
    Appearance,
    Terminal,
    Shortcuts,
    KeysList,
    AddKey,
    SnippetsList,
    ProxyList,
    ProxyEditor,
    About,
}

/// Whether the proxy editor is creating a new profile or editing an existing one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProxyEditorMode {
    Add,
    Edit(Uuid),
}

pub struct SettingsView {
    focus_handle: FocusHandle,
    vault_state: Entity<VaultState>,
    active_section: SettingsSection,
    mode: SettingsMode,
    // keys list and detail
    selected_key_id: Option<Uuid>,
    key_search: Entity<InputState>,
    // add key form
    add_name: Entity<InputState>,
    add_pem_source: PemSource,
    add_file_path: Option<PathBuf>,
    add_paste: Entity<TextareaState>,
    add_passphrase: Entity<InputState>,
    /// The chosen or pasted key is encrypted, so the passphrase field is
    /// shown and required.
    add_encrypted: bool,
    add_error: Option<String>,
    // snippet editor
    editing_snippet_id: Option<Uuid>,
    edit_name: Entity<InputState>,
    edit_description: Entity<InputState>,
    edit_content: Entity<TextareaState>,
    edit_error: Option<String>,
    // snippets list and detail
    selected_snippet_id: Option<Uuid>,
    /// True while the user is writing a snippet that is not in the vault yet.
    /// Never true together with a selected snippet.
    creating_snippet: bool,
    snippet_search: Entity<InputState>,
    snippet_view_mode: SnippetEditMode,
    // proxy editor
    proxy_editor_mode: ProxyEditorMode,
    proxy_kind: ProxyKind,
    proxy_name: Entity<InputState>,
    proxy_host: Entity<InputState>,
    proxy_port: Entity<InputState>,
    proxy_user: Entity<InputState>,
    proxy_pass: Entity<InputState>,
    proxy_error: Option<String>,
    editor_command: Entity<InputState>,
    vault_pane: Entity<VaultPane>,
    sync_pane: Entity<SyncPane>,
    teams_pane: Entity<TeamsPane>,
    shortcuts_pane: Entity<ShortcutsPane>,
    /// The one dropdown menu that is open.
    open_dropdown: Option<SharedString>,
    /// The menu an outside click closed last, and when; see `dropdown`.
    dropdown_dismissed: Option<(SharedString, std::time::Instant)>,
    ui_font_select: ListSelect,
    data_font_select: ListSelect,
    /// One slider per pane under "Adjust panes separately".
    pane_sliders: Vec<(Pane, Entity<SliderState>)>,
    is_pane_translucency_open: bool,
}

const PANES: [(Pane, &str); 4] = [
    (Pane::Sidebar, "Sidebar"),
    (Pane::Content, "Content"),
    (Pane::SidePanel, "Side panel"),
    (Pane::Terminal, "Terminal"),
];

impl EventEmitter<SettingsViewEvent> for SettingsView {}

impl Focusable for SettingsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SettingsView {
    pub fn new(
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&vault_state, |_, _, cx| cx.notify()).detach();
        cx.observe_global::<InstalledTerminalFonts>(|_, cx| cx.notify())
            .detach();
        // Most controls write a preference and leave the redraw to this.
        cx.observe_global::<Preferences>(|_, cx| cx.notify())
            .detach();
        // The About page shows how the last update check ended.
        cx.observe(&UpdateService::global(cx), |_, _, cx| cx.notify())
            .detach();

        let add_paste = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(6)
                .placeholder("-----BEGIN OPENSSH PRIVATE KEY-----")
        });
        // Pasting an encrypted key should reveal the passphrase field at once.
        cx.subscribe(&add_paste, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.add_pem_source == PemSource::Paste {
                this.refresh_add_encrypted(cx);
                cx.notify();
            }
        })
        .detach();

        let edit_content = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(12)
                .placeholder("echo 'hello from snippet'")
        });

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let key_search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter keys"));

        let snippet_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter snippets"));

        let editor_command = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(DEFAULT_EDITOR_COMMAND)
                .default_value(Preferences::editor_command(cx))
        });
        cx.subscribe(&editor_command, |_, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let command = input.read(cx).value().trim().to_string();
                Preferences::update(cx, |prefs| prefs.editor_command = command);
                cx.notify();
            }
        })
        .detach();

        let sync_pane = cx.new(|cx| SyncPane::new(vault_state.clone(), window, cx));
        let teams_pane = cx.new(|cx| TeamsPane::new(vault_state.clone(), window, cx));
        cx.subscribe(&teams_pane, |this, _, _: &OpenSync, cx| {
            this.show_section(SettingsSection::Sync, cx);
        })
        .detach();
        let vault_pane = cx.new(|cx| VaultPane::new(vault_state.clone(), window, cx));
        let shortcuts_pane = cx.new(|cx| ShortcutsPane::new(window, cx));
        cx.subscribe(
            &vault_pane,
            |_, _, event: &VaultPaneEvent, cx| match event {
                VaultPaneEvent::LockRequested => cx.emit(SettingsViewEvent::LockRequested),
            },
        )
        .detach();

        let ui_font_select = font_select_state(window, cx, |family, cx| {
            Preferences::update(cx, |prefs| prefs.ui_font_family = family);
            crate::theme::apply_fonts(cx);
            crate::theme::apply_ui_scale(cx);
        });
        let data_font_select = font_select_state(window, cx, |family, cx| {
            Preferences::update(cx, |prefs| prefs.mono_font_family = family);
            crate::theme::apply_fonts(cx);
            cx.refresh_windows();
        });

        let pane_sliders = PANES
            .iter()
            .map(|(pane, _)| (*pane, pane_slider(*pane, cx)))
            .collect();

        Self {
            focus_handle,
            vault_state,
            active_section: SettingsSection::Vault,
            mode: SettingsMode::Vault,
            selected_key_id: None,
            key_search,
            add_name: cx.new(|cx| InputState::new(window, cx).placeholder("e.g. Production key")),
            add_pem_source: PemSource::File,
            add_file_path: None,
            add_paste,
            add_passphrase: cx.new(|cx| InputState::new(window, cx).masked(true)),
            add_encrypted: false,
            add_error: None,
            editing_snippet_id: None,
            edit_name: cx.new(|cx| InputState::new(window, cx).placeholder("e.g. Restart nginx")),
            edit_description: cx
                .new(|cx| InputState::new(window, cx).placeholder("Optional one-line description")),
            edit_content,
            edit_error: None,
            selected_snippet_id: None,
            creating_snippet: false,
            snippet_search,
            snippet_view_mode: SnippetEditMode::View,
            proxy_editor_mode: ProxyEditorMode::Add,
            proxy_kind: ProxyKind::Socks5,
            proxy_name: cx.new(|cx| InputState::new(window, cx).placeholder("e.g. Office SOCKS")),
            proxy_host: cx.new(|cx| InputState::new(window, cx).placeholder("127.0.0.1")),
            proxy_port: cx.new(|cx| InputState::new(window, cx).placeholder("1080")),
            proxy_user: cx.new(|cx| InputState::new(window, cx)),
            proxy_pass: cx.new(|cx| InputState::new(window, cx).masked(true)),
            proxy_error: None,
            editor_command,
            vault_pane,
            sync_pane,
            teams_pane,
            shortcuts_pane,
            open_dropdown: None,
            dropdown_dismissed: None,
            ui_font_select,
            data_font_select,
            pane_sliders,
            is_pane_translucency_open: false,
        }
    }

    pub fn active_section(&self) -> SettingsSection {
        self.active_section
    }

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
    fn refresh_add_encrypted(&mut self, cx: &Context<Self>) {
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
            self.add_error = Some("Name is required.".to_string());
            cx.notify();
            return;
        }

        let pem = match self.add_pem_source {
            PemSource::File => {
                let Some(ref path) = self.add_file_path else {
                    self.add_error = Some("Choose a key file first.".to_string());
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
                    self.add_error = Some("Paste the PEM key content.".to_string());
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
                self.add_error = Some("This key is encrypted. Enter its passphrase.".to_string());
                cx.notify();
                return;
            }
            Some(crate::ssh::KeyIssue::WrongPassphrase) => {
                self.add_error = Some("Wrong passphrase for this key.".to_string());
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
                self.add_error = Some(format!("Invalid key: {msg}"));
            }
            Some(Err(e)) => {
                tracing::error!(?e, "failed to add key");
                self.add_error = Some(format!("Could not save the key: {e}"));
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
            format!("Delete key \"{}\"? This cannot be undone.", key_name)
        } else {
            let names: Vec<_> = usage.iter().map(|user| user.label.as_str()).collect();
            let is_single = usage.len() == 1;
            format!(
                "Key \"{}\" is used by {} host{}: {}.\n\
                 {}\n\
                 Delete anyway?",
                key_name,
                usage.len(),
                if is_single { "" } else { "s" },
                names.join(", "),
                if is_single {
                    "That host won't connect until it gets another key."
                } else {
                    "Those hosts won't connect until they get another key."
                }
            )
        };

        let weak = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (w2, m2) = (weak.clone(), msg.clone());
            dialog_chrome(dialog).w(scaled_px(px(380.), cx)).child(
                v_flex()
                    .p(rems_from_px(12.))
                    .gap(rems_from_px(8.))
                    .child(DialogHeader::new().child(DialogTitle::new().child("Delete key")))
                    .child(div().text_sm().child(m2))
                    .child(
                        DialogFooter::new().child(
                            DialogAction::new().child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("del-cancel")
                                            .ghost()
                                            .child("Cancel")
                                            .on_click(|_, window, cx| window.close_dialog(cx)),
                                    )
                                    .child(
                                        Button::new("del-confirm")
                                            .danger()
                                            .child("Delete")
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
                    .child(DialogHeader::new().child(DialogTitle::new().child("Rename key")))
                    .child(controls::text_field(&ri2))
                    .child(
                        DialogFooter::new().child(
                            DialogAction::new().child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("rename-cancel")
                                            .ghost()
                                            .child("Cancel")
                                            .on_click(|_, window, cx| window.close_dialog(cx)),
                                    )
                                    .child(
                                        Button::new("rename-save")
                                            .primary()
                                            .child("Save")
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

    fn enter_add_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.proxy_editor_mode = ProxyEditorMode::Add;
        self.proxy_kind = ProxyKind::Socks5;
        for input in [
            &self.proxy_name,
            &self.proxy_host,
            &self.proxy_port,
            &self.proxy_user,
            &self.proxy_pass,
        ] {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.proxy_error = None;
        self.mode = SettingsMode::ProxyEditor;
        cx.notify();
    }

    fn enter_edit_proxy(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let data = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_proxy(id).ok())
            .map(|p| {
                (
                    p.name.clone(),
                    p.kind,
                    p.host.clone(),
                    p.port,
                    p.auth.clone(),
                )
            });
        let Some((name, kind, host, port, auth)) = data else {
            return;
        };
        self.proxy_editor_mode = ProxyEditorMode::Edit(id);
        self.proxy_kind = kind;
        self.proxy_name.update(cx, |s, cx| {
            s.set_value(SharedString::from(name), window, cx)
        });
        self.proxy_host.update(cx, |s, cx| {
            s.set_value(SharedString::from(host), window, cx)
        });
        self.proxy_port.update(cx, |s, cx| {
            s.set_value(SharedString::from(port.to_string()), window, cx)
        });
        let (user, pass) = auth.map(|a| (a.username, a.password)).unwrap_or_default();
        self.proxy_user.update(cx, |s, cx| {
            s.set_value(SharedString::from(user), window, cx)
        });
        self.proxy_pass.update(cx, |s, cx| {
            s.set_value(SharedString::from(pass), window, cx)
        });
        self.proxy_error = None;
        self.mode = SettingsMode::ProxyEditor;
        cx.notify();
    }

    fn save_proxy(&mut self, cx: &mut Context<Self>) {
        let name = self.proxy_name.read(cx).value().trim().to_string();
        let host = self.proxy_host.read(cx).value().trim().to_string();
        let host = crate::ssh_target::web_link_host(&host).unwrap_or(host);
        let port_str = self.proxy_port.read(cx).value().trim().to_string();
        let user = self.proxy_user.read(cx).value().to_string();
        let pass = self.proxy_pass.read(cx).value().to_string();

        if name.is_empty() {
            self.proxy_error = Some("Name is required.".to_string());
            cx.notify();
            return;
        }
        if host.is_empty() {
            self.proxy_error = Some("Host is required.".to_string());
            cx.notify();
            return;
        }
        let port: u16 = match port_str.parse() {
            Ok(p) if p >= 1 => p,
            _ => {
                self.proxy_error = Some("Port must be a number between 1 and 65535.".to_string());
                cx.notify();
                return;
            }
        };
        let auth = if user.is_empty() && pass.is_empty() {
            None
        } else {
            Some(ProxyAuth {
                username: user,
                password: pass,
            })
        };
        let kind = self.proxy_kind;
        let mode = self.proxy_editor_mode;

        let result = self.vault_state.update(cx, |vs, _| {
            vs.manager_mut().map(|vm| match mode {
                ProxyEditorMode::Add => vm.add_proxy(name, kind, host, port, auth).map(|_| ()),
                ProxyEditorMode::Edit(id) => vm.update_proxy(id, name, kind, host, port, auth),
            })
        });
        match result {
            Some(Ok(())) => {
                self.mode = SettingsMode::ProxyList;
                self.proxy_error = None;
            }
            Some(Err(e)) => self.proxy_error = Some(format!("Failed to save: {e}")),
            None => self.proxy_error = Some("Vault is locked.".to_string()),
        }
        cx.notify();
    }

    fn confirm_delete_proxy(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_proxy(id).ok())
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let msg = format!(
            "Delete proxy \"{name}\"? Hosts routed through it will fall back to a direct \
             connection. This cannot be undone."
        );
        let weak = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (w2, m2) = (weak.clone(), msg.clone());
            dialog_chrome(dialog).w(scaled_px(px(380.), cx)).child(
                v_flex()
                    .p(rems_from_px(12.))
                    .gap(rems_from_px(8.))
                    .child(DialogHeader::new().child(DialogTitle::new().child("Delete proxy")))
                    .child(div().text_sm().child(m2))
                    .child(
                        DialogFooter::new().child(
                            DialogAction::new().child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("proxy-del-cancel")
                                            .ghost()
                                            .child("Cancel")
                                            .on_click(|_, window, cx| window.close_dialog(cx)),
                                    )
                                    .child(
                                        Button::new("proxy-del-confirm")
                                            .danger()
                                            .child("Delete")
                                            .on_click(move |_, window, cx| {
                                                w2.update(cx, |this, cx| {
                                                    let result =
                                                        this.vault_state.update(cx, |vs, _| {
                                                            vs.manager_mut()
                                                                .map(|vm| vm.delete_proxy(id))
                                                        });
                                                    if let Some(Err(e)) = result {
                                                        tracing::error!(
                                                            ?e,
                                                            "failed to delete proxy"
                                                        );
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

    /// Read the current routing, apply `f`, and persist it.
    fn update_routing(&mut self, f: impl FnOnce(&mut ProxyRouting), cx: &mut Context<Self>) {
        let Some(mut routing) = self
            .vault_state
            .read(cx)
            .manager()
            .map(|vm| vm.proxy_routing().clone())
        else {
            return;
        };
        f(&mut routing);
        let result = self.vault_state.update(cx, |vs, _| {
            vs.manager_mut().map(|vm| vm.set_proxy_routing(routing))
        });
        if let Some(Err(e)) = result {
            tracing::error!(?e, "failed to save proxy routing");
        }
        cx.notify();
    }

    fn set_server_proxy_choice(&mut self, id: Uuid, choice: ProxyChoice, cx: &mut Context<Self>) {
        let result = self.vault_state.update(cx, |vs, _| {
            vs.manager_mut()
                .map(|vm| vm.set_entry_proxy_choice(id, choice))
        });
        if let Some(Err(e)) = result {
            tracing::error!(?e, ?id, "failed to save the proxy choice of a host");
        }
        cx.notify();
    }

    fn render_proxy(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let (proxies, routing, mut servers) = {
            let vs = self.vault_state.read(cx);
            match vs.manager() {
                Some(vm) => (
                    vm.list_proxies(),
                    vm.proxy_routing().clone(),
                    vm.list_entries().unwrap_or_default(),
                ),
                None => (Vec::new(), ProxyRouting::default(), Vec::new()),
            }
        };
        servers.sort_by_key(|a| a.label.to_lowercase());

        let header = controls::title_row(list_title("Proxies", proxies.len())).child(
            controls::primary_button("add-proxy-btn", "Add proxy")
                .icon(IconName::Plus)
                .on_click(cx.listener(|this, _, window, cx| this.enter_add_proxy(window, cx))),
        );

        let profile_rows: gpui::AnyElement = if proxies.is_empty() {
            controls::list_empty("No proxies yet. Add one to route hosts through it.")
                .mt(rems_from_px(20.))
                .into_any_element()
        } else {
            let count = proxies.len();
            let rows = proxies
                .iter()
                .enumerate()
                .map(|(ix, proxy)| {
                    self.render_proxy_row(ix, count, proxy, cx)
                        .into_any_element()
                })
                .collect();
            group("", rows).into_any_element()
        };

        // Routing controls only make sense once a proxy exists.
        let routing_section = (!proxies.is_empty())
            .then(|| self.render_proxy_routing(&proxies, &routing, &servers, cx));

        controls::page(
            "proxy-page",
            header,
            v_flex().child(profile_rows).children(routing_section),
        )
    }

    fn render_proxy_row(
        &self,
        ix: usize,
        count: usize,
        proxy: &ProxyDefSummary,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = proxy.id;
        let address = format!(
            "{} \u{b7} {}:{}{}",
            proxy.kind.display_label(),
            proxy.host,
            proxy.port,
            if proxy.has_auth { " \u{b7} auth" } else { "" }
        );
        let edit = controls::icon_button(
            SharedString::from(format!("proxy-edit-{id}")),
            Icon::empty().path("icons/pen-line.svg"),
            false,
            cx,
        )
        .on_click(cx.listener(move |this, _, window, cx| this.enter_edit_proxy(id, window, cx)));
        let delete = controls::icon_button(
            SharedString::from(format!("proxy-del-{id}")),
            Icon::empty().path("icons/trash.svg"),
            true,
            cx,
        )
        .on_click(
            cx.listener(move |this, _, window, cx| this.confirm_delete_proxy(id, window, cx)),
        );
        controls::list_row(("proxy-row", ix), ix == 0, ix + 1 == count, false)
            .child(controls::list_name(proxy.name.clone()))
            .child(controls::list_mono(address))
            .child(controls::row_actions(false).child(edit).child(delete))
    }

    fn render_proxy_routing(
        &self,
        proxies: &[ProxyDefSummary],
        routing: &ProxyRouting,
        servers: &[ServerEntrySummary],
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let default_choices = std::iter::once(Choice::new(
            "None",
            routing.default_proxy.is_none(),
            self.routing_setter(|r| r.default_proxy = None, cx),
        ))
        .chain(proxies.iter().map(|p| {
            let pid = p.id;
            Choice::new(
                p.name.clone(),
                routing.default_proxy == Some(pid),
                self.routing_setter(move |r| r.default_proxy = Some(pid), cx),
            )
        }))
        .collect();

        let view = cx.entity().downgrade();
        let mode_control = controls::segmented(
            "proxy-mode",
            vec![
                (ProxyMode::AllExcept, "All hosts except selected".into()),
                (ProxyMode::OnlySelected, "Selected hosts only".into()),
            ],
            Some(routing.mode),
            move |mode, _, cx| {
                view.update(cx, |this, cx| this.update_routing(|r| r.mode = mode, cx))
                    .ok();
            },
        );

        let server_rows: gpui::AnyElement = if servers.is_empty() {
            controls::list_empty("No hosts saved yet").into_any_element()
        } else {
            let count = servers.len();
            controls::group_body(
                servers
                    .iter()
                    .enumerate()
                    .map(|(ix, server)| {
                        self.render_proxy_host_row(ix, count, server, proxies, routing, cx)
                            .into_any_element()
                    })
                    .collect(),
            )
            .into_any_element()
        };

        v_flex()
            .child(group(
                "Routing",
                vec![
                    row(
                        "Default proxy",
                        None,
                        self.dropdown("proxy-default", default_choices, cx),
                    )
                    .into_any_element(),
                    row("Use the default proxy for", None, mode_control).into_any_element(),
                ],
            ))
            .child(
                controls::group_label(format!("Hosts \u{b7} {}", servers.len()))
                    .mt(rems_from_px(20.)),
            )
            .child(server_rows)
            .into_any_element()
    }

    fn render_proxy_host_row(
        &self,
        ix: usize,
        count: usize,
        server: &ServerEntrySummary,
        proxies: &[ProxyDefSummary],
        routing: &ProxyRouting,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = server.id;
        let choice = server.proxy;
        let in_set = routing.server_set.contains(&id);
        let is_rule = choice == ProxyChoice::Default;

        // Effective proxy after the override + global rule.
        let effective: Option<&ProxyDefSummary> = match choice {
            ProxyChoice::Direct => None,
            ProxyChoice::Use(pid) => proxies.iter().find(|p| p.id == pid),
            ProxyChoice::Default => {
                let applies = match routing.mode {
                    ProxyMode::AllExcept => !in_set,
                    ProxyMode::OnlySelected => in_set,
                };
                routing
                    .default_proxy
                    .filter(|_| applies)
                    .and_then(|pid| proxies.iter().find(|p| p.id == pid))
            }
        };
        let badge_text = match effective {
            Some(p) => format!("via {}", p.name),
            None => "direct".to_string(),
        };

        // The checkbox only matters while the row follows the rule: an
        // override wins over it.
        let checkbox = controls::checkbox(("srv-chk", ix), in_set, !is_rule).on_click(cx.listener(
            move |this, _, _, cx| {
                if !is_rule {
                    return;
                }
                this.update_routing(
                    move |r| {
                        if let Some(pos) = r.server_set.iter().position(|x| *x == id) {
                            r.server_set.remove(pos);
                        } else {
                            r.server_set.push(id);
                        }
                    },
                    cx,
                )
            },
        ));

        let override_choices = [
            ("Rule", ProxyChoice::Default),
            ("Direct", ProxyChoice::Direct),
        ]
        .into_iter()
        .map(|(label, value)| (SharedString::from(label), value))
        .chain(
            proxies
                .iter()
                .map(|p| (p.name.clone().into(), ProxyChoice::Use(p.id))),
        )
        .map(|(label, value)| {
            let view = cx.entity().downgrade();
            Choice::new(label, choice == value, move |_, cx| {
                view.update(cx, |this, cx| this.set_server_proxy_choice(id, value, cx))
                    .ok();
            })
        })
        .collect();

        // A host without a name goes by its address.
        let name = if server.label.is_empty() {
            server.host.clone()
        } else {
            server.label.clone()
        };
        controls::list_row(("srv-row", ix), ix == 0, ix + 1 == count, false)
            .child(checkbox)
            .child(controls::list_name(name))
            .child(controls::list_mono(format!(
                "{}@{}",
                server.username, server.host
            )))
            .when(is_rule, |el| el.child(controls::list_meta(badge_text)))
            .child(self.dropdown(format!("proxy-override-{id}"), override_choices, cx))
    }

    /// A dropdown action that changes the proxy routing.
    fn routing_setter(
        &self,
        change: impl Fn(&mut ProxyRouting) + 'static,
        cx: &mut Context<Self>,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let view = cx.entity().downgrade();
        let change = std::rc::Rc::new(change);
        move |_, cx| {
            let change = change.clone();
            view.update(cx, |this, cx| this.update_routing(move |r| change(r), cx))
                .ok();
        }
    }

    fn render_proxy_editor(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.proxy_editor_mode {
            ProxyEditorMode::Add => "Add proxy",
            ProxyEditorMode::Edit(_) => "Edit proxy",
        };
        let view = cx.entity().downgrade();

        let fields = v_flex()
            .max_w(rems_from_px(420.))
            .gap(rems_from_px(8.))
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label("Name", cx))
                    .child(controls::text_field(&self.proxy_name)),
            )
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label("Type", cx))
                    .child(h_flex().child(controls::segmented(
                        "proxy-kind",
                        vec![
                            (ProxyKind::Socks5, "SOCKS5".into()),
                            (ProxyKind::Http, "HTTP".into()),
                        ],
                        Some(self.proxy_kind),
                        move |kind, _, cx| {
                            view.update(cx, |this, cx| {
                                this.proxy_kind = kind;
                                cx.notify();
                            })
                            .ok();
                        },
                    ))),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap(rems_from_px(6.))
                            .child(field_label("Host", cx))
                            .child(controls::text_field(&self.proxy_host)),
                    )
                    .child(
                        v_flex()
                            .w(rems_from_px(110.))
                            .gap(rems_from_px(6.))
                            .child(field_label("Port", cx))
                            .child(controls::text_field(&self.proxy_port)),
                    ),
            )
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label("Username (optional)", cx))
                    .child(controls::text_field(&self.proxy_user)),
            )
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label("Password (optional)", cx))
                    .child(controls::text_field(&self.proxy_pass).mask_toggle()),
            )
            .children(
                self.proxy_error
                    .as_ref()
                    .map(|msg| controls::error_text(msg.clone(), cx)),
            );
        let footer = controls::dialog_footer(
            controls::quiet_button("proxy-cancel", "Cancel").on_click(cx.listener(
                |this, _, _, cx| {
                    this.mode = SettingsMode::ProxyList;
                    this.proxy_error = None;
                    cx.notify();
                },
            )),
            controls::primary_button("proxy-save", "Save")
                .on_click(cx.listener(|this, _, _, cx| this.save_proxy(cx))),
        );

        let head = controls::title_row(
            h_flex()
                .gap(rems_from_px(8.))
                .items_center()
                .child(back_button(
                    "proxy-back",
                    cx.listener(|this, _, _, cx| {
                        this.mode = SettingsMode::ProxyList;
                        this.proxy_error = None;
                        cx.notify();
                    }),
                    cx,
                ))
                .child(page_title(title)),
        );
        controls::page(
            "proxy-editor",
            head,
            v_flex()
                .child(group("", vec![controls::block(fields).into_any_element()]))
                .child(footer.mt(rems_from_px(16.))),
        )
    }

    /// A dropdown whose open state this view keeps, at most one open at a time.
    fn dropdown(
        &self,
        id: impl Into<SharedString>,
        choices: Vec<Choice>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id: SharedString = id.into();
        let is_open = self.open_dropdown.as_ref() == Some(&id);
        let view = cx.entity().downgrade();
        let key = id.clone();
        controls::dropdown(id, is_open, choices, move |is_opening, _, cx| {
            let key = key.clone();
            view.update(cx, |this, cx| {
                // The click that dismissed the menu lands on its trigger next;
                // it must not open the menu again.
                let was_just_dismissed = this
                    .dropdown_dismissed
                    .as_ref()
                    .is_some_and(|(id, at)| *id == key && at.elapsed().as_millis() < 300);
                if is_opening && was_just_dismissed {
                    return;
                }
                if !is_opening && this.open_dropdown.as_ref() == Some(&key) {
                    this.dropdown_dismissed = Some((key.clone(), std::time::Instant::now()));
                }
                this.open_dropdown = is_opening.then_some(key);
                cx.notify();
            })
            .ok();
        })
    }

    fn render_appearance(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut theme_rows = vec![
            controls::block(render_theme_modes(cx)).into_any_element(),
            row("Dark theme", None, self.theme_dropdown(false, cx)).into_any_element(),
            row("Light theme", None, self.theme_dropdown(true, cx)).into_any_element(),
        ];
        theme_rows.push(render_theme_files(cx).into_any_element());

        v_flex()
            .child(group("Theme", theme_rows))
            .child(group("Window", self.render_window_rows(window, cx)))
            .child(group("Interface", self.render_interface_rows(window, cx)))
            .child(group("Sidebar", self.render_sidebar_options(cx)))
            .child(group("Server panel", render_panel_section_options(cx)))
    }

    fn render_window_rows(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let mut rows = Vec::new();
        if crate::theme::can_blur() {
            rows.push(
                row(
                    "Translucency",
                    Some("Off makes the window solid".into()),
                    render_translucency(cx),
                )
                .into_any_element(),
            );
            rows.push(self.render_pane_disclosure(cx).into_any_element());
            if self.is_pane_translucency_open {
                rows.extend(self.render_pane_sliders(window, cx));
            }
        }
        let is_soft = Preferences::is_soft_sidebar_edge(cx);
        rows.push(
            row(
                "Soft sidebar edge",
                Some("A short fade from the sidebar into the content".into()),
                controls::switch("soft-sidebar-edge", is_soft, |is_on, window, cx| {
                    Preferences::update(cx, |prefs| prefs.is_soft_sidebar_edge = is_on);
                    window.refresh();
                }),
            )
            .into_any_element(),
        );
        rows
    }

    fn render_pane_disclosure(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_open = self.is_pane_translucency_open;
        let chevron = if is_open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let is_any_set = Preferences::pane_transparency(cx).is_any_set();
        let reset = is_open.then(|| {
            controls::quiet_button("pane-translucency-reset", "Reset")
                .disabled(!is_any_set)
                .on_click(|_, _, cx| crate::theme::reset_pane_transparency(cx))
        });
        let toggle = div()
            .id("pane-translucency-toggle")
            .focusable()
            .tab_stop(true)
            .size(rems_from_px(26.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems_from_px(crate::theme::control_radius()))
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(|s| s.border_color(crate::theme::accent()))
            .text_color(crate::theme::muted_gray())
            .cursor_pointer()
            .hover(|s| s.bg(crate::theme::element_hover()))
            .child(Icon::new(chevron).size(rems_from_px(13.)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.is_pane_translucency_open = !this.is_pane_translucency_open;
                cx.notify();
            }));
        row(
            "Adjust panes separately",
            Some(
                "How see-through each pane is. The same number looks the same on every pane. \
                 Themes set the starting values."
                    .into(),
            ),
            h_flex()
                .gap(rems_from_px(8.))
                .items_center()
                .children(reset)
                .child(toggle),
        )
    }

    /// The sliders follow the preference, so Reset and a theme reload move them too.
    fn render_pane_sliders(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let is_master_off = Preferences::translucency(cx) == 0;
        PANES
            .iter()
            .zip(&self.pane_sliders)
            .map(|((pane, label), (_, state))| {
                let amount = crate::theme::pane_transparency(*pane, cx);
                if slider_amount(state.read(cx).value().start()) != amount {
                    state.update(cx, |state, cx| {
                        state.set_value(f32::from(amount), window, cx)
                    });
                }
                let value = format!("{amount}%");
                row(
                    *label,
                    None,
                    h_flex()
                        .gap(rems_from_px(10.))
                        .items_center()
                        .child(
                            Slider::new(state)
                                .disabled(is_master_off)
                                .w(rems_from_px(160.)),
                        )
                        .child(
                            div()
                                .w(rems_from_px(36.))
                                .text_right()
                                .text_size(rems_from_px(12.))
                                .text_color(crate::theme::muted_gray())
                                .child(value),
                        ),
                )
                .into_any_element()
            })
            .collect()
    }

    fn theme_dropdown(&self, is_light: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let current = Preferences::theme_id(is_light, cx);
        let choices = cx
            .default_global::<crate::theme::ThemeLibrary>()
            .choices(is_light)
            .into_iter()
            .map(|(id, name)| {
                let is_current = id == current;
                Choice::new(name, is_current, move |_, cx| {
                    crate::theme::set_theme_choice(is_light, id.clone(), cx)
                })
            })
            .collect();
        let id = if is_light {
            "light-theme"
        } else {
            "dark-theme"
        };
        self.dropdown(id, choices, cx)
    }

    fn render_interface_rows(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let fonts = cx
            .try_global::<InstalledTerminalFonts>()
            .and_then(|fonts| fonts.0.as_ref().map(|fonts| fonts.all.clone()))
            .unwrap_or_default();

        let ui_current: SharedString = cx
            .global::<Preferences>()
            .ui_font_family
            .clone()
            .unwrap_or_default()
            .into();
        let ui_items = font_choices("System default", None, &fonts);
        self.ui_font_select.sync(ui_items, &ui_current, window, cx);

        let data_current: SharedString = cx
            .global::<Preferences>()
            .mono_font_family
            .clone()
            .unwrap_or_default()
            .into();
        let data_items = font_choices(
            "Bundled (Cascadia Code)",
            Some(crate::theme::DEFAULT_MONO_FONT),
            &fonts,
        );
        self.data_font_select
            .sync(data_items, &data_current, window, cx);

        let size = Preferences::ui_font_size(cx);
        let set_size = |size: f32, cx: &mut App| {
            Preferences::set_ui_font_size(size, cx);
            crate::theme::apply_ui_scale(cx);
        };
        let size_control = h_flex()
            .gap(rems_from_px(8.))
            .items_center()
            .when(size != DEFAULT_UI_FONT_SIZE, |el| {
                el.child(
                    controls::quiet_button("ui-font-reset", "Reset")
                        .on_click(move |_, _, cx| set_size(DEFAULT_UI_FONT_SIZE, cx)),
                )
            })
            .child(controls::stepper(
                "ui-font-size",
                format!("{size} px"),
                move |is_up, _, cx| set_size(if is_up { size + 1. } else { size - 1. }, cx),
            ));

        vec![
            row(
                "Interface size",
                Some("Scales the whole window. Auto follows the display.".into()),
                self.ui_scale_dropdown(cx),
            )
            .into_any_element(),
            row(
                "Interface font",
                None,
                font_select(&self.ui_font_select, "ui-font-select", "Search fonts"),
            )
            .into_any_element(),
            row("Interface font size", None, size_control).into_any_element(),
            row(
                "Data font",
                Some(
                    "Addresses, paths and sizes. Lists every installed family; pick a \
                     monospaced one."
                        .into(),
                ),
                font_select(&self.data_font_select, "data-font-select", "Search fonts"),
            )
            .into_any_element(),
        ]
    }

    fn ui_scale_dropdown(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = Preferences::ui_scale(cx);
        let percent = |scale: f32| format!("{}%", (scale * 100.).round());
        let choices = std::iter::once(None)
            .chain(crate::theme::UI_SCALE_STEPS.map(Some))
            .map(|choice| {
                let label = match choice {
                    None => format!("Auto ({})", percent(crate::theme::auto_ui_scale_now())),
                    Some(scale) => percent(scale),
                };
                Choice::new(label, current == choice, move |_, cx| {
                    crate::theme::set_ui_scale(choice, cx)
                })
            })
            .collect();
        self.dropdown("ui-scale", choices, cx)
    }

    fn render_sidebar_options(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let is_recent_shown = Preferences::is_recent_hosts_shown(cx);
        let recent_limit = Preferences::recent_hosts_limit(cx);
        let subtitle = Preferences::host_subtitle(cx);

        let subtitle_choices = HostSubtitle::ALL
            .into_iter()
            .map(|choice| {
                Choice::new(choice.label(), choice == subtitle, move |_, cx| {
                    Preferences::update(cx, |prefs| prefs.host_subtitle = choice)
                })
            })
            .collect();

        let mut rows = vec![row(
            "Show recent hosts",
            None,
            controls::switch("sidebar-recent", is_recent_shown, |is_shown, _, cx| {
                Preferences::update(cx, |prefs| prefs.is_recent_hosts_shown = is_shown)
            }),
        )
        .into_any_element()];
        if is_recent_shown {
            rows.push(
                row(
                    "Recent hosts",
                    Some("How many the Recent list keeps".into()),
                    controls::segmented(
                        "sidebar-recent-limit",
                        RECENT_HOSTS_LIMITS
                            .into_iter()
                            .map(|limit| (limit, limit.to_string().into()))
                            .collect(),
                        Some(recent_limit),
                        |limit, _, cx| {
                            Preferences::update(cx, |prefs| prefs.recent_hosts_limit = limit)
                        },
                    ),
                )
                .into_any_element(),
            );
        }
        rows.push(
            row(
                "Next to a host's name",
                None,
                self.dropdown("sidebar-subtitle", subtitle_choices, cx),
            )
            .into_any_element(),
        );
        rows.push(
            row(
                "Compact rows",
                None,
                controls::switch(
                    "sidebar-compact",
                    Preferences::is_sidebar_compact(cx),
                    |is_compact, _, cx| {
                        Preferences::update(cx, |prefs| prefs.is_sidebar_compact = is_compact)
                    },
                ),
            )
            .into_any_element(),
        );
        rows.push(
            row(
                "Coloured host icons",
                Some("Show distro icons in their own colours in the sidebar".into()),
                controls::switch(
                    "sidebar-icons-colored",
                    Preferences::is_sidebar_icons_colored(cx),
                    |is_colored, _, cx| {
                        Preferences::update(cx, |prefs| prefs.is_sidebar_icons_colored = is_colored)
                    },
                ),
            )
            .into_any_element(),
        );
        rows.push(
            row(
                "Show groups",
                Some("Folders of hosts".into()),
                controls::switch(
                    "sidebar-section-groups",
                    Preferences::is_sidebar_groups_shown(cx),
                    |is_shown, _, cx| {
                        Preferences::update(cx, |prefs| prefs.is_sidebar_groups_shown = is_shown)
                    },
                ),
            )
            .into_any_element(),
        );
        rows.push(
            row(
                "Show pinned",
                Some("Hosts you starred".into()),
                controls::switch(
                    "sidebar-section-pinned",
                    Preferences::is_sidebar_pinned_shown(cx),
                    |is_shown, _, cx| {
                        Preferences::update(cx, |prefs| prefs.is_sidebar_pinned_shown = is_shown)
                    },
                ),
            )
            .into_any_element(),
        );
        rows.push(
            row(
                "Show the feedback button",
                None,
                controls::switch(
                    "sidebar-feedback",
                    Preferences::is_feedback_button_shown(cx),
                    |is_shown, _, cx| {
                        Preferences::update(cx, |prefs| prefs.is_feedback_button_shown = is_shown)
                    },
                ),
            )
            .into_any_element(),
        );
        rows
    }

    fn render_terminal(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .child(render_terminal_preview(cx).mt(rems_from_px(20.)))
            .child(group("Text", self.render_terminal_text_rows(cx)))
            .child(group("Typing", render_terminal_typing(cx)))
            .child(group(
                "Editing remote files",
                self.render_terminal_editor(cx),
            ))
    }

    fn render_terminal_text_rows(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let current_font = Preferences::terminal_font(cx);
        // The bundled font is always there, so it shows while the list loads.
        let fonts = cx
            .try_global::<InstalledTerminalFonts>()
            .and_then(|fonts| fonts.0.as_ref().map(|fonts| fonts.monospaced.clone()))
            .unwrap_or_else(|| vec![TerminalFont::CascadiaCode]);
        let font_choices = fonts
            .into_iter()
            .map(|font| {
                Choice::new(font.family(), font == current_font, move |_, cx| {
                    Preferences::update(cx, |prefs| prefs.terminal_font = font)
                })
            })
            .collect();

        let current_scheme = Preferences::terminal_scheme(cx);
        let scheme_choices = TerminalScheme::ALL
            .into_iter()
            .map(|scheme| {
                Choice::new(scheme.label(), scheme == current_scheme, move |_, cx| {
                    Preferences::update(cx, |prefs| prefs.terminal_scheme = scheme)
                })
            })
            .collect();

        let size = Preferences::terminal_font_size(cx);
        let size_control = h_flex()
            .gap(rems_from_px(8.))
            .items_center()
            .when(size != DEFAULT_TERMINAL_FONT_SIZE, |el| {
                el.child(
                    controls::quiet_button("terminal-font-reset", "Reset").on_click(|_, _, cx| {
                        Preferences::set_terminal_font_size(DEFAULT_TERMINAL_FONT_SIZE, cx)
                    }),
                )
            })
            .child(controls::stepper(
                "terminal-font-size",
                format!("{size} px"),
                move |is_up, _, cx| {
                    Preferences::set_terminal_font_size(
                        if is_up { size + 1. } else { size - 1. },
                        cx,
                    )
                },
            ));

        vec![
            row(
                "Font",
                Some("Monospaced fonts installed on this computer".into()),
                self.dropdown("terminal-font", font_choices, cx),
            )
            .into_any_element(),
            row(
                "Font size",
                Some("Shared by every terminal. The zoom shortcuts change it too.".into()),
                size_control,
            )
            .into_any_element(),
            row(
                "Color scheme",
                None,
                self.dropdown("terminal-scheme", scheme_choices, cx),
            )
            .into_any_element(),
        ]
    }

    fn render_terminal_editor(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let current = Preferences::editor_command(cx);
        let presets = ["vim", "vi", "nvim", "nano"];
        let preset = presets.into_iter().find(|preset| *preset == current);
        let view = cx.entity().downgrade();
        let preset_control = controls::segmented(
            "terminal-editor",
            presets.into_iter().map(|p| (p, p.into())).collect(),
            preset,
            move |preset, window, cx| {
                view.update(cx, |this, cx| {
                    this.editor_command
                        .update(cx, |input, cx| input.set_value(preset, window, cx));
                })
                .ok();
                Preferences::update(cx, |prefs| prefs.editor_command = preset.to_string());
            },
        );

        vec![
            row(
                "Editor command",
                Some(
                    "Runs on the host in a new terminal tab, from the right-click menu of a \
                     file. {path} marks where the file goes, as in sudoedit {path}. Without \
                     it the file goes at the end."
                        .into(),
                ),
                div()
                    .w(rems_from_px(controls::CONTROL_WIDTH))
                    .child(controls::text_field(&self.editor_command)),
            )
            .into_any_element(),
            row("Presets", None, preset_control).into_any_element(),
            row(
                "Open files in this editor on double-click and Enter",
                Some(
                    "Images, archives and other binary files still open on this computer. \
                     Open and Open With stay in the right-click menu."
                        .into(),
                ),
                controls::switch(
                    "terminal-editor-default",
                    Preferences::is_editor_default_open(cx),
                    |is_default, _, cx| {
                        Preferences::update(cx, |prefs| prefs.is_editor_default_open = is_default)
                    },
                ),
            )
            .into_any_element(),
        ]
    }

    fn render_about(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let version = crate::version::label();
        let log_file = crate::logging::log_file_path()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "not available".to_string());
        let value = |text: String| {
            div()
                .max_w(rems_from_px(360.))
                .text_right()
                .text_size(rems_from_px(12.5))
                .text_color(crate::theme::muted_gray())
                .child(text)
        };
        let path = div()
            .max_w(rems_from_px(360.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis_middle()
            .font_family(crate::theme::mono_font())
            .text_size(rems_from_px(12.))
            .text_color(crate::theme::text_dim())
            .child(log_file);

        let mut about_rows = vec![
            row("Version", None, value(version)).into_any_element(),
            row("License", None, value("GPL-3.0-only".into())).into_any_element(),
            row("Log file", None, path).into_any_element(),
        ];
        if crate::update::platform().is_some() {
            about_rows.extend(self.render_update_check(cx));
        }

        let star = controls::quiet_button("about-star", "Star")
            .icon(Icon::empty().path("icons/star.svg"))
            .on_click(|_, _, cx| cx.open_url(crate::logging::REPOSITORY_URL));
        let links = h_flex()
            .gap(rems_from_px(8.))
            .flex_wrap()
            .child(
                controls::quiet_button("about-repository", "Repository")
                    .on_click(|_, _, cx| cx.open_url(crate::logging::REPOSITORY_URL)),
            )
            .child(
                controls::quiet_button("about-report-issue", "Report an issue")
                    .on_click(|_, _, cx| cx.open_url(crate::logging::ISSUES_URL)),
            )
            .child(
                controls::quiet_button("about-copy-diagnostics", "Copy diagnostics").on_click(
                    |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            crate::logging::diagnostics_text(),
                        ));
                    },
                ),
            );

        v_flex()
            .child(group("About flint", about_rows))
            .child(group(
                "Help",
                vec![
                    row(
                        "Like flint?",
                        Some("A star on GitHub helps other people find it.".into()),
                        star,
                    )
                    .into_any_element(),
                    controls::block(links.into_any_element())
                        .child(controls::description_text(
                            "Diagnostics are just the version and your OS. The log file has \
                             host and user names, so look through it before you attach it.",
                        ))
                        .into_any_element(),
                ],
            ))
            .child(
                controls::description_text("flint is free software (GPL-3.0) with no warranty.")
                    .mt(rems_from_px(16.))
                    .mx(rems_from_px(2.)),
            )
    }

    /// The "Check for updates on start" preference, with a button to check
    /// right now and how the last check ended.
    fn render_update_check(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let is_automatic = Preferences::update_checks(cx) == Some(UpdateChecks::OnStart);
        let service = UpdateService::global(cx);
        let (is_checking, result, has_update, checked) = {
            let service = service.read(cx);
            // Only after a check that went well: an error line needs no "when".
            let checked = service
                .checked_at()
                .filter(|_| !service.is_checking)
                .and_then(|at| at.elapsed().ok())
                .and_then(|passed| std::time::Instant::now().checked_sub(passed))
                .map(|at| format!(" \u{b7} checked {}", super::ago(at)));
            (
                service.is_checking,
                service.result_line(is_automatic),
                service.release.is_some(),
                checked.unwrap_or_default(),
            )
        };

        let check_controls = h_flex()
            .gap(rems_from_px(8.))
            .items_center()
            .when(has_update, |el| {
                el.child(
                    controls::primary_button("about-view-update", "View update").on_click(
                        cx.listener(|_, _, _, cx| cx.emit(SettingsViewEvent::ViewUpdate)),
                    ),
                )
            })
            .child(
                controls::quiet_button("about-check-now", "Check now")
                    .loading(is_checking)
                    .disabled(is_checking)
                    .on_click(|_, _, cx| {
                        UpdateService::global(cx).update(cx, |service, cx| service.check(cx));
                    }),
            );

        vec![
            row(
                "Check for updates on start",
                Some("On start and every 6 hours. It sends only your OS name.".into()),
                controls::switch("about-check-for-updates", is_automatic, |is_on, _, cx| {
                    let answer = if is_on {
                        UpdateChecks::OnStart
                    } else {
                        UpdateChecks::Manual
                    };
                    UpdateService::global(cx)
                        .update(cx, |service, cx| service.set_update_checks(answer, cx));
                }),
            )
            .into_any_element(),
            row(
                "Updates",
                Some(format!("{result}{checked}").into()),
                check_controls,
            )
            .into_any_element(),
        ]
    }

    fn render_keys_list(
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
        let head = controls::title_row(list_title("SSH keys", all_keys.len()))
            .child(controls::filter_field(&self.key_search, window, cx))
            .child(
                controls::quiet_button("generate-key-btn", "Generate")
                    .tooltip("Make a new ed25519 key in the vault")
                    .on_click(cx.listener(|this, _, _, cx| this.generate_key(cx))),
            )
            .child(
                controls::primary_button("add-key-btn", "Add key")
                    .icon(IconName::Plus)
                    .on_click(cx.listener(|this, _, window, cx| this.enter_add_key(window, cx))),
            );

        let rows: gpui::AnyElement = if filtered.is_empty() {
            let msg = if all_keys.is_empty() {
                "No keys yet"
            } else {
                "No keys match the filter"
            };
            controls::list_empty(msg)
                .mt(rems_from_px(20.))
                .into_any_element()
        } else {
            let count = filtered.len();
            let rows = filtered
                .iter()
                .enumerate()
                .map(|(ix, key)| self.render_key_row(ix, count, key, cx).into_any_element())
                .collect();
            group("", rows).into_any_element()
        };

        controls::page("keys-page", head, rows)
    }

    fn render_key_row(
        &self,
        ix: usize,
        count: usize,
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
            0 => "unused".to_string(),
            1 => "1 host".to_string(),
            n => format!("{n} hosts"),
        };
        let meta = format!("{usage} \u{b7} added {}", fmt_relative(key.created_at));
        controls::list_row(("key-row", ix), ix == 0, ix + 1 == count, false)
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
                    controls::list_empty("This key is no longer in the vault")
                        .mt(rems_from_px(20.)),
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
            row("Type", None, mono_value(key.key_type.clone())).into_any_element(),
            row("Fingerprint", None, mono_value(key.fingerprint.clone())).into_any_element(),
            row(
                "Added",
                None,
                controls::list_meta(fmt_relative(key.created_at)),
            )
            .into_any_element(),
        ];

        let in_use_label = format!("In use by \u{b7} {}", in_use.len());
        let in_use_section = if in_use.is_empty() {
            v_flex()
                .mt(rems_from_px(20.))
                .child(controls::group_label(in_use_label))
                .child(controls::list_empty("Not bound to any host yet"))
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
            .child(group("Key", key_rows))
            .child(in_use_section)
            .child(group(
                "Public key",
                vec![self.render_public_key(&key, cx).into_any_element()],
            ))
            .child(
                controls::description_text("The private key stays encrypted in the vault.")
                    .mt(rems_from_px(12.))
                    .mx(rems_from_px(2.)),
            );
        controls::page("key-detail", head, content)
    }

    fn render_public_key(&self, key: &SshKey, cx: &mut Context<Self>) -> impl IntoElement {
        let key_id = key.id;
        let pub_line_for_copy = if key.public_key.is_empty() {
            String::new()
        } else {
            format!("{} {}@flint", key.public_key, key.name)
        };
        let pub_line = SharedString::from(if pub_line_for_copy.is_empty() {
            "(could not read the key)".to_string()
        } else {
            pub_line_for_copy.clone()
        });
        let has_public_key = !pub_line_for_copy.is_empty();

        let buttons = h_flex()
            .gap(rems_from_px(8.))
            .justify_end()
            .child(
                controls::quiet_button("pub-copy", "Copy")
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
                controls::quiet_button("pub-export-to-host", "Export to host\u{2026}")
                    .icon(Icon::empty().path("icons/key-round.svg"))
                    .tooltip("Sign in to a host and add this key to its ~/.ssh/authorized_keys")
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

    fn render_add_key(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();

        let file_label = self
            .add_file_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "No file selected".to_string());

        let is_file = self.add_pem_source == PemSource::File;

        let pem_section: gpui::AnyElement = if is_file {
            h_flex()
                .gap(rems_from_px(8.))
                .items_center()
                .child(
                    controls::quiet_button("choose-file", "Choose file…").on_click(cx.listener(
                        |_this, _, window, cx| {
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
                        },
                    )),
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
                    .child(field_label("Name", cx))
                    .child(controls::text_field(&self.add_name)),
            )
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label("Key source", cx))
                    .child(h_flex().child(controls::segmented(
                        "pem-source",
                        vec![
                            (PemSource::File, "From file".into()),
                            (PemSource::Paste, "Paste".into()),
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
                        .child(field_label("Passphrase (key is encrypted)", cx))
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
            controls::quiet_button("add-key-cancel", "Cancel")
                .on_click(cx.listener(move |this, _, _, cx| back(this, cx))),
            controls::primary_button("add-key-save", "Save key")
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
                .child(page_title("Add key")),
        );
        controls::page(
            "add-key-form",
            head,
            v_flex()
                .child(group("", vec![controls::block(fields).into_any_element()]))
                .child(footer.mt(rems_from_px(16.))),
        )
    }

    fn render_snippets_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut snippets: Vec<Snippet> = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_snippets().ok())
            .unwrap_or_default();
        snippets.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        let total = snippets.len();

        let query = self.snippet_search.read(cx).value().trim().to_lowercase();
        let filtered: Vec<Snippet> = snippets
            .iter()
            .filter(|s| {
                query.is_empty()
                    || s.name.to_lowercase().contains(&query)
                    || s.description
                        .as_deref()
                        .is_some_and(|d| d.to_lowercase().contains(&query))
            })
            .cloned()
            .collect();

        // Drop selection if the snippet no longer exists.
        if let Some(id) = self.selected_snippet_id {
            if !snippets.iter().any(|s| s.id == id) {
                self.selected_snippet_id = None;
                self.snippet_view_mode = SnippetEditMode::View;
            }
        }

        if self.creating_snippet {
            let draft = self.draft_snippet(cx);
            return self
                .render_script_detail(draft, true, cx)
                .into_any_element();
        }
        match self.selected_snippet_id {
            Some(id) => self.render_snippets_detail_pane(id, cx),
            None => self
                .render_snippets_list_pane(&filtered, total, window, cx)
                .into_any_element(),
        }
    }

    fn render_snippets_list_pane(
        &self,
        snippets: &[Snippet],
        total: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let head = controls::title_row(list_title("Snippets", total))
            .child(controls::filter_field(&self.snippet_search, window, cx))
            .child(
                controls::primary_button("add-snippet-btn", "New snippet")
                    .icon(IconName::Plus)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.enter_add_snippet(window, cx)),
                    ),
            );

        let rows: gpui::AnyElement = if snippets.is_empty() {
            controls::list_empty(if total == 0 {
                "No snippets yet"
            } else {
                "No snippets match the filter"
            })
            .mt(rems_from_px(20.))
            .into_any_element()
        } else {
            let count = snippets.len();
            let rows = snippets
                .iter()
                .enumerate()
                .map(|(ix, snippet)| {
                    self.render_snip_row(snippet, ix, count, cx)
                        .into_any_element()
                })
                .collect();
            group("", rows).into_any_element()
        };

        controls::page("snippets-page", head, rows)
    }

    fn render_snip_row(
        &self,
        snippet: &Snippet,
        ix: usize,
        count: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let row_id: SharedString = format!("snip-row-{}", snippet.id).into();
        let id = snippet.id;
        let SnippetBody::Script { content } = &snippet.body;
        let preview = content.lines().next().unwrap_or("").to_string();
        let updated_label = fmt_relative(snippet.updated_at.max(0) as u64);

        controls::list_row(row_id, ix == 0, ix + 1 == count, false)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_snippet_id = Some(id);
                this.snippet_view_mode = SnippetEditMode::View;
                cx.notify();
            }))
            .child(controls::list_name(snippet.name.clone()))
            .child(controls::list_mono(preview))
            .child(controls::list_meta(updated_label))
    }

    fn render_snippets_detail_pane(
        &mut self,
        id: Uuid,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let snippet: Option<Snippet> = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_snippet(id).ok())
            .cloned();
        match snippet {
            Some(s) => self.render_script_detail(s, false, cx).into_any_element(),
            None => controls::page(
                "snippet-detail",
                controls::title_row(self.snippet_back_button(false, cx)),
                controls::list_empty("This snippet is no longer in the vault")
                    .mt(rems_from_px(20.)),
            )
            .into_any_element(),
        }
    }

    /// A throwaway `Snippet` for the create form. Only the header reads it:
    /// the editable fields come straight from the `edit_*` inputs.
    fn draft_snippet(&self, cx: &App) -> Snippet {
        let name = self.edit_name.read(cx).value().to_string();
        let description = {
            let d = self
                .edit_description
                .read(cx)
                .value()
                .to_string()
                .trim()
                .to_string();
            if d.is_empty() {
                None
            } else {
                Some(d)
            }
        };
        Snippet {
            id: Uuid::nil(),
            name,
            description,
            created_at: 0,
            updated_at: 0,
            body: SnippetBody::Script {
                content: self.edit_content.read(cx).value().to_string(),
            },
            usages: Vec::new(),
        }
    }

    fn snippet_back_button(&self, creating: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        back_button(
            "snip-back",
            cx.listener(move |this, _, _, cx| {
                if creating {
                    this.cancel_create_snippet();
                } else {
                    this.selected_snippet_id = None;
                    this.snippet_view_mode = SnippetEditMode::View;
                    this.editing_snippet_id = None;
                    this.edit_error = None;
                }
                cx.notify();
            }),
            cx,
        )
        .into_any_element()
    }

    fn render_script_detail(
        &mut self,
        snippet: Snippet,
        creating: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let in_edit = creating || self.snippet_view_mode == SnippetEditMode::Edit;
        let head = self.render_detail_head(&snippet, creating, cx);
        let body = if in_edit {
            self.render_snippet_fields(cx).into_any_element()
        } else {
            render_snippet_view(&snippet, cx).into_any_element()
        };
        let error = in_edit
            .then(|| self.edit_error.clone())
            .flatten()
            .map(|msg| controls::error_text(msg, cx).mt(rems_from_px(12.)));
        let foot = self.render_detail_foot(snippet.id, creating, cx);
        controls::page(
            "snippet-detail",
            head,
            v_flex()
                .child(body)
                .children(error)
                .child(foot.mt(rems_from_px(16.))),
        )
    }

    fn render_snippet_fields(&self, cx: &App) -> impl IntoElement {
        let field = |label: &'static str, input: gpui::AnyElement| {
            v_flex()
                .gap(rems_from_px(6.))
                .child(field_label(label, cx))
                .child(input)
        };
        let fields = v_flex()
            .gap(rems_from_px(8.))
            .child(field(
                "Name",
                controls::text_field(&self.edit_name).into_any_element(),
            ))
            .child(field(
                "Description",
                controls::text_field(&self.edit_description).into_any_element(),
            ))
            .child(field(
                "Content",
                Textarea::new(&self.edit_content)
                    .h(rems_from_px(220.))
                    .into_any_element(),
            ));
        group("", vec![controls::block(fields).into_any_element()])
    }

    fn render_detail_head(
        &mut self,
        snippet: &Snippet,
        creating: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let sid = snippet.id;
        let in_view = !creating && self.snippet_view_mode == SnippetEditMode::View;
        let title = if creating {
            SharedString::from("New snippet")
        } else {
            snippet.name.clone().into()
        };

        let updated = in_view.then(|| {
            controls::list_meta(format!(
                "updated {}",
                fmt_relative(snippet.updated_at.max(0) as u64)
            ))
        });
        let edit_button = in_view.then(|| {
            controls::quiet_button("snip-edit", "Edit")
                .icon(Icon::empty().path("icons/pen-line.svg"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.enter_edit_snippet(sid, window, cx);
                    this.snippet_view_mode = SnippetEditMode::Edit;
                    cx.notify();
                }))
        });

        controls::title_row(
            h_flex()
                .min_w_0()
                .gap(rems_from_px(8.))
                .items_center()
                .child(self.snippet_back_button(creating, cx))
                .child(page_title(title).truncate()),
        )
        .children(updated)
        .children(edit_button)
    }

    fn render_detail_foot(
        &mut self,
        snippet_id: Uuid,
        creating: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let in_view = !creating && self.snippet_view_mode == SnippetEditMode::View;

        if creating {
            return controls::dialog_footer(
                controls::quiet_button("foot-cancel-create", "Cancel").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.cancel_create_snippet();
                        cx.notify();
                    },
                )),
                controls::primary_button("foot-create", "Create snippet")
                    .on_click(cx.listener(|this, _, _, cx| this.save_snippet(cx))),
            );
        }
        if in_view {
            return controls::dialog_footer(
                controls::quiet_button("foot-duplicate", "Duplicate").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.duplicate_snippet(snippet_id, cx);
                    },
                )),
                controls::primary_button("foot-run", "Run").on_click(cx.listener(
                    move |_, _, _, cx| {
                        cx.emit(SettingsViewEvent::RunSnippet(snippet_id));
                    },
                )),
            );
        }
        controls::dialog_footer(
            controls::danger_button("foot-delete", "Delete", true, cx).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.confirm_delete_snippet(snippet_id, window, cx);
                },
            )),
            h_flex()
                .gap(rems_from_px(8.))
                .child(
                    controls::quiet_button("foot-discard", "Discard").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.snippet_view_mode = SnippetEditMode::View;
                            this.editing_snippet_id = None;
                            this.edit_error = None;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    controls::primary_button("foot-save", "Save changes")
                        .on_click(cx.listener(|this, _, _, cx| this.save_snippet(cx))),
                ),
        )
    }

    fn enter_add_snippet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_snippet_id = None;
        self.edit_name
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.edit_description
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.edit_content
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.edit_error = None;
        self.selected_snippet_id = None;
        self.creating_snippet = true;
        self.snippet_view_mode = SnippetEditMode::Edit;
        self.mode = SettingsMode::SnippetsList;
        cx.notify();
    }

    /// Abandon the in-progress new snippet and return to the snippets list.
    fn cancel_create_snippet(&mut self) {
        self.creating_snippet = false;
        self.editing_snippet_id = None;
        self.edit_error = None;
        self.snippet_view_mode = SnippetEditMode::View;
    }

    fn enter_edit_snippet(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snippet) = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_snippet(id).ok().cloned())
        else {
            tracing::warn!(?id, "snippet not found when entering edit");
            return;
        };

        self.editing_snippet_id = Some(id);
        let name = SharedString::from(snippet.name.clone());
        let desc = SharedString::from(snippet.description.clone().unwrap_or_default());
        self.edit_name
            .update(cx, |s, cx| s.set_value(name, window, cx));
        self.edit_description
            .update(cx, |s, cx| s.set_value(desc, window, cx));

        let SnippetBody::Script { content } = snippet.body;
        let content_ss = SharedString::from(content);
        self.edit_content
            .update(cx, |s, cx| s.set_value(content_ss, window, cx));

        self.edit_error = None;
        self.mode = SettingsMode::SnippetsList;
        cx.notify();
    }

    fn save_snippet(&mut self, cx: &mut Context<Self>) {
        let name = self.edit_name.read(cx).value().to_string();
        let name_trimmed = name.trim().to_string();
        if name_trimmed.is_empty() {
            self.edit_error = Some("Name is required.".into());
            cx.notify();
            return;
        }

        let description_raw = self.edit_description.read(cx).value().to_string();
        let description = {
            let t = description_raw.trim().to_string();
            if t.is_empty() {
                None
            } else {
                Some(t)
            }
        };

        let content = self.edit_content.read(cx).value().to_string();
        if content.trim().is_empty() {
            self.edit_error = Some("Content is required.".into());
            cx.notify();
            return;
        }
        let body = SnippetBody::Script { content };

        let editing_id = self.editing_snippet_id;
        // For a create, carry back the new id (Some); for an update, None.
        let result = self.vault_state.update(cx, |vs, _| {
            vs.manager_mut().map(|vm| match editing_id {
                Some(id) => vm
                    .update_snippet(id, name_trimmed, description, body)
                    .map(|_| None),
                None => vm.add_snippet(name_trimmed, description, body).map(Some),
            })
        });

        match result {
            Some(Ok(new_id)) => {
                self.editing_snippet_id = None;
                self.edit_error = None;
                self.snippet_view_mode = SnippetEditMode::View;
                self.mode = SettingsMode::SnippetsList;
                if self.creating_snippet {
                    // Show the snippet that was just created.
                    self.creating_snippet = false;
                    self.selected_snippet_id = new_id;
                }
                cx.notify();
            }
            Some(Err(e)) => {
                self.edit_error = Some(format!("Failed to save: {}", e));
                cx.notify();
            }
            None => {
                self.edit_error = Some("Vault is locked.".into());
                cx.notify();
            }
        }
    }

    fn duplicate_snippet(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let result = self.vault_state.update(cx, |vs, _| {
            let vm = vs.manager_mut()?;
            let original = vm.get_snippet(id).ok()?.clone();
            let new_name = format!("{} (copy)", original.name);
            Some(vm.add_snippet(new_name, original.description, original.body))
        });

        if let Some(Err(e)) = result {
            tracing::error!(?e, ?id, "failed to duplicate snippet");
        }
        cx.notify();
    }

    fn confirm_delete_snippet(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let snippet_name = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_snippet(id).ok())
            .map(|s| s.name.clone())
            .unwrap_or_default();

        let msg = format!(
            "Delete snippet \"{}\"? This cannot be undone.",
            snippet_name
        );
        let weak = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (w2, m2) = (weak.clone(), msg.clone());
            dialog_chrome(dialog).w(scaled_px(px(380.), cx)).child(
                v_flex()
                    .p(rems_from_px(12.))
                    .gap(rems_from_px(8.))
                    .child(DialogHeader::new().child(DialogTitle::new().child("Delete snippet")))
                    .child(div().text_sm().child(m2))
                    .child(
                        DialogFooter::new().child(
                            DialogAction::new().child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("snip-del-cancel")
                                            .ghost()
                                            .child("Cancel")
                                            .on_click(|_, window, cx| window.close_dialog(cx)),
                                    )
                                    .child(
                                        Button::new("snip-del-confirm")
                                            .danger()
                                            .child("Delete")
                                            .on_click(move |_, window, cx| {
                                                w2.update(cx, |this, cx| {
                                                    let result =
                                                        this.vault_state.update(cx, |vs, _| {
                                                            vs.manager_mut()
                                                                .map(|vm| vm.delete_snippet(id))
                                                        });
                                                    if let Some(Err(e)) = result {
                                                        tracing::error!(
                                                            ?e,
                                                            "failed to delete snippet"
                                                        );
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

    pub fn show_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.active_section = section;
        self.shortcuts_pane
            .update(cx, |pane, cx| pane.stop_recording(cx));
        self.mode = match section {
            SettingsSection::Vault => SettingsMode::Vault,
            SettingsSection::Sync => SettingsMode::Sync,
            SettingsSection::Teams => SettingsMode::Teams,
            SettingsSection::Appearance => SettingsMode::Appearance,
            SettingsSection::Terminal => SettingsMode::Terminal,
            SettingsSection::Shortcuts => SettingsMode::Shortcuts,
            SettingsSection::Keys => SettingsMode::KeysList,
            SettingsSection::Snippets => SettingsMode::SnippetsList,
            SettingsSection::Network => SettingsMode::ProxyList,
            SettingsSection::About => SettingsMode::About,
        };
        if matches!(section, SettingsSection::Sync | SettingsSection::Teams) {
            SyncService::global(cx).update(cx, |service, cx| service.refresh_if_stale(cx));
        }
        self.add_error = None;
        self.edit_error = None;
        self.open_dropdown = None;
        cx.emit(SettingsViewEvent::SectionShown(section));
        cx.notify();
    }
}

/// A searchable font select. `on_pick` gets `None` for the default family.
fn font_select_state(
    window: &mut Window,
    cx: &mut Context<SettingsView>,
    on_pick: impl Fn(Option<String>, &mut App) + 'static,
) -> ListSelect {
    let state = cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(Vec::<SelectChoice>::new()),
            None,
            window,
            cx,
        )
        .searchable(true)
    });
    cx.subscribe(&state, move |_, _, event: &SelectEvent<SelectList>, cx| {
        let SelectEvent::Confirm(Some(value)) = event else {
            return;
        };
        on_pick((!value.is_empty()).then(|| value.to_string()), cx);
        cx.notify();
    })
    .detach();
    ListSelect::new(state)
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body: gpui::AnyElement = match self.mode {
            SettingsMode::Vault => column_page("vault-page", "Vault", self.vault_pane.clone()),
            SettingsMode::Sync => column_page("sync-page", "Sync", self.sync_pane.clone()),
            SettingsMode::Teams => column_page("teams-page", "Teams", self.teams_pane.clone()),
            SettingsMode::Appearance => {
                let content = self.render_appearance(window, cx);
                column_page("appearance-page", "Appearance", content)
            }
            SettingsMode::Terminal => {
                let content = self.render_terminal(cx);
                column_page("terminal-page", "Terminal", content)
            }
            SettingsMode::About => {
                let content = self.render_about(cx);
                column_page("about-page", "About", content)
            }
            SettingsMode::ProxyList => self.render_proxy(cx).into_any_element(),
            SettingsMode::ProxyEditor => self.render_proxy_editor(cx).into_any_element(),
            SettingsMode::Shortcuts => self.shortcuts_pane.clone().into_any_element(),
            SettingsMode::KeysList => self.render_keys_list(window, cx),
            SettingsMode::AddKey => self.render_add_key(cx).into_any_element(),
            SettingsMode::SnippetsList => self.render_snippets_list(window, cx),
        };

        div()
            .size_full()
            .key_context("Settings")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &CloseSettings, _, cx| {
                cx.emit(SettingsViewEvent::Close);
            }))
            .child(body)
    }
}

/// Applies a theme choice everywhere and remembers it. The switch has already
/// taken effect in memory, so a failed write is logged and not surfaced.
pub(crate) fn set_theme_preference(pref: ThemePreference, window: &mut Window, cx: &mut App) {
    cx.global_mut::<Preferences>().theme = pref;
    crate::theme::apply_preference(pref, Some(window), cx);
    if let Err(e) = cx.global::<Preferences>().save() {
        tracing::warn!(?e, "failed to save theme preference");
    }
}

/// Dark, Light and System as small pictures of the window in the colours each
/// would use.
fn render_theme_modes(cx: &mut Context<SettingsView>) -> gpui::Div {
    let current = cx.global::<Preferences>().theme;
    h_flex().gap(rems_from_px(16.)).children(
        [
            ThemePreference::Dark,
            ThemePreference::Light,
            ThemePreference::System,
        ]
        .into_iter()
        .enumerate()
        .map(|(ix, pref)| {
            let is_current = pref == current;
            let picture = match pref {
                ThemePreference::Dark => window_sketch(false).into_any_element(),
                ThemePreference::Light => window_sketch(true).into_any_element(),
                // Half of each: the side the system picks is the one in use.
                ThemePreference::System => h_flex()
                    .size_full()
                    .child(sketch_half(false))
                    .child(sketch_half(true))
                    .into_any_element(),
            };
            v_flex()
                .id(("theme-mode", ix))
                .focusable()
                .tab_stop(true)
                .items_center()
                .gap(rems_from_px(8.))
                .cursor_pointer()
                .text_size(rems_from_px(12.))
                .text_color(if is_current {
                    crate::theme::text()
                } else {
                    crate::theme::muted_gray()
                })
                .child(
                    div()
                        .w(rems_from_px(THUMB_WIDTH))
                        .h(rems_from_px(74.))
                        .rounded(rems_from_px(crate::theme::control_radius() + 2.))
                        .overflow_hidden()
                        .map(|el| {
                            if is_current {
                                el.border(rems_from_px(1.5))
                                    .border_color(crate::theme::accent())
                            } else {
                                el.border_1().border_color(crate::theme::border())
                            }
                        })
                        .child(picture),
                )
                .child(pref.label())
                .on_click(move |_, window, cx| set_theme_preference(pref, window, cx))
        }),
    )
}

const THUMB_WIDTH: f32 = 116.;

/// A window in the dark or light theme: a sidebar with rows, one selected,
/// and a page with a header block and lines.
fn window_sketch(is_light: bool) -> gpui::Div {
    let colors = crate::theme::window_sketch(is_light);
    let bar = |width: f32, color: Hsla| {
        div()
            .w(rems_from_px(width))
            .h(rems_from_px(3.))
            .rounded(rems_from_px(2.))
            .bg(color)
    };
    // overflow_hidden clips to a plain rectangle, so the picture rounds itself.
    let radius = rems_from_px(crate::theme::control_radius() + 1.);
    h_flex()
        .size_full()
        .items_stretch()
        .rounded(radius)
        .bg(colors.ground)
        .child(
            v_flex()
                .w(rems_from_px(34.))
                .flex_none()
                .rounded_l(radius)
                .bg(colors.sidebar)
                .px(rems_from_px(6.))
                .py(rems_from_px(8.))
                .gap(rems_from_px(5.))
                .child(bar(16., colors.line))
                .child(bar(22., colors.line_strong))
                .child(bar(18., colors.line))
                .child(bar(20., colors.line)),
        )
        .child(
            v_flex()
                .flex_1()
                .px(rems_from_px(8.))
                .py(rems_from_px(9.))
                .gap(rems_from_px(6.))
                .child(
                    div()
                        .h(rems_from_px(9.))
                        .rounded(rems_from_px(2.))
                        .bg(colors.line),
                )
                .child(bar(50., colors.line))
                .child(bar(40., colors.line))
                .child(bar(56., colors.line)),
        )
}

/// One half of the System picture: the left of the dark window or the right
/// of the light one.
fn sketch_half(is_light: bool) -> gpui::Div {
    div().relative().w_1_2().h_full().overflow_hidden().child(
        div()
            .absolute()
            .top_0()
            .when(!is_light, |el| el.left_0())
            .when(is_light, |el| el.right_0())
            .w(rems_from_px(THUMB_WIDTH))
            .h_full()
            .child(window_sketch(is_light)),
    )
}

/// The themes folder, export, and what went wrong reading the folder.
fn render_theme_files(cx: &mut Context<SettingsView>) -> gpui::Div {
    let problems = theme_problems(cx.default_global::<crate::theme::ThemeLibrary>());
    let buttons = h_flex()
        .gap(rems_from_px(8.))
        .child(
            controls::quiet_button("themes-folder", "Open themes folder")
                .on_click(|_, _, cx| crate::theme::open_themes_folder(cx)),
        )
        .child(
            controls::quiet_button("theme-export", "Export current theme…")
                .on_click(|_, _, cx| crate::theme::export_current_theme(cx)),
        );
    v_flex()
        .child(row("Theme files", None, buttons))
        .when_some(problems, |el, text| {
            el.child(
                div()
                    .px(rems_from_px(controls::ROW_INSET))
                    .pb(rems_from_px(10.))
                    .text_size(rems_from_px(11.5))
                    .text_color(crate::theme::warning())
                    .child(text),
            )
        })
}

/// Fallback notes first, then the count and the first few skipped entries.
fn theme_problems(library: &crate::theme::ThemeLibrary) -> Option<String> {
    let mut lines = library.notes.clone();
    if !library.warnings.is_empty() {
        let shown: Vec<String> = library
            .warnings
            .iter()
            .take(3)
            .map(|w| match w.key.as_str() {
                "" => format!("{} {}", w.file, w.reason),
                key => format!("{}: \"{key}\" {}", w.file, w.reason),
            })
            .collect();
        let count = library.warnings.len();
        let noun = if count == 1 { "problem" } else { "problems" };
        lines.push(format!(
            "{count} {noun} in theme files, skipped: {}",
            shown.join("; ")
        ));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn slider_amount(value: f32) -> u8 {
    value.round().clamp(0., f32::from(MAX_PANE_TRANSPARENCY)) as u8
}

/// Writes the pane's amount on every drag step that changes it.
fn pane_slider(pane: Pane, cx: &mut Context<SettingsView>) -> Entity<SliderState> {
    let amount = crate::theme::pane_transparency(pane, cx);
    let state = cx.new(|_| {
        SliderState::new()
            .min(0.)
            .max(f32::from(MAX_PANE_TRANSPARENCY))
            .step(1.)
            .default_value(f32::from(amount))
    });
    cx.subscribe(&state, move |_, _, event: &SliderEvent, cx| {
        let SliderEvent::Change(value) = event else {
            return;
        };
        let amount = slider_amount(value.start());
        if crate::theme::pane_transparency(pane, cx) != amount {
            crate::theme::set_pane_transparency(pane, amount, cx);
        }
    })
    .detach();
    state
}

/// 0 is "Off": an opaque window with solid panes.
fn render_translucency(cx: &App) -> gpui::Div {
    controls::segmented(
        "translucency",
        [0u8, 25, 50, 75, 100]
            .into_iter()
            .map(|amount| {
                let label = match amount {
                    0 => "Off".to_string(),
                    n => n.to_string(),
                };
                (amount, label.into())
            })
            .collect(),
        Some(Preferences::translucency(cx)),
        crate::theme::set_translucency,
    )
}

/// Which blocks the server panel shows. The panel's own menu does the same.
fn render_panel_section_options(cx: &App) -> Vec<gpui::AnyElement> {
    PanelSection::ALL
        .into_iter()
        .enumerate()
        .map(|(ix, section)| {
            let is_shown = Preferences::is_panel_section_shown(section, cx);
            let toggle =
                controls::switch(("panel-section", ix), is_shown, move |is_shown, _, cx| {
                    Preferences::set_panel_section_shown(section, is_shown, cx)
                });
            row(section.label(), None, toggle).into_any_element()
        })
        .collect()
}

fn render_terminal_typing(cx: &App) -> Vec<gpui::AnyElement> {
    let mut rows = vec![
        row(
            "Suggest commands from history",
            Some(
                "Shows matching commands as you type. Reads the host's shell history when a \
                 session connects."
                    .into(),
            ),
            controls::switch(
                "terminal-suggestions",
                Preferences::is_suggestions_enabled(cx),
                |is_enabled, _, cx| {
                    Preferences::update(cx, |prefs| prefs.is_suggestions_enabled = is_enabled)
                },
            ),
        )
        .into_any_element(),
        row(
            "Copy on select",
            Some("Selecting text with the mouse copies it to the clipboard.".into()),
            controls::switch(
                "terminal-copy-on-select",
                Preferences::is_copy_on_select(cx),
                |is_on, _, cx| Preferences::update(cx, |prefs| prefs.is_copy_on_select = is_on),
            ),
        )
        .into_any_element(),
    ];
    if cfg!(target_os = "macos") {
        rows.push(
            row(
                "Use Option as Meta",
                Some(
                    "Option+key sends Esc+key instead of typing the character your keyboard \
                     layout gives."
                        .into(),
                ),
                controls::switch(
                    "terminal-option-meta",
                    Preferences::is_option_meta(cx),
                    |is_meta, _, cx| {
                        Preferences::update(cx, |prefs| prefs.is_option_meta = is_meta)
                    },
                ),
            )
            .into_any_element(),
        );
    }
    rows
}

/// A few made-up lines in the terminal's colours, font and size, so a change
/// shows here at once.
fn render_terminal_preview(cx: &App) -> gpui::Div {
    let colors = TerminalColors::current(cx);
    let font = crate::ui::terminal_element::terminal_font_family(cx);
    let size = Preferences::terminal_font_size(cx);
    let (red, green, yellow, blue, magenta, cyan, dim) = (
        colors.ansi(1),
        colors.ansi(2),
        colors.ansi(3),
        colors.ansi(4),
        colors.ansi(5),
        colors.ansi(6),
        colors.ansi(8),
    );
    let fg = colors.fg;
    let line = |spans: Vec<(&'static str, Hsla)>| {
        h_flex().children(
            spans
                .into_iter()
                .map(|(text, color)| div().text_color(color).child(text)),
        )
    };
    let prompt = |command: &'static str| {
        line(vec![
            ("you@web-1", green),
            (":", dim),
            ("~", blue),
            ("$ ", dim),
            (command, fg),
        ])
    };

    v_flex()
        .relative()
        .px(rems_from_px(14.))
        .py(rems_from_px(12.))
        .rounded(rems_from_px(crate::theme::control_radius() + 2.))
        .border_1()
        .border_color(crate::theme::border())
        .bg(colors.bg)
        .overflow_hidden()
        .whitespace_nowrap()
        .font_family(font)
        .text_size(rems_from_px(size))
        .text_color(fg)
        .child(
            div()
                .absolute()
                .top(rems_from_px(10.))
                .right(rems_from_px(12.))
                .font_family(crate::theme::ui_font())
                .text_size(rems_from_px(11.))
                .text_color(dim)
                .child("Preview"),
        )
        .child(prompt("ls -l /srv/app"))
        .child(line(vec![
            ("drwxr-xr-x  2 deploy deploy 4096 ", blue),
            ("logs", blue),
        ]))
        .child(line(vec![
            ("-rwxr-xr-x", cyan),
            ("  1 deploy deploy 9.1M ", fg),
            ("server", green),
        ]))
        .child(prompt("systemctl status app"))
        .child(line(vec![("● ", green), ("app.service - demo app", fg)]))
        .child(line(vec![("   Active: ", fg), ("active (running)", green)]))
        .child(line(vec![
            ("   ", fg),
            ("warn", yellow),
            ("  slow query  ", fg),
            ("GET /api/hosts", magenta),
            ("  ", fg),
            ("err", red),
            ("  upstream timeout", fg),
        ]))
        .child(
            prompt("").child(
                div()
                    .w(rems_from_px(size * 0.6))
                    .h(rems_from_px(size * 1.2))
                    .bg(fg),
            ),
        )
}

/// The interface and data font lists: every family, the default first.
fn font_choices(
    default_label: &'static str,
    default_font: Option<&'static str>,
    fonts: &[String],
) -> Vec<SelectChoice> {
    let default = SelectChoice {
        label: default_label.into(),
        value: SharedString::default(),
        font: default_font.map(SharedString::from),
    };
    std::iter::once(default)
        .chain(
            fonts
                .iter()
                .filter(|family| Some(family.as_str()) != default_font)
                .map(|family| SelectChoice {
                    label: family.clone().into(),
                    value: family.clone().into(),
                    font: Some(family.clone().into()),
                }),
        )
        .collect()
}

/// Hundreds of families: a searchable list that only draws the rows in view.
fn font_select(select: &ListSelect, id: &'static str, search: &'static str) -> impl IntoElement {
    div().w(rems_from_px(controls::CONTROL_WIDTH)).child(
        Select::new(&select.state)
            .id(id)
            .small()
            .menu_width(rems_from_px(280.))
            .search_placeholder(search),
    )
}

/// The page frame of the column sections: title, then the content.
fn column_page(
    id: &'static str,
    title: &'static str,
    content: impl IntoElement,
) -> gpui::AnyElement {
    controls::page(id, page_title(title), content).into_any_element()
}

fn field_label(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .text_size(rems_from_px(12.))
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn format_age(timestamp: u64) -> String {
    let now = crate::ui::sidebar::unix_now();
    format_age_at(
        timestamp as i64,
        now,
        crate::ui::file_pane::local_offset_secs,
    )
}

/// Days count in local calendar days, so "yesterday" means the date before today.
fn format_age_at(timestamp: i64, now: i64, offset_secs: impl Fn(i64) -> i64) -> String {
    if now < timestamp {
        return "added just now".to_string();
    }

    let local_day = |ts: i64| (ts + offset_secs(ts)).div_euclid(86_400);
    let days = local_day(now) - local_day(timestamp);

    if days == 0 {
        "added today".to_string()
    } else if days == 1 {
        "added yesterday".to_string()
    } else if days < 7 {
        format!("added {} days ago", days)
    } else {
        let (y, m, d) = crate::ui::file_pane::unix_to_ymd(timestamp + offset_secs(timestamp));
        let month = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ]
        .get(m.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("?");
        format!("added {} {}, {}", month, d, y)
    }
}

/// Like format_age but without the leading "added " prefix.
fn fmt_relative(timestamp: u64) -> String {
    let raw = format_age(timestamp);
    raw.strip_prefix("added ")
        .map(|s| s.to_string())
        .unwrap_or(raw)
}

/// A list page's title and the count of what it lists.
fn list_title(title: &'static str, count: usize) -> gpui::Div {
    h_flex()
        .gap(rems_from_px(10.))
        .items_center()
        .child(page_title(title))
        .child(count_chip(count))
}

/// A saved snippet: its description, then its content.
fn render_snippet_view(snippet: &Snippet, cx: &App) -> gpui::Div {
    let SnippetBody::Script { content } = &snippet.body;
    let description = snippet
        .description
        .clone()
        .filter(|desc| !desc.is_empty())
        .map(|desc| {
            group(
                "Description",
                vec![controls::block(
                    div()
                        .text_size(rems_from_px(13.))
                        .text_color(crate::theme::text())
                        .child(desc),
                )
                .into_any_element()],
            )
        });
    v_flex().children(description).child(group(
        "Content",
        vec![controls::block(code_block(content, cx)).into_any_element()],
    ))
}

/// Plain "N" count shown next to a page title.
fn count_chip(n: usize) -> impl IntoElement {
    div()
        .text_size(rems_from_px(13.))
        .text_color(crate::theme::text_dim())
        .child(n.to_string())
}

/// Compact "Back" button used in detail headers.
pub(crate) fn back_button<F>(
    id: impl Into<gpui::ElementId>,
    on_click: F,
    cx: &App,
) -> impl IntoElement
where
    F: Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
{
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let fg = theme.foreground;
    let hover_bg = crate::theme::field();
    h_flex()
        .id(id)
        .flex_none()
        .h(controls::button_height())
        .px(rems_from_px(8.))
        .gap(rems_from_px(6.))
        .items_center()
        .rounded(rems_from_px(6.))
        .text_size(rems_from_px(12.5))
        .text_color(muted)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(fg))
        .active(move |s| s.bg(crate::theme::element_active()).text_color(fg))
        .on_click(on_click)
        .child(Icon::new(IconName::ArrowLeft).size(rems_from_px(14.)))
        .child("Back")
}

fn code_block(content: &str, cx: &App) -> impl IntoElement {
    let text_editor = crate::theme::text_editor();

    let lines = content.split('\n').map(|line| {
        h_flex()
            .flex_wrap()
            .items_baseline()
            .min_h(rems_from_px(18.))
            .children(split_variables(line).into_iter().map(|(is_var, text)| {
                if is_var {
                    div()
                        .px(rems_from_px(3.))
                        .rounded(rems_from_px(3.))
                        .bg(crate::theme::element())
                        .text_color(crate::theme::text())
                        .child(SharedString::from(text))
                } else {
                    div()
                        .text_color(text_editor)
                        .child(SharedString::from(text))
                }
            }))
    });

    v_flex()
        .text_size(rems_from_px(13.))
        .line_height(rems_from_px(18.))
        .font_family(Preferences::terminal_font(cx).family())
        .children(lines)
}

/// Split `s` into (is_variable, text) segments. Variables look like `${UPPER_SNAKE}`.
fn split_variables(s: &str) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut buf = String::new();
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'$' && bytes[i + 1] == b'{' {
            if let Some(end_off) = s[i + 2..].find('}') {
                let end = i + 2 + end_off;
                let name = &s[i + 2..end];
                if !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                {
                    if !buf.is_empty() {
                        out.push((false, std::mem::take(&mut buf)));
                    }
                    out.push((true, format!("${{{}}}", name)));
                    i = end + 1;
                    continue;
                }
            }
        }
        let ch = s[i..]
            .chars()
            .next()
            .expect("i stays inside s while the loop runs");
        buf.push(ch);
        i += ch.len_utf8();
    }
    if !buf.is_empty() {
        out.push((false, buf));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_counts_local_calendar_days() {
        // 2024-03-01 00:30 UTC.
        let now = 1_709_253_000;
        let utc = |_| 0;
        assert_eq!(format_age_at(now - 3_600, now, utc), "added yesterday");
        assert_eq!(format_age_at(now - 600, now, utc), "added today");
        // Three hours ahead of UTC, both times fall on 1 March.
        assert_eq!(
            format_age_at(now - 3_600, now, |_| 3 * 3_600),
            "added today"
        );
        assert_eq!(format_age_at(0, now, utc), "added Jan 1, 1970");
    }
}
