//! The Snippets tab: the host's own commands, which are edited here, and the
//! shared snippets. Each runs in this session's terminal with one click.

use std::cmp::Reverse;

use gpui::prelude::*;
use gpui::{div, AnyElement, App, Context, Div, Entity, SharedString, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{InputState, Textarea, TextareaState},
    v_flex, ActiveTheme as _, IconName, Sizable as _,
};
use uuid::Uuid;

use super::{note, row_button, section_title, ServerPanel, ServerPanelEvent};
use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::theme;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::controls::{self, TrPlaceholder as _};
use crate::ui::rems_from_px;
use crate::vault::{HostSnippet, Snippet, SnippetBody, VaultError};
use crate::{key, trf};

/// The form that adds or edits one of the host's own snippets, in place of
/// its row.
pub(super) struct SnippetEditor {
    /// `None` while adding a new one.
    id: Option<Uuid>,
    name: Entity<InputState>,
    script: Entity<TextareaState>,
    runs_on_connect: bool,
    /// The name, the script and `runs_on_connect` it was opened with.
    opened_with: (String, String, bool),
    error: Option<String>,
}

impl SnippetEditor {
    fn has_changes(&self, cx: &App) -> bool {
        let (name, script, runs_on_connect) = &self.opened_with;
        self.name.read(cx).value() != name.as_str()
            || self.script.read(cx).value() != script.as_str()
            || self.runs_on_connect != *runs_on_connect
    }
}

/// What a row shows, for a host's own snippet and a shared one alike.
struct Row {
    id: Uuid,
    name: String,
    script: String,
}

impl ServerPanel {
    pub(super) fn render_snippets(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(server_id) = self.server_id(cx) else {
            return Vec::new();
        };
        let Some(vault) = self.vault_state.read(cx).manager() else {
            return Vec::new();
        };
        let Ok(entry) = vault.get_entry(server_id) else {
            return Vec::new();
        };
        let startup = entry.startup_snippet;

        let mut children =
            vec![h_flex()
                .justify_between()
                .items_center()
                .child(section_title(tr("This host")))
                .child(
                    Button::new("server-snippet-add")
                        .small()
                        .h(rems_from_px(24.))
                        .ghost()
                        .icon(IconName::Plus)
                        .child(tr("Add"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.ask_to_open_editor(None, window, cx)
                        })),
                )
                .into_any_element()];
        let mut own_rows = Vec::new();
        let editing = self.snippet_editor.as_ref();
        if let Some(editor) = editing.filter(|editor| editor.id.is_none()) {
            own_rows.push(self.render_editor(editor, cx).into_any_element());
        }
        for (ix, own) in entry.snippets.iter().enumerate() {
            own_rows.push(match editing.filter(|editor| editor.id == Some(own.id)) {
                Some(editor) => self.render_editor(editor, cx).into_any_element(),
                None => {
                    let row = Row {
                        id: own.id,
                        name: own.name.clone(),
                        script: own.script.clone(),
                    };
                    let is_startup = startup == Some(own.id);
                    snippet_row(ix, &row, is_startup, true, cx).into_any_element()
                }
            });
        }
        let own_card = if own_rows.is_empty() {
            let text = tr("Commands only this host needs, like cd /srv/app.");
            super::section().child(note(text).py_0())
        } else {
            super::row_card(own_rows)
        };
        children.push(own_card.into_any_element());

