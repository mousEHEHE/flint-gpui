use gpui::prelude::*;
use gpui::{
    div, px, App, ClickEvent, Div, ElementId, Hsla, SharedString, Stateful, Window,
    WindowControlArea,
};
use gpui_component::{h_flex, tooltip::Tooltip, ActiveTheme as _, Icon, IconName};

use crate::i18n::tr;
use crate::preferences::Preferences;
use crate::trf;
use crate::ui::controls::TabStop as _;
use crate::ui::update_service::{Download, UpdateService};
use crate::ui::{keymap, rems_from_px, shortcut_hints};

/// Height of the title bar strip, on the main screen and the lock screens.
/// `main` centres the traffic lights in it.
pub const TITLE_BAR_HEIGHT: gpui::Rems = rems_from_px(44.);

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// An empty strip that moves the window when dragged. It grows to fill the
/// row it sits in.
pub fn drag_region(id: impl Into<ElementId>) -> Stateful<Div> {
    let region = div()
        .id(id)
        .flex_1()
        .h_full()
        .window_control_area(WindowControlArea::Drag);

    // macOS: the window is not movable (see `main`), so title-bar clicks land
    // instantly, and dragging must be started here.
    // Linux: gpui does nothing with the control-area marking, so the same
    // call starts the move there. Windows drags natively from the marking.
    #[cfg(not(target_os = "windows"))]
    let region = region.on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
        window.start_window_move()
    });

    region
}

/// Minimize, maximize/restore and close buttons. macOS keeps its native
/// traffic lights, so these are Windows/Linux only. On Windows the platform
/// performs the action from the control-area marking, so there is no click
/// handler.
#[cfg(not(target_os = "macos"))]
pub fn window_controls(window: &Window) -> Div {
    let text_dim = crate::theme::text_dim();
    let text = crate::theme::text();
    let hover_bg = crate::theme::window_control_hover();
    let active_bg = crate::theme::element_active();
    let close_bg = crate::theme::window_close_background();
    let close_text = crate::theme::window_close_text();
    let is_max = window.is_maximized();

    let btn = move |id: &'static str, icon: IconName, area: WindowControlArea, is_close: bool| {
        let button = div()
            .id(id)
            .size(rems_from_px(22.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems_from_px(3.))
            .text_color(text_dim)
            .cursor_pointer()
            .window_control_area(area)
            .child(Icon::new(icon).size(rems_from_px(12.)));
        if is_close {
            button.hover(move |s| s.bg(close_bg).text_color(close_text))
        } else {
            button
                .hover(move |s| s.bg(hover_bg).text_color(text))
                .active(move |s| s.bg(active_bg))
        }
    };

    let minimize = btn(
        "win-minimize",
        IconName::WindowMinimize,
        WindowControlArea::Min,
        false,
    );
    let maximize = btn(
        "win-maximize",
        if is_max {
            IconName::WindowRestore
        } else {
            IconName::WindowMaximize
        },
        WindowControlArea::Max,
        false,
    );
    let close = btn(
        "win-close",
        IconName::WindowClose,
        WindowControlArea::Close,
        true,
    );

    // Linux: gpui does nothing with the control-area marking, so the
    // buttons act on a click. flint has one window, so close quits.
    #[cfg(not(target_os = "windows"))]
    let (minimize, maximize, close) = (
        minimize.on_click(|_, window, _| window.minimize_window()),
        maximize.on_click(|_, window, _| window.zoom_window()),
        close.on_click(|_, window, cx| {
            window.dispatch_action(Box::new(crate::ui::app_view::Quit), cx)
        }),
    );

    h_flex()
        .flex_none()
        .gap(rems_from_px(4.))
        .child(minimize)
        .child(maximize)
        .child(close)
}

/// The buttons for the end of a title row. macOS has its own, and with the
/// tabs on top the tab bar has them.
pub fn row_controls(window: &Window, cx: &App) -> Option<Div> {
    #[cfg(not(target_os = "macos"))]
    let controls = (!Preferences::is_tabs_on_top(cx)).then(|| window_controls(window));
    #[cfg(target_os = "macos")]
    let controls = {
        let _ = (window, cx);
        None
    };
    controls
}

/// The title bar of the lock screens: nothing to show, but the window still
/// has to move, and on Windows/Linux it still needs its buttons.
pub fn bare_title_bar(window: &Window) -> Div {
    let bar = h_flex()
        .flex_none()
        .w_full()
        .h(TITLE_BAR_HEIGHT)
        .pr(rems_from_px(6.))
        .items_center()
        .child(drag_region("lock-titlebar-drag"));

    #[cfg(not(target_os = "macos"))]
    let bar = bar.child(window_controls(window));
    #[cfg(target_os = "macos")]
    let _ = window;

    bar
}

