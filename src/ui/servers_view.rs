use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::preferences::Preferences;
use crate::ssh_target::{parse_ssh_target, SshTarget};
use crate::theme as flint_theme;
use crate::ui::command_palette::{connect_row_for, local_user_name, ConnectRow};
use crate::ui::context_menu::{ContextMenu, ContextMenuItem, PopoverMenu};
use crate::ui::controls::{self, TabStop as _};
use crate::ui::{motion, rems_from_px, scaled_px};
use crate::{trf, trn};
use gpui::prelude::*;
use gpui::{
    actions, canvas, div, px, Anchor, App, ClickEvent, ClipboardItem, Context, Div, ElementId,
    Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton, MouseDownEvent,
    Pixels, Point, ScrollHandle, ScrollStrategy, SharedString, Stateful, Window,
};
use gpui_component::{
    h_flex,
    input::{Escape, Input, InputState},
    spinner::Spinner,
    tooltip::Tooltip,
    v_flex, v_virtual_list, ActiveTheme as _, Icon, IconName, Sizable as _,
    VirtualListScrollHandle,
};
use uuid::Uuid;

use crate::ui::host_icon::{arriving_host_icon, host_icon, SystemReel};
use crate::ui::host_labels::{self, LabelChange, PickHandler};
use crate::ui::host_sharing;
use crate::ui::import_view::{is_termius_found, TermiusOnDisk};
use crate::ui::keymap;
use crate::ui::server_form::ServerFormView;
use crate::ui::sync_service::SyncService;
use crate::ui::update_service::UpdateService;
use crate::ui::window_chrome;
use crate::ui::VaultState;
use crate::vault::ServerEntrySummary;

mod card_toolbar;
mod cards;
mod inspector;

actions!(servers_view, [DeleteSelectedHosts, FocusHostSearch]);

/// Put the host's `ssh` command on the clipboard. The host list and the
/// sidebar menus both use it.
pub(crate) fn copy_ssh_command(vault_state: &Entity<VaultState>, id: Uuid, cx: &mut App) {
    let Some(command) = vault_state
        .read(cx)
        .manager()
        .map(|vm| vm.ssh_command_for(id))
    else {
        return;
    };
    match command {
        Ok(command) => cx.write_to_clipboard(ClipboardItem::new_string(command)),
        Err(e) => tracing::warn!(error = %e, "could not build the ssh command to copy"),
    }
}

/// The field over the cards also connects to an address.
fn search_hint(cx: &App) -> &'static str {
    match Preferences::is_host_cards(cx) {
        true => tr("Find a host or type user@host\u{2026}"),
        false => tr("Search hosts\u{2026}"),
    }
}

pub const KEY_CONTEXT: &str = "HostList";

const SERVER_ROW_GROUP: &str = "server-row";
const ROW_TILE: f32 = 22.;
/// The row's columns, from the design. Name and address give way first.
const NAME_WIDTH: f32 = 200.;
const ADDRESS_WIDTH: f32 = 240.;
/// A wide window lets both columns grow this far before the rest goes empty.
const MAX_NAME_WIDTH: f32 = 300.;
const MAX_ADDRESS_WIDTH: f32 = 360.;
const END_WIDTH: f32 = 88.;
/// A row's own left padding; group labels start there too.
const ROW_INSET: f32 = 12.;
/// The empty-state line that offers the hosts of `~/.ssh/config`.
fn ssh_config_offer(host_count: usize) -> Option<String> {
    match host_count {
        0 => None,
        count => Some(trn!(
            count,
            "Found {count} host in your SSH config",
            "Found {count} hosts in your SSH config"
        )),
    }
}

/// A button of the empty host list; the main one is filled.
fn empty_state_button(
    id: &'static str,
    label: &'static str,
    is_primary: bool,
    event: fn() -> ServersViewEvent,
    cx: &mut Context<ServersView>,
) -> Stateful<Div> {
    let theme = cx.theme();
    let (fill, hover, active, ink) = if is_primary {
        (
            theme.button_primary,
            theme.button_primary_hover,
            theme.button_primary_active,
            theme.button_primary_foreground,
        )
    } else {
        (
            flint_theme::element(),
            flint_theme::element_hover(),
            flint_theme::element_active(),
            theme.foreground,
        )
    };
    h_flex()
        .id(id)
        .tab_button()
        .h(rems_from_px(28.))
        .px(rems_from_px(12.))
        .items_center()
        .rounded(rems_from_px(flint_theme::row_radius()))
        .bg(fill)
        .text_size(rems_from_px(13.))
        .when(is_primary, |el| el.font_weight(gpui::FontWeight::MEDIUM))
        .text_color(ink)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(active))
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(event())))
        .child(label)
}

/// Which hosts the list shows, picked in the sidebar or the toolbar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HostScope {
    #[default]
    All,
    /// A folder, by its full path.
    Group(String),
}

pub enum ServersViewEvent {
    ScopeChanged(HostScope),
    ToggleSidebar,
    OpenCommandPalette,
    ShowUpdate,
    OpenServer(ServerEntrySummary),
    AddServerRequested,
    /// Connect to an address typed into the search field.
    QuickConnect(SshTarget),
    OpenLocalTerminal,
    ImportRequested,
    TermiusImportRequested,
    EditServerRequested(Uuid),
    DuplicateServerRequested(Uuid),
    DeleteServersRequested(Vec<Uuid>),
    ExportKeyRequested {
        host: Uuid,
        key: Uuid,
    },
    /// Open one more terminal on the host, connecting first if needed.
    ConnectInNewTab(Uuid),
    /// Show the host's files beside the session in front.
    OpenInSplit(Uuid),
    /// Open the host in its own tab with the keys on its files.
    OpenFiles(Uuid),
    ChangeLabels {
        hosts: Vec<Uuid>,
        change: LabelChange,
    },
    RenameGroupRequested(Uuid),
}

/// Hosts dragged onto a folder heading.
#[derive(Clone)]
struct DraggedHosts(Vec<Uuid>);

struct DraggedHostsPreview(SharedString);

impl Render for DraggedHostsPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(rems_from_px(8.))
            .py(rems_from_px(3.))
            .rounded(rems_from_px(6.))
            .bg(flint_theme::pop_surface())
            .border_1()
            .border_color(flint_theme::border())
            .shadow_md()
            .font_family(flint_theme::ui_font())
            .text_size(rems_from_px(13.))
            .text_color(cx.theme().foreground)
            .child(self.0.clone())
    }
}

/// The host an arrow key moves to: `step` places on in `order`, or the first
/// when none is picked yet. A step past either end goes to that end.
fn step_host(order: &[Uuid], from: Option<Uuid>, step: isize) -> Option<Uuid> {
    let Some(pos) = from.and_then(|from| order.iter().position(|id| *id == from)) else {
        return order.first().copied();
    };
    let next = pos.saturating_add_signed(step).min(order.len() - 1);
    order.get(next).copied()
}

/// The hosts from `anchor` to `to` in list order, both ends included.
fn host_range(order: &[Uuid], anchor: Uuid, to: Uuid) -> Vec<Uuid> {
    let find = |id: Uuid| order.iter().position(|candidate| *candidate == id);
    match (find(anchor), find(to)) {
        (Some(a), Some(b)) => order[a.min(b)..=a.max(b)].to_vec(),
        _ => vec![to],
    }
}

/// A host the filters hide must not be deleted or moved with the ones on screen.
fn keep_visible(selected: &mut Vec<Uuid>, visible: &[Uuid]) {
    selected.retain(|id| visible.contains(id));
}

/// One line of the list. Only the lines in view are drawn, so each has a set height.
enum ListRow {
    Space(f32),
    Header {
        name: String,
        group: Option<Uuid>,
        count: usize,
        /// The place among the hosts of the first one under it.
        first_ix: usize,
        space_above: f32,
    },
    Draft(ServerEntrySummary),
    DraftCard(ServerEntrySummary),
    Host {
        ix: usize,
        entry: ServerEntrySummary,
    },
    /// Over the cards of the folders and of the hosts.
    Title {
        text: &'static str,
        space_above: f32,
    },
    GroupCards(Vec<cards::GroupCard>),
    HostCards {
        first_ix: usize,
        hosts: Vec<ServerEntrySummary>,
    },
    /// Says that more hosts match outside the filters.
    Outside(String),
}

const HEADER_HEIGHT: f32 = 28.;
const SPACE_ABOVE_OUTSIDE: f32 = 8.;

/// The height of a row with the space around it, in px at 100%.
fn list_row_height(row: &ListRow, next: Option<&ListRow>) -> f32 {
    match row {
        ListRow::Space(height) => *height,
        ListRow::Header { space_above, .. } => space_above + HEADER_HEIGHT + flint_theme::row_gap(),
        ListRow::Draft(_) | ListRow::Host { .. } => {
            let has_gap = matches!(next, Some(ListRow::Host { .. }));
            flint_theme::row_height() + if has_gap { flint_theme::row_gap() } else { 0. }
        }
        ListRow::Title { space_above, .. } => cards::title_height(*space_above),
        ListRow::DraftCard(_) | ListRow::GroupCards(_) | ListRow::HostCards { .. } => {
            cards::CARDS_HEIGHT
        }
        ListRow::Outside(_) => SPACE_ABOVE_OUTSIDE + flint_theme::button_height(),
    }
}

/// What the list drew last, as far as the first hosts care.
#[derive(Clone, Copy, PartialEq)]
enum LastDrawn {
    EmptyPage,
    /// The row of a host being typed in, and no other.
    DraftAlone,
    Other,
}

/// The first hosts coming into an empty list.
#[derive(Clone, Copy)]
struct Arrival {
    started: Instant,
    /// The host's row was there as a draft: only its icon is new.
    is_from_draft: bool,
}

/// How long one row takes to come, and how much later the next one starts.
const ROW_ARRIVES: f32 = 0.4;
const NEXT_ROW_AFTER: f32 = 0.06;
/// From this row on they all come together, so a long import is not a wait.
const LAST_ROW_ALONE: usize = 10;
const EMPTY_PAGE_LEAVES: f32 = 0.25;
/// How far to the right a row comes from.
const ROW_SHIFT: f32 = 20.;

impl Arrival {
    fn elapsed(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }

    fn is_over(&self) -> bool {
        self.elapsed() > row_start(LAST_ROW_ALONE) + ROW_ARRIVES
    }
}

fn row_start(ix: usize) -> f32 {
    EMPTY_PAGE_LEAVES / 2. + ix.min(LAST_ROW_ALONE) as f32 * NEXT_ROW_AFTER
}

/// How much of the row `ix` is there, `elapsed` seconds after the first hosts came.
fn row_presence(ix: usize, elapsed: f32) -> f32 {
    let start = row_start(ix);
    motion::part(elapsed, start, start + ROW_ARRIVES)
}

