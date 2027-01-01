//! Forwards popover: start and stop the port forwards saved on a server.
//!
//! A pill in the terminal header shows how many are up, if any; it opens a
//! panel listing every forward the host defines, with what it routes and a
//! Start/Stop button. Forwards are defined in the server form, or started for
//! one session from the Tools tab. This panel only runs them.
//!
//! This is part of `impl ServerSession`, kept out of `server_session.rs` so
//! that file stays about the connection lifecycle.

use gpui::prelude::*;
use gpui::{div, AnyElement, Context, Hsla, SharedString};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::connection::{is_loopback_bind, ForwardKind, ForwardSpec};
use crate::core_errors::tr_error;
use crate::host_tools::ports::{self, OpenPort};
use crate::i18n::tr;
use crate::ssh::ForwardState;
use crate::theme;
use crate::ui::controls;
use crate::ui::rems_from_px;
use crate::ui::server_session::{ForwardRuntime, ServerSession, ServerSessionEvent};
use crate::ui::terminal_tabs::header_button;
use crate::{trf, trn};

const POPOVER_W: f32 = 340.0;

impl ServerSession {
    pub fn toggle_forwards(&mut self, cx: &mut Context<Self>) {
        self.forwards_open = !self.forwards_open;
        // The two popovers share a corner, so only one can be open.
        self.tasks_open = false;
        cx.notify();
    }

    fn close_forwards(&mut self, cx: &mut Context<Self>) {
        self.forwards_open = false;
        cx.notify();
    }

    /// Start a stopped forward, or stop a running one. The result comes back
    /// as a `ForwardChanged` event, so nothing is assumed here.
    pub(crate) fn toggle_forward(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(conn) = self.connection.clone() else {
            return;
        };
        let Some(forward) = self.forwards.iter_mut().find(|f| f.spec.id == id) else {
            return;
        };
        let spec = forward.spec.clone();
        let is_bound = forward.is_bound();
        // The next reconnect leaves it as the user set it here.
        forward.is_wanted = !is_bound;
        forward.bind_tries_left = 0;
        cx.spawn(async move |_, _| {
            if is_bound {
                conn.stop_forward(spec.id).await;
            } else {
                conn.start_forward(spec).await;
            }
        })
        .detach();
    }

    /// Opens a port of the host on this computer until it is stopped or the
    /// session ends. Only 127.0.0.1 gets it, never the network.
    pub(crate) fn forward_open_port(&mut self, open: &OpenPort, cx: &mut Context<Self>) {
        let Some(conn) = self.connection.clone() else {
            return;
        };
        let generation = self.connection_generation;
        let open = open.clone();
        let port = open.port;
        cx.spawn(async move |this, cx| {
            let bind_port = cx
                .background_spawn(async move { ports::local_port(port, ports::is_local_port_free) })
                .await;
            let spec = this.update(cx, |session, cx| {
                if session.connection_generation != generation {
                    return None;
                }
                let Some(bind_port) = bind_port else {
                    cx.emit(ServerSessionEvent::Failed(trf!(
                        "Could not forward port {port}: no free port on this computer",
                        port = port
                    )));
                    return None;
                };
                cx.notify();
                session.add_session_forward(&open, bind_port)
            });
            if let Ok(Some(spec)) = spec {
                conn.start_forward(spec).await;
            }
        })
        .detach();
    }

    /// `None` when one to this port is up already. A stopped one is used
    /// again: with the same id the port can never be open twice.
    fn add_session_forward(&mut self, open: &OpenPort, bind_port: u16) -> Option<ForwardSpec> {
        let old = self
            .forwards
            .iter_mut()
            .find(|forward| forward.is_session_only && forward.leads_to(open));
        if let Some(forward) = old {
            if forward.is_bound() {
                return None;
            }
            forward.spec.bind_port = bind_port;
            forward.is_wanted = true;
            forward.state = ForwardState::Stopped { reason: None };
            return Some(forward.spec.clone());
        }
        let spec = ForwardSpec {
            id: uuid::Uuid::new_v4().to_string(),
            kind: ForwardKind::Local,
            bind_address: "127.0.0.1".to_string(),
            bind_port,
            target_host: open.target_host(),
            target_port: open.port,
        };
        self.forwards.push(ForwardRuntime {
            spec: spec.clone(),
            name: match open.processes.first() {
                Some(process) => process.clone(),
                None => trf!("Port {port}", port = open.port),
            },
            auto_start: false,
            is_session_only: true,
            state: ForwardState::Stopped { reason: None },
            is_wanted: true,
            bind_tries_left: 0,
        });
        Some(spec)
    }

