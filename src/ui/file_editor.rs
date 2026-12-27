//! The built-in editor for one text file of the server. It works on the copy
//! in the cache: saving writes that copy, and `SftpBrowser` uploads it the way
//! it does for a file edited in another app.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gpui::prelude::*;
use gpui::{
    actions, div, App, Context, Entity, EventEmitter, Focusable as _, SharedString, Subscription,
    Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, Escape, Rope, TabSize},
    v_flex, ActiveTheme as _, Disableable as _, IconName, Sizable as _,
};

use crate::core_errors::tr_error;
use crate::file_edit::SyncState;
use crate::i18n::tr;
use crate::theme;
use crate::trf;
use crate::ui::confirm_dialog::{ask_to_save, UnsavedAnswer};
use crate::ui::file_text::{
    colour_language, decode, encode, indents_with_tabs, language_for, replace_file, FileFormat,
    FileText, LineEnding, NotEditable, EDIT_MAX_BYTES,
};
use crate::ui::{controls, keymap, rems_from_px};

actions!(file_editor, [SaveFile]);

pub const KEY_CONTEXT: &str = "FileEditor";

pub enum FileEditorEvent {
    /// The copy in the cache holds the text on screen: send it if it is unsent.
    Saved,
    /// The host refused the file, and the user wants it saved as root.
    RootWanted,
    /// The user is done with the file. `next` is one that waited for this.
    Left { next: Option<PathBuf> },
}

/// The file as another app, or a reload from the host, left it in the cache.
struct DiskVersion {
    mtime: Option<SystemTime>,
    /// `Err` says why it cannot be shown.
    text: Result<FileText, String>,
}

pub struct FileEditor {
    local: PathBuf,
    remote: String,
    name: String,
    format: FileFormat,
    /// The text of the copy in the cache. `None` when it cannot be shown, so
    /// that the text on screen counts as changed.
    saved: Option<Rope>,
    disk_mtime: Option<SystemTime>,
    /// Waits for the user's answer when there is unsaved text.
    incoming: Option<DiskVersion>,
    /// Another file that wants this place; asked about at the next render.
    next: Option<PathBuf>,
    sync: SyncState,
    /// The host does not have what the copy in the cache holds.
    is_unsent: bool,
    is_root: bool,
    save_error: Option<String>,
    /// Made on the first render: it needs the `Window`.
    editor: Option<Entity<EditorState>>,
    is_focus_wanted: bool,
    _editor_observer: Option<Subscription>,
}

impl EventEmitter<FileEditorEvent> for FileEditor {}

