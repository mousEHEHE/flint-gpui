use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    div, px, relative, Anchor, AnyElement, Context, Entity, EventEmitter, MouseButton,
    MouseDownEvent, Pixels, Point, SharedString, Window,
};
use gpui_component::{
    h_flex,
    input::{InputEvent, InputState},
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, Icon, IconName,
};
use uuid::Uuid;

use crate::core_errors::tr_error;
use crate::i18n::{tr, tr_in};
use crate::preferences::{HostSubtitle, Preferences};
use crate::theme as flint_theme;
use crate::ui::command_marks::CommandStatus;
use crate::ui::context_menu::{ContextMenuItem, PopoverMenu};
use crate::ui::controls::{self, TabStop as _, TrPlaceholder as _};
use crate::ui::host_icon::{host_glyph, sidebar_glyph_color};
use crate::ui::host_labels::{self, LabelChange, PickHandler};
use crate::ui::host_sharing;
use crate::ui::import_view::{is_termius_offer_shown, TermiusOnDisk};
use crate::ui::keymap;
use crate::ui::rems_from_px;
use crate::ui::servers_view::{copy_ssh_command, natural_key, HostScope};
use crate::ui::settings::{
    self, search::SearchEntry, SettingsSection, SECTION_GROUPS, VAULT_SECTIONS,
};
use crate::ui::shortcut_hints;
use crate::ui::sync_service::SyncService;
use crate::ui::VaultState;
use crate::vault::{AgentPermission, ServerEntrySummary, VaultManager};
use crate::{key, trf};

const SIDEBAR_GROUP: &str = "sidebar-host-row";

/// Live connection state of a host that has an open session. Hosts without an
/// open session are absent from the list and rendered as [`HostStatus::Offline`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HostStatus {
    /// No open session.
    Offline,
    /// Session opened, SSH handshake in progress.
    Connecting,
    /// Live SSH connection.
    Connected,
    /// Session open but the connection dropped.
    Disconnected,
}

/// The start of a local terminal session's id; see `ServerSession::start_local`.
pub const LOCAL_SESSION_PREFIX: &str = "local-";

#[derive(Clone)]
pub enum SidebarEvent {
    OpenServer(Uuid),
    CloseServer(Uuid),
    DuplicateServerRequested(Uuid),
    ReconnectServer(Uuid),
    /// The host list with every host.
    ShowAllHosts,
    /// The host list with the hosts of one folder, by its full path.
    ShowGroup(String),
    ShowGrid,
    /// The SFTP tab.
    ShowFiles,
    EditServerRequested(Uuid),
    DeleteServerRequested(Uuid),
    SettingsRequested,
    /// The "Back to hosts" row of the settings navigation.
    CloseSettings,
    ShowSettingsSection(SettingsSection),
    FeedbackRequested,
    TermiusImportRequested,
    LockRequested,
    ExportKeyRequested {
        host: Uuid,
        key: Uuid,
    },
    /// A tab that is not a saved host: a local terminal. Carries its session id.
    ShowTab(String),
    CloseTab(String),
    ConnectInNewTab(Uuid),
    OpenInSplit(Uuid),
    ChangeLabels {
        host: Uuid,
        change: LabelChange,
    },
}

/// A host row. An open or recent host has a second one under its folder.
#[derive(Clone, Copy, PartialEq, Eq)]
struct HostRow {
    host: Uuid,
    is_in_folder: bool,
}

pub struct Sidebar {
    vault_state: Entity<VaultState>,
    active_server_id: Option<String>,
    /// Open sessions in tab order. A `Vec`, not a map, so rows don't jump as
    /// sessions come and go.
    sessions: Vec<(String, HostStatus)>,
    /// What the host list shows, mirrored here to mark its row.
    scope: HostScope,
    /// Which row's "more" menu is open (at most one).
    open_menu_for: Option<HostRow>,
    /// Where that row was right-clicked; `None` opens the menu at its button.
    menu_at: Option<Point<Pixels>>,
    list_scroll: gpui::ScrollHandle,
    settings_scroll: gpui::ScrollHandle,
    /// The menu the last outside click closed, and when. `on_mouse_down_out`
    /// runs before the button's own handler and clears `open_menu_for`, so
    /// without this a click on the button of an open menu would reopen it.
    menu_dismissed_at: Option<(HostRow, Instant)>,
    /// While Settings is open the sidebar lists its sections, this one marked.
    settings_section: Option<SettingsSection>,
    /// Open sessions that printed something while another one was in front.
    /// With how a command there ended, if one did.
    unseen_sessions: HashMap<String, Option<CommandStatus>>,
    is_account_menu_open: bool,
    /// Same toggle guard as `menu_dismissed_at`, for the account menu.
    account_menu_dismissed_at: Option<Instant>,
    /// The row under the pointer. Group hover only restyles at paint, so the
    /// room a row makes for its controls has to come from here.
    hovered_row: Option<usize>,
    /// `None` while there is nothing to tile.
    grid_row: Option<GridRow>,
    is_files_shown: bool,
    /// Of the hosts that have one, as of the last draw.
    host_colors: HashMap<Uuid, u8>,
    settings_search: Entity<InputState>,
}

/// The row of the terminal grid.
#[derive(Clone, Copy, PartialEq)]
pub struct GridRow {
    pub is_shown: bool,
    pub terminal_count: usize,
}

impl EventEmitter<SidebarEvent> for Sidebar {}

