//! The "Recently deleted" page: hosts, keys, snippets and proxies this device lost, by a
//! deletion or to another device's version, with a way back.

use gpui::prelude::*;
use gpui::{Context, SharedString, Window};
use gpui_component::{h_flex, tooltip::Tooltip, v_flex, Icon};
use uuid::Uuid;

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::controls::{self, group};
use crate::ui::rems_from_px;
use crate::vault::{TrashReason, TrashSummary, VaultError, VaultManager, TRASH_DAYS};
use crate::{key, trf};

use super::common::{fmt_relative, list_title};
use super::view::SettingsView;
use super::SettingsSection;

/// Added to a delete question whose record goes to the trash.
pub(crate) const KEPT_NOTE: &str = key!("It stays in Settings, Recently deleted for 30 days.");

impl SettingsView {
    pub(super) fn render_trash(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let vault = self.vault_state.read(cx).manager();
        let items = vault.map(VaultManager::trash).unwrap_or_default();
        let empty = (!items.is_empty()).then(|| {
            controls::danger_button("trash-empty", tr("Empty…"), true, cx)
                .on_click(cx.listener(|this, _, window, cx| this.confirm_empty_trash(window, cx)))
        });
        let header = controls::title_row(list_title(tr("Recently deleted"), items.len()));
        let about = trf!(
            "Kept on this device for {TRASH_DAYS} days, or less when there is a lot. An edit that \
             lost to another device's is here too.",
            TRASH_DAYS = TRASH_DAYS
        );
        // An empty page says it in its card.
        let about_line = (!items.is_empty())
            .then(|| controls::description_text(about.clone()).mt(rems_from_px(12.)));
        let list = if items.is_empty() {
            let icon = SettingsSection::Trash.icon();
            let title = tr("Nothing was deleted lately");
            vec![controls::empty_state(icon, title, about, Vec::new()).into_any_element()]
        } else {
            items
                .iter()
                .enumerate()
                .map(|(ix, item)| self.render_trash_row(ix, item, cx).into_any_element())
                .collect()
        };
        let error = self.trash_error.clone();
        controls::page(
            "trash-page",
            header.children(empty),
            v_flex()
                .children(about_line)
                .children(error.map(|text| {
                    controls::status_line(text, crate::theme::red_error()).mt(rems_from_px(10.))
                }))
                .child(group("", list).when(!items.is_empty(), |el| el.mt(rems_from_px(12.)))),
        )
        .track_scroll(&self.page_scroll)
    }

    fn render_trash_row(
        &self,
        ix: usize,
        item: &TrashSummary,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = item.id;
        let restore =
            controls::quiet_button(("trash-restore", ix), tr("Restore")).on_click(cx.listener(
                move |this, _, _, cx| this.change_trash(|vault| vault.restore_from_trash(id), cx),
            ));
        let name = item.name.clone();
        let delete = controls::icon_button(
            ("trash-delete", ix),
            Icon::empty().path("icons/trash.svg"),
            true,
            cx,
        )
        .tooltip(|window, cx| Tooltip::new(tr("Delete forever")).build(window, cx))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.confirm_delete_forever(id, &name, window, cx)
        }));
        controls::list_row(("trash-row", ix), false)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(controls::list_name(item.name.clone()).max_w_full())
                    .child(controls::description_text(about_item(item))),
            )
            .child(controls::list_meta(fmt_relative(item.at.max(0) as u64)))
            .child(
                h_flex()
                    .flex_none()
                    .gap(rems_from_px(4.))
                    .child(restore)
                    .child(delete),
            )
    }

    fn change_trash(
        &mut self,
        change: impl FnOnce(&mut VaultManager) -> Result<(), VaultError>,
        cx: &mut Context<Self>,
    ) {
        let changed = self.vault_state.update(cx, |vault_state, cx| {
            cx.notify();
            vault_state.manager_mut().map(change)
        });
        self.trash_error = match changed {
            Some(Err(e)) => {
                tracing::error!(?e, "failed to change the recently deleted records");
                Some(tr_error(&e))
            }
            _ => None,
        };
        cx.notify();
    }

    fn confirm_delete_forever(
        &mut self,
        id: Uuid,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = trf!("Delete \"{name}\" forever?", name = name);
        self.ask_then_change(title.into(), tr("Delete"), window, cx, move |vault| {
            vault.delete_from_trash(id)
        });
    }

    fn confirm_empty_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = tr("Empty recently deleted?").into();
        self.ask_then_change(title, tr("Empty"), window, cx, VaultManager::empty_trash);
    }

    fn ask_then_change(
        &mut self,
        title: SharedString,
        confirm_label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl Fn(&mut VaultManager) -> Result<(), VaultError> + Copy + 'static,
    ) {
        let question = Question {
            title,
            message: tr("This cannot be undone.").into(),
            preview: None,
            confirm_label: confirm_label.into(),
            is_danger: true,
        };
        let this = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |_, cx| {
            this.update(cx, |this, cx| this.change_trash(change, cx))
                .ok();
        });
    }
}

/// "Host · Deleted on another device · ops / Servers".
fn about_item(item: &TrashSummary) -> String {
    let kind = match item.kind {
        "host" => tr("Host"),
        "key" => tr("SSH key"),
        "snippet" => tr("Snippet"),
        _ => tr("Proxy"),
    };
    let reason = match item.reason {
        TrashReason::DeletedHere => tr("Deleted here"),
        TrashReason::DeletedElsewhere => tr("Deleted on another device"),
        TrashReason::ReplacedElsewhere => tr("Your edit, replaced by another device's"),
        TrashReason::ReplacedByRestore => tr("Replaced by a restored version"),
    };
    let parts = [Some(kind), Some(reason), item.team_name.as_deref()];
    parts
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_says_what_it_was_why_it_went_and_whose_it_is() {
        let mut item = TrashSummary {
            id: Uuid::nil(),
            name: "web".into(),
            kind: "host",
            at: 0,
            reason: TrashReason::DeletedElsewhere,
            team_name: None,
        };
        assert_eq!(about_item(&item), "Host · Deleted on another device");
        item.kind = "key";
        item.reason = TrashReason::DeletedHere;
        item.team_name = Some("ops / Servers".into());
        assert_eq!(about_item(&item), "SSH key · Deleted here · ops / Servers");
    }

    #[test]
    fn the_note_in_the_delete_questions_names_the_real_time() {
        assert!(KEPT_NOTE.contains(&format!("{TRASH_DAYS} days")));
        assert!(KEPT_NOTE.contains(crate::ui::settings::SettingsSection::Trash.label()));
    }
}
