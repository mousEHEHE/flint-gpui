//! The "AI agents" page: the main switch, how to connect an agent, what each host allows,
//! and the last calls.

use gpui::prelude::*;
use gpui::{ClipboardItem, Context, Entity, SharedString, Window};
use gpui_component::{h_flex, v_flex};
use uuid::Uuid;

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::mcp;
use crate::ui::agent_service::{AgentService, LogEntry, Outcome};
use crate::ui::controls::{self, group};
use crate::ui::file_pane::fmt_local_clock;
use crate::ui::servers_view::host_name;
use crate::ui::{hidden_hosts, rems_from_px, VaultState};
use crate::vault::{AgentPermission, VaultError};
use crate::{key, trf};

use super::common::{findable, wide_row};

const ABOUT: &str = key!(
    "They can run commands and read and write files on the hosts you choose, but never get a \
    password or a key"
);
const SWITCH: &str = key!("Let AI agents use hosts");
const WARNING: &str = key!(
    "Any program you run on this computer can connect, not only your agent. \
    \u{201C}Allow\u{201D} lets all of them use the host without asking you."
);

pub struct AgentsPane {
    vault_state: Entity<VaultState>,
    service: Entity<AgentService>,
    error: Option<String>,
}

struct HostRow {
    id: Uuid,
    label: String,
    team_name: Option<String>,
    permission: AgentPermission,
}

impl AgentsPane {
    pub fn new(vault_state: Entity<VaultState>, cx: &mut Context<Self>) -> Self {
        let service = AgentService::global(cx);
        cx.observe(&service, |_, _, cx| cx.notify()).detach();
        cx.observe(&vault_state, |_, _, cx| cx.notify()).detach();
        Self {
            vault_state,
            service,
            error: None,
        }
    }

    fn change(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut AgentService, &mut Context<AgentService>) -> Result<(), VaultError>,
    ) {
        let changed = self.service.update(cx, change);
        self.error = changed.err().map(|error| {
            tracing::error!(?error, "could not save what coding agents may do");
            trf!("Not saved: {error}", error = tr_error(error))
        });
        cx.notify();
    }

    fn hosts(&self, cx: &Context<Self>) -> Vec<HostRow> {
        let Some(vault) = self.vault_state.read(cx).manager() else {
            return Vec::new();
        };
        let entries = vault.list_entries().unwrap_or_default().into_iter();
        let mut hosts: Vec<HostRow> = entries
            .filter(|entry| !hidden_hosts::is_hidden(entry.id, cx))
            .map(|entry| HostRow {
                permission: vault.agent_permission(entry.id),
                id: entry.id,
                label: host_name(&entry),
                team_name: entry.team_name,
            })
            .collect();
        hosts.sort_by_key(|host| host.label.to_lowercase());
        hosts
    }

    fn is_on(&self, cx: &Context<Self>) -> bool {
        let vault = self.vault_state.read(cx).manager();
        vault.is_some_and(|vault| vault.is_agent_access_on())
    }

    fn render_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_on = self.is_on(cx);
        let this = cx.weak_entity();
        let switch = controls::switch("agents-on", is_on, move |is_on, _, cx| {
            this.update(cx, |this, cx| {
                this.change(cx, |service, cx| service.set_on(is_on, cx))
            })
            .ok();
        });
        findable(
            tr(SWITCH),
            wide_row(controls::row_label(tr(SWITCH)), tr(ABOUT), switch),
        )
    }

    fn render_setup(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let binary = std::env::current_exe().unwrap_or_default();
        let command = mcp::setup_command(&binary.to_string_lossy());
        let copy = controls::quiet_button("agents-copy", tr("Copy")).on_click({
            let command = command.clone();
            move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(command.clone()))
        });
        let mono = crate::ui::terminal_element::terminal_font_family(cx);
        let line = h_flex()
            .gap(rems_from_px(12.))
            .items_center()
            .child(
                gpui::div()
                    .flex_1()
                    .min_w_0()
                    .font_family(mono)
                    .text_size(rems_from_px(12.))
                    .text_color(crate::theme::text_editor())
                    .child(command),
            )
            .child(copy);
        let about = tr(
            "Run this once in a terminal to add flint to Claude Code. For another agent, \
            use the part after the two dashes as the command of an MCP server.",
        );
        findable(
            tr("Connect an agent"),
            controls::block(
                v_flex()
                    .gap(rems_from_px(8.))
                    .child(controls::row_label(tr("Connect an agent")))
                    .child(line)
                    .child(controls::description_text(about)),
            ),
        )
    }

    fn render_host(&self, host: HostRow, cx: &mut Context<Self>) -> impl IntoElement {
        let id = host.id;
        let mut options: Vec<(AgentPermission, SharedString)> = vec![
            (AgentPermission::Off, tr("Off").into()),
            (AgentPermission::Ask, tr("Ask").into()),
        ];
        if host.team_name.is_none() {
            options.push((AgentPermission::Allow, tr("Allow").into()));
        }
        let this = cx.weak_entity();
        let control = controls::segmented_if(
            self.is_on(cx),
            format!("agents-host-{id}"),
            options,
            Some(host.permission),
            move |permission, _, cx| {
                this.update(cx, |this, cx| {
                    this.change(cx, |service, cx| service.set_permission(id, permission, cx))
                })
                .ok();
            },
        );
        let is_granted =
            host.permission == AgentPermission::Ask && self.service.read(cx).has_grant(id);
        let about = match host.team_name {
            _ if is_granted => {
                Some(tr("Allowed until flint is locked. Choose Ask to be asked again.").to_string())
            }
            Some(team) => Some(trf!("{team} \u{b7} a team host always asks", team = team)),
            None => None,
        };
        controls::row(host.label, about.map(SharedString::from), control)
    }
}

