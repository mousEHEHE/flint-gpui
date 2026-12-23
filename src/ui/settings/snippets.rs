use gpui::prelude::*;
use gpui::{div, px, App, Context, SharedString, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    dialog::{DialogAction, DialogFooter, DialogHeader, DialogTitle},
    h_flex,
    input::Textarea,
    v_flex, Icon, IconName, WindowExt as _,
};
use uuid::Uuid;

use crate::preferences::Preferences;
use crate::ui::dialog_chrome;
use crate::ui::{rems_from_px, scaled_px};
use crate::vault::{Snippet, SnippetBody};

use super::common::{back_button, field_label, fmt_relative, list_title};
use super::view::{SettingsMode, SettingsView, SettingsViewEvent};
use crate::ui::controls::{self, group, page_title, TabStop as _};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SnippetEditMode {
    View,
    Edit,
}

impl SettingsView {
    pub(super) fn render_snippets_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut snippets: Vec<Snippet> = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_snippets().ok())
            .unwrap_or_default();
        snippets.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        let total = snippets.len();

        let query = self.snippet_search.read(cx).value().trim().to_lowercase();
        let filtered: Vec<Snippet> = snippets
            .iter()
            .filter(|s| {
                query.is_empty()
                    || s.name.to_lowercase().contains(&query)
                    || s.description
                        .as_deref()
                        .is_some_and(|d| d.to_lowercase().contains(&query))
            })
            .cloned()
            .collect();

        // Drop selection if the snippet no longer exists.
        if let Some(id) = self.selected_snippet_id {
            if !snippets.iter().any(|s| s.id == id) {
                self.selected_snippet_id = None;
                self.snippet_view_mode = SnippetEditMode::View;
            }
        }

        if self.creating_snippet {
            let draft = self.draft_snippet(cx);
            return self
                .render_script_detail(draft, true, cx)
                .into_any_element();
        }
        match self.selected_snippet_id {
            Some(id) => self.render_snippets_detail_pane(id, cx),
            None => self
                .render_snippets_list_pane(&filtered, total, window, cx)
                .into_any_element(),
        }
    }

    fn render_snippets_list_pane(
        &self,
        snippets: &[Snippet],
        total: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let head = controls::title_row(list_title("Snippets", total))
            .child(controls::filter_field(&self.snippet_search, window, cx))
            .child(
                controls::primary_button("add-snippet-btn", "New snippet")
                    .icon(IconName::Plus)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.enter_add_snippet(window, cx)),
                    ),
            );

        let rows: gpui::AnyElement = if snippets.is_empty() {
            controls::list_empty(if total == 0 {
                "No snippets yet"
            } else {
                "No snippets match the filter"
            })
            .mt(rems_from_px(20.))
            .into_any_element()
        } else {
            let count = snippets.len();
            let rows = snippets
                .iter()
                .enumerate()
                .map(|(ix, snippet)| {
                    self.render_snip_row(snippet, ix, count, cx)
                        .into_any_element()
                })
                .collect();
            group("", rows).into_any_element()
        };

        controls::page("snippets-page", head, rows)
    }

    fn render_snip_row(
        &self,
        snippet: &Snippet,
        ix: usize,
        count: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let row_id: SharedString = format!("snip-row-{}", snippet.id).into();
        let id = snippet.id;
        let SnippetBody::Script { content } = &snippet.body;
        let preview = content.lines().next().unwrap_or("").to_string();
        let updated_label = fmt_relative(snippet.updated_at.max(0) as u64);

        controls::list_row(row_id, ix == 0, ix + 1 == count, false)
            .tab_stop_ring()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_snippet_id = Some(id);
                this.snippet_view_mode = SnippetEditMode::View;
                cx.notify();
            }))
            .child(controls::list_name(snippet.name.clone()))
            .child(controls::list_mono(preview))
            .child(controls::list_meta(updated_label))
    }

    fn render_snippets_detail_pane(
        &mut self,
        id: Uuid,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let snippet: Option<Snippet> = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_snippet(id).ok())
            .cloned();
        match snippet {
            Some(s) => self.render_script_detail(s, false, cx).into_any_element(),
            None => controls::page(
                "snippet-detail",
                controls::title_row(self.snippet_back_button(false, cx)),
                controls::list_empty("This snippet is no longer in the vault")
                    .mt(rems_from_px(20.)),
            )
            .into_any_element(),
        }
    }

    /// A throwaway `Snippet` for the create form. Only the header reads it:
    /// the editable fields come straight from the `edit_*` inputs.
    fn draft_snippet(&self, cx: &App) -> Snippet {
        let name = self.edit_name.read(cx).value().to_string();
        let description = {
            let d = self
                .edit_description
                .read(cx)
                .value()
                .to_string()
                .trim()
                .to_string();
            if d.is_empty() {
                None
            } else {
                Some(d)
            }
        };
        Snippet {
            id: Uuid::nil(),
            name,
            description,
            created_at: 0,
            updated_at: 0,
            body: SnippetBody::Script {
                content: self.edit_content.read(cx).value().to_string(),
            },
            usages: Vec::new(),
        }
    }

    fn snippet_back_button(&self, creating: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        back_button(
            "snip-back",
            cx.listener(move |this, _, window, cx| {
                this.leave_editor_for(window, cx, move |this, _, cx| {
                    if creating {
                        this.cancel_create_snippet();
                    } else {
                        this.selected_snippet_id = None;
                        this.snippet_view_mode = SnippetEditMode::View;
                        this.editing_snippet_id = None;
                        this.edit_error = None;
                    }
                    cx.notify();
                });
            }),
            cx,
        )
        .into_any_element()
    }

    fn render_script_detail(
        &mut self,
        snippet: Snippet,
        creating: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let in_edit = creating || self.snippet_view_mode == SnippetEditMode::Edit;
        let head = self.render_detail_head(&snippet, creating, cx);
        let body = if in_edit {
            self.render_snippet_fields(cx).into_any_element()
        } else {
            render_snippet_view(&snippet, cx).into_any_element()
        };
        let error = in_edit
            .then(|| self.edit_error.clone())
            .flatten()
            .map(|msg| controls::error_text(msg, cx).mt(rems_from_px(12.)));
        let foot = self.render_detail_foot(snippet.id, creating, cx);
        controls::page(
            "snippet-detail",
            head,
            v_flex()
                .child(body)
                .children(error)
                .child(foot.mt(rems_from_px(16.))),
        )
    }

    fn render_snippet_fields(&self, cx: &App) -> impl IntoElement {
        let field = |label: &'static str, input: gpui::AnyElement| {
            v_flex()
                .gap(rems_from_px(6.))
                .child(field_label(label, cx))
                .child(input)
        };
        let fields = v_flex()
            .gap(rems_from_px(8.))
            .child(field(
                "Name",
                controls::text_field(&self.edit_name).into_any_element(),
            ))
            .child(field(
                "Description",
                controls::text_field(&self.edit_description).into_any_element(),
            ))
            .child(field(
                "Content",
                Textarea::new(&self.edit_content)
                    .h(rems_from_px(220.))
                    .into_any_element(),
            ));
        group("", vec![controls::block(fields).into_any_element()])
    }

    fn render_detail_head(
        &mut self,
        snippet: &Snippet,
        creating: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let sid = snippet.id;
        let in_view = !creating && self.snippet_view_mode == SnippetEditMode::View;
        let title = if creating {
            SharedString::from("New snippet")
        } else {
            snippet.name.clone().into()
        };

        let updated = in_view.then(|| {
            controls::list_meta(format!(
                "updated {}",
                fmt_relative(snippet.updated_at.max(0) as u64)
            ))
        });
        let edit_button = in_view.then(|| {
            controls::quiet_button("snip-edit", "Edit")
                .icon(Icon::empty().path("icons/pen-line.svg"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.enter_edit_snippet(sid, window, cx);
                    this.snippet_view_mode = SnippetEditMode::Edit;
                    this.initial_editor = this.editor_values(cx);
                    cx.notify();
                }))
        });

        controls::title_row(
            h_flex()
                .min_w_0()
                .gap(rems_from_px(8.))
                .items_center()
                .child(self.snippet_back_button(creating, cx))
                .child(page_title(title).truncate()),
        )
        .children(updated)
        .children(edit_button)
    }

    fn render_detail_foot(
        &mut self,
        snippet_id: Uuid,
        creating: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let in_view = !creating && self.snippet_view_mode == SnippetEditMode::View;

        if creating {
            return controls::dialog_footer(
                controls::quiet_button("foot-cancel-create", "Cancel").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.leave_editor_for(window, cx, |this, _, cx| {
                            this.cancel_create_snippet();
                            cx.notify();
                        });
                    },
                )),
                controls::primary_button("foot-create", "Create snippet")
                    .on_click(cx.listener(|this, _, _, cx| this.save_snippet(cx))),
            );
        }
        if in_view {
            return controls::dialog_footer(
                controls::quiet_button("foot-duplicate", "Duplicate").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.duplicate_snippet(snippet_id, cx);
                    },
                )),
                controls::primary_button("foot-run", "Run").on_click(cx.listener(
                    move |_, _, _, cx| {
                        cx.emit(SettingsViewEvent::RunSnippet(snippet_id));
                    },
                )),
            );
        }
        controls::dialog_footer(
            controls::danger_button("foot-delete", "Delete", true, cx).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.confirm_delete_snippet(snippet_id, window, cx);
                },
            )),
            h_flex()
                .gap(rems_from_px(8.))
                .child(
                    controls::quiet_button("foot-discard", "Discard").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.snippet_view_mode = SnippetEditMode::View;
                            this.editing_snippet_id = None;
                            this.edit_error = None;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    controls::primary_button("foot-save", "Save changes")
                        .on_click(cx.listener(|this, _, _, cx| this.save_snippet(cx))),
                ),
        )
    }

    fn enter_add_snippet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_snippet_id = None;
        self.edit_name
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.edit_description
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.edit_content
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.edit_error = None;
        self.selected_snippet_id = None;
        self.creating_snippet = true;
        self.snippet_view_mode = SnippetEditMode::Edit;
        self.mode = SettingsMode::SnippetsList;
        self.initial_editor = self.editor_values(cx);
        cx.notify();
    }

    /// Abandon the in-progress new snippet and return to the snippets list.
    fn cancel_create_snippet(&mut self) {
        self.creating_snippet = false;
        self.editing_snippet_id = None;
        self.edit_error = None;
        self.snippet_view_mode = SnippetEditMode::View;
    }

    fn enter_edit_snippet(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snippet) = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_snippet(id).ok().cloned())
        else {
            tracing::warn!(?id, "snippet not found when entering edit");
            return;
        };

        self.editing_snippet_id = Some(id);
        let name = SharedString::from(snippet.name.clone());
        let desc = SharedString::from(snippet.description.clone().unwrap_or_default());
        self.edit_name
            .update(cx, |s, cx| s.set_value(name, window, cx));
        self.edit_description
            .update(cx, |s, cx| s.set_value(desc, window, cx));

        let SnippetBody::Script { content } = snippet.body;
        let content_ss = SharedString::from(content);
        self.edit_content
            .update(cx, |s, cx| s.set_value(content_ss, window, cx));

        self.edit_error = None;
        self.mode = SettingsMode::SnippetsList;
        cx.notify();
    }

    fn save_snippet(&mut self, cx: &mut Context<Self>) {
        let name = self.edit_name.read(cx).value().to_string();
        let name_trimmed = name.trim().to_string();
        if name_trimmed.is_empty() {
            self.edit_error = Some("Name is required.".into());
            cx.notify();
            return;
        }

        let description_raw = self.edit_description.read(cx).value().to_string();
        let description = {
            let t = description_raw.trim().to_string();
            if t.is_empty() {
                None
            } else {
                Some(t)
            }
        };

        let content = self.edit_content.read(cx).value().to_string();
        if content.trim().is_empty() {
            self.edit_error = Some("Content is required.".into());
            cx.notify();
            return;
        }
        let body = SnippetBody::Script { content };

        let editing_id = self.editing_snippet_id;
        // For a create, carry back the new id (Some); for an update, None.
        let result = self.vault_state.update(cx, |vs, _| {
            vs.manager_mut().map(|vm| match editing_id {
                Some(id) => vm
                    .update_snippet(id, name_trimmed, description, body)
                    .map(|_| None),
                None => vm.add_snippet(name_trimmed, description, body).map(Some),
            })
        });

        match result {
            Some(Ok(new_id)) => {
                self.editing_snippet_id = None;
                self.edit_error = None;
                self.snippet_view_mode = SnippetEditMode::View;
                self.mode = SettingsMode::SnippetsList;
                if self.creating_snippet {
                    // Show the snippet that was just created.
                    self.creating_snippet = false;
                    self.selected_snippet_id = new_id;
                }
                cx.notify();
            }
            Some(Err(e)) => {
                self.edit_error = Some(format!("Failed to save: {}", e));
                cx.notify();
            }
            None => {
                self.edit_error = Some("Vault is locked.".into());
                cx.notify();
            }
        }
    }

    fn duplicate_snippet(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let result = self.vault_state.update(cx, |vs, _| {
            let vm = vs.manager_mut()?;
            let original = vm.get_snippet(id).ok()?.clone();
            let new_name = format!("{} (copy)", original.name);
            Some(vm.add_snippet(new_name, original.description, original.body))
        });

        if let Some(Err(e)) = result {
            tracing::error!(?e, ?id, "failed to duplicate snippet");
        }
        cx.notify();
    }

    fn confirm_delete_snippet(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let snippet_name = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_snippet(id).ok())
            .map(|s| s.name.clone())
            .unwrap_or_default();

        let msg = format!(
            "Delete snippet \"{}\"? This cannot be undone.",
            snippet_name
        );
        let weak = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (w2, m2) = (weak.clone(), msg.clone());
            dialog_chrome(dialog).w(scaled_px(px(380.), cx)).child(
                v_flex()
                    .p(rems_from_px(12.))
                    .gap(rems_from_px(8.))
                    .child(DialogHeader::new().child(DialogTitle::new().child("Delete snippet")))
                    .child(div().text_sm().child(m2))
                    .child(
                        DialogFooter::new().child(
                            DialogAction::new().child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("snip-del-cancel")
                                            .ghost()
                                            .child("Cancel")
                                            .on_click(|_, window, cx| window.close_dialog(cx)),
                                    )
                                    .child(
                                        Button::new("snip-del-confirm")
                                            .danger()
                                            .child("Delete")
                                            .on_click(move |_, window, cx| {
                                                w2.update(cx, |this, cx| {
                                                    let result =
                                                        this.vault_state.update(cx, |vs, _| {
                                                            vs.manager_mut()
                                                                .map(|vm| vm.delete_snippet(id))
                                                        });
                                                    if let Some(Err(e)) = result {
                                                        tracing::error!(
                                                            ?e,
                                                            "failed to delete snippet"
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
}

/// A saved snippet: its description, then its content.
fn render_snippet_view(snippet: &Snippet, cx: &App) -> gpui::Div {
    let SnippetBody::Script { content } = &snippet.body;
    let description = snippet
        .description
        .clone()
        .filter(|desc| !desc.is_empty())
        .map(|desc| {
            group(
                "Description",
                vec![controls::block(
                    div()
                        .text_size(rems_from_px(13.))
                        .text_color(crate::theme::text())
                        .child(desc),
                )
                .into_any_element()],
            )
        });
    v_flex().children(description).child(group(
        "Content",
        vec![controls::block(code_block(content, cx)).into_any_element()],
    ))
}

fn code_block(content: &str, cx: &App) -> impl IntoElement {
    let text_editor = crate::theme::text_editor();

    let lines = content.split('\n').map(|line| {
        h_flex()
            .flex_wrap()
            .items_baseline()
            .min_h(rems_from_px(18.))
            .children(split_variables(line).into_iter().map(|(is_var, text)| {
                if is_var {
                    div()
                        .px(rems_from_px(3.))
                        .rounded(rems_from_px(3.))
                        .bg(crate::theme::element())
                        .text_color(crate::theme::text())
                        .child(SharedString::from(text))
                } else {
                    div()
                        .text_color(text_editor)
                        .child(SharedString::from(text))
                }
            }))
    });

    v_flex()
        .text_size(rems_from_px(13.))
        .line_height(rems_from_px(18.))
        .font_family(Preferences::terminal_font(cx).family())
        .children(lines)
}

/// Split `s` into (is_variable, text) segments. Variables look like `${UPPER_SNAKE}`.
fn split_variables(s: &str) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut buf = String::new();
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'$' && bytes[i + 1] == b'{' {
            if let Some(end_off) = s[i + 2..].find('}') {
                let end = i + 2 + end_off;
                let name = &s[i + 2..end];
                if !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                {
                    if !buf.is_empty() {
                        out.push((false, std::mem::take(&mut buf)));
                    }
                    out.push((true, format!("${{{}}}", name)));
                    i = end + 1;
                    continue;
                }
            }
        }
        let ch = s[i..]
            .chars()
            .next()
            .expect("i stays inside s while the loop runs");
        buf.push(ch);
        i += ch.len_utf8();
    }
    if !buf.is_empty() {
        out.push((false, buf));
    }
    out
}
