use gpui::prelude::*;
use gpui::{div, px, App, Context, SharedString, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    dialog::{DialogAction, DialogFooter, DialogHeader, DialogTitle},
    h_flex, v_flex, Icon, IconName, WindowExt as _,
};
use uuid::Uuid;

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::trf;
use crate::ui::dialog_chrome;
use crate::ui::{rems_from_px, scaled_px};
use crate::vault::{
    ProxyAuth, ProxyChoice, ProxyDefSummary, ProxyKind, ProxyMode, ProxyRouting, ServerEntrySummary,
};

use super::common::{back_button, field_label, list_title, row};
use super::trash_pane::KEPT_NOTE;
use super::view::{SettingsMode, SettingsView};
use crate::ui::controls::{self, group, page_title, Choice, TabStop};

/// Whether the proxy editor is creating a new profile or editing an existing one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ProxyEditorMode {
    Add,
    Edit(Uuid),
}

/// The proxy the global rule gives a host. `None` = a direct connection.
pub(crate) fn rule_proxy<'a>(
    host: Uuid,
    routing: &ProxyRouting,
    proxies: &'a [ProxyDefSummary],
) -> Option<&'a ProxyDefSummary> {
    let in_set = routing.server_set.contains(&host);
    let applies = match routing.mode {
        ProxyMode::AllExcept => !in_set,
        ProxyMode::OnlySelected => in_set,
    };
    let default = routing.default_proxy.filter(|_| applies)?;
    proxies.iter().find(|proxy| proxy.id == default)
}

impl SettingsView {
    fn enter_add_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.proxy_editor_mode = ProxyEditorMode::Add;
        self.proxy_kind = ProxyKind::Socks5;
        for input in [
            &self.proxy_name,
            &self.proxy_host,
            &self.proxy_port,
            &self.proxy_user,
            &self.proxy_pass,
        ] {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.proxy_error = None;
        self.mode = SettingsMode::ProxyEditor;
        self.initial_editor = self.editor_values(cx);
        cx.notify();
    }

