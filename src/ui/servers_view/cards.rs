//! The host list as cards: the folders first, then the hosts, as in Termius.

use super::*;
use crate::ui::raise;

const CARD_HEIGHT: f32 = 60.;
const CARD_GAP: f32 = 8.;
const MIN_CARD_WIDTH: f32 = 230.;
const CARD_TILE: f32 = 36.;
const TITLE_HEIGHT: f32 = 20.;
const TITLE_GAP: f32 = 8.;
/// The list's own padding is on both sides of a row.
const LIST_PADDING: f32 = 16.;

pub(super) struct GroupCard {
    pub path: String,
    pub id: Option<Uuid>,
    pub count: usize,
}

/// How many cards fit side by side in a list `width` wide.
pub(super) fn columns_in(width: f32) -> usize {
    let columns = (width - 2. * LIST_PADDING + CARD_GAP) / (MIN_CARD_WIDTH + CARD_GAP);
    (columns.floor() as usize).max(1)
}

pub(super) fn title_height(space_above: f32) -> f32 {
    space_above + TITLE_HEIGHT + TITLE_GAP
}

pub(super) const CARDS_HEIGHT: f32 = CARD_HEIGHT + CARD_GAP;

/// `hosts` are in list order already. The folders are left out inside one.
pub(super) fn card_rows(
    hosts: Vec<ServerEntrySummary>,
    groups: Vec<GroupCard>,
    draft: Option<ServerEntrySummary>,
    columns: usize,
) -> Vec<ListRow> {
    let mut rows = Vec::new();
    let has_groups = !groups.is_empty();
    if has_groups {
        rows.push(ListRow::Title {
            text: tr("Groups"),
            space_above: 12.,
        });
        let mut groups = groups.into_iter().peekable();
        while groups.peek().is_some() {
            rows.push(ListRow::GroupCards(groups.by_ref().take(columns).collect()));
        }
        rows.push(ListRow::Title {
            text: tr("Hosts"),
            space_above: 12.,
        });
    } else {
        rows.push(ListRow::Space(12.));
    }
    if let Some(draft) = draft {
        rows.push(ListRow::DraftCard(draft));
    }
    for (row, hosts) in hosts.chunks(columns).enumerate() {
        rows.push(ListRow::HostCards {
            first_ix: row * columns,
            hosts: hosts.to_vec(),
        });
    }
    rows
}

