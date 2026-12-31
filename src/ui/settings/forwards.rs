//! The port forwards of every host in one list. A forward lives in the session
//! of its host, so starting one opens the host when it is not open yet.

use gpui::prelude::*;
use gpui::{div, AnyElement, Context, Entity, SharedString, Subscription, WeakEntity};
use gpui_component::IconName;
use uuid::Uuid;

use super::common::list_title;
use super::view::{SettingsView, SettingsViewEvent};
use super::SettingsSection;
use crate::connection::ForwardKind;
use crate::i18n::tr;
use crate::ssh::ForwardState;
use crate::ui::controls::{self, group, TabStop as _};
use crate::ui::forwards_popover::{forward_kind_pill, state_color, state_label};
use crate::ui::rems_from_px;
use crate::ui::server_session::ServerSession;
use crate::ui::servers_view::natural_key;

/// An open session, with the redraw when it changes.
pub(super) struct OpenSession {
    session: WeakEntity<ServerSession>,
    _changed: Subscription,
}

struct ForwardRow {
    host: Uuid,
    host_name: String,
    id: String,
    name: String,
    kind: ForwardKind,
    route: String,
    bind_port: u16,
    /// `None` while the host is not open.
    state: Option<ForwardState>,
}

impl SettingsView {
    pub fn set_sessions(&mut self, sessions: &[Entity<ServerSession>], cx: &mut Context<Self>) {
        self.open_sessions = sessions
            .iter()
            .map(|session| OpenSession {
                session: session.downgrade(),
                _changed: cx.observe(session, |this, _, cx| {
                    if this.active_section == SettingsSection::Forwards {
                        cx.notify();
                    }
                }),
            })
            .collect();
        cx.notify();
    }

    fn forward_rows(&self, cx: &Context<Self>) -> Vec<ForwardRow> {
        let Some(vault) = self.vault_state.read(cx).manager() else {
            return Vec::new();
        };
        let mut hosts = vault.list_entries().unwrap_or_default();
        hosts.retain(|host| !crate::ui::hidden_hosts::is_hidden(host.id, cx));
        hosts.sort_by_cached_key(|host| natural_key(&host.label));
        let mut rows = Vec::new();
        for host in hosts {
            let Ok(entry) = vault.get_entry(host.id) else {
                continue;
            };
            let server_id = host.id.to_string();
            let session = self
                .open_sessions
                .iter()
                .filter_map(|open| open.session.upgrade())
                .find(|session| {
                    let session = session.read(cx);
                    session.server_id == server_id && session.is_connected()
                });
            for forward in &entry.forwards {
                let (spec, id) = (forward.spec(), forward.id.to_string());
                let state = session.as_ref().and_then(|session| {
                    let forwards = &session.read(cx).forwards;
                    let running = forwards.iter().find(|running| running.spec.id == id)?;
                    Some(running.state.clone())
                });
                rows.push(ForwardRow {
                    host: host.id,
                    host_name: crate::ui::servers_view::host_name(&host),
                    id,
                    name: forward.name.clone(),
                    kind: spec.kind,
                    route: spec.route_label(),
                    bind_port: spec.bind_port,
                    state,
                });
            }
        }
        rows
    }

    pub(super) fn render_forwards(&self, cx: &mut Context<Self>) -> AnyElement {
        let forwards = self.forward_rows(cx);
        let title = controls::title_row(list_title(tr("Port forwarding"), forwards.len()));
        let add = controls::primary_button("add-forward-btn", tr("New forward"))
            .icon(IconName::Plus)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsViewEvent::NewForward)));
        if forwards.is_empty() {
            let empty = controls::empty_state(
                SettingsSection::Forwards.icon(),
                tr("No port forwards yet"),
                tr("Open a port of a server on this computer, or the other way round."),
                vec![add.into_any_element()],
            );
            let card = group("", vec![empty.into_any_element()]);
            return controls::page("forwards-page", title, card).into_any_element();
        }
        let rows = forwards
            .into_iter()
            .map(|forward| forward_row(forward, cx))
            .collect();
        controls::page("forwards-page", title.child(add), group("", rows)).into_any_element()
    }
}

fn forward_row(forward: ForwardRow, cx: &mut Context<SettingsView>) -> AnyElement {
    let ForwardRow {
        host,
        host_name,
        id,
        name,
        kind,
        route,
        bind_port,
        state,
    } = forward;
    let is_bound = matches!(state, Some(ForwardState::Bound { .. }));
    // "Stopped" says no more than the button does.
    let state = state.filter(|state| !matches!(state, ForwardState::Stopped { reason: None }));
    let state = state.map(|state| {
        let label = SharedString::from(state_label(&state, bind_port));
        div()
            .id(SharedString::from(format!("forward-state-{id}")))
            .flex_none()
            .max_w(rems_from_px(160.))
            .truncate()
            .text_size(rems_from_px(12.))
            .text_color(state_color(&state))
            .tooltip(controls::long_tooltip(label.clone()))
            .child(label)
    });
    let label = if is_bound { tr("Stop") } else { tr("Start") };
    let toggle_id = SharedString::from(format!("forward-toggle-{id}"));
    let row_id = SharedString::from(format!("forward-row-{id}"));
    let toggle =
        controls::quiet_button(toggle_id, label).on_click(cx.listener(move |_, _, _, cx| {
            cx.stop_propagation();
            cx.emit(SettingsViewEvent::ToggleForward {
                host,
                forward: id.clone(),
            });
        }));
    controls::list_row(row_id, false)
        .tab_stop_ring()
        .cursor_pointer()
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(SettingsViewEvent::EditHost(host))))
        .child(forward_kind_pill(kind))
        .child(controls::list_name(name))
        .child(controls::list_mono(route))
        .children(state)
        .child(
            controls::list_meta(host_name)
                .max_w(rems_from_px(140.))
                .truncate(),
        )
        .child(toggle)
        .into_any_element()
}