impl Sidebar {
    pub fn new(
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&vault_state, |_, _, cx| cx.notify()).detach();
        let settings_search = cx.new(|cx| {
            InputState::new(window, cx).tr_placeholder(key!("Search settings"), window, cx)
        });
        cx.subscribe_in(
            &settings_search,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => {
                    let query = input.read(cx).value();
                    if let Some(entry) = settings::search::search(&query).first() {
                        this.open_search_result(entry, window, cx);
                    }
                }
                _ => {}
            },
        )
        .detach();
        cx.observe_global::<Preferences>(|_, cx| cx.notify())
            .detach();
        cx.observe_global::<TermiusOnDisk>(|_, cx| cx.notify())
            .detach();
        // The avatar's badge shows how the last sync went.
        cx.observe(&SyncService::global(cx), |_, _, cx| cx.notify())
            .detach();
        Self {
            vault_state,
            active_server_id: None,
            sessions: Vec::new(),
            scope: HostScope::All,
            open_menu_for: None,
            menu_at: None,
            list_scroll: gpui::ScrollHandle::new(),
            settings_scroll: gpui::ScrollHandle::new(),
            menu_dismissed_at: None,
            settings_section: None,
            unseen_sessions: HashMap::new(),
            is_account_menu_open: false,
            account_menu_dismissed_at: None,
            hovered_row: None,
            grid_row: None,
            is_files_shown: false,
            host_colors: HashMap::new(),
            settings_search,
        }
    }

    pub(crate) fn set_unseen_sessions(
        &mut self,
        sessions: HashMap<String, Option<CommandStatus>>,
        cx: &mut Context<Self>,
    ) {
        if self.unseen_sessions != sessions {
            self.unseen_sessions = sessions;
            cx.notify();
        }
    }

    fn open_search_result(
        &mut self,
        entry: &'static SearchEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_settings_search(window, cx);
        settings::search::request_row(entry.label, cx);
        cx.emit(SidebarEvent::ShowSettingsSection(entry.section));
        cx.notify();
    }

    pub fn clear_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_search
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    pub fn set_settings_section(
        &mut self,
        section: Option<SettingsSection>,
        cx: &mut Context<Self>,
    ) {
        if self.settings_section != section {
            self.settings_section = section;
            cx.notify();
        }
    }

    pub fn set_grid_row(&mut self, grid_row: Option<GridRow>, cx: &mut Context<Self>) {
        if self.grid_row != grid_row {
            self.grid_row = grid_row;
            cx.notify();
        }
    }

    pub fn set_files_shown(&mut self, is_shown: bool, cx: &mut Context<Self>) {
        if self.is_files_shown != is_shown {
            self.is_files_shown = is_shown;
            cx.notify();
        }
    }

    pub fn set_active_server(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.active_server_id = id;
        cx.notify();
    }

    pub fn set_scope(&mut self, scope: HostScope, cx: &mut Context<Self>) {
        if self.scope != scope {
            self.scope = scope;
            cx.notify();
        }
    }

    /// Replace the ordered list of open sessions. The caller (app_view) owns
    /// tab order, so the OPEN zone mirrors it exactly.
    pub fn set_sessions(&mut self, sessions: Vec<(String, HostStatus)>, cx: &mut Context<Self>) {
        if self.sessions != sessions {
            self.sessions = sessions;
            cx.notify();
        }
    }

    /// One host row. The name of an `is_dimmed` row (a closed host) is dimmed. `show_close`
    /// adds a disconnect button, for open sessions only.
    #[allow(clippy::too_many_arguments)]
    fn host_row(
        &self,
        ui_idx: usize,
        entry: &ServerEntrySummary,
        subtitle: SharedString,
        status: HostStatus,
        is_dimmed: bool,
        show_close: bool,
        shortcut: Option<SharedString>,
        is_in_folder: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // While the shortcut hints show, the tab number takes the place of the
        // subtitle and the row controls.
        let hint = shortcut.filter(|_| shortcut_hints::is_shown(cx));
        let theme = cx.theme();
        let bg_element_hover = theme.list_hover;
        let bg_element_active = theme.list_active;
        let text = theme.foreground;
        let text_muted = flint_theme::muted_gray();
        let text_dim = flint_theme::text_dim();
        let row_hover = flint_theme::row_hover();
        let row_selected = flint_theme::row_selected();
        let row_selected_hover = flint_theme::row_selected_hover();

        let entry_id = entry.id;
        let row_key = HostRow {
            host: entry_id,
            is_in_folder,
        };
        let label = host_label(entry);
        let team_name = entry.team_name.clone();
        let entry_id_str = entry_id.to_string();
        let is_active = self.active_server_id.as_deref() == Some(entry_id_str.as_str());
        let unseen = self.unseen_sessions.get(&entry_id_str).copied();
        let unseen = unseen.filter(|_| show_close);
        let group_id: SharedString = format!("{SIDEBAR_GROUP}-{ui_idx}").into();

        let label_color = if is_dimmed { text_muted } else { text };
        // The controls float over the row's end; while they show, the name
        // stops 6px short of them and truncates rather than running under.
        let are_controls_shown = hint.is_none()
            && (is_active
                || self.open_menu_for == Some(row_key)
                || self.hovered_row == Some(ui_idx));
        let controls_width = if show_close { 62. } else { 41. };

        let glyph_color = sidebar_glyph_color(
            entry.os.as_deref(),
            status == HostStatus::Connected,
            Preferences::is_sidebar_icons_colored(cx),
        );

        h_flex()
            .id(("sidebar-host", ui_idx))
            .tab_button()
            .group(group_id.clone())
            .relative()
            .h(rems_from_px(row_height(cx)))
            .flex_none()
            .gap(rems_from_px(8.))
            .px(rems_from_px(8.))
            .when(is_in_folder, |el| el.pl(rems_from_px(24.)))
            .rounded(rems_from_px(flint_theme::row_radius()))
            .items_center()
            .cursor_pointer()
            .when(is_active, |el| {
                el.bg(row_selected).hover(move |s| s.bg(row_selected_hover))
            })
            .when(!is_active, |el| {
                el.hover(move |s| s.bg(row_hover))
                    .active(|s| s.bg(bg_element_active))
            })
            .on_hover(cx.listener(move |this, is_hovered: &bool, _, cx| {
                this.set_hovered_row(ui_idx, *is_hovered, cx)
            }))
            .children(
                self.host_colors
                    .get(&entry_id)
                    .and_then(|index| flint_theme::host_color(*index))
                    .map(crate::ui::host_color::row_mark),
            )
            // The text's visual middle sits a pixel under its box's middle.
            .child(host_glyph(entry.os.as_deref(), 14., glyph_color).mt(rems_from_px(1.5)))
            // The name, and right after it the mark of a host shared with a
            // team. The mark stays with the name: further right it would hang
            // in the space the subtitle leaves empty while the row is hovered.
            // The row is too narrow for the team's name, so that is a tooltip.
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(rems_from_px(4.))
                    .items_center()
                    // Controls' width + their 4px inset + 6px air - the row's 8px padding.
                    .when(are_controls_shown, |el| {
                        el.mr(rems_from_px(controls_width + 2.))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .text_color(label_color)
                            .text_size(rems_from_px(13.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(label),
                    )
                    // Beside the name, so the row's controls never cover it.
                    .children(status_dot(status, cx))
                    .children(team_name.map(|team| {
                        div()
                            .id(("sidebar-host-team", ui_idx))
                            .flex_none()
                            .text_color(text_dim)
                            .tooltip(move |window, cx| {
                                Tooltip::new(trf!("Shared with {team}", team = team))
                                    .build(window, cx)
                            })
                            .child(Icon::new(IconName::User).size(rems_from_px(10.)))
                    })),
            )
            // Trailing slot: the subtitle normally, the row controls on hover.
            // The controls sit on top so the two never fight for width.
            .child(
                div()
                    .flex_none()
                    .text_color(text_dim)
                    .text_size(rems_from_px(12.))
                    .max_w(relative(0.5))
                    .truncate()
                    .group_hover(group_id.clone(), |s| s.invisible())
                    .when(is_active || hint.is_some(), |el| el.invisible())
                    .when(are_controls_shown, |el| el.hidden())
                    .map(|el| {
                        if let Some(status) = unseen {
                            el.child(session_dot(status, cx))
                        } else {
                            el.child(subtitle)
                        }
                    }),
            )
            .child(
                h_flex()
                    .absolute()
                    .right(rems_from_px(4.))
                    .flex_none()
                    .gap(px(1.))
                    .items_center()
                    .when_some(hint.clone(), |row, keys| {
                        row.child(shortcut_hints::badge(keys))
                    })
                    // Star, close, more: the menu stays at the edge, and the
                    // harmless toggle sits furthest from it.
                    .when(hint.is_none(), |row| {
                        row.child(self.host_pin_button(ui_idx, entry_id, is_active, cx))
                    })
                    .when(show_close && hint.is_none(), |row| {
                        row.child(
                            div()
                                .id(("sidebar-host-close", ui_idx))
                                .size(rems_from_px(20.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(rems_from_px(3.))
                                .text_color(text_dim)
                                .invisible()
                                .when(is_active, |el| el.visible())
                                .group_hover(group_id.clone(), |s| s.visible())
                                .hover(|s| s.bg(bg_element_hover).text_color(text))
                                .active(|s| {
                                    s.bg(bg_element_active).text_color(flint_theme::red_error())
                                })
                                .tooltip(|window, cx| {
                                    Tooltip::new(tr("Close session")).build(window, cx)
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |_, _: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        cx.emit(SidebarEvent::CloseServer(entry_id));
                                    }),
                                )
                                .child(Icon::new(IconName::Close).size(rems_from_px(12.))),
                        )
                    })
                    .when(hint.is_none(), |row| {
                        row.child(self.host_more_menu(ui_idx, row_key, show_close, cx))
                    }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_menu_for = Some(row_key);
                    this.menu_at = Some(event.position);
                    cx.notify();
                }),
            )
            .when(show_close, |row| {
                row.on_mouse_up(
                    MouseButton::Middle,
                    cx.listener(move |_, _, _, cx| cx.emit(SidebarEvent::CloseServer(entry_id))),
                )
            })
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(SidebarEvent::OpenServer(entry_id));
            }))
            .into_any_element()
    }

    /// The row of a local terminal tab: no host behind it, so no menu.
    fn local_row(
        &self,
        ui_idx: usize,
        session_id: String,
        shortcut: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hint = shortcut.filter(|_| shortcut_hints::is_shown(cx));
        let theme = cx.theme();
        let (bg_element_hover, bg_element_active, text) =
            (theme.list_hover, theme.list_active, theme.foreground);
        let text_dim = flint_theme::text_dim();
        let is_active = self.active_server_id.as_deref() == Some(session_id.as_str());
        let unseen = self.unseen_sessions.get(&session_id).copied();
        let group_id: SharedString = format!("{SIDEBAR_GROUP}-{ui_idx}").into();
        let (show_id, close_id, middle_close_id) =
            (session_id.clone(), session_id.clone(), session_id);
        // As in `host_row`: the name stops short of the close button.
        let is_close_shown = hint.is_none() && (is_active || self.hovered_row == Some(ui_idx));

        h_flex()
            .id(("sidebar-local", ui_idx))
            .tab_button()
            .group(group_id.clone())
            .relative()
            .h(rems_from_px(row_height(cx)))
            .flex_none()
            .gap(rems_from_px(8.))
            .px(rems_from_px(8.))
            .rounded(rems_from_px(flint_theme::row_radius()))
            .items_center()
            .cursor_pointer()
            .when(is_active, |el| {
                el.bg(flint_theme::row_selected())
                    .hover(|s| s.bg(flint_theme::row_selected_hover()))
            })
            .when(!is_active, |el| {
                el.hover(|s| s.bg(flint_theme::row_hover()))
                    .active(|s| s.bg(bg_element_active))
            })
            .on_hover(cx.listener(move |this, is_hovered: &bool, _, cx| {
                this.set_hovered_row(ui_idx, *is_hovered, cx)
            }))
            .child(
                Icon::new(IconName::SquareTerminal)
                    .size(rems_from_px(14.))
                    .text_color(text),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(rems_from_px(13.))
                    .text_color(text)
                    .truncate()
                    // The 20px button + its 4px inset + 6px air - the row's 8px padding.
                    .when(is_close_shown, |el| el.mr(rems_from_px(22.)))
                    .child(tr("Local terminal")),
            )
            .when_some(
                unseen.filter(|_| !is_close_shown && hint.is_none()),
                |el, status| {
                    let dot = session_dot(status, cx);
                    el.child(dot.group_hover(group_id.clone(), |s| s.invisible()))
                },
            )
            .child(
                h_flex()
                    .absolute()
                    .right(rems_from_px(4.))
                    .gap(px(1.))
                    .items_center()
                    .when_some(hint.clone(), |row, keys| {
                        row.child(shortcut_hints::badge(keys))
                    })
                    .when(hint.is_none(), |row| {
                        row.child(
                            div()
                                .id(("sidebar-local-close", ui_idx))
                                .size(rems_from_px(20.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(rems_from_px(3.))
                                .text_color(text_dim)
                                .invisible()
                                .when(is_active, |el| el.visible())
                                .group_hover(group_id, |s| s.visible())
                                .hover(|s| s.bg(bg_element_hover).text_color(text))
                                .tooltip(|window, cx| {
                                    Tooltip::new(tr("Close terminal")).build(window, cx)
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |_, _: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        cx.emit(SidebarEvent::CloseTab(close_id.clone()));
                                    }),
                                )
                                .child(Icon::new(IconName::Close).size(rems_from_px(12.))),
                        )
                    }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |_, _, _, cx| {
                    cx.emit(SidebarEvent::CloseTab(middle_close_id.clone()))
                }),
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(SidebarEvent::ShowTab(show_id.clone()));
            }))
            .into_any_element()
    }

    fn set_hovered_row(&mut self, ui_idx: usize, is_hovered: bool, cx: &mut Context<Self>) {
        if is_hovered {
            self.hovered_row = Some(ui_idx);
        } else if self.hovered_row == Some(ui_idx) {
            self.hovered_row = None;
        } else {
            return;
        }
        cx.notify();
    }

    /// Pin or unpin from the row. The star is filled on a pinned host.
    fn host_pin_button(
        &self,
        ui_idx: usize,
        entry_id: Uuid,
        is_active: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_pinned = Preferences::is_pinned(entry_id, cx);
        let text = cx.theme().foreground;
        let bg_hover = cx.theme().list_hover;
        let group_id: SharedString = format!("{SIDEBAR_GROUP}-{ui_idx}").into();
        let (icon, tip) = if is_pinned {
            ("icons/star-filled.svg", tr("Unpin"))
        } else {
            ("icons/star.svg", tr("Pin"))
        };
        div()
            .id(("sidebar-host-pin", ui_idx))
            .size(rems_from_px(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems_from_px(3.))
            .text_color(flint_theme::text_dim())
            .invisible()
            .when(is_active, |el| el.visible())
            .group_hover(group_id, |s| s.visible())
            .hover(move |s| s.bg(bg_hover).text_color(text))
            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _: &MouseDownEvent, _, cx| {
                    // The row under it would open the host.
                    cx.stop_propagation();
                    Preferences::set_pinned(entry_id, !is_pinned, cx);
                    cx.notify();
                }),
            )
            .child(Icon::empty().path(icon).size(rems_from_px(13.)))
    }

    /// The "more" trigger and its dropdown for a host row. The [`PopoverMenu`]
    /// drops below the trigger and never covers it, so a second click on the
    /// trigger closes the menu.
    fn host_more_menu(
        &self,
        ui_idx: usize,
        row_key: HostRow,
        has_session: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let bg_element_hover = theme.list_hover;
        let bg_element_active = theme.list_active;
        let text = theme.foreground;
        let text_dim = flint_theme::text_dim();

        let entry_id = row_key.host;
        let is_menu_open = self.open_menu_for == Some(row_key);
        let is_pinned = Preferences::is_pinned(entry_id, cx);
        let is_active = self.active_server_id.as_deref() == Some(entry_id.to_string().as_str());
        let group_id: SharedString = format!("{SIDEBAR_GROUP}-{ui_idx}").into();

        // The trigger button. Open/pressed both get a solid highlight so the
        // control clearly reacts; the row owns hover/visibility reveal.
        let trigger = div()
            .id(("sidebar-host-more-btn", ui_idx))
            .size(rems_from_px(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems_from_px(3.))
            .text_color(if is_menu_open { text } else { text_dim })
            .when(is_menu_open, |el| el.bg(bg_element_active).visible())
            .when(!is_menu_open, |el| {
                el.invisible()
                    .when(is_active, |el| el.visible())
                    .group_hover(group_id.clone(), |s| s.visible())
                    .hover(|s| s.bg(bg_element_hover).text_color(text))
                    // Pressed feedback before the menu paints.
                    .active(|s| s.bg(bg_element_active).text_color(text))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    // The menu's outside-click dismiss fires in the capture phase,
                    // before this bubble-phase handler, and clears `open_menu_for`.
                    // If it just closed *this* row's menu, treat the click as a
                    // toggle-off and stay closed; otherwise open this row's menu
                    // (covers both first-open and switching between rows).
                    let toggled_off = this.menu_dismissed_at.take().is_some_and(|(row, at)| {
                        row == row_key && at.elapsed() < Duration::from_millis(200)
                    });
                    if toggled_off || this.open_menu_for == Some(row_key) {
                        this.open_menu_for = None;
                    } else {
                        this.open_menu_for = Some(row_key);
                        this.menu_at = None;
                    }
                    cx.notify();
                }),
            )
            .child(Icon::new(IconName::Ellipsis).size(rems_from_px(14.)));

        let menu = PopoverMenu::new(("sidebar-host-more", ui_idx), is_menu_open, trigger)
            .anchor(Anchor::TopRight)
            .position(self.menu_at);
        // The items read the vault, too slow for every row of a big folder.
        if !is_menu_open {
            return menu;
        }

        let sharing_items: Vec<ContextMenuItem> =
            host_sharing::menu_choices(&self.vault_state, entry_id, cx)
                .into_iter()
                .enumerate()
                .map(|(choice_ix, (label, target))| {
                    ContextMenuItem::new(
                        ("sidebar-menu-share", choice_ix),
                        label,
                        cx.listener(move |this, _, window, cx| {
                            this.open_menu_for = None;
                            host_sharing::set_shared(
                                &this.vault_state,
                                entry_id,
                                target,
                                window,
                                cx,
                            );
                            cx.notify();
                        }),
                    )
                })
                .collect();

        let export_key = host_sharing::export_key_item(
            "sidebar-menu-export-key",
            &self.vault_state,
            cx,
            |key| {
                Box::new(cx.listener(move |this, _, _, cx| {
                    this.open_menu_for = None;
                    cx.emit(SidebarEvent::ExportKeyRequested {
                        host: entry_id,
                        key,
                    });
                    cx.notify();
                }))
            },
        );

        let this = cx.weak_entity();
        let pick = move |change: LabelChange| -> PickHandler {
            let this = this.clone();
            Box::new(move |_, _, cx| {
                let change = change.clone();
                this.update(cx, |this, cx| {
                    this.open_menu_for = None;
                    cx.emit(SidebarEvent::ChangeLabels {
                        host: entry_id,
                        change,
                    });
                    cx.notify();
                })
                .ok();
            })
        };
        let move_to_group =
            host_labels::group_menu("sidebar-menu-move", &self.vault_state, cx, pick.clone())
                .icon("icons/folder.svg");
        let add_tag = host_labels::tag_menu("sidebar-menu-tag", &self.vault_state, cx, pick);

        let mut open_items = vec![
            ContextMenuItem::new(
                "sidebar-menu-new-tab",
                tr("Connect in new tab"),
                cx.listener(move |this, _, _, cx| {
                    this.open_menu_for = None;
                    cx.emit(SidebarEvent::ConnectInNewTab(entry_id));
                    cx.notify();
                }),
            )
            .icon("icons/terminal.svg"),
            ContextMenuItem::new(
                "sidebar-menu-split",
                tr("Open in split"),
                cx.listener(move |this, _, _, cx| {
                    this.open_menu_for = None;
                    cx.emit(SidebarEvent::OpenInSplit(entry_id));
                    cx.notify();
                }),
            )
            .icon("icons/servers.svg"),
        ];
        if has_session {
            open_items.extend([
                ContextMenuItem::new(
                    "sidebar-menu-reconnect",
                    tr("Reconnect"),
                    cx.listener(move |this, _, _, cx| {
                        this.open_menu_for = None;
                        cx.emit(SidebarEvent::ReconnectServer(entry_id));
                        cx.notify();
                    }),
                )
                .icon("icons/rotate-cw.svg"),
                ContextMenuItem::new(
                    "sidebar-menu-close",
                    tr("Close session"),
                    cx.listener(move |this, _, _, cx| {
                        this.open_menu_for = None;
                        cx.emit(SidebarEvent::CloseServer(entry_id));
                        cx.notify();
                    }),
                )
                .icon("icons/x.svg"),
            ]);
        }
        let edit_items = vec![
            ContextMenuItem::new(
                "sidebar-menu-edit",
                tr("Edit"),
                cx.listener(move |this, _, _, cx| {
                    this.open_menu_for = None;
                    cx.emit(SidebarEvent::EditServerRequested(entry_id));
                    cx.notify();
                }),
            )
            .icon("icons/pen-line.svg"),
            ContextMenuItem::new(
                "sidebar-menu-pin",
                if is_pinned { tr("Unpin") } else { tr("Pin") },
                cx.listener(move |this, _, _, cx| {
                    this.open_menu_for = None;
                    Preferences::set_pinned(entry_id, !is_pinned, cx);
                    cx.notify();
                }),
            )
            .icon("icons/star.svg"),
            ContextMenuItem::new(
                "sidebar-menu-duplicate",
                tr("Duplicate"),
                cx.listener(move |this, _, _, cx| {
                    this.open_menu_for = None;
                    cx.emit(SidebarEvent::DuplicateServerRequested(entry_id));
                    cx.notify();
                }),
            )
            .icon("icons/server.svg"),
            ContextMenuItem::new(
                "sidebar-menu-copy-ssh",
                tr("Copy SSH command"),
                cx.listener(move |this, _, _, cx| {
                    this.open_menu_for = None;
                    copy_ssh_command(&this.vault_state, entry_id, cx);
                    cx.notify();
                }),
            )
            .icon("icons/clipboard-copy.svg"),
        ];
        let delete_item = ContextMenuItem::new(
            "sidebar-menu-delete",
            tr("Delete"),
            cx.listener(move |this, _, _, cx| {
                this.open_menu_for = None;
                cx.emit(SidebarEvent::DeleteServerRequested(entry_id));
                cx.notify();
            }),
        )
        .icon("icons/trash.svg")
        .danger();
        let export_key = export_key.map(|item| item.icon("icons/key-round.svg"));
        menu.groups([
            open_items,
            edit_items,
            vec![move_to_group, add_tag],
            export_key.into_iter().chain(sharing_items).collect(),
            vec![delete_item],
        ])
        .on_dismiss(cx.listener(move |this, _, _, cx| {
            // Record which menu we just closed so the trigger's bubble-phase
            // handler can tell a toggle-off from a row switch (see trigger).
            this.menu_dismissed_at = Some((row_key, Instant::now()));
            this.open_menu_for = None;
            cx.notify();
        }))
    }
}

