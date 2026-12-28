//! The pane right of the host list: what the vault holds for the selected
//! host. It only shows; every action it offers is one the list has too.

use gpui::prelude::*;
use gpui::{div, AnyElement, Context, Div, Entity, SharedString, Window};
use gpui_component::{h_flex, v_flex, ActiveTheme as _, Icon};
use uuid::Uuid;

use super::{
    address_line, host_name, key_chip, online_dot, quiet_icon_button, seam_line, tag_chip,
    HostScope, ServersView, ServersViewEvent,
};
use crate::i18n::tr;
use crate::preferences::Preferences;
use crate::theme as flint_theme;
use crate::trn;
use crate::ui::controls::TabStop as _;
use crate::ui::host_icon::{host_glyph, host_icon};
use crate::ui::server_form::{FormEvent, ServerFormView};
use crate::ui::{rems_from_px, window_chrome};
use crate::vault::{AuthMethod, ServerEntry, ServerEntrySummary};

const TILE: f32 = 40.;
const LABEL_WIDTH: f32 = 76.;

impl ServersView {
    pub(super) fn render_inspector(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let picked = match self.selected.as_slice() {
            [id] => self.all_entries(cx).into_iter().find(|e| e.id == *id),
            _ => None,
        };
        let header = self.inspector_header(picked.as_ref(), window, cx);
        let body = match picked {
            Some(summary) => self.inspector_body(summary, cx),
            None => self.inspector_empty().into_any_element(),
        };
        v_flex()
            .relative()
            .flex_none()
            .w(rems_from_px(flint_theme::inspector_width()))
            .h_full()
            .bg(flint_theme::inspector_background())
            .child(seam_line())
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// The host form in the inspector's slot, wider; `is_covering` when it
    /// takes the whole main area because the list does not fit beside it.
    pub(super) fn render_form_pane(
        &self,
        form: Entity<ServerFormView>,
        is_covering: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = if form.read(cx).is_edit() {
            tr("Edit host")
        } else {
            tr("New host")
        };
        // Covering the list, the pane also holds what the list's title row did.
        let leading = (is_covering && !Preferences::is_sidebar_shown(cx)).then(|| {
            window_chrome::title_leading(
                window,
                cx,
                Box::new(cx.listener(|_, _, _, cx| cx.emit(ServersViewEvent::ToggleSidebar))),
                Some(Box::new(cx.listener(|_, _, _, cx| {
                    cx.emit(ServersViewEvent::OpenCommandPalette)
                }))),
            )
        });
        #[cfg(not(target_os = "macos"))]
        let window_controls = Some(window_chrome::window_controls(window));
        #[cfg(target_os = "macos")]
        let window_controls: Option<Div> = None;
        let close_form = form.clone();
        let header = h_flex()
            .flex_none()
            .h(window_chrome::TITLE_BAR_HEIGHT)
            .when(leading.is_none(), |row| row.pl(rems_from_px(20.)))
            .children(leading)
            .pr(rems_from_px(12.))
            .gap(gpui::px(2.))
            .items_center()
            .child(
                window_chrome::drag_region("form-title-drag")
                    .min_w_0()
                    .flex()
                    .items_center()
                    .text_size(rems_from_px(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(cx.theme().foreground)
                    .child(title),
            )
            .child(
                quiet_icon_button("form-close", "icons/x.svg", tr("Close")).on_click(
                    move |_, _, cx| close_form.update(cx, |_, cx| cx.emit(FormEvent::Cancelled)),
                ),
            )
            .children(window_controls);
        v_flex()
            .relative()
            .map(|pane| {
                if is_covering {
                    pane.flex_1().min_w_0()
                } else {
                    pane.flex_none().w(rems_from_px(flint_theme::form_width()))
                }
            })
            .h_full()
            .bg(flint_theme::inspector_background())
            .child(seam_line())
            .child(header)
            .child(
                // Covering the list, the fields keep a readable column: 520 plus the paddings.
                div()
                    .flex_1()
                    .min_h_0()
                    .when(is_covering, |el| el.max_w(rems_from_px(560.)))
                    .child(form),
            )
            .into_any_element()
    }

    /// Level with the traffic lights: where the host sits, and its controls.
    fn inspector_header(
        &self,
        picked: Option<&ServerEntrySummary>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let crumb = picked.map(|entry| {
            h_flex()
                .min_w_0()
                .gap(rems_from_px(6.))
                .items_center()
                .text_size(rems_from_px(12.))
                .text_color(flint_theme::text_dim())
                .when_some(entry.group_name.clone(), |el, group| {
                    el.child(div().flex_none().child(group)).child(
                        Icon::empty()
                            .path("icons/chevron-right.svg")
                            .size(rems_from_px(11.))
                            .text_color(flint_theme::text_placeholder()),
                    )
                })
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(flint_theme::muted_gray())
                        .child(host_name(entry)),
                )
        });
        let controls = picked.map(|entry| {
            let id = entry.id;
            h_flex()
                .flex_none()
                .gap(gpui::px(2.))
                .child(
                    quiet_icon_button("inspector-edit", "icons/pen-line.svg", tr("Edit")).on_click(
                        cx.listener(move |_, _, _, cx| {
                            cx.emit(ServersViewEvent::EditServerRequested(id))
                        }),
                    ),
                )
                .child(self.row_more_menu(0, id, true, cx))
        });
        #[cfg(not(target_os = "macos"))]
        let window_controls = Some(window_chrome::window_controls(window));
        #[cfg(target_os = "macos")]
        let window_controls: Option<Div> = {
            let _ = window;
            None
        };

        h_flex()
            .relative()
            .flex_none()
            .h(window_chrome::TITLE_BAR_HEIGHT)
            .pl(rems_from_px(20.))
            .pr(rems_from_px(12.))
            .gap(gpui::px(2.))
            .items_center()
            .child(
                window_chrome::drag_region("inspector-title-drag")
                    .min_w_0()
                    .flex()
                    .items_center()
                    .children(crumb),
            )
            .children(controls)
            .child(
                quiet_icon_button(
                    "hide-inspector",
                    "icons/panel-right.svg",
                    tr("Hide details"),
                )
                .on_click(|_, _, cx| {
                    Preferences::update(cx, |prefs| prefs.is_inspector_shown = false)
                }),
            )
            .children(window_controls)
    }

    fn inspector_empty(&self) -> Div {
        let (title, hint): (SharedString, &str) = match self.selected.len() {
            0 => (
                tr("No host selected").into(),
                tr("Pick a host to see its details. Double-click it or press Enter to connect."),
            ),
            count => (
                trn!(count, "{count} host selected", "{count} hosts selected").into(),
                tr("Move or delete them together from the bar above the list."),
            ),
        };
        v_flex()
            .flex_1()
            .px(rems_from_px(32.))
            .items_center()
            .justify_center()
            .gap(rems_from_px(6.))
            .child(
                div()
                    .text_size(rems_from_px(13.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(flint_theme::muted_gray())
                    .child(title),
            )
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(flint_theme::text_dim())
                    .text_center()
                    .child(hint),
            )
    }

    fn inspector_body(&self, summary: ServerEntrySummary, cx: &mut Context<Self>) -> AnyElement {
        let entry = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_entry(summary.id).ok());
        let auth = entry.as_ref().map(|entry| self.auth_label(entry, cx));
        let notes = entry.as_ref().and_then(|entry| entry.notes.clone());
        let snippets = entry.map(|entry| entry.snippets).unwrap_or_default();
        let is_connected = self.is_connected(summary.id);

        v_flex()
            .id("inspector-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(rems_from_px(20.))
            .pt(rems_from_px(12.))
            .pb(rems_from_px(20.))
            .child(self.inspector_identity(&summary, cx))
            .when(is_connected, |el| {
                el.child(
                    h_flex()
                        .mt(rems_from_px(16.))
                        .gap(rems_from_px(8.))
                        .items_center()
                        .text_size(rems_from_px(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(flint_theme::status_online())
                        .child(online_dot())
                        .child(tr("Connected")),
                )
            })
            .child(self.inspector_actions(&summary, cx))
            .child(self.connection_section(&summary, auth, cx))
            .when_some(notes, |el, notes| {
                el.child(section_label(tr("Notes"))).child(
                    div()
                        .text_size(rems_from_px(13.))
                        .text_color(cx.theme().foreground)
                        .child(notes),
                )
            })
            .when(!snippets.is_empty(), |el| {
                el.child(section_label(tr("Snippets")))
                    .children(snippets.iter().map(|snippet| {
                        let first_line = snippet
                            .script
                            .lines()
                            .next()
                            .unwrap_or_default()
                            .to_string();
                        h_flex()
                            .h(rems_from_px(28.))
                            .gap(rems_from_px(10.))
                            .items_center()
                            .text_size(rems_from_px(13.))
                            .child(
                                Icon::empty()
                                    .path("icons/terminal.svg")
                                    .size(rems_from_px(13.))
                                    .text_color(flint_theme::text_dim()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(rems_from_px(110.))
                                    .truncate()
                                    .text_color(cx.theme().foreground)
                                    .child(snippet.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(flint_theme::mono_font())
                                    .font_weight(gpui::FontWeight::NORMAL)
                                    .text_size(rems_from_px(11.))
                                    .text_color(flint_theme::text_dim())
                                    .child(first_line),
                            )
                    }))
            })
            .into_any_element()
    }

    /// The big mark, the name and the login.
    fn inspector_identity(&self, summary: &ServerEntrySummary, cx: &mut Context<Self>) -> Div {
        let id = summary.id;
        h_flex()
            .gap(rems_from_px(12.))
            .items_center()
            .child(host_icon(
                summary.os.as_deref(),
                false,
                gpui::transparent_black(),
                TILE,
            ))
            .child(
                v_flex()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(rems_from_px(17.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(cx.theme().foreground)
                            .child(host_name(summary)),
                    )
                    .child(
                        h_flex()
                            .mt(rems_from_px(2.))
                            .gap(rems_from_px(4.))
                            .items_center()
                            .child(address_line(&summary.username, &summary.host, summary.port))
                            .child(
                                div()
                                    .id("inspector-copy-ssh")
                                    .tab_button()
                                    .flex_none()
                                    .size(rems_from_px(20.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(rems_from_px(4.))
                                    .text_color(flint_theme::text_dim())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(flint_theme::element_hover()))
                                    .tooltip(|window, cx| {
                                        gpui_component::tooltip::Tooltip::new(tr(
                                            "Copy SSH command",
                                        ))
                                        .build(window, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy_ssh_command(id, cx)
                                    }))
                                    .child(
                                        Icon::empty()
                                            .path("icons/copy.svg")
                                            .size(rems_from_px(12.)),
                                    ),
                            ),
                    ),
            )
    }

    /// The one filled button of the screen, and a quiet one beside it.
    fn inspector_actions(&self, summary: &ServerEntrySummary, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (fill, hover, active, ink) = (
            theme.button_primary,
            theme.button_primary_hover,
            theme.button_primary_active,
            theme.button_primary_foreground,
        );
        let fg = theme.foreground;
        let open_entry = summary.clone();
        let id = summary.id;
        h_flex()
            .mt(rems_from_px(16.))
            .gap(rems_from_px(8.))
            .child(
                h_flex()
                    .id("inspector-open")
                    .tab_button()
                    .flex_1()
                    .h(rems_from_px(30.))
                    .pl(rems_from_px(10.))
                    .pr(rems_from_px(5.))
                    .gap(rems_from_px(8.))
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
                        Icon::empty()
                            .path("icons/terminal.svg")
                            .size(rems_from_px(14.))
                            .text_color(ink),
                    )
                    .child(div().flex_1().child(tr("Open terminal")))
                    .child(key_chip("\u{21B5}", ink.opacity(0.08), ink.opacity(0.55)))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(ServersViewEvent::OpenServer(open_entry.clone()))
                    })),
            )
            .child(
                h_flex()
                    .id("inspector-files")
                    .tab_button()
                    .flex_none()
                    .w(rems_from_px(88.))
                    .h(rems_from_px(30.))
                    .gap(rems_from_px(6.))
                    .items_center()
                    .justify_center()
                    .rounded(rems_from_px(flint_theme::row_radius()))
                    .bg(flint_theme::element())
                    .text_size(rems_from_px(13.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(fg)
                    .cursor_pointer()
                    .hover(|s| s.bg(flint_theme::element_hover()))
                    .active(|s| s.bg(flint_theme::element_active()))
                    .child(
                        Icon::empty()
                            .path("icons/folder.svg")
                            .size(rems_from_px(14.))
                            .text_color(flint_theme::muted_gray()),
                    )
                    .child(tr("Files"))
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(ServersViewEvent::OpenFiles(id))),
                    ),
            )
    }

    fn connection_section(
        &self,
        summary: &ServerEntrySummary,
        auth: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> Div {
        let fg = cx.theme().foreground;
        let mono = |text: String| {
            div()
                .min_w_0()
                .truncate()
                .font_family(flint_theme::mono_font())
                .font_weight(gpui::FontWeight::NORMAL)
                .text_color(fg)
                .child(text)
                .into_any_element()
        };
        let plain = |text: SharedString| div().min_w_0().truncate().child(text).into_any_element();
        let group_link = summary.group_name.clone().map(|group| {
            let scope = HostScope::Group(group.clone());
            let accent = flint_theme::accent();
            div()
                .id("inspector-group")
                .tab_button()
                .min_w_0()
                .truncate()
                .text_color(accent)
                .cursor_pointer()
                .hover(|s| s.underline())
                .on_click(cx.listener(move |this, _, _, cx| this.pick_scope(scope.clone(), cx)))
                .child(group)
                .into_any_element()
        });
        let tags = (!summary.tag_names.is_empty()).then(|| {
            h_flex()
                .min_w_0()
                .gap(rems_from_px(4.))
                .overflow_hidden()
                .children(summary.tag_names.iter().map(|tag| tag_chip(tag)))
                .into_any_element()
        });
        let os = summary
            .os
            .clone()
            .filter(|os| !os.trim().is_empty())
            .map(|os| {
                h_flex()
                    .min_w_0()
                    .gap(rems_from_px(6.))
                    .items_center()
                    .child(host_glyph(Some(&os), 13., flint_theme::muted_gray()))
                    .child(div().min_w_0().truncate().child(os))
                    .into_any_element()
            });

        let facts = v_flex()
            .px(rems_from_px(12.))
            .py(rems_from_px(6.))
            .rounded(rems_from_px(card_radius()))
            .bg(flint_theme::card())
            .child(info_row(
                tr("Address"),
                mono(crate::ui::bracket_ipv6(&summary.host)),
            ))
            .child(info_row(tr("Port"), mono(summary.port.to_string())))
            .when(!summary.username.is_empty(), |el| {
                el.child(info_row(tr("User"), mono(summary.username.clone())))
            })
            .children(auth.map(|auth| info_row(tr("Auth"), plain(auth))))
            .children(group_link.map(|link| info_row(tr("Group"), link)))
            .children(tags.map(|tags| info_row(tr("Tags"), tags)))
            .children(os.map(|os| info_row(tr("OS"), os)))
            .children(
                summary
                    .team_name
                    .clone()
                    .map(|team| info_row(tr("Team"), plain(team.into()))),
            );
        v_flex()
            .text_color(fg)
            .child(section_label(tr("Connection")))
            .child(facts)
    }

    /// How the host signs in, by name only: never a secret.
    fn auth_label(&self, entry: &ServerEntry, cx: &Context<Self>) -> SharedString {
        match &entry.auth {
            AuthMethod::Password(_) => tr("Password").into(),
            AuthMethod::Agent => tr("SSH agent").into(),
            AuthMethod::PrivateKey { key_id } => self.key_label(*key_id, cx),
        }
    }

    fn key_label(&self, key_id: Uuid, cx: &Context<Self>) -> SharedString {
        let key = self.vault_state.read(cx).manager().and_then(|vm| {
            vm.get_key(key_id)
                .ok()
                .map(|key| (key.name.clone(), key.key_type.clone()))
        });
        match key {
            Some((name, key_type)) => format!("{key_type} \u{00B7} {name}").into(),
            None => tr("Key").into(),
        }
    }
}

fn section_label(text: &'static str) -> Div {
    div()
        .mt(rems_from_px(24.))
        .mb(rems_from_px(6.))
        .h(rems_from_px(20.))
        .flex()
        .items_center()
        .text_size(rems_from_px(12.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(flint_theme::muted_gray())
        .child(text)
}

fn card_radius() -> f32 {
    flint_theme::control_radius() + 2.
}

fn info_row(label: &'static str, value: AnyElement) -> Div {
    h_flex()
        .h(rems_from_px(28.))
        .items_center()
        .text_size(rems_from_px(12.))
        .child(
            div()
                .flex_none()
                .w(rems_from_px(LABEL_WIDTH))
                .text_color(flint_theme::muted_gray())
                .child(label),
        )
        .child(h_flex().flex_1().min_w_0().items_center().child(value))
}