    /// `is_icon`: an icon in place of the word, for the tab bar.
    pub fn render_forward_chip(&self, is_icon: bool, cx: &Context<Self>) -> Option<AnyElement> {
        // Without forwards it still shows on a live session, so they can be found.
        if self.forwards.is_empty() && !self.is_connected() {
            return None;
        }

        let bound = self.forwards.iter().filter(|f| f.is_bound()).count();
        let has_failed = self.forwards.iter().any(|f| f.failure().is_some());
        let tip: SharedString = match self.forwards.len() {
            0 => tr("Forwards").into(),
            count => trf!(
                "Port forwards: {bound} of {count} running",
                bound = bound,
                count = count
            )
            .into(),
        };
        let count_color = if has_failed {
            theme::run_red()
        } else {
            theme::text_dim()
        };
        let count = (!self.forwards.is_empty()).then(|| {
            div()
                .text_color(count_color)
                .child(format!("{bound}/{}", self.forwards.len()))
        });

        Some(
            header_button("forward-chip")
                .gap(rems_from_px(4.))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_forwards(cx)))
                .map(|chip| match is_icon {
                    // The count alone does not say what it counts.
                    true => chip
                        .child(
                            Icon::empty()
                                .path("icons/route.svg")
                                .size(rems_from_px(14.)),
                        )
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
                    false => chip.child(tr("Forwards")),
                })
                .children(count)
                .into_any_element(),
        )
    }

    pub fn render_forwards_popover(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.forwards_open || (self.forwards.is_empty() && !self.is_connected()) {
            return None;
        }

        let rows: Vec<AnyElement> = self
            .forwards
            .iter()
            .enumerate()
            .map(|(ix, forward)| self.render_forward_row(ix, forward, cx))
            .collect();

        let popover = v_flex()
            .occlude()
            .absolute()
            .right(rems_from_px(8.))
            .top(rems_from_px(4.))
            .w(rems_from_px(POPOVER_W))
            .map(crate::ui::float_chrome)
            .overflow_hidden()
            .child(self.render_forwards_head(cx))
            .child(
                div()
                    .id("forwards-pop-body")
                    .max_h(rems_from_px(360.))
                    .overflow_y_scroll()
                    .p(rems_from_px(6.))
                    .map(|body| {
                        if rows.is_empty() {
                            body.child(self.render_no_forwards(cx))
                        } else {
                            body.child(v_flex().gap(rems_from_px(theme::row_gap())).children(rows))
                        }
                    }),
            );

        Some(popover.into_any_element())
    }

    fn render_no_forwards(&self, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .p(rems_from_px(8.))
            .gap(rems_from_px(10.))
            .items_start()
            .child(
                div()
                    .w_full()
                    .text_size(rems_from_px(12.))
                    .text_color(theme::muted_gray())
                    .child(tr(
                        "A forward opens a port here or on the host through this connection. \
                         It is saved with the host, under Advanced.",
                    )),
            )
            .child(
                controls::quiet_button("forwards-add", tr("Add forward\u{2026}")).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.close_forwards(cx);
                        cx.emit(ServerSessionEvent::EditRequested {
                            entry_id: this.server_id.clone(),
                        });
                    }),
                ),
            )
            .into_any_element()
    }

    fn render_forwards_head(&self, cx: &Context<Self>) -> AnyElement {
        h_flex()
            .h(rems_from_px(36.))
            .pl(rems_from_px(14.))
            .pr(rems_from_px(6.))
            .items_center()
            .gap(rems_from_px(8.))
            .border_b(rems_from_px(theme::border_width()))
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .font_semibold()
                    .text_color(theme::muted_gray())
                    .child(tr("Port forwarding")),
            )
            .child(div().flex_1())
            .child(
                Button::new("forwards-close")
                    .ghost()
                    .icon(IconName::Close)
                    .small()
                    .size(rems_from_px(24.))
                    .on_click(cx.listener(|this, _, _, cx| this.close_forwards(cx))),
            )
            .into_any_element()
    }

    fn render_forward_row(
        &self,
        index: usize,
        forward: &ForwardRuntime,
        cx: &Context<Self>,
    ) -> AnyElement {
        let is_bound = forward.is_bound();
        let is_live = self.connection.is_some();
        let id = forward.spec.id.clone();

        h_flex()
            .id(("forward-row", index))
            .h(rems_from_px(40.))
            .items_center()
            .gap(rems_from_px(8.))
            .px(rems_from_px(8.))
            .rounded(rems_from_px(theme::row_radius()))
            .hover(|s| s.bg(theme::row_hover()))
            .child(forward_kind_pill(forward.spec.kind))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(rems_from_px(2.))
                    .child(
                        h_flex()
                            .gap(rems_from_px(5.))
                            .items_center()
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(rems_from_px(13.))
                                    .text_color(cx.theme().foreground)
                                    .truncate()
                                    .child(SharedString::from(forward.name.clone())),
                            )
                            .when(!is_loopback_bind(&forward.spec.bind_address), |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(rems_from_px(11.))
                                        .font_semibold()
                                        .text_color(theme::warning())
                                        .child(tr("public")),
                                )
                            })
                            .when(forward.is_session_only, |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(rems_from_px(11.))
                                        .text_color(theme::text_dim())
                                        .child(tr("this session")),
                                )
                            })
                            .child(div().flex_1())
                            .child({
                                let label = SharedString::from(state_label(
                                    &forward.state,
                                    forward.spec.bind_port,
                                ));
                                let tooltip_text = label.clone();
                                // A stop reason can be long; the tooltip keeps it readable.
                                div()
                                    .id(("forward-state", index))
                                    .flex_shrink_0()
                                    .max_w(rems_from_px(140.))
                                    .truncate()
                                    .text_size(rems_from_px(12.))
                                    .text_color(state_color(&forward.state))
                                    .tooltip(controls::long_tooltip(tooltip_text))
                                    .child(label)
                            }),
                    )
                    .child(
                        div()
                            .font_family(theme::mono_font())
                            .text_size(rems_from_px(12.))
                            .text_color(theme::text_dim())
                            .truncate()
                            .child(SharedString::from(forward.spec.route_label())),
                    ),
            )
            .child(
                Button::new(SharedString::from(format!("forward-toggle-{id}")))
                    .ghost()
                    .small()
                    .h(rems_from_px(24.))
                    .child(if is_bound { tr("Stop") } else { tr("Start") })
                    .when(!is_live, |b| b.disabled(true))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_forward(id.clone(), cx);
                    })),
            )
            .into_any_element()
    }
}