/// An imported host can have an empty label; its address stands in.
fn host_label(entry: &ServerEntrySummary) -> SharedString {
    if entry.label.is_empty() {
        entry.host.clone()
    } else {
        entry.label.clone()
    }
    .into()
}

/// Marks an open session, or a terminal's tab, that printed something out of sight.
pub(crate) fn unseen_dot() -> gpui::Div {
    div()
        .flex_none()
        .size(rems_from_px(6.))
        .rounded_full()
        .bg(flint_theme::accent())
}

/// The dot of an open session, in the color of the command that ended there.
pub(crate) fn session_dot(status: Option<CommandStatus>, cx: &gpui::App) -> gpui::Div {
    match status {
        Some(CommandStatus::Failed) => unseen_dot().bg(cx.theme().danger),
        Some(CommandStatus::Done) => unseen_dot().bg(flint_theme::status_online()),
        Some(CommandStatus::Running) | None => unseen_dot(),
    }
}

/// Only a host that is connecting or has dropped gets a dot.
pub(crate) fn status_dot(status: HostStatus, cx: &gpui::App) -> Option<gpui::Div> {
    let color = match status {
        HostStatus::Connecting => cx.theme().warning,
        HostStatus::Disconnected => cx.theme().danger,
        HostStatus::Connected | HostStatus::Offline => return None,
    };
    Some(
        div()
            .size(rems_from_px(6.))
            .flex_none()
            .rounded_full()
            .bg(color),
    )
}

