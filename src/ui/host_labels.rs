//! The group and tags of hosts: the menus that offer a change, and the
//! change to many hosts with one vault write.

use gpui::{App, ClickEvent, Entity, Window};
use uuid::Uuid;

use crate::i18n::tr;
use crate::key;
use crate::ui::context_menu::ContextMenuItem;
use crate::ui::VaultState;
use crate::vault::{ServerEntry, VaultError, VaultManager};

/// What the user picked in one of the menus. The new ones ask for a name.
#[derive(Clone, Debug, PartialEq)]
pub enum LabelChange {
    Group(Option<Uuid>),
    NewGroup,
    Tag(String),
    NewTag,
}

pub type PickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// "Move to group…": every folder, out of any folder, and a new one.
pub fn group_menu(
    id: &'static str,
    vault_state: &Entity<VaultState>,
    cx: &App,
    on_pick: impl FnMut(LabelChange) -> PickHandler,
) -> ContextMenuItem {
    let vault = vault_state.read(cx).manager();
    let groups = vault.map(|vm| vm.list_group_paths()).unwrap_or_default();
    submenu(
        id,
        tr("Move to group\u{2026}"),
        group_choices(groups),
        on_pick,
    )
}

/// "Add tag…": every tag, and a new one.
pub fn tag_menu(
    id: &'static str,
    vault_state: &Entity<VaultState>,
    cx: &App,
    on_pick: impl FnMut(LabelChange) -> PickHandler,
) -> ContextMenuItem {
    let vault = vault_state.read(cx).manager();
    let mut tags = vault.map(|vm| vm.list_tags()).unwrap_or_default();
    tags.sort_by_key(|tag| tag.name.to_lowercase());
    let choices = tags
        .into_iter()
        .map(|tag| (tag.name.clone(), LabelChange::Tag(tag.name)))
        .chain([(tr("New tag\u{2026}").to_string(), LabelChange::NewTag)])
        .collect();
    submenu(id, tr("Add tag\u{2026}"), choices, on_pick)
}

/// "No group" only when there are groups to leave.
fn group_choices(groups: Vec<(Uuid, String)>) -> Vec<(String, LabelChange)> {
    let no_group =
        (!groups.is_empty()).then(|| (tr("No group").to_string(), LabelChange::Group(None)));
    groups
        .into_iter()
        .map(|(group, path)| (path, LabelChange::Group(Some(group))))
        .chain(no_group)
        .chain([(tr("New group\u{2026}").to_string(), LabelChange::NewGroup)])
        .collect()
}

fn submenu(
    id: &'static str,
    label: &'static str,
    choices: Vec<(String, LabelChange)>,
    mut on_pick: impl FnMut(LabelChange) -> PickHandler,
) -> ContextMenuItem {
    let items = choices
        .into_iter()
        .enumerate()
        .map(|(ix, (name, change))| ContextMenuItem::new((id, ix), name, on_pick(change)))
        .collect();
    ContextMenuItem::new(id, label, |_, _, _| {}).submenu(items)
}

pub fn move_to_group(
    vault: &mut VaultManager,
    hosts: &[Uuid],
    group: Option<Uuid>,
) -> Result<(), VaultError> {
    vault.batch(|vault| set_group(vault, hosts, group))?
}

/// "/" in `path` nests groups, as in the host form. Missing ones are created.
pub fn move_to_new_group(
    vault: &mut VaultManager,
    hosts: &[Uuid],
    path: &str,
) -> Result<(), VaultError> {
    vault.batch(|vault| {
        let mut group = None;
        for name in path.split('/').map(str::trim).filter(|s| !s.is_empty()) {
            group = Some(vault.find_or_create_group(name, group)?);
        }
        if group.is_none() {
            return Err(VaultError::InvalidGroupName(
                key!("the group needs a name").to_string(),
            ));
        }
        set_group(vault, hosts, group)
    })?
}

