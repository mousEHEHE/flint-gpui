//! The tabs along the top of the window, the layout people know from Termius.

use gpui::{Anchor, MouseButton, MouseDownEvent, Pixels, Point, SharedString, Stateful};

use super::*;
use crate::theme;
use crate::ui::context_menu::{ContextMenu, ContextMenuItem};
use crate::ui::controls::TabStop as _;
use crate::ui::host_icon::{host_glyph, sidebar_glyph_color};
use crate::ui::keymap;
use crate::ui::shortcut_hints::{badge, tab_key};
use crate::ui::sidebar::{session_dot, status_dot};

const TAB_HEIGHT: f32 = 30.;

/// The tab whose menu is open, and where it was clicked.
pub(super) struct TabMenu {
    session: WeakEntity<ServerSession>,
    at: Point<Pixels>,
}

fn tab(id: impl Into<gpui::ElementId>, is_active: bool) -> Stateful<gpui::Div> {
    h_flex()
        .id(id)
        .tab_button()
        .h(rems_from_px(TAB_HEIGHT))
        .px(rems_from_px(12.))
        .gap(rems_from_px(8.))
        .items_center()
        .rounded(rems_from_px(theme::control_radius()))
        .text_size(rems_from_px(13.))
        .cursor_pointer()
        .map(|el| match is_active {
            true => el
                .bg(theme::row_selected())
                .text_color(theme::text())
                .font_weight(gpui::FontWeight::MEDIUM)
                .hover(|s| s.bg(theme::row_selected_hover())),
            false => el
                .text_color(theme::muted_gray())
                .hover(|s| s.bg(theme::row_hover()))
                .active(|s| s.bg(theme::element_active())),
        })
}

/// The name of a fixed tab, in its tooltip when there is no room.
fn named(tab: Stateful<gpui::Div>, name: &'static str, is_tight: bool) -> Stateful<gpui::Div> {
    match is_tight {
        true => tab.tooltip(move |window, cx| Tooltip::new(name).build(window, cx)),
        false => tab.child(name),
    }
}

fn tab_icon(path: &'static str, is_active: bool) -> Icon {
    let color = match is_active {
        true => theme::accent(),
        false => theme::muted_gray(),
    };
    Icon::empty()
        .path(path)
        .size(rems_from_px(15.))
        .flex_none()
        .text_color(color)
}