/// A pinned host on the move. Its preview is the hovered row, lifted.
#[derive(Clone)]
struct DraggedPin {
    id: Uuid,
    label: SharedString,
    os: Option<String>,
    status: HostStatus,
    has_session: bool,
    has_team: bool,
    width: f32,
    height: f32,
}

impl Render for DraggedPin {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text_dim = flint_theme::text_dim();
        let control = |icon: Icon| {
            div()
                .size(rems_from_px(20.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(text_dim)
                .child(icon)
        };
        // Drawn outside the app's root, so the font is not inherited.
        h_flex()
            .w(rems_from_px(self.width))
            .h(rems_from_px(self.height))
            .gap(rems_from_px(8.))
            .pl(rems_from_px(8.))
            .pr(rems_from_px(4.))
            .items_center()
            .map(crate::ui::float_chrome)
            .rounded(rems_from_px(flint_theme::row_radius()))
            .font_family(flint_theme::ui_font())
            .text_size(rems_from_px(13.))
            .child(host_glyph(
                self.os.as_deref(),
                14.,
                sidebar_glyph_color(
                    self.os.as_deref(),
                    self.status == HostStatus::Connected,
                    Preferences::is_sidebar_icons_colored(cx),
                ),
            ))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(rems_from_px(4.))
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(if self.has_session {
                                cx.theme().foreground
                            } else {
                                flint_theme::muted_gray()
                            })
                            .child(self.label.clone()),
                    )
                    .children(status_dot(self.status, cx))
                    .when(self.has_team, |el| {
                        el.child(
                            div()
                                .text_color(text_dim)
                                .child(Icon::new(IconName::User).size(rems_from_px(10.))),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap(px(1.))
                    .child(control(
                        Icon::empty()
                            .path("icons/star-filled.svg")
                            .size(rems_from_px(13.)),
                    ))
                    .when(self.has_session, |el| {
                        el.child(control(Icon::new(IconName::Close).size(rems_from_px(12.))))
                    })
                    .child(control(
                        Icon::new(IconName::Ellipsis).size(rems_from_px(14.)),
                    )),
            )
    }
}

/// A pinned row that can be dragged onto another pinned row to reorder.
fn pin_drag_target(
    ui_idx: usize,
    entry: &ServerEntrySummary,
    status: Option<HostStatus>,
    row: AnyElement,
    cx: &mut Context<Sidebar>,
) -> AnyElement {
    let onto = entry.id;
    let pin = DraggedPin {
        id: entry.id,
        label: host_label(entry),
        os: entry.os.clone(),
        status: status.unwrap_or(HostStatus::Offline),
        has_session: status.is_some(),
        has_team: entry.team_name.is_some(),
        // The list's own side padding is 8 on each edge.
        width: Preferences::sidebar_width(cx) - 16.,
        height: row_height(cx),
    };
    div()
        .id(("sidebar-pin-drag", ui_idx))
        .flex_none()
        .rounded(rems_from_px(flint_theme::row_radius()))
        .on_drag(pin, |pin, _, _, cx| cx.new(|_| pin.clone()))
        .drag_over::<DraggedPin>(|style, _, _, cx| style.bg(cx.theme().drop_target))
        .on_drop(cx.listener(move |_, pin: &DraggedPin, _, cx| {
            Preferences::move_pin(pin.id, onto, cx);
            cx.notify();
        }))
        .child(row)
        .into_any_element()
}

/// Small heading over a group of sidebar rows.
fn section_label(text: &'static str) -> AnyElement {
    div()
        .flex_none()
        .h(rems_from_px(16.))
        .mt(rems_from_px(18.))
        .mb(rems_from_px(2.))
        .px(rems_from_px(8.))
        .flex()
        .items_center()
        .text_size(rems_from_px(11.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(flint_theme::text_dim())
        .child(text)
        .into_any_element()
}

impl Sidebar {
    /// "All hosts" or a folder. `folder` is its id and whether its hosts are
    /// listed under it: the arrow at the end changes that.
    #[allow(clippy::too_many_arguments)]
    fn nav_row(
        &self,
        id: impl Into<gpui::ElementId>,
        icon: AnyElement,
        label: SharedString,
        count: Option<usize>,
        is_active: bool,
        folder: Option<(Uuid, bool)>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = cx.theme().foreground;
        h_flex()
            .id(id)
            .tab_button()
            .flex_none()
            .h(rems_from_px(row_height(cx)))
            .flex_none()
            .gap(rems_from_px(8.))
            .px(rems_from_px(8.))
            .rounded(rems_from_px(flint_theme::row_radius()))
            .items_center()
            .cursor_pointer()
            .text_size(rems_from_px(13.))
            .text_color(text)
            .when(is_active, |el| {
                el.bg(flint_theme::row_selected())
                    .hover(|s| s.bg(flint_theme::row_selected_hover()))
            })
            .when(!is_active, |el| {
                el.hover(|s| s.bg(flint_theme::row_hover()))
                    .active(|s| s.bg(flint_theme::element_active()))
            })
            .child(
                div()
                    .flex_none()
                    .w(rems_from_px(15.))
                    .flex()
                    .justify_center()
                    .child(icon),
            )
            .child(div().flex_1().min_w_0().truncate().child(label))
            // On the selected fill the dim colour falls below AA contrast.
            .children(count.map(|count| {
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(if is_active {
                        flint_theme::muted_gray()
                    } else {
                        flint_theme::text_dim()
                    })
                    .child(count.to_string())
            }))
            .children(folder.map(|(folder, is_open)| {
                div()
                    .id("folder-arrow")
                    .tab_button()
                    .flex_none()
                    // The icon stays 8px from the row's edge, like the counts above.
                    .mx(rems_from_px(-4.))
                    .size(rems_from_px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(rems_from_px(4.))
                    .text_color(flint_theme::text_dim())
                    .hover(move |s| s.bg(flint_theme::element_hover()).text_color(text))
                    .active(|s| s.bg(flint_theme::element_active()))
                    .child(
                        Icon::new(if is_open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(rems_from_px(12.)),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        Preferences::toggle_sidebar_group(folder, cx);
                    }))
            }))
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
            .into_any_element()
    }

    /// All hosts, then the folders, an open one with its hosts under it.
    fn nav_rows(
        &self,
        entries: &[ServerEntrySummary],
        ui_idx: &mut usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let icon_color = flint_theme::muted_gray();
        let is_grid_in_front = self.grid_row.is_some_and(|grid| grid.is_shown);
        let is_list_in_front = self.settings_section.is_none()
            && self.active_server_id.is_none()
            && !is_grid_in_front
            && !self.is_files_shown;
        let is_tabs_on_top = Preferences::is_tabs_on_top(cx);
        // The folders are cards of the list then, not rows here.
        let has_group_cards = is_tabs_on_top && Preferences::is_host_cards(cx);
        let all_hosts = match is_tabs_on_top {
            true => tr("Hosts"),
            false => tr("All hosts"),
        };
        let mut rows = vec![self.nav_row(
            "sidebar-all-hosts",
            Icon::empty()
                .path("icons/servers.svg")
                .size(rems_from_px(15.))
                .text_color(icon_color)
                .into_any_element(),
            all_hosts.into(),
            Some(entries.len()),
            is_list_in_front && (has_group_cards || self.scope == HostScope::All),
            None,
            |_, cx| cx.emit(SidebarEvent::ShowAllHosts),
            cx,
        )];
        // With the tabs on top SFTP and the grid are tabs, and the sidebar
        // leads to what Termius has in its own, in the same order.
        let icon = |path: &'static str| {
            Icon::empty()
                .path(path)
                .size(rems_from_px(15.))
                .text_color(icon_color)
                .into_any_element()
        };
        if is_tabs_on_top {
            for section in VAULT_SECTIONS {
                let icon = section
                    .icon()
                    .size(rems_from_px(15.))
                    .text_color(icon_color)
                    .into_any_element();
                rows.push(self.nav_row(
                    ("sidebar-section", section as usize),
                    icon,
                    section.label().into(),
                    None,
                    self.settings_section == Some(section),
                    None,
                    move |_, cx| cx.emit(SidebarEvent::ShowSettingsSection(section)),
                    cx,
                ));
            }
        } else {
            rows.push(self.nav_row(
                "sidebar-sftp",
                icon("icons/arrow-left-right.svg"),
                "SFTP".into(),
                None,
                self.is_files_shown,
                None,
                |_, cx| cx.emit(SidebarEvent::ShowFiles),
                cx,
            ));
        }
        if let Some(grid) = self.grid_row.filter(|_| !is_tabs_on_top) {
            rows.push(
                self.nav_row(
                    "sidebar-grid",
                    Icon::empty()
                        .path("icons/layout-grid.svg")
                        .size(rems_from_px(15.))
                        .text_color(icon_color)
                        .into_any_element(),
                    tr("Terminal grid").into(),
                    Some(grid.terminal_count),
                    is_grid_in_front,
                    None,
                    |_, cx| cx.emit(SidebarEvent::ShowGrid),
                    cx,
                ),
            );
        }
        if has_group_cards || !Preferences::is_sidebar_groups_shown(cx) {
            return rows;
        }

        let vault = self.vault_state.read(cx).manager();
        let paths = vault.map(|vm| vm.list_group_paths()).unwrap_or_default();
        let subtitle_mode = Preferences::host_subtitle(cx);
        let now = unix_now();
        let mut has_label = false;
        for (group, hosts) in group_hosts(entries) {
            let Some((id, _)) = paths.iter().find(|(_, path)| path == group) else {
                continue;
            };
            if !std::mem::replace(&mut has_label, true) {
                rows.push(section_label(tr("Groups")));
            }
            let id = *id;
            let is_open = Preferences::is_sidebar_group_open(id, cx);
            let path = group.to_string();
            let is_shown_in_list = matches!(&self.scope, HostScope::Group(shown) if shown == group);
            rows.push(
                self.nav_row(
                    SharedString::from(format!("sidebar-group-{id}")),
                    Icon::empty()
                        .path("icons/folder.svg")
                        .size(rems_from_px(14.))
                        .text_color(icon_color)
                        .into_any_element(),
                    group.to_string().into(),
                    Some(hosts.len()),
                    is_list_in_front && is_shown_in_list,
                    Some((id, is_open)),
                    move |_, cx| cx.emit(SidebarEvent::ShowGroup(path.clone())),
                    cx,
                ),
            );
            if !is_open {
                continue;
            }
            for host in hosts {
                let host_id = host.id.to_string();
                let session = self.sessions.iter().find(|(id, _)| *id == host_id);
                let (subtitle, status) = match session {
                    Some((_, status)) => {
                        (open_subtitle(subtitle_mode, host, *status, now), *status)
                    }
                    None => (
                        idle_subtitle(subtitle_mode, host, false, now).into(),
                        HostStatus::Offline,
                    ),
                };
                let has_session = session.is_some();
                rows.push(self.host_row(
                    *ui_idx,
                    host,
                    subtitle,
                    status,
                    !has_session,
                    has_session,
                    None,
                    true,
                    cx,
                ));
                *ui_idx += 1;
            }
        }
        rows
    }

    /// Who is signed in, with how the last sync went as a badge on the avatar,
    /// then feedback and settings. The avatar and the name open the account menu.
    fn account_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let sync_state = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vault| vault.sync_state())
            .map(|state| (state.github_login.clone(), state.session_token.is_some()));
        let (sync_error, picture) = {
            let service = SyncService::global(cx).read(cx);
            (service.sync_error.clone(), service.avatar.clone())
        };
        let (name, is_signed_in): (SharedString, bool) = match sync_state {
            Some((login, is_signed_in)) => (login.into(), is_signed_in),
            None => (tr("Not signed in").into(), false),
        };
        let initial: SharedString = avatar_initial(&name).into();
        let badge_color = match &sync_error {
            Some(_) => cx.theme().danger,
            None => flint_theme::status_online(),
        };
        let tooltip: SharedString = match (&sync_error, is_signed_in) {
            (_, false) => tr("Sign in from Settings to sync your hosts").into(),
            (Some(error), true) => {
                trf!("Last sync failed: {error}", error = tr_error(error)).into()
            }
            (None, true) => tr("Synced").into(),
        };

        let avatar = div()
            .id("sidebar-avatar")
            .relative()
            .flex_none()
            .size(rems_from_px(20.))
            .rounded_full()
            .bg(flint_theme::element_active())
            .flex()
            .items_center()
            .justify_center()
            .text_size(rems_from_px(11.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(cx.theme().foreground)
            .tooltip(controls::long_tooltip(tooltip))
            .map(|el| match (is_signed_in, picture.clone()) {
                (true, Some(image)) => el.child(
                    gpui::img(image)
                        .size_full()
                        .rounded_full()
                        .object_fit(gpui::ObjectFit::Cover),
                ),
                (true, None) => el.child(initial),
                (false, _) => el.child(Icon::new(IconName::User).size(rems_from_px(11.))),
            })
            .when(is_signed_in, |el| {
                // A plate under the dot, not a border on it: gpui lets the
                // dot's own colour show through a border's edge.
                el.child(
                    div()
                        .absolute()
                        .right(rems_from_px(-3.))
                        .bottom(rems_from_px(-3.))
                        .size(rems_from_px(9.))
                        .rounded_full()
                        .bg(flint_theme::pop_surface())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(rems_from_px(6.)).rounded_full().bg(badge_color)),
                )
            });

        let is_open = self.is_account_menu_open;
        let button = h_flex()
            .id("sb-account-button")
            .tab_button()
            .flex_1()
            .min_w_0()
            .h_full()
            .px(rems_from_px(6.))
            .gap(rems_from_px(8.))
            .items_center()
            .rounded(rems_from_px(flint_theme::row_radius()))
            .cursor_pointer()
            .when(is_open, |el| el.bg(flint_theme::row_selected()))
            .when(!is_open, |el| {
                el.hover(|s| s.bg(flint_theme::row_hover()))
                    .active(|s| s.bg(flint_theme::element_active()))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    if !is_signed_in {
                        cx.emit(SidebarEvent::ShowSettingsSection(SettingsSection::Sync));
                        return;
                    }
                    // The outside-click dismiss ran first; see `host_more_menu`.
                    let toggled_off = this
                        .account_menu_dismissed_at
                        .take()
                        .is_some_and(|at| at.elapsed() < Duration::from_millis(200));
                    this.is_account_menu_open = !toggled_off && !this.is_account_menu_open;
                    cx.notify();
                }),
            )
            .on_key_press(cx.listener(move |this, _, _, cx| {
                if is_signed_in {
                    this.is_account_menu_open = true;
                    cx.notify();
                } else {
                    cx.emit(SidebarEvent::ShowSettingsSection(SettingsSection::Sync));
                }
            }))
            .child(avatar)
            .child(account_name(name.clone(), is_signed_in, cx));

        let row = h_flex()
            .w_full()
            .h(rems_from_px(32.))
            .pr(rems_from_px(2.))
            .gap(rems_from_px(8.))
            .items_center()
            .child(button)
            .when(Preferences::is_feedback_button_shown(cx), |el| {
                el.child(self.footer_icon_button(
                    "sb-btn-feedback",
                    Icon::empty().path("icons/message-square.svg"),
                    tr("Send feedback"),
                    None,
                    None,
                    || SidebarEvent::FeedbackRequested,
                    cx,
                ))
            })
            .child(self.footer_icon_button(
                "sb-btn-settings",
                Icon::new(IconName::Settings),
                tr("Settings"),
                Some("app.settings"),
                shortcut_hints::key("app.settings", cx),
                || SidebarEvent::SettingsRequested,
                cx,
            ));

        let header: SharedString = if is_signed_in {
            name
        } else {
            tr("Local vault").into()
        };
        let menu = PopoverMenu::new("sb-account-menu", is_open, row)
            .anchor(Anchor::BottomLeft)
            .width(Preferences::sidebar_width(cx) - 16.)
            .items(self.account_menu_items(header, picture, is_signed_in, cx))
            .on_dismiss(cx.listener(|this, _, _, cx| {
                this.account_menu_dismissed_at = Some(Instant::now());
                this.is_account_menu_open = false;
                cx.notify();
            }));
        // The margins sit outside the menu's trigger, so the menu lines up with the row.
        v_flex()
            .flex_none()
            .mx(rems_from_px(8.))
            .my(rems_from_px(8.))
            .child(menu)
            .into_any_element()
    }

    fn account_menu_items(
        &self,
        header: SharedString,
        picture: Option<Arc<gpui::Image>>,
        is_signed_in: bool,
        cx: &mut Context<Self>,
    ) -> Vec<ContextMenuItem> {
        let open_sync = || SidebarEvent::ShowSettingsSection(SettingsSection::Sync);
        let mut items = vec![
            ContextMenuItem::header("sb-account-header", header).avatar(picture),
            self.account_menu_item(
                "sb-account-settings",
                tr("Settings"),
                "icons/settings.svg",
                || SidebarEvent::SettingsRequested,
                cx,
            )
            .bound_shortcut(keymap::label("app.settings", cx)),
        ];
        if is_signed_in {
            let status = sync_status(SyncService::global(cx).read(cx));
            items.push(
                ContextMenuItem::new(
                    "sb-account-sync",
                    tr("Sync now"),
                    cx.listener(|this, _, _, cx| {
                        this.is_account_menu_open = false;
                        SyncService::global(cx).update(cx, |service, cx| service.refresh_all(cx));
                        cx.notify();
                    }),
                )
                .icon("icons/rotate-cw.svg")
                .shortcut(status),
            );
        } else {
            items.push(self.account_menu_item(
                "sb-account-sync",
                tr("Set up sync\u{2026}"),
                "icons/rotate-cw.svg",
                open_sync,
                cx,
            ));
        }
        items.push(
            self.account_menu_item(
                "sb-account-lock",
                tr("Lock vault"),
                "icons/lock.svg",
                || SidebarEvent::LockRequested,
                cx,
            )
            .bound_shortcut(keymap::label("app.lock", cx)),
        );
        items.push(ContextMenuItem::separator("sb-account-separator"));
        items.push(self.account_menu_item(
            "sb-account-feedback",
            tr("Send feedback"),
            "icons/message-square.svg",
            || SidebarEvent::FeedbackRequested,
            cx,
        ));
        if is_signed_in {
            // Sign-out and its confirmation live on the Sync page.
            items.push(ContextMenuItem::separator("sb-account-separator-2"));
            items.push(self.account_menu_item(
                "sb-account-sign-out",
                tr("Sign out\u{2026}"),
                "icons/log-out.svg",
                open_sync,
                cx,
            ));
        }
        items
    }

    fn account_menu_item(
        &self,
        id: &'static str,
        label: &'static str,
        icon: &'static str,
        event: fn() -> SidebarEvent,
        cx: &Context<Self>,
    ) -> ContextMenuItem {
        ContextMenuItem::new(
            id,
            label,
            cx.listener(move |this, _, _, cx| {
                this.is_account_menu_open = false;
                cx.emit(event());
                cx.notify();
            }),
        )
        .icon(icon)
    }

    /// A square, quiet icon button for the footer. With `action` the tooltip
    /// also shows that action's shortcut.
    #[allow(clippy::too_many_arguments)]
    fn footer_icon_button(
        &self,
        id: &'static str,
        icon: Icon,
        tooltip: &'static str,
        command: Option<&'static str>,
        hint: Option<SharedString>,
        event: fn() -> SidebarEvent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hint = hint.filter(|_| shortcut_hints::is_shown(cx));
        let text = cx.theme().foreground;
        div()
            .id(id)
            .tab_button()
            .relative()
            .flex_none()
            .size(controls::button_height())
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems_from_px(flint_theme::row_radius()))
            .text_color(flint_theme::text_dim())
            .cursor_pointer()
            .hover(move |s| s.bg(flint_theme::element_hover()).text_color(text))
            .active(|s| s.bg(flint_theme::element_active()))
            .tooltip(move |window, cx| {
                // The app's own chord: the system keymap would print the key of
                // the current layout ("Б" for "," on a Russian one).
                let keys = command
                    .and_then(|id| crate::ui::keymap::effective_keystroke(id, cx))
                    .map(gpui_component::kbd::Kbd::new);
                Tooltip::new(tooltip).key_binding(keys).build(window, cx)
            })
            .child(icon.size(rems_from_px(15.)))
            .when_some(hint, |el, keys| {
                el.child(shortcut_hints::corner_badge(keys))
            })
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(event())))
    }
}