pub struct ServersView {
    focus_handle: FocusHandle,
    vault_state: Entity<VaultState>,
    /// Picked with the keys or Cmd/Shift+click. The last one is where the
    /// arrow keys move from.
    selected: Vec<Uuid>,
    list_scroll: VirtualListScrollHandle,
    tab_scroll: ScrollHandle,
    /// The scope and the width the filter tabs last scrolled to the picked one for.
    tabs_shown_for: Option<(HostScope, Pixels)>,
    /// The next draw scrolls the list to this host if it is not in full view.
    host_to_show: Option<Uuid>,
    /// Which menu of the selection bar is open, by its id.
    open_selection_menu: Option<&'static str>,
    /// The group whose heading was right-clicked, and where.
    group_menu_at: Option<(Uuid, Point<Pixels>)>,
    search_input: Entity<InputState>,
    /// The menu beside "New host" of the cards.
    is_add_menu_open: bool,
    /// See `menu_dismissed_at`.
    add_menu_dismissed_at: Option<Instant>,
    search: String,
    /// The toolbar shows the search field instead of its button.
    is_search_open: bool,
    /// The host form, in the right pane while it is open.
    form: Option<Entity<ServerFormView>>,
    /// Which row's "more" menu is open (at most one).
    open_menu_for: Option<Uuid>,
    /// Where that row was right-clicked; `None` opens the menu at its button.
    row_menu_at: Option<Point<Pixels>>,
    /// Guards the capture-phase dismiss vs. bubble-phase toggle race. See the
    /// matching field in `Sidebar` and the trigger handler below.
    menu_dismissed_at: Option<(Uuid, Instant)>,
    is_inspector_menu_open: bool,
    connected_ids: std::collections::HashSet<String>,
    /// Of the hosts that have one, as of the last draw.
    host_colors: std::collections::HashMap<Uuid, u8>,
    scope: HostScope,
    /// Show only hosts carrying all of these tags (filter bar).
    tag_filter: std::collections::HashSet<String>,
    /// Hosts found in `~/.ssh/config`, counted once when the view is created.
    /// The empty state offers to import them; 0 until the scan finishes.
    ssh_config_host_count: usize,
    /// The sync button was pressed and its round still runs. Rounds that
    /// start on their own do not spin it: a short twitch every couple of
    /// minutes looks like a glitch.
    is_refreshing: bool,
    /// How many cards are side by side. 1 for a list of rows.
    card_columns: usize,
    last_drawn: LastDrawn,
    arrival: Option<Arrival>,
}

impl EventEmitter<ServersViewEvent> for ServersView {}

impl Focusable for ServersView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ServersView {
    pub fn new(
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| {
            let mut shown = search_hint(cx);
            cx.observe_global_in::<Preferences>(
                window,
                move |input: &mut InputState, window, cx| {
                    if shown != search_hint(cx) {
                        shown = search_hint(cx);
                        input.set_placeholder(shown, window, cx);
                    }
                },
            )
            .detach();
            InputState::new(window, cx).placeholder(shown)
        });

        cx.subscribe(
            &search_input,
            |this, input_entity, event: &gpui_component::input::InputEvent, cx| {
                match event {
                    gpui_component::input::InputEvent::Change => {
                        this.search = input_entity.read(cx).value().to_string();
                        cx.notify();
                    }
                    gpui_component::input::InputEvent::PressEnter { .. } => this.open_typed(cx),
                    // An empty field folds back into its button.
                    gpui_component::input::InputEvent::Blur if this.search.is_empty() => {
                        this.is_search_open = false;
                        cx.notify();
                    }
                    _ => {}
                }
            },
        )
        .detach();

        cx.observe(&vault_state, |_, _, cx| cx.notify()).detach();
        // The title row shows the sidebar button, the update mark and the inspector.
        cx.observe_global::<Preferences>(|_, cx| cx.notify())
            .detach();
        cx.observe_global::<TermiusOnDisk>(|_, cx| cx.notify())
            .detach();
        cx.observe(&UpdateService::global(cx), |_, _, cx| cx.notify())
            .detach();
        cx.observe(&SyncService::global(cx), |this, service, cx| {
            if !service.read(cx).is_syncing {
                this.is_refreshing = false;
            }
            cx.notify();
        })
        .detach();

