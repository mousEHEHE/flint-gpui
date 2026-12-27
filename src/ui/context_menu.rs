//! Floating menus: a cursor-anchored [`ContextMenu`] for right-click menus, and
//! a trigger-anchored [`PopoverMenu`] dropdown for "more" buttons.
//!
//! [`PopoverMenu`] takes its position from the trigger's window bounds. A
//! [`gpui::canvas`] probe records them at prepaint and [`AnchoredToTrigger`]
//! reads them in its own deferred prepaint, which runs later in the same
//! frame. gpui_component's `Popover` does the same; this is a trimmed copy, so
//! the menu keeps its own styling.
//!
//! An open menu holds the focus and takes every key; see [`MenuState`].

use std::cell::Cell;
use std::panic::Location;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    canvas, deferred, div, point, px, Anchor, AnyElement, App, Axis, Bounds, ClickEvent, Context,
    ElementId, Entity, FocusHandle, GlobalElementId, InspectorElementId, IntoElement, LayoutId,
    Pixels, Point, Position, ScrollHandle, SharedString, Style, Subscription, Window,
};
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _};

use crate::ui::rems_from_px;

/// One selectable row in a menu.
pub struct ContextMenuItem {
    id: ElementId,
    pub(crate) label: SharedString,
    icon: Option<SharedString>,
    avatar: Option<Arc<gpui::Image>>,
    shortcut: Option<SharedString>,
    danger: bool,
    is_header: bool,
    is_separator: bool,
    on_click: ClickHandler,
    /// Shown to the right while the row is hovered; the row itself does nothing.
    pub(crate) submenu: Vec<ContextMenuItem>,
}

impl ContextMenuItem {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            avatar: None,
            shortcut: None,
            danger: false,
            is_header: false,
            is_separator: false,
            on_click: Rc::new(on_click),
            submenu: Vec::new(),
        }
    }

    /// A dim line that does nothing when clicked.
    pub fn header(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            is_header: true,
            ..Self::new(id, label, |_, _, _| {})
        }
    }

    /// A round picture before a header's label.
    pub fn avatar(mut self, image: Option<Arc<gpui::Image>>) -> Self {
        self.avatar = image;
        self
    }

    pub fn separator(id: impl Into<ElementId>) -> Self {
        Self {
            is_separator: true,
            ..Self::new(id, "", |_, _, _| {})
        }
    }

    pub fn submenu(mut self, items: Vec<ContextMenuItem>) -> Self {
        self.submenu = items;
        self
    }

    pub fn icon(mut self, path: impl Into<SharedString>) -> Self {
        self.icon = Some(path.into());
        self
    }

    /// The key that does the same, shown dimmed at the right edge of the row.
    pub fn shortcut(mut self, shortcut: impl Into<SharedString>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }

    /// Like `shortcut`, for a key the user can unbind.
    pub fn bound_shortcut(mut self, shortcut: Option<SharedString>) -> Self {
        self.shortcut = shortcut;
        self
    }

    /// Mark a destructive action (e.g. Delete): tinted red, on hover too.
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    fn is_selectable(&self) -> bool {
        !self.is_header && !self.is_separator
    }
}

/// The highlighted row, one for the mouse and the keyboard.
#[derive(Clone, Copy, Default, PartialEq)]
struct Highlight {
    row: Option<usize>,
    /// The row whose submenu is open. It stays open until the highlight moves
    /// to another row of the menu itself.
    open: Option<usize>,
    submenu_row: Option<usize>,
}

/// Lives as long as the menu is drawn.
struct MenuState {
    focus: FocusHandle,
    /// Had the focus before the menu, and gets it back.
    previous: Option<FocusHandle>,
    has_taken_focus: bool,
    highlight: Highlight,
    scroll: ScrollHandle,
    submenu_scroll: ScrollHandle,
    keys: Option<Subscription>,
    /// For a menu its owner stops drawing with no dismiss and no row run.
    _release: Subscription,
}

