//! The paused transfers that outlive the app: those listed in open sessions, and those that wait
//! until their host is opened again.

use std::collections::{BTreeSet, HashMap, HashSet};

use gpui::{App, Global};
use uuid::Uuid;

use crate::transfer_resume::TransferCheckpoint;
use crate::trn;
use crate::ui::hidden_hosts;
use crate::vault::paused_transfers::{PausedTransfer, PausedTransfersFile};
use crate::vault::VaultManager;

#[derive(Default)]
pub struct KeptTransfers {
    /// Known since the first unlock. A lock keeps it: the app may quit from the lock screen.
    file: Option<PausedTransfersFile>,
    hosts: HashSet<Uuid>,
    waiting: Vec<PausedTransfer>,
    /// By transfer id.
    open: HashMap<u64, PausedTransfer>,
}

impl Global for KeptTransfers {}

/// False also for a host whose deletion can still be undone.
pub fn is_saved_host(id: Uuid, cx: &App) -> bool {
    let is_saved = |kept: &KeptTransfers| kept.hosts.contains(&id);
    cx.try_global().is_some_and(is_saved) && !hidden_hosts::is_hidden(id, cx)
}

/// Running transfers that a quit only pauses.
pub(crate) fn kept_note(count: usize) -> Option<String> {
    (count > 0).then(|| {
        trn!(
            count,
            "{count} running transfer will be paused. You can resume it when you open its host again.",
            "{count} running transfers will be paused. You can resume them when you open their hosts again."
        )
    })
}

impl KeptTransfers {
    /// Call after every change of the open vault: its hosts and its key may be others now.
    pub fn follow_vault(&mut self, vault: &VaultManager) {
        let file = vault.paused_transfers_file();
        let is_new_key = self.file.as_ref().is_some_and(|old| *old != file);
        if self.file.is_none() {
            self.waiting = file.load();
        }
        self.file = Some(file);

        let ids = vault.entry_ids();
        // An open session may still know its host by the id it had before.
        let mut hosts = std::mem::take(&mut self.hosts);
        hosts.retain(|id| ids.contains(&vault.current_id(*id)));
        hosts.extend(&ids);
        self.hosts = hosts;

        for transfer in &mut self.waiting {
            transfer.host = vault.current_id(transfer.host);
        }
        let (waiting, gone) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition::<Vec<_>, _>(|transfer| ids.contains(&transfer.host));
        self.waiting = waiting;
        let has_gone = !gone.is_empty();
        remove_local_parts(gone);
        if is_new_key || has_gone {
            self.save();
        }
    }

    /// The caller lists them from now on, so no other session of the host gets them.
    pub fn take(&mut self, host: Uuid) -> Vec<PausedTransfer> {
        let (taken, waiting) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|transfer| transfer.host == host);
        self.waiting = waiting;
        taken
    }

    /// What a session lists now in place of `old`. False when it could not be saved.
    pub fn replace(&mut self, old: &BTreeSet<u64>, new: HashMap<u64, PausedTransfer>) -> bool {
        self.open.retain(|id, _| !old.contains(id));
        self.open.extend(new);
        self.save()
    }

    /// Their session is gone, and they wait for the next one.
    pub fn put_back(&mut self, ids: &BTreeSet<u64>) {
        let transfers = ids.iter().filter_map(|id| self.open.remove(id));
        self.waiting.extend(transfers);
    }

    /// The vault was deleted.
    pub fn forget(&mut self) {
        remove_local_parts(std::mem::take(&mut self.waiting));
        self.open.clear();
        self.hosts.clear();
        self.save();
        self.file = None;
    }

    fn save(&self) -> bool {
        let Some(file) = &self.file else {
            return false;
        };
        let transfers: Vec<_> = self.waiting.iter().chain(self.open.values()).collect();
        file.save(&transfers)
            .inspect_err(|e| tracing::warn!(?e, "the paused transfers could not be saved"))
            .is_ok()
    }
}