/// Shows on the tab in front, and on the others under the mouse.
fn tab_close(
    id: impl Into<gpui::ElementId>,
    tip: &'static str,
    is_active: bool,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .size(rems_from_px(18.))
        .mr(rems_from_px(-5.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px(4.))
        .text_color(theme::text_dim())
        .when(!is_active, |el| {
            el.invisible().group_hover("session-tab", |s| s.visible())
        })
        .hover(|s| s.bg(theme::element_hover()).text_color(theme::text()))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(Icon::new(IconName::Close).size(rems_from_px(12.)))
}

impl AppView {
    pub(super) fn render_tab_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let room = f32::from(window.viewport_size().width) / f32::from(window.rem_size())
            * theme::UI_REM_BASE;
        // The fixed tabs give up their names, or the window's buttons would be cut off.
        let is_tight = room < 780.;
        // Under Settings no tab is on screen.
        let is_page = self.settings_view.is_none();
        // Keys, forwards and snippets are beside the hosts, under the same tab.
        let is_hosts = self.is_vault_page_open(cx)
            || is_page
                && self.active_tab >= self.tabs.len()
                && !self.is_grid_shown
                && !self.is_files_shown;
        let is_sidebar_shown =
            self.settings_view.is_some() || is_hosts && Preferences::is_sidebar_shown(cx);
        let sidebar = window_chrome::sidebar_toggle(
            is_sidebar_shown,
            cx,
            Box::new(cx.listener(|this, _, window, cx| {
                // Settings navigate from the sidebar, so there it stays.
                if this.settings_view.is_none() || this.is_vault_page_open(cx) {
                    this.toggle_sidebar(cx);
                } else {
                    this.leave_settings_for(window, cx, |this, _, cx| this.show_all_servers(cx));
                }
            })),
        );
        let hosts = tab("tab-hosts", is_hosts)
            .flex_none()
            .child(tab_icon("icons/servers.svg", is_hosts))
            .map(|el| named(el, tr("Hosts"), is_tight))
            .on_click(cx.listener(|this, _, window, cx| {
                this.leave_settings_for(window, cx, |this, _, cx| this.show_all_servers(cx))
            }));
        let files = tab("tab-sftp", is_page && self.is_files_shown)
            .flex_none()
            .child(tab_icon(
                "icons/arrow-left-right.svg",
                is_page && self.is_files_shown,
            ))
            .map(|el| named(el, "SFTP", is_tight))
            .on_click(cx.listener(|this, _, window, cx| {
                this.leave_settings_for(window, cx, Self::show_files)
            }));
        let has_grid = self.is_grid_tab_shown(cx);
        let grid = has_grid.then(|| self.render_grid_tab(is_page, is_tight, cx));
        let can_open_grid = is_page && !has_grid && self.grid.read(cx).terminal_count() > 1;
        let open_grid = can_open_grid.then(|| {
            window_chrome::leading_button(
                "tab-bar-grid",
                Icon::empty().path("icons/layout-grid.svg"),
                keymap::with_label(
                    &format!("Workspace: {}", tr("All terminals side by side")),
                    "tabs.grid",
                    cx,
                )
                .into(),
                "tabs.grid",
                cx,
                Box::new(cx.listener(|this, _, window, cx| this.toggle_grid(window, cx))),
            )
        });
        let session_controls = self
            .session_on_screen()
            .filter(|session| is_page && session.read(cx).has_header())
            .cloned()
            .map(|session| {
                session.update(cx, |session, cx| session.render_tab_bar_controls(room, cx))
            });
        let sessions: Vec<AnyElement> = self
            .tab_order(cx)
            .into_iter()
            .enumerate()
            .map(|(position, ix)| self.render_session_tab(position, ix, is_page, cx))
            .collect();
        let has_sessions = !sessions.is_empty();
        let search = window_chrome::leading_button(
            "tab-bar-search",
            Icon::new(IconName::Search),
            window_chrome::palette_tooltip(cx),
            "app.command_palette",
            cx,
            Box::new(cx.listener(|this, _, window, cx| this.toggle_command_palette(window, cx))),
        );
        let new_tab = window_chrome::leading_button(
            "tab-bar-new",
            Icon::new(IconName::Plus),
            tr("Open a host").into(),
            "",
            cx,
            Box::new(cx.listener(|this, _, window, cx| {
                this.toggle_command_palette(window, cx);
                this.is_palette_for_new_tab = true;
            })),
        );
        let update_mark = window_chrome::update_mark(
            cx,
            Box::new(cx.listener(|this, _, window, cx| this.open_update_mark(window, cx))),
        );
        #[cfg(not(target_os = "macos"))]
        let window_controls = Some(window_chrome::window_controls(window));
        #[cfg(target_os = "macos")]
        let window_controls: Option<gpui::Div> = None;

        h_flex()
            .flex_none()
            .w_full()
            .h(window_chrome::TITLE_BAR_HEIGHT)
            .pl(window_chrome::left_margin(window))
            .pr(rems_from_px(12.))
            .gap(rems_from_px(4.))
            .items_center()
            .bg(theme::sidebar_background())
            .border_b(rems_from_px(theme::border_width()))
            .border_color(theme::seam())
            .child(sidebar)
            .child(hosts)
            .child(files)
            // Moves the window too: with many tabs there is little else to hold.
            .child(
                window_chrome::drag_region("tab-bar-separator")
                    .flex_none()
                    .w(rems_from_px(13.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(rems_from_px(1.))
                            .h(rems_from_px(18.))
                            .bg(theme::seam()),
                    ),
            )
            .child(
                h_flex()
                    .id("session-tabs")
                    // A tab and a half, so that it shows there is more.
                    .min_w(rems_from_px(if has_sessions { 150. } else { 0. }))
                    .h_full()
                    .gap(rems_from_px(4.))
                    .items_center()
                    .overflow_x_scroll()
                    .track_scroll(&self.tab_scroll)
                    .children(sessions),
            )
            .children(grid)
            .child(new_tab)
            .child(window_chrome::drag_region("tab-bar-drag").min_w(rems_from_px(60.)))
            .children(open_grid)
            .children(session_controls)
            .child(search)
            .children(update_mark)
            .children(window_controls)
            .children(self.render_tab_menu(cx))
            .into_any_element()
    }

    pub(super) fn is_grid_tab_shown(&self, cx: &App) -> bool {
        Preferences::is_tabs_on_top(cx)
            && (self.is_grid_shown || self.has_grid_tab && self.grid.read(cx).terminal_count() > 1)
    }

    /// Named as in Termius, in every language.
    fn render_grid_tab(&self, is_page: bool, is_tight: bool, cx: &mut Context<Self>) -> AnyElement {
        let is_active = is_page && self.is_grid_shown;
        let close = tab_close(
            "tab-grid-close",
            tr("Close Workspace, the terminals stay open"),
            is_active,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.close_grid(window, cx);
        }));
        tab("tab-grid", is_active)
            .group("session-tab")
            .flex_none()
            .w(rems_from_px(if is_tight { 62. } else { 140. }))
            .child(tab_icon("icons/layout-grid.svg", is_active))
            .map(|el| match is_tight {
                true => named(el, "Workspace", true),
                false => el.child(div().flex_1().min_w_0().truncate().child("Workspace")),
            })
            .child(close)
            .on_click(cx.listener(|this, _, window, cx| {
                this.leave_settings_for(window, cx, |this, window, cx| {
                    if !this.is_grid_shown {
                        this.toggle_grid(window, cx);
                    }
                })
            }))
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _, window, cx| this.close_grid(window, cx)),
            )
            .into_any_element()
    }

    fn render_session_tab(
        &self,
        position: usize,
        ix: usize,
        is_page: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let session = &self.tabs[ix];
        let weak = session.downgrade();
        let session = session.read(cx);
        let is_active = is_page && self.session_on_screen() == Some(&self.tabs[ix]);
        let name: SharedString = match session.is_local {
            true => tr("Local terminal").into(),
            false => session.conn_info.display_name().to_string().into(),
        };
        let icon = match session.is_local {
            true => Icon::new(IconName::SquareTerminal)
                .size(rems_from_px(14.))
                .flex_none()
                .into_any_element(),
            false => {
                let os = session.os.as_deref();
                let color = sidebar_glyph_color(os, is_active, true);
                host_glyph(os, 14., color).into_any_element()
            }
        };
        let unseen = session
            .unseen
            .has_unseen
            .then(|| session_dot(session.finished_status(cx), cx));
        let status = session_status(session);
        // A dot on every live tab says nothing; one that is not is worth a mark.
        let status = match status {
            HostStatus::Connected => None,
            _ => status_dot(status, cx),
        };
        let color = session
            .color
            .and_then(theme::host_color)
            .map(crate::ui::host_color::row_mark);
        let hint = tab_key(position, cx).filter(|_| shortcut_hints::is_shown(cx));
        let (show, close, middle, menu) = (weak.clone(), weak.clone(), weak.clone(), weak);
        let close_button = tab_close(("tab-close", ix), tr("Close session"), is_active).on_click(
            cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.close_tab_of(&close, window, cx);
            }),
        );
        // The address is nowhere else on screen.
        let tooltip: SharedString = match session.is_local {
            true => name.clone(),
            false => {
                let conn = &session.conn_info;
                let address = format!("{}@{}:{}", conn.username, conn.host, conn.port);
                format!("{name}  {address}").into()
            }
        };
        tab(("session-tab", ix), is_active)
            .group("session-tab")
            .relative()
            .overflow_hidden()
            .flex_shrink(1.)
            .min_w(rems_from_px(130.))
            .max_w(rems_from_px(220.))
            .children(color)
            .child(icon)
            .child(div().flex_1().min_w_0().truncate().child(name.clone()))
            .children(status)
            .children(unseen)
            .child(match hint {
                Some(keys) => badge(keys).into_any_element(),
                None => close_button.into_any_element(),
            })
            // It would cover the menu.
            .when(self.tab_menu.is_none(), |el| {
                el.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                let show = show.clone();
                this.leave_settings_for(window, cx, move |this, window, cx| {
                    if let Some(ix) = this.tab_index_of(&show) {
                        this.set_active_tab(ix, window, cx);
                    }
                })
            }))
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| this.close_tab_of(&middle, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.tab_menu = Some(TabMenu {
                        session: menu.clone(),
                        at: event.position,
                    });
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn render_tab_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let menu = self.tab_menu.as_ref()?;
        let session = menu.session.upgrade()?;
        let (reconnect, close) = (menu.session.clone(), menu.session.clone());
        let mut items = Vec::new();
        if session.read(cx).can_open_terminal() {
            // With one shell there is no strip with these buttons.
            let item = |id, label, command, run: fn(&mut ServerSession, &mut Context<_>)| {
                let session = menu.session.clone();
                ContextMenuItem::new(
                    id,
                    label,
                    cx.listener(move |this, _, window, cx| {
                        this.tab_menu = None;
                        if let Some(ix) = this.tab_index_of(&session) {
                            this.set_active_tab(ix, window, cx);
                            this.tabs[ix].clone().update(cx, run);
                        }
                        cx.notify();
                    }),
                )
                .bound_shortcut(keymap::label(command, cx))
            };
            items.push(
                item(
                    "tab-menu-terminal",
                    tr("New terminal"),
                    "tabs.new_terminal",
                    ServerSession::open_extra_terminal,
                )
                .icon("icons/square-terminal.svg"),
            );
            items.push(
                item(
                    "tab-menu-split",
                    tr("Split terminal"),
                    "tabs.split",
                    ServerSession::split_terminal,
                )
                .icon("icons/columns-2.svg"),
            );
            if !session.read(cx).is_local {
                items.push(
                    item(
                        "tab-menu-local",
                        tr("Local terminal beside"),
                        "tabs.local_beside",
                        ServerSession::open_local_beside,
                    )
                    .icon("icons/monitor.svg"),
                );
            }
        }
        if !session.read(cx).is_local {
            items.push(
                ContextMenuItem::new(
                    "tab-menu-reconnect",
                    tr("Reconnect"),
                    cx.listener(move |this, _, window, cx| {
                        this.tab_menu = None;
                        if let Some(session) = reconnect.upgrade() {
                            this.reconnect_session_asking(&session, window, cx);
                        }
                        cx.notify();
                    }),
                )
                .icon("icons/rotate-cw.svg"),
            );
        }
        items.push(
            ContextMenuItem::new(
                "tab-menu-close",
                tr("Close session"),
                cx.listener(move |this, _, window, cx| {
                    this.tab_menu = None;
                    this.close_tab_of(&close, window, cx);
                    cx.notify();
                }),
            )
            .icon("icons/x.svg"),
        );
        Some(ContextMenu::new(
            "tab-menu",
            menu.at,
            Anchor::TopLeft,
            cx.listener(|this, _, _, cx| {
                this.tab_menu = None;
                cx.notify();
            }),
            items,
        ))
    }

    fn tab_index_of(&self, session: &WeakEntity<ServerSession>) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.downgrade() == *session)
    }

    fn close_tab_of(
        &mut self,
        session: &WeakEntity<ServerSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.tab_index_of(session) {
            self.close_tab_asking(ix, window, cx);
        }
    }

    /// The tab in front may be past the end of a full bar.
    pub(super) fn scroll_to_front_tab(&self, cx: &App) {
        let position = self
            .tab_order(cx)
            .iter()
            .position(|ix| *ix == self.active_tab);
        if let Some(position) = position {
            self.tab_scroll.scroll_to_item(position);
        }
    }
}

pub(super) fn session_status(session: &ServerSession) -> HostStatus {
    if !session.terminals.is_empty() || session.is_local {
        HostStatus::Connected
    } else if session.disconnected.is_some() || session.has_connect_failure() {
        HostStatus::Disconnected
    } else {
        HostStatus::Connecting
    }
}