    fn enter_edit_proxy(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let data = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_proxy(id).ok())
            .map(|p| {
                (
                    p.name.clone(),
                    p.kind,
                    p.host.clone(),
                    p.port,
                    p.auth.clone(),
                )
            });
        let Some((name, kind, host, port, auth)) = data else {
            return;
        };
        self.proxy_editor_mode = ProxyEditorMode::Edit(id);
        self.proxy_kind = kind;
        self.proxy_name.update(cx, |s, cx| {
            s.set_value(SharedString::from(name), window, cx)
        });
        self.proxy_host.update(cx, |s, cx| {
            s.set_value(SharedString::from(host), window, cx)
        });
        self.proxy_port.update(cx, |s, cx| {
            s.set_value(SharedString::from(port.to_string()), window, cx)
        });
        let (user, pass) = auth.map(|a| (a.username, a.password)).unwrap_or_default();
        self.proxy_user.update(cx, |s, cx| {
            s.set_value(SharedString::from(user), window, cx)
        });
        self.proxy_pass.update(cx, |s, cx| {
            s.set_value(SharedString::from(pass), window, cx)
        });
        self.proxy_error = None;
        self.mode = SettingsMode::ProxyEditor;
        self.initial_editor = self.editor_values(cx);
        cx.notify();
    }

    fn close_proxy_editor(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.mode = SettingsMode::ProxyList;
        self.proxy_error = None;
        cx.notify();
    }

    fn save_proxy(&mut self, cx: &mut Context<Self>) {
        let name = self.proxy_name.read(cx).value().trim().to_string();
        let host = self.proxy_host.read(cx).value().trim().to_string();
        let host = crate::ssh_target::web_link_host(&host).unwrap_or(host);
        let port_str = self.proxy_port.read(cx).value().trim().to_string();
        let user = self.proxy_user.read(cx).value().to_string();
        let pass = self.proxy_pass.read(cx).value().to_string();

        if name.is_empty() {
            self.proxy_error = Some(tr("Name is required.").to_string());
            cx.notify();
            return;
        }
        if host.is_empty() {
            self.proxy_error = Some(tr("Host is required.").to_string());
            cx.notify();
            return;
        }
        let port: u16 = match port_str.parse() {
            Ok(p) if p >= 1 => p,
            _ => {
                self.proxy_error =
                    Some(tr("Port must be a number between 1 and 65535.").to_string());
                cx.notify();
                return;
            }
        };
        let auth = if user.is_empty() && pass.is_empty() {
            None
        } else {
            Some(ProxyAuth {
                username: user,
                password: pass,
            })
        };
        let kind = self.proxy_kind;
        let mode = self.proxy_editor_mode;

        let result = self.vault_state.update(cx, |vs, _| {
            vs.manager_mut().map(|vm| match mode {
                ProxyEditorMode::Add => vm.add_proxy(name, kind, host, port, auth).map(|_| ()),
                ProxyEditorMode::Edit(id) => vm.update_proxy(id, name, kind, host, port, auth),
            })
        });
        match result {
            Some(Ok(())) => {
                self.mode = SettingsMode::ProxyList;
                self.proxy_error = None;
            }
            Some(Err(e)) => self.proxy_error = Some(trf!("Failed to save: {e}", e = tr_error(&e))),
            None => self.proxy_error = Some(tr("Vault is locked.").to_string()),
        }
        cx.notify();
    }

    fn confirm_delete_proxy(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_proxy(id).ok())
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let question = trf!(
            "Delete proxy \"{name}\"? Hosts routed through it will fall back to a direct \
             connection.",
            name = name
        );
        let msg = format!("{question} {}", tr(KEPT_NOTE));
        let weak = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (w2, m2) = (weak.clone(), msg.clone());
            dialog_chrome(dialog).w(scaled_px(px(380.), cx)).child(
                v_flex()
                    .p(rems_from_px(12.))
                    .gap(rems_from_px(8.))
                    .child(DialogHeader::new().child(DialogTitle::new().child(tr("Delete proxy"))))
                    .child(div().text_sm().child(m2))
                    .child(
                        DialogFooter::new().child(
                            DialogAction::new().child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("proxy-del-cancel")
                                            .ghost()
                                            .child(tr("Cancel"))
                                            .on_click(|_, window, cx| window.close_dialog(cx)),
                                    )
                                    .child(
                                        Button::new("proxy-del-confirm")
                                            .danger()
                                            .child(tr("Delete"))
                                            .on_click(move |_, window, cx| {
                                                w2.update(cx, |this, cx| {
                                                    let result =
                                                        this.vault_state.update(cx, |vs, _| {
                                                            vs.manager_mut()
                                                                .map(|vm| vm.delete_proxy(id))
                                                        });
                                                    if let Some(Err(e)) = result {
                                                        tracing::error!(
                                                            ?e,
                                                            "failed to delete proxy"
                                                        );
                                                    }
                                                    cx.notify();
                                                })
                                                .ok();
                                                window.close_dialog(cx);
                                            }),
                                    ),
                            ),
                        ),
                    ),
            )
        });
    }

    /// Read the current routing, apply `f`, and persist it.
    fn update_routing(&mut self, f: impl FnOnce(&mut ProxyRouting), cx: &mut Context<Self>) {
        let Some(mut routing) = self
            .vault_state
            .read(cx)
            .manager()
            .map(|vm| vm.proxy_routing().clone())
        else {
            return;
        };
        f(&mut routing);
        let result = self.vault_state.update(cx, |vs, _| {
            vs.manager_mut().map(|vm| vm.set_proxy_routing(routing))
        });
        if let Some(Err(e)) = result {
            tracing::error!(?e, "failed to save proxy routing");
        }
        cx.notify();
    }

    fn set_server_proxy_choice(&mut self, id: Uuid, choice: ProxyChoice, cx: &mut Context<Self>) {
        let result = self.vault_state.update(cx, |vs, _| {
            vs.manager_mut()
                .map(|vm| vm.set_entry_proxy_choice(id, choice))
        });
        if let Some(Err(e)) = result {
            tracing::error!(?e, ?id, "failed to save the proxy choice of a host");
        }
        cx.notify();
    }

    pub(super) fn render_proxy(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let (proxies, routing, mut servers) = {
            let vs = self.vault_state.read(cx);
            match vs.manager() {
                Some(vm) => (
                    vm.list_proxies(),
                    vm.proxy_routing().clone(),
                    vm.list_entries().unwrap_or_default(),
                ),
                None => (Vec::new(), ProxyRouting::default(), Vec::new()),
            }
        };
        servers.sort_by_key(|a| a.label.to_lowercase());

        let header = controls::title_row(list_title(tr("Proxies"), proxies.len())).child(
            controls::primary_button("add-proxy-btn", tr("Add proxy"))
                .icon(IconName::Plus)
                .on_click(cx.listener(|this, _, window, cx| this.enter_add_proxy(window, cx))),
        );

        let profile_rows: gpui::AnyElement = if proxies.is_empty() {
            let text = tr("No proxies yet. Add one to route hosts through it.");
            group("", vec![controls::list_empty(text).into_any_element()]).into_any_element()
        } else {
            let rows = proxies
                .iter()
                .enumerate()
                .map(|(ix, proxy)| self.render_proxy_row(ix, proxy, cx).into_any_element())
                .collect();
            group("", rows).into_any_element()
        };

        // Routing controls only make sense once a proxy exists.
        let routing_section = (!proxies.is_empty())
            .then(|| self.render_proxy_routing(&proxies, &routing, &servers, cx));

        controls::page(
            "proxy-page",
            header,
            v_flex().child(profile_rows).children(routing_section),
        )
        .track_scroll(&self.page_scroll)
    }

    fn render_proxy_row(
        &self,
        ix: usize,
        proxy: &ProxyDefSummary,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = proxy.id;
        let mut address = format!(
            "{} \u{b7} {}:{}",
            proxy.kind.display_label(),
            proxy.host,
            proxy.port
        );
        if proxy.has_auth {
            address += &format!(" \u{b7} {}", tr("auth"));
        }
        let edit = controls::icon_button(
            SharedString::from(format!("proxy-edit-{id}")),
            Icon::empty().path("icons/pen-line.svg"),
            false,
            cx,
        )
        .on_click(cx.listener(move |this, _, window, cx| this.enter_edit_proxy(id, window, cx)));
        let delete = controls::icon_button(
            SharedString::from(format!("proxy-del-{id}")),
            Icon::empty().path("icons/trash.svg"),
            true,
            cx,
        )
        .on_click(
            cx.listener(move |this, _, window, cx| this.confirm_delete_proxy(id, window, cx)),
        );
        controls::list_row(("proxy-row", ix), false)
            .child(controls::list_name(proxy.name.clone()))
            .child(controls::list_mono(address))
            .child(controls::row_actions(false).child(edit).child(delete))
    }

    fn render_proxy_routing(
        &self,
        proxies: &[ProxyDefSummary],
        routing: &ProxyRouting,
        servers: &[ServerEntrySummary],
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let default_choices = std::iter::once(Choice::new(
            tr("None"),
            routing.default_proxy.is_none(),
            self.routing_setter(|r| r.default_proxy = None, cx),
        ))
        .chain(proxies.iter().map(|p| {
            let pid = p.id;
            Choice::new(
                p.name.clone(),
                routing.default_proxy == Some(pid),
                self.routing_setter(move |r| r.default_proxy = Some(pid), cx),
            )
        }))
        .collect();

        let view = cx.entity().downgrade();
        let mode_control = controls::segmented(
            "proxy-mode",
            vec![
                (ProxyMode::AllExcept, tr("All hosts except selected").into()),
                (ProxyMode::OnlySelected, tr("Selected hosts only").into()),
            ],
            Some(routing.mode),
            move |mode, _, cx| {
                view.update(cx, |this, cx| this.update_routing(|r| r.mode = mode, cx))
                    .ok();
            },
        );

        let server_rows = if servers.is_empty() {
            vec![controls::list_empty(tr("No hosts saved yet")).into_any_element()]
        } else {
            servers
                .iter()
                .enumerate()
                .map(|(ix, server)| {
                    self.render_proxy_host_row(ix, server, proxies, routing, cx)
                        .into_any_element()
                })
                .collect()
        };

        v_flex()
            .child(group(
                tr("Routing"),
                vec![
                    row(
                        tr("Default proxy"),
                        None,
                        self.dropdown("proxy-default", default_choices, cx),
                    )
                    .into_any_element(),
                    row(tr("Use the default proxy for"), None, mode_control).into_any_element(),
                ],
            ))
            .child(group(
                trf!("Hosts \u{b7} {count}", count = servers.len()),
                server_rows,
            ))
            .into_any_element()
    }

    fn render_proxy_host_row(
        &self,
        ix: usize,
        server: &ServerEntrySummary,
        proxies: &[ProxyDefSummary],
        routing: &ProxyRouting,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = server.id;
        let choice = server.proxy;
        let in_set = routing.server_set.contains(&id);
        let is_rule = choice == ProxyChoice::Default;

        // Effective proxy after the override + global rule.
        let effective: Option<&ProxyDefSummary> = match choice {
            ProxyChoice::Direct => None,
            ProxyChoice::Use(pid) => proxies.iter().find(|p| p.id == pid),
            ProxyChoice::Default => rule_proxy(id, routing, proxies),
        };
        let badge_text = match effective {
            Some(p) => trf!("via {name}", name = p.name),
            None => tr("direct").to_string(),
        };

        // The checkbox only matters while the row follows the rule: an
        // override wins over it.
        let checkbox = controls::checkbox(("srv-chk", ix), in_set, !is_rule)
            .when(is_rule, TabStop::tab_stop_ring)
            .on_click(cx.listener(move |this, _, _, cx| {
                if !is_rule {
                    return;
                }
                this.update_routing(
                    move |r| {
                        if let Some(pos) = r.server_set.iter().position(|x| *x == id) {
                            r.server_set.remove(pos);
                        } else {
                            r.server_set.push(id);
                        }
                    },
                    cx,
                )
            }));

        let override_choices = [
            (tr("Rule"), ProxyChoice::Default),
            (tr("Direct"), ProxyChoice::Direct),
        ]
        .into_iter()
        .map(|(label, value)| (SharedString::from(label), value))
        .chain(
            proxies
                .iter()
                .map(|p| (p.name.clone().into(), ProxyChoice::Use(p.id))),
        )
        .map(|(label, value)| {
            let view = cx.entity().downgrade();
            Choice::new(label, choice == value, move |_, cx| {
                view.update(cx, |this, cx| this.set_server_proxy_choice(id, value, cx))
                    .ok();
            })
        })
        .collect();

        // A host without a name goes by its address.
        let name = if server.label.is_empty() {
            server.host.clone()
        } else {
            server.label.clone()
        };
        controls::list_row(("srv-row", ix), false)
            .child(checkbox)
            .child(controls::list_name(name))
            .child(controls::list_mono(format!(
                "{}@{}",
                server.username, server.host
            )))
            .when(is_rule, |el| el.child(controls::list_meta(badge_text)))
            .child(
                // As wide as most names, so that the texts before it stand in a column.
                h_flex()
                    .flex_none()
                    .min_w(rems_from_px(110.))
                    .justify_end()
                    .child(self.dropdown(format!("proxy-override-{id}"), override_choices, cx)),
            )
    }

    /// A dropdown action that changes the proxy routing.
    fn routing_setter(
        &self,
        change: impl Fn(&mut ProxyRouting) + 'static,
        cx: &mut Context<Self>,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let view = cx.entity().downgrade();
        let change = std::rc::Rc::new(change);
        move |_, cx| {
            let change = change.clone();
            view.update(cx, |this, cx| this.update_routing(move |r| change(r), cx))
                .ok();
        }
    }

    pub(super) fn render_proxy_editor(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.proxy_editor_mode {
            ProxyEditorMode::Add => tr("Add proxy"),
            ProxyEditorMode::Edit(_) => tr("Edit proxy"),
        };
        let view = cx.entity().downgrade();

        let fields = v_flex()
            .max_w(rems_from_px(420.))
            .gap(rems_from_px(8.))
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label(tr("Name"), cx))
                    .child(controls::text_field(&self.proxy_name)),
            )
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label(tr("Type"), cx))
                    .child(h_flex().child(controls::segmented(
                        "proxy-kind",
                        vec![
                            (ProxyKind::Socks5, "SOCKS5".into()),
                            (ProxyKind::Http, "HTTP".into()),
                        ],
                        Some(self.proxy_kind),
                        move |kind, _, cx| {
                            view.update(cx, |this, cx| {
                                this.proxy_kind = kind;
                                cx.notify();
                            })
                            .ok();
                        },
                    ))),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap(rems_from_px(6.))
                            .child(field_label(tr("Host"), cx))
                            .child(controls::text_field(&self.proxy_host)),
                    )
                    .child(
                        v_flex()
                            .w(rems_from_px(110.))
                            .gap(rems_from_px(6.))
                            .child(field_label(tr("Port"), cx))
                            .child(controls::text_field(&self.proxy_port)),
                    ),
            )
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label(tr("Username (optional)"), cx))
                    .child(controls::text_field(&self.proxy_user)),
            )
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label(tr("Password (optional)"), cx))
                    .child(controls::text_field(&self.proxy_pass).mask_toggle()),
            )
            .children(
                self.proxy_error
                    .as_ref()
                    .map(|msg| controls::error_text(msg.clone(), cx)),
            );
        let footer = controls::dialog_footer(
            controls::quiet_button("proxy-cancel", tr("Cancel")).on_click(cx.listener(
                |this, _, window, cx| this.leave_editor_for(window, cx, Self::close_proxy_editor),
            )),
            controls::primary_button("proxy-save", tr("Save"))
                .on_click(cx.listener(|this, _, _, cx| this.save_proxy(cx))),
        );

        let head = controls::title_row(
            h_flex()
                .gap(rems_from_px(8.))
                .items_center()
                .child(back_button(
                    "proxy-back",
                    cx.listener(|this, _, window, cx| {
                        this.leave_editor_for(window, cx, Self::close_proxy_editor)
                    }),
                    cx,
                ))
                .child(page_title(title)),
        );
        controls::page(
            "proxy-editor",
            head,
            v_flex()
                .child(group("", vec![controls::block(fields).into_any_element()]))
                .child(footer.mt(rems_from_px(16.))),
        )
    }
}