        // The scan reads the config and every file it includes.
        cx.spawn(async move |this, cx| {
            let count = cx
                .background_executor()
                .spawn(async { crate::import::scan_ssh_config().len() })
                .await;
            tracing::debug!(count, "counted ssh config hosts for the empty state");
            this.update(cx, |this, cx| {
                this.ssh_config_host_count = count;
                cx.notify();
            })
            .ok();
        })
        .detach();

        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            vault_state,
            selected: Vec::new(),
            list_scroll: VirtualListScrollHandle::new(),
            tab_scroll: ScrollHandle::new(),
            tabs_shown_for: None,
            host_to_show: None,
            open_selection_menu: None,
            group_menu_at: None,
            search_input,
            is_add_menu_open: false,
            add_menu_dismissed_at: None,
            search: String::new(),
            is_search_open: false,
            form: None,
            open_menu_for: None,
            row_menu_at: None,
            menu_dismissed_at: None,
            is_inspector_menu_open: false,
            connected_ids: std::collections::HashSet::new(),
            host_colors: std::collections::HashMap::new(),
            scope: HostScope::All,
            tag_filter: std::collections::HashSet::new(),
            ssh_config_host_count: 0,
            is_refreshing: false,
            card_columns: 1,
            last_drawn: LastDrawn::Other,
            arrival: None,
        }
    }

    pub fn set_connected_ids(
        &mut self,
        ids: std::collections::HashSet<String>,
        cx: &mut Context<Self>,
    ) {
        if self.connected_ids != ids {
            self.connected_ids = ids;
            cx.notify();
        }
    }

    /// Show the host form in the right pane, in place of the inspector.
    pub fn show_form(&mut self, form: Entity<ServerFormView>, cx: &mut Context<Self>) {
        // The draft row of a new host is the one selected while it is typed.
        if !form.read(cx).is_edit() {
            self.selected.clear();
        }
        self.close_menus();
        self.form = Some(form);
        cx.notify();
    }

    pub fn close_form(&mut self, cx: &mut Context<Self>) {
        if self.form.take().is_some() {
            cx.notify();
        }
    }

    pub fn form(&self) -> Option<Entity<ServerFormView>> {
        self.form.clone()
    }

    pub fn is_form_open(&self) -> bool {
        self.form.is_some()
    }

    pub fn has_unsaved_form(&self, cx: &App) -> bool {
        self.form
            .as_ref()
            .is_some_and(|form| form.read(cx).has_changes(cx))
    }

    /// Select a host just saved. Filters that would hide it are dropped.
    pub fn select_host(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if !self.host_order(cx).contains(&id) {
            self.search.clear();
            self.search_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.is_search_open = false;
            self.tag_filter.clear();
            self.pick_scope(HostScope::All, cx);
        }
        self.selected = vec![id];
        self.host_to_show = Some(id);
        cx.notify();
    }

    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_search_open = true;
        self.search_input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// The address in the search field, if it reads as one.
    fn typed_address(&self, cx: &App) -> Option<ConnectRow> {
        let target = parse_ssh_target(&self.search)?;
        connect_row_for(target, &self.all_entries(cx), local_user_name())
    }

    /// Enter in the search field. An address typed in full goes before a host that
    /// only looks like it; a bare name is an address only when no host has it.
    fn open_typed(&mut self, cx: &mut Context<Self>) {
        let has_matches = !self.visible_entries(self.all_entries(cx)).is_empty();
        let typed = self.typed_address(cx);
        match typed.filter(|row| !row.is_user_guessed || !has_matches) {
            Some(row) if Preferences::is_host_cards(cx) => {
                cx.emit(ServersViewEvent::QuickConnect(row.target))
            }
            _ => self.open_first_match(cx),
        }
    }

    fn open_first_match(&mut self, cx: &mut Context<Self>) {
        if self.search.trim().is_empty() {
            return;
        }
        let first = self
            .visible_entries(self.all_entries(cx))
            .into_iter()
            .next();
        if let Some(entry) = first {
            cx.emit(ServersViewEvent::OpenServer(entry));
        }
    }

    /// Escape in the search field: clear the query, then go back to the list.
    fn leave_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_empty() {
            window.focus(&self.focus_handle, cx);
            return;
        }
        self.search.clear();
        self.search_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    pub fn set_scope(&mut self, scope: HostScope, cx: &mut Context<Self>) {
        if self.scope != scope {
            self.scope = scope;
            cx.notify();
        }
    }

    /// Every host again, whatever group or tags were picked.
    pub(crate) fn show_all(&mut self, cx: &mut Context<Self>) {
        self.tag_filter.clear();
        self.pick_scope(HostScope::All, cx);
        cx.notify();
    }

    /// The sidebar follows.
    pub(crate) fn pick_scope(&mut self, scope: HostScope, cx: &mut Context<Self>) {
        self.set_scope(scope.clone(), cx);
        cx.emit(ServersViewEvent::ScopeChanged(scope));
    }

    fn is_connected(&self, id: Uuid) -> bool {
        self.connected_ids.contains(&id.to_string())
    }

    fn close_menus(&mut self) {
        self.open_menu_for = None;
        self.row_menu_at = None;
        self.is_inspector_menu_open = false;
        self.open_selection_menu = None;
        self.group_menu_at = None;
    }

    pub fn deselect(&mut self, hosts: &[Uuid], cx: &mut Context<Self>) {
        self.selected.retain(|id| !hosts.contains(id));
        cx.notify();
    }

    pub fn scope(&self) -> &HostScope {
        &self.scope
    }

    fn copy_ssh_command(&self, id: Uuid, cx: &mut Context<Self>) {
        copy_ssh_command(&self.vault_state, id, cx);
    }

    fn all_entries(&self, cx: &App) -> Vec<ServerEntrySummary> {
        let mut entries = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_entries().ok())
            .unwrap_or_default();
        entries.retain(|e| !crate::ui::hidden_hosts::is_hidden(e.id, cx));
        entries
    }

    /// The hosts the filters and the search leave, in the order they show:
    /// folders by name, then the ungrouped ones, each sorted by host name.
    fn visible_entries(&self, entries: Vec<ServerEntrySummary>) -> Vec<ServerEntrySummary> {
        let search = self.search.trim().to_lowercase();
        let mut visible: Vec<ServerEntrySummary> = entries
            .into_iter()
            .filter(|e| match &self.scope {
                HostScope::All => true,
                HostScope::Group(group) => e.group_name.as_deref() == Some(group.as_str()),
            })
            .filter(|e| self.tag_filter.iter().all(|t| e.tag_names.contains(t)))
            .filter(|e| crate::ui::command_palette::host_matches(e, &search))
            .collect();
        visible.sort_by_cached_key(|e| {
            (
                e.group_name.is_none(),
                e.group_name.clone(),
                natural_key(&host_name(e)),
            )
        });
        visible
    }

    fn host_order(&self, cx: &App) -> Vec<Uuid> {
        self.visible_entries(self.all_entries(cx))
            .iter()
            .map(|e| e.id)
            .collect()
    }

    /// The row's own host, or every picked one when the row is among them.
    fn hosts_for_row(&self, id: Uuid) -> Vec<Uuid> {
        if self.selected.contains(&id) {
            self.selected.clone()
        } else {
            vec![id]
        }
    }

    fn row_clicked(
        &mut self,
        entry: &ServerEntrySummary,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.modifiers();
        if event.click_count() >= 2 && !modifiers.modified() {
            self.selected = vec![entry.id];
            cx.emit(ServersViewEvent::OpenServer(entry.clone()));
            cx.notify();
            return;
        }
        if modifiers.secondary() {
            if !self.selected.contains(&entry.id) {
                self.selected.push(entry.id);
            } else {
                self.selected.retain(|id| *id != entry.id);
            }
        } else if modifiers.shift {
            let anchor = self.selected.first().copied().unwrap_or(entry.id);
            let mut range = host_range(&self.host_order(cx), anchor, entry.id);
            // The anchor stays first, the clicked host last, for the arrow keys.
            range.retain(|id| *id != anchor && *id != entry.id);
            self.selected = std::iter::once(anchor)
                .chain(range)
                .chain((anchor != entry.id).then_some(entry.id))
                .collect();
        } else {
            self.selected = vec![entry.id];
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let search = self.search_input.read(cx).focus_handle(cx);
        // Down from the search field goes on into the list.
        if search.is_focused(window) {
            if keystroke.key == "down" && !keystroke.modifiers.modified() {
                window.focus(&self.focus_handle, cx);
                self.host_to_show = self.host_order(cx).first().copied();
                self.selected = self.host_to_show.into_iter().collect();
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        if !self.focus_handle.is_focused(window) || keystroke.modifiers.modified() {
            return;
        }
        let order = self.host_order(cx);
        keep_visible(&mut self.selected, &order);
        match keystroke.key.as_str() {
            key @ ("up" | "down" | "left" | "right") => {
                let columns = self.card_columns as isize;
                let step = match key {
                    "up" => -columns,
                    "down" => columns,
                    // Beside a row there is nothing.
                    _ if !Preferences::is_host_cards(cx) => return,
                    "left" => -1,
                    _ => 1,
                };
                self.host_to_show = step_host(&order, self.selected.last().copied(), step);
                self.selected = self.host_to_show.into_iter().collect();
            }
            "enter" => {
                let Some(id) = self.selected.last().copied() else {
                    return;
                };
                let entry = self.all_entries(cx).into_iter().find(|e| e.id == id);
                if let Some(entry) = entry {
                    cx.emit(ServersViewEvent::OpenServer(entry));
                }
            }
            "escape" => self.selected.clear(),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Tab came to the list: the keys need a host to act on, and one that shows it.
    fn on_key_up(&mut self, event: &gpui::KeyUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "tab"
            && self.focus_handle.is_focused(window)
            && self.selected.is_empty()
        {
            self.host_to_show = self.host_order(cx).first().copied();
            self.selected = self.host_to_show.into_iter().collect();
            cx.notify();
        }
    }

    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        // The filters may have changed since the last render.
        let visible = self.host_order(cx);
        keep_visible(&mut self.selected, &visible);
        if self.selected.is_empty() {
            return;
        }
        let hosts = std::mem::take(&mut self.selected);
        cx.emit(ServersViewEvent::DeleteServersRequested(hosts));
        cx.notify();
    }

    /// What the group and tag menus do for `hosts`.
    fn label_picker(
        hosts: Vec<Uuid>,
        cx: &mut Context<Self>,
    ) -> impl Fn(LabelChange) -> PickHandler + Clone {
        let this = cx.weak_entity();
        move |change| {
            let (this, hosts) = (this.clone(), hosts.clone());
            Box::new(move |_, _, cx| {
                let (hosts, change) = (hosts.clone(), change.clone());
                this.update(cx, |this, cx| {
                    this.close_menus();
                    // A name dialog can still be cancelled.
                    if !matches!(change, LabelChange::NewGroup | LabelChange::NewTag) {
                        this.selected.clear();
                    }
                    cx.emit(ServersViewEvent::ChangeLabels { hosts, change });
                    cx.notify();
                })
                .ok();
            })
        }
    }

    /// Shown while more than one host is picked.
    fn selection_bar(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.selected.len() < 2 {
            return None;
        }
        let button = |id: &'static str, label: SharedString| {
            h_flex()
                .id(id)
                .tab_button()
                .h(rems_from_px(24.))
                .px(rems_from_px(9.))
                .items_center()
                .rounded(rems_from_px(6.))
                .border_1()
                .border_color(flint_theme::border())
                .bg(flint_theme::field())
                .text_size(rems_from_px(13.))
                .cursor_pointer()
                .hover(|s| s.bg(flint_theme::element_hover()))
                .child(label)
        };
        let pick = Self::label_picker(self.selected.clone(), cx);
        let menus = [
            host_labels::group_menu("selection-move", &self.vault_state, cx, pick.clone()),
            host_labels::tag_menu("selection-tag", &self.vault_state, cx, pick),
        ];
        let menus = ["selection-move", "selection-tag"]
            .into_iter()
            .zip(menus)
            .map(|(id, menu)| {
                let is_open = self.open_selection_menu == Some(id);
                let trigger = button(id, menu.label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.open_selection_menu = (!is_open).then_some(id);
                            cx.notify();
                        }),
                    )
                    .on_key_press(cx.listener(move |this, _, _, cx| {
                        this.open_selection_menu = Some(id);
                        cx.notify();
                    }));
                PopoverMenu::new((id, 0usize), is_open, trigger)
                    .anchor(Anchor::TopLeft)
                    .items(menu.submenu)
                    .on_dismiss(cx.listener(|this, _, _, cx| {
                        this.open_selection_menu = None;
                        cx.notify();
                    }))
            })
            .collect::<Vec<_>>();
        let bar = h_flex()
            .w_full()
            .px(rems_from_px(20.))
            .pb(rems_from_px(6.))
            .gap(rems_from_px(6.))
            .items_center()
            .child(
                div()
                    .text_size(rems_from_px(13.))
                    .text_color(flint_theme::muted_gray())
                    .child(trf!("{count} selected", count = self.selected.len())),
            )
            .children(menus)
            .child(
                button("selection-delete", tr("Delete").into())
                    .text_color(cx.theme().danger)
                    .on_click(cx.listener(|this, _, _, cx| this.delete_selected(cx))),
            )
            .child(
                button("selection-clear", tr("Clear").into()).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.selected.clear();
                        cx.notify();
                    },
                )),
            );
        Some(bar.into_any_element())
    }

    /// The "more" trigger and dropdown of a host row, or of the inspector
    /// when `in_inspector`. Same anchored [`PopoverMenu`] as the sidebar's.
    fn row_more_menu(
        &self,
        ix: usize,
        id: Uuid,
        in_inspector: bool,
        cx: &mut Context<Self>,
    ) -> PopoverMenu {
        let is_menu_open = if in_inspector {
            self.is_inspector_menu_open
        } else {
            self.open_menu_for == Some(id)
        };
        let theme = cx.theme();
        let fg = theme.foreground;
        let text_dim = flint_theme::text_dim();
        let bg_element_hover = theme.list_hover;
        let bg_element_active = theme.list_active;
        let border_focused = flint_theme::border_focused();
        let is_pinned = Preferences::is_pinned(id, cx);

        let trigger_id: ElementId = if in_inspector {
            "inspector-more-btn".into()
        } else {
            ("server-row-more-btn", ix).into()
        };
        let trigger = div()
            .id(trigger_id)
            .size(rems_from_px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems_from_px(6.))
            .border_1()
            .border_color(gpui::transparent_black())
            .text_color(if is_menu_open { fg } else { text_dim })
            .when(is_menu_open, |el| {
                el.bg(bg_element_active).border_color(border_focused)
            })
            .when(!is_menu_open, |el| {
                el.hover(|s| s.bg(bg_element_hover).text_color(fg))
                    .active(|s| s.bg(bg_element_active).text_color(fg))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let toggled_off = this.menu_dismissed_at.take().is_some_and(|(eid, at)| {
                        eid == id && at.elapsed() < Duration::from_millis(200)
                    });
                    let was_open = toggled_off
                        || if in_inspector {
                            this.is_inspector_menu_open
                        } else {
                            this.open_menu_for == Some(id)
                        };
                    this.close_menus();
                    if !was_open && in_inspector {
                        this.is_inspector_menu_open = true;
                    } else if !was_open {
                        this.open_menu_for = Some(id);
                    }
                    cx.notify();
                }),
            )
            // A row's own is only for the mouse: the list is one tab stop.
            .when(in_inspector, |el| {
                el.tab_button().on_key_press(cx.listener(|this, _, _, cx| {
                    this.is_inspector_menu_open = true;
                    cx.notify();
                }))
            })
            .child(Icon::new(IconName::Ellipsis).size(rems_from_px(14.)));

        let menu_id: ElementId = if in_inspector {
            "inspector-more".into()
        } else {
            ("server-row-more", ix).into()
        };
        let menu = PopoverMenu::new(menu_id, is_menu_open, trigger)
            .anchor(Anchor::TopRight)
            .position(self.row_menu_at.filter(|_| !in_inspector));
        // The items read the vault, too slow for every row in view.
        if !is_menu_open {
            return menu;
        }

        let sharing_items: Vec<ContextMenuItem> =
            host_sharing::menu_choices(&self.vault_state, id, cx)
                .into_iter()
                .enumerate()
                .map(|(choice_ix, (label, target))| {
                    ContextMenuItem::new(
                        ("row-menu-share", choice_ix),
                        label,
                        cx.listener(move |this, _, window, cx| {
                            this.close_menus();
                            host_sharing::set_shared(&this.vault_state, id, target, window, cx);
                            cx.notify();
                        }),
                    )
                })
                .collect();

        let export_key =
            host_sharing::export_key_item("row-menu-export-key", &self.vault_state, cx, |key| {
                Box::new(cx.listener(move |this, _, _, cx| {
                    this.close_menus();
                    cx.emit(ServersViewEvent::ExportKeyRequested { host: id, key });
                    cx.notify();
                }))
            });

        let pick = Self::label_picker(self.hosts_for_row(id), cx);
        let move_to_group =
            host_labels::group_menu("row-menu-move", &self.vault_state, cx, pick.clone());
        let add_tag = host_labels::tag_menu("row-menu-tag", &self.vault_state, cx, pick);
        let delete_hosts = self.hosts_for_row(id);

        let open_items = vec![
            ContextMenuItem::new(
                "row-menu-new-tab",
                tr("Connect in new tab"),
                cx.listener(move |this, _, _, cx| {
                    this.close_menus();
                    cx.emit(ServersViewEvent::ConnectInNewTab(id));
                    cx.notify();
                }),
            ),
            ContextMenuItem::new(
                "row-menu-split",
                tr("Open in split"),
                cx.listener(move |this, _, _, cx| {
                    this.close_menus();
                    cx.emit(ServersViewEvent::OpenInSplit(id));
                    cx.notify();
                }),
            ),
        ];
        let edit_items = vec![
            ContextMenuItem::new(
                "row-menu-edit",
                tr("Edit"),
                cx.listener(move |this, _, _, cx| {
                    this.close_menus();
                    cx.emit(ServersViewEvent::EditServerRequested(id));
                    cx.notify();
                }),
            ),
            ContextMenuItem::new(
                "row-menu-pin",
                if is_pinned { tr("Unpin") } else { tr("Pin") },
                cx.listener(move |this, _, _, cx| {
                    this.close_menus();
                    Preferences::set_pinned(id, !is_pinned, cx);
                    cx.notify();
                }),
            ),
            ContextMenuItem::new(
                "row-menu-duplicate",
                tr("Duplicate"),
                cx.listener(move |this, _, _, cx| {
                    this.close_menus();
                    cx.emit(ServersViewEvent::DuplicateServerRequested(id));
                    cx.notify();
                }),
            ),
            ContextMenuItem::new(
                "row-menu-copy-ssh",
                tr("Copy SSH command"),
                cx.listener(move |this, _, _, cx| {
                    this.close_menus();
                    this.copy_ssh_command(id, cx);
                    cx.notify();
                }),
            ),
        ];
        let delete_item = ContextMenuItem::new(
            "row-menu-delete",
            if delete_hosts.len() > 1 {
                tr("Delete selected")
            } else {
                tr("Delete")
            },
            cx.listener(move |this, _, _, cx| {
                this.close_menus();
                this.selected.clear();
                cx.emit(ServersViewEvent::DeleteServersRequested(
                    delete_hosts.clone(),
                ));
                cx.notify();
            }),
        )
        .bound_shortcut(keymap::label("hosts.delete", cx))
        .danger();
        menu.groups([
            open_items,
            edit_items,
            vec![move_to_group, add_tag],
            export_key.into_iter().chain(sharing_items).collect(),
            vec![delete_item],
        ])
        .on_dismiss(cx.listener(move |this, _, _, cx| {
            this.menu_dismissed_at = Some((id, Instant::now()));
            this.close_menus();
            cx.notify();
        }))
    }

    fn is_signed_in(&self, cx: &App) -> bool {
        self.vault_state
            .read(cx)
            .manager()
            .and_then(|vault| vault.sync_state())
            .is_some_and(|state| state.session_token.is_some())
    }

    fn is_loading_hosts(&self, cx: &App) -> bool {
        self.is_signed_in(cx) && SyncService::global(cx).read(cx).is_first_sync_running()
    }

    /// Only with a sync account.
    fn render_sync_button(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.is_signed_in(cx) {
            return None;
        }
        let service = SyncService::global(cx).read(cx);
        let is_spinning = self.is_refreshing && service.is_syncing;
        let tooltip: gpui::SharedString = match &service.sync_error {
            _ if is_spinning => tr("Syncing…").into(),
            Some(error) => trf!("Last sync failed: {error}", error = tr_error(error)).into(),
            None => tr("Sync now").into(),
        };
        let icon = Icon::empty().path("icons/rotate-cw.svg");
        let icon = if is_spinning {
            Spinner::new()
                .icon(icon)
                .with_size(scaled_px(px(14.), cx))
                .color(cx.theme().foreground)
                .into_any_element()
        } else {
            let color = if service.sync_error.is_some() {
                cx.theme().danger
            } else {
                cx.theme().foreground
            };
            icon.size(rems_from_px(14.))
                .text_color(color)
                .into_any_element()
        };
        let button = h_flex()
            .id("sync-hosts")
            .size(rems_from_px(24.))
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(rems_from_px(5.))
            .when(!is_spinning, |el| {
                el.cursor_pointer()
                    .tab_button()
                    .hover(|s| s.bg(flint_theme::element_hover()))
                    .active(|s| s.bg(flint_theme::element_active()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let service = SyncService::global(cx);
                        service.update(cx, |service, cx| service.refresh_all(cx));
                        this.is_refreshing = service.read(cx).is_syncing;
                        cx.notify();
                    }))
            })
            .tooltip(controls::long_tooltip(tooltip))
            .child(icon);
        Some(button.into_any_element())
    }

    /// Renames the folder; opens where its name was right-clicked.
    fn group_menu(&self, group: Option<Uuid>, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let (id, position) = self.group_menu_at.filter(|(id, _)| Some(*id) == group)?;
        Some(ContextMenu::new(
            "group-menu",
            position,
            Anchor::TopLeft,
            cx.listener(|this, _, _, cx| {
                this.group_menu_at = None;
                cx.notify();
            }),
            vec![ContextMenuItem::new(
                "group-menu-rename",
                tr("Rename group\u{2026}"),
                cx.listener(move |this, _, _, cx| {
                    this.close_menus();
                    cx.emit(ServersViewEvent::RenameGroupRequested(id));
                    cx.notify();
                }),
            )],
        ))
    }

    fn with_group_menu(
        &self,
        el: Stateful<Div>,
        group: Option<Uuid>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let Some(id) = group else { return el };
        el.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.close_menus();
                this.group_menu_at = Some((id, event.position));
                cx.notify();
            }),
        )
        .children(self.group_menu(group, cx))
    }

    /// The band over the hosts of a folder: name + count, quiet and small.
    /// Hosts dropped on it move into the folder; `group` is `None` for the
    /// ungrouped ones.
    fn group_header(
        &self,
        name: &str,
        group: Option<Uuid>,
        count: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        h_flex()
            .id(SharedString::from(format!("group-header-{name}")))
            .w_full()
            .h(rems_from_px(HEADER_HEIGHT))
            .px(rems_from_px(ROW_INSET))
            .gap(rems_from_px(6.))
            .items_center()
            .rounded(rems_from_px(flint_theme::row_radius()))
            .drag_over::<DraggedHosts>(|style, _, _, cx| style.bg(cx.theme().drop_target))
            .on_drop(cx.listener(move |this, dragged: &DraggedHosts, _, cx| {
                this.selected.clear();
                cx.emit(ServersViewEvent::ChangeLabels {
                    hosts: dragged.0.clone(),
                    change: LabelChange::Group(group),
                });
            }))
            .map(|el| self.with_group_menu(el, group, cx))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(rems_from_px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(flint_theme::muted_gray())
                    .child(name.to_string()),
            )
            // A folder only the draft row is in has no hosts to count yet.
            .when(count > 0, |el| {
                el.child(
                    div()
                        .flex_none()
                        .text_size(rems_from_px(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(flint_theme::text_dim())
                        .child(count.to_string()),
                )
            })
            .into_any_element()
    }

    fn list_row(&self, row: &ListRow, now: i64, cx: &mut Context<Self>) -> Div {
        // The padding is on the row, so the plates keep off the pane's edges.
        let line = div().w_full().px(rems_from_px(8.));
        match row {
            ListRow::Space(_) => line,
            ListRow::Header {
                name,
                group,
                count,
                first_ix,
                space_above,
            } => {
                let header = self.group_header(name, *group, *count, cx);
                line.pt(rems_from_px(*space_above))
                    .child(self.arriving_header(*first_ix, header))
            }
            ListRow::Draft(draft) => line.child(draft_row(draft, cx)),
            ListRow::DraftCard(draft) => line.child(self.draft_card(draft, cx)),
            ListRow::Host { ix, entry } => line.child(self.server_row(*ix, entry, now, cx)),
            ListRow::Title { text, space_above } => line
                .pt(rems_from_px(*space_above))
                .child(self.section_title(text)),
            ListRow::GroupCards(groups) => line.child(self.group_cards(groups, cx)),
            ListRow::HostCards { first_ix, hosts } => {
                line.child(self.host_cards(*first_ix, hosts, cx))
            }
            ListRow::Outside(text) => line.pt(rems_from_px(SPACE_ABOVE_OUTSIDE)).child(
                self.outside_line(text.clone(), cx)
                    .px(rems_from_px(ROW_INSET)),
            ),
        }
    }

    fn row_presence(&self, ix: usize) -> f32 {
        self.arrival
            .map_or(1., |arrival| row_presence(ix, arrival.elapsed()))
    }

    /// A folder's heading comes with its first host, the row `ix`.
    fn arriving_header(&self, ix: usize, header: gpui::AnyElement) -> gpui::AnyElement {
        let presence = self.row_presence(ix);
        if presence == 1. {
            return header;
        }
        div().opacity(presence).child(header).into_any_element()
    }

    /// Notes what the list draws now, and starts the first hosts' way in when they
    /// come right after the empty page.
    fn note_drawn(&mut self, now: LastDrawn, has_hosts: bool, cx: &App) {
        let before = std::mem::replace(&mut self.last_drawn, now);
        if now != LastDrawn::Other {
            self.arrival = None;
        } else if has_hosts && before != LastDrawn::Other && !cx.reduce_motion() {
            self.arrival = Some(Arrival {
                started: Instant::now(),
                is_from_draft: before == LastDrawn::DraftAlone,
            });
        }
    }

    /// The list while its first hosts come in, over the empty page that goes away.
    fn arriving_list(
        &mut self,
        list: gpui::AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(arrival) = self.arrival else {
            return list;
        };
        if arrival.is_over() {
            self.arrival = None;
            return list;
        }
        window.request_animation_frame();
        let page_left = 1. - motion::part(arrival.elapsed(), 0., EMPTY_PAGE_LEAVES);
        let layer = || div().absolute().inset_0().flex().flex_col();
        let page = (!arrival.is_from_draft && page_left > 0.)
            .then(|| layer().opacity(page_left).child(self.empty_list(cx)));
        v_flex()
            .relative()
            .flex_1()
            .min_h_0()
            .children(page)
            // Its buttons are not for clicks any more.
            .child(layer().occlude().child(list))
            .into_any_element()
    }

    /// What a host's row and its card share: the fill, the clicks, the drag
    /// and the colour mark. `fill` is that of a host not picked.
    fn host_frame(
        &self,
        ix: usize,
        entry: &ServerEntrySummary,
        is_card: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = entry.id;
        let dragged = DraggedHosts(self.hosts_for_row(id));
        let drag_label: SharedString = match dragged.0.len() {
            1 => host_name(entry).into(),
            count => trn!(count, "{count} host", "{count} hosts").into(),
        };
        let is_selected = self.selected.contains(&id);
        let (hover_fill, hover_edge) = match (is_selected, is_card) {
            (true, true) => (
                flint_theme::card_selected_hover().into(),
                flint_theme::accent(),
            ),
            (true, false) => (
                flint_theme::row_selected_hover().into(),
                flint_theme::accent(),
            ),
            (false, true) => (
                flint_theme::card_fill_hover(),
                flint_theme::border_focused(),
            ),
            (false, false) => (flint_theme::row_hover().into(), flint_theme::border()),
        };
        let fill = match is_selected {
            true if is_card => Some(flint_theme::card_selected().into()),
            true => Some(flint_theme::row_selected().into()),
            false => (self.open_menu_for == Some(id)).then_some(hover_fill),
        };
        let entry = entry.clone();
        h_flex()
            .id(("srow", ix))
            .group(row_group(ix))
            .relative()
            .w_full()
            .items_center()
            .cursor_pointer()
            .when(is_card, crate::ui::raise)
            .when(is_card && is_selected, |card| {
                card.border_color(flint_theme::accent())
            })
            .when_some(fill, |row, fill: gpui::Background| row.bg(fill))
            .hover(move |s| s.bg(hover_fill).border_color(hover_edge))
            .on_drag(dragged, move |_, _, _, cx| {
                cx.new(|_| DraggedHostsPreview(drag_label.clone()))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.close_menus();
                    this.open_menu_for = Some(id);
                    this.row_menu_at = Some(event.position);
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.row_clicked(&entry, event, window, cx);
            }))
            .children(
                self.host_colors
                    .get(&id)
                    .and_then(|index| flint_theme::host_color(*index))
                    .map(crate::ui::host_color::row_mark),
            )
    }

    /// The buttons that show at the end of a hovered host.
    fn row_actions(&self, ix: usize, entry: &ServerEntrySummary, cx: &mut Context<Self>) -> Div {
        let id = entry.id;
        let open_entry = entry.clone();
        h_flex()
            .absolute()
            .right(rems_from_px(-4.))
            .gap(px(2.))
            .items_center()
            .when(self.open_menu_for != Some(id), |el| {
                el.invisible().group_hover(row_group(ix), |s| s.visible())
            })
            .child(
                row_action(("row-open", ix), "icons/terminal.svg", tr("Open terminal")).on_click(
                    cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(ServersViewEvent::OpenServer(open_entry.clone()));
                    }),
                ),
            )
            .child(
                row_action(("row-files", ix), "icons/folder.svg", tr("Open files")).on_click(
                    cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(ServersViewEvent::OpenFiles(id));
                    }),
                ),
            )
            .child(self.row_more_menu(ix, id, false, cx))
    }

    /// One host: its system's mark with a dot while connected, the name, the
    /// address, the tags and when it was last opened. The row's actions take
    /// the place of the time while it is hovered.
    fn server_row(
        &self,
        ix: usize,
        entry: &ServerEntrySummary,
        now: i64,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let id = entry.id;
        let is_menu_open = self.open_menu_for == Some(id);
        let is_connected = self.is_connected(id);
        let last_opened = entry
            .last_opened_at
            .map(|at| crate::ui::sidebar::relative_time(at, now))
            .unwrap_or_default();
        let presence = self.row_presence(ix);
        let is_sliding = presence < 1. && self.arrival.is_some_and(|a| !a.is_from_draft);

        self.host_frame(ix, entry, false, cx)
            .when(is_sliding, |row| {
                row.left(rems_from_px(ROW_SHIFT * (1. - presence)))
                    .opacity(presence)
            })
            .h(rems_from_px(flint_theme::row_height()))
            .px(rems_from_px(ROW_INSET))
            .gap(rems_from_px(12.))
            .rounded(rems_from_px(flint_theme::row_radius()))
            .child(
                div()
                    .id(("srow-icon", ix))
                    .flex_none()
                    // On a sliding row it fades with the row.
                    .when(presence < 1. && !is_sliding, |el| el.opacity(presence))
                    .when(is_connected, |el| {
                        el.tooltip(|window, cx| Tooltip::new(tr("Connected")).build(window, cx))
                    })
                    .child(if presence < 1. {
                        arriving_host_icon(entry.os.as_deref(), ROW_TILE, presence)
                            .into_any_element()
                    } else {
                        host_icon(
                            entry.os.as_deref(),
                            is_connected,
                            flint_theme::list_background(),
                            ROW_TILE,
                        )
                    }),
            )
            .child(row_name(ix, entry, self.selected.contains(&id), cx))
            .child(row_address(entry))
            .child(row_tags(&entry.tag_names))
            // The time and the actions share one slot, so nothing shifts.
            .child(
                div()
                    .relative()
                    .w(rems_from_px(END_WIDTH))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .items_center()
                    .child(
                        div()
                            .text_size(rems_from_px(12.))
                            .text_color(flint_theme::text_dim())
                            .whitespace_nowrap()
                            .when(is_menu_open, |el| el.invisible())
                            .group_hover(row_group(ix), |s| s.invisible())
                            .child(last_opened),
                    )
                    .child(self.row_actions(ix, entry, cx)),
            )
            .into_any_element()
    }
}