impl ForwardRuntime {
    /// A local forward to this very port of the host.
    pub(crate) fn leads_to(&self, open: &OpenPort) -> bool {
        self.spec.kind == ForwardKind::Local
            && self.spec.target_port == open.port
            && open.is_reached_at(&self.spec.target_host)
    }
}

/// What the forward is doing, in one short line.
pub(crate) fn state_label(state: &ForwardState, bind_port: u16) -> String {
    match state {
        // A remote forward on port 0 gets its port from the server, so the
        // route line does not show it.
        ForwardState::Bound { bound_port, active } if *bound_port != bind_port => {
            trf!(
                "port {port} \u{00b7} {activity}",
                port = bound_port,
                activity = activity_label(*active)
            )
        }
        ForwardState::Bound { active, .. } => activity_label(*active),
        ForwardState::Stopped { reason: None } => tr("stopped").to_string(),
        ForwardState::Stopped {
            reason: Some(reason),
        } => tr_error(reason),
    }
}

fn activity_label(active: u32) -> String {
    match active {
        0 => tr("listening").to_string(),
        n => trn!(n, "{count} connection", "{count} connections"),
    }
}

pub(crate) fn state_color(state: &ForwardState) -> Hsla {
    match state {
        ForwardState::Bound { .. } => theme::status_online(),
        ForwardState::Stopped { reason: None } => theme::text_dim(),
        ForwardState::Stopped { reason: Some(_) } => theme::run_red(),
    }
}

/// Small neutral pill showing a forward's kind (Local / Remote / SOCKS5).
pub(crate) fn forward_kind_pill(kind: ForwardKind) -> impl IntoElement {
    div()
        .flex_none()
        .h(rems_from_px(18.))
        .px(rems_from_px(4.))
        .flex()
        .items_center()
        .rounded(rems_from_px(theme::control_radius()))
        .bg(theme::element())
        .text_size(rems_from_px(11.))
        .text_color(theme::muted_gray())
        .child(tr(kind.display_label()))
}
