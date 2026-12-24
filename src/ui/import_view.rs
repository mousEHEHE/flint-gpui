//! Dialog content for importing hosts and snippets from `~/.ssh/config`,
//! PuTTY, `termius-export` JSON files (flint's own format) and flint backups.
//! Scans the config and PuTTY on open and loads a file on demand. Rows
//! that are already in the vault start unchecked. The selected ones are
//! written into the vault.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{div, px, App, Context, Entity, EventEmitter, Window};
use gpui_component::{
    checkbox::Checkbox,
    h_flex,
    input::{InputEvent, InputState},
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, Disableable as _,
};
use secrecy::SecretString;
use uuid::Uuid;

use crate::import::{
    backup_host, parse_termius_export, scan_all, ImportSource, ImportedHost, ImportedJump,
    ImportedSnippet, JumpTarget,
};
use crate::preferences::Preferences;
use crate::theme as flint_theme;
use crate::ui::controls::{self, TabStop as _};
use crate::ui::{dialog_max_height, VaultState};
use crate::ui::{rems_from_px, scaled_px};
use crate::vault::backup::{Backup, BackupChoice, BackupError, SealedBackup, BACKUP_EXTENSION};
use crate::vault::{AuthMethod, ServerEntry, ServerEntrySummary, SnippetBody, VaultManager};

/// Whether Termius data was found on this computer, probed once at startup.
pub struct TermiusOnDisk(bool);

impl gpui::Global for TermiusOnDisk {}

pub fn probe_termius(cx: &mut App) {
    cx.spawn(async move |cx| {
        let is_found = cx
            .background_executor()
            .spawn(async { has_installed_termius() })
            .await;
        tracing::debug!(is_found, "probed for installed Termius data");
        cx.update(|cx| cx.set_global(TermiusOnDisk(is_found)));
    })
    .detach();
}

#[cfg(windows)]
fn has_installed_termius() -> bool {
    crate::termius_local::find_leveldb_dir().is_some()
}

// The installed-Termius read is Windows only: see `crate::termius_local`.
#[cfg(not(windows))]
fn has_installed_termius() -> bool {
    false
}

pub fn is_termius_found(cx: &App) -> bool {
    cx.try_global::<TermiusOnDisk>()
        .is_some_and(|found| found.0)
}

pub fn is_termius_offer_shown(cx: &App) -> bool {
    is_termius_found(cx)
        && !cx
            .try_global::<Preferences>()
            .is_some_and(|prefs| prefs.is_termius_offer_retired)
}

pub enum ImportViewEvent {
    Done(ImportCounts),
    Cancelled,
}

struct Candidate {
    host: ImportedHost,
    is_selected: bool,
    /// An entry with the same host:port already exists in the vault.
    is_in_vault: bool,
    /// Key material: inline (Termius) or the `IdentityFile` content, read
    /// once when the candidate is built. `None` = no key or unreadable file.
    key_pem: Option<String>,
    /// Masked passphrase input, present only when the key is encrypted and
    /// the source didn't carry the passphrase. Never asked for otherwise.
    passphrase_input: Option<Entity<InputState>>,
    /// The host's id in the open backup, which is what gets imported.
    backup_id: Option<Uuid>,
}

/// One snippet offered by a loaded export file.
struct SnippetCandidate {
    snippet: ImportedSnippet,
    is_selected: bool,
    /// A snippet with the same name already exists in the vault.
    is_in_vault: bool,
    /// Its id in the open backup.
    backup_id: Option<Uuid>,
}

/// A backup that was picked and waits for its password.
struct LockedBackup {
    sealed: Arc<SealedBackup>,
    password: Entity<InputState>,
    is_opening: bool,
}

/// A backup whose rows are in the list.
struct OpenBackup {
    records: Backup,
    /// What no host row brings along: other keys and proxies, the proxy rule.
    unused: Option<String>,
    is_unused_selected: bool,
}

/// A found host with its key read and checked. Made on a background thread:
/// reading the key touches the disk, and checking it decodes it.
struct LoadedHost {
    host: ImportedHost,
    key_pem: Option<String>,
    /// The key is encrypted and the source did not carry the passphrase.
    needs_passphrase: bool,
}

fn load_host(mut host: ImportedHost) -> LoadedHost {
    let key_pem = take_key_pem(&mut host);
    let needs_passphrase = host.key_passphrase.is_none()
        && key_pem.as_deref().is_some_and(crate::ssh::key_is_encrypted);
    LoadedHost {
        host,
        key_pem,
        needs_passphrase,
    }
}

/// One termius-export file, read and parsed.
struct LoadedFile {
    hosts: Vec<LoadedHost>,
    snippets: Vec<ImportedSnippet>,
    skipped: Vec<String>,
    /// Notes on how complete the read is, such as Termius still running.
    warnings: Vec<String>,
}

/// The error text is user-facing.
fn load_termius_file(path: &Path) -> Result<LoadedFile, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    loaded_file_from_import(parse_termius_export(&text)?, Vec::new())
}

/// Read the installed Termius directly. Same shape as a loaded file so the UI
/// treats both the same way. Windows only: see `crate::termius_local`.
#[cfg(windows)]
fn load_installed_termius() -> Result<LoadedFile, String> {
    let installed = crate::termius_local::import_from_installed_termius()?;
    loaded_file_from_import(installed.import, installed.warnings)
}

fn loaded_file_from_import(
    import: crate::import::TermiusImport,
    warnings: Vec<String>,
) -> Result<LoadedFile, String> {
    Ok(LoadedFile {
        hosts: import.hosts.into_iter().map(load_host).collect(),
        snippets: import.snippets,
        skipped: import.skipped,
        warnings,
    })
}

pub struct ImportView {
    vault_state: Entity<VaultState>,
    candidates: Vec<Candidate>,
    snippets: Vec<SnippetCandidate>,
    /// The scan of the ssh config and PuTTY has not come back yet.
    is_scanning: bool,
    /// User-facing problem with the last "load from file" or import attempt.
    file_error: Option<String>,
    /// Records of the loaded export file that could not be read.
    file_skipped: Vec<String>,
    /// Notes on how complete the last Termius read is.
    file_warnings: Vec<String>,
    locked_backup: Option<LockedBackup>,
    open_backup: Option<OpenBackup>,
    /// A read of the installed Termius is running.
    #[cfg(windows)]
    is_reading_termius: bool,
}

impl EventEmitter<ImportViewEvent> for ImportView {}

