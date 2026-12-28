use gpui::prelude::*;
use gpui::{App, Context, SharedString, Window};
use gpui_component::{h_flex, v_flex, ActiveTheme as _, Icon, IconName};
use uuid::Uuid;

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::trf;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::rems_from_px;
use crate::vault::{
    ProxyAuth, ProxyChoice, ProxyDefSummary, ProxyKind, ProxyMode, ProxyRouting,
    ServerEntrySummary, VaultError, VaultManager,
};

use super::common::{back_button, field_label, list_title, row};
use super::trash_pane::KEPT_NOTE;
use super::view::{SettingsMode, SettingsView};
use super::SettingsSection;
use crate::ui::controls::{self, group, page_title, Choice};
use crate::ui::server_form::proxy_choices;
use crate::ui::servers_view::{host_name, natural_key};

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

/// What a host's menu shows. Older versions and the phone list hosts in `server_set`, which
/// turns the rule around for them.
fn shown_choice(host: Uuid, choice: ProxyChoice, routing: &ProxyRouting) -> ProxyChoice {
    if choice != ProxyChoice::Default || !routing.server_set.contains(&host) {
        return choice;
    }
    match (routing.mode, routing.default_proxy) {
        (ProxyMode::OnlySelected, Some(proxy)) => ProxyChoice::Use(proxy),
        _ => ProxyChoice::Direct,
    }
}

/// The listed hosts keep their route: each list is the other mode's default.
fn set_mode(routing: &mut ProxyRouting, mode: ProxyMode) {
    if routing.mode != mode {
        routing.mode = mode;
        routing.server_set.clear();
    }
}

/// Stores the choice and takes the host off the old list. The order matters if the second save
/// fails: a host must not go direct when a proxy was picked.
fn save_choice(vm: &mut VaultManager, host: Uuid, choice: ProxyChoice) -> Result<(), VaultError> {
    if choice != ProxyChoice::Default {
        vm.set_entry_proxy_choice(host, choice)?;
    }
    if vm.proxy_routing().server_set.contains(&host) {
        let mut routing = vm.proxy_routing().clone();
        routing.server_set.retain(|listed| *listed != host);
        vm.set_proxy_routing(routing)?;
    }
    vm.set_entry_proxy_choice(host, choice)
}