/// The login, then the plan in dimmer text if the name leaves room for it.
/// Signed out, an invitation to sign in instead.
fn account_name(name: SharedString, is_signed_in: bool, cx: &gpui::App) -> gpui::Div {
    if !is_signed_in {
        return v_flex()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .text_size(rems_from_px(13.))
                    .line_height(rems_from_px(15.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(cx.theme().foreground)
                    .child(tr("Sign in")),
            )
            .child(
                div()
                    .truncate()
                    .text_size(rems_from_px(11.))
                    .line_height(rems_from_px(13.))
                    .text_color(flint_theme::text_dim())
                    .child(tr("Sync your hosts")),
            );
    }
    h_flex()
        .flex_1()
        .min_w_0()
        .gap_x(rems_from_px(4.))
        // A plan that does not fit goes to the second line, which is cut off.
        .flex_wrap()
        .h(rems_from_px(17.))
        .line_height(rems_from_px(17.))
        .overflow_hidden()
        .text_size(rems_from_px(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(
            div()
                .max_w_full()
                .truncate()
                .text_color(cx.theme().foreground)
                .child(name),
        )
        .children(account_label(is_signed_in).map(|label| {
            div()
                .flex_none()
                .text_color(flint_theme::text_dim())
                .child(format!("\u{b7} {label}"))
        }))
}

// Becomes the real plan once the sync API has one.
fn account_label(is_signed_in: bool) -> Option<&'static str> {
    is_signed_in.then_some(tr("Free"))
}

/// The sync state on the right of "Sync now", as the Sync page words it.
fn sync_status(service: &SyncService) -> SharedString {
    match (&service.sync_error, service.is_syncing, service.last_synced) {
        (_, true, _) => tr_in("short", "Syncing\u{2026}").into(),
        (Some(_), _, _) => tr("Failed").into(),
        (None, _, Some(at)) => {
            trf!("Synced \u{b7} {when}", when = crate::ui::settings::ago(at)).into()
        }
        (None, _, None) => tr_in("short", "Not synced yet").into(),
    }
}

/// The avatar's letter: the login's first.
fn avatar_initial(login: &str) -> String {
    login
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default()
}

impl Sidebar {
    /// The nav rows, then the Pinned, Open and Recent sections.
    fn host_list(&self, entries: &[ServerEntrySummary], cx: &mut Context<Self>) -> Vec<AnyElement> {
        // With the tabs on top "+" lists them.
        let is_tabs_on_top = Preferences::is_tabs_on_top(cx);
        let recent_limit = if Preferences::is_recent_hosts_shown(cx) && !is_tabs_on_top {
            Preferences::recent_hosts_limit(cx)
        } else {
            0
        };
        let pinned_ids = if Preferences::is_sidebar_pinned_shown(cx) {
            Preferences::pinned_hosts(cx)
        } else {
            Vec::new()
        };
        let rows = split_rows(entries, &self.sessions, &pinned_ids, recent_limit);
        // Cmd+1 to Cmd+9 count the open rows from the top, as tab switching does.
        let session_ids: Vec<&str> = self.sessions.iter().map(|(id, _)| id.as_str()).collect();
        let shown_pins: Vec<Uuid> = rows.pinned.iter().map(|(e, _)| e.id).collect();
        let order = match is_tabs_on_top {
            true => tab_order(&session_ids, &[]),
            false => tab_order(&session_ids, &shown_pins),
        };
        let tab_key = |tab_index: usize, cx: &gpui::App| {
            let position = order.iter().position(|ix| *ix == tab_index)?;
            shortcut_hints::tab_key(position, cx)
        };
        let subtitle_mode = Preferences::host_subtitle(cx);
        let now = unix_now();
        let by_id: HashMap<String, &ServerEntrySummary> =
            entries.iter().map(|e| (e.id.to_string(), e)).collect();

        let mut ui_idx = 0usize;
        let mut content: Vec<AnyElement> = self.nav_rows(entries, &mut ui_idx, cx);

        if !rows.pinned.is_empty() {
            content.push(section_label(tr("Pinned")));
        }
        for (e, session) in &rows.pinned {
            let row = match session {
                Some((tab_index, status)) => {
                    let sub = open_subtitle(subtitle_mode, e, *status, now);
                    let shortcut = tab_key(*tab_index, cx);
                    self.host_row(ui_idx, e, sub, *status, false, true, shortcut, false, cx)
                }
                None => {
                    let sub = idle_subtitle(subtitle_mode, e, false, now).into();
                    self.host_row(
                        ui_idx,
                        e,
                        sub,
                        HostStatus::Offline,
                        true,
                        false,
                        None,
                        false,
                        cx,
                    )
                }
            };
            content.push(pin_drag_target(
                ui_idx,
                e,
                session.map(|(_, status)| status),
                row,
                cx,
            ));
            ui_idx += 1;
        }

        // Those are the tabs, when they are on top.
        let open = match is_tabs_on_top {
            true => &[],
            false => rows.open.as_slice(),
        };
        if !open.is_empty() {
            content.push(section_label(tr_in("hosts", "Open")));
        }
        for (tab_index, id, status) in open {
            let shortcut = tab_key(*tab_index, cx);
            if id.starts_with(LOCAL_SESSION_PREFIX) {
                content.push(self.local_row(ui_idx, id.to_string(), shortcut, cx));
                ui_idx += 1;
                continue;
            }
            let Some(e) = by_id.get(*id) else { continue };
            let sub = open_subtitle(subtitle_mode, e, *status, now);
            content.push(self.host_row(ui_idx, e, sub, *status, false, true, shortcut, false, cx));
            ui_idx += 1;
        }

        if !rows.recent.is_empty() {
            content.push(section_label(tr("Recent")));
        }
        for e in &rows.recent {
            let sub = idle_subtitle(subtitle_mode, e, false, now).into();
            content.push(self.host_row(
                ui_idx,
                e,
                sub,
                HostStatus::Offline,
                true,
                false,
                None,
                false,
                cx,
            ));
            ui_idx += 1;
        }

        // Nothing to list: a quiet hint, never the full catalog.
        let is_empty = rows.pinned.is_empty() && rows.open.is_empty() && rows.recent.is_empty();
        if is_empty && !entries.is_empty() && !is_tabs_on_top {
            let hint = if recent_limit > 0 {
                tr("No recent hosts")
            } else {
                tr("No open hosts")
            };
            content.push(
                div()
                    .h(rems_from_px(row_height(cx)))
                    .flex_none()
                    .px(rems_from_px(8.))
                    .mt(rems_from_px(6.))
                    .flex()
                    .items_center()
                    .text_size(rems_from_px(12.))
                    .text_color(flint_theme::text_dim())
                    .child(hint)
                    .into_any_element(),
            );
        }
        content
    }
}

/// Styled like the host nav rows. A click leaves no ring; a keyboard focus gets a thin one.
fn settings_row(id: impl Into<gpui::ElementId>, cx: &gpui::App) -> gpui::Stateful<gpui::Div> {
    h_flex()
        .id(id)
        .focusable()
        .tab_stop(true)
        .flex_none()
        .h(rems_from_px(row_height(cx)))
        .gap(rems_from_px(8.))
        .px(rems_from_px(8.))
        .rounded(rems_from_px(flint_theme::row_radius()))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|s| s.border_color(flint_theme::accent()))
        .items_center()
        .cursor_pointer()
        .text_size(rems_from_px(13.))
}

/// "Back to hosts" and the search: they stay when the sections scroll.
fn settings_head(
    search: &Entity<InputState>,
    window: &Window,
    cx: &mut Context<Sidebar>,
) -> gpui::Div {
    let text = cx.theme().foreground;
    let back = settings_row("sidebar-settings-back", cx)
        .mb(rems_from_px(10.))
        .text_color(flint_theme::muted_gray())
        .hover(move |s| s.bg(flint_theme::row_hover()).text_color(text))
        .active(|s| s.bg(flint_theme::element_active()))
        .child(
            Icon::new(IconName::ChevronLeft)
                .size(rems_from_px(14.))
                .text_color(flint_theme::text_dim()),
        )
        .child(tr("Back to hosts"))
        .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::CloseSettings)));
    v_flex()
        .flex_none()
        .pt(rems_from_px(8.))
        .pb(rems_from_px(8.))
        .px(rems_from_px(8.))
        .child(back)
        .child(crate::ui::controls::filter_field(search, window, cx).w_full())
}