impl ImportView {
    pub fn new(
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The scan reads the config, the files it includes and every key
        // file it names, so it runs off the main thread.
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async { scan_all().into_iter().map(load_host).collect::<Vec<_>>() })
                .await;
            this.update_in(cx, |this, window, cx| this.add_scanned(loaded, window, cx))
                .ok();
        })
        .detach();

        Self {
            vault_state,
            candidates: Vec::new(),
            snippets: Vec::new(),
            is_scanning: true,
            file_error: None,
            file_skipped: Vec::new(),
            file_warnings: Vec::new(),
            locked_backup: None,
            open_backup: None,
            #[cfg(windows)]
            is_reading_termius: false,
        }
    }

    fn add_scanned(
        &mut self,
        loaded: Vec<LoadedHost>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = Self::existing_addresses(&self.vault_state, cx);
        let mut candidates: Vec<Candidate> = loaded
            .into_iter()
            .map(|host| Self::make_candidate(host, &existing, window, cx))
            .collect();
        // A file loaded during the scan already has rows: they go last.
        candidates.append(&mut self.candidates);
        self.candidates = candidates;
        self.is_scanning = false;
        cx.notify();
    }

    /// host:port pairs already in the vault. Their candidates start
    /// unchecked so re-imports are ignored by default.
    fn existing_addresses(
        vault_state: &Entity<VaultState>,
        cx: &Context<Self>,
    ) -> Vec<(String, u16)> {
        vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_entries().ok())
            .unwrap_or_default()
            .into_iter()
            .map(|e| (e.host.to_lowercase(), e.port))
            .collect()
    }

    fn make_candidate(
        loaded: LoadedHost,
        existing: &[(String, u16)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Candidate {
        let LoadedHost {
            host,
            key_pem,
            needs_passphrase,
        } = loaded;
        let is_in_vault = existing
            .iter()
            .any(|(h, p)| *h == host.host.to_lowercase() && *p == host.port);
        let passphrase_input = needs_passphrase.then(|| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("key passphrase")
            })
        });
        Candidate {
            is_selected: !is_in_vault,
            host,
            is_in_vault,
            key_pem,
            passphrase_input,
            backup_id: None,
        }
    }

    /// Snippet names already in the vault. Matched with `eq_ignore_ascii_case`,
    /// the rule [`VaultManager::find_snippet_by_name`] uses on import.
    fn existing_snippet_names(vault_state: &Entity<VaultState>, cx: &Context<Self>) -> Vec<String> {
        vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_snippets().ok())
            .unwrap_or_default()
            .into_iter()
            .map(|s| s.name)
            .collect()
    }

    fn selected_count(&self) -> usize {
        self.candidates.iter().filter(|c| c.is_selected).count()
            + self.snippets.iter().filter(|s| s.is_selected).count()
            + usize::from(self.is_unused_selected())
    }

    fn is_unused_selected(&self) -> bool {
        let backup = self.open_backup.as_ref();
        backup.is_some_and(|backup| backup.unused.is_some() && backup.is_unused_selected)
    }

    fn has_unused_row(&self) -> bool {
        let backup = self.open_backup.as_ref();
        backup.is_some_and(|backup| backup.unused.is_some())
    }

    fn toggle_unused(&mut self, cx: &mut Context<Self>) {
        if let Some(backup) = &mut self.open_backup {
            backup.is_unused_selected = !backup.is_unused_selected;
            cx.notify();
        }
    }

    fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(c) = self.candidates.get_mut(ix) {
            c.is_selected = !c.is_selected;
            cx.notify();
        }
    }

    fn toggle_snippet(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(s) = self.snippets.get_mut(ix) {
            s.is_selected = !s.is_selected;
            cx.notify();
        }
    }

    fn set_all(&mut self, is_selected: bool, cx: &mut Context<Self>) {
        for c in &mut self.candidates {
            c.is_selected = is_selected;
        }
        for s in &mut self.snippets {
            s.is_selected = is_selected;
        }
        if let Some(backup) = &mut self.open_backup {
            backup.is_unused_selected = is_selected;
        }
        cx.notify();
    }

    /// Pick a flint backup and ask for its password under the toolbar.
    fn pick_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let handle = rfd::AsyncFileDialog::new()
                .add_filter("flint backup", &[BACKUP_EXTENSION])
                .pick_file()
                .await;
            let Some(handle) = handle else { return };
            let path = handle.path().to_path_buf();
            let sealed = cx
                .background_executor()
                .spawn(async move { SealedBackup::read(&path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                match sealed {
                    Ok(sealed) => this.ask_backup_password(sealed, window, cx),
                    Err(e) => this.file_error = Some(backup_problem(&e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn ask_backup_password(
        &mut self,
        sealed: SealedBackup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Backup password")
        });
        cx.subscribe_in(
            &password,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.open_picked_backup(window, cx);
                }
            },
        )
        .detach();
        password.update(cx, |state, cx| state.focus(window, cx));
        self.file_error = None;
        self.locked_backup = Some(LockedBackup {
            sealed: Arc::new(sealed),
            password,
            is_opening: false,
        });
    }

    fn open_picked_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(locked) = self.locked_backup.as_mut().filter(|b| !b.is_opening) else {
            return;
        };
        locked.is_opening = true;
        self.file_error = None;
        cx.notify();
        let sealed = locked.sealed.clone();
        let picked = sealed.clone();
        let password = SecretString::new(locked.password.read(cx).value().to_string());
        cx.spawn_in(window, async move |this, cx| {
            let opened = cx
                .background_executor()
                .spawn(async move { sealed.open(&password) })
                .await;
            this.update_in(cx, |this, window, cx| {
                // Another file was picked meanwhile.
                let locked = this.locked_backup.as_mut();
                let Some(locked) = locked.filter(|b| Arc::ptr_eq(&b.sealed, &picked)) else {
                    return;
                };
                locked.is_opening = false;
                match opened {
                    Ok(backup) => {
                        this.locked_backup = None;
                        this.add_backup_candidates(backup, window, cx);
                    }
                    Err(e) => this.file_error = Some(backup_problem(&e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opening another backup replaces the rows of the one before.
    fn add_backup_candidates(
        &mut self,
        backup: Backup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.candidates.retain(|c| c.backup_id.is_none());
        self.snippets.retain(|s| s.backup_id.is_none());
        self.open_backup = None;
        let vault_state = self.vault_state.clone();
        let Some(vault) = vault_state.read(cx).manager() else {
            self.file_error = Some(VAULT_LOCKED.to_string());
            return;
        };
        let known = vault.already_here(&backup);
        let unused = unused_summary(
            &backup.unused_names(&known),
            vault.would_take_proxy_rule(&backup),
        );
        for entry in &backup.entries {
            let is_in_vault = known.hosts.contains_key(&entry.id);
            let loaded = LoadedHost {
                host: backup_host(&backup, entry),
                key_pem: None,
                needs_passphrase: false,
            };
            self.candidates.push(Candidate {
                is_selected: !is_in_vault,
                is_in_vault,
                backup_id: Some(entry.id),
                ..Self::make_candidate(loaded, &[], window, cx)
            });
        }
        for snippet in &backup.snippets {
            let SnippetBody::Script { content } = &snippet.body;
            let is_in_vault = known.snippets.contains_key(&snippet.id);
            self.snippets.push(SnippetCandidate {
                snippet: ImportedSnippet {
                    name: snippet.name.clone(),
                    script: content.clone(),
                },
                is_selected: !is_in_vault,
                is_in_vault,
                backup_id: Some(snippet.id),
            });
        }
        if backup.entries.is_empty() && backup.snippets.is_empty() && unused.is_none() {
            self.file_error = Some("The backup holds nothing that is not here yet.".to_string());
        }
        self.open_backup = Some(OpenBackup {
            records: backup,
            is_unused_selected: unused.is_some(),
            unused,
        });
    }

    fn backup_choice(&self) -> BackupChoice {
        let hosts = self.candidates.iter().filter(|c| c.is_selected);
        let snippets = self.snippets.iter().filter(|s| s.is_selected);
        BackupChoice {
            hosts: hosts.filter_map(|c| c.backup_id).collect::<HashSet<_>>(),
            snippets: snippets.filter_map(|s| s.backup_id).collect(),
            has_unused: self.is_unused_selected(),
        }
    }

    /// Pick a termius-export JSON and add its hosts and snippets as
    /// candidates. Picking again replaces the previous file's rows.
    fn pick_termius_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let handle = rfd::AsyncFileDialog::new()
                .add_filter("termius-export JSON", &["json"])
                .pick_file()
                .await;
            let Some(handle) = handle else { return };
            let path = handle.path().to_path_buf();
            let loaded = cx
                .background_executor()
                .spawn(async move { load_termius_file(&path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                match loaded {
                    Ok(file) => this.add_file_candidates(file, window, cx),
                    Err(e) => {
                        // The rows of an earlier file stay, and so does their
                        // skipped line.
                        this.file_error = Some(format!("Could not load export: {e}"));
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Read the Termius installed on this computer and add its hosts and
    /// snippets as candidates. All disk and keychain access runs off the main
    /// thread. Like picking a file, this replaces any previous Termius rows.
    #[cfg(windows)]
    pub fn pick_installed_termius(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A second read would show a second Keychain prompt.
        if self.is_reading_termius {
            return;
        }
        self.is_reading_termius = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async { load_installed_termius() })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.is_reading_termius = false;
                match loaded {
                    Ok(file) => this.add_file_candidates(file, window, cx),
                    Err(e) => {
                        this.file_error = Some(e);
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn add_file_candidates(
        &mut self,
        file: LoadedFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_error = if !file.hosts.is_empty() || !file.snippets.is_empty() {
            None
        } else if file.skipped.is_empty() {
            Some("The export file contains no hosts or snippets.".to_string())
        } else {
            Some("The export file contains no hosts or snippets that could be read.".to_string())
        };
        if !file.skipped.is_empty() {
            tracing::warn!(skipped = ?file.skipped, "termius export: some records were skipped");
        }
        self.file_skipped = file.skipped;
        self.file_warnings = file.warnings;
        self.candidates
            .retain(|c| c.host.source != ImportSource::Termius);
        let existing = Self::existing_addresses(&self.vault_state, cx);
        let new: Vec<Candidate> = file
            .hosts
            .into_iter()
            .map(|h| Self::make_candidate(h, &existing, window, cx))
            .collect();
        self.candidates.extend(new);

        let existing_names = Self::existing_snippet_names(&self.vault_state, cx);
        self.snippets.retain(|s| s.backup_id.is_some());
        self.snippets
            .extend(file.snippets.into_iter().map(|snippet| {
                let is_in_vault = existing_names
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&snippet.name));
                SnippetCandidate {
                    snippet,
                    is_selected: !is_in_vault,
                    is_in_vault,
                    backup_id: None,
                }
            }));
        cx.notify();
    }

    fn import_selected(&mut self, cx: &mut Context<Self>) {
        // (host, pem, passphrase) per selected row. The passphrase inputs are
        // read here, outside the vault borrow.
        let selected: Vec<(ImportedHost, Option<String>, Option<String>)> = self
            .candidates
            .iter()
            .filter(|c| c.is_selected && c.backup_id.is_none())
            .map(|c| {
                let passphrase = c.host.key_passphrase.clone().or_else(|| {
                    c.passphrase_input
                        .as_ref()
                        .map(|i| i.read(cx).value().to_string())
                        .filter(|v| !v.is_empty())
                });
                (c.host.clone(), c.key_pem.clone(), passphrase)
            })
            .collect();

        let snippets: Vec<ImportedSnippet> = self
            .snippets
            .iter()
            .filter(|s| s.is_selected && s.backup_id.is_none())
            .map(|s| s.snippet.clone())
            .collect();

        let choice = self.backup_choice();
        let backup = self.open_backup.as_ref().map(|open| &open.records);
        let counts = self.vault_state.update(cx, |vs, _| {
            let Some(vm) = vs.manager_mut() else {
                tracing::error!("import attempted with a locked vault");
                return None;
            };
            Some(write_all(vm, &selected, &snippets, backup, &choice))
        });

        // Closing with "Imported 0 hosts." would read as a success.
        let Some(counts) = counts else {
            self.file_error = Some(VAULT_LOCKED.to_string());
            cx.notify();
            return;
        };
        if selected
            .iter()
            .any(|(host, ..)| host.source == ImportSource::Termius)
        {
            Preferences::update(cx, |prefs| prefs.is_termius_offer_retired = true);
        }
        cx.emit(ImportViewEvent::Done(counts));
    }
}

const VAULT_LOCKED: &str = "The vault is locked. Unlock it and try again.";

fn backup_problem(error: &BackupError) -> String {
    format!("Could not open the backup: {error}.")
}

/// The secondary text of the "Other keys and proxies" row, or `None` without such a row.
fn unused_summary(names: &[&str], has_proxy_rule: bool) -> Option<String> {
    let mut parts: Vec<&str> = names.to_vec();
    if has_proxy_rule {
        parts.push("the default proxy setting");
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Counts for the status line after an import.
#[derive(Default)]
pub struct ImportCounts {
    added: usize,
    /// Snippets created. One whose name was already taken is left alone and
    /// not counted.
    snippets_added: usize,
    /// Hosts whose key could not be read or decoded. Those were imported
    /// with fallback auth.
    keys_failed: usize,
    /// `ProxyJump`s that could not be turned into a link: those hosts were
    /// imported as direct connections.
    jumps_skipped: usize,
    /// Keys and proxies a backup brought, also the ones its hosts use.
    keys_added: usize,
    proxies_added: usize,
    /// Hosts of a backup whose key it does not hold.
    keys_missing: usize,
    /// Forwards of a backup that no longer start by themselves.
    autostarts_off: usize,
    /// Why the vault file could not be written. The entries are in the
    /// running vault either way; this says they were not persisted.
    save_error: Option<String>,
}

impl ImportCounts {
    /// The status line, and whether it is a problem to look at.
    pub fn message(&self) -> (String, bool) {
        let hosts = plural(self.added, "host");
        // A failed save still leaves the hosts in the running vault.
        // Say so, or the list and the status line disagree.
        let mut message = match &self.save_error {
            Some(error) => format!(
                "Imported {hosts}, but the vault could not be saved ({error}). \
                 They will be gone on restart."
            ),
            None => format!("Imported {hosts}."),
        };
        let mut add = |count: usize, noun: &str, rest: &str| {
            if count > 0 {
                message.push_str(&format!(" {} {rest}", plural(count, noun)));
            }
        };
        add(self.snippets_added, "snippet", "added.");
        add(self.keys_added, "key", "added.");
        // Not "proxys".
        match self.proxies_added {
            1 => add(1, "proxy", "added."),
            count => add(count, "proxie", "added."),
        }
        add(self.autostarts_off, "forward", "set to be started by hand.");
        add(
            self.keys_failed,
            "key file",
            "could not be read. Set the credentials by hand.",
        );
        add(
            self.keys_missing,
            "host",
            "had a key that is not in the backup. Set the credentials by hand.",
        );
        add(
            self.jumps_skipped,
            "ProxyJump",
            "could not be linked. Those hosts connect directly.",
        );
        let has_problem = self.save_error.is_some()
            || self.keys_failed + self.keys_missing + self.jumps_skipped > 0;
        (message, has_problem)
    }
}

/// The rows of the other sources, then those of the backup, saved once.
fn write_all(
    vm: &mut VaultManager,
    selected: &[(ImportedHost, Option<String>, Option<String>)],
    snippets: &[ImportedSnippet],
    backup: Option<&Backup>,
    choice: &BackupChoice,
) -> ImportCounts {
    let mut counts = ImportCounts::default();
    let saved = vm.batch(|vm| {
        counts = write_selected(vm, selected, snippets);
        let Some(backup) = backup else { return };
        // Its save waits for the batch, so the error comes from there.
        let (brought, _) = vm.import_backup(backup, choice);
        counts.added += brought.hosts;
        counts.snippets_added += brought.snippets;
        counts.jumps_skipped += brought.jumps_lost;
        counts.keys_added = brought.keys;
        counts.proxies_added = brought.proxies;
        counts.keys_missing = brought.keys_missing;
        counts.autostarts_off = brought.autostarts_off;
    });
    if let Err(e) = saved {
        tracing::error!(?e, added = counts.added, "failed to save after an import");
        counts.save_error = Some(e.to_string());
    }
    counts
}

/// Write every selected row into the vault in one batch, then link the
/// `ProxyJump`s. Snippets go first so a host's startup snippet can resolve to
/// one the same file brought in. The batch only defers the file write: on a
/// save failure the records are still in the running vault, so the counts
/// stand and `save_error` carries the reason they will not survive a restart.
fn write_selected(
    vm: &mut VaultManager,
    selected: &[(ImportedHost, Option<String>, Option<String>)],
    snippets: &[ImportedSnippet],
) -> ImportCounts {
    let now = crate::ui::sidebar::unix_now();
    // Local user as the fallback login when the source names none.
    let default_user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "root".to_string());

    let mut counts = ImportCounts::default();
    // Vault id of each row's new entry, in the same order, so the jump-host
    // pass can find the row a `ProxyJump` names.
    let mut created: Vec<Option<Uuid>> = Vec::with_capacity(selected.len());

    // One encrypt + atomic write for the whole import: every record method
    // saves on its own, and an import touches dozens of them.
    let write = vm.batch(|vm| {
        for snippet in snippets {
            if vm.find_snippet_by_name(&snippet.name).is_some() {
                continue;
            }
            let body = SnippetBody::Script {
                content: snippet.script.clone(),
            };
            match vm.add_snippet(snippet.name.clone(), None, body) {
                Ok(_) => counts.snippets_added += 1,
                Err(e) => tracing::error!(?e, name = snippet.name, "failed to add snippet"),
            }
        }

        for (host, pem, passphrase) in selected {
            let auth = resolve_auth(
                vm,
                host,
                pem.as_deref(),
                passphrase.clone(),
                &mut counts.keys_failed,
            );
            let (group, tags) = resolve_group_and_tags(vm, host);
            let entry = ServerEntry {
                id: Uuid::new_v4(),
                label: host.label.clone(),
                host: host.host.clone(),
                port: host.port,
                username: host
                    .username
                    .clone()
                    .unwrap_or_else(|| default_user.clone()),
                auth,
                notes: Some(format!("Imported from {}", host.source.display_label())),
                os: host.os.clone(),
                last_opened_at: None,
                host_key_fingerprint: None,
                last_remote_dir: None,
                last_local_dir: None,
                group,
                tags,
                proxy: crate::vault::ProxyChoice::Default,
                // Linked in a second pass: a `ProxyJump` may name a host
                // defined further down the config, which has no vault id
                // before every entry exists.
                jump_host: None,
                forwards: Vec::new(),
                startup_snippet: host
                    .startup_snippet
                    .as_deref()
                    .and_then(|name| vm.find_snippet_by_name(name)),
                snippets: Vec::new(),
                forward_agent: host.forward_agent,
                proxy_command: host.proxy_command.clone(),
                color: None,
                totp: None,
                is_tmux: false,
                created_at: now,
                updated_at: now,
            };
            let entry_id = entry.id;
            match vm.add_entry(entry) {
                Ok(()) => {
                    counts.added += 1;
                    created.push(Some(entry_id));
                }
                Err(e) => {
                    tracing::error!(?e, host = host.host, "failed to add imported entry");
                    created.push(None);
                }
            }
        }
        counts.jumps_skipped = link_jump_hosts(vm, selected, &created);
    });

    if let Err(e) = write {
        tracing::error!(
            ?e,
            added = counts.added,
            "failed to write the vault after import"
        );
        counts.save_error = Some(e.to_string());
    }
    counts
}

/// How many skipped records the dialog names before it only counts them.
const SKIPPED_NAMED_MAX: usize = 5;

/// "1 host", "3 hosts". Only for nouns that take a plain "s".
pub(crate) fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        return format!("1 {noun}");
    }
    format!("{count} {noun}s")
}

/// The "Skipped N records: ..." line under the header, or `None` when the
/// file was read in full.
fn skipped_summary(skipped: &[String]) -> Option<String> {
    if skipped.is_empty() {
        return None;
    }
    let named = skipped
        .iter()
        .take(SKIPPED_NAMED_MAX)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let rest = skipped.len().saturating_sub(SKIPPED_NAMED_MAX);
    let more = if rest == 0 {
        String::new()
    } else {
        format!(", and {rest} more")
    };
    Some(format!(
        "Skipped {} in the export file: {named}{more}.",
        plural(skipped.len(), "record")
    ))
}

/// Key material for a row: inline (Termius) or read from its identity file.
///
/// Every host without an `IdentityFile` shares the default key. An encrypted
/// one would put the same passphrase field on each of those rows, and such a
/// key is normally unlocked by the agent. A key in a format we cannot decode
/// would count as a lost key on each row. So the default key is kept only
/// when it is usable as it is; otherwise the host is left to the agent.
fn take_key_pem(host: &mut ImportedHost) -> Option<String> {
    let key_pem = host.key_pem.clone().or_else(|| {
        host.identity_file
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
    });
    let is_usable = key_pem
        .as_deref()
        .is_some_and(crate::ssh::key_decodes_without_passphrase);
    if host.is_default_identity && !is_usable {
        host.identity_file = None;
        host.is_default_identity = false;
        return None;
    }
    key_pem
}

/// Does a row with no usable key and no stored password go to the SSH agent?
/// That is what `ssh` does for an ssh config host, and a Termius host with no
/// credentials says the same. PuTTY sessions keep the empty password, which
/// ends in a password prompt.
fn falls_back_to_agent(host: &ImportedHost) -> bool {
    host.password.is_none() && host.source != ImportSource::Putty
}

/// Name for the vault copy of a row's key: the name the source gave it, the
/// file name of a default key (every row shares that one), or the row's label.
fn imported_key_name(host: &ImportedHost) -> String {
    if let Some(name) = &host.key_name {
        return name.clone();
    }
    let default_key_name = host
        .identity_file
        .as_ref()
        .filter(|_| host.is_default_identity)
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned());
    default_key_name.unwrap_or_else(|| format!("{} (imported)", host.label))
}

/// Auth for one imported row: the key, then the stored password, then the
/// agent, then an empty password (PuTTY only, see `falls_back_to_agent`).
/// `keys_failed` counts rows that carried key material we could not use.
fn resolve_auth(
    vm: &mut VaultManager,
    host: &ImportedHost,
    pem: Option<&str>,
    passphrase: Option<String>,
    keys_failed: &mut usize,
) -> AuthMethod {
    let fallback = || match &host.password {
        Some(password) => AuthMethod::Password(password.clone()),
        None if falls_back_to_agent(host) => AuthMethod::Agent,
        None => AuthMethod::Password(String::new()),
    };
    let Some(pem) = pem else {
        // An identity file that could not be read still counts as a lost key.
        if host.identity_file.is_some() {
            *keys_failed += 1;
        }
        return fallback();
    };
    match vm.add_key_dedup(imported_key_name(host), pem.to_string(), passphrase) {
        Ok(key_id) => AuthMethod::PrivateKey { key_id },
        Err(e) => {
            // Wrong or missing passphrase, or an unparseable key: import the
            // host anyway with fallback auth.
            tracing::warn!(host = host.host, error = %e, "could not import key");
            *keys_failed += 1;
            fallback()
        }
    }
}

/// Resolve the folder path / tag names of an imported host to vault ids,
/// creating missing groups/tags on the way.
fn resolve_group_and_tags(vm: &mut VaultManager, host: &ImportedHost) -> (Option<Uuid>, Vec<Uuid>) {
    let mut group = None;
    for name in &host.group_path {
        match vm.find_or_create_group(name, group) {
            Ok(id) => group = Some(id),
            Err(e) => {
                tracing::warn!(group = name, error = %e, "could not create group");
                break;
            }
        }
    }
    let mut tags = Vec::new();
    for name in &host.tags {
        match vm.find_or_create_tag(name) {
            Ok(id) => tags.push(id),
            Err(e) => tracing::warn!(tag = name, error = %e, "could not create tag"),
        }
    }
    (group, tags)
}

/// Apply the `ProxyJump` links the ssh config declared, now that every
/// imported host has a vault id. Returns how many hops were dropped. Those
/// hosts stay direct, so the user has to be told.
fn link_jump_hosts(
    vm: &mut VaultManager,
    selected: &[(ImportedHost, Option<String>, Option<String>)],
    created: &[Option<Uuid>],
) -> usize {
    let entries = vm.list_entries().unwrap_or_default();
    let mut skipped = 0usize;

    for ((host, _, _), entry_id) in selected.iter().zip(created) {
        let Some(entry_id) = *entry_id else { continue };
        let target = match &host.jump {
            None => continue,
            Some(ImportedJump::MultiHop(raw)) | Some(ImportedJump::Malformed(raw)) => {
                tracing::warn!(host = host.label, jump = raw, "ProxyJump cannot be linked");
                skipped += 1;
                continue;
            }
            Some(ImportedJump::Single(target)) => target,
        };
        let Some(jump_id) = find_jump_entry(&entries, target) else {
            tracing::warn!(
                host = host.label,
                jump = target.name,
                "ProxyJump names a host that is not in the vault",
            );
            skipped += 1;
            continue;
        };
        if let Err(e) = vm.set_entry_jump_host(entry_id, Some(jump_id)) {
            tracing::warn!(host = host.label, error = %e, "could not link jump host");
            skipped += 1;
        }
    }
    skipped
}

/// Match a `ProxyJump` hop to a vault entry: by the alias first (it becomes
/// the imported host's label), then by the address it resolves to.
fn find_jump_entry(entries: &[ServerEntrySummary], target: &JumpTarget) -> Option<Uuid> {
    entries
        .iter()
        .find(|e| e.label == target.name)
        .or_else(|| {
            entries
                .iter()
                .find(|e| e.host.eq_ignore_ascii_case(&target.host) && e.port == target.port)
        })
        .map(|e| e.id)
}

impl Render for ImportView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (danger, warning) = (theme.danger, theme.warning);
        let host_count = self.candidates.len();
        let snippet_count = self.snippets.len();
        let total = host_count + snippet_count + usize::from(self.has_unused_row());
        let selected = self.selected_count();

        let summary = if total == 0 && self.is_scanning {
            "Looking for hosts in ~/.ssh/config and PuTTY sessions…".to_string()
        } else if total == 0 {
            "Nothing in ~/.ssh/config or PuTTY. \
             You can still load a flint backup or a termius-export JSON file."
                .to_string()
        } else if snippet_count == 0 {
            format!(
                "Found {}. Hosts already in the vault are unchecked.",
                plural(host_count, "host")
            )
        } else {
            format!(
                "Found {} and {}. The ones already in the vault are unchecked.",
                plural(host_count, "host"),
                plural(snippet_count, "snippet")
            )
        };

        let mut card = v_flex()
            .max_h(dialog_max_height(window))
            .gap(rems_from_px(12.))
            .child(
                v_flex()
                    .gap(rems_from_px(2.))
                    .child(controls::dialog_title("Import"))
                    .child(controls::description_text(summary)),
            );

        let mut notes: Vec<gpui::AnyElement> = Vec::new();
        if let Some(error) = &self.file_error {
            notes.push(controls::status_line(error.clone(), danger).into_any_element());
        }
        for note in &self.file_warnings {
            notes.push(controls::status_line(note.clone(), warning).into_any_element());
        }
        if let Some(summary) = skipped_summary(&self.file_skipped) {
            notes.push(controls::status_line(summary, warning).into_any_element());
        }
        if !notes.is_empty() {
            card = card.child(v_flex().gap(rems_from_px(4.)).children(notes));
        }

        card = card.child(self.render_toolbar(total, selected, cx));
        if let Some(locked) = &self.locked_backup {
            card = card.child(render_password_row(locked, cx));
        }

        if total > 0 {
            let list_items = self.render_rows(cx);
            card = card.child(
                v_flex()
                    .id("import-list")
                    // What the dialog can spare once the heading, the toolbar,
                    // the footer buttons and the card's own padding have taken
                    // their share. A fixed cap overflows a short window.
                    .max_h((dialog_max_height(window) - scaled_px(px(140.), cx)).max(px(120.)))
                    .overflow_y_scroll()
                    .gap(rems_from_px(flint_theme::row_gap()))
                    .children(list_items),
            );
        }

        let cancel =
            controls::quiet_button("import-cancel", if total == 0 { "Close" } else { "Cancel" })
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(ImportViewEvent::Cancelled);
                }));
        let confirm = (total > 0).then(|| {
            controls::primary_button("import-confirm", format!("Import {selected}"))
                .disabled(selected == 0)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.import_selected(cx);
                }))
        });

        card.child(controls::dialog_footer(cancel, div().children(confirm)))
    }
}

impl ImportView {
    /// "Select all" on the left, the file sources on the right.
    fn render_toolbar(
        &self,
        total: usize,
        selected: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let select_all = (total > 0).then(|| {
            Checkbox::new("import-all")
                .checked(selected == total)
                .label("Select all")
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    this.set_all(*checked, cx);
                }))
        });
        let mut actions = h_flex().gap(rems_from_px(6.));
        // Reading an installed Termius only works on Windows: see
        // `crate::termius_local`. Elsewhere, only the file import is offered.
        #[cfg(windows)]
        {
            actions = actions.child(
                controls::quiet_button(
                    "import-termius-installed",
                    "Import from Termius on this computer",
                )
                .loading(self.is_reading_termius)
                .disabled(self.is_reading_termius)
                .tooltip(
                    "Read the Termius installed here directly. \
                     Needs access to its data and the system keychain.",
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.pick_installed_termius(window, cx);
                })),
            );
        }
        actions = actions.child(
            controls::quiet_button("import-termius-file", "Load termius-export JSON…")
                .tooltip("flint's own termius-export JSON format.")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.pick_termius_file(window, cx);
                })),
        );
        actions = actions.child(
            controls::quiet_button("import-backup-file", "Load flint backup…")
                .tooltip("A file made with \"Export to a file\" in the settings.")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.pick_backup(window, cx);
                })),
        );
        h_flex()
            .px(rems_from_px(ROW_PADDING))
            .items_center()
            .justify_between()
            .child(div().children(select_all))
            .child(actions)
    }

    /// The hosts by source, then the snippets, each source under its label.
    fn render_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let muted = cx.theme().muted_foreground;
        let warning = cx.theme().warning;
        let mut list_items: Vec<gpui::AnyElement> = Vec::new();
        let mut previous_source = None;
        for (ix, c) in self.candidates.iter().enumerate() {
            if previous_source != Some(c.host.source) {
                list_items.push(section_head(
                    c.host.source.display_label(),
                    previous_source.is_none(),
                ));
                previous_source = Some(c.host.source);
            }
            let addr = format!(
                "{}{}:{}",
                c.host
                    .username
                    .as_deref()
                    .map(|u| format!("{u}@"))
                    .unwrap_or_default(),
                c.host.host,
                c.host.port,
            );
            let name = if c.host.label.is_empty() {
                c.host.host.clone()
            } else {
                c.host.label.clone()
            };
            let jump_badge = match &c.host.jump {
                None => None,
                Some(ImportedJump::Single(target)) => Some((format!("via {}", target.name), muted)),
                Some(ImportedJump::MultiHop(_)) => {
                    Some(("multi-hop jump skipped".to_string(), warning))
                }
                Some(ImportedJump::Malformed(_)) => {
                    Some(("jump not understood".to_string(), warning))
                }
            };

            // Only a backup's rows name a key without carrying it.
            let has_backup_key = c.backup_id.is_some() && c.host.key_name.is_some();
            // A backup may come from someone else, and the command runs here.
            let command = c.host.proxy_command.clone();
            let command = command.filter(|_| c.backup_id.is_some());
            let check = Checkbox::new(("import-check", ix)).checked(c.is_selected);
            let row = list_row(("import-row", ix), check, name, addr, true)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx)))
                .when(!c.host.group_path.is_empty(), |el| {
                    el.child(badge(&c.host.group_path.join(" / "), muted))
                })
                .children(c.host.tags.iter().map(|t| badge(&format!("#{t}"), muted)))
                .when(
                    has_backup_key || c.key_pem.is_some() || c.host.identity_file.is_some(),
                    |el| {
                        // A default key shows its file name, so it is clear
                        // which key is copied into the vault.
                        let text = if c.host.is_default_identity {
                            imported_key_name(&c.host)
                        } else {
                            "key".to_string()
                        };
                        el.child(badge(&text, muted))
                    },
                )
                .when(
                    !has_backup_key && c.key_pem.is_none() && falls_back_to_agent(&c.host),
                    |el| el.child(badge("agent", muted)),
                )
                .when_some(command, |el, command| {
                    el.child(
                        div()
                            .id(("import-command", ix))
                            .child(badge("runs a local command", warning))
                            .tooltip(move |window, cx| {
                                Tooltip::new(command.clone()).build(window, cx)
                            }),
                    )
                })
                .when_some(c.host.startup_snippet.as_deref(), |el, name| {
                    el.child(badge(&format!("startup: {name}"), muted))
                })
                .when_some(jump_badge, |el, (text, color)| {
                    el.child(badge(&text, color))
                })
                .when(c.is_in_vault, |el| el.child(exists_marker(cx)));

            // The only place this dialog asks for a passphrase: under
            // the row of an encrypted key whose passphrase is not known.
            let passphrase_row =
                c.passphrase_input
                    .as_ref()
                    .filter(|_| c.is_selected)
                    .map(|input| {
                        h_flex()
                            .pl(rems_from_px(ROW_PADDING + 24.))
                            .pr(rems_from_px(ROW_PADDING))
                            .py(rems_from_px(4.))
                            .gap(rems_from_px(8.))
                            .items_center()
                            .child(
                                div()
                                    .text_size(rems_from_px(12.))
                                    .text_color(flint_theme::muted_gray())
                                    .child("Passphrase"),
                            )
                            .child(div().flex_1().child(controls::text_field(input)))
                    });

            list_items.push(
                v_flex()
                    .child(row)
                    .children(passphrase_row)
                    .into_any_element(),
            );
        }

        if !self.snippets.is_empty() {
            list_items.push(section_head("Snippets", self.candidates.is_empty()));
        }
        for (ix, c) in self.snippets.iter().enumerate() {
            let preview = c.snippet.script.lines().next().unwrap_or_default().trim();
            let row = list_row(
                ("import-snippet-row", ix),
                Checkbox::new(("import-snippet-check", ix)).checked(c.is_selected),
                c.snippet.name.clone(),
                preview.to_string(),
                false,
            )
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_snippet(ix, cx)))
            .when(c.is_in_vault, |el| el.child(exists_marker(cx)));
            list_items.push(row.into_any_element());
        }
        let backup = self.open_backup.as_ref();
        if let Some((backup, names)) = backup.and_then(|b| Some((b, b.unused.clone()?))) {
            let is_first = self.candidates.is_empty() && self.snippets.is_empty();
            list_items.push(section_head("Not used by a host", is_first));
            let row = list_row(
                "import-unused-row",
                Checkbox::new("import-unused-check").checked(backup.is_unused_selected),
                "Other keys and proxies".to_string(),
                names,
                false,
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_unused(cx)));
            list_items.push(row.into_any_element());
        }
        list_items
    }
}

