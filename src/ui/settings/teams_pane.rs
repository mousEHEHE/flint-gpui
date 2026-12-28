//! The Teams section of Settings: make a team, invite people, let them in,
//! and choose which hosts the team sees, in which vault, and who sees it.

use std::collections::BTreeSet;

use gpui::prelude::*;
use gpui::{
    div, AnyElement, App, ClickEvent, ClipboardItem, Context, Div, Entity, EntityId, SharedString,
    Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    spinner::Spinner,
    v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
};
use secrecy::SecretString;
use uuid::Uuid;

use crate::account::team::Roster;
use crate::core_errors::tr_error;
use crate::i18n::{tr, tr_known};
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::context_menu::{ContextMenuItem, PopoverMenu};
use crate::ui::controls::{self, block, group, TabStop as _, TrPlaceholder as _};
use crate::ui::rems_from_px;
use crate::ui::server_session::capitalize_first;
use crate::ui::sync_service::{SyncService, TeamAction};
use crate::ui::VaultState;
use crate::{key, trf, trn};

use super::ago;
use super::common::findable;
use super::SettingsSection;

/// Signed out, the pane only points at Sync; the settings view switches there.
pub struct OpenSync;

impl gpui::EventEmitter<OpenSync> for TeamsPane {}

pub struct TeamsPane {
    vault_state: Entity<VaultState>,
    service: Entity<SyncService>,
    team_name: Entity<InputState>,
    invite_link: Entity<InputState>,
    /// For the first use of teams, next to the create and join fields.
    first_password: Entity<InputState>,
    /// For leaving or deleting, next to the team it is asked for.
    confirm_password: Entity<InputState>,
    host_filter: Entity<InputState>,
    /// For a new vault, or a vault being renamed.
    vault_name: Entity<InputState>,
    /// What is open under a vault. One thing at a time.
    open: Option<Open>,
    /// The plain members ticked in the open "Who sees it" list.
    access_draft: BTreeSet<Uuid>,
    /// The team the user asked to leave or delete and has to confirm.
    confirming: Option<Uuid>,
    /// The button that started the action now running. It shows a spinner.
    pressed: Option<SharedString>,
    /// Team and member the owner is about to hand the team to.
    handing_over: Option<(Uuid, Uuid)>,
    /// The vault whose deletion was just refused. Its form is still open and
    /// shows why, so the pane does not say it a second time at the top.
    failed_delete: Option<Uuid>,
    /// The refresh button was pressed and its round still runs. Rounds that
    /// start on their own do not spin it, like the sync button in the host
    /// list.
    is_refreshing: bool,
    /// The empty field the last action needed, and what to type there.
    missing: Option<(EntityId, &'static str)>,
    /// The menu of a member or a vault that is open.
    open_menu: controls::OpenDropdown,
}

#[derive(Clone, Copy, PartialEq)]
enum Open {
    /// The host list of this vault.
    Hosts(Uuid),
    Access {
        team_id: Uuid,
        vault_id: Uuid,
    },
    Rename {
        team_id: Uuid,
        vault_id: Uuid,
    },
    Delete {
        team_id: Uuid,
        vault_id: Uuid,
    },
    /// The name field for a new vault of this team.
    NewVault(Uuid),
}

/// A host that is in the vault, or could be put there.
struct HostRow {
    id: Uuid,
    label: String,
    /// `user@host`, shown next to the label.
    address: String,
    is_shared: bool,
}

/// One team as the pane shows it.
struct TeamRow {
    id: Uuid,
    /// This account.
    me: Uuid,
    name: String,
    is_owner: bool,
    is_manager: bool,
    /// User id, name as shown and role, the owner first.
    members: Vec<(Uuid, String, String)>,
    /// Those gone from the team who are still in its roster.
    left: Vec<Uuid>,
    /// Invite id and link.
    invite_links: Vec<(Uuid, String)>,
    /// The vaults this account holds, in the roster's order.
    vaults: Vec<VaultRow>,
    /// The team has one vault, without a name, that every member sees. It
    /// is shown as one line, with nothing about vaults.
    is_plain: bool,
}

struct VaultRow {
    id: Uuid,
    name: String,
    /// Everyone who sees the vault.
    holders: Vec<Uuid>,
    /// The vault's hosts first, then the personal ones.
    hosts: Vec<HostRow>,
}

/// The button that deletes a vault for good, in the form under the vault.
fn delete_confirm_id(vault_id: Uuid) -> SharedString {
    SharedString::from(format!("vault-delete-confirm-{vault_id}"))
}

fn trash_icon() -> Icon {
    Icon::empty().path("icons/trash.svg")
}

/// Explanatory text in a form or under a row: 12px, dim.
pub(super) fn form_text(text: impl Into<SharedString>) -> Div {
    controls::status_line(text, crate::theme::muted_gray())
}

/// A field with its 12px dim label above it.
pub(super) fn labeled(label: impl Into<SharedString>, field: impl IntoElement) -> Div {
    v_flex()
        .gap(rems_from_px(6.))
        .child(
            div()
                .text_size(rems_from_px(12.))
                .text_color(crate::theme::muted_gray())
                .child(label.into()),
        )
        .child(field)
}

/// A quiet button with a red label, for a step that removes or ends something.
pub(super) fn danger_text_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    cx: &App,
) -> Button {
    controls::quiet_button(id, label).text_color(cx.theme().danger)
}

/// A quiet square button with only an icon; the tooltip names it.
pub(super) fn icon_button(
    id: impl Into<gpui::ElementId>,
    icon: Icon,
    tooltip: &'static str,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(icon)
        .w(controls::button_height())
        .h(controls::button_height())
        .tooltip(tooltip)
}

fn line_text(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(rems_from_px(13.))
        .text_color(crate::theme::text())
        .child(text.into())
}

/// A row of a team's group, what it is on the left.
fn list_row() -> Div {
    h_flex()
        .min_h(rems_from_px(46.))
        .py(rems_from_px(8.))
        .gap(rems_from_px(8.))
        .items_center()
}

/// A form opened from the row above it.
fn inset(content: impl IntoElement) -> Div {
    div().py(rems_from_px(12.)).child(content)
}

/// The list inside a form: hosts to share, members who see a vault. The hover fill of its rows
/// reaches past the text like that of any list.
fn inset_list() -> Div {
    v_flex().mx(rems_from_px(-controls::PLATE_OUTSET))
}

fn inset_list_row() -> Div {
    h_flex()
        .flex_none()
        .h(rems_from_px(32.))
        .px(rems_from_px(controls::PLATE_OUTSET))
        .rounded(rems_from_px(crate::theme::control_radius()))
        .gap(rems_from_px(8.))
        .items_center()
}

