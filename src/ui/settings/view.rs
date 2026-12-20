use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{
    actions, div, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, Window,
};
use gpui_component::{
    input::{InputEvent, InputState, TextareaState},
    searchable_list::SearchableVec,
    select::{SelectEvent, SelectState},
    slider::SliderState,
};
use uuid::Uuid;

use crate::preferences::{Pane, Preferences, DEFAULT_EDITOR_COMMAND};
use crate::ui::sync_service::SyncService;
use crate::ui::update_service::UpdateService;
use crate::ui::VaultState;
use crate::vault::ProxyKind;

use super::appearance::{pane_slider, PANES};
pub(crate) use super::common::back_button;
use super::common::column_page;
use super::keys::PemSource;
use super::proxy::ProxyEditorMode;
use super::shortcuts_pane::ShortcutsPane;
use super::snippets::SnippetEditMode;
use super::sync_pane::SyncPane;
use super::teams_pane::{OpenSync, TeamsPane};
use super::vault_pane::{VaultPane, VaultPaneEvent};
use super::SettingsSection;
use crate::ui::controls::{ListSelect, OpenDropdown, SelectChoice, SelectList};

actions!(settings, [CloseSettings]);

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", CloseSettings, Some("Settings"))]);
    list_terminal_fonts(cx);
    Preferences::flush_on_quit(cx);
}

/// The fonts this machine has. `None` until the list is ready.
pub(crate) struct InstalledTerminalFonts(pub(super) Option<InstalledFonts>);

pub(crate) struct InstalledFonts {
    /// Every family, sorted. Telling a monospaced family apart needs every
    /// face loaded, so the mono pickers offer them all too.
    pub(super) all: Vec<String>,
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
                all.retain(|name| !name.starts_with('.'));
                all.sort();
                all.dedup();
                InstalledFonts { all }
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

#[derive(Clone, Copy)]
pub(super) enum SettingsMode {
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

pub struct SettingsView {
    pub(super) focus_handle: FocusHandle,
    pub(super) vault_state: Entity<VaultState>,
    pub(super) active_section: SettingsSection,
    pub(super) mode: SettingsMode,
    // keys list and detail
    pub(super) selected_key_id: Option<Uuid>,
    pub(super) key_search: Entity<InputState>,
    // add key form
    pub(super) add_name: Entity<InputState>,
    pub(super) add_pem_source: PemSource,
    pub(super) add_file_path: Option<PathBuf>,
    pub(super) add_paste: Entity<TextareaState>,
    pub(super) add_passphrase: Entity<InputState>,
    /// The chosen or pasted key is encrypted, so the passphrase field is
    /// shown and required.
    pub(super) add_encrypted: bool,
    pub(super) add_error: Option<String>,
    // snippet editor
    pub(super) editing_snippet_id: Option<Uuid>,
    pub(super) edit_name: Entity<InputState>,
    pub(super) edit_description: Entity<InputState>,
    pub(super) edit_content: Entity<TextareaState>,
    pub(super) edit_error: Option<String>,
    // snippets list and detail
    pub(super) selected_snippet_id: Option<Uuid>,
    /// True while the user is writing a snippet that is not in the vault yet.
    /// Never true together with a selected snippet.
    pub(super) creating_snippet: bool,
    pub(super) snippet_search: Entity<InputState>,
    pub(super) snippet_view_mode: SnippetEditMode,
    // proxy editor
    pub(super) proxy_editor_mode: ProxyEditorMode,
    pub(super) proxy_kind: ProxyKind,
    pub(super) proxy_name: Entity<InputState>,
    pub(super) proxy_host: Entity<InputState>,
    pub(super) proxy_port: Entity<InputState>,
    pub(super) proxy_user: Entity<InputState>,
    pub(super) proxy_pass: Entity<InputState>,
    pub(super) proxy_error: Option<String>,
    pub(super) editor_command: Entity<InputState>,
    pub(super) vault_pane: Entity<VaultPane>,
    pub(super) sync_pane: Entity<SyncPane>,
    pub(super) teams_pane: Entity<TeamsPane>,
    pub(super) shortcuts_pane: Entity<ShortcutsPane>,
    pub(super) open_dropdown: OpenDropdown,
    pub(super) ui_font_select: ListSelect,
    pub(super) data_font_select: ListSelect,
    pub(super) terminal_font_select: ListSelect,
    /// One slider per pane under "Adjust panes separately".
    pub(super) pane_sliders: Vec<(Pane, Entity<SliderState>)>,
    pub(super) is_pane_translucency_open: bool,
    /// The theme grids show every theme, not just the first few.
    pub(super) is_every_theme_shown: bool,
    /// How the last settings export or import ended.
    pub(super) settings_file_note: Option<Result<String, String>>,
}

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
        cx.subscribe_in(&teams_pane, window, |this, _, _: &OpenSync, window, cx| {
            this.show_section(SettingsSection::Sync, window, cx);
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
        let terminal_font_select = terminal_font_select_state(window, cx);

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
            open_dropdown: OpenDropdown::default(),
            ui_font_select,
            data_font_select,
            terminal_font_select,
            pane_sliders,
            is_pane_translucency_open: false,
            is_every_theme_shown: false,
            settings_file_note: None,
        }
    }

    pub fn active_section(&self) -> SettingsSection {
        self.active_section
    }

    pub fn show_section(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if section != self.active_section {
            self.clear_editors(window, cx);
        }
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
        self.open_dropdown = OpenDropdown::default();
        cx.emit(SettingsViewEvent::SectionShown(section));
        cx.notify();
    }

    /// Drops half-filled forms on leaving a page, so a pasted private key and
    /// its passphrase do not wait in memory and on screen.
    fn clear_editors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [
            &self.add_name,
            &self.add_passphrase,
            &self.edit_name,
            &self.edit_description,
            &self.proxy_name,
            &self.proxy_host,
            &self.proxy_port,
            &self.proxy_user,
            &self.proxy_pass,
        ] {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        for area in [&self.add_paste, &self.edit_content] {
            area.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.add_pem_source = PemSource::File;
        self.add_file_path = None;
        self.add_encrypted = false;
        self.creating_snippet = false;
        self.editing_snippet_id = None;
        self.snippet_view_mode = SnippetEditMode::View;
        self.proxy_error = None;
    }
}

pub(crate) fn terminal_font_select_state<V: 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
) -> ListSelect {
    font_select_state(window, cx, |family, cx| {
        Preferences::update(cx, |prefs| prefs.terminal_font_family = family);
    })
}

/// A searchable font select. `on_pick` gets `None` for the default family.
fn font_select_state<V: 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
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
                let content = self.render_terminal(window, cx);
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