impl ServersView {
    pub(super) fn section_title(&self, text: &'static str) -> Div {
        h_flex()
            .h(rems_from_px(TITLE_HEIGHT))
            .px(rems_from_px(LIST_PADDING / 2.))
            .items_center()
            .text_size(rems_from_px(13.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(flint_theme::muted_gray())
            .child(text)
    }

    /// Cards share the row evenly. Empty places keep the last row's cards as wide.
    fn card_line(&self, cards: Vec<gpui::AnyElement>) -> Div {
        let missing = self.card_columns.saturating_sub(cards.len());
        let place = || div().flex_1().min_w_0();
        h_flex()
            .w_full()
            .px(rems_from_px(LIST_PADDING / 2.))
            .gap(rems_from_px(CARD_GAP))
            .children(cards.into_iter().map(|card| place().child(card)))
            .children((0..missing).map(|_| place()))
    }

    pub(super) fn group_cards(&self, groups: &[GroupCard], cx: &mut Context<Self>) -> Div {
        let cards = groups
            .iter()
            .map(|group| self.group_card(group, cx))
            .collect();
        self.card_line(cards)
    }

    fn group_card(&self, group: &GroupCard, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (id, scope) = (group.id, HostScope::Group(group.path.clone()));
        let count = trn!(group.count, "{count} host", "{count} hosts");
        raise(h_flex())
            .id(SharedString::from(format!("group-card-{}", group.path)))
            .tab_button()
            .w_full()
            .h(rems_from_px(CARD_HEIGHT))
            .px(rems_from_px(12.))
            .gap(rems_from_px(12.))
            .items_center()
            .rounded(rems_from_px(card_radius()))
            .cursor_pointer()
            .hover(|s| {
                s.bg(flint_theme::card_fill_hover())
                    .border_color(flint_theme::border_focused())
            })
            .drag_over::<DraggedHosts>(|style, _, _, cx| style.bg(cx.theme().drop_target))
            .on_drop(cx.listener(move |this, dragged: &DraggedHosts, _, cx| {
                this.selected.clear();
                cx.emit(ServersViewEvent::ChangeLabels {
                    hosts: dragged.0.clone(),
                    change: LabelChange::Group(id),
                });
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.pick_scope(scope.clone(), cx)))
            .map(|el| self.with_group_menu(el, id, cx))
            .child(
                div()
                    .flex_none()
                    .size(rems_from_px(CARD_TILE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(rems_from_px(8.))
                    .bg(flint_theme::accent_soft())
                    .child(
                        Icon::empty()
                            .path("icons/folder-filled.svg")
                            .size(rems_from_px(18.))
                            .text_color(flint_theme::accent()),
                    ),
            )
            .child(card_text(
                group.path.clone(),
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(flint_theme::text_dim())
                    .child(count),
                cx,
            ))
            .into_any_element()
    }

    pub(super) fn host_cards(
        &self,
        first_ix: usize,
        hosts: &[ServerEntrySummary],
        cx: &mut Context<Self>,
    ) -> Div {
        let cards = hosts
            .iter()
            .enumerate()
            .map(|(offset, host)| self.host_card(first_ix + offset, host, cx))
            .collect();
        self.card_line(cards)
    }

    fn host_card(
        &self,
        ix: usize,
        entry: &ServerEntrySummary,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let is_connected = self.is_connected(entry.id);
        let presence = self.row_presence(ix);
        let ground = match self.selected.contains(&entry.id) {
            true => flint_theme::card_selected(),
            false => flint_theme::solid_card(),
        };
        self.host_frame(ix, entry, true, cx)
            .opacity(presence)
            .h(rems_from_px(CARD_HEIGHT))
            .px(rems_from_px(12.))
            .gap(rems_from_px(12.))
            .rounded(rems_from_px(card_radius()))
            .overflow_hidden()
            .child(host_icon(
                entry.os.as_deref(),
                is_connected,
                ground,
                CARD_TILE,
            ))
            .child(card_text(
                host_name(entry),
                address_line(&entry.username, &entry.host, entry.port),
                cx,
            ))
            .child(
                self.row_actions(ix, entry, cx)
                    .right(rems_from_px(8.))
                    .rounded(rems_from_px(flint_theme::row_radius()))
                    // Over the end of a long name.
                    .bg(ground),
            )
            .into_any_element()
    }

    /// The new host while the form is open. Only shows, as `draft_row`.
    pub(super) fn draft_card(&self, draft: &ServerEntrySummary, cx: &App) -> Div {
        let name = match draft.label.is_empty() {
            true => tr("New host").to_string(),
            false => draft.label.clone(),
        };
        let note = match draft.host.is_empty() {
            true => div(),
            false => address_line(&draft.username, &draft.host, draft.port),
        };
        let card = raise(h_flex())
            .w_full()
            .h(rems_from_px(CARD_HEIGHT))
            .px(rems_from_px(12.))
            .gap(rems_from_px(12.))
            .items_center()
            .rounded(rems_from_px(card_radius()))
            .bg(flint_theme::card_selected())
            .border_color(flint_theme::accent())
            .child(
                div()
                    .flex_none()
                    .size(rems_from_px(CARD_TILE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(rems_from_px(9.))
                    .border_1()
                    .border_dashed()
                    .border_color(flint_theme::text_dim())
                    .child(
                        Icon::new(IconName::Plus)
                            .size(rems_from_px(16.))
                            .text_color(flint_theme::text_dim()),
                    ),
            )
            .child(card_text(name, note, cx));
        self.card_line(vec![card.into_any_element()])
    }
}

fn card_text(name: String, note: Div, cx: &App) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap(rems_from_px(2.))
        .child(
            div()
                .truncate()
                .text_size(rems_from_px(13.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(cx.theme().foreground)
                .child(name),
        )
        .child(note)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_many_cards_as_fit_and_never_none() {
        assert_eq!(columns_in(100.), 1);
        assert_eq!(columns_in(2. * LIST_PADDING + 2. * MIN_CARD_WIDTH), 1);
        let two = 2. * LIST_PADDING + 2. * MIN_CARD_WIDTH + CARD_GAP;
        assert_eq!(columns_in(two), 2);
        assert_eq!(columns_in(1100.), 4);
    }
}
