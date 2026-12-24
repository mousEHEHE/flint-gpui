//! The open ports, each with its forward.

use gpui::prelude::*;
use gpui::{div, AnyElement, ClipboardItem, Context, Div, SharedString, Stateful};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    tooltip::Tooltip,
    Sizable as _, StyledExt as _,
};

use super::super::row_button;
use super::{row_text, tool_row, ServerTools};
use crate::connection::is_loopback_bind;
use crate::host_tools::ports::OpenPort;
use crate::ssh::ForwardState;
use crate::theme;
use crate::ui::rems_from_px;
use crate::ui::server_session::ForwardRuntime;

impl ServerTools {
    pub(super) fn render_ports(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let forwards: Vec<ForwardRuntime> = self
            .session
            .upgrade()
            .map(|session| session.read(cx).forwards.clone())
            .unwrap_or_default();
        let listing = &self.host.ports;
        let rows = listing
            .rows
            .iter()
            .map(|open| self.render_port(open, &forwards, cx))
            .collect();
        self.render_listing(listing, "Nothing listens on a TCP port here.", rows, cx)
    }

    fn render_port(
        &self,
        open: &OpenPort,
        forwards: &[ForwardRuntime],
        cx: &Context<Self>,
    ) -> AnyElement {
        let process = open.processes.join(", ");
        let id: SharedString =
            format!("port-{}-{}-{process}", open.port, open.target_host()).into();
        let title = format!("{}  {process}", open.port);
        let mut ours = forwards.iter().filter(|forward| forward.leads_to(open));
        let bound = ours.clone().find_map(|forward| match forward.state {
            ForwardState::Bound { bound_port, .. }
                if is_loopback_bind(&forward.spec.bind_address) =>
            {
                Some((forward.spec.id.clone(), bound_port))
            }
            _ => None,
        });
        let failure = ours.find_map(|forward| forward.failure());
        let (details, color) = match (&bound, failure) {
            (Some((_, port)), _) => (format!("127.0.0.1:{port}"), theme::status_online()),
            (None, Some(reason)) => (reason.to_string(), theme::run_red()),
            (None, None) => (open.scope(), theme::text_dim()),
        };
        let warning = open.exposed_service().map(|service| {
            let text = format!("{service} is open to the network, not only to this host");
            div()
                .id("warning")
                .flex_none()
                .text_size(rems_from_px(11.))
                .font_semibold()
                .text_color(theme::warning())
                .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
                .child("PUBLIC")
                .into_any_element()
        });
        let tooltip: SharedString = format!("{title}\n{details}").into();
        let row = tool_row(id).child(
            row_text(title, warning, details, color, cx)
                .id("text")
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx)),
        );
        let row = match bound {
            Some((forward_id, port)) => row.children(self.forwarded_buttons(
                forward_id,
                format!("127.0.0.1:{port}"),
                open.local_url(port),
                cx,
            )),
            None => {
                let open = open.clone();
                row.child(
                    Button::new("forward")
                        .ghost()
                        .small()
                        .child("Forward")
                        .tooltip("Open it on this computer until you disconnect")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.session
                                .update(cx, |session, cx| session.forward_open_port(&open, cx))
                                .ok();
                        })),
                )
            }
        };
        row.into_any_element()
    }

    fn forwarded_buttons(
        &self,
        forward_id: String,
        address: String,
        url: String,
        cx: &Context<Self>,
    ) -> [Stateful<Div>; 3] {
        [
            row_button("open", "icons/external-link.svg", "Open in browser", cx)
                .on_click(move |_, _, cx| cx.open_url(&url)),
            row_button("copy", "icons/copy.svg", "Copy the address", cx).on_click(
                move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
                },
            ),
            row_button("stop", "icons/x.svg", "Stop forwarding", cx).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.session
                        .update(cx, |session, cx| {
                            session.toggle_forward(forward_id.clone(), cx)
                        })
                        .ok();
                },
            )),
        ]
    }
}