/// Stands in the menu for a proxy that is gone; the connection is direct.
fn missing_choice(proxy: Option<Uuid>, proxies: &[ProxyDefSummary]) -> Option<Choice> {
    let id = proxy?;
    let is_known = proxies.iter().any(|proxy| proxy.id == id);
    (!is_known).then(|| Choice::new(tr("(missing proxy)"), true, |_, _| {}))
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
        let question = Question {
            title: tr("Delete proxy").into(),
            message: msg.into(),
            preview: None,
            confirm_label: tr("Delete").into(),
            is_danger: true,
        };
        let this = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |_, cx| {
            this.update(cx, |this, cx| {
                this.proxy_error = this.change_vault("delete proxy", |vm| vm.delete_proxy(id), cx);
                cx.notify();
            })
            .ok();
        });
    }

    /// Read the current routing, apply `f`, and persist it.
    fn update_routing(&mut self, f: impl FnOnce(&mut ProxyRouting), cx: &mut Context<Self>) {
        let change = |vm: &mut VaultManager| {
            let mut routing = vm.proxy_routing().clone();
            f(&mut routing);
            vm.set_proxy_routing(routing)
        };
        self.proxy_error = self.change_vault("save proxy routing", change, cx);
        cx.notify();
    }

    fn set_server_proxy_choice(&mut self, id: Uuid, choice: ProxyChoice, cx: &mut Context<Self>) {
        let change = |vm: &mut VaultManager| save_choice(vm, id, choice);
        self.proxy_error = self.change_vault("save the proxy of a host", change, cx);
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
        servers.sort_by_cached_key(|server| natural_key(&host_name(server)));

        let title = controls::title_row(list_title(tr("Proxies"), proxies.len()));
        let add = controls::primary_button("add-proxy-btn", tr("Add proxy"))
            .icon(IconName::Plus)
            .on_click(cx.listener(|this, _, window, cx| this.enter_add_proxy(window, cx)));

        let (header, profile_rows) = if proxies.is_empty() {
            let empty = controls::empty_state(
                SettingsSection::Network.icon(),
                tr("No proxies yet"),
                tr("Add one to route hosts through it."),
                vec![add.into_any_element()],
            );
            (title, group("", vec![empty.into_any_element()]))
        } else {
            let rows = proxies
                .iter()
                .enumerate()
                .map(|(ix, proxy)| self.render_proxy_row(ix, proxy, cx).into_any_element())
                .collect();
            (title.child(add), group("", rows))
        };

        let error = self
            .proxy_error
            .clone()
            .map(|error| controls::error_text(error, cx).mt(rems_from_px(12.)));

        // Routing controls only make sense once a proxy exists.
        let routing_section = (!proxies.is_empty())
            .then(|| self.render_proxy_routing(&proxies, &routing, &servers, cx));

        controls::page(
            "proxy-page",
            header,
            v_flex()
                .children(error)
                .child(profile_rows)
                .children(routing_section),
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
        .chain(missing_choice(routing.default_proxy, proxies))
        .collect();

        let view = cx.entity().downgrade();
        let mode_control = controls::segmented(
            "proxy-mode",
            vec![
                (ProxyMode::AllExcept, tr("Default proxy").into()),
                (ProxyMode::OnlySelected, tr("Direct").into()),
            ],
            Some(routing.mode),
            move |mode, _, cx| {
                view.update(cx, |this, cx| {
                    this.update_routing(|r| set_mode(r, mode), cx)
                })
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
                    row(tr("Hosts without their own choice"), None, mode_control)
                        .into_any_element(),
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
        let shown = shown_choice(id, server.proxy, routing);
        let by_rule = rule_proxy(Uuid::nil(), routing, proxies);
        let missing = match shown {
            ProxyChoice::Use(proxy) => missing_choice(Some(proxy), proxies),
            _ => None,
        };
        let is_missing = missing.is_some();
        let choices = proxy_choices(by_rule, proxies)
            .into_iter()
            .map(|(value, label)| {
                let view = cx.entity().downgrade();
                Choice::new(label, value == shown, move |_, cx| {
                    view.update(cx, |this, cx| this.set_server_proxy_choice(id, value, cx))
                        .ok();
                })
            })
            .chain(missing)
            .collect();

        controls::list_row(("srv-row", ix), false)
            .child(controls::list_name(host_name(server)))
            .child(controls::list_mono(format!(
                "{}@{}",
                server.username, server.host
            )))
            .children(self.other_way(id, cx).map(controls::list_meta))
            .when(is_missing, |el| {
                el.child(controls::list_meta(tr("direct")).text_color(cx.theme().danger))
            })
            .child(
                // As wide as most names, so that the texts before it stand in a column.
                h_flex()
                    .flex_none()
                    .min_w(rems_from_px(110.))
                    .justify_end()
                    .child(self.dropdown(format!("proxy-override-{id}"), choices, cx)),
            )
    }

    /// What a connection to the host uses instead of the proxy in its row.
    fn other_way(&self, host: Uuid, cx: &App) -> Option<String> {
        let vault = self.vault_state.read(cx).manager()?;
        let entry = vault.get_entry(host).ok()?;
        if let Some(jump) = entry.jump_host {
            let jump = vault.get_entry(jump).ok()?;
            return Some(trf!("Through {name}", name = host_name(&(&jump).into())));
        }
        let command = entry.proxy_command.unwrap_or_default();
        (!command.trim().is_empty()).then(|| "ProxyCommand".to_string())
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
            .gap(rems_from_px(8.))
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label(tr("Name")))
                    .child(controls::text_field(&self.proxy_name)),
            )
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label(tr("Type")))
                    .child(
                        h_flex().child(
                            controls::segmented(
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
                            )
                            .h(controls::field_height()),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap(rems_from_px(6.))
                            .child(field_label(tr("Host")))
                            .child(controls::text_field(&self.proxy_host)),
                    )
                    .child(
                        v_flex()
                            .w(rems_from_px(110.))
                            .gap(rems_from_px(6.))
                            .child(field_label(tr("Port")))
                            .child(controls::text_field(&self.proxy_port)),
                    ),
            )
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label(tr("Username (optional)")))
                    .child(controls::text_field(&self.proxy_user)),
            )
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(field_label(tr("Password (optional)")))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::format::KdfParams;
    use crate::vault::AuthMethod;
    use secrecy::SecretString;

    /// A vault with a proxy "Office" by default and a host with `choice`.
    fn vault_with(
        choice: ProxyChoice,
        mode: ProxyMode,
        is_listed: bool,
    ) -> (tempfile::TempDir, VaultManager, Uuid) {
        let dir = tempfile::tempdir().unwrap();
        let password = SecretString::new("pw".into());
        let kdf = KdfParams {
            m_cost: 256,
            t_cost: 1,
            p_cost: 1,
        };
        let (mut vm, _) =
            VaultManager::create_with_params(&dir.path().join("v"), &password, kdf).unwrap();
        let office = vm.add_proxy("Office".into(), ProxyKind::Socks5, "p".into(), 1080, None);
        let mut entry = crate::ui::host_sharing::tests::entry(AuthMethod::Agent);
        entry.proxy = choice;
        let host = entry.id;
        vm.add_entry(entry).unwrap();
        vm.set_proxy_routing(ProxyRouting {
            default_proxy: Some(office.unwrap()),
            mode,
            server_set: is_listed.then_some(host).into_iter().collect(),
        })
        .unwrap();
        (dir, vm, host)
    }

    fn route(vm: &VaultManager, host: Uuid) -> Option<String> {
        vm.resolve_proxy_for(host).map(|proxy| proxy.name.clone())
    }

    #[test]
    fn switching_the_rule_keeps_the_route_of_listed_hosts() {
        use ProxyMode::{AllExcept, OnlySelected};
        for (from, to, expected) in [
            (AllExcept, OnlySelected, None),
            (OnlySelected, AllExcept, Some("Office")),
            // The segment that is on already changes nothing.
            (AllExcept, AllExcept, None),
        ] {
            let (_dir, mut vm, host) = vault_with(ProxyChoice::Default, from, true);
            assert_eq!(route(&vm, host).as_deref(), expected);
            let mut routing = vm.proxy_routing().clone();
            set_mode(&mut routing, to);
            vm.set_proxy_routing(routing).unwrap();
            assert_eq!(route(&vm, host).as_deref(), expected);
        }
    }

    #[test]
    fn a_menu_shows_and_stores_the_route_the_host_gets() {
        for mode in [ProxyMode::AllExcept, ProxyMode::OnlySelected] {
            let (_dir, mut vm, host) = vault_with(ProxyChoice::Default, mode, true);
            let shown = shown_choice(host, ProxyChoice::Default, vm.proxy_routing());
            let before = route(&vm, host);
            assert_eq!(shown == ProxyChoice::Direct, before.is_none());
            // Picking what is shown keeps the route and leaves the old list.
            save_choice(&mut vm, host, shown).unwrap();
            assert_eq!(route(&vm, host), before);
            assert!(vm.proxy_routing().server_set.is_empty());

            save_choice(&mut vm, host, ProxyChoice::Default).unwrap();
            assert_eq!(route(&vm, host).is_some(), mode == ProxyMode::AllExcept);
        }
    }
}
