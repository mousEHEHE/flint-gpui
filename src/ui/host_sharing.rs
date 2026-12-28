//! Sharing a host with a team, and exporting a key to a host, as the host
//! menus of the main list and the sidebar offer them.

use gpui::{App, ClickEvent, Entity, Window};
use uuid::Uuid;

use crate::i18n::tr;
use crate::trf;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::context_menu::ContextMenuItem;
use crate::ui::servers_view::host_name;
use crate::ui::sync_service::SyncService;
use crate::ui::VaultState;
use crate::vault::{AuthMethod, ServerEntry, VaultManager};

/// The sharing entries of a host's menu, each with the vault the host goes
/// to, or `None` for back to personal.
pub fn menu_choices(
    vault_state: &Entity<VaultState>,
    id: Uuid,
    cx: &App,
) -> Vec<(String, Option<Uuid>)> {
    let Some(vault) = vault_state.read(cx).manager() else {
        return Vec::new();
    };
    sharing_choices(vault.vault_of(id), &vault.sharing_targets())
}

/// Put a host into a team vault, after a question, or with `None` take it back out of its team.
pub fn set_shared(
    vault_state: &Entity<VaultState>,
    id: Uuid,
    vault_id: Option<Uuid>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(vault_id) = vault_id else {
        share_now(vault_state, id, None, cx);
        return;
    };
    let vault = vault_state.read(cx).manager();
    let Some(question) = vault.and_then(|vault| share_question(vault, id, vault_id)) else {
        return;
    };
    let vault_state = vault_state.clone();
    confirm_dialog::ask(question, window, cx, move |_, cx| {
        share_now(&vault_state, id, Some(vault_id), cx)
    });
}

fn share_question(vault: &VaultManager, id: Uuid, vault_id: Uuid) -> Option<Question> {
    let entry = vault.get_entry(id).ok()?;
    let targets = vault.sharing_targets();
    let (_, _, label) = targets.iter().find(|(_, target, _)| *target == vault_id)?;
    let key_name = match entry.auth {
        AuthMethod::PrivateKey { key_id } => vault.get_key(key_id).ok().map(|key| key.name.clone()),
        _ => None,
    };
    let host = host_name(&(&entry).into());
    let (title, confirm_label) = if vault.vault_of(id).is_some() {
        let title = trf!("Move {host} to {vault}?", host = host, vault = label);
        (title, tr("Move"))
    } else {
        let title = trf!("Share {host} with {vault}?", host = host, vault = label);
        (title, tr("Share"))
    };
    Some(Question {
        title: title.into(),
        message: share_message(&entry, key_name.as_deref(), label).into(),
        preview: None,
        confirm_label: confirm_label.into(),
        is_danger: true,
    })
}

/// Who gets the host and what `VaultManager::share_entry` sends along, a sentence per line.
fn share_message(entry: &ServerEntry, key_name: Option<&str>, vault: &str) -> String {
    let mut lines = vec![trf!(
        "Everyone with access to {vault} gets this host with its notes and snippets, and can edit it.",
        vault = vault
    )];
    match &entry.auth {
        AuthMethod::Password(password) if password.is_empty() => {}
        AuthMethod::Password(_) => lines.push(tr("They also get its saved password.").into()),
        AuthMethod::PrivateKey { .. } => lines.extend(key_name.map(|key_name| {
            trf!(
                "They can also use its login key \"{key_name}\".",
                key_name = key_name
            )
        })),
        AuthMethod::Agent => lines
            .push(tr("It signs in with the SSH agent, so no password or key goes along.").into()),
    }
    if entry.totp.is_some() {
        lines.push(
            tr(
                "The code secret of this host does not go to the team, and it is \
                 removed here too. After that the code has to be typed at every sign-in.",
            )
            .into(),
        );
    }
    // Behind a jump host its ProxyCommand is not used anyway.
    let has_command = |command: &String| !command.trim().is_empty();
    if entry.jump_host.is_none() && entry.proxy_command.as_ref().is_some_and(has_command) {
        lines.push(
            tr(
                "It connects through a ProxyCommand. flint never runs one for a team host, \
                 so the host will not connect while it is shared.",
            )
            .into(),
        );
    }
    lines.join("\n")
}