fn row_group(ix: usize) -> SharedString {
    format!("{SERVER_ROW_GROUP}-{ix}").into()
}

/// A pane's fill on the main column, with the hairline seam beside the sidebar.
pub(crate) fn list_backdrop(is_beside_sidebar: bool) -> Div {
    h_flex()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(div().flex_1().h_full().bg(flint_theme::list_background()))
        .when(is_beside_sidebar, |row| row.child(seam_line()))
}

fn card_radius() -> f32 {
    flint_theme::control_radius() + 2.
}

/// Between a page's fill and its content.
pub(crate) fn page_glow() -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(rems_from_px(260.))
        .bg(flint_theme::page_glow())
}

/// The inspector and the form step aside rather than squeeze the list below this.
const MIN_LIST_WIDTH: f32 = 360.;

/// The room beside the sidebar.
fn main_width(window: &Window, cx: &App) -> f32 {
    let window_width = f32::from(window.viewport_size().width) / f32::from(window.rem_size())
        * flint_theme::UI_REM_BASE;
    let sidebar_width = if Preferences::is_sidebar_shown(cx) {
        Preferences::sidebar_width(cx)
    } else {
        0.
    };
    window_width - sidebar_width
}

/// Whether a right pane `pane_width` wide fits beside a usable list.
fn has_room_for_pane(pane_width: f32, window: &Window, cx: &App) -> bool {
    main_width(window, cx) >= MIN_LIST_WIDTH + pane_width
}