/// A member as the pane names them. The server tells no login for someone
/// who left the team and is still in its roster.
fn role_name(role: &str) -> &str {
    const _: [&str; 3] = [key!("owner"), key!("admin"), key!("member")];
    tr_known(role).unwrap_or(role)
}

fn member_name(login: Option<&String>) -> String {
    match login {
        Some(login) => format!("@{login}"),
        None => tr("someone who left").to_string(),
    }
}

/// Names the running action, so that its row shows the spinner.
fn member_action_id(what: &str, team_id: Uuid, user_id: Uuid) -> SharedString {
    format!("{what}-{team_id}-{user_id}").into()
}

/// The title and text of the question before a removal. Those who left go
/// together, so `count` may be more than the row that was clicked.
fn removal_question(login: &str, team: &str, has_left: bool, count: usize) -> (String, String) {
    if !has_left {
        return (
            trf!("Remove {login}?", login = login),
            trf!(
                "{login} gets no more changes from {team}, but keeps the hosts and keys \
                 they already had, as personal copies.",
                login = login,
                team = team
            ),
        );
    }
    (
        trn!(
            count,
            "Remove {count} person who left?",
            "Remove {count} people who left?"
        ),
        trn!(
            count,
            "This takes {count} person who left off the member list of {team}.",
            "This takes {count} people who left off the member list of {team}.",
            team = team
        ),
    )
}

/// "1 host", "3 hosts".
fn host_count(count: usize) -> String {
    trn!(count, "{count} host", "{count} hosts")
}

/// Who sees a vault, in a few words.
fn audience(holders: usize, members: usize) -> String {
    if holders >= members {
        tr("everyone").to_string()
    } else {
        trf!(
            "{holders} of {members} people",
            holders = holders,
            members = members
        )
    }
}

/// The line a team with one plain vault shows about its hosts.
fn shared_summary(shared: &[&HostRow]) -> String {
    let count = shared.len();
    if count == 0 {
        return tr("No hosts shared yet.").to_string();
    }
    let names: Vec<&str> = shared
        .iter()
        .take(4)
        .map(|row| row.label.as_str())
        .collect();
    let names = names.join(", ");
    match count.saturating_sub(4) {
        0 => trf!("Shared hosts: {names}", names = names),
        more => trf!(
            "Shared hosts: {names} and {more} more",
            names = names,
            more = more
        ),
    }
}

