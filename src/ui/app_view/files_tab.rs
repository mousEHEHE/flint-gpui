//! What the SFTP tab needs from the window: connections, the source picker and
//! its dialogs.

use super::*;

impl AppView {
    pub(super) fn show_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change_active_tab(self.tabs.len(), cx);
        self.is_files_shown = true;
        self.sync_session_states(cx);
        self.focus_front_tab(window, cx);
        self.open_files_conflict_dialog(cx);
        cx.notify();
    }

    pub(super) fn on_files_event(
        &mut self,
        _: &Entity<FilesView>,
        event: &FilesViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            FilesViewEvent::SourcePickerRequested(pane) => {
                self.show_files_source_picker(*pane, window, cx)
            }
            FilesViewEvent::ConnectRequested { pane, host } => {
                self.open_files_pane(*pane, Some(*host), window, cx)
            }
            FilesViewEvent::HostKeyAccepted {
                entry_id,
                fingerprint,
            } => self.save_host_key(entry_id, fingerprint, cx),
            FilesViewEvent::Status(message) => self.set_status(message.clone(), cx),
            FilesViewEvent::Failed(message) => self.set_error(tr_error(message), cx),
            FilesViewEvent::TransferConflict => self.open_files_conflict_dialog(cx),
        }
    }

    /// Ask about the first file whose name is taken. A question asked while
    /// the tab is not in front waits until it is.
    pub(super) fn open_files_conflict_dialog(&mut self, cx: &mut Context<Self>) {
        if !self.is_files_shown || self.is_vault_locked(cx) {
            return;
        }
        let Some(conflict) = self.files_view.read(cx).pending_conflict().cloned() else {
            return;
        };
        let files_view = self.files_view.downgrade();
        let wh = self.window_handle;
        cx.spawn(async move |_, cx| {
            cx.update_window(wh, |_, window, cx| {
                if window.has_active_dialog(cx) {
                    return;
                }
                window.open_dialog(cx, move |dialog, _, cx| {
                    transfer_conflict_dialog(dialog, &conflict, &files_view, cx)
                });
            })
            .ok();
        })
        .detach();
    }

    fn show_files_source_picker(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_vault_locked(cx) {
            return;
        }
        if let Some(refusal) = self.files_view.read(cx).switch_refusal(pane) {
            self.set_error(refusal, cx);
            return;
        }
        let connected_ids = self.open_host_ids(cx);
        let vault_state = self.vault_state.clone();
        let palette = cx.new(|cx| {
            CommandPalette::new_left_source_picker(vault_state, None, connected_ids, window, cx)
        });
        cx.subscribe_in(
            &palette,
            window,
            move |this, _, event: &CommandPaletteEvent, window, cx| {
                let choice = match event {
                    CommandPaletteEvent::Close => None,
                    CommandPaletteEvent::LeftSourcePicked(choice) => Some(*choice),
                    // The picker lists nothing that emits the other events.
                    _ => return,
                };
                this.command_palette = None;
                this.focus_front_tab(window, cx);
                if let Some(choice) = choice {
                    this.open_files_pane(pane, choice, window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        self.command_palette = Some(palette);
        cx.notify();
    }

    /// Show this computer (`None`) or a saved server in the pane.
    fn open_files_pane(
        &mut self,
        pane: PaneId,
        choice: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = choice else {
            self.files_view
                .update(cx, |files, cx| files.show_local(pane, cx));
            return;
        };
        let Some(vault) = self.vault_state.read(cx).manager() else {
            self.set_error(tr("The vault is locked.").to_string(), cx);
            return;
        };
        // The host may have moved out of a team vault since the pane was opened.
        let Ok(entry) = vault.get_entry(vault.current_id(id)) else {
            return;
        };
        self.connect_with_prompt(entry, ConnectIntent::FilesPane(pane), window, cx);
    }

    pub(super) fn save_host_key(
        &mut self,
        entry_id: &str,
        fingerprint: &str,
        cx: &mut Context<Self>,
    ) {
        let Ok(id) = Uuid::parse_str(entry_id) else {
            return;
        };
        let result = self.vault_state.update(cx, |vs, cx| {
            let result = vs
                .manager_mut()
                .map(|vm| vm.set_entry_host_key(id, fingerprint.to_string()));
            cx.notify();
            result
        });
        if let Some(Err(e)) = result {
            tracing::warn!(?e, "failed to persist trusted host key");
        }
    }
}