fn share_now(vault_state: &Entity<VaultState>, id: Uuid, vault_id: Option<Uuid>, cx: &mut App) {
    let is_saved = vault_state.update(cx, |vault_state, cx| {
        let Some(vault) = vault_state.manager_mut() else {
            return false;
        };
        let saved = match vault_id {
            Some(vault_id) => vault.share_entry(id, vault_id),
            None => vault.unshare_entry(id),
        };
        cx.notify();
        saved
            .inspect_err(|e| tracing::error!(?e, "failed to save the vault after sharing a host"))
            .is_ok()
    });
    // Nothing changed, so there is nothing to send.
    if is_saved {
        SyncService::global(cx).update(cx, |service, cx| service.sync_now(cx));
    }
}

type ExportHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// The "export key" entry of a host's menu: the key itself when there is one,
/// else a submenu with every key. `on_pick` builds the click handler for a key.
/// The caller gives the entry its icon, if its menu has icons.
pub fn export_key_item(
    id: &'static str,
    vault_state: &Entity<VaultState>,
    cx: &App,
    on_pick: impl FnMut(Uuid) -> ExportHandler,
) -> Option<ContextMenuItem> {
    let keys = vault_state
        .read(cx)
        .manager()
        .and_then(|vault| vault.list_keys().ok())
        .unwrap_or_default();
    export_key_menu(
        id,
        keys.into_iter().map(|key| (key.name, key.id)).collect(),
        on_pick,
    )
}

fn export_key_menu(
    id: &'static str,
    keys: Vec<(String, Uuid)>,
    mut on_pick: impl FnMut(Uuid) -> ExportHandler,
) -> Option<ContextMenuItem> {
    const ICON: &str = "icons/key-round.svg";
    if let [(_, key)] = keys.as_slice() {
        return Some(ContextMenuItem::new(
            id,
            tr("Export SSH key to host"),
            on_pick(*key),
        ));
    }
    if keys.is_empty() {
        return None;
    }
    let items = keys
        .into_iter()
        .enumerate()
        .map(|(ix, (name, key))| ContextMenuItem::new((id, ix), name, on_pick(key)).icon(ICON))
        .collect();
    Some(ContextMenuItem::new(id, tr("Export key to host"), |_, _, _| {}).submenu(items))
}