/// `list` knows its size only once drawn, and what is drawn beside it depends on that.
fn redraw_when_scroll_area_changes(list: ScrollHandle) -> impl IntoElement {
    let drawn_for = (list.bounds().size, list.max_offset());
    canvas(
        move |_, window, _| {
            if (list.bounds().size, list.max_offset()) != drawn_for {
                window.on_next_frame(|window, _| window.refresh());
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
}

/// An imported host can have an empty label; its address stands in.
pub(crate) fn host_name(entry: &ServerEntrySummary) -> String {
    if entry.label.is_empty() {
        entry.host.clone()
    } else {
        entry.label.clone()
    }
}

/// Sorts names without case and by number: "web-2" before "web-10".
pub(crate) fn natural_key(name: &str) -> String {
    let mut key = String::new();
    let mut digits = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        push_padded(&mut key, &mut digits);
        key.push(c);
    }
    push_padded(&mut key, &mut digits);
    key
}

fn push_padded(key: &mut String, digits: &mut String) {
    if !digits.is_empty() {
        key.push_str(&format!("{digits:0>20}"));
        digits.clear();
    }
}

/// The hairline at a pane's left edge, as wide as the theme's borders.
pub(crate) fn seam_line() -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .h_full()
        .w(rems_from_px(flint_theme::border_width()))
        .bg(flint_theme::seam())
}

/// The name and the team mark.
fn row_name(ix: usize, entry: &ServerEntrySummary, is_selected: bool, cx: &App) -> Div {
    let weight = if is_selected {
        gpui::FontWeight::SEMIBOLD
    } else {
        gpui::FontWeight::MEDIUM
    };
    h_flex()
        .w(rems_from_px(NAME_WIDTH))
        .flex_grow(1.)
        .max_w(rems_from_px(MAX_NAME_WIDTH))
        // Names are short, addresses are not: the name gives way first.
        .flex_shrink(2.)
        .min_w(rems_from_px(72.))
        .gap(rems_from_px(8.))
        .items_center()
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(rems_from_px(13.))
                .font_weight(weight)
                .text_color(cx.theme().foreground)
                .child(host_name(entry)),
        )
        .children(entry.team_name.clone().map(|team| {
            div()
                .id(("srow-team", ix))
                .flex_none()
                .text_color(flint_theme::text_dim())
                .tooltip(move |window, cx| {
                    Tooltip::new(trf!("Shared with {team}", team = team)).build(window, cx)
                })
                .child(Icon::new(IconName::User).size(rems_from_px(11.)))
        }))
}

pub(crate) fn online_dot() -> Div {
    div()
        .flex_none()
        .size(rems_from_px(6.))
        .rounded_full()
        .bg(flint_theme::status_online())
}

fn row_address(entry: &ServerEntrySummary) -> Div {
    address_line(&entry.username, &entry.host, entry.port)
        .w(rems_from_px(ADDRESS_WIDTH))
        .flex_grow(3.)
        .max_w(rems_from_px(MAX_ADDRESS_WIDTH))
        .flex_shrink(1.)
}

/// `user@host:port` in regular-weight mono, the user and the port dimmer.
pub(crate) fn address_line(username: &str, host: &str, port: u16) -> Div {
    let text_dim = flint_theme::text_dim();
    let host = crate::ui::bracket_ipv6(host);
    // A long user name gives way first, so the host stays readable. Both can
    // shrink, so the port is never cut.
    let is_user_long = username.chars().count() > 8;
    h_flex()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .font_family(flint_theme::mono_font())
        .font_weight(gpui::FontWeight::NORMAL)
        .text_size(rems_from_px(12.))
        .text_color(flint_theme::muted_gray())
        .when(!username.is_empty(), |el| {
            el.child(
                div()
                    .min_w_0()
                    .flex_shrink(if is_user_long { 100. } else { 1. })
                    .truncate()
                    .text_color(text_dim)
                    .child(username.to_string()),
            )
            .child(div().flex_none().text_color(text_dim).child("@"))
        })
        .child(
            div()
                .min_w_0()
                .flex_shrink(if is_user_long { 1. } else { 100. })
                .truncate()
                .child(host),
        )
        .when(port != 22, |el| {
            el.child(
                div()
                    .flex_none()
                    .text_color(text_dim)
                    .child(format!(":{port}")),
            )
        })
}

