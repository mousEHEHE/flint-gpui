use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{
    actions, div, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    ScrollHandle, Task, Window,
};
use gpui_component::{
    input::{InputEvent, InputState, TextareaState},
    searchable_list::SearchableVec,
    select::{SelectEvent, SelectState},
    slider::SliderState,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::preferences::{Pane, Preferences, DEFAULT_EDITOR_COMMAND};
use crate::ui::confirm_dialog;
use crate::ui::sync_service::SyncService;
use crate::ui::update_service::UpdateService;
use crate::ui::VaultState;
use crate::vault::{ProxyKind, VaultError, VaultManager};
use crate::{key, trf};

use super::agents_pane::AgentsPane;
use super::appearance::{pane_slider, transparency_slider, PANES};
pub(crate) use super::common::back_button;
use super::common::column_page;
use super::forwards::OpenSession;
use super::highlight_words::HighlightRow;
use super::keys::PemSource;
use super::proxy::ProxyEditorMode;
use super::search;
use super::shortcuts_pane::ShortcutsPane;
use super::snippets::SnippetEditMode;
use super::sync_pane::SyncPane;
use super::teams_pane::{OpenSync, TeamsPane};
use super::vault_pane::{VaultPane, VaultPaneEvent};
use super::SettingsSection;
use crate::ui::controls::{ListSelect, OpenDropdown, SelectChoice, SelectList, TrPlaceholder as _};

actions!(settings, [CloseSettings]);

pub(crate) const KEY_CONTEXT: &str = "Settings";

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", CloseSettings, Some(KEY_CONTEXT))]);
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
    RestoreRequested,
    RunSnippet(Uuid),
    /// Put this key's public half into `authorized_keys` on a host the user picks.
    AddKeyToHost(Uuid),
    /// Added, replaced or removed.
    KeyCertificateChanged(Uuid),
    /// Show the dialog of the newer build.
    ViewUpdate,
    ShowWhatsNew,
    /// Pick a host, then its form.
    NewForward,
    EditHost(Uuid),
    /// Start or stop one of the host's forwards; `forward` is its id.
    ToggleForward {
        host: Uuid,
        forward: String,
    },
}

#[derive(Clone, Copy)]
pub(super) enum SettingsMode {
    Appearance,
    SidebarPanels,
    Terminal,
    Files,
    Security,
    Sync,
    Teams,
    Shortcuts,
    KeysList,
    AddKey,
    Forwards,
    SnippetsList,
    ProxyList,
    ProxyEditor,
    Agents,
    Trash,
    About,
}

pub struct SettingsView {
    pub(super) focus_handle: FocusHandle,
    pub(super) vault_state: Entity<VaultState>,
    pub(super) active_section: SettingsSection,
    pub(super) mode: SettingsMode,
    /// Of the page on screen; a new one for each page, so it opens at its top.
    pub(super) page_scroll: ScrollHandle,
    /// Redraws once the row found by the search is no longer highlighted.
    highlight_task: Option<Task<()>>,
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
    /// What the open snippet or proxy editor started with.
    pub(super) initial_editor: Option<Vec<Zeroizing<String>>>,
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
    /// Why the last restore or delete on the "Recently deleted" page failed.
    pub(super) trash_error: Option<String>,
    pub(super) editor_command: Entity<InputState>,
    #[cfg(unix)]
    pub(super) ssh_agent_path: Entity<InputState>,
    pub(super) vault_pane: Entity<VaultPane>,
    pub(super) sync_pane: Entity<SyncPane>,
    pub(super) teams_pane: Entity<TeamsPane>,
    pub(super) shortcuts_pane: Entity<ShortcutsPane>,
    pub(super) agents_pane: Entity<AgentsPane>,
    pub(super) open_dropdown: OpenDropdown,
    pub(super) highlight_rows: Vec<HighlightRow>,
    pub(super) ui_font_select: ListSelect,
    pub(super) data_font_select: ListSelect,
    pub(super) terminal_font_select: ListSelect,
    pub(super) transparency_slider: Entity<SliderState>,
    /// One slider per pane under "Adjust panes separately".
    pub(super) pane_sliders: Vec<(Pane, Entity<SliderState>)>,
    /// The pages whose "Advanced" rows are shown.
    pub(super) open_advanced: Vec<SettingsSection>,
    /// The theme grids show every theme, not just the first few.
    pub(super) is_every_theme_shown: bool,
    /// How the last settings export or import ended.
    pub(super) settings_file_note: Option<Result<String, String>>,
    /// How the last theme import, copy or share ended.
    pub(super) theme_file_note: Option<Result<String, String>>,
    pub(super) open_sessions: Vec<OpenSession>,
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