/// Agents can connect, or a host is open to them: the user must see where to stop it.
fn has_agent_access(vault: &VaultManager, entries: &[ServerEntrySummary]) -> bool {
    vault.is_agent_access_on()
        || entries
            .iter()
            .any(|entry| vault.agent_permission(entry.id) != AgentPermission::Off)
}

/// The settings sections in their groups, or what the search finds.
fn settings_nav(
    current: SettingsSection,
    is_agents_listed: bool,
    search: &Entity<InputState>,
    cx: &mut Context<Sidebar>,
) -> Vec<AnyElement> {
    let text = cx.theme().foreground;
    let query = search.read(cx).value();
    if !query.trim().is_empty() {
        let matches = settings::search::search(&query);
        let is_empty = matches.is_empty();
        let rows = matches.into_iter().enumerate().map(|(ix, entry)| {
            settings_row(("sidebar-settings-match", ix), cx)
                .text_color(text)
                .hover(|s| s.bg(flint_theme::row_hover()))
                .active(|s| s.bg(flint_theme::element_active()))
                .child(div().flex_1().min_w_0().truncate().child(tr(entry.label)))
                .child(
                    div()
                        .flex_none()
                        .text_size(rems_from_px(12.))
                        .text_color(flint_theme::text_dim())
                        .child(entry.section.label()),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_search_result(entry, window, cx);
                }))
                .into_any_element()
        });
        let empty = is_empty.then(|| {
            div()
                .px(rems_from_px(8.))
                .text_size(rems_from_px(13.))
                .text_color(flint_theme::text_dim())
                .child(tr("No settings match"))
                .into_any_element()
        });
        return rows.chain(empty).collect();
    }

    let section_row = |section: SettingsSection| {
        let is_current = section == current;
        settings_row(("sidebar-settings-section", section as usize), cx)
            .text_color(text)
            .when(is_current, |el| {
                el.bg(flint_theme::row_selected())
                    .hover(|s| s.bg(flint_theme::row_selected_hover()))
            })
            .when(!is_current, |el| {
                el.hover(|s| s.bg(flint_theme::row_hover()))
                    .active(|s| s.bg(flint_theme::element_active()))
            })
            .child(
                div()
                    .flex_none()
                    .w(rems_from_px(15.))
                    .flex()
                    .justify_center()
                    .child(
                        section
                            .icon()
                            .size(rems_from_px(15.))
                            .text_color(flint_theme::muted_gray()),
                    ),
            )
            .child(div().flex_1().min_w_0().truncate().child(section.label()))
            .on_click(
                cx.listener(move |_, _, _, cx| cx.emit(SidebarEvent::ShowSettingsSection(section))),
            )
            .into_any_element()
    };
    let mut rows = Vec::new();
    for sections in SECTION_GROUPS {
        if !rows.is_empty() {
            let line = div()
                .flex_none()
                .h(px(1.))
                .mx(rems_from_px(9.))
                .my(rems_from_px(8.))
                .bg(flint_theme::border());
            rows.push(line.into_any_element());
        }
        let listed = sections
            .iter()
            .copied()
            .filter(|section| is_agents_listed || *section != SettingsSection::Agents)
            .filter(|section| !section.is_in_main_sidebar(cx));
        rows.extend(listed.map(section_row));
    }
    rows
}