impl Render for AgentsPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let access = vec![
            self.render_switch(cx).into_any_element(),
            self.render_setup(cx).into_any_element(),
        ];
        let hosts: Vec<_> = self
            .hosts(cx)
            .into_iter()
            .map(|host| self.render_host(host, cx).into_any_element())
            .collect();
        let hosts = if hosts.is_empty() {
            let nobody = controls::list_empty(tr("There are no hosts yet."));
            group(tr("Hosts"), vec![nobody.into_any_element()])
        } else {
            let turn_on = (!self.is_on(cx)).then(|| {
                trf!(
                    "First turn on \u{201C}{switch}\u{201D}.",
                    switch = tr(SWITCH)
                )
            });
            group(tr("Hosts"), hosts)
                .children(turn_on.map(|text| controls::description_text(text).mt(rems_from_px(8.))))
        };
        let service = self.service.read(cx);
        let socket_error = service.server_error.as_ref();
        let socket_error = socket_error
            .map(|error| trf!("Agents cannot connect: {error}.", error = tr_error(error)));
        let calls: Vec<_> = service
            .log()
            .enumerate()
            .map(|(ix, entry)| render_call(ix, entry).into_any_element())
            .collect();
        let calls = if calls.is_empty() {
            let nothing = controls::list_empty(tr("No calls since flint was unlocked."));
            group(tr("Last calls"), vec![nothing.into_any_element()])
        } else {
            group(tr("Last calls"), calls)
        };
        v_flex()
            .child(group("", access))
            .child(controls::description_text(tr(WARNING)).mt(rems_from_px(8.)))
            .children(
                self.error
                    .clone()
                    .into_iter()
                    .chain(socket_error)
                    .map(|text| {
                        controls::status_line(text, crate::theme::red_error()).mt(rems_from_px(8.))
                    }),
            )
            .child(findable(tr("What each host allows"), hosts))
            .child(findable(tr("Last calls"), calls))
    }
}

fn render_call(ix: usize, entry: &LogEntry) -> impl IntoElement {
    let what = match entry.host.as_str() {
        "" => entry.tool.to_string(),
        host => format!("{} \u{b7} {host}", entry.tool),
    };
    controls::list_row(("agents-call", ix), false)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(controls::list_name(what).max_w_full())
                .when(!entry.subject.is_empty(), |el| {
                    el.child(
                        controls::list_mono(entry.subject.clone())
                            .flex_none()
                            .w_full(),
                    )
                }),
        )
        .child(controls::list_meta(outcome_text(entry.outcome)))
        .child(controls::list_meta(fmt_local_clock(entry.at)))
}

fn outcome_text(outcome: Outcome) -> String {
    match outcome {
        Outcome::Waiting => tr("Waits for you").to_string(),
        Outcome::Running => tr("Running").to_string(),
        Outcome::Done(Some(code)) if code != 0 => trf!("Done, exit code {code}", code = code),
        Outcome::Done(_) => tr("Done").to_string(),
        Outcome::Failed => tr("Failed").to_string(),
        Outcome::Denied => tr("Denied").to_string(),
        Outcome::Stopped => tr("Stopped").to_string(),
    }
}