impl MenuState {
    /// The state of the menu being drawn. A menu that does not hold the focus
    /// yet takes it.
    fn of_open_menu(window: &mut Window, cx: &mut App) -> Entity<Self> {
        let state = window.use_keyed_state("menu-state", cx, |window, cx| Self {
            focus: cx.focus_handle(),
            previous: None,
            has_taken_focus: false,
            highlight: Highlight::default(),
            scroll: ScrollHandle::new(),
            submenu_scroll: ScrollHandle::new(),
            keys: None,
            _release: cx.on_release_in(window, Self::give_focus_back),
        });
        let has_taken_focus = state.update(cx, |state, _| {
            std::mem::replace(&mut state.has_taken_focus, true)
        });
        if !has_taken_focus {
            let state = state.downgrade();
            window.defer(cx, move |window, cx| {
                state
                    .update(cx, |state, cx| {
                        state.previous = window.focused(cx);
                        window.focus(&state.focus, cx);
                    })
                    .ok();
            });
        }
        state
    }

    /// Runs before a row or a dismiss handler, so an action reaches the
    /// element it is for, and a dialog or field that opens keeps the focus.
    fn give_focus_back(&mut self, window: &mut Window, cx: &mut App) {
        self.has_taken_focus = false;
        if !self.focus.is_focused(window) {
            return;
        }
        match self.previous.take() {
            Some(previous) => window.focus(&previous, cx),
            None => window.blur(cx),
        }
    }

    fn set_highlight(&mut self, highlight: Highlight, cx: &mut Context<Self>) {
        if self.highlight == highlight {
            return;
        }
        if self.highlight.open != highlight.open {
            self.submenu_scroll = ScrollHandle::new();
        }
        self.highlight = highlight;
        cx.notify();
    }
}

/// The row an arrow, Home or End moves to from `current`, past the rows that
/// cannot be picked and around the ends. `None` for any other key.
fn next_row(is_selectable: &[bool], current: Option<usize>, key: &str) -> Option<usize> {
    let count = is_selectable.len();
    let last = count.checked_sub(1)?;
    let (start, step) = match (key, current) {
        ("down", Some(ix)) => (ix + 1, 1),
        ("down", None) | ("home", _) => (0, 1),
        ("up", Some(ix)) => (ix + last, last),
        ("up", None) | ("end", _) => (last, last),
        _ => return None,
    };
    // One step back is `last` steps forward around the ring.
    (0..count)
        .map(|n| (start + n * step) % count)
        .find(|ix| is_selectable[*ix])
}

fn on_menu_key(
    key: &str,
    state: &Entity<MenuState>,
    items: &[ContextMenuItem],
    on_dismiss: &DismissHandler,
    window: &mut Window,
    cx: &mut App,
) {
    let highlight = state.read(cx).highlight;
    let entered = highlight
        .open
        .filter(|_| highlight.submenu_row.is_some())
        .and_then(|ix| Some((ix, items.get(ix)?)));
    let (rows, current) = match entered {
        Some((_, item)) => (item.submenu.as_slice(), highlight.submenu_row),
        None => (items, highlight.row.or(highlight.open)),
    };
    let next_in = |rows: &[ContextMenuItem], current, key| {
        let is_selectable: Vec<bool> = rows.iter().map(ContextMenuItem::is_selectable).collect();
        next_row(&is_selectable, current, key)
    };
    match key {
        "escape" | "tab" => {
            state.update(cx, |state, cx| state.give_focus_back(window, cx));
            on_dismiss(&(), window, cx);
        }
        "enter" | "space" | "right" => {
            let Some((ix, item)) = current.and_then(|ix| Some((ix, rows.get(ix)?))) else {
                return;
            };
            if !item.submenu.is_empty() {
                let highlight = Highlight {
                    row: Some(ix),
                    open: Some(ix),
                    submenu_row: next_in(&item.submenu, None, "home"),
                };
                state.update(cx, |state, cx| state.set_highlight(highlight, cx));
            } else if key != "right" {
                state.update(cx, |state, cx| state.give_focus_back(window, cx));
                (item.on_click)(&ClickEvent::default(), window, cx);
            }
        }
        "left" => {
            if let Some((ix, _)) = entered {
                let highlight = Highlight {
                    row: Some(ix),
                    ..Default::default()
                };
                state.update(cx, |state, cx| state.set_highlight(highlight, cx));
            }
        }
        _ => {
            let Some(next) = next_in(rows, current, key) else {
                return;
            };
            state.update(cx, |state, cx| {
                if entered.is_some() {
                    state.submenu_scroll.scroll_to_item(next);
                    let highlight = Highlight {
                        submenu_row: Some(next),
                        ..state.highlight
                    };
                    state.set_highlight(highlight, cx);
                } else {
                    state.scroll.scroll_to_item(next);
                    let highlight = Highlight {
                        row: Some(next),
                        ..Default::default()
                    };
                    state.set_highlight(highlight, cx);
                }
            });
        }
    }
}

