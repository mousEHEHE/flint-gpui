//! The rows over the host cards, with everything where Termius has it: a wide
//! search field that also connects, then "New host", the terminal and the tags.

use super::*;

const FIELD_HEIGHT: f32 = 32.;

impl ServersView {
    /// `pane_width` as for [`ServersView::toolbar`].
    pub(super) fn card_toolbar(
        &self,
        host_count: usize,
        group: Option<Uuid>,
        all_tags: &[String],
        pane_width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let has_pane = pane_width > 0.;
        // One filled button on screen, as in `toolbar`.
        let has_other_primary = host_count == 0 || self.form.is_some() || has_pane;
        let has_terminal = Preferences::is_local_terminal_shown(cx);
        let terminal = has_terminal.then(|| {
            controls::quiet_button("cards-terminal", tr("Terminal"))
                .icon(Icon::new(IconName::SquareTerminal))
                .tooltip(tr("Local terminal"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ServersViewEvent::OpenLocalTerminal)))
        });
        let tags = (!all_tags.is_empty()).then(|| self.filter_tabs(None, &[], all_tags, cx));
        let buttons = h_flex()
            .flex_none()
            .w_full()
            .px(rems_from_px(16.))
            .pt(rems_from_px(10.))
            .gap(rems_from_px(8.))
            .items_center()
            .child(self.add_host_split(has_other_primary, cx))
            .children(terminal)
            .child(div().flex_1())
            .children(tags)
            .children(self.render_sync_button(cx));
        v_flex()
            .flex_none()
            .w_full()
            .child(self.search_row(has_pane, window, cx))
            .child(buttons)
            .children(self.group_path(group, cx))
            .into_any_element()
    }

    /// The first row is the window's title bar while the tabs are in the sidebar.
    fn search_row(&self, has_pane: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        let is_focused = self
            .search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let is_tabs_on_top = Preferences::is_tabs_on_top(cx);
        let leading = window_chrome::has_leading(cx).then(|| {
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
        .filter(|_| !is_tabs_on_top);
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
        let can_connect = self.typed_address(cx).is_some();
        let connect = h_flex()
            .id("cards-connect")
            .flex_none()
            .h(rems_from_px(24.))
            .px(rems_from_px(10.))
            .items_center()
            .rounded(rems_from_px(flint_theme::row_radius()))
            .text_size(rems_from_px(12.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .map(|el| match can_connect {
                true => el
                    .tab_button()
                    .cursor_pointer()
                    .bg(flint_theme::accent_soft())
                    .text_color(flint_theme::accent())
                    .hover(|s| s.opacity(0.8))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(row) = this.typed_address(cx) {
                            cx.emit(ServersViewEvent::QuickConnect(row.target));
                        }
                    })),
                false => el.text_color(flint_theme::text_dim()),
            })
            .child(tr("Connect"));
        let field = h_flex()
            .flex_1()
            .min_w_0()
            .h(rems_from_px(FIELD_HEIGHT))
            .pl(rems_from_px(10.))
            .pr(rems_from_px(4.))
            .gap(rems_from_px(8.))
            .items_center()
            .rounded(rems_from_px(flint_theme::control_radius()))
            .bg(flint_theme::field())
            .border(rems_from_px(flint_theme::border_width().max(1.)))
            .border_color(match is_focused {
                true => flint_theme::accent(),
                false => flint_theme::field_border(),
            })
            .child(
                Icon::new(IconName::Search)
                    .size(rems_from_px(14.))
                    .text_color(flint_theme::text_dim()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.search_input).appearance(false).px_0()),
            )
            .child(connect);
        h_flex()
            .flex_none()
            .w_full()
            .h(window_chrome::TITLE_BAR_HEIGHT)
            .pr(rems_from_px(12.))
            .gap(rems_from_px(8.))
            .items_center()
            .child(match leading {
                Some(leading) => window_chrome::title_margin(Some(leading)),
                // Level with the cards.
                None => div().flex_none().w(rems_from_px(8.)),
            })
            .child(field)
            // The tab bar moves the window; without it this row has to.
            .when(!is_tabs_on_top, |row| {
                let drag = window_chrome::drag_region("cards-title-drag");
                row.child(drag.flex_none().w(rems_from_px(64.)))
            })
            .children(update_mark)
            .children(show_inspector)
            .children(window_controls)
    }

    /// "New host" with the other ways to get hosts behind its arrow.
    fn add_host_split(&self, has_other_primary: bool, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (fill, hover, active, ink) = match has_other_primary {
            true => (
                flint_theme::element(),
                flint_theme::element_hover(),
                flint_theme::element_active(),
                theme.foreground,
            ),
            false => (
                theme.button_primary,
                theme.button_primary_hover,
                theme.button_primary_active,
                theme.button_primary_foreground,
            ),
        };
        let radius = rems_from_px(flint_theme::row_radius());
        let part = move |id: &'static str| {
            h_flex()
                .id(id)
                .tab_button()
                .flex_none()
                .h(rems_from_px(28.))
                .items_center()
                .bg(fill)
                .text_color(ink)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(active))
        };
        let add = part("cards-new-host")
            .pl(rems_from_px(9.))
            .pr(rems_from_px(10.))
            .gap(rems_from_px(6.))
            .rounded_l(radius)
            .text_size(rems_from_px(13.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .child(Icon::new(IconName::Plus).size(rems_from_px(14.)))
            .child(tr("New host"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ServersViewEvent::AddServerRequested)));
        let arrow = part("cards-new-host-more")
            .w(rems_from_px(24.))
            .justify_center()
            .rounded_r(radius)
            .child(Icon::new(IconName::ChevronDown).size(rems_from_px(12.)))
            .on_click(cx.listener(|this, _, _, cx| {
                // The press that closed the menu must not open it again.
                let was_open = this
                    .add_menu_dismissed_at
                    .take()
                    .is_some_and(|at| at.elapsed() < Duration::from_millis(200));
                this.is_add_menu_open = !was_open && !this.is_add_menu_open;
                cx.notify();
            }));
        let mut items = vec![ContextMenuItem::new(
            "cards-import",
            tr("Import hosts"),
            cx.listener(|this, _, _, cx| {
                this.is_add_menu_open = false;
                cx.emit(ServersViewEvent::ImportRequested);
                cx.notify();
            }),
        )
        .icon("icons/download.svg")];
        if is_termius_found(cx) {
            items.push(
                ContextMenuItem::new(
                    "cards-import-termius",
                    tr("Import from Termius"),
                    cx.listener(|this, _, _, cx| {
                        this.is_add_menu_open = false;
                        cx.emit(ServersViewEvent::TermiusImportRequested);
                        cx.notify();
                    }),
                )
                .icon("icons/download.svg"),
            );
        }
        let menu = PopoverMenu::new("cards-new-host-menu", self.is_add_menu_open, arrow)
            .anchor(Anchor::TopLeft)
            .items(items)
            .on_dismiss(cx.listener(|this, _, _, cx| {
                this.add_menu_dismissed_at = Some(Instant::now());
                this.is_add_menu_open = false;
                cx.notify();
            }));
        h_flex()
            .flex_none()
            .gap(rems_from_px(1.))
            .child(add)
            .child(menu)
    }

    /// The way back from inside a folder.
    fn group_path(&self, group: Option<Uuid>, cx: &mut Context<Self>) -> Option<Div> {
        let HostScope::Group(path) = &self.scope else {
            return None;
        };
        let all = h_flex()
            .id("cards-all-hosts")
            .tab_button()
            .cursor_pointer()
            .text_color(flint_theme::accent())
            .hover(|s| s.opacity(0.8))
            .child(tr("All hosts"))
            .on_click(cx.listener(|this, _, _, cx| this.show_all(cx)));
        let name = div().id("cards-group").min_w_0().child(path.clone());
        Some(
            h_flex()
                .flex_none()
                .px(rems_from_px(16.))
                .pt(rems_from_px(12.))
                .gap(rems_from_px(6.))
                .items_center()
                .text_size(rems_from_px(13.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(flint_theme::text())
                .child(all)
                .child(
                    Icon::new(IconName::ChevronRight)
                        .size(rems_from_px(12.))
                        .text_color(flint_theme::text_dim()),
                )
                .child(self.with_group_menu(name, group, cx)),
        )
    }
}