fn remove_local_parts(transfers: Vec<PausedTransfer>) {
    for transfer in transfers {
        tracing::info!(host = %transfer.host, "dropping a paused transfer, its host is gone");
        TransferCheckpoint::restore(transfer.checkpoint).remove_local_part();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::host_sharing::tests::entry;
    use crate::vault::format::KdfParams;
    use crate::vault::sync::{AdoptedAccount, SyncState};
    use crate::vault::AuthMethod;
    use secrecy::SecretString;
    use std::path::Path;

    fn new_vault(path: &Path) -> VaultManager {
        let kdf = KdfParams {
            m_cost: 256,
            t_cost: 1,
            p_cost: 1,
        };
        let password = SecretString::new("pw".into());
        VaultManager::create_with_params(path, &password, kdf)
            .unwrap()
            .0
    }

    fn add_host(vault: &mut VaultManager) -> Uuid {
        let entry = entry(AuthMethod::Agent);
        let id = entry.id;
        vault.add_entry(entry).unwrap();
        id
    }

    /// A paused download whose part file is at `part`.
    fn transfer(host: Uuid, part: &Path) -> PausedTransfer {
        std::fs::write(part, "half").unwrap();
        let place = |path: &Path| serde_json::json!({ "Local": path });
        let checkpoint = serde_json::from_value(serde_json::json!({
            "part": {
                "stamp": { "size": 8, "mtime_nanos": 5 },
                "target": place(&part.with_extension("done")),
                "part": place(part),
                "missing": [{ "start": 4, "end": 8 }],
                "min_len": 4,
            },
            "is_folder": false, "folder_size": 0, "finished": {},
        }))
        .unwrap();
        PausedTransfer {
            host,
            is_upload: false,
            source_path: "/srv/a.iso".into(),
            target_dir: "/tmp".into(),
            name: "a.iso".into(),
            checkpoint,
        }
    }

    fn started(vault: &VaultManager) -> KeptTransfers {
        let mut kept = KeptTransfers::default();
        kept.follow_vault(vault);
        kept
    }

    #[test]
    fn a_kept_transfer_goes_to_one_session_after_a_new_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = new_vault(&dir.path().join("vault.bin"));
        let host = add_host(&mut vault);
        let part = dir.path().join("a.iso.flint-part");
        let mut kept = started(&vault);
        assert!(kept.replace(
            &BTreeSet::new(),
            HashMap::from([(1, transfer(host, &part))])
        ));
        kept.put_back(&BTreeSet::from([1]));
        drop(kept);
        assert!(part.exists());

        let mut kept = started(&vault);
        assert!(kept.take(Uuid::new_v4()).is_empty());
        let taken = kept.take(host).remove(0);
        assert!(kept.take(host).is_empty());
        let checkpoint = TransferCheckpoint::restore(taken.checkpoint.clone());
        assert_eq!(checkpoint.progress(), (4, 8));

        // Listed again and then canceled: nothing is left.
        kept.replace(&BTreeSet::new(), HashMap::from([(2, taken)]));
        assert!(dir.path().join("transfers.bin").exists());
        drop(checkpoint);
        kept.replace(&BTreeSet::from([2]), HashMap::new());
        assert!(!part.exists());
        assert!(!dir.path().join("transfers.bin").exists());
    }

    #[test]
    fn a_deleted_host_takes_its_transfers_and_part_files_along() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = new_vault(&dir.path().join("vault.bin"));
        let (gone, stays) = (add_host(&mut vault), add_host(&mut vault));
        let parts = ["a.flint-part", "b.flint-part"].map(|name| dir.path().join(name));
        let mut kept = started(&vault);
        let transfers = [
            (1, transfer(gone, &parts[0])),
            (2, transfer(stays, &parts[1])),
        ];
        kept.replace(&BTreeSet::new(), HashMap::from(transfers));

        vault.delete_entry(gone).unwrap();
        let mut kept = started(&vault);
        assert!(!parts[0].exists() && parts[1].exists());
        assert!(kept.take(gone).is_empty());
        assert_eq!(started(&vault).take(stays).len(), 1);

        kept.forget();
        assert!(!parts[1].exists());
        assert!(!dir.path().join("transfers.bin").exists());
    }

    #[test]
    fn a_new_vault_key_seals_the_file_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = new_vault(&dir.path().join("vault.bin"));
        let host = add_host(&mut vault);
        let mut kept = started(&vault);
        let part = dir.path().join("a.flint-part");
        kept.replace(
            &BTreeSet::new(),
            HashMap::from([(1, transfer(host, &part))]),
        );

        let slot = new_vault(&dir.path().join("other.bin")).password_slot();
        let account = AdoptedAccount {
            dek: slot.open(&SecretString::new("pw".into())).unwrap().dek,
            kdf_salt: slot.kdf_salt(),
            kdf_params: slot.kdf_params().clone(),
            enc_dek_by_password: slot.enc_dek_by_password().clone(),
            enc_dek_by_recovery: slot.enc_dek_by_password().clone(),
            state: SyncState::new(Uuid::nil(), "alice".into(), "token".into(), Uuid::nil()),
        };
        vault.adopt_account(account).unwrap();
        // Not told yet: the file is of the old key, and does no harm.
        assert!(started(&vault).take(host).is_empty());
        kept.follow_vault(&vault);
        assert_eq!(started(&vault).take(host).len(), 1);
    }

    #[test]
    fn a_quit_that_only_pauses_says_so() {
        assert_eq!(kept_note(0), None);
        assert_eq!(
            kept_note(2).as_deref(),
            Some(
                "2 running transfers will be paused. \
                 You can resume them when you open their hosts again."
            )
        );
    }
}