fn render_password_row(locked: &LockedBackup, cx: &mut Context<ImportView>) -> impl IntoElement {
    let is_opening = locked.is_opening;
    h_flex()
        .px(rems_from_px(ROW_PADDING))
        .gap(rems_from_px(8.))
        .items_center()
        .child(
            div()
                .flex_1()
                .child(controls::text_field(&locked.password).mask_toggle()),
        )
        .child(
            controls::quiet_button("import-backup-open", "Open")
                .loading(is_opening)
                .disabled(is_opening)
                .on_click(cx.listener(|this, _, window, cx| this.open_picked_backup(window, cx))),
        )
}

/// A row's own side padding, so the toolbar and the labels line up with it.
const ROW_PADDING: f32 = 8.;

/// One selectable row: name, then the dim secondary text (mono for data).
fn list_row(
    id: impl Into<gpui::ElementId>,
    check: Checkbox,
    name: String,
    secondary: String,
    is_data: bool,
) -> gpui::Stateful<gpui::Div> {
    h_flex()
        .id(id)
        // The row is the tab stop, not its box.
        .tab_stop_ring()
        .w_full()
        .min_h(rems_from_px(flint_theme::row_height_compact()))
        .px(rems_from_px(ROW_PADDING))
        .gap(rems_from_px(8.))
        .items_center()
        .rounded(rems_from_px(flint_theme::row_radius()))
        .cursor_pointer()
        .hover(|s| s.bg(flint_theme::row_hover()))
        .child(check.tab_stop(false))
        .child(
            div()
                .flex_none()
                .max_w(rems_from_px(160.))
                .text_size(rems_from_px(13.))
                .text_color(flint_theme::text())
                .truncate()
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(rems_from_px(11.5))
                .text_color(flint_theme::text_dim())
                .when(is_data, |el| el.font_family(flint_theme::mono_font()))
                .truncate()
                .child(secondary),
        )
}