/// Room for the traffic lights, where there are any.
pub fn left_margin(window: &Window) -> gpui::Pixels {
    #[cfg(target_os = "macos")]
    let left_pad = if window.is_fullscreen() {
        px(8.)
    } else {
        px(84.)
    };
    #[cfg(not(target_os = "macos"))]
    let left_pad = {
        let _ = window;
        // As far from the side as from the top.
        px(10.)
    };
    left_pad
}

/// The start of the leftmost title row: room for the traffic lights, then the
/// sidebar button. `on_palette` adds the palette's button, for a hidden sidebar.
pub fn title_leading(
    window: &Window,
    cx: &App,
    on_toggle_sidebar: ClickHandler,
    on_palette: Option<ClickHandler>,
) -> Div {
    h_flex()
        .flex_none()
        .h_full()
        .pl(match Preferences::is_tabs_on_top(cx) {
            true => px(10.),
            false => left_margin(window),
        })
        .gap(rems_from_px(8.))
        .items_center()
        .child(sidebar_toggle(cx, on_toggle_sidebar))
        .children(
            on_palette
                .filter(|_| !Preferences::is_tabs_on_top(cx))
                .map(|on_click| {
                    leading_button(
                        "titlebar-palette-button",
                        Icon::new(IconName::Search),
                        palette_tooltip(cx),
                        "app.command_palette",
                        cx,
                        on_click,
                    )
                }),
        )
}

/// Whether the host list's title row starts with the sidebar button: while the
/// sidebar is hidden, and with the tabs on top, where the sidebar has no title row.
pub fn has_leading(cx: &App) -> bool {
    !Preferences::is_sidebar_shown(cx) || Preferences::is_tabs_on_top(cx)
}

/// The left end of the main column's title row, up to its first text. The
/// margin itself moves the window.
pub fn title_margin(leading: Option<Div>) -> Div {
    let width = if leading.is_some() { 12. } else { 20. };
    h_flex().flex_none().h_full().children(leading).child(
        drag_region("title-margin-drag")
            .flex_none()
            .w(rems_from_px(width)),
    )
}

/// About how much of a title row goes to what every screen has in it.
pub fn taken_width(has_leading: bool, has_update_mark: bool, has_controls: bool) -> f32 {
    let mut width = 0.;
    if has_leading {
        width += if cfg!(target_os = "macos") { 152. } else { 78. };
    }
    if has_update_mark {
        width += 130.;
    }
    if has_controls && cfg!(not(target_os = "macos")) {
        width += 82.;
    }
    width
}

fn sidebar_toggle(cx: &App, on_click: ClickHandler) -> Stateful<Div> {
    let tooltip = if Preferences::is_sidebar_shown(cx) {
        keymap::with_label(tr("Hide sidebar"), "app.toggle_sidebar", cx)
    } else {
        keymap::with_label(tr("Show sidebar"), "app.toggle_sidebar", cx)
    };
    leading_button(
        "titlebar-sidebar-toggle",
        Icon::empty().path("icons/panel-left.svg"),
        tooltip.into(),
        "app.toggle_sidebar",
        cx,
        on_click,
    )
}

pub(crate) fn palette_tooltip(cx: &App) -> SharedString {
    keymap::with_label(
        tr("Search hosts, snippets and commands"),
        "app.command_palette",
        cx,
    )
    .into()
}

pub(crate) fn leading_button(
    id: &'static str,
    icon: Icon,
    tooltip: SharedString,
    command: &'static str,
    cx: &App,
    on_click: ClickHandler,
) -> Stateful<Div> {
    let hint = shortcut_hints::key(command, cx).filter(|_| shortcut_hints::is_shown(cx));
    let text = cx.theme().foreground;
    div()
        .id(id)
        .tab_button()
        .flex_none()
        .h(rems_from_px(24.))
        .min_w(rems_from_px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px(6.))
        .text_color(crate::theme::muted_gray())
        .cursor_pointer()
        .hover(move |s| s.bg(crate::theme::titlebar_button_hover()).text_color(text))
        .active(|s| s.bg(crate::theme::element_active()))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .child(match hint {
            Some(hint) => shortcut_hints::badge(hint).into_any_element(),
            None => icon.size(rems_from_px(16.)).into_any_element(),
        })
        .on_click(on_click)
}