fn mtime_of(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Read on the UI thread: the size limit keeps it to a few milliseconds.
fn read_version(local: &Path, name: &str) -> DiskVersion {
    // Before the read, so that a write during it shows as a newer version.
    let mtime = mtime_of(local);
    let read = || -> Result<FileText, String> {
        let could_not_open = |e: std::io::Error| {
            trf!(
                "Could not open {filename}: {error}",
                filename = name,
                error = tr_error(&e)
            )
        };
        let size = std::fs::metadata(local).map_err(could_not_open)?.len();
        if size > EDIT_MAX_BYTES {
            return Err(NotEditable::TooLarge.message(name));
        }
        let bytes = std::fs::read(local).map_err(could_not_open)?;
        decode(&bytes).map_err(|reason| reason.message(name))
    };
    DiskVersion {
        mtime,
        text: read(),
    }
}

impl FileEditor {
    /// `Err` is a message for the user: the file cannot be edited here.
    pub fn open(local: PathBuf, remote: String) -> Result<Self, String> {
        let name = Path::new(&remote)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| remote.clone());
        let version = read_version(&local, &name);
        let file = version.text?;
        Ok(Self {
            local,
            remote,
            name,
            format: file.format,
            saved: Some(Rope::from(file.text)),
            disk_mtime: version.mtime,
            incoming: None,
            next: None,
            sync: SyncState::Idle,
            is_unsent: false,
            is_root: false,
            save_error: None,
            editor: None,
            is_focus_wanted: false,
            _editor_observer: None,
        })
    }

    pub fn local(&self) -> &Path {
        &self.local
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn is_read_only(&self) -> bool {
        self.format.ending == LineEnding::Mixed
    }

    pub fn is_changed(&self, cx: &App) -> bool {
        let Some(editor) = &self.editor else {
            return self.saved.is_none();
        };
        self.saved.as_ref() != Some(editor.read(cx).text())
    }

    pub fn set_sync(
        &mut self,
        sync: SyncState,
        is_unsent: bool,
        is_root: bool,
        cx: &mut Context<Self>,
    ) {
        self.sync = sync;
        self.is_unsent = is_unsent;
        self.is_root = is_root;
        cx.notify();
    }

    /// Whether the copy on disk is the one this editor wrote or has read.
    pub fn knows_disk(&self) -> bool {
        mtime_of(&self.local) == self.disk_mtime
    }

    /// The copy in the cache may have changed: show the new version, after a
    /// question when there is unsaved text.
    pub fn read_disk_again(&mut self, cx: &mut Context<Self>) {
        let mtime = mtime_of(&self.local);
        let known = self.incoming.as_ref().map_or(self.disk_mtime, |v| v.mtime);
        if mtime.is_none() || mtime == known {
            return;
        }
        self.incoming = Some(read_version(&self.local, &self.name));
        cx.notify();
    }

    /// Write the text to the cache and have it sent. False when it was not
    /// written; the text stays and the foot says why.
    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        self.save_error = None;
        cx.notify();
        if self.is_changed(cx) {
            if !self.knows_disk() {
                self.read_disk_again(cx);
            }
            if self.incoming.is_some() {
                self.save_error = Some(tr("choose a version above first").into());
                return false;
            }
            if let Err(e) = self.write(cx) {
                tracing::warn!(target: "flint::file_edit", ?e, local = %self.local.display(), "editor could not save");
                self.save_error = Some(tr_error(&e));
                return false;
            }
        }
        cx.emit(FileEditorEvent::Saved);
        true
    }

    fn write(&mut self, cx: &App) -> std::io::Result<()> {
        let Some(editor) = self.editor.as_ref().filter(|_| !self.is_read_only()) else {
            return Ok(());
        };
        let text = editor.read(cx).text().clone();
        let mtime = replace_file(&self.local, &encode(&text.to_string(), self.format))?;
        self.disk_mtime = Some(mtime);
        self.saved = Some(text);
        Ok(())
    }

    /// The editor goes away with nobody to ask: keep unsaved text in the
    /// cache, where opening the file again finds it.
    pub fn rescue(&mut self, cx: &App) {
        if !self.is_changed(cx) {
            return;
        }
        match self.write(cx) {
            Ok(()) => tracing::info!(
                target: "flint::file_edit",
                local = %self.local.display(),
                "unsaved text kept in the cache",
            ),
            Err(e) => {
                tracing::error!(target: "flint::file_edit", ?e, local = %self.local.display(), "unsaved text was lost")
            }
        }
    }

    /// Give the place to `next`, after a question when there is unsaved text.
    pub fn leave_for(&mut self, next: PathBuf, cx: &mut Context<Self>) {
        self.next = Some(next);
        cx.notify();
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|editor| editor.focus_handle(cx).contains_focused(window, cx))
    }

    /// Take the keys, now or as soon as there is something to take them.
    pub fn focus(&mut self, window: &mut Window, cx: &mut App) {
        match &self.editor {
            Some(editor) => editor.update(cx, |editor, cx| editor.focus(window, cx)),
            None => self.is_focus_wanted = true,
        }
    }

    fn leave_asking(&mut self, next: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_changed(cx) {
            cx.emit(FileEditorEvent::Left { next });
            return;
        }
        let this = cx.weak_entity();
        ask_to_save(&self.name, window, cx, move |answer, _, cx| {
            let next = next.clone();
            this.update(cx, |this, cx| {
                if answer == UnsavedAnswer::Discard || this.save(cx) {
                    cx.emit(FileEditorEvent::Left { next });
                }
            })
            .ok();
        });
    }

    fn ensure_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.is_some() {
            return;
        }
        let text = self.saved.as_ref().map(Rope::to_string).unwrap_or_default();
        let language = colour_language(&self.name, &text);
        let tab = TabSize {
            hard_tabs: indents_with_tabs(&text, language_for(&self.name)),
            ..TabSize::default()
        };
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .soft_wrap(false)
                // Only what the user types may end up in the file.
                .auto_close(false)
                // Finding what to fold walks the whole file by recursion.
                .folding(false)
                .tab_size(tab)
                .language(language);
            state.set_value(text, window, cx);
            state
        });
        // The dot, the cursor position and "Saved" follow the text.
        self._editor_observer = Some(cx.observe(&editor, |_, _, cx| cx.notify()));
        self.editor = Some(editor);
    }

    /// Put the version on disk on screen in place of the text there.
    fn load_incoming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(DiskVersion {
            mtime,
            text: Ok(file),
        }) = self.incoming.take_if(|version| version.text.is_ok())
        else {
            return;
        };
        self.format = file.format;
        self.disk_mtime = mtime;
        self.save_error = None;
        let text = Rope::from(file.text);
        if let Some(editor) = &self.editor {
            // The cursor stays when nothing changed.
            if editor.read(cx).text() != &text {
                editor.update(cx, |editor, cx| {
                    editor.set_value(text.to_string(), window, cx)
                });
            }
        }
        self.saved = Some(text);
        cx.notify();
    }

    /// Keep the text on screen; the next save writes it over the version on disk.
    fn keep_text(&mut self, cx: &mut Context<Self>) {
        let Some(version) = self.incoming.take() else {
            return;
        };
        self.disk_mtime = version.mtime;
        self.save_error = None;
        // Its BOM and line ends stay too: they belong to the text on screen.
        self.saved = version.text.ok().map(|file| Rope::from(file.text));
        cx.notify();
    }
}