        children.push(
            section_title(tr("Shared"))
                .pt(rems_from_px(8.))
                .into_any_element(),
        );
        let mut shared = vault.list_snippets().unwrap_or_default();
        if shared.is_empty() {
            let text = tr("No shared snippets yet. Add them in Settings.");
            let card = super::section().child(note(text).py_0());
            children.push(card.into_any_element());
            return children;
        }
        // The window drops this order once a frame has no list, so it is taken again next time.
        let key = SharedString::from(format!("server-snippet-order-{server_id}"));
        let order = window.use_keyed_state(key, cx, |_, _| last_run_first(&shared, server_id));
        keep_order(&mut shared, order.read(cx));
        let shared_rows = shared.iter().enumerate().map(|(ix, snippet)| {
            let SnippetBody::Script { content } = &snippet.body;
            let row = Row {
                id: snippet.id,
                name: snippet.name.clone(),
                script: content.clone(),
            };
            let is_startup = startup == Some(snippet.id);
            snippet_row(ix, &row, is_startup, false, cx).into_any_element()
        });
        children.push(super::row_card(shared_rows.collect()).into_any_element());
        children
    }

    fn ask_to_open_editor(
        &mut self,
        snippet: Option<(HostSnippet, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = self.snippet_editor.as_ref();
        let has_changes = editor.is_some_and(|editor| editor.has_changes(cx));
        confirm_dialog::ask_to_discard(
            self,
            has_changes,
            tr("This snippet has changes that are not saved. They will be lost."),
            window,
            cx,
            move |this, window, cx| this.open_snippet_editor(snippet.clone(), window, cx),
        );
    }

    fn open_snippet_editor(
        &mut self,
        snippet: Option<(HostSnippet, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, name, script, runs_on_connect) = match snippet {
            Some((snippet, is_startup)) => {
                (Some(snippet.id), snippet.name, snippet.script, is_startup)
            }
            None => (None, String::new(), String::new(), false),
        };
        let opened_with = (name.clone(), script.clone(), runs_on_connect);
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .tr_placeholder(key!("Name (optional)"), window, cx)
                .default_value(SharedString::from(name))
        });
        let script = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .placeholder("cd /srv/app")
                .default_value(SharedString::from(script))
        });
        script.update(cx, |state, cx| state.focus(window, cx));
        self.snippet_editor = Some(SnippetEditor {
            id,
            name,
            script,
            runs_on_connect,
            opened_with,
            error: None,
        });
        cx.notify();
    }

    fn close_snippet_editor(&mut self, cx: &mut Context<Self>) {
        self.snippet_editor = None;
        cx.notify();
    }

    fn save_snippet_editor(&mut self, cx: &mut Context<Self>) {
        let Some(server_id) = self.server_id(cx) else {
            return;
        };
        let Some(editor) = &self.snippet_editor else {
            return;
        };
        let script = editor.script.read(cx).value().trim().to_string();
        if script.is_empty() {
            self.set_editor_error(tr("Type the command first.").to_string(), cx);
            return;
        }
        let name = match editor.name.read(cx).value().trim() {
            "" => default_name(&script),
            name => name.to_string(),
        };
        let snippet = HostSnippet {
            id: editor.id.unwrap_or_else(Uuid::new_v4),
            name,
            script,
        };
        let runs_on_connect = editor.runs_on_connect;
        let saved = self.vault_state.update(cx, |vault_state, cx| {
            cx.notify();
            let vault = vault_state.manager_mut()?;
            Some(save_host_snippet(
                vault,
                server_id,
                snippet,
                runs_on_connect,
            ))
        });
        match saved {
            Some(Err(e)) => {
                tracing::error!(?e, "failed to save the host's snippet");
                self.set_editor_error(trf!("Not saved: {error}", error = tr_error(&e)), cx);
            }
            _ => self.close_snippet_editor(cx),
        }
    }

    fn ask_to_delete_edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.snippet_editor else {
            return;
        };
        let question = Question {
            title: trf!("Delete snippet \"{name}\"?", name = editor.opened_with.0).into(),
            message: tr("This cannot be undone.").into(),
            preview: None,
            confirm_label: tr("Delete").into(),
            is_danger: true,
        };
        let this = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |_, cx| {
            this.update(cx, |this, cx| this.delete_edited_snippet(cx))
                .ok();
        });
    }

    fn delete_edited_snippet(&mut self, cx: &mut Context<Self>) {
        let Some(server_id) = self.server_id(cx) else {
            return;
        };
        let Some(id) = self.snippet_editor.as_ref().and_then(|editor| editor.id) else {
            return;
        };
        let deleted = self.vault_state.update(cx, |vault_state, cx| {
            cx.notify();
            Some(
                vault_state
                    .manager_mut()?
                    .delete_host_snippet(server_id, id),
            )
        });
        match deleted {
            Some(Err(e)) => {
                tracing::error!(?e, "failed to delete the host's snippet");
                self.set_editor_error(trf!("Not deleted: {error}", error = tr_error(&e)), cx);
            }
            _ => self.close_snippet_editor(cx),
        }
    }

    fn set_editor_error(&mut self, error: String, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.snippet_editor {
            editor.error = Some(error);
        }
        cx.notify();
    }

    fn render_editor(&self, editor: &SnippetEditor, cx: &Context<Self>) -> Div {
        let is_new = editor.id.is_none();
        v_flex()
            .p(rems_from_px(8.))
            .gap(rems_from_px(8.))
            .child(controls::text_field(&editor.name))
            .child(
                Textarea::new(&editor.script)
                    .h(rems_from_px(70.))
                    .bg(theme::input_fill())
                    .font_family(theme::mono_font()),
            )
            .child(
                Checkbox::new("server-snippet-on-connect")
                    .checked(editor.runs_on_connect)
                    .label(tr("Run on connect"))
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        if let Some(editor) = &mut this.snippet_editor {
                            editor.runs_on_connect = *checked;
                        }
                        cx.notify();
                    })),
            )
            .children(editor.error.clone().map(|error| {
                div()
                    .text_size(rems_from_px(12.))
                    .text_color(cx.theme().danger)
                    .child(error)
            }))
            .child(
                h_flex()
                    .gap(rems_from_px(6.))
                    .child(
                        controls::quiet_button("server-snippet-save", tr("Save"))
                            .on_click(cx.listener(|this, _, _, cx| this.save_snippet_editor(cx))),
                    )
                    .child(
                        Button::new("server-snippet-cancel")
                            .small()
                            .h(controls::button_height())
                            .ghost()
                            .child(tr("Cancel"))
                            .on_click(cx.listener(|this, _, _, cx| this.close_snippet_editor(cx))),
                    )
                    .child(div().flex_1())
                    .when(!is_new, |el| {
                        el.child(
                            Button::new("server-snippet-delete")
                                .small()
                                .h(controls::button_height())
                                .ghost()
                                .text_color(cx.theme().danger)
                                .child(tr("Delete"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.ask_to_delete_edited(window, cx)
                                })),
                        )
                    }),
            )
    }
}