        let key_search = cx
            .new(|cx| InputState::new(window, cx).tr_placeholder(key!("Filter keys"), window, cx));

        let snippet_search = cx.new(|cx| {
            InputState::new(window, cx).tr_placeholder(key!("Filter snippets"), window, cx)
        });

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

        #[cfg(unix)]
        let ssh_agent_path = Self::new_ssh_agent_path(window, cx);

        let sync_pane = cx.new(|cx| SyncPane::new(vault_state.clone(), window, cx));
        let teams_pane = cx.new(|cx| TeamsPane::new(vault_state.clone(), window, cx));
        cx.subscribe_in(&teams_pane, window, |this, _, _: &OpenSync, window, cx| {
            this.show_section(SettingsSection::Sync, window, cx);
        })
        .detach();
        let vault_pane = cx.new(|cx| VaultPane::new(vault_state.clone(), window, cx));
        let shortcuts_pane = cx.new(|cx| ShortcutsPane::new(window, cx));
        let agents_pane = cx.new(|cx| AgentsPane::new(vault_state.clone(), cx));
        cx.subscribe(
            &vault_pane,
            |_, _, event: &VaultPaneEvent, cx| match event {
                VaultPaneEvent::LockRequested => cx.emit(SettingsViewEvent::LockRequested),
                VaultPaneEvent::RestoreRequested => cx.emit(SettingsViewEvent::RestoreRequested),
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

        let transparency_slider = transparency_slider(window, cx);
        let pane_sliders = PANES
            .iter()
            .map(|(pane, _)| (*pane, pane_slider(*pane, cx)))
            .collect();

        Self {
            focus_handle,
            vault_state,
            active_section: SettingsSection::Appearance,
            mode: SettingsMode::Appearance,
            page_scroll: ScrollHandle::new(),
            highlight_task: None,
            selected_key_id: None,
            key_search,
            add_name: cx.new(|cx| {
                InputState::new(window, cx).tr_placeholder(key!("e.g. Production key"), window, cx)
            }),
            add_pem_source: PemSource::File,
            add_file_path: None,
            add_paste,
            add_passphrase: cx.new(|cx| InputState::new(window, cx).masked(true)),
            add_encrypted: false,
            add_error: None,
            initial_editor: None,
            editing_snippet_id: None,
            edit_name: cx.new(|cx| {
                InputState::new(window, cx).tr_placeholder(key!("e.g. Restart nginx"), window, cx)
            }),
            edit_description: cx.new(|cx| {
                InputState::new(window, cx).tr_placeholder(
                    key!("Optional one-line description"),
                    window,
                    cx,
                )
            }),
            edit_content,
            edit_error: None,
            selected_snippet_id: None,
            creating_snippet: false,
            snippet_search,
            snippet_view_mode: SnippetEditMode::View,
            proxy_editor_mode: ProxyEditorMode::Add,
            proxy_kind: ProxyKind::Socks5,
            proxy_name: cx.new(|cx| {
                InputState::new(window, cx).tr_placeholder(key!("e.g. Office SOCKS"), window, cx)
            }),
            proxy_host: cx.new(|cx| InputState::new(window, cx).placeholder("127.0.0.1")),
            proxy_port: cx.new(|cx| InputState::new(window, cx).placeholder("1080")),
            proxy_user: cx.new(|cx| InputState::new(window, cx)),
            proxy_pass: cx.new(|cx| InputState::new(window, cx).masked(true)),
            proxy_error: None,
            trash_error: None,
            editor_command,
            #[cfg(unix)]
            ssh_agent_path,
            vault_pane,
            sync_pane,
            teams_pane,
            shortcuts_pane,
            agents_pane,
            open_dropdown: OpenDropdown::default(),
            highlight_rows: Vec::new(),
            ui_font_select,
            data_font_select,
            terminal_font_select,
            transparency_slider,
            pane_sliders,
            open_advanced: Vec::new(),
            is_every_theme_shown: false,
            settings_file_note: None,
            theme_file_note: None,
            open_sessions: Vec::new(),
        }
    }

    pub fn active_section(&self) -> SettingsSection {
        self.active_section
    }

    /// Changes the open vault. `None` once saved, else the text to show.
    pub(super) fn change_vault(
        &self,
        action: &'static str,
        change: impl FnOnce(&mut VaultManager) -> Result<(), VaultError>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let changed = self
            .vault_state
            .update(cx, |vault_state, _| vault_state.manager_mut().map(change));
        let error = changed?.err()?;
        tracing::error!(?error, action, "failed to change the vault");
        Some(trf!("Failed to save: {e}", e = tr_error(&error)))
    }

    /// The fields of the snippet or proxy editor on screen.
    pub(super) fn editor_values(&self, cx: &App) -> Option<Vec<Zeroizing<String>>> {
        let text = |value: gpui::SharedString| Zeroizing::new(value.to_string());
        let is_snippet_open =
            self.creating_snippet || self.snippet_view_mode == SnippetEditMode::Edit;
        match self.mode {
            SettingsMode::SnippetsList if is_snippet_open => Some(vec![
                text(self.edit_name.read(cx).value()),
                text(self.edit_description.read(cx).value()),
                text(self.edit_content.read(cx).value()),
            ]),
            SettingsMode::ProxyEditor => Some(vec![
                text(self.proxy_kind.display_label().into()),
                text(self.proxy_name.read(cx).value()),
                text(self.proxy_host.read(cx).value()),
                text(self.proxy_port.read(cx).value()),
                text(self.proxy_user.read(cx).value()),
                text(self.proxy_pass.read(cx).value()),
            ]),
            _ => None,
        }
    }

    /// A snippet or proxy is half-written. The key form does not count: it is
    /// dropped on purpose, see `clear_editors`.
    pub fn has_unsaved_changes(&self, cx: &App) -> bool {
        has_edits(
            self.initial_editor.as_deref(),
            self.editor_values(cx).as_deref(),
        )
    }

    /// Run `action`, which drops the open editor, after a question when it
    /// has unsaved changes.
    pub(super) fn leave_editor_for(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let has_changes = self.has_unsaved_changes(cx);
        let message = if matches!(self.mode, SettingsMode::ProxyEditor) {
            tr("This proxy has changes that are not saved. They will be lost.")
        } else {
            tr("This snippet has changes that are not saved. They will be lost.")
        };
        confirm_dialog::ask_to_discard(self, has_changes, message, window, cx, action);
    }

    pub fn show_section(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found_row = search::take_requested_row(cx);
        // The page it is already on keeps its open snippet.
        if section == SettingsSection::Snippets && section == self.active_section {
            self.open_section(section, found_row, window, cx);
            return;
        }
        self.leave_editor_for(window, cx, move |this, window, cx| {
            this.open_section(section, found_row, window, cx)
        });
    }

    fn open_section(
        &mut self,
        section: SettingsSection,
        found_row: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if section != self.active_section {
            self.clear_editors(window, cx);
            self.page_scroll = ScrollHandle::new();
        }
        let is_folded = found_row.is_some_and(|label| search::is_advanced(section, label));
        if is_folded && !self.open_advanced.contains(&section) {
            self.open_advanced.push(section);
        }
        search::highlight_row(found_row, self.page_scroll.clone(), cx);
        self.highlight_task = found_row.map(|_| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(search::HIGHLIGHT_TIME).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
        });
        self.active_section = section;
        let page_scroll = self.page_scroll.clone();
        self.shortcuts_pane.update(cx, |pane, cx| {
            pane.stop_recording(cx);
            if found_row.is_some() {
                pane.show_found(page_scroll, window, cx);
            }
        });
        self.mode = match section {
            SettingsSection::SidebarPanels => SettingsMode::SidebarPanels,
            SettingsSection::Files => SettingsMode::Files,
            SettingsSection::Security => SettingsMode::Security,
            SettingsSection::Sync => SettingsMode::Sync,
            SettingsSection::Teams => SettingsMode::Teams,
            SettingsSection::Appearance => SettingsMode::Appearance,
            SettingsSection::Terminal => SettingsMode::Terminal,
            SettingsSection::Shortcuts => SettingsMode::Shortcuts,
            SettingsSection::Keys => SettingsMode::KeysList,
            SettingsSection::Forwards => SettingsMode::Forwards,
            SettingsSection::Snippets => SettingsMode::SnippetsList,
            SettingsSection::Network => SettingsMode::ProxyList,
            SettingsSection::Agents => SettingsMode::Agents,
            SettingsSection::Trash => SettingsMode::Trash,
            SettingsSection::About => SettingsMode::About,
        };
        if matches!(section, SettingsSection::Sync | SettingsSection::Teams) {
            SyncService::global(cx).update(cx, |service, cx| service.refresh_if_stale(cx));
        }
        self.add_error = None;
        self.edit_error = None;
        self.trash_error = None;
        self.open_dropdown = OpenDropdown::default();
        cx.emit(SettingsViewEvent::SectionShown(section));
        cx.notify();
    }

