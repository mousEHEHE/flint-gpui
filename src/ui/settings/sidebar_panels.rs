use gpui::prelude::*;
use gpui::{App, Context, SharedString, Window};
use gpui_component::v_flex;

use crate::i18n::tr;
use crate::preferences::{
    HostSubtitle, PanelSection, Preferences, RECENT_HOSTS_LIMITS, USED_FEATURES,
};
use crate::ui::confirm_dialog::{self, Question};

use super::common::{is_modified, reset_to_default, row, with_reset};
use super::view::SettingsView;
use crate::ui::controls::{self, group, Choice};

impl SettingsView {
    pub(super) fn render_sidebar_panels(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .child(group(tr("What you use"), render_used_features(cx)))
            .child(group(tr("Sidebar"), self.render_sidebar_options(cx)))
            .child(group(tr("Server panel"), render_panel_section_options(cx)))
            .child(group("", vec![render_reset_all(cx).into_any_element()]))
    }

    fn render_sidebar_options(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let is_recent_shown = Preferences::is_recent_hosts_shown(cx);
        let recent_limit = Preferences::recent_hosts_limit(cx);
        let subtitle = Preferences::host_subtitle(cx);

        let subtitle_choices = HostSubtitle::ALL
            .into_iter()
            .map(|choice| {
                Choice::new(choice.label(), choice == subtitle, move |_, cx| {
                    Preferences::update(cx, |prefs| prefs.host_subtitle = choice)
                })
            })
            .collect();
        let subtitle_dropdown = self.dropdown("sidebar-subtitle", subtitle_choices, cx);

        let mut rows = vec![switch_row(
            "sidebar-recent",
            tr("Show recent hosts"),
            |p| p.is_recent_hosts_shown,
            |p, is_on| p.is_recent_hosts_shown = is_on,
            cx,
        )];
        if is_recent_shown {
            let limit = controls::segmented(
                "sidebar-recent-limit",
                RECENT_HOSTS_LIMITS
                    .into_iter()
                    .map(|limit| (limit, limit.to_string().into()))
                    .collect(),
                Some(recent_limit),
                |limit, _, cx| Preferences::update(cx, |prefs| prefs.recent_hosts_limit = limit),
            );
            let limit = with_reset(
                "sidebar-recent-limit-reset",
                recent_limit != Preferences::default().recent_hosts_limit,
                |_, cx| {
                    reset_to_default(cx, |p, default| {
                        p.recent_hosts_limit = default.recent_hosts_limit
                    })
                },
                limit,
                cx,
            );
            rows.push(
                row(
                    tr("Recent hosts"),
                    Some(tr("How many the Recent list keeps").into()),
                    limit,
                )
                .into_any_element(),
            );
        }
        let subtitle_control = with_reset(
            "sidebar-subtitle-reset",
            is_modified(cx, |p| p.host_subtitle),
            |_, cx| reset_to_default(cx, |p, default| p.host_subtitle = default.host_subtitle),
            subtitle_dropdown,
            cx,
        );
        rows.push(row(tr("Next to a host's name"), None, subtitle_control).into_any_element());
        rows.push(switch_row(
            "sidebar-compact",
            tr("Compact rows"),
            |p| p.is_sidebar_compact,
            |p, is_on| p.is_sidebar_compact = is_on,
            cx,
        ));
        rows.push(switch_row(
            "sidebar-icons-colored",
            tr("Coloured host icons"),
            |p| p.is_sidebar_icons_colored,
            |p, is_on| p.is_sidebar_icons_colored = is_on,
            cx,
        ));
        rows.push(switch_row(
            "sidebar-section-groups",
            tr("Show groups"),
            |p| p.is_sidebar_groups_shown,
            |p, is_on| p.is_sidebar_groups_shown = is_on,
            cx,
        ));
        rows.push(switch_row(
            "sidebar-section-pinned",
            tr("Show pinned"),
            |p| p.is_sidebar_pinned_shown,
            |p, is_on| p.is_sidebar_pinned_shown = is_on,
            cx,
        ));
        rows.push(switch_row(
            "sidebar-feedback",
            tr("Show the feedback button"),
            |p| p.is_feedback_button_shown,
            |p, is_on| p.is_feedback_button_shown = is_on,
            cx,
        ));
        rows
    }
}