/// The snippet, and whether it runs on connect: it takes the place of what
/// ran before, and stops when unticked.
fn save_host_snippet(
    vault: &mut crate::vault::VaultManager,
    server_id: Uuid,
    snippet: HostSnippet,
    runs_on_connect: bool,
) -> Result<(), VaultError> {
    let id = snippet.id;
    vault.save_host_snippet(server_id, snippet)?;
    let startup = vault.get_entry(server_id)?.startup_snippet;
    if runs_on_connect && startup != Some(id) {
        vault.set_startup_snippet(server_id, Some(id))?;
    }
    if !runs_on_connect && startup == Some(id) {
        vault.set_startup_snippet(server_id, None)?;
    }
    Ok(())
}

/// A name for a snippet saved without one: its first line, cut short.
fn default_name(script: &str) -> String {
    let line = script.lines().next().unwrap_or_default().trim();
    match line.char_indices().nth(32) {
        Some((cut, _)) => format!("{}\u{2026}", &line[..cut]),
        None => line.to_string(),
    }
}

fn last_run_on(snippet: &Snippet, server_id: Uuid) -> i64 {
    snippet
        .usages
        .iter()
        .filter(|usage| usage.server_id == server_id)
        .map(|usage| usage.at)
        .max()
        .unwrap_or(0)
}

fn last_run_first(snippets: &[Snippet], server_id: Uuid) -> Vec<Uuid> {
    let mut sorted: Vec<&Snippet> = snippets.iter().collect();
    sorted.sort_by_cached_key(|snippet| {
        (
            Reverse(last_run_on(snippet, server_id)),
            snippet.name.to_lowercase(),
        )
    });
    sorted.into_iter().map(|snippet| snippet.id).collect()
}

/// Puts `snippets` in the order the list was opened with. Those added since go last.
fn keep_order(snippets: &mut [Snippet], order: &[Uuid]) {
    snippets.sort_by_key(|snippet| {
        let place = order.iter().position(|id| *id == snippet.id);
        place.unwrap_or(order.len())
    });
}

/// The first line that says something, for a hint of what the snippet does.
fn first_line(script: &str) -> SharedString {
    script
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_string()
        .into()
}