impl TeamsPane {
    pub fn new(
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let service = SyncService::global(cx);
        cx.observe(&service, |this, service, cx| {
            let service = service.read(cx);
            if !service.is_syncing {
                this.is_refreshing = false;
            }
            if !service.is_team_busy {
                this.note_delete_outcome(service.team_error.is_some());
                this.pressed = None;
            }
            cx.notify();
        })
        .detach();
        cx.observe(&vault_state, |_, _, cx| cx.notify()).detach();

        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).tr_placeholder(placeholder, window, cx))
        };
        let masked = |window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).masked(true))
        };

        let host_filter = input(key!("Filter hosts…"), window, cx);
        cx.subscribe(&host_filter, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        let confirm_password = masked(window, cx);
        cx.subscribe_in(
            &confirm_password,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if !matches!(event, InputEvent::PressEnter { .. }) {
                    return;
                }
                match this.open {
                    Some(Open::Delete { .. }) => this.delete_vault(window, cx),
                    _ => this.confirm(window, cx),
                }
            },
        )
        .detach();
        let vault_name = cx.new(|cx| InputState::new(window, cx));
        cx.subscribe_in(
            &vault_name,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_vault_name(window, cx);
                }
            },
        )
        .detach();

        Self {
            team_name: cx.new(|cx| InputState::new(window, cx)),
            invite_link: input("flint://invite/…", window, cx),
            first_password: masked(window, cx),
            confirm_password,
            host_filter,
            vault_name,
            vault_state,
            service,
            open: None,
            access_draft: BTreeSet::new(),
            confirming: None,
            pressed: None,
            handing_over: None,
            failed_delete: None,
            is_refreshing: false,
            missing: None,
            open_menu: Default::default(),
        }
    }

    /// Says at the empty field what an action needs. `None` when `text` is typed.
    fn require(
        &mut self,
        field: &Entity<InputState>,
        what: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let text = field.read(cx).value().trim().to_string();
        self.missing = text.is_empty().then(|| (field.entity_id(), what));
        if self.missing.is_some() {
            field.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
        (!text.is_empty()).then_some(text)
    }

    /// The master password, which only the first use of teams needs.
    fn require_first_password(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let field = self.first_password.clone();
        let what = tr("Enter your master password.");
        self.has_team_keys(cx) || self.require(&field, what, window, cx).is_some()
    }

    /// A field with what is missing in it.
    fn checked_field(
        &self,
        label: &'static str,
        input: &Entity<InputState>,
        field: impl IntoElement,
        cx: &App,
    ) -> Div {
        let is_empty = input.read(cx).value().trim().is_empty();
        let missing = self
            .missing
            .filter(|(id, _)| is_empty && *id == input.entity_id());
        labeled(label, field).children(missing.map(|(_, what)| controls::error_text(what, cx)))
    }

    /// A team action ended. If it was the deletion of the vault whose form
    /// is open, the form closes, or stays to say what went wrong: a wrong
    /// password is reported where it was typed.
    fn note_delete_outcome(&mut self, has_failed: bool) {
        let Some(Open::Delete { vault_id, .. }) = self.open else {
            return;
        };
        if self.pressed != Some(delete_confirm_id(vault_id)) {
            return;
        }
        if has_failed {
            self.failed_delete = Some(vault_id);
        } else {
            self.open = None;
        }
    }

    /// Start a team action from the button `pressed`.
    fn run(
        &mut self,
        pressed: impl Into<SharedString>,
        action: TeamAction,
        password: Option<SecretString>,
        cx: &mut Context<Self>,
    ) {
        self.pressed = Some(pressed.into());
        self.failed_delete = None;
        self.service
            .update(cx, |service, cx| service.team_action(action, password, cx));
        cx.notify();
    }

    /// Take what is typed in a password field and empty the field.
    fn take_password(
        field: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<SecretString> {
        let password = field.read(cx).value().to_string();
        field.update(cx, |state, cx| state.set_value("", window, cx));
        (!password.is_empty()).then(|| SecretString::new(password))
    }

    /// Whether the account has made its team keys. Until then the first
    /// action needs the master password.
    fn has_team_keys(&self, cx: &Context<Self>) -> bool {
        let vault_state = self.vault_state.read(cx);
        let state = vault_state.manager().and_then(|vault| vault.sync_state());
        state.is_some_and(|state| state.key_seed.is_some())
    }

    fn create_team(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.team_name.clone();
        let Some(name) = self.require(&field, tr("Enter a team name."), window, cx) else {
            return;
        };
        if !self.require_first_password(window, cx) {
            return;
        }
        self.team_name
            .update(cx, |state, cx| state.set_value("", window, cx));
        let password = Self::take_password(&self.first_password, window, cx);
        self.run("team-create", TeamAction::Create { name }, password, cx);
    }

    fn join_team(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.invite_link.clone();
        let Some(link) = self.require(&field, tr("Paste the invite link."), window, cx) else {
            return;
        };
        if !self.require_first_password(window, cx) {
            return;
        }
        self.invite_link
            .update(cx, |state, cx| state.set_value("", window, cx));
        let password = Self::take_password(&self.first_password, window, cx);
        self.run("team-join", TeamAction::Join { link }, password, cx);
    }

    /// Leave or delete the team being confirmed, with the password typed
    /// next to it.
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(team_id) = self.confirming else {
            return;
        };
        if self.is_busy(cx) {
            return;
        }
        let field = self.confirm_password.clone();
        let what = tr("Enter your master password.");
        if self.require(&field, what, window, cx).is_none() {
            return;
        }
        let Some(password) = Self::take_password(&field, window, cx) else {
            return;
        };
        let is_owner = self
            .teams(cx)
            .is_some_and(|teams| teams.iter().any(|team| team.id == team_id && team.is_owner));
        let action = if is_owner {
            TeamAction::Delete { team_id }
        } else {
            TeamAction::Leave { team_id }
        };
        self.confirming = None;
        self.run(format!("leave-{team_id}"), action, Some(password), cx);
    }

    fn teams(&self, cx: &Context<Self>) -> Option<Vec<TeamRow>> {
        let vault = self.vault_state.read(cx).manager()?;
        let state = vault.sync_state()?;
        state.session_token.as_ref()?;
        let hosts = vault.list_entries().unwrap_or_default();

        let rows = state
            .teams
            .iter()
            .filter_map(|(id, team)| {
                let roster = Roster::parse(&team.roster)?;
                let mut members: Vec<(Uuid, String, String)> = roster
                    .members
                    .iter()
                    .map(|member| {
                        let name = member_name(team.logins.get(&member.user_id));
                        (member.user_id, name, member.role.clone())
                    })
                    .collect();
                members.sort_by_key(|(_, login, role)| (role != "owner", login.clone()));
                Some(TeamRow {
                    id: *id,
                    me: state.user_id,
                    name: team.name.clone(),
                    is_owner: roster.owner() == Some(state.user_id),
                    is_manager: roster.is_manager(state.user_id),
                    members,
                    left: team.left.clone(),
                    invite_links: state
                        .invites
                        .iter()
                        .filter(|(_, invite)| invite.team_id == *id)
                        .map(|(invite_id, invite)| (*invite_id, invite.link.clone()))
                        .collect(),
                    is_plain: is_plain(&roster),
                    vaults: vault
                        .team_vaults(*id)
                        .into_iter()
                        .map(|(vault_id, name)| VaultRow {
                            id: vault_id,
                            name,
                            holders: roster.holders(vault_id),
                            hosts: host_rows(&hosts, |host_id| vault.vault_of(host_id), vault_id),
                        })
                        .collect(),
                })
            })
            .collect();
        Some(rows)
    }

    /// Open one panel and close whatever else was open, with its fields.
    fn open_panel(&mut self, open: Option<Open>, window: &mut Window, cx: &mut Context<Self>) {
        self.open = open;
        self.open_menu = Default::default();
        self.confirming = None;
        self.failed_delete = None;
        self.missing = None;
        for field in [&self.confirm_password, &self.vault_name, &self.host_filter] {
            field.update(cx, |state, cx| state.set_value("", window, cx));
        }
        match open {
            Some(Open::Delete { .. }) => {
                self.confirm_password
                    .update(cx, |state, cx| state.focus(window, cx));
            }
            Some(Open::NewVault(_) | Open::Rename { .. }) => {
                self.vault_name
                    .update(cx, |state, cx| state.focus(window, cx));
            }
            _ => {}
        }
        cx.notify();
    }

    /// The page is left. A running action goes on in the service.
    pub(super) fn close_forms(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.first_password
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.open_panel(None, window, cx);
    }

    /// Create the vault being named, or rename the one being renamed.
    fn submit_vault_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.vault_name.read(cx).value().trim().to_string();
        if name.is_empty() || self.is_busy(cx) {
            return;
        }
        let (pressed, action) = match self.open {
            Some(Open::NewVault(team_id)) => (
                format!("vault-new-{team_id}"),
                TeamAction::AddVault { team_id, name },
            ),
            Some(Open::Rename { team_id, vault_id }) => (
                format!("vault-rename-{vault_id}"),
                TeamAction::RenameVault {
                    team_id,
                    vault_id,
                    name,
                },
            ),
            _ => return,
        };
        self.open_panel(None, window, cx);
        self.run(pressed, action, None, cx);
    }

    fn delete_vault(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Open::Delete { team_id, vault_id }) = self.open else {
            return;
        };
        if self.is_busy(cx) {
            return;
        }
        let Some(password) = Self::take_password(&self.confirm_password, window, cx) else {
            return;
        };
        // The form stays open until the action is through.
        let action = TeamAction::DeleteVault { team_id, vault_id };
        self.run(delete_confirm_id(vault_id), action, Some(password), cx);
    }

    fn save_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Open::Access { team_id, vault_id }) = self.open else {
            return;
        };
        let user_ids = self.access_draft.iter().copied().collect();
        self.open_panel(None, window, cx);
        let action = TeamAction::SetAccess {
            team_id,
            vault_id,
            user_ids,
        };
        self.run(format!("vault-access-{vault_id}"), action, None, cx);
    }

    /// A team action is running. Enter in a field must wait like the buttons
    /// do: the service takes one action at a time and drops the rest.
    fn is_busy(&self, cx: &App) -> bool {
        self.service.read(cx).is_team_busy
    }

    fn is_spinning(&self, id: &SharedString, cx: &App) -> bool {
        self.service.read(cx).is_team_busy && self.pressed.as_ref() == Some(id)
    }

    /// The vault rows of a team's group, each with whatever is open under it.
    fn vaults_section(&self, team: &TeamRow, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if team.vaults.is_empty() {
            let text = tr("No vault of this team is shared with you.");
            return vec![list_row().child(form_text(text)).into_any_element()];
        }
        let mut parts = Vec::new();
        if !team.is_plain {
            parts.push(
                findable(
                    tr("Team vaults"),
                    div()
                        .pt(rems_from_px(16.))
                        .pb(rems_from_px(6.))
                        .child(form_text(tr("Vaults"))),
                )
                .into_any_element(),
            );
        }
        for vault in &team.vaults {
            parts.push(self.vault_row(team, vault, cx));
            parts.extend(self.vault_panel(team, vault, cx));
        }
        if self.open == Some(Open::NewVault(team.id)) {
            let save_id = SharedString::from(format!("vault-create-{}", team.id));
            parts.push(self.name_form(save_id, tr("Create vault"), cx));
        }
        parts
    }

    fn vault_row(&self, team: &TeamRow, vault: &VaultRow, cx: &mut Context<Self>) -> AnyElement {
        let vault_id = vault.id;
        let shared: Vec<&HostRow> = vault.hosts.iter().filter(|row| row.is_shared).collect();
        let is_choosing = self.open == Some(Open::Hosts(vault_id));

        let about = if team.is_plain {
            line_text(shared_summary(&shared))
                .flex_1()
                .min_w_0()
                .truncate()
        } else {
            let count = format!(
                "{} · {}",
                host_count(shared.len()),
                audience(vault.holders.len(), team.members.len())
            );
            v_flex()
                .flex_1()
                .min_w_0()
                .child(line_text(vault.name.clone()).truncate())
                .child(form_text(count))
        };
        let choose = controls::quiet_button(
            SharedString::from(format!("hosts-toggle-{vault_id}")),
            if is_choosing {
                tr("Done")
            } else {
                tr("Choose hosts…")
            },
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            let open = if is_choosing {
                None
            } else {
                Some(Open::Hosts(vault_id))
            };
            this.open_panel(open, window, cx);
        }));
        let row = list_row().child(about).child(choose);
        if !team.is_manager || team.is_plain {
            return row.into_any_element();
        }
        row.children(self.vault_manager_actions(team, vault, cx))
            .into_any_element()
    }

    /// Who sees it, and a menu with rename and delete: for managers only.
    fn vault_manager_actions(
        &self,
        team: &TeamRow,
        vault: &VaultRow,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (team_id, vault_id) = (team.id, vault.id);
        let is_busy = self.is_busy(cx);
        let access_id = SharedString::from(format!("vault-access-{vault_id}"));
        let rename_id = SharedString::from(format!("vault-rename-{vault_id}"));
        let ticked: BTreeSet<Uuid> = vault.holders.iter().copied().collect();
        let name = vault.name.clone();
        let mut actions = vec![
            controls::quiet_button(access_id.clone(), tr("Who sees it…"))
                .loading(self.is_spinning(&access_id, cx))
                .disabled(is_busy)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_panel(Some(Open::Access { team_id, vault_id }), window, cx);
                    this.access_draft = ticked.clone();
                }))
                .into_any_element(),
        ];
        let mut items = vec![ContextMenuItem::new(
            "vault-rename",
            tr("Rename"),
            cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_menu = Default::default();
                this.open_panel(Some(Open::Rename { team_id, vault_id }), window, cx);
                this.vault_name
                    .update(cx, |state, cx| state.set_value(name.clone(), window, cx));
            }),
        )];
        // The first vault stays: it is the one new members get.
        if team
            .vaults
            .first()
            .is_some_and(|first| first.id != vault_id)
        {
            let delete = cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_menu = Default::default();
                this.open_panel(Some(Open::Delete { team_id, vault_id }), window, cx);
            });
            items.push(ContextMenuItem::new("vault-delete", tr("Delete"), delete).danger());
        }
        let id = SharedString::from(format!("vault-menu-{vault_id}"));
        let more = icon_button(
            SharedString::from(format!("{id}-trigger")),
            Icon::empty().path("icons/ellipsis.svg"),
            tr("More"),
        )
        .loading(self.is_spinning(&rename_id, cx))
        .disabled(is_busy)
        .on_click(self.menu_toggle(&id, cx));
        actions.push(self.popover(id, more, items, cx));
        actions
    }

    /// What is open under this vault, if anything.
    fn vault_panel(
        &self,
        team: &TeamRow,
        vault: &VaultRow,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (team_id, vault_id) = (team.id, vault.id);
        match self.open? {
            Open::Hosts(id) if id == vault_id => Some(self.host_picker(vault, cx)),
            open if open == (Open::Access { team_id, vault_id }) => {
                Some(self.access_list(team, cx))
            }
            open if open == (Open::Rename { team_id, vault_id }) => {
                let save_id = SharedString::from(format!("vault-rename-save-{vault_id}"));
                Some(self.name_form(save_id, tr("Rename"), cx))
            }
            open if open == (Open::Delete { team_id, vault_id }) => {
                Some(self.delete_form(vault_id, cx))
            }
            _ => None,
        }
    }

    fn host_picker(&self, vault: &VaultRow, cx: &mut Context<Self>) -> AnyElement {
        let vault_id = vault.id;
        let filter = self.host_filter.read(cx).value().to_string();
        let rows: Vec<&HostRow> = vault
            .hosts
            .iter()
            .filter(|row| matches_filter(row, &filter))
            .collect();

        let mut list = inset_list()
            .id(SharedString::from(format!("hosts-{vault_id}")))
            .max_h(rems_from_px(260.))
            .overflow_y_scroll();
        if rows.is_empty() {
            list = list.child(inset_list_row().child(form_text(tr("No hosts match."))));
        }
        for row in rows {
            let (host_id, is_shared) = (row.id, row.is_shared);
            let target = if is_shared { None } else { Some(vault_id) };
            list = list.child(
                inset_list_row()
                    .id(SharedString::from(format!("host-{vault_id}-{host_id}")))
                    .tab_stop_ring()
                    .cursor_pointer()
                    .hover(|style| style.bg(crate::theme::row_hover()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        crate::ui::host_sharing::set_shared(
                            &this.vault_state,
                            host_id,
                            target,
                            window,
                            cx,
                        );
                    }))
                    .child(controls::checkbox(
                        SharedString::from(format!("box-{vault_id}-{host_id}")),
                        is_shared,
                        false,
                    ))
                    .child(
                        line_text(row.label.clone())
                            .flex_none()
                            .max_w(rems_from_px(240.))
                            .truncate(),
                    )
                    .child(form_text(row.address.clone()).flex_1().min_w_0().truncate()),
            );
        }
        inset(
            v_flex()
                .gap(rems_from_px(8.))
                .child(controls::text_field(&self.host_filter))
                .child(list)
                .child(form_text(tr(
                    "A ticked host, and the key it logs in with, is visible to everyone who sees \
                     this vault. They can also edit it.",
                ))),
        )
        .into_any_element()
    }

    /// The members of the team, ticked when they see the open vault.
    fn access_list(&self, team: &TeamRow, cx: &mut Context<Self>) -> AnyElement {
        let mut list = inset_list();
        for (user_id, login, role) in &team.members {
            let user_id = *user_id;
            let is_always = role != "member";
            let is_ticked = is_always || self.access_draft.contains(&user_id);
            let mut row = inset_list_row()
                .id(SharedString::from(format!("access-{}-{user_id}", team.id)))
                .child(controls::checkbox(
                    SharedString::from(format!("access-box-{}-{user_id}", team.id)),
                    is_ticked,
                    is_always,
                ))
                .child(line_text(login.clone()));
            if is_always {
                row = row.child(form_text(trf!("{role}, always", role = role_name(role))));
            } else {
                row = row
                    .tab_stop_ring()
                    .cursor_pointer()
                    .hover(|style| style.bg(crate::theme::row_hover()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.access_draft.remove(&user_id) {
                            this.access_draft.insert(user_id);
                        }
                        cx.notify();
                    }));
            }
            list = list.child(row);
        }

        let save_id = SharedString::from(format!("access-save-{}", team.id));
        let save = controls::primary_button(save_id, tr("Save"))
            .disabled(self.is_busy(cx))
            .on_click(cx.listener(|this, _, window, cx| this.save_access(window, cx)));
        inset(
            v_flex()
                .gap(rems_from_px(8.))
                .child(list)
                .child(form_text(tr(
                    "Someone you untick keeps what they already had, as personal copies. The \
                     vault gets a new key, so they see nothing that changes after this.",
                )))
                .child(controls::dialog_footer(self.cancel_button(cx), save)),
        )
        .into_any_element()
    }

    /// The name field for a new vault or a rename, with its two buttons.
    fn name_form(
        &self,
        save_id: SharedString,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let save = controls::primary_button(save_id, label)
            .disabled(self.is_busy(cx))
            .on_click(cx.listener(|this, _, window, cx| this.submit_vault_name(window, cx)));
        inset(
            v_flex()
                .gap(rems_from_px(8.))
                .child(labeled(
                    tr("Vault name"),
                    controls::text_field(&self.vault_name),
                ))
                .child(controls::dialog_footer(self.cancel_button(cx), save)),
        )
        .into_any_element()
    }

    fn delete_form(&self, vault_id: Uuid, cx: &mut Context<Self>) -> AnyElement {
        let delete_id = delete_confirm_id(vault_id);
        let service = self.service.read(cx);
        let is_busy = service.is_team_busy;
        let error = service
            .team_error
            .clone()
            .filter(|_| self.failed_delete == Some(vault_id))
            .map(|text| controls::status_line(text, cx.theme().danger));
        let delete = controls::danger_action(delete_id.clone(), tr("Delete vault"))
            .icon(trash_icon())
            .loading(self.is_spinning(&delete_id, cx))
            .disabled(is_busy)
            .on_click(cx.listener(|this, _, window, cx| this.delete_vault(window, cx)));
        inset(
            v_flex()
                .gap(rems_from_px(8.))
                .child(form_text(tr(
                    "Deleting the vault removes it for everyone. Its hosts stay with everyone \
                     who could see them, as personal copies. Enter your master password to \
                     confirm.",
                )))
                .child(labeled(
                    tr("Master password"),
                    controls::text_field(&self.confirm_password).mask_toggle(),
                ))
                .children(error)
                .child(controls::dialog_footer(self.cancel_button(cx), delete)),
        )
        .into_any_element()
    }

    fn cancel_button(&self, cx: &mut Context<Self>) -> Button {
        controls::quiet_button("vault-panel-cancel", tr("Cancel"))
            .on_click(cx.listener(|this, _, window, cx| this.open_panel(None, window, cx)))
    }
}