/// The hosts of each folder, both by name, in the host list's order.
fn group_hosts(entries: &[ServerEntrySummary]) -> BTreeMap<&str, Vec<&ServerEntrySummary>> {
    let mut groups: BTreeMap<&str, Vec<&ServerEntrySummary>> = BTreeMap::new();
    for entry in entries {
        if let Some(group) = &entry.group_name {
            groups.entry(group).or_default().push(entry);
        }
    }
    for hosts in groups.values_mut() {
        hosts.sort_by_cached_key(|e| natural_key(&host_label(e)));
    }
    groups
}

fn row_height(cx: &gpui::App) -> f32 {
    flint_theme::sidebar_row_height(Preferences::is_sidebar_compact(cx))
}

/// Tab indexes from the top of the sidebar down: open pinned hosts in pin
/// order, then the other open tabs in tab order. Tab switching and Cmd+1 to
/// Cmd+9 follow it, so "next" always goes down the list.
pub(crate) fn tab_order(session_ids: &[&str], pinned_ids: &[Uuid]) -> Vec<usize> {
    let pinned: Vec<String> = pinned_ids.iter().map(Uuid::to_string).collect();
    let is_pinned = |id: &str| pinned.iter().any(|pin| pin == id);
    let mut order: Vec<usize> = pinned
        .iter()
        .filter_map(|pin| session_ids.iter().position(|id| id == pin))
        .collect();
    order.extend((0..session_ids.len()).filter(|ix| !is_pinned(session_ids[*ix])));
    order
}

/// The sidebar's sections. A pinned host that is open is listed once, under
/// Pinned, and keeps its tab index for the Cmd+N hint.
struct SidebarRows<'a> {
    /// Each pinned host with its tab index and status when it is open.
    pinned: Vec<(&'a ServerEntrySummary, Option<(usize, HostStatus)>)>,
    /// Open sessions that are not pinned, with their tab index.
    open: Vec<(usize, &'a str, HostStatus)>,
    recent: Vec<&'a ServerEntrySummary>,
}

fn split_rows<'a>(
    entries: &'a [ServerEntrySummary],
    sessions: &'a [(String, HostStatus)],
    pinned_ids: &[Uuid],
    recent_limit: usize,
) -> SidebarRows<'a> {
    let tab_of = |id: &str| {
        sessions
            .iter()
            .position(|(session_id, _)| session_id == id)
            .map(|ix| (ix, sessions[ix].1))
    };
    // Pins of deleted hosts drop out here.
    let pinned: Vec<_> = pinned_ids
        .iter()
        .filter_map(|id| entries.iter().find(|e| e.id == *id))
        .map(|e| (e, tab_of(&e.id.to_string())))
        .collect();
    let pinned_set: HashSet<String> = pinned.iter().map(|(e, _)| e.id.to_string()).collect();

    let open = sessions
        .iter()
        .enumerate()
        .filter(|(_, (id, _))| !pinned_set.contains(id))
        .map(|(ix, (id, status))| (ix, id.as_str(), *status))
        .collect();

    let open_ids: HashSet<&str> = sessions.iter().map(|(id, _)| id.as_str()).collect();
    let mut recent: Vec<&ServerEntrySummary> = entries
        .iter()
        .filter(|e| {
            let id = e.id.to_string();
            e.last_opened_at.is_some()
                && !open_ids.contains(id.as_str())
                && !pinned_set.contains(&id)
        })
        .collect();
    recent.sort_by_key(|e| std::cmp::Reverse(e.last_opened_at));
    recent.truncate(recent_limit);

    SidebarRows {
        pinned,
        open,
        recent,
    }
}

/// An open host's subtitle: its connection state, or the chosen detail
/// while it is connected.
fn open_subtitle(
    mode: HostSubtitle,
    entry: &ServerEntrySummary,
    status: HostStatus,
    now: i64,
) -> SharedString {
    match status {
        HostStatus::Connected => idle_subtitle(mode, entry, true, now).into(),
        HostStatus::Connecting => tr("connecting…").into(),
        HostStatus::Disconnected => tr("disconnected").into(),
        HostStatus::Offline => tr("offline").into(),
    }
}

/// The subtitle of a row with no status text.
fn idle_subtitle(
    mode: HostSubtitle,
    entry: &ServerEntrySummary,
    is_open: bool,
    now: i64,
) -> String {
    match mode {
        // "just now" says nothing about a host that is open.
        HostSubtitle::LastOpened if is_open => String::new(),
        HostSubtitle::LastOpened => entry
            .last_opened_at
            .map(|t| relative_time(t, now))
            .unwrap_or_default(),
        HostSubtitle::Address if entry.port == 22 => crate::ui::bracket_ipv6(&entry.host),
        HostSubtitle::Address => format!("{}:{}", crate::ui::bracket_ipv6(&entry.host), entry.port),
        HostSubtitle::UserAtHost => {
            crate::ui::ssh_address(&entry.username, &entry.host, entry.port)
        }
        HostSubtitle::None => String::new(),
    }
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut entries = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_entries().ok())
            .unwrap_or_default();
        entries.retain(|e| !crate::ui::hidden_hosts::is_hidden(e.id, cx));
        self.host_colors = crate::ui::host_color::all(&self.vault_state, cx);
        let nav_section = self
            .settings_section
            .filter(|section| !section.is_in_main_sidebar(cx));
        let content = match nav_section {
            Some(section) => {
                let vault = self.vault_state.read(cx).manager();
                let is_agents_listed = Preferences::is_agents_shown(cx)
                    || vault.is_some_and(|vault| has_agent_access(vault, &entries));
                settings_nav(section, is_agents_listed, &self.settings_search, cx)
            }
            None => self.host_list(&entries, cx),
        };

        let settings_head = nav_section.map(|_| settings_head(&self.settings_search, window, cx));

        let scroll = match nav_section {
            Some(_) => &self.settings_scroll,
            None => &self.list_scroll,
        };
        let offset = scroll.offset().y;
        let is_scrolled = offset < px(0.);
        let has_more_below = offset > -scroll.max_offset().y;
        // A hairline under what stays, once rows scroll beneath it.
        let hairline = if is_scrolled {
            flint_theme::seam()
        } else {
            gpui::transparent_black()
        };
        let has_head = settings_head.is_some();
        v_flex()
            .w_full()
            .flex_none()
            .h_full()
            .when(!has_head, |el| {
                el.border_t(px(flint_theme::border_width()))
                    .border_color(hairline)
            })
            .children(settings_head.map(|head| {
                head.border_b(px(flint_theme::border_width()))
                    .border_color(hairline)
            }))
            .child(
                v_flex()
                    .id("sidebar-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .border_b(px(flint_theme::border_width()))
                    .border_color(if has_more_below {
                        flint_theme::seam()
                    } else {
                        gpui::transparent_black()
                    })
                    .when(!has_head, |el| el.pt(rems_from_px(8.)))
                    .pb(rems_from_px(4.))
                    .px(rems_from_px(8.))
                    // Hover and selected plates never touch.
                    .gap(rems_from_px(flint_theme::row_gap()))
                    .children(content),
            )
            // Esc from a focused settings row goes back, as it does from the page.
            .when(self.settings_section.is_some(), |el| {
                el.key_context("Settings").on_action(cx.listener(
                    |_, _: &crate::ui::settings::view::CloseSettings, _, cx| {
                        cx.emit(SidebarEvent::CloseSettings)
                    },
                ))
            })
            // It would push the last settings out of a small window.
            .children(nav_section.is_none().then(|| termius_card(cx)).flatten())
            .child(self.account_row(cx))
    }
}