/// The tag is created when missing. Hosts keep the tags they have.
pub fn add_tag(vault: &mut VaultManager, hosts: &[Uuid], name: &str) -> Result<(), VaultError> {
    vault.batch(|vault| {
        let tag = vault.find_or_create_tag(name)?;
        edit_hosts(vault, hosts, |entry| {
            let is_new = !entry.tags.contains(&tag);
            if is_new {
                entry.tags.push(tag);
            }
            is_new
        })
    })?
}

fn set_group(
    vault: &mut VaultManager,
    hosts: &[Uuid],
    group: Option<Uuid>,
) -> Result<(), VaultError> {
    edit_hosts(vault, hosts, |entry| {
        std::mem::replace(&mut entry.group, group) != group
    })
}

/// `edit` returns whether it changed the host.
fn edit_hosts(
    vault: &mut VaultManager,
    hosts: &[Uuid],
    edit: impl Fn(&mut ServerEntry) -> bool,
) -> Result<(), VaultError> {
    for id in hosts {
        let mut entry = vault.get_entry(*id)?;
        if edit(&mut entry) {
            // Sync keeps the newer edit when two devices changed the host.
            entry.updated_at = crate::ui::sidebar::unix_now();
            vault.update_entry(entry)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::AuthMethod;

    fn vault_with_hosts(dir: &tempfile::TempDir, count: usize) -> (VaultManager, Vec<Uuid>) {
        let mut vault = VaultManager::create_with_params(
            &dir.path().join("vault.bin"),
            &secrecy::SecretString::new("pw".to_string()),
            crate::vault::format::KdfParams {
                m_cost: 8,
                t_cost: 1,
                p_cost: 1,
            },
        )
        .unwrap()
        .0;
        let ids = (0..count).map(|_| {
            let id = Uuid::new_v4();
            vault.add_entry(host(id)).unwrap();
            id
        });
        let ids = ids.collect();
        (vault, ids)
    }

    fn host(id: Uuid) -> ServerEntry {
        ServerEntry {
            id,
            label: "web".to_string(),
            host: "web.example.com".to_string(),
            port: 22,
            username: "root".to_string(),
            auth: AuthMethod::Agent,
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
            created_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn a_new_group_is_offered_with_and_without_groups() {
        let new_group = ("New group\u{2026}".to_string(), LabelChange::NewGroup);
        assert_eq!(group_choices(Vec::new()), std::slice::from_ref(&new_group));

        let work = Uuid::new_v4();
        assert_eq!(
            group_choices(vec![(work, "Work".to_string())]),
            [
                ("Work".to_string(), LabelChange::Group(Some(work))),
                ("No group".to_string(), LabelChange::Group(None)),
                new_group
            ]
        );
    }

    #[test]
    fn a_new_group_path_nests_and_reuses_what_exists() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, ids) = vault_with_hosts(&dir, 2);
        move_to_new_group(&mut vault, &ids[..1], "Work").unwrap();
        move_to_new_group(&mut vault, &ids[1..], " work / Clients ").unwrap();

        let paths: Vec<String> = vault
            .list_group_paths()
            .into_iter()
            .map(|(_, path)| path)
            .collect();
        assert_eq!(paths, ["Work", "Work / Clients"]);
        let work = vault.get_entry(ids[0]).unwrap().group;
        assert_ne!(vault.get_entry(ids[1]).unwrap().group, work);

        assert!(move_to_new_group(&mut vault, &ids, " / ").is_err());
        assert_eq!(vault.get_entry(ids[0]).unwrap().group, work);
    }

    #[test]
    fn a_tag_is_added_once_and_keeps_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, ids) = vault_with_hosts(&dir, 2);
        add_tag(&mut vault, &ids[..1], "vpn").unwrap();
        add_tag(&mut vault, &ids, "prod").unwrap();
        add_tag(&mut vault, &ids, "PROD").unwrap();

        let hosts = vault.list_entries().unwrap();
        let tags_of = |id: Uuid| &hosts.iter().find(|host| host.id == id).unwrap().tag_names;
        assert_eq!(*tags_of(ids[0]), ["vpn", "prod"]);
        assert_eq!(*tags_of(ids[1]), ["prod"]);
        assert!(vault.get_entry(ids[1]).unwrap().updated_at > 1);
    }
}