/// The command palette's trigger at the top of the sidebar, drawn as a search field.
pub fn palette_trigger(cx: &App, on_click: ClickHandler) -> Stateful<Div> {
    let text_muted = crate::theme::muted_gray();
    let text_dim = crate::theme::text_dim();
    let field = crate::theme::field();
    let tooltip = palette_tooltip(cx);
    let chip = keymap::label("app.command_palette", cx).map(|keys| {
        if shortcut_hints::is_shown(cx) {
            return shortcut_hints::badge(keys).into_any_element();
        }
        div()
            .flex_none()
            .flex()
            .items_center()
            .h(rems_from_px(18.))
            .px(rems_from_px(5.))
            .rounded(rems_from_px(4.))
            .bg(field)
            .text_size(rems_from_px(11.))
            .text_color(text_dim)
            .child(keys)
            .into_any_element()
    });
    h_flex()
        .id("titlebar-palette-trigger")
        .tab_button()
        .h(rems_from_px(28.))
        .flex_none()
        .pl(rems_from_px(8.))
        .pr(rems_from_px(4.))
        .gap(rems_from_px(8.))
        .items_center()
        .rounded(rems_from_px(crate::theme::row_radius()))
        .bg(field)
        .text_size(rems_from_px(13.))
        .text_color(text_muted)
        .cursor_pointer()
        .hover(|s| s.bg(crate::theme::element_hover()))
        .active(|s| s.bg(crate::theme::element_active()))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        // As wide as the icons of the rows below, so the texts line up.
        .child(
            div()
                .flex_none()
                .w(rems_from_px(15.))
                .flex()
                .justify_center()
                .child(Icon::new(IconName::Search).size(rems_from_px(14.))),
        )
        .child(div().flex_1().min_w_0().truncate().child(tr("Search")))
        .children(chip)
        .on_click(on_click)
}

/// A chip that offers the update, or tells how its download goes. Without one
/// it offers the notes of the update that was just made. `None` with neither.
pub fn update_mark(cx: &App, on_click: ClickHandler) -> Option<Stateful<Div>> {
    let service = UpdateService::global(cx).read(cx);
    let theme = cx.theme();
    let danger = theme.danger;
    let soft = (
        crate::theme::accent_soft(),
        theme.primary,
        crate::theme::accent_soft_press(),
    );
    let Some(release) = service.unskipped_release(cx) else {
        let is_updated = service.updated_from.is_some();
        return is_updated.then(|| mark_chip(tr("What's new").into(), None, soft, None, on_click));
    };
    // (label, icon, (fill, text, hover fill))
    let (text, icon, (bg, fg, hover_bg)) = match service.download {
        Download::Running { percent } => (
            trf!("Downloading {percent}%", percent = percent),
            "icons/download.svg",
            soft,
        ),
        Download::Installing => (tr("Installing\u{2026}").into(), "icons/download.svg", soft),
        // The one state that waits for the user, so it is the loud one.
        Download::Installed { .. } => (
            tr("Restart to update").into(),
            "icons/rotate-cw.svg",
            (theme.primary, theme.primary_foreground, theme.primary_hover),
        ),
        Download::Failed(_) | Download::Done { .. } => (
            tr("Update failed").into(),
            "icons/download.svg",
            (danger.opacity(0.16), danger, danger.opacity(0.24)),
        ),
        Download::Idle => (
            trf!("Update {version}", version = release.version),
            "icons/download.svg",
            soft,
        ),
    };
    let progress = match service.download {
        Download::Running { percent } => Some(f32::from(percent) / 100.),
        _ => None,
    };
    Some(mark_chip(
        text,
        Some(icon),
        (bg, fg, hover_bg),
        progress,
        on_click,
    ))
}

/// The three colours are the fill, the text and the fill under the mouse.
fn mark_chip(
    text: String,
    icon: Option<&'static str>,
    (bg, fg, hover_bg): (Hsla, Hsla, Hsla),
    progress: Option<f32>,
    on_click: ClickHandler,
) -> Stateful<Div> {
    h_flex()
        .id("titlebar-update")
        .tab_button()
        .flex_none()
        .relative()
        .overflow_hidden()
        .h(rems_from_px(24.))
        .px(rems_from_px(8.))
        .gap(rems_from_px(4.))
        .items_center()
        .rounded(rems_from_px(4.))
        .bg(bg)
        .text_size(rems_from_px(11.))
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        // The chip fills up as the download goes.
        .children(progress.map(|done| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(gpui::relative(done))
                .bg(crate::theme::accent_soft_press())
        }))
        .children(icon.map(|icon| {
            Icon::empty()
                .path(icon)
                .size(rems_from_px(11.))
                .text_color(fg)
        }))
        .child(text)
        .on_click(on_click)
}