/// Offers the Termius import until it is closed or used.
fn termius_card(cx: &mut Context<Sidebar>) -> Option<AnyElement> {
    if !is_termius_offer_shown(cx) {
        return None;
    }
    let close = controls::icon_button("sb-termius-close", Icon::new(IconName::Close), false, cx)
        .tooltip(|window, cx| Tooltip::new(tr("Close")).build(window, cx))
        .on_click(|_, _, cx| {
            Preferences::update(cx, |prefs| prefs.is_termius_offer_retired = true);
        });
    let import = controls::primary_button("sb-termius-import", tr("Import from Termius"))
        .w_full()
        .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::TermiusImportRequested)));
    let card = v_flex()
        .flex_none()
        .mx(rems_from_px(8.))
        .mt(rems_from_px(8.))
        .p(rems_from_px(10.))
        .gap(rems_from_px(8.))
        .rounded(rems_from_px(flint_theme::row_radius()))
        .bg(flint_theme::element())
        .child(
            h_flex()
                .gap(rems_from_px(6.))
                .items_start()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(rems_from_px(12.))
                        .text_color(flint_theme::muted_gray())
                        .child(tr("Termius is on this computer. Bring its hosts over.")),
                )
                .child(close),
        )
        .child(import);
    Some(card.into_any_element())
}

pub(crate) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Compact relative-time label ("just now", "5m ago", "yesterday", "3d ago").
pub(crate) fn relative_time(ts: i64, now: i64) -> String {
    let d = (now - ts).max(0);
    if d < 60 {
        tr("just now").to_string()
    } else if d < 3_600 {
        trf!("{minutes}m ago", minutes = d / 60)
    } else if d < 86_400 {
        trf!("{hours}h ago", hours = d / 3_600)
    } else if d < 172_800 {
        tr("yesterday").to_string()
    } else if d < 604_800 {
        trf!("{days}d ago", days = d / 86_400)
    } else {
        trf!("{weeks}w ago", weeks = d / 604_800)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_go_in_sidebar_order_pinned_first() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (a_id, b_id, c_id) = (a.to_string(), b.to_string(), c.to_string());
        // Opened A, B, C; C and B are pinned, in that order. A pin that is not open
        // takes no place.
        let sessions = [a_id.as_str(), b_id.as_str(), c_id.as_str()];
        assert_eq!(tab_order(&sessions, &[c, Uuid::new_v4(), b]), [2, 1, 0]);
        assert_eq!(tab_order(&sessions, &[]), [0, 1, 2]);
        assert_eq!(tab_order(&[], &[a]), Vec::<usize>::new());
    }

    #[test]
    fn agent_access_is_seen_when_it_is_on_or_a_host_is_open_to_agents() {
        use crate::ui::host_sharing::tests::entry;
        use crate::vault::{format::KdfParams, AuthMethod};

        let dir = tempfile::tempdir().unwrap();
        let kdf = KdfParams {
            m_cost: 8,
            t_cost: 1,
            p_cost: 1,
        };
        let password = secrecy::SecretString::new("pw".to_string());
        let path = dir.path().join("vault.bin");
        let (mut vault, _) = VaultManager::create_with_params(&path, &password, kdf).unwrap();
        let host = entry(AuthMethod::Agent);
        let id = host.id;
        vault.add_entry(host).unwrap();
        let has_access =
            |vault: &VaultManager| has_agent_access(vault, &vault.list_entries().unwrap());
        assert!(!has_access(&vault));

        vault
            .set_agent_permission(id, AgentPermission::Ask)
            .unwrap();
        assert!(has_access(&vault));
        vault
            .set_agent_permission(id, AgentPermission::Off)
            .unwrap();
        vault.set_agent_access_on(true).unwrap();
        assert!(has_access(&vault));
    }

    fn host(label: &str, last_opened_at: Option<i64>) -> ServerEntrySummary {
        ServerEntrySummary {
            id: Uuid::new_v4(),
            label: label.to_string(),
            host: format!("{label}.example.com"),
            port: 22,
            username: "root".to_string(),
            os: None,
            last_opened_at,
            group_name: None,
            tag_names: Vec::new(),
            team_name: None,
            proxy: crate::vault::ProxyChoice::Default,
        }
    }

    fn labels(hosts: &[&ServerEntrySummary]) -> Vec<String> {
        hosts.iter().map(|e| e.label.clone()).collect()
    }

    #[test]
    fn an_open_pinned_host_is_listed_once_with_its_tab_index() {
        let entries = vec![host("a", Some(1)), host("b", Some(2))];
        let sessions = vec![
            (entries[0].id.to_string(), HostStatus::Connected),
            (entries[1].id.to_string(), HostStatus::Connecting),
        ];
        let rows = split_rows(&entries, &sessions, &[entries[1].id], 6);

        assert_eq!(rows.pinned.len(), 1);
        assert_eq!(rows.pinned[0].0.label, "b");
        assert_eq!(rows.pinned[0].1, Some((1, HostStatus::Connecting)));
        let open: Vec<usize> = rows.open.iter().map(|(ix, _, _)| *ix).collect();
        assert_eq!(open, vec![0]);
        assert!(rows.recent.is_empty());
    }

    #[test]
    fn pins_keep_their_order_and_skip_deleted_hosts() {
        let entries = vec![host("a", None), host("b", None)];
        let deleted = Uuid::new_v4();
        let rows = split_rows(&entries, &[], &[entries[1].id, deleted, entries[0].id], 6);

        let pinned: Vec<&ServerEntrySummary> = rows.pinned.iter().map(|(e, _)| *e).collect();
        assert_eq!(labels(&pinned), vec!["b", "a"]);
        assert!(rows.pinned.iter().all(|(_, session)| session.is_none()));
    }

    #[test]
    fn recent_skips_pinned_and_open_hosts_and_keeps_the_limit() {
        let entries = vec![
            host("open", Some(50)),
            host("pinned", Some(40)),
            host("old", Some(10)),
            host("new", Some(30)),
            host("mid", Some(20)),
            host("never", None),
        ];
        let sessions = vec![(entries[0].id.to_string(), HostStatus::Connected)];
        let rows = split_rows(&entries, &sessions, &[entries[1].id], 2);
        assert_eq!(labels(&rows.recent), vec!["new", "mid"]);

        let rows = split_rows(&entries, &sessions, &[entries[1].id], 0);
        assert!(rows.recent.is_empty());
    }

    #[test]
    fn local_sessions_stay_in_open() {
        let entries = vec![host("a", None)];
        let sessions = vec![
            (format!("{LOCAL_SESSION_PREFIX}1"), HostStatus::Connected),
            (entries[0].id.to_string(), HostStatus::Connected),
        ];
        let rows = split_rows(&entries, &sessions, &[entries[0].id], 6);
        assert_eq!(rows.open.len(), 1);
        assert_eq!(rows.open[0].0, 0);
        assert_eq!(rows.pinned[0].1, Some((1, HostStatus::Connected)));
    }

    #[test]
    fn folders_list_their_own_hosts_by_name() {
        let mut entries = vec![host("web10", None), host("web2", None), host("x", None)];
        entries.push(host("db", None));
        for (ix, group) in [(0, "prod"), (1, "prod"), (3, "dev")] {
            entries[ix].group_name = Some(group.to_string());
        }
        let groups = group_hosts(&entries);
        assert_eq!(groups.keys().collect::<Vec<_>>(), [&"dev", &"prod"]);
        assert_eq!(labels(&groups["prod"]), ["web2", "web10"]);
    }

    #[test]
    fn idle_subtitle_follows_the_chosen_mode() {
        let mut entry = host("a", Some(0));
        entry.host = "::1".to_string();
        entry.port = 2222;
        let now = 120;
        assert_eq!(
            idle_subtitle(HostSubtitle::LastOpened, &entry, false, now),
            "2m ago"
        );
        assert_eq!(
            idle_subtitle(HostSubtitle::LastOpened, &entry, true, now),
            ""
        );
        assert_eq!(
            idle_subtitle(HostSubtitle::Address, &entry, false, now),
            "[::1]:2222"
        );
        assert_eq!(
            idle_subtitle(HostSubtitle::UserAtHost, &entry, false, now),
            "root@[::1]:2222"
        );
        assert_eq!(idle_subtitle(HostSubtitle::None, &entry, false, now), "");
        entry.port = 22;
        assert_eq!(
            idle_subtitle(HostSubtitle::Address, &entry, false, now),
            "[::1]"
        );
    }
}