/// Whether root could save what the host refused.
fn is_refused_for_user(sync: &SyncState, is_root: bool) -> bool {
    let is_denied = |error: &str| error.to_lowercase().contains("permission denied");
    !is_root && matches!(sync, SyncState::Error(error) if is_denied(error))
}

/// What the foot says about the file, and whether it is a problem.
fn state_text(
    save_error: Option<&str>,
    is_changed: bool,
    is_unsent: bool,
    sync: &SyncState,
) -> (String, bool) {
    if let Some(error) = save_error {
        return (trf!("Not saved: {error}", error = error), true);
    }
    match sync {
        SyncState::Uploading => (tr("Saving\u{2026}").into(), false),
        SyncState::Conflict => (tr("Not sent: the file changed on the host").into(), true),
        SyncState::Error(error) => (trf!("Not sent: {error}", error = tr_error(error)), true),
        SyncState::Idle | SyncState::Synced { .. } if is_unsent => (tr("Not sent").into(), true),
        SyncState::Synced { .. } if !is_changed => (tr("Saved").into(), false),
        SyncState::Idle | SyncState::Synced { .. } => (String::new(), false),
    }
}

impl FileEditor {
    fn render_head(&self, has_dot: bool, cx: &mut Context<Self>) -> gpui::Div {
        h_flex()
            .h(rems_from_px(36.))
            .flex_none()
            .pl(rems_from_px(12.))
            .pr(rems_from_px(10.))
            .gap(rems_from_px(8.))
            .items_center()
            .border_b_1()
            .border_color(theme::border())
            .child(
                div()
                    .flex_none()
                    .max_w_1_2()
                    .truncate()
                    .text_size(rems_from_px(13.))
                    .text_color(theme::text())
                    .child(self.name.clone()),
            )
            .children(has_dot.then(|| {
                div()
                    .flex_none()
                    .size(rems_from_px(7.))
                    .rounded_full()
                    .bg(theme::accent())
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::mono_font())
                    .text_size(rems_from_px(12.))
                    .text_color(crate::theme::muted_gray())
                    .child(self.remote.clone()),
            )
            .child(
                Button::new("editor-save")
                    .small()
                    .h(rems_from_px(24.))
                    .primary()
                    .child(tr("Save"))
                    .disabled(self.is_read_only() || !has_dot)
                    .tooltip(keymap::with_label(tr("Save"), "files.save_edit", cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.save(cx);
                    })),
            )
            .child(
                Button::new("editor-close")
                    .ghost()
                    .small()
                    .size(rems_from_px(24.))
                    .icon(IconName::Close)
                    .tooltip(tr("Close"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.leave_asking(None, window, cx)),
                    ),
            )
    }