/// Whether a team is shown without its vaults: it has one, without a name,
/// and every member sees it.
fn is_plain(roster: &Roster) -> bool {
    match roster.vaults.as_slice() {
        [only] => only.name.is_none() && roster.holders(only.id).len() == roster.members.len(),
        _ => false,
    }
}

/// The hosts a vault's list shows: its own first, then the personal ones.
/// A host shared in another vault is left out; the host's menu moves it.
fn host_rows(
    hosts: &[crate::vault::ServerEntrySummary],
    vault_of: impl Fn(Uuid) -> Option<Uuid>,
    vault_id: Uuid,
) -> Vec<HostRow> {
    let mut rows: Vec<HostRow> = hosts
        .iter()
        .filter_map(|host| {
            let home = vault_of(host.id);
            if home.is_some_and(|home| home != vault_id) {
                return None;
            }
            let address = format!("{}@{}", host.username, host.host);
            // A host saved without a name goes by its address.
            let label = if host.label.trim().is_empty() {
                host.host.clone()
            } else {
                host.label.clone()
            };
            Some(HostRow {
                id: host.id,
                label,
                address,
                is_shared: home.is_some(),
            })
        })
        .collect();
    rows.sort_by_key(|row| (!row.is_shared, row.label.to_lowercase()));
    rows
}