/// The new host while the form is open: a dashed tile and what is typed so
/// far. Only shows; it cannot be dragged, opened or picked.
fn draft_row(draft: &ServerEntrySummary, cx: &App) -> gpui::AnyElement {
    let (name, color) = if draft.label.is_empty() {
        (tr("New host").to_string(), flint_theme::muted_gray())
    } else {
        (draft.label.clone(), cx.theme().foreground)
    };
    h_flex()
        .w_full()
        .h(rems_from_px(flint_theme::row_height()))
        .px(rems_from_px(ROW_INSET))
        .gap(rems_from_px(12.))
        .items_center()
        .rounded(rems_from_px(flint_theme::row_radius()))
        .bg(flint_theme::row_selected())
        .child(
            div()
                .flex_none()
                .size(rems_from_px(ROW_TILE))
                .rounded(rems_from_px(5.))
                .border(rems_from_px(flint_theme::border_width().max(1.)))
                .border_dashed()
                .border_color(flint_theme::text_placeholder()),
        )
        .child(
            div()
                .w(rems_from_px(NAME_WIDTH))
                .flex_shrink(1.)
                .min_w(rems_from_px(80.))
                .truncate()
                .text_size(rems_from_px(13.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(color)
                .child(name),
        )
        .when(!draft.host.is_empty(), |row| row.child(row_address(draft)))
        .into_any_element()
}

/// At the right end, before the time. A chip that does not fit wraps onto a
/// second line, which is cut off: never half a chip.
fn row_tags(tags: &[String]) -> Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .h(rems_from_px(18.))
        .flex_wrap()
        .content_start()
        .justify_end()
        .gap(rems_from_px(4.))
        .overflow_hidden()
        // The first line is never empty, so a chip too wide for it leaves it.
        .child(div().h_full())
        .children(tags.iter().map(|tag| tag_chip(tag)))
}

pub(crate) fn tag_chip(tag: &str) -> Div {
    div()
        .flex_none()
        .h(rems_from_px(18.))
        .px(rems_from_px(6.))
        .flex()
        .items_center()
        .rounded(rems_from_px(4.))
        .bg(flint_theme::element())
        .text_size(rems_from_px(11.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(flint_theme::muted_gray())
        .whitespace_nowrap()
        .child(tag.to_string())
}

/// One of the icons that show on a hovered row.
fn row_action(
    id: impl Into<ElementId>,
    icon: &'static str,
    tooltip: &'static str,
) -> Stateful<Div> {
    let text = flint_theme::text();
    div()
        .id(id)
        .w(rems_from_px(26.))
        .h(rems_from_px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px(flint_theme::row_radius()))
        .text_color(flint_theme::muted_gray())
        .hover(move |s| s.bg(flint_theme::element_hover()).text_color(text))
        .active(|s| s.bg(flint_theme::element_active()))
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
        .child(Icon::empty().path(icon).size(rems_from_px(14.)))
}

/// A square icon button with no fill until hovered.
pub(crate) fn quiet_icon_button(
    id: impl Into<ElementId>,
    icon: &'static str,
    tooltip: &'static str,
) -> Stateful<Div> {
    quiet_icon_button_with(id, Icon::empty().path(icon), tooltip)
}

fn quiet_icon_button_with(
    id: impl Into<ElementId>,
    icon: Icon,
    tooltip: &'static str,
) -> Stateful<Div> {
    let text = flint_theme::text();
    div()
        .id(id)
        .tab_button()
        .flex_none()
        .size(rems_from_px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px(flint_theme::row_radius()))
        .text_color(flint_theme::muted_gray())
        .cursor_pointer()
        .hover(move |s| s.bg(flint_theme::element_hover()).text_color(text))
        .active(|s| s.bg(flint_theme::element_active()))
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
        .child(icon.size(rems_from_px(15.)))
}

/// A small key cap inside a button or a field.
pub(crate) fn key_chip(keys: impl Into<SharedString>, fill: gpui::Hsla, text: gpui::Hsla) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .min_w(rems_from_px(18.))
        .h(rems_from_px(18.))
        .px(rems_from_px(5.))
        .rounded(rems_from_px(4.))
        .bg(fill)
        .text_size(rems_from_px(11.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(text)
        .child(keys.into())
}

impl ServersView {
    /// The list's title row, level with the traffic lights: "Hosts" or the group
    /// shown, its count, the filter tabs, and the list's own controls. `pane_width` is that of the
    /// pane on the right, which then has the window's buttons; 0 without one.
    #[allow(clippy::too_many_arguments)]
    fn toolbar(
        &self,
        host_count: usize,
        shown_count: usize,
        group: Option<Uuid>,
        all_groups: &[String],
        all_tags: &[String],
        pane_width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let fg = cx.theme().foreground;
        let text_dim = flint_theme::text_dim();
        let sync_button = self.render_sync_button(cx);
        let search_focused = self
            .search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let is_search_shown = self.is_search_open || search_focused || !self.search.is_empty();
        let search_button = (!is_search_shown).then(|| {
            quiet_icon_button_with(
                "search-hosts",
                Icon::new(IconName::Search),
                tr("Search hosts"),
            )
            .on_click(cx.listener(|this, _, window, cx| this.open_search(window, cx)))
        });
        let search_field = is_search_shown.then(|| {
            h_flex()
                .w(rems_from_px(180.))
                // Gives way before the tabs do.
                .flex_shrink(10.)
                .min_w(rems_from_px(100.))
                .h(rems_from_px(28.))
                .pl(rems_from_px(8.))
                .pr(rems_from_px(6.))
                .gap(rems_from_px(6.))
                .items_center()
                .rounded(rems_from_px(flint_theme::row_radius()))
                .bg(flint_theme::input_fill())
                .border(rems_from_px(flint_theme::border_width().max(1.)))
                .border_color(if search_focused {
                    flint_theme::accent()
                } else {
                    flint_theme::field_border()
                })
                .child(
                    Icon::new(IconName::Search)
                        .size(rems_from_px(13.))
                        .text_color(text_dim),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&self.search_input).appearance(false).px_0()),
                )
        });
        let has_leading = window_chrome::has_leading(cx);
        let leading = has_leading.then(|| {
            window_chrome::title_leading(
                window,
                cx,
                Box::new(cx.listener(|_, _, _, cx| cx.emit(ServersViewEvent::ToggleSidebar))),
                Some(Box::new(cx.listener(|_, _, _, cx| {
                    cx.emit(ServersViewEvent::OpenCommandPalette)
                }))),
            )
        });
        let update_mark = window_chrome::update_mark(
            cx,
            Box::new(cx.listener(|_, _, _, cx| cx.emit(ServersViewEvent::ShowUpdate))),
        )
        .filter(|_| !Preferences::is_tabs_on_top(cx));
        let has_pane = pane_width > 0.;
        // Without room for the pane the button would do nothing.
        let has_room = has_room_for_pane(flint_theme::inspector_width(), window, cx);
        let show_inspector = (!has_pane && has_room).then(|| {
            quiet_icon_button(
                "show-inspector",
                "icons/panel-right.svg",
                tr("Show details"),
            )
            .on_click(|_, _, cx| Preferences::update(cx, |prefs| prefs.is_inspector_shown = true))
        });
        let window_controls = window_chrome::row_controls(window, cx).filter(|_| !has_pane);

        let mut room = main_width(window, cx)
            - pane_width
            - window_chrome::taken_width(
                has_leading,
                update_mark.is_some(),
                window_controls.is_some(),
            );
        if is_search_shown {
            room -= 80.;
        }
        // The key goes first, then the name of the button.
        let has_label = room >= 400.;
        let new_host_chip = keymap::label("app.new_host", cx).filter(|_| room >= 600.);
        // One filled button on screen: the empty list, the form and the details each have
        // their own. Not by the selection, or a click on a host would repaint this one.
        let theme = cx.theme();
        let has_other_primary = host_count == 0 || self.form.is_some() || has_pane;
        let (fill, hover, active, ink) = if has_other_primary {
            (
                flint_theme::element(),
                flint_theme::element_hover(),
                flint_theme::element_active(),
                fg,
            )
        } else {
            (
                theme.button_primary,
                theme.button_primary_hover,
                theme.button_primary_active,
                theme.button_primary_foreground,
            )
        };
        let new_host_chip =
            new_host_chip.map(|keys| key_chip(keys, ink.opacity(0.08), ink.opacity(0.65)));

        h_flex()
            .flex_none()
            .w_full()
            .h(window_chrome::TITLE_BAR_HEIGHT)
            .pr(rems_from_px(12.))
            .gap(rems_from_px(8.))
            .items_center()
            .border_b(rems_from_px(flint_theme::border_width()))
            .border_color(flint_theme::border())
            .child(
                h_flex()
                    .h_full()
                    .flex_none()
                    .child(window_chrome::title_margin(leading))
                    .child(
                        window_chrome::drag_region("hosts-title-drag")
                            .flex_none()
                            .pr(rems_from_px(12.))
                            .flex()
                            .items_center()
                            .child(
                                h_flex()
                                    .gap(rems_from_px(6.))
                                    .items_baseline()
                                    .child(
                                        div()
                                            .text_size(rems_from_px(17.))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(fg)
                                            .child(tr("Hosts")),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            // As wide as the full count, so the tabs stay put.
                                            .min_w(rems_from_px(
                                                8. * host_count.to_string().len() as f32,
                                            ))
                                            // gpui lines up the boxes, not the letters in them.
                                            .pb(rems_from_px(1.))
                                            .text_size(rems_from_px(13.))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(text_dim)
                                            .child(shown_count.to_string()),
                                    ),
                            ),
                    ),
            )
            .child(self.filter_tabs(group, all_groups, all_tags, cx))
            .child(window_chrome::drag_region("hosts-toolbar-drag"))
            .children(search_field)
            .children(search_button)
            .children(sync_button)
            .child(
                quiet_icon_button(
                    "import-hosts-header",
                    "icons/download.svg",
                    tr("Import hosts"),
                )
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ServersViewEvent::ImportRequested))),
            )
            .child(
                h_flex()
                    .id("add-server-header")
                    .tab_button()
                    .flex_none()
                    .h(rems_from_px(28.))
                    .map(|el| match (has_label, new_host_chip.is_some()) {
                        (true, true) => el.pl(rems_from_px(9.)).pr(rems_from_px(4.)),
                        (true, false) => el.pl(rems_from_px(9.)).pr(rems_from_px(12.)),
                        (false, _) => el
                            .px(rems_from_px(7.))
                            .tooltip(|window, cx| Tooltip::new(tr("New host")).build(window, cx)),
                    })
                    .gap(rems_from_px(6.))
                    .items_center()
                    .rounded(rems_from_px(flint_theme::row_radius()))
                    .bg(fill)
                    .text_size(rems_from_px(13.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(ink)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .active(move |s| s.bg(active))
                    .child(
                        Icon::new(IconName::Plus)
                            .size(rems_from_px(14.))
                            .text_color(ink),
                    )
                    .when(has_label, |el| el.child(tr("New host")))
                    .children(new_host_chip)
                    .on_click(
                        cx.listener(|_, _, _, cx| cx.emit(ServersViewEvent::AddServerRequested)),
                    ),
            )
            .children(update_mark)
            .children(show_inspector)
            .children(window_controls)
            .into_any_element()
    }

    /// "All" resets, one folder at a time, tags stack. `picked_group` is the
    /// folder shown alone: its band is gone, so its tab has the menu.
    fn filter_tabs(
        &self,
        picked_group: Option<Uuid>,
        all_groups: &[String],
        all_tags: &[String],
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let fg = cx.theme().foreground;
        let muted_fg = flint_theme::muted_gray();
        let tab = move |is_on: bool| {
            h_flex()
                .flex_none()
                .h(rems_from_px(24.))
                .px(rems_from_px(9.))
                .gap(rems_from_px(2.))
                .items_center()
                .rounded(rems_from_px(flint_theme::row_radius()))
                .text_size(rems_from_px(12.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .cursor_pointer()
                .map(move |el| {
                    if is_on {
                        el.bg(flint_theme::element()).text_color(fg)
                    } else {
                        el.text_color(muted_fg)
                            .hover(move |s| s.bg(flint_theme::row_hover()).text_color(fg))
                    }
                })
        };
        let is_all = self.scope == HostScope::All && self.tag_filter.is_empty();
        let mut tabs = h_flex()
            .id("filter-tabs")
            .min_w_0()
            .gap(rems_from_px(2.))
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll)
            .child(
                tab(is_all)
                    .id("filter-all")
                    .tab_button()
                    .on_click(cx.listener(|this, _, _, cx| this.show_all(cx)))
                    .child(tr("All")),
            );
        for (ix, group) in all_groups.iter().enumerate() {
            let scope = HostScope::Group(group.clone());
            let is_on = self.scope == scope;
            tabs = tabs.child(
                tab(is_on)
                    .id(("filter-group", ix))
                    .tab_button()
                    .map(|el| self.with_group_menu(el, picked_group.filter(|_| is_on), cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // Again to clear; a folder at a time.
                        let next = if this.scope == scope {
                            HostScope::All
                        } else {
                            scope.clone()
                        };
                        this.pick_scope(next, cx);
                    }))
                    .child(group.clone()),
            );
        }
        for (ix, tag) in all_tags.iter().enumerate() {
            let is_on = self.tag_filter.contains(tag);
            let value = tag.clone();
            let tab_ix = 1 + all_groups.len() + ix;
            tabs = tabs.child(
                tab(is_on)
                    .id(("filter-tag", ix))
                    .tab_button()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.tag_filter.remove(&value) {
                            this.tag_filter.insert(value.clone());
                        }
                        this.tab_scroll.scroll_to_item(tab_ix);
                        cx.notify();
                    }))
                    .child(div().text_color(flint_theme::text_dim()).child("#"))
                    .child(tag.clone()),
            );
        }
        h_flex()
            .min_w_0()
            .gap(rems_from_px(4.))
            .child(tabs)
            .child(redraw_when_scroll_area_changes(self.tab_scroll.clone()))
            .children(self.tab_scroll_buttons(cx))
            .into_any_element()
    }

    /// Only while some tabs do not fit. Always both, so the tabs keep their width.
    fn tab_scroll_buttons(&self, cx: &mut Context<Self>) -> Option<Div> {
        let max_offset = self.tab_scroll.max_offset().x;
        if max_offset <= px(0.) {
            return None;
        }
        let offset = self.tab_scroll.offset().x;
        let button = |id: &'static str, icon: IconName, to: Pixels| {
            quiet_icon_button_with(id, Icon::new(icon), tr("More groups and tags"))
                .w(rems_from_px(20.))
                .when(to == offset, |el| el.opacity(0.3))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab_scroll.set_offset(gpui::point(to, px(0.)));
                    cx.notify();
                }))
        };
        let step = self.tab_scroll.bounds().size.width * 0.8;
        let left = (offset + step).min(px(0.));
        let right = (offset - step).max(-max_offset);
        Some(
            h_flex()
                .flex_none()
                .child(button("tabs-left", IconName::ChevronLeft, left))
                .child(button("tabs-right", IconName::ChevronRight, right)),
        )
    }

    /// Brings the picked tab into view when the pick or the room for the tabs changes.
    fn show_picked_tab(&mut self, all_groups: &[String], all_tags: &[String]) {
        let shown_for = (self.scope.clone(), self.tab_scroll.bounds().size.width);
        if self.tabs_shown_for.as_ref() == Some(&shown_for) {
            return;
        }
        self.tabs_shown_for = Some(shown_for);
        let picked = match &self.scope {
            HostScope::Group(group) => all_groups.iter().position(|name| name == group),
            HostScope::All => all_tags
                .iter()
                .position(|tag| self.tag_filter.contains(tag))
                .map(|ix| all_groups.len() + ix),
        };
        self.tab_scroll
            .scroll_to_item(picked.map_or(0, |ix| ix + 1));
    }

    /// The near-white (dark) or near-black (light) button of the empty list.
    fn add_host_button(&self, id: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme();
        let (fill, hover, active, ink) = (
            theme.button_primary,
            theme.button_primary_hover,
            theme.button_primary_active,
            theme.button_primary_foreground,
        );
        h_flex()
            .id(id)
            .tab_button()
            .h(rems_from_px(28.))
            .pl(rems_from_px(10.))
            .pr(rems_from_px(12.))
            .gap(rems_from_px(6.))
            .items_center()
            .justify_center()
            .rounded(rems_from_px(flint_theme::row_radius()))
            .bg(fill)
            .text_size(rems_from_px(13.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(ink)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(active))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ServersViewEvent::AddServerRequested)))
            .child(
                Icon::new(IconName::Plus)
                    .size(rems_from_px(13.))
                    .text_color(ink),
            )
            .child(tr("New host"))
    }

    fn empty_list(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let offer = ssh_config_offer(self.ssh_config_host_count);
        let has_offer = offer.is_some();
        let import_button = empty_state_button(
            "import-hosts-empty",
            if has_offer {
                tr("Import them")
            } else {
                tr("Import hosts")
            },
            has_offer,
            || ServersViewEvent::ImportRequested,
            cx,
        )
        .into_any_element();
        let add_button = if has_offer {
            empty_state_button(
                "add-server-empty",
                tr("New host"),
                false,
                || ServersViewEvent::AddServerRequested,
                cx,
            )
        } else {
            self.add_host_button("add-server-empty", cx)
        }
        .gap(rems_from_px(6.))
        .children(keymap::label("app.new_host", cx).map(|keys| div().opacity(0.6).child(keys)))
        .into_any_element();
        let mut buttons = if has_offer {
            vec![import_button, add_button]
        } else {
            vec![add_button, import_button]
        };
        if is_termius_found(cx) {
            let termius = empty_state_button(
                "import-termius-empty",
                tr("Import from Termius"),
                false,
                || ServersViewEvent::TermiusImportRequested,
                cx,
            );
            buttons.push(termius.into_any_element());
        }
        let text =
            offer.unwrap_or_else(|| tr("Add one by hand or import the ones you have.").to_string());
        v_flex()
            .flex_1()
            .justify_center()
            .child(controls::placeholder(
                SystemReel,
                tr("No hosts yet"),
                text,
                buttons,
            ))
            .into_any_element()
    }

    /// The folders first (by name), then the ungrouped hosts.
    fn host_list(
        &self,
        filtered: Vec<ServerEntrySummary>,
        draft: Option<ServerEntrySummary>,
        outside: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut rows = match Preferences::is_host_cards(cx) {
            true => self.card_rows(filtered, draft, cx),
            false => self.grouped_rows(filtered, draft, cx),
        };
        rows.extend(outside.map(ListRow::Outside));
        rows.push(ListRow::Space(16.));

        let shown_row = self.host_to_show.and_then(|id| {
            rows.iter().position(|row| match row {
                ListRow::Host { entry, .. } => entry.id == id,
                ListRow::HostCards { hosts, .. } => hosts.iter().any(|host| host.id == id),
                _ => false,
            })
        });
        if let Some(row) = shown_row {
            self.list_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
        let now = crate::ui::sidebar::unix_now();
        let heights = rows
            .iter()
            .enumerate()
            .map(|(ix, row)| {
                let height = rems_from_px(list_row_height(row, rows.get(ix + 1)));
                gpui::size(px(0.), height.to_pixels(window.rem_size()))
            })
            .collect();
        v_virtual_list(
            cx.entity(),
            "servers-list",
            Rc::new(heights),
            move |this, range, _, cx| {
                rows[range]
                    .iter()
                    .map(|row| this.list_row(row, now, cx))
                    .collect()
            },
        )
        .track_scroll(&self.list_scroll)
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    /// The folders as cards of their own, unless a filter or a search picked
    /// the hosts already.
    fn card_rows(
        &self,
        filtered: Vec<ServerEntrySummary>,
        draft: Option<ServerEntrySummary>,
        cx: &App,
    ) -> Vec<ListRow> {
        let is_whole_list = self.scope == HostScope::All
            && self.tag_filter.is_empty()
            && self.search.trim().is_empty();
        let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
        for path in filtered.iter().filter_map(|e| e.group_name.as_deref()) {
            *groups.entry(path).or_default() += 1;
        }
        let ids = self.group_ids(cx);
        let groups = groups
            .into_iter()
            .filter(|_| is_whole_list)
            .map(|(path, count)| cards::GroupCard {
                path: path.to_string(),
                id: ids.get(path).copied(),
                count,
            })
            .collect();
        cards::card_rows(filtered, groups, draft, self.card_columns)
    }

    fn group_ids(&self, cx: &App) -> std::collections::HashMap<String, Uuid> {
        let vault = self.vault_state.read(cx).manager();
        let paths = vault.map(|vm| vm.list_group_paths()).unwrap_or_default();
        paths.into_iter().map(|(id, path)| (path, id)).collect()
    }

    fn grouped_rows(
        &self,
        filtered: Vec<ServerEntrySummary>,
        draft: Option<ServerEntrySummary>,
        cx: &App,
    ) -> Vec<ListRow> {
        let mut grouped: BTreeMap<String, Vec<ServerEntrySummary>> = BTreeMap::new();
        let mut ungrouped: Vec<ServerEntrySummary> = Vec::new();
        for e in filtered {
            match e.group_name.clone() {
                Some(g) => grouped.entry(g).or_default().push(e),
                None => ungrouped.push(e),
            }
        }
        // The draft row goes to the top of the folder typed in the form,
        // which may not exist yet.
        let draft_group: Option<Option<String>> = draft.as_ref().map(|draft| {
            draft.group_name.as_ref().map(|typed| {
                let existing = grouped.keys().find(|name| name.eq_ignore_ascii_case(typed));
                existing.cloned().unwrap_or_else(|| typed.clone())
            })
        });
        if let Some(Some(group)) = &draft_group {
            grouped.entry(group.clone()).or_default();
        }
        let is_draft_ungrouped = draft_group == Some(None);
        let has_groups = !grouped.is_empty();
        let group_ids = self.group_ids(cx);
        let mut rows: Vec<ListRow> = Vec::new();
        let mut host_count = 0;
        for (name, entries) in grouped {
            // The group picked alone is named by its tab.
            if self.scope == HostScope::Group(name.clone()) {
                rows.push(ListRow::Space(8.));
            } else {
                rows.push(ListRow::Header {
                    group: group_ids.get(&name).copied(),
                    count: entries.len(),
                    first_ix: host_count,
                    space_above: if rows.is_empty() { 8. } else { 16. },
                    name: name.clone(),
                });
            }
            let is_draft_here = draft_group.as_ref() == Some(&Some(name));
            rows.extend(draft.clone().filter(|_| is_draft_here).map(ListRow::Draft));
            for entry in entries {
                rows.push(ListRow::Host {
                    ix: host_count,
                    entry,
                });
                host_count += 1;
            }
        }
        if !ungrouped.is_empty() || is_draft_ungrouped {
            // A heading only under folders; alone, the rows need no title.
            if has_groups {
                rows.push(ListRow::Header {
                    name: tr("Ungrouped").to_string(),
                    group: None,
                    count: ungrouped.len(),
                    first_ix: host_count,
                    space_above: 16.,
                });
            } else {
                rows.push(ListRow::Space(8.));
            }
            rows.extend(draft.filter(|_| is_draft_ungrouped).map(ListRow::Draft));
            for entry in ungrouped {
                rows.push(ListRow::Host {
                    ix: host_count,
                    entry,
                });
                host_count += 1;
            }
        }
        rows
    }

    /// What the group and tags in force leave out: "Berlin, #prod".
    fn filter_label(&self) -> String {
        let group = match &self.scope {
            HostScope::All => None,
            HostScope::Group(group) => Some(group.clone()),
        };
        let mut tags: Vec<String> = self.tag_filter.iter().map(|t| format!("#{t}")).collect();
        tags.sort();
        group.into_iter().chain(tags).collect::<Vec<_>>().join(", ")
    }

    /// Says that the search also matches hosts the group or tags hide.
    fn matches_outside(&self, shown_count: usize, cx: &App) -> Option<String> {
        let search = self.search.trim().to_lowercase();
        if search.is_empty() {
            return None;
        }
        let all_count = self
            .all_entries(cx)
            .iter()
            .filter(|entry| crate::ui::command_palette::host_matches(entry, &search))
            .count();
        let outside = all_count - shown_count;
        if outside == 0 {
            return None;
        }
        Some(trn!(
            outside,
            "{count} more outside {place}",
            "{count} more outside {place}",
            place = self.filter_label()
        ))
    }

    fn outside_line(&self, text: String, cx: &mut Context<Self>) -> Div {
        h_flex()
            .gap(rems_from_px(8.))
            .items_center()
            .text_size(rems_from_px(13.))
            .text_color(flint_theme::muted_gray())
            .child(div().min_w_0().truncate().child(text))
            .child(
                controls::quiet_button("search-all-hosts", tr("Search all"))
                    .on_click(cx.listener(|this, _, _, cx| this.show_all(cx))),
            )
    }

    fn list_body(
        &mut self,
        filtered: Vec<ServerEntrySummary>,
        has_filters: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let draft = self.form.as_ref().and_then(|form| form.read(cx).draft(cx));
        if draft.is_some() {
            let is_first = filtered.is_empty() && self.last_drawn != LastDrawn::Other;
            let now = if is_first {
                LastDrawn::DraftAlone
            } else {
                LastDrawn::Other
            };
            self.note_drawn(now, false, cx);
            self.arrival = None;
            return self.host_list(filtered, draft, None, window, cx);
        }
        let outside = self.matches_outside(filtered.len(), cx);
        let is_search_empty = self.search.trim().is_empty();
        let is_list_empty = filtered.is_empty() && is_search_empty && !has_filters;
        let is_empty_page = is_list_empty && !self.is_loading_hosts(cx);
        let now = if is_empty_page {
            LastDrawn::EmptyPage
        } else {
            LastDrawn::Other
        };
        self.note_drawn(now, !filtered.is_empty(), cx);
        let quiet_line = |text: String| {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(rems_from_px(13.))
                .text_color(flint_theme::muted_gray())
                .child(text)
                .into_any_element()
        };
        if is_empty_page {
            return self.empty_list(cx);
        }
        if is_list_empty {
            return quiet_line(tr("Loading your hosts…").to_string());
        }
        if filtered.is_empty() && is_search_empty {
            return quiet_line(tr("No hosts match the current filters").to_string());
        }
        if filtered.is_empty() && outside.is_some() {
            let text = trf!(
                "No hosts in {place} match \"{query}\"",
                place = self.filter_label(),
                query = self.search
            );
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(rems_from_px(8.))
                .text_size(rems_from_px(13.))
                .text_color(flint_theme::muted_gray())
                .child(text)
                .children(outside.map(|text| self.outside_line(text, cx)))
                .into_any_element();
        }
        if filtered.is_empty() {
            return quiet_line(trf!("No hosts match \"{query}\"", query = self.search));
        }
        let list = self.host_list(filtered, None, outside, window, cx);
        self.arriving_list(list, window, cx)
    }
}

impl Render for ServersView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entries = self.all_entries(cx);
        self.host_colors = crate::ui::host_color::all(&self.vault_state, cx);

        // Every group and tag in use, for the filter tabs.
        let mut all_groups: Vec<String> = entries
            .iter()
            .filter_map(|e| e.group_name.clone())
            .collect();
        all_groups.sort();
        all_groups.dedup();
        let mut all_tags: Vec<String> = entries
            .iter()
            .flat_map(|e| e.tag_names.iter().cloned())
            .collect();
        all_tags.sort();
        all_tags.dedup();

        // A folder or tag that went away (host deleted or edited) must not
        // leave the list stuck empty.
        if matches!(&self.scope, HostScope::Group(g) if !all_groups.contains(g)) {
            self.scope = HostScope::All;
        }
        self.tag_filter.retain(|t| all_tags.contains(t));
        let host_count = entries.len();
        let group = match &self.scope {
            HostScope::All => None,
            HostScope::Group(path) => {
                let paths = self.vault_state.read(cx).manager();
                let paths = paths.map(|vm| vm.list_group_paths()).unwrap_or_default();
                let group = paths.into_iter().find(|(_, name)| name == path);
                group.map(|(id, _)| id)
            }
        };
        let has_filters = self.scope != HostScope::All || !self.tag_filter.is_empty();
        let filtered = self.visible_entries(entries);
        let visible: Vec<Uuid> = filtered.iter().map(|entry| entry.id).collect();
        keep_visible(&mut self.selected, &visible);

        self.show_picked_tab(&all_groups, &all_tags);
        // The form takes the inspector's place, shown or not. Where the list
        // and the form do not both fit, the form covers the list.
        let is_form_covering =
            self.form.is_some() && !has_room_for_pane(flint_theme::form_width(), window, cx);
        let right_pane = match self.form.clone() {
            Some(form) => Some(self.render_form_pane(form, is_form_covering, window, cx)),
            None => (Preferences::is_inspector_shown(cx)
                && has_room_for_pane(flint_theme::inspector_width(), window, cx))
            .then(|| self.render_inspector(window, cx)),
        };
        let pane_width = match (&right_pane, &self.form) {
            (None, _) => 0.,
            (Some(_), Some(_)) => flint_theme::form_width(),
            (Some(_), None) => flint_theme::inspector_width(),
        };
        self.card_columns = match Preferences::is_host_cards(cx) {
            true => cards::columns_in(main_width(window, cx) - pane_width),
            false => 1,
        };
        let toolbar = match Preferences::is_host_cards(cx) {
            true => self.card_toolbar(host_count, group, &all_tags, pane_width, window, cx),
            false => self.toolbar(
                host_count,
                visible.len(),
                group,
                &all_groups,
                &all_tags,
                pane_width,
                window,
                cx,
            ),
        };
        let selection_bar = self.selection_bar(cx);
        let body = self.list_body(filtered, has_filters, window, cx);
        self.host_to_show = None;

        // The list's keys stay on the list: the form beside it is not in
        // this key context, so Cmd+Backspace in a field never deletes hosts.
        let list_column = v_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .track_focus(&self.focus_handle)
            .key_context(KEY_CONTEXT)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_action(cx.listener(|this, _: &DeleteSelectedHosts, _, cx| this.delete_selected(cx)))
            .on_action(cx.listener(|this, _: &FocusHostSearch, window, cx| {
                this.open_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.leave_search(window, cx)))
            .child(list_backdrop(Preferences::is_sidebar_shown(cx)))
            .child(page_glow())
            .child(toolbar)
            .children(selection_bar.map(|bar| div().pt(rems_from_px(6.)).child(bar)))
            .child(body);

        h_flex()
            .size_full()
            .when(!is_form_covering, |row| row.child(list_column))
            .children(right_pane)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_keys_walk_the_list_and_stop_at_its_ends() {
        let [a, b, c] = [(); 3].map(|_| Uuid::new_v4());
        let order = [a, b, c];
        assert_eq!(step_host(&order, None, 1), Some(a));
        assert_eq!(step_host(&order, Some(a), 1), Some(b));
        assert_eq!(step_host(&order, Some(c), 1), Some(c));
        assert_eq!(step_host(&order, Some(a), -1), Some(a));
        assert_eq!(step_host(&order, Some(Uuid::new_v4()), -1), Some(a));
        // A row of cards down and up.
        assert_eq!(step_host(&order, Some(a), 2), Some(c));
        assert_eq!(step_host(&order, Some(b), 2), Some(c));
        assert_eq!(step_host(&order, Some(b), -2), Some(a));
        assert_eq!(step_host(&[], None, 1), None);
    }

    #[test]
    fn names_sort_without_case_and_by_number() {
        let mut names = ["web-10", "Web-2", "db", "web", "web-2b", "Cache 1"];
        names.sort_by_key(|name| natural_key(name));
        assert_eq!(names, ["Cache 1", "db", "web", "Web-2", "web-2b", "web-10"]);
    }

    #[test]
    fn hosts_hidden_by_a_filter_leave_the_selection() {
        let [a, b, c] = [(); 3].map(|_| Uuid::new_v4());
        let mut selected = vec![c, a, b];
        keep_visible(&mut selected, &[a, c]);
        assert_eq!(selected, vec![c, a]);
        keep_visible(&mut selected, &[]);
        assert!(selected.is_empty());
    }

    #[test]
    fn shift_click_takes_every_host_between_both_ways() {
        let [a, b, c, d] = [(); 4].map(|_| Uuid::new_v4());
        let order = [a, b, c, d];
        assert_eq!(host_range(&order, b, d), vec![b, c, d]);
        assert_eq!(host_range(&order, c, a), vec![a, b, c]);
        assert_eq!(host_range(&order, Uuid::new_v4(), c), vec![c]);
    }

    #[test]
    fn the_first_hosts_come_one_by_one_and_all_arrive() {
        assert_eq!(row_presence(0, 0.), 0.);
        let halfway = row_start(0) + ROW_ARRIVES / 2.;
        assert!(row_presence(0, halfway) > row_presence(1, halfway));
        let arrival = Arrival {
            started: Instant::now() - Duration::from_secs(2),
            is_from_draft: false,
        };
        assert!(arrival.is_over());
        let end = row_start(LAST_ROW_ALONE) + ROW_ARRIVES;
        assert_eq!(row_presence(500, end), 1.);
    }

    #[test]
    fn the_ssh_config_offer_counts_hosts_and_hides_when_there_are_none() {
        assert_eq!(ssh_config_offer(0), None);
        assert_eq!(
            ssh_config_offer(1).as_deref(),
            Some("Found 1 host in your SSH config")
        );
        assert_eq!(
            ssh_config_offer(40).as_deref(),
            Some("Found 40 hosts in your SSH config")
        );
    }
}
