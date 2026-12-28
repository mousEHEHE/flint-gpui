//! The tmux sessions.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex, IconName, Sizable as _,
};

use super::super::row_button;
use super::{listed, row_text, tool_row, ServerTools};
use crate::host_tools::tmux::{self, TmuxSession};
use crate::i18n::tr;
use crate::theme;
use crate::trn;
use crate::ui::name_dialog::{self, NameRequest};
use crate::ui::rems_from_px;

impl ServerTools {
    pub(super) fn render_tmux(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let listing = &self.host.tmux;
        let rows = listing
            .rows
            .iter()
            .map(|session| self.render_tmux_session(session, cx))
            .collect();
        let rows = listed(rows).into_iter().collect();
        let empty = tr("No sessions yet. What runs in one goes on after you disconnect.");
        let mut children = self.render_listing(listing, empty, rows, cx);
        if listing.is_loaded {
            let new_session = Button::new("server-tmux-new")
                .small()
                .h(rems_from_px(24.))
                .ghost()
                .icon(IconName::Plus)
                .child(tr("New session"))
                .on_click(cx.listener(|this, _, window, cx| this.ask_for_tmux_session(window, cx)));
            children.push(h_flex().child(new_session).into_any_element());
        }
        children
    }

    fn render_tmux_session(&self, session: &TmuxSession, cx: &Context<Self>) -> AnyElement {
        let command = session.attach_command();
        let label = format!("tmux {}", session.name);
        let mut details = trn!(session.windows, "{count} window", "{count} windows");
        if session.is_attached {
            details.push_str(tr(" \u{b7} attached"));
        }
        tool_row(command.clone().into())
            .child(row_text(
                session.name.clone(),
                None,
                details,
                theme::text_dim(),
                cx,
            ))
            .child(
                row_button(
                    "attach",
                    "icons/terminal.svg",
                    tr("Attach in a new tab"),
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_terminal(&command, label.clone(), cx)
                })),
            )
            .into_any_element()
    }

    fn ask_for_tmux_session(&self, window: &mut Window, cx: &mut Context<Self>) {
        let request = NameRequest {
            title: tr("New tmux session"),
            initial: "main".to_string(),
            placeholder: tr("Name"),
            confirm_label: tr("Open"),
        };
        let this = cx.weak_entity();
        name_dialog::ask(request, window, cx, move |name, _, cx| {
            let command = tmux::new_session_command(name);
            this.update(cx, |this, cx| {
                this.open_terminal(&command, format!("tmux {name}"), cx)
            })
            .ok();
            Ok(())
        });
    }
}