    /// A line across the top: the file is read-only, or changed elsewhere.
    fn render_notice(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let bar = |text: SharedString| {
            h_flex()
                .flex_none()
                .px(rems_from_px(12.))
                .py(rems_from_px(6.))
                .gap(rems_from_px(8.))
                .items_center()
                .bg(theme::card())
                .border_b_1()
                .border_color(theme::border())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(rems_from_px(13.))
                        .text_color(theme::text())
                        .child(text),
                )
        };
        let Some(version) = &self.incoming else {
            return self.is_read_only().then(|| {
                bar(tr("Read only: the lines of this file end in different ways, and saving it here would change them.").into())
            });
        };
        let keep = controls::quiet_button("editor-keep", tr("Keep my text"))
            .on_click(cx.listener(|this, _, _, cx| this.keep_text(cx)));
        Some(match &version.text {
            Ok(_) => bar(tr("This file was changed outside the editor.").into())
                .child(keep)
                .child(
                    controls::quiet_button("editor-load", tr("Load the new version")).on_click(
                        cx.listener(|this, _, window, cx| this.load_incoming(window, cx)),
                    ),
                ),
            Err(reason) => bar(format!(
                "{} {reason}",
                tr("This file was changed outside the editor.")
            )
            .into())
            .child(keep),
        })
    }

    fn render_foot(&self, is_changed: bool, cx: &mut Context<Self>) -> gpui::Div {
        let position = self
            .editor
            .as_ref()
            .map(|editor| editor.read(cx).cursor_position())
            .unwrap_or_default();
        let (state, is_problem) = state_text(
            self.save_error.as_deref(),
            is_changed,
            self.is_unsent,
            &self.sync,
        );
        h_flex()
            .h(rems_from_px(24.))
            .flex_none()
            .px(rems_from_px(12.))
            .gap(rems_from_px(14.))
            .items_center()
            .border_t_1()
            .border_color(theme::border())
            .text_size(rems_from_px(12.))
            .text_color(crate::theme::muted_gray())
            .child(div().flex_none().child(trf!(
                "Line {line}, column {column}",
                line = position.line + 1,
                column = position.character + 1
            )))
            .children((self.format.ending == LineEnding::Crlf).then_some("CRLF"))
            .children(
                self.is_root
                    .then(|| div().text_color(cx.theme().warning).child("root")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .when(is_problem, |el| el.text_color(cx.theme().danger))
                    .child(state),
            )
            .children(is_refused_for_user(&self.sync, self.is_root).then(|| {
                Button::new("editor-save-root")
                    .xsmall()
                    .child(tr("Save as root"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(FileEditorEvent::RootWanted)))
            }))
    }
}

impl Render for FileEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_editor(window, cx);
        let is_unread_only = self.incoming.as_ref().is_some_and(|version| {
            let shown = self.editor.as_ref().map(|editor| editor.read(cx).text());
            matches!(&version.text, Ok(file) if shown.is_some_and(|text| *text == file.text.as_str()))
        });
        if is_unread_only || !self.is_changed(cx) {
            self.load_incoming(window, cx);
        }
        if std::mem::take(&mut self.is_focus_wanted) {
            self.focus(window, cx);
        }
        if let Some(next) = self.next.take() {
            // A dialog cannot be opened while the window draws.
            let this = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                this.update(cx, |this, cx| this.leave_asking(Some(next), window, cx))
                    .ok();
            });
        }
        let is_changed = self.is_changed(cx);
        v_flex()
            .size_full()
            .min_w_0()
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &SaveFile, _, cx| {
                this.save(cx);
            }))
            // Stops here: Escape closes the search field, never the editor.
            .on_action(|_: &Escape, _, _| {})
            .bg(theme::modal_surface())
            .child(self.render_head(is_changed || self.is_unsent, cx))
            .children(self.render_notice(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .children(self.editor.as_ref().map(|editor| {
                        Editor::new(editor)
                            .readonly(self.is_read_only())
                            .bordered(false)
                            .h_full()
                            .text_size(rems_from_px(13.))
                    })),
            )
            .child(self.render_foot(is_changed, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_foot_never_says_saved_for_text_that_is_not_on_the_host() {
        let synced = SyncState::Synced {
            at: std::time::SystemTime::UNIX_EPOCH,
        };
        let failed = SyncState::Error("no space".into());
        let text = |error, is_changed, is_unsent, sync: &SyncState| {
            state_text(error, is_changed, is_unsent, sync)
        };
        assert_eq!(text(None, false, false, &synced), ("Saved".into(), false));
        assert_eq!(text(None, true, false, &synced), (String::new(), false));
        assert_eq!(text(None, false, true, &synced), ("Not sent".into(), true));
        assert_eq!(
            text(None, false, true, &failed),
            ("Not sent: no space".into(), true)
        );
        assert!(text(None, false, false, &SyncState::Conflict).1);
        assert_eq!(
            text(Some("disk full"), true, false, &synced),
            ("Not saved: disk full".into(), true)
        );
    }

    #[test]
    fn root_is_offered_only_for_a_refusal() {
        let denied = SyncState::Error("cannot write /etc/x: Permission denied".into());
        assert!(is_refused_for_user(&denied, false));
        assert!(!is_refused_for_user(&denied, true));
        assert!(!is_refused_for_user(
            &SyncState::Error("Timeout".into()),
            false
        ));
        assert!(!is_refused_for_user(&SyncState::Conflict, false));
    }
}