/// While the menu has the focus every key goes to it. An interceptor runs
/// before the key bindings, so none of the view behind can fire.
fn take_keys(
    state: &Entity<MenuState>,
    items: Rc<Vec<ContextMenuItem>>,
    on_dismiss: Rc<DismissHandler>,
    cx: &mut App,
) {
    let menu = state.downgrade();
    let keys = cx.intercept_keystrokes(move |event, window, cx| {
        let Some(state) = menu.upgrade() else {
            return;
        };
        let keystroke = &event.keystroke;
        // A modifier let go: the shortcut hints watch for it.
        let is_modifier = matches!(
            keystroke.key.as_str(),
            "shift" | "control" | "alt" | "platform" | "function"
        );
        if is_modifier || !state.read(cx).focus.is_focused(window) {
            return;
        }
        let modifiers = &keystroke.modifiers;
        if !modifiers.control && !modifiers.alt && !modifiers.platform {
            on_menu_key(&keystroke.key, &state, &items, &on_dismiss, window, cx);
        }
        // Last: a row's handler may dispatch an action, which resets it.
        cx.stop_propagation();
    });
    state.update(cx, |state, _| state.keys = Some(keys));
}

/// Render the shared menu panel. Used by both the cursor-anchored and
/// trigger-anchored menus so they look identical.
fn menu_panel(
    id: ElementId,
    items: Vec<ContextMenuItem>,
    on_dismiss: DismissHandler,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let state = MenuState::of_open_menu(window, cx);
    let items = Rc::new(items);
    let on_dismiss = Rc::new(on_dismiss);
    take_keys(&state, items.clone(), on_dismiss.clone(), cx);

    let highlight = state.read(cx).highlight;
    let scroll = state.read(cx).scroll.clone();
    let submenu_scroll = state.read(cx).submenu_scroll.clone();
    // A click in the submenu is outside this panel's bounds, but must not close the menu.
    let submenu_bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));

    let mut rows = menu_rows(&items, &state, None, cx);
    let open = highlight
        .open
        .and_then(|ix| Some((ix, items.get(ix).filter(|item| !item.submenu.is_empty())?)));
    let submenu = open.map(|(ix, item)| {
        let anchor_point = Rc::new(Cell::new(Point::default()));
        let flip_x = Rc::new(Cell::new(px(0.)));
        // The row's corners, past this panel's padding and onto its border: a gap
        // would be outside both panels. The first rows of both line up.
        let row_probe = canvas(
            {
                let (anchor_point, flip_x) = (anchor_point.clone(), flip_x.clone());
                move |row: Bounds<Pixels>, window, _| {
                    let padding = rems_from_px(MENU_PADDING).to_pixels(window.rem_size());
                    anchor_point.set(point(row.right() + padding, row.top() - padding - px(1.)));
                    flip_x.set(row.left() - padding);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let row = rows.remove(ix).child(row_probe);
        rows.insert(ix, row);

        let submenu_rows = menu_rows(&item.submenu, &state, Some(ix), cx);
        let bounds = submenu_bounds.clone();
        let panel = div()
            .child(menu_box(
                ("menu-submenu", ix).into(),
                submenu_rows,
                &submenu_scroll,
                window,
            ))
            .child(
                canvas(move |area, _, _| bounds.set(Some(area)), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            );
        AnchoredToTrigger {
            anchor: Anchor::TopLeft,
            anchor_point,
            margin: MENU_MARGIN,
            flip_x: Some(flip_x),
            child: panel.into_any_element(),
        }
    });

    let focus = state.read(cx).focus.clone();
    menu_box(id, rows, &scroll, window)
        .track_focus(&focus)
        .on_mouse_down_out(move |event, window, cx| {
            if submenu_bounds
                .get()
                .is_some_and(|bounds| bounds.contains(&event.position))
            {
                return;
            }
            state.update(cx, |state, cx| {
                state.set_highlight(Highlight::default(), cx);
                state.give_focus_back(window, cx);
            });
            on_dismiss(&(), window, cx)
        })
        // Beside the rows, not in one: their scrolling would clip it.
        .children(submenu)
}

/// The bordered box around the rows. Rows that do not fit the window scroll.
fn menu_box(
    id: ElementId,
    rows: Vec<gpui::Stateful<gpui::Div>>,
    scroll: &ScrollHandle,
    window: &Window,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .occlude()
        .map(crate::ui::float_chrome)
        .min_w(rems_from_px(160.))
        .max_h(window.viewport_size().height - MENU_MARGIN * 2.)
        .flex()
        .flex_col()
        .child(
            div()
                .id("menu-rows")
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .p(rems_from_px(MENU_PADDING))
                .flex()
                .flex_col()
                .gap(rems_from_px(crate::theme::row_gap()))
                .children(rows),
        )
}

/// The rows of the menu, or of the submenu that the row `parent` opens.
fn menu_rows(
    items: &[ContextMenuItem],
    state: &Entity<MenuState>,
    parent: Option<usize>,
    cx: &App,
) -> Vec<gpui::Stateful<gpui::Div>> {
    let fg = cx.theme().foreground;
    let danger = cx.theme().danger;
    let muted = crate::theme::muted_gray();
    let highlight_bg = crate::theme::row_hover();
    let active_bg = crate::theme::row_selected();
    let has_icons = items.iter().any(|item| item.icon.is_some());
    let highlight = state.read(cx).highlight;

    let mut rows = Vec::with_capacity(items.len());
    for (ix, item) in items.iter().enumerate() {
        if item.is_separator {
            rows.push(
                div()
                    .id(item.id.clone())
                    .flex_none()
                    .my(rems_from_px(MENU_PADDING))
                    .h(px(crate::theme::border_width()))
                    .bg(crate::theme::seam()),
            );
            continue;
        }
        if item.is_header {
            rows.push(
                div()
                    .id(item.id.clone())
                    .flex_none()
                    .h(rems_from_px(24.))
                    .px(rems_from_px(8.))
                    .flex()
                    .items_center()
                    .text_size(rems_from_px(12.))
                    .gap(rems_from_px(6.))
                    .text_color(crate::theme::text_dim())
                    .when_some(item.avatar.clone(), |el, image| {
                        el.child(
                            gpui::img(image)
                                .flex_none()
                                .size(rems_from_px(18.))
                                .rounded_full()
                                .object_fit(gpui::ObjectFit::Cover),
                        )
                    })
                    .child(div().min_w_0().truncate().child(item.label.clone())),
            );
            continue;
        }
        let item_fg = if item.danger { danger } else { fg };
        let has_submenu = !item.submenu.is_empty();
        let is_highlighted = match parent {
            Some(_) => highlight.submenu_row == Some(ix),
            None => highlight.row == Some(ix) || (has_submenu && highlight.open == Some(ix)),
        };
        // Where the highlight is with the pointer on this row, and just off it.
        let pointed = match parent {
            Some(_) => Highlight {
                row: parent,
                open: parent,
                submenu_row: Some(ix),
            },
            None => Highlight {
                row: Some(ix),
                open: has_submenu.then_some(ix),
                submenu_row: None,
            },
        };
        let left = match parent {
            Some(_) => Highlight {
                submenu_row: None,
                ..pointed
            },
            None => Highlight {
                row: None,
                ..pointed
            },
        };
        let on_click = item.on_click.clone();
        rows.push(
            div()
                .id(item.id.clone())
                .relative()
                .flex_none()
                .h(rems_from_px(28.))
                .px(rems_from_px(8.))
                .rounded(rems_from_px(crate::theme::row_radius()))
                .flex()
                .items_center()
                .gap(rems_from_px(8.))
                .text_size(rems_from_px(13.))
                .text_color(item_fg)
                .cursor_pointer()
                // No `hover` style: it would light a second row beside the
                // one the keyboard moved to.
                .when(is_highlighted, |el| el.bg(highlight_bg))
                .active(move |s| s.bg(active_bg))
                .on_mouse_move({
                    let state = state.clone();
                    move |_, _, cx| state.update(cx, |state, cx| state.set_highlight(pointed, cx))
                })
                .on_hover({
                    let state = state.clone();
                    move |is_hovered, _, cx| {
                        state.update(cx, |state, cx| {
                            if !*is_hovered && state.highlight == pointed {
                                state.set_highlight(left, cx);
                            }
                        })
                    }
                })
                .when(!has_submenu, |el| {
                    let state = state.clone();
                    el.on_click(move |event, window, cx| {
                        state.update(cx, |state, cx| state.give_focus_back(window, cx));
                        on_click(event, window, cx);
                    })
                })
                .map(|el| match item.icon.clone() {
                    Some(path) => el.child(
                        Icon::new(IconName::File)
                            .path(path)
                            .xsmall()
                            .text_color(item_fg),
                    ),
                    // Keep labels on one edge when only some items have icons.
                    None => el.when(has_icons, |el| {
                        el.child(div().size(rems_from_px(12.)).flex_none())
                    }),
                })
                .child(item.label.clone())
                .children(item.shortcut.clone().map(|shortcut| {
                    div()
                        .ml_auto()
                        .pl(rems_from_px(16.))
                        .text_size(rems_from_px(12.))
                        .text_color(crate::theme::text_dim())
                        .child(shortcut)
                }))
                .when(has_submenu, |el| {
                    el.child(
                        div()
                            .ml_auto()
                            .pl(rems_from_px(16.))
                            .child(Icon::new(IconName::ChevronRight).xsmall().text_color(muted)),
                    )
                }),
        );
    }
    rows
}

/// The space between a menu's edge and its rows.
const MENU_PADDING: f32 = 4.;
/// The space kept between a menu and the window's edge.
const MENU_MARGIN: Pixels = px(8.);

/// A menu pinned to a window-absolute point. Use it for right-click context
/// menus, where the cursor location is the anchor.
#[derive(IntoElement)]
pub struct ContextMenu {
    id: ElementId,
    position: Point<Pixels>,
    anchor: Anchor,
    on_dismiss: DismissHandler,
    items: Vec<ContextMenuItem>,
}

impl ContextMenu {
    pub fn new(
        id: impl Into<ElementId>,
        position: Point<Pixels>,
        anchor: Anchor,
        on_dismiss: impl Fn(&(), &mut Window, &mut App) + 'static,
        items: Vec<ContextMenuItem>,
    ) -> Self {
        Self {
            id: id.into(),
            position,
            anchor,
            on_dismiss: Box::new(on_dismiss),
            items,
        }
    }
}

impl RenderOnce for ContextMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let panel = menu_panel(self.id, self.items, self.on_dismiss, window, cx);
        deferred(
            gpui::anchored()
                .position(self.position)
                .anchor(self.anchor)
                .snap_to_window_with_margin(MENU_MARGIN)
                .child(panel),
        )
    }
}

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
/// No event: a click outside and a key both dismiss.
type DismissHandler = Box<dyn Fn(&(), &mut Window, &mut App) + 'static>;

/// A dropdown menu anchored to its trigger. The caller owns the open state and
/// builds the trigger, so the trigger's styling stays at the call site.
///
/// ```ignore
/// PopoverMenu::new(("host-more", ix), is_open, trigger_button)
///     .items([
///         ContextMenuItem::new("edit", "Edit", on_edit).icon("icons/pen-line.svg"),
///         ContextMenuItem::new("del", "Delete", on_del).icon("icons/trash.svg").danger(),
///     ])
///     .on_dismiss(cx.listener(|this, _, _, cx| { this.close_menu(); cx.notify() }))
/// ```
#[derive(IntoElement)]
pub struct PopoverMenu {
    id: ElementId,
    open: bool,
    trigger: AnyElement,
    /// Which corner of the menu pins to the trigger. `TopRight` (default) drops
    /// the menu below the trigger, right edges aligned.
    anchor: Anchor,
    /// A fixed menu width, in the px that `rems_from_px` takes.
    width: Option<f32>,
    /// Opens here, not at the trigger: where a right click on the row was.
    position: Option<Point<Pixels>>,
    items: Vec<ContextMenuItem>,
    on_dismiss: DismissHandler,
}

impl PopoverMenu {
    pub fn new(id: impl Into<ElementId>, open: bool, trigger: impl IntoElement) -> Self {
        Self {
            id: id.into(),
            open,
            trigger: trigger.into_any_element(),
            anchor: Anchor::TopRight,
            width: None,
            position: None,
            items: Vec::new(),
            on_dismiss: Box::new(|_, _, _| {}),
        }
    }

    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = anchor;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn position(mut self, position: Option<Point<Pixels>>) -> Self {
        self.position = position;
        self
    }

    /// Adds the groups with a line between them; an empty one leaves no line.
    pub fn groups(mut self, groups: impl IntoIterator<Item = Vec<ContextMenuItem>>) -> Self {
        for (ix, group) in groups.into_iter().enumerate() {
            if !group.is_empty() && !self.items.is_empty() {
                self.items
                    .push(ContextMenuItem::separator(("menu-separator", ix)));
            }
            self.items.extend(group);
        }
        self
    }

    pub fn items(mut self, items: impl IntoIterator<Item = ContextMenuItem>) -> Self {
        self.items.extend(items);
        self
    }

    pub fn on_dismiss(mut self, on_dismiss: impl Fn(&(), &mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Box::new(on_dismiss);
        self
    }
}

impl RenderOnce for PopoverMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // The trigger probe writes its anchor point here at prepaint. The
        // deferred anchor element reads it at its own, later, prepaint, so the
        // menu lands on the current trigger bounds.
        let anchor_point = Rc::new(Cell::new(Point::default()));
        let anchor = self.anchor;
        // Gap between the trigger and the menu, along the drop direction.
        let gap = px(4.);
        // The trigger corner the menu pins *from* (e.g. menu's TopRight pins to
        // the trigger's BottomRight so it drops below, right edges aligned).
        let trigger_corner = anchor.other_side_along(Axis::Vertical);
        // Drop direction: top-anchored menus sit below (+gap), bottom-anchored above.
        let gap_y = if matches!(anchor, Anchor::TopLeft | Anchor::TopRight) {
            gap
        } else {
            -gap
        };

        let mut wrapper = div()
            .id(self.id)
            .relative()
            .flex()
            .child(self.trigger)
            // A canvas that fills the trigger and reports its window bounds at
            // prepaint. `size_full` + `absolute` keeps it out of layout, so it
            // never changes the trigger's size.
            .child(
                canvas(
                    {
                        let anchor_point = anchor_point.clone();
                        move |bounds: Bounds<Pixels>, _, _| {
                            let p = bounds.corner(trigger_corner);
                            anchor_point.set(point(p.x, p.y + gap_y));
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );

        if self.open {
            let panel = menu_panel(
                "popover-menu-panel".into(),
                self.items,
                self.on_dismiss,
                window,
                cx,
            )
            .when_some(self.width, |panel, width| panel.w(rems_from_px(width)));
            let (anchor, anchor_point) = match self.position {
                Some(position) => (Anchor::TopLeft, Rc::new(Cell::new(position))),
                None => (anchor, anchor_point),
            };
            wrapper = wrapper.child(deferred(AnchoredToTrigger {
                anchor,
                anchor_point,
                margin: MENU_MARGIN,
                flip_x: None,
                child: panel.into_any_element(),
            }));
        }

        wrapper
    }
}

/// A trimmed fork of gpui's `anchored`. It puts the `anchor` corner of `child`
/// at a point that another element writes at prepaint, then keeps the result
/// inside the window with a margin. Pair it with a `canvas` probe over the
/// trigger (see [`PopoverMenu`]).
pub struct AnchoredToTrigger {
    pub anchor: Anchor,
    pub anchor_point: Rc<Cell<Point<Pixels>>>,
    pub margin: Pixels,
    /// Where the child's right edge goes when it would leave the window on the
    /// right: a submenu opens on the other side of its menu instead.
    pub flip_x: Option<Rc<Cell<Pixels>>>,
    pub child: AnyElement,
}

impl IntoElement for AnchoredToTrigger {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for AnchoredToTrigger {
    type RequestLayoutState = LayoutId;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let child_layout_id = self.child.request_layout(window, cx);
        let style = Style {
            position: Position::Absolute,
            ..Style::default()
        };
        let layout_id = window.request_layout(style, [child_layout_id], cx);
        (layout_id, child_layout_id)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child_layout_id: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let size = window.layout_bounds(*child_layout_id).size;
        let mut desired = Bounds::from_anchor_and_size(self.anchor, self.anchor_point.get(), size);

        // Keep the menu inside the window, leaving `margin` at the edges.
        let viewport = window.viewport_size();
        let m = self.margin;
        if let Some(flip_x) = &self.flip_x {
            if desired.right() > viewport.width - m {
                desired.origin.x = flip_x.get() - size.width;
            }
        }
        if desired.right() > viewport.width - m {
            desired.origin.x -= desired.right() - (viewport.width - m);
        }
        if desired.origin.x < m {
            desired.origin.x = m;
        }
        if desired.bottom() > viewport.height - m {
            desired.origin.y -= desired.bottom() - (viewport.height - m);
        }
        if desired.origin.y < m {
            desired.origin.y = m;
        }

        let offset = desired.origin - bounds.origin;
        let offset = point(offset.x.round(), offset.y.round());
        window.with_element_offset(offset, |window| self.child.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _child_layout_id: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_move_over_the_rows_that_can_be_picked() {
        // header, row, separator, row, row
        let rows = [false, true, false, true, true];
        assert_eq!(next_row(&rows, None, "down"), Some(1));
        assert_eq!(next_row(&rows, None, "up"), Some(4));
        assert_eq!(next_row(&rows, Some(1), "down"), Some(3));
        assert_eq!(next_row(&rows, Some(3), "up"), Some(1));
        assert_eq!(next_row(&rows, Some(4), "down"), Some(1));
        assert_eq!(next_row(&rows, Some(1), "up"), Some(4));
        assert_eq!(next_row(&rows, Some(3), "home"), Some(1));
        assert_eq!(next_row(&rows, Some(3), "end"), Some(4));
        assert_eq!(next_row(&rows, Some(3), "x"), None);
        assert_eq!(next_row(&[true], Some(0), "down"), Some(0));
        assert_eq!(next_row(&[false, false], None, "down"), None);
        assert_eq!(next_row(&[], None, "down"), None);
    }
}