/// Only the button runs it: a stray click on the row must not send a
/// command to the server. A host's own snippet also has an edit button.
fn snippet_row(
    ix: usize,
    row: &Row,
    is_startup: bool,
    is_own: bool,
    cx: &Context<ServerPanel>,
) -> Div {
    let snippet_id = row.id;
    let text = cx.theme().foreground;
    let group: SharedString = format!("server-snippet-{is_own}-{ix}").into();
    let run_id = if is_own {
        ("server-own-snippet-run", ix)
    } else {
        ("server-shared-snippet-run", ix)
    };
    h_flex()
        .group(group.clone())
        .gap(rems_from_px(4.))
        .pl(rems_from_px(8.))
        .pr(rems_from_px(4.))
        .py(rems_from_px(5.))
        .rounded(rems_from_px(theme::row_radius()))
        .hover(|s| s.bg(theme::row_hover()))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(rems_from_px(2.))
                .child(
                    h_flex()
                        .gap(rems_from_px(6.))
                        .items_center()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(rems_from_px(13.))
                                .text_color(text)
                                .child(row.name.clone()),
                        )
                        .when(is_startup, |el| el.child(on_connect_tag())),
                )
                .child(
                    div()
                        .truncate()
                        .font_family(theme::mono_font())
                        .text_size(rems_from_px(11.))
                        .text_color(theme::text_dim())
                        .child(first_line(&row.script)),
                ),
        )
        .when(is_own, |el| {
            let snippet = HostSnippet {
                id: row.id,
                name: row.name.clone(),
                script: row.script.clone(),
            };
            el.child(
                row_button(
                    ("server-own-snippet-edit", ix),
                    "icons/pen-line.svg",
                    tr("Edit"),
                    cx,
                )
                .opacity(0.)
                .group_hover(group.clone(), |s| s.opacity(1.))
                .focus_visible(|s| s.opacity(1.).border_1().border_color(theme::focus_ring()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.ask_to_open_editor(Some((snippet.clone(), is_startup)), window, cx)
                })),
            )
        })
        .child(
            row_button(run_id, "icons/play.svg", tr("Run in the terminal"), cx).on_click(
                cx.listener(move |_, _, _, cx| {
                    cx.emit(ServerPanelEvent::RunSnippet(snippet_id));
                }),
            ),
        )
}

fn on_connect_tag() -> Div {
    div()
        .flex_none()
        .px(rems_from_px(5.))
        .rounded(rems_from_px(4.))
        .bg(theme::field())
        .text_size(rems_from_px(11.))
        .text_color(crate::theme::muted_gray())
        .child(tr("on connect"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::format::SnippetUsage;

    #[test]
    fn a_run_does_not_move_the_rows_on_screen() {
        let server_id = Uuid::new_v4();
        let snippet = |name: &str, at: Option<i64>| Snippet {
            id: Uuid::new_v4(),
            name: name.to_string(),
            description: None,
            body: SnippetBody::Script {
                content: String::new(),
            },
            usages: at
                .map(|at| SnippetUsage { server_id, at })
                .into_iter()
                .collect(),
            created_at: 0,
            updated_at: 0,
        };
        let names = |snippets: &[Snippet]| -> String {
            snippets
                .iter()
                .map(|snippet| snippet.name.as_str())
                .collect()
        };
        let mut snippets = vec![
            snippet("b", None),
            snippet("a", None),
            snippet("c", Some(1)),
        ];
        let order = last_run_first(&snippets, server_id);
        keep_order(&mut snippets, &order);
        assert_eq!(names(&snippets), "cab");

        // "b" runs, "a" is deleted, and two are added.
        snippets[2].usages.push(SnippetUsage { server_id, at: 2 });
        snippets.remove(1);
        snippets.insert(0, snippet("z", Some(3)));
        snippets.push(snippet("y", None));
        keep_order(&mut snippets, &order);
        assert_eq!(names(&snippets), "cbzy");

        let next = last_run_first(&snippets, server_id);
        keep_order(&mut snippets, &next);
        assert_eq!(names(&snippets), "zbcy", "shown again");
    }

    #[test]
    fn a_snippet_without_a_name_is_named_after_its_first_line() {
        assert_eq!(default_name("cd /srv/app\nls"), "cd /srv/app");
        assert_eq!(
            default_name("docker compose -f /srv/app/compose.yml logs -f web"),
            "docker compose -f /srv/app/compo\u{2026}"
        );
    }
}