fn render_used_features(cx: &App) -> Vec<gpui::AnyElement> {
    USED_FEATURES
        .iter()
        .map(|feature| {
            let control = switch_with_reset(feature.id, feature.is_shown, feature.set_shown, cx);
            row(
                tr(feature.title),
                Some(tr(feature.description).into()),
                control,
            )
            .into_any_element()
        })
        .collect()
}

fn switch_row(
    id: &'static str,
    label: &'static str,
    get: fn(&Preferences) -> bool,
    set: fn(&mut Preferences, bool),
    cx: &App,
) -> gpui::AnyElement {
    row(label, None, switch_with_reset(id, get, set, cx)).into_any_element()
}

fn switch_with_reset(
    id: &'static str,
    get: fn(&Preferences) -> bool,
    set: fn(&mut Preferences, bool),
    cx: &App,
) -> gpui::Div {
    let is_on = get(cx.global::<Preferences>());
    let switch = controls::switch(id, is_on, move |is_on, _, cx| {
        Preferences::update(cx, |prefs| set(prefs, is_on))
    });
    with_reset(
        SharedString::from(format!("{id}-reset")),
        is_on != get(&Preferences::default()),
        move |_, cx| reset_to_default(cx, |prefs, default| set(prefs, get(&default))),
        switch,
        cx,
    )
}

/// Which blocks the server panel shows. The panel's own menu does the same.
fn render_panel_section_options(cx: &App) -> Vec<gpui::AnyElement> {
    PanelSection::ALL
        .into_iter()
        .enumerate()
        .map(|(ix, section)| {
            let is_shown = Preferences::is_panel_section_shown(section, cx);
            let toggle =
                controls::switch(("panel-section", ix), is_shown, move |is_shown, _, cx| {
                    Preferences::set_panel_section_shown(section, is_shown, cx)
                });
            let control = with_reset(
                ("panel-section-reset", ix),
                !is_shown,
                move |_, cx| Preferences::set_panel_section_shown(section, true, cx),
                toggle,
                cx,
            );
            row(section.label(), None, control).into_any_element()
        })
        .collect()
}

fn render_reset_all(cx: &App) -> gpui::Div {
    let button = controls::danger_button("sidebar-panels-reset-all", tr("Reset all"), true, cx)
        .on_click(|_, window, cx| {
            let question = Question {
                title: tr("Reset all sidebar and panel settings?").into(),
                message: tr("Sidebar and server panel settings go back to their defaults.").into(),
                preview: None,
                confirm_label: tr("Reset").into(),
                is_danger: true,
            };
            confirm_dialog::ask(question, window, cx, reset_sidebar_panels);
        });
    row(tr("Reset all sidebar and panel settings"), None, button)
}

fn reset_sidebar_panels(_: &mut Window, cx: &mut App) {
    reset_to_default(cx, |p, default| {
        p.is_recent_hosts_shown = default.is_recent_hosts_shown;
        p.recent_hosts_limit = default.recent_hosts_limit;
        p.host_subtitle = default.host_subtitle;
        p.is_sidebar_compact = default.is_sidebar_compact;
        p.is_sidebar_icons_colored = default.is_sidebar_icons_colored;
        p.is_sidebar_groups_shown = default.is_sidebar_groups_shown;
        p.is_sidebar_pinned_shown = default.is_sidebar_pinned_shown;
        p.is_feedback_button_shown = default.is_feedback_button_shown;
        p.is_local_terminal_shown = default.is_local_terminal_shown;
        p.is_agents_shown = default.is_agents_shown;
        p.is_old_servers_shown = default.is_old_servers_shown;
        p.is_x11_shown = default.is_x11_shown;
        p.hidden_panel_sections = default.hidden_panel_sections;
    });
}