/// A personal host can go into any team vault. A shared one can come back,
/// or move to another vault of its team.
fn sharing_choices(
    home: Option<Uuid>,
    targets: &[(Uuid, Uuid, String)],
) -> Vec<(String, Option<Uuid>)> {
    let Some(home) = home else {
        let share = |(_, vault_id, label): &(Uuid, Uuid, String)| {
            (trf!("Share with {label}", label = label), Some(*vault_id))
        };
        return targets.iter().map(share).collect();
    };
    let Some((team_id, _, label)) = targets.iter().find(|(_, vault_id, _)| *vault_id == home)
    else {
        return vec![(tr("Stop sharing").to_string(), None)];
    };
    let mut choices = vec![(trf!("Stop sharing with {label}", label = label), None)];
    for (_, vault_id, label) in targets
        .iter()
        .filter(|(team, vault, _)| team == team_id && *vault != home)
    {
        choices.push((trf!("Move to {label}", label = label), Some(*vault_id)));
    }
    choices
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn entry(auth: AuthMethod) -> ServerEntry {
        ServerEntry {
            id: Uuid::new_v4(),
            label: "web-1".into(),
            host: "10.0.1.11".into(),
            port: 22,
            username: "deploy".into(),
            auth,
            notes: None,
            os: None,
            last_opened_at: None,
            host_key_fingerprint: None,
            last_remote_dir: None,
            last_local_dir: None,
            group: None,
            tags: Vec::new(),
            proxy: Default::default(),
            jump_host: None,
            forwards: Vec::new(),
            startup_snippet: None,
            snippets: Vec::new(),
            forward_agent: false,
            forward_x11: false,
            proxy_command: None,
            color: None,
            totp: None,
            is_tmux: false,
            had_extras: false,
            is_legacy: false,
            text_encoding: None,
            had_legacy: false,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn the_share_question_says_which_secrets_go_along() {
        let lines = |auth, key_name| {
            let message = share_message(&entry(auth), key_name, "ops / Servers");
            let lines: Vec<String> = message.lines().map(str::to_string).collect();
            assert!(lines[0].starts_with("Everyone with access to ops / Servers gets this host"));
            lines[1..].to_vec()
        };
        let password = AuthMethod::Password("secret".into());
        assert_eq!(lines(password, None), ["They also get its saved password."]);
        let nothing_saved = AuthMethod::Password(String::new());
        assert!(lines(nothing_saved, None).is_empty());

        let key = AuthMethod::PrivateKey {
            key_id: Uuid::new_v4(),
        };
        assert_eq!(
            lines(key.clone(), Some("deploy")),
            ["They can also use its login key \"deploy\"."]
        );
        // The key was deleted: nothing goes along.
        assert!(lines(key, None).is_empty());
        assert_eq!(
            lines(AuthMethod::Agent, None),
            ["It signs in with the SSH agent, so no password or key goes along."]
        );
    }

    #[test]
    fn the_share_question_says_that_the_code_secret_is_removed() {
        let mut host = entry(AuthMethod::Password("secret".into()));
        host.totp = Some("JBSWY3DPEHPK3PXP".into());
        let message = share_message(&host, None, "ops");
        assert!(message.contains("They also get its saved password."));
        assert!(message.contains("code secret of this host does not go to the team"));
        assert!(!message.contains("JBSWY3DPEHPK3PXP"));
    }

    #[test]
    fn the_share_question_says_that_a_proxy_command_no_longer_runs() {
        let mut host = entry(AuthMethod::Agent);
        host.proxy_command = Some("cloudflared access ssh --hostname %h".into());
        let warns = |host: &ServerEntry| share_message(host, None, "ops").contains("ProxyCommand");
        assert!(warns(&host));
        host.jump_host = Some(Uuid::new_v4());
        assert!(!warns(&host));
        assert!(!warns(&entry(AuthMethod::Agent)));
    }

    #[test]
    fn one_key_gets_a_plain_export_entry_and_several_go_in_a_submenu() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let no_op = |_| -> ExportHandler { Box::new(|_, _, _| {}) };
        assert!(export_key_menu("export", Vec::new(), no_op).is_none());
        let single = export_key_menu("export", vec![("work".to_string(), a)], no_op).unwrap();
        assert_eq!(single.label.as_ref(), "Export SSH key to host");
        assert!(single.submenu.is_empty());
        let keys = vec![("work".to_string(), a), ("home".to_string(), b)];
        let several = export_key_menu("export", keys, no_op).unwrap();
        assert_eq!(several.label.as_ref(), "Export key to host");
        assert_eq!(several.submenu[1].label.as_ref(), "home");
    }

    #[test]
    fn a_personal_host_can_go_into_any_vault_and_a_shared_one_back_or_to_a_sibling() {
        let (ops, dev) = (Uuid::new_v4(), Uuid::new_v4());
        let (general, servers, other) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let targets = [
            (dev, other, "dev".to_string()),
            (ops, general, "ops / General".to_string()),
            (ops, servers, "ops / Servers".to_string()),
        ];

        let personal = sharing_choices(None, &targets);
        let labels: Vec<&str> = personal.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Share with dev",
                "Share with ops / General",
                "Share with ops / Servers"
            ]
        );
        assert_eq!(personal[2].1, Some(servers));

        let shared = sharing_choices(Some(general), &targets);
        assert_eq!(
            shared[0],
            ("Stop sharing with ops / General".to_string(), None)
        );
        assert_eq!(
            shared[1],
            ("Move to ops / Servers".to_string(), Some(servers))
        );
        assert_eq!(shared.len(), 2);
    }
}