/// Small row metadata ("key", "#tag", group path) as plain coloured text.
fn badge(text: &str, color: gpui::Hsla) -> gpui::AnyElement {
    div()
        .flex_none()
        .text_size(rems_from_px(11.))
        .text_color(color)
        .child(text.to_string())
        .into_any_element()
}

/// A soft warning chip, so a row that is already in the vault stands out
/// from its metadata.
fn exists_marker(cx: &Context<ImportView>) -> gpui::AnyElement {
    let warning = cx.theme().warning;
    div()
        .flex_none()
        .h(rems_from_px(16.))
        .px(rems_from_px(6.))
        .flex()
        .items_center()
        .rounded(rems_from_px(flint_theme::control_radius()))
        .bg(warning.opacity(0.12))
        .text_size(rems_from_px(11.))
        .text_color(warning)
        .child("exists")
        .into_any_element()
}

fn section_head(label: &str, is_first: bool) -> gpui::AnyElement {
    controls::group_label(label)
        .mx(rems_from_px(ROW_PADDING))
        .mb(rems_from_px(2.))
        .when(!is_first, |el| el.mt(rems_from_px(10.)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::ProxyChoice;

    fn summary(label: &str, host: &str, port: u16) -> ServerEntrySummary {
        ServerEntrySummary {
            id: Uuid::new_v4(),
            label: label.to_string(),
            host: host.to_string(),
            port,
            username: "deploy".to_string(),
            os: None,
            last_opened_at: None,
            group_name: None,
            tag_names: Vec::new(),
            proxy: ProxyChoice::Default,
            team_name: None,
        }
    }

    fn target(name: &str, host: &str, port: u16) -> JumpTarget {
        JumpTarget {
            name: name.to_string(),
            host: host.to_string(),
            port,
            username: None,
        }
    }

    fn test_vault(dir: &tempfile::TempDir) -> VaultManager {
        VaultManager::create_with_params(
            &dir.path().join("vault.bin"),
            &secrecy::SecretString::new("pw".to_string()),
            crate::vault::format::KdfParams {
                m_cost: 8,
                t_cost: 1,
                p_cost: 1,
            },
        )
        .unwrap()
        .0
    }

    #[test]
    fn plural_adds_an_s_except_for_one() {
        assert_eq!(plural(0, "host"), "0 hosts");
        assert_eq!(plural(1, "host"), "1 host");
        assert_eq!(plural(2, "snippet"), "2 snippets");
    }

    #[test]
    fn skipped_summary_names_records_and_counts_the_overflow() {
        assert_eq!(skipped_summary(&[]), None);

        let two = vec![
            "host \"a\" (no address)".to_string(),
            "key #2 (missing field `pem`)".to_string(),
        ];
        assert_eq!(
            skipped_summary(&two).unwrap(),
            "Skipped 2 records in the export file: host \"a\" (no address), \
             key #2 (missing field `pem`)."
        );
        assert_eq!(
            skipped_summary(&two[..1]).unwrap(),
            "Skipped 1 record in the export file: host \"a\" (no address)."
        );

        let many: Vec<String> = (1..=8).map(|n| format!("host #{n} (bad)")).collect();
        let summary = skipped_summary(&many).unwrap();
        assert!(summary.starts_with("Skipped 8 records in"), "{summary}");
        assert!(summary.contains("host #5 (bad), and 3 more."), "{summary}");
        assert!(!summary.contains("host #6"), "{summary}");
    }

    fn termius_host(label: &str, startup_snippet: Option<&str>) -> ImportedHost {
        ImportedHost {
            label: label.to_string(),
            host: format!("{label}.example.com"),
            port: 22,
            username: Some("deploy".to_string()),
            identity_file: None,
            is_default_identity: false,
            key_pem: None,
            key_name: None,
            key_passphrase: None,
            password: Some("pw".to_string()),
            os: None,
            group_path: Vec::new(),
            tags: Vec::new(),
            startup_snippet: startup_snippet.map(str::to_string),
            jump: None,
            forward_agent: false,
            proxy_command: None,
            source: ImportSource::Termius,
        }
    }

    fn ssh_config_host(
        identity_file: Option<std::path::PathBuf>,
        is_default: bool,
    ) -> ImportedHost {
        ImportedHost {
            identity_file,
            is_default_identity: is_default,
            password: None,
            source: ImportSource::SshConfig,
            ..termius_host("web", None)
        }
    }

    #[test]
    fn an_ssh_config_host_without_a_key_uses_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let mut vm = test_vault(&dir);
        let mut keys_failed = 0;

        let auth = resolve_auth(
            &mut vm,
            &ssh_config_host(None, false),
            None,
            None,
            &mut keys_failed,
        );

        assert!(matches!(auth, AuthMethod::Agent));
        assert_eq!(keys_failed, 0);
    }

    #[test]
    fn a_putty_session_without_a_key_keeps_the_empty_password() {
        let dir = tempfile::tempdir().unwrap();
        let mut vm = test_vault(&dir);
        let host = ImportedHost {
            source: ImportSource::Putty,
            ..ssh_config_host(None, false)
        };

        let auth = resolve_auth(&mut vm, &host, None, None, &mut 0);

        assert!(matches!(auth, AuthMethod::Password(password) if password.is_empty()));
    }

    #[test]
    fn a_stored_password_beats_the_agent() {
        assert!(!falls_back_to_agent(&termius_host("web", None)));
    }

    // Throwaway keys made for these tests; the second has the passphrase "secret".
    const PLAIN_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
QyNTUxOQAAACDNCBAqbPr5W4GmLORUKjfNKAm4w1exA7cV631Qp+ehzgAAAIgdqxg9HasY
PQAAAAtzc2gtZWQyNTUxOQAAACDNCBAqbPr5W4GmLORUKjfNKAm4w1exA7cV631Qp+ehzg
AAAEBYVd5eVr/WVKNvr18oR7cHE3FAe9v0ttFY2vO9tSenEc0IECps+vlbgaYs5FQqN80o
CbjDV7EDtxXrfVCn56HOAAAABHRlc3QB
-----END OPENSSH PRIVATE KEY-----
";
    const ENCRYPTED_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHIAAAAGYmNyeXB0AAAAGAAAABBL3cSlJg
vJy0a6uTp0QD/LAAAAGAAAAAEAAAAzAAAAC3NzaC1lZDI1NTE5AAAAIPLZ02mBooX667a0
R7Yd+8IWSk68/8i+TIBpZMqhD+zyAAAAkGsRmkPB84qAADq2yKH/eQ5yx0OWfQ3h7Cps9p
yB8CCfl+Ub2bIhIB7SGDauShbf162tkp2c4wRvgqBPd4r6dAEXsvb+3MBsCVkL6erX0ywT
rPsm5Jy1UfbG8+m0J7gky/ZrNv/D6t4V1tbNHx7uAoAbKdhFjg08MADGiNbx1C/5P+INJ3
2IdanIe8ji+RNniA==
-----END OPENSSH PRIVATE KEY-----
";

    /// Run a default-key row through the same two steps the dialog does.
    fn import_default_key(
        vm: &mut VaultManager,
        dir: &tempfile::TempDir,
        label: &str,
        key_text: &str,
    ) -> (ImportedHost, AuthMethod, usize) {
        let path = dir.path().join("id_ed25519");
        std::fs::write(&path, key_text).unwrap();
        let mut host = ImportedHost {
            label: label.to_string(),
            ..ssh_config_host(Some(path), true)
        };
        let mut keys_failed = 0;
        let pem = take_key_pem(&mut host);
        let auth = resolve_auth(vm, &host, pem.as_deref(), None, &mut keys_failed);
        (host, auth, keys_failed)
    }

    #[test]
    fn an_unencrypted_default_key_is_shared_and_named_after_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut vm = test_vault(&dir);

        let (host, first, _) = import_default_key(&mut vm, &dir, "web", PLAIN_KEY);
        let (_, second, keys_failed) = import_default_key(&mut vm, &dir, "db", PLAIN_KEY);

        assert!(host.is_default_identity);
        let (AuthMethod::PrivateKey { key_id }, AuthMethod::PrivateKey { key_id: second_id }) =
            (first, second)
        else {
            panic!("both hosts should use the default key");
        };
        assert_eq!(key_id, second_id);
        assert_eq!(keys_failed, 0);
        let keys = vm.list_keys().unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].name, "id_ed25519");
    }

    #[test]
    fn an_encrypted_default_key_leaves_the_host_to_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let mut vm = test_vault(&dir);

        let (host, auth, keys_failed) = import_default_key(&mut vm, &dir, "web", ENCRYPTED_KEY);

        assert_eq!(host.identity_file, None);
        assert!(matches!(auth, AuthMethod::Agent));
        assert_eq!(keys_failed, 0);
        assert!(vm.list_keys().unwrap().is_empty());
    }

    #[test]
    fn a_default_key_that_does_not_decode_is_not_a_lost_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut vm = test_vault(&dir);

        let (host, auth, keys_failed) = import_default_key(&mut vm, &dir, "web", "not a key");

        assert_eq!(host.identity_file, None);
        assert!(matches!(auth, AuthMethod::Agent));
        assert_eq!(keys_failed, 0);
    }

    #[test]
    fn a_default_key_that_cannot_be_read_leaves_the_host_to_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = ssh_config_host(Some(dir.path().join("id_ed25519")), true);
        let mut vm = test_vault(&dir);
        let mut keys_failed = 0;

        let pem = take_key_pem(&mut host);
        let auth = resolve_auth(&mut vm, &host, pem.as_deref(), None, &mut keys_failed);

        assert_eq!(host.identity_file, None);
        assert!(matches!(auth, AuthMethod::Agent));
        // Not a lost key: the config never named it.
        assert_eq!(keys_failed, 0);
    }

    #[test]
    fn a_named_identity_file_that_cannot_be_read_counts_as_a_lost_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = ssh_config_host(Some(dir.path().join("work")), false);
        let mut vm = test_vault(&dir);
        let mut keys_failed = 0;

        let pem = take_key_pem(&mut host);
        resolve_auth(&mut vm, &host, pem.as_deref(), None, &mut keys_failed);

        assert_eq!(keys_failed, 1);
        assert_eq!(imported_key_name(&host), "web (imported)");
    }

    fn snippet(name: &str, script: &str) -> ImportedSnippet {
        ImportedSnippet {
            name: name.to_string(),
            script: script.to_string(),
        }
    }

    #[test]
    fn imported_hosts_link_to_the_snippets_of_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut vm = test_vault(&dir);

        let hosts = vec![
            (termius_host("web", Some("Tail syslog")), None, None),
            (termius_host("db", Some("Never imported")), None, None),
        ];
        let counts = write_selected(
            &mut vm,
            &hosts,
            &[snippet("Tail syslog", "tail -f /var/log/syslog")],
        );

        assert_eq!(counts.added, 2);
        assert_eq!(counts.snippets_added, 1);
        assert!(counts.save_error.is_none());

        let snippet_id = vm.find_snippet_by_name("Tail syslog").unwrap();
        let entries = vm.list_entries().unwrap();
        let web = entries.iter().find(|e| e.label == "web").unwrap();
        let db = entries.iter().find(|e| e.label == "db").unwrap();
        assert_eq!(
            vm.get_entry(web.id).unwrap().startup_snippet,
            Some(snippet_id)
        );
        // The snippet that file never carried stays unlinked, not invented.
        assert_eq!(vm.get_entry(db.id).unwrap().startup_snippet, None);
    }

    /// A re-import must reuse the snippet already stored, not stack up copies.
    #[test]
    fn a_snippet_that_is_already_stored_is_reused() {
        let dir = tempfile::tempdir().unwrap();
        let mut vm = test_vault(&dir);
        let existing = vm
            .add_snippet(
                "Deploy".into(),
                None,
                SnippetBody::Script {
                    content: "make".into(),
                },
            )
            .unwrap();

        let hosts = vec![(termius_host("web", Some("deploy")), None, None)];
        let counts = write_selected(&mut vm, &hosts, &[snippet("deploy", "make deploy")]);

        assert_eq!(counts.snippets_added, 0);
        assert_eq!(vm.list_snippets().unwrap().len(), 1);
        let web = vm.list_entries().unwrap()[0].id;
        assert_eq!(vm.get_entry(web).unwrap().startup_snippet, Some(existing));
    }

    fn backup_entry(label: &str, auth: AuthMethod) -> ServerEntry {
        ServerEntry {
            id: Uuid::new_v4(),
            label: label.to_string(),
            host: format!("{label}.example.com"),
            port: 22,
            username: "root".to_string(),
            auth,
            notes: None,
            os: None,
            last_opened_at: None,
            host_key_fingerprint: None,
            last_remote_dir: None,
            last_local_dir: None,
            group: None,
            tags: Vec::new(),
            proxy: ProxyChoice::Default,
            jump_host: None,
            forwards: Vec::new(),
            startup_snippet: None,
            snippets: Vec::new(),
            forward_agent: false,
            proxy_command: Some("nc %h %p".to_string()),
            color: None,
            totp: None,
            is_tmux: false,
            created_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn a_backup_and_another_source_import_together() {
        let dir = tempfile::tempdir().unwrap();
        let mut source = test_vault(&dir);
        let key_id = source.generate_key("deploy".to_string()).unwrap();
        let gate = backup_entry("gate", AuthMethod::Password("secret".to_string()));
        let web = ServerEntry {
            jump_host: Some(gate.id),
            ..backup_entry("web", AuthMethod::PrivateKey { key_id })
        };
        source.add_entry(gate.clone()).unwrap();
        source.add_entry(web.clone()).unwrap();
        let backup = source.backup();

        let row = backup_host(&backup, &web);
        assert_eq!(row.key_name.as_deref(), Some("deploy"));
        assert_eq!(row.proxy_command.as_deref(), Some("nc %h %p"));
        assert!(matches!(&row.jump, Some(ImportedJump::Single(jump)) if jump.name == "gate"));
        // The list needs to know there is a password, not which.
        let row = backup_host(&backup, &gate);
        assert_eq!(row.password.as_deref(), Some(""));

        let other = tempfile::tempdir().unwrap();
        let mut vm = test_vault(&other);
        let choice = BackupChoice {
            hosts: HashSet::from([gate.id, web.id]),
            ..Default::default()
        };
        let hosts = [(termius_host("db", None), None, None)];
        let counts = write_all(&mut vm, &hosts, &[], Some(&backup), &choice);
        assert_eq!((counts.added, counts.keys_added), (3, 1));
        assert_eq!(counts.save_error, None);
        assert_eq!(vm.list_entries().unwrap().len(), 3);
    }

    #[test]
    fn a_failed_save_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let mut vm = test_vault(&dir);
        let backup = vm.backup();
        // A folder in the place of the vault file, so nothing can be written.
        let path = dir.path().join("vault.bin");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let hosts = [(termius_host("db", None), None, None)];
        let choice = BackupChoice::default();
        let counts = write_all(&mut vm, &hosts, &[], Some(&backup), &choice);
        assert_eq!(counts.added, 1);
        assert!(counts.save_error.is_some());
        let (message, has_problem) = counts.message();
        assert!(message.contains("gone on restart") && has_problem);
    }

    #[test]
    fn the_message_names_only_what_happened() {
        let counts = ImportCounts {
            added: 1,
            proxies_added: 2,
            autostarts_off: 1,
            ..Default::default()
        };
        let (message, has_problem) = counts.message();
        assert!(message.starts_with("Imported 1 host. 2 proxies added. 1 forward"));
        assert!(!message.contains("key") && !has_problem);
        let counts = ImportCounts {
            keys_missing: 1,
            ..Default::default()
        };
        assert!(counts.message().1);
    }

    #[test]
    fn the_row_for_the_rest_is_there_only_with_something_in_it() {
        assert_eq!(unused_summary(&[], false), None);
        let summary = unused_summary(&["spare", "lab"], true).unwrap();
        assert_eq!(summary, "spare, lab, the default proxy setting");
    }

    #[test]
    fn a_jump_hop_matches_the_alias_before_the_address() {
        // Two hosts share an address; the alias is what the config named.
        let entries = vec![
            summary("other", "gate.internal", 22),
            summary("gate", "gate.internal", 22),
        ];
        let found = find_jump_entry(&entries, &target("gate", "gate.internal", 22)).unwrap();
        assert_eq!(found, entries[1].id);
    }

    /// A hop covered only by a wildcard block (`Host dev-*`) is no host's
    /// label, so it can only be matched by the address it resolved to.
    #[test]
    fn a_jump_hop_falls_back_to_the_resolved_address() {
        let entries = vec![summary("Dev gateway", "dev-gate.example.net", 2022)];
        let found =
            find_jump_entry(&entries, &target("dev-gate", "DEV-GATE.example.net", 2022)).unwrap();
        assert_eq!(found, entries[0].id);
    }

    #[test]
    fn a_jump_hop_on_another_port_is_not_a_match() {
        let entries = vec![summary("gateway", "gate.internal", 22)];
        assert!(find_jump_entry(&entries, &target("gate", "gate.internal", 2222)).is_none());
    }
}