    /// Drops half-filled forms on leaving a page, so a pasted private key or a
    /// typed password does not wait in memory and on screen.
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
        self.initial_editor = None;
        self.highlight_rows.clear();
        self.vault_pane
            .update(cx, |pane, cx| pane.close_forms(window, cx));
        self.sync_pane
            .update(cx, |pane, cx| pane.close_forms(window, cx));
        self.teams_pane
            .update(cx, |pane, cx| pane.close_forms(window, cx));
    }
}

/// `current` is `None` while no editor is open.
fn has_edits(initial: Option<&[Zeroizing<String>]>, current: Option<&[Zeroizing<String>]>) -> bool {
    current.is_some() && current != initial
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
        let scroll = self.page_scroll.clone();
        let body: gpui::AnyElement = match self.mode {
            SettingsMode::Security => column_page(
                "security-page",
                tr("Security"),
                &scroll,
                self.vault_pane.clone(),
            ),
            SettingsMode::Sync => {
                column_page("sync-page", tr("Sync"), &scroll, self.sync_pane.clone())
            }
            SettingsMode::Teams => {
                column_page("teams-page", tr("Teams"), &scroll, self.teams_pane.clone())
            }
            SettingsMode::SidebarPanels => {
                let content = self.render_sidebar_panels(cx);
                column_page(
                    "sidebar-panels-page",
                    tr("Sidebar & panels"),
                    &scroll,
                    content,
                )
            }
            SettingsMode::Files => {
                let content = self.render_files(cx);
                column_page("files-page", tr("Files"), &scroll, content)
            }
            SettingsMode::Appearance => {
                let content = self.render_appearance(window, cx);
                column_page("appearance-page", tr("Appearance"), &scroll, content)
            }
            SettingsMode::Terminal => {
                let content = self.render_terminal(window, cx);
                column_page("terminal-page", tr("Terminal"), &scroll, content)
            }
            SettingsMode::About => {
                let content = self.render_about(cx);
                column_page("about-page", tr("About"), &scroll, content)
            }
            SettingsMode::ProxyList => self.render_proxy(cx).into_any_element(),
            SettingsMode::ProxyEditor => self.render_proxy_editor(cx).into_any_element(),
            SettingsMode::Agents => column_page(
                "agents-page",
                tr("AI agents"),
                &scroll,
                self.agents_pane.clone(),
            ),
            SettingsMode::Trash => self.render_trash(cx).into_any_element(),
            SettingsMode::Shortcuts => self.shortcuts_pane.clone().into_any_element(),
            SettingsMode::KeysList => self.render_keys_list(window, cx),
            SettingsMode::AddKey => self.render_add_key(cx).into_any_element(),
            SettingsMode::Forwards => self.render_forwards(cx),
            SettingsMode::SnippetsList => self.render_snippets_list(window, cx),
        };

        div()
            .size_full()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &CloseSettings, _, cx| {
                cx.emit(SettingsViewEvent::Close);
            }))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_open_editor_with_other_text_has_edits() {
        let text = |value: &str| vec![Zeroizing::new(value.to_string())];
        let (old, new) = (text("uptime"), text("uptime -p"));
        assert!(!has_edits(None, None));
        assert!(!has_edits(Some(&old), None));
        assert!(!has_edits(Some(&old), Some(&old)));
        assert!(has_edits(Some(&old), Some(&new)));
    }
}