fn matches_filter(row: &HostRow, filter: &str) -> bool {
    let filter = filter.trim().to_lowercase();
    filter.is_empty()
        || row.label.to_lowercase().contains(&filter)
        || row.address.to_lowercase().contains(&filter)
}

impl TeamsPane {
    /// Signed out, the pane only points at Sync.
    fn render_signed_out(&self, cx: &mut Context<Self>) -> Div {
        let open_sync = controls::primary_button("teams-open-sync", tr("Go to Sync"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenSync)));
        let empty = controls::empty_state(
            SettingsSection::Teams.icon(),
            tr("Share hosts with your team"),
            tr("Invite people by link. You need to sign in first."),
            vec![open_sync.into_any_element()],
        );
        group("", vec![empty.into_any_element()])
    }

    /// The sync note and Refresh, at the end of the page title's line.
    fn render_title_actions(&self, cx: &mut Context<Self>) -> Div {
        let service = self.service.read(cx);
        let is_busy = service.is_team_busy;
        let is_refreshing = self.is_refreshing && service.is_syncing;
        // Why a sync failed can take several lines: `render_intro` says it.
        let status = match (&service.sync_error, is_refreshing, service.last_synced) {
            (_, true, _) => form_text(tr("Syncing…")),
            (Some(_), _, _) => form_text(""),
            (None, _, Some(at)) => form_text(trf!("Synced {when}.", when = ago(at))),
            (None, _, None) => form_text(tr("Not synced yet.")),
        };
        let refresh = controls::quiet_button("teams-refresh", tr("Refresh"))
            .icon(Icon::empty().path("icons/rotate-cw.svg"))
            .loading_icon(Icon::empty().path("icons/rotate-cw.svg"))
            .loading(is_refreshing)
            .disabled(is_refreshing || is_busy)
            .on_click(cx.listener(|this, _, _, cx| {
                this.service
                    .update(cx, |service, cx| service.refresh_all(cx));
                this.is_refreshing = this.service.read(cx).is_syncing;
                cx.notify();
            }));
        // The settings view draws the title; this row is pulled up onto its line.
        // `controls::page` has already moved it a part of the way.
        h_flex()
            .min_h(rems_from_px(28.))
            .mt(rems_from_px(-20.))
            .pl(rems_from_px(96.))
            .gap(rems_from_px(10.))
            .items_center()
            .justify_end()
            .child(status.min_w_0())
            .child(refresh)
    }

    /// What the page says about teams, and how the last action went.
    fn render_intro(&self, cx: &mut Context<Self>) -> Div {
        let service = self.service.read(cx);
        let error = service
            .team_error
            .clone()
            .filter(|_| self.failed_delete.is_none());
        let sync_error = service
            .sync_error
            .as_ref()
            .map(|error| trf!("Last sync failed: {error}", error = tr_error(error)));
        let notice = service.team_notice.clone();
        let waiting = self
            .vault_state
            .read(cx)
            .manager()
            .map_or(0, |vault| vault.pending_joins());
        v_flex()
            .mt(rems_from_px(4.))
            .gap(rems_from_px(8.))
            .child(form_text(tr(
                "Shared hosts and their keys are encrypted for members only: the sync service cannot \
                 read them or add anyone. Free for now; later the owner pays about $5 a month for \
                 up to 3 teams, members never pay.",
            )))
            .children(sync_error.map(|text| controls::status_line(text, cx.theme().danger)))
            .children(error.map(|text| controls::status_line(text, cx.theme().danger)))
            .children(notice.map(|text| controls::status_line(text, crate::theme::text())))
            .when(waiting > 0, |el| {
                el.child(form_text(tr(
                    "You asked to join a team. You are in once the person who sent the link \
                     opens flint and accepts.",
                )))
            })
    }

    /// One team: its name as the caption, then members, invites, vaults and
    /// the team's own actions as rows of one group.
    fn render_team(&self, team: &TeamRow, cx: &mut Context<Self>) -> Div {
        let role = match (team.is_owner, team.is_manager) {
            (true, _) => "owner",
            (false, true) => "admin",
            (false, false) => "member",
        };
        let mut rows = Vec::new();
        for member in team.members.clone() {
            rows.extend(self.member_rows(team, member, cx));
        }
        if team.is_manager && !team.left.is_empty() {
            rows.push(
                list_row()
                    .child(form_text(tr(
                        "Remove those who left: until then the team cannot be changed.",
                    )))
                    .into_any_element(),
            );
        }
        rows.extend(self.join_request_rows(team.id, cx));
        rows.extend(self.invite_rows(team, cx));
        rows.extend(self.vaults_section(team, cx));
        rows.push(self.team_actions(team, cx));

        let heading = controls::group_heading(team.name.clone())
            .child(form_text(role_name(role).to_string()).font_weight(gpui::FontWeight::NORMAL));
        controls::headed_group(Some(heading), rows)
    }

    /// A member's row, and under it the hand-over question when it is asked.
    fn member_rows(
        &self,
        team: &TeamRow,
        (user_id, login, member_role): (Uuid, String, String),
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let team_id = team.id;
        let is_me = user_id == team.me;
        let is_owner_row = member_role == "owner";
        let is_handing_over = self.handing_over == Some((team_id, user_id));
        let mut items = Vec::new();
        // Roles and ownership are the owner's to give.
        if team.is_owner && !is_me && !is_handing_over {
            items.extend(self.role_items(team_id, user_id, &member_role, cx));
        }
        if team.is_manager && !is_me && !is_owner_row {
            if !items.is_empty() {
                items.push(ContextMenuItem::separator("member-line"));
            }
            items.push(self.remove_item(team, user_id, &login, cx));
        }
        let row = list_row()
            .child(line_text(login))
            .when(is_me, |el| el.child(form_text(tr("you"))))
            .child(div().flex_1())
            .child(self.role_control(team_id, user_id, &member_role, items, cx));

        let mut rows = vec![row.into_any_element()];
        if team.is_owner && !is_me && is_handing_over {
            rows.push(self.hand_over_form(team_id, user_id, cx));
        }
        rows
    }

    /// The member's role, and behind it what this account may do with the member.
    fn role_control(
        &self,
        team_id: Uuid,
        user_id: Uuid,
        role: &str,
        items: Vec<ContextMenuItem>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_running = ["role", "handover", "remove"]
            .iter()
            .any(|what| self.is_spinning(&member_action_id(what, team_id, user_id), cx));
        if is_running {
            return Spinner::new().small().into_any_element();
        }
        let label = capitalize_first(role_name(role));
        if items.is_empty() || self.is_busy(cx) {
            return line_text(label)
                .text_color(crate::theme::muted_gray())
                .into_any_element();
        }
        let id = member_action_id("menu", team_id, user_id);
        let trigger =
            controls::dropdown_trigger(SharedString::from(format!("{id}-trigger")), label)
                .on_click(self.menu_toggle(&id, cx));
        self.popover(id, trigger, items, cx)
    }

    fn role_items(
        &self,
        team_id: Uuid,
        user_id: Uuid,
        role: &str,
        cx: &mut Context<Self>,
    ) -> [ContextMenuItem; 2] {
        let (label, role) = if role == "admin" {
            (tr("Make member"), "member")
        } else {
            (tr("Make admin"), "admin")
        };
        let set_role = cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.open_menu = Default::default();
            let action = TeamAction::SetRole {
                team_id,
                user_id,
                role,
            };
            this.run(member_action_id("role", team_id, user_id), action, None, cx);
        });
        let hand_over = cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.open_menu = Default::default();
            this.handing_over = Some((team_id, user_id));
            cx.notify();
        });
        [
            ContextMenuItem::new("member-role", label, set_role),
            ContextMenuItem::new("member-owner", tr("Make owner…"), hand_over),
        ]
    }

    fn remove_item(
        &self,
        team: &TeamRow,
        user_id: Uuid,
        login: &str,
        cx: &mut Context<Self>,
    ) -> ContextMenuItem {
        let team_id = team.id;
        // The server refuses a roster that keeps anyone who left, so they go together.
        let has_left = team.left.contains(&user_id);
        let user_ids = if has_left {
            team.left.clone()
        } else {
            vec![user_id]
        };
        let (title, message) = removal_question(login, &team.name, has_left, user_ids.len());
        let ask = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.open_menu = Default::default();
            cx.notify();
            let question = Question {
                title: title.clone().into(),
                message: message.clone().into(),
                preview: None,
                confirm_label: tr("Remove").into(),
                is_danger: true,
            };
            let user_ids = user_ids.clone();
            let this = cx.weak_entity();
            confirm_dialog::ask(question, window, cx, move |_, cx| {
                let action = TeamAction::Remove {
                    team_id,
                    user_ids: user_ids.clone(),
                };
                let id = member_action_id("remove", team_id, user_id);
                this.update(cx, |this, cx| this.run(id, action, None, cx))
                    .ok();
            });
        });
        ContextMenuItem::new("member-remove", tr("Remove"), ask).danger()
    }

    fn menu_toggle(
        &self,
        id: &SharedString,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
        let (id, is_open) = (id.clone(), self.open_menu.is_open(id));
        let this = cx.weak_entity();
        move |_, _, cx| {
            this.update(cx, |this, cx| {
                this.open_menu.set_open(id.clone(), !is_open);
                cx.notify();
            })
            .ok();
        }
    }

    fn popover(
        &self,
        id: SharedString,
        trigger: impl IntoElement,
        items: Vec<ContextMenuItem>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_open = self.open_menu.is_open(&id);
        PopoverMenu::new(gpui::ElementId::Name(id.clone()), is_open, trigger)
            .anchor(gpui::Anchor::TopRight)
            .items(items)
            .on_dismiss(cx.listener(move |this, _: &(), _, cx| {
                this.open_menu.set_open(id.clone(), false);
                cx.notify();
            }))
            .into_any_element()
    }

    fn hand_over_form(&self, team_id: Uuid, user_id: Uuid, cx: &mut Context<Self>) -> AnyElement {
        let id = SharedString::from(format!("handover-{team_id}-{user_id}"));
        let cancel = controls::quiet_button(
            SharedString::from(format!("keep-owner-{team_id}-{user_id}")),
            tr("Cancel"),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.handing_over = None;
            cx.notify();
        }));
        let hand_over = controls::danger_action(id.clone(), tr("Hand over"))
            .loading(self.is_spinning(&id, cx))
            .disabled(self.is_busy(cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.handing_over = None;
                let action = TeamAction::HandOver { team_id, user_id };
                this.run(id.clone(), action, None, cx);
            }));
        inset(
            v_flex()
                .gap(rems_from_px(8.))
                .child(form_text(tr(
                    "Hand the team over? You stay in it as an admin.",
                )))
                .child(controls::dialog_footer(cancel, hand_over)),
        )
        .into_any_element()
    }

    fn join_request_rows(&self, team_id: Uuid, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let service = self.service.read(cx);
        let is_busy = service.is_team_busy;
        let requests = service
            .join_requests
            .get(&team_id)
            .cloned()
            .unwrap_or_default();
        let mut rows = Vec::new();
        for (invite_id, request) in requests {
            let login = request.github_login.clone();
            let id = SharedString::from(format!("accept-{team_id}-{}", request.user_id));
            let accept = controls::quiet_button(id.clone(), tr("Accept"))
                .icon(IconName::Check)
                .loading(self.is_spinning(&id, cx))
                .disabled(is_busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let action = TeamAction::Accept {
                        team_id,
                        invite_id,
                        request: request.clone(),
                    };
                    this.run(id.clone(), action, None, cx);
                }));
            rows.push(
                list_row()
                    .child(line_text(trf!("@{login} asks to join", login = login)).flex_1())
                    .child(accept)
                    .into_any_element(),
            );
        }
        rows
    }

    fn invite_rows(&self, team: &TeamRow, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let team_id = team.id;
        let is_busy = self.is_busy(cx);
        let mono = crate::ui::terminal_element::terminal_font_family(cx);
        let mut rows = Vec::new();
        for (ix, (invite_id, link)) in team.invite_links.clone().into_iter().enumerate() {
            let is_last = ix + 1 == team.invite_links.len();
            let id = SharedString::from(format!("revoke-{invite_id}"));
            let team_name = team.name.clone();
            let copy = icon_button(
                SharedString::from(format!("copy-{invite_id}")),
                Icon::empty().path("icons/clipboard-copy.svg"),
                tr("Copy link"),
            )
            .on_click(cx.listener({
                let link = link.clone();
                move |_, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                }
            }));
            let revoke = icon_button(id.clone(), Icon::empty().path("icons/x.svg"), tr("Revoke"))
                .loading(self.is_spinning(&id, cx))
                .disabled(is_busy)
                .on_click(cx.listener(move |_, _, window, cx| {
                    let question = Question {
                        title: tr("Revoke invite link?").into(),
                        message: trf!(
                            "The link to {team_name} stops working for everyone you sent it to.",
                            team_name = team_name
                        )
                        .into(),
                        preview: None,
                        confirm_label: tr("Revoke").into(),
                        is_danger: true,
                    };
                    let id = id.clone();
                    let this = cx.weak_entity();
                    confirm_dialog::ask(question, window, cx, move |_, cx| {
                        let action = TeamAction::Revoke { team_id, invite_id };
                        this.update(cx, |this, cx| this.run(id.clone(), action, None, cx))
                            .ok();
                    });
                }));
            rows.push(
                list_row()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(rems_from_px(2.))
                            .child(form_text(link).truncate().font_family(mono.clone()))
                            .children(is_last.then(|| {
                                form_text(tr(
                                    "Anyone with a link can ask to join. Links expire after 72 hours.",
                                ))
                            })),
                    )
                    .child(copy)
                    .child(revoke)
                    .into_any_element(),
            );
        }
        rows
    }

    /// The last row of a team: new invite, new vault, leave or delete. While
    /// leaving or deleting is asked for, the form that confirms it.
    fn team_actions(&self, team: &TeamRow, cx: &mut Context<Self>) -> AnyElement {
        let team_id = team.id;
        let is_busy = self.is_busy(cx);
        let leave_label = if team.is_owner {
            tr("Delete team")
        } else {
            tr("Leave team")
        };
        let leave_id = SharedString::from(format!("leave-{team_id}"));
        if self.confirming == Some(team_id) {
            return self.leave_form(team, leave_id, leave_label, cx);
        }
        let mut row = list_row();
        if team.is_manager {
            let id = SharedString::from(format!("invite-{team_id}"));
            row = row.child(
                controls::quiet_button(id.clone(), tr("New invite link"))
                    .icon(IconName::Plus)
                    .loading(self.is_spinning(&id, cx))
                    .disabled(is_busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run(id.clone(), TeamAction::Invite { team_id }, None, cx);
                    })),
            );
            let id = SharedString::from(format!("vault-new-{team_id}"));
            row = row.child(
                controls::quiet_button(id.clone(), tr("New vault…"))
                    .icon(IconName::Plus)
                    .loading(self.is_spinning(&id, cx))
                    .disabled(is_busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_panel(Some(Open::NewVault(team_id)), window, cx);
                    })),
            );
        }
        row.child(div().flex_1())
            .child(
                danger_text_button(leave_id.clone(), leave_label, cx)
                    .loading(self.is_spinning(&leave_id, cx))
                    .disabled(is_busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_panel(None, window, cx);
                        this.confirming = Some(team_id);
                        this.confirm_password
                            .update(cx, |state, cx| state.focus(window, cx));
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn leave_form(
        &self,
        team: &TeamRow,
        leave_id: SharedString,
        leave_label: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let warning = if team.is_owner {
            tr(
                "Deleting the team removes it for every member. The hosts it shared stay in each \
             member's vault as personal copies. Enter your master password to confirm.",
            )
        } else {
            tr(
                "The hosts the team shared stay in your vault as personal copies. Enter your \
             master password to confirm.",
            )
        };
        let cancel = controls::quiet_button(
            SharedString::from(format!("keep-{}", team.id)),
            tr("Cancel"),
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.confirming = None;
            this.missing = None;
            this.confirm_password
                .update(cx, |state, cx| state.set_value("", window, cx));
            cx.notify();
        }));
        let confirm = controls::danger_action(leave_id, leave_label)
            .icon(trash_icon())
            .on_click(cx.listener(|this, _, window, cx| {
                this.confirm(window, cx);
            }));
        inset(
            v_flex()
                .gap(rems_from_px(8.))
                .child(form_text(warning))
                .child(self.checked_field(
                    tr("Master password"),
                    &self.confirm_password,
                    controls::text_field(&self.confirm_password).mask_toggle(),
                    cx,
                ))
                .child(controls::dialog_footer(cancel, confirm)),
        )
        .into_any_element()
    }

    fn render_create_or_join(&self, cx: &mut Context<Self>) -> Div {
        let is_busy = self.is_busy(cx);
        let create_id = SharedString::from("team-create");
        let join_id = SharedString::from("team-join");
        let mut rows = Vec::new();
        if !self.has_team_keys(cx) {
            rows.push(
                block(form_text(tr(
                    "The first time you create or join a team, flint makes the keys your \
                     account signs with. Enter your master password once to confirm.",
                )))
                .child(self.checked_field(
                    tr("Master password"),
                    &self.first_password,
                    controls::text_field(&self.first_password).mask_toggle(),
                    cx,
                ))
                .into_any_element(),
            );
        }
        let create = controls::primary_button(create_id.clone(), tr("Create team"))
            .icon(IconName::Plus)
            .loading(self.is_spinning(&create_id, cx))
            .disabled(is_busy)
            .on_click(cx.listener(|this, _, window, cx| this.create_team(window, cx)));
        let join = controls::quiet_button(join_id.clone(), tr("Join"))
            .icon(IconName::ArrowRight)
            .loading(self.is_spinning(&join_id, cx))
            .disabled(is_busy)
            .on_click(cx.listener(|this, _, window, cx| this.join_team(window, cx)));
        rows.push(self.field_row(tr("Team name"), &self.team_name, create, cx));
        rows.push(self.field_row(tr("Invite link"), &self.invite_link, join, cx));
        group(tr("Create or join a team"), rows)
    }

    /// A labelled field at the full width of the group, its button at the end.
    fn field_row(
        &self,
        label: &'static str,
        input: &Entity<InputState>,
        button: Button,
        cx: &App,
    ) -> AnyElement {
        let field = h_flex()
            .gap(rems_from_px(8.))
            .child(div().flex_1().min_w_0().child(controls::text_field(input)))
            .child(button);
        block(self.checked_field(label, input, field, cx)).into_any_element()
    }
}

impl Render for TeamsPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(teams) = self.teams(cx) else {
            return self.render_signed_out(cx);
        };
        let mut pane = v_flex()
            .child(self.render_title_actions(cx))
            .child(self.render_intro(cx));
        for team in &teams {
            pane = pane.child(self.render_team(team, cx));
        }
        pane.child(findable(
            tr("Create or join a team"),
            self.render_create_or_join(cx),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{ProxyChoice, ServerEntrySummary};

    fn host(label: &str, address: &str) -> ServerEntrySummary {
        ServerEntrySummary {
            id: Uuid::new_v4(),
            label: label.into(),
            host: address.into(),
            port: 22,
            username: "root".into(),
            os: None,
            last_opened_at: None,
            group_name: None,
            tag_names: Vec::new(),
            proxy: ProxyChoice::Default,
            team_name: None,
        }
    }

    #[test]
    fn a_teams_hosts_come_first_and_other_teams_hosts_are_left_out() {
        let (team, other_team) = (Uuid::new_v4(), Uuid::new_v4());
        let hosts = [
            host("zeta", "z"),
            host("alpha", "a"),
            host("mine", "m"),
            host("theirs", "t"),
        ];
        let (shared, elsewhere) = (hosts[0].id, hosts[3].id);
        let team_of = |id| match id {
            id if id == shared => Some(team),
            id if id == elsewhere => Some(other_team),
            _ => None,
        };

        let rows = host_rows(&hosts, team_of, team);
        let labels: Vec<&str> = rows.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(labels, ["zeta", "alpha", "mine"]);
        assert!(rows[0].is_shared && !rows[1].is_shared);
    }

    #[test]
    fn a_host_without_a_name_goes_by_its_address() {
        let rows = host_rows(&[host("  ", "10.0.0.5")], |_| None, Uuid::new_v4());
        assert_eq!(rows[0].label, "10.0.0.5");
        assert_eq!(rows[0].address, "root@10.0.0.5");
    }

    #[test]
    fn a_member_without_a_login_is_not_shown_as_one() {
        assert_eq!(member_name(Some(&"octocat".to_string())), "@octocat");
        assert_eq!(member_name(None), "someone who left");
    }

    #[test]
    fn the_removal_question_counts_everyone_who_goes() {
        let title = |has_left, count| removal_question("@octocat", "Ops", has_left, count).0;
        assert_eq!(title(false, 1), "Remove @octocat?");
        assert_eq!(title(true, 1), "Remove 1 person who left?");
        assert_eq!(title(true, 3), "Remove 3 people who left?");
    }

    #[test]
    fn the_filter_looks_at_the_name_and_the_address() {
        let rows = host_rows(&[host("Web", "10.0.0.5")], |_| None, Uuid::new_v4());
        assert!(matches_filter(&rows[0], ""));
        assert!(matches_filter(&rows[0], " web "));
        assert!(matches_filter(&rows[0], "root@10"));
        assert!(!matches_filter(&rows[0], "db"));
    }
}
