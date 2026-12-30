//! A transfer whose target name is already taken: what the user is asked, the
//! rules behind the answers, and the dialog that asks.

use gpui::prelude::*;
use gpui::{div, px, App, Context, WeakEntity};
use gpui_component::{
    button::Button, checkbox::Checkbox, dialog::Dialog, h_flex, v_flex, WindowExt as _,
};

use crate::i18n::tr;
use crate::ui::confirm_dialog::is_enter_for_button;
use crate::ui::file_pane::{fmt_mtime, fmt_size};
use crate::ui::sftp_browser::Side;
use crate::ui::{controls, dialog_chrome};
use crate::ui::{rems_from_px, scaled_px};
use crate::{trf, trn};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictChoice {
    Overwrite,
    Skip,
    KeepBoth,
}

/// What is known about one side of a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileFacts {
    pub is_folder: bool,
    pub size: u64,
    /// Seconds since the epoch; 0 when unknown.
    pub mtime: u32,
}

/// One end of a transfer: this computer or one of the two servers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Endpoint {
    Local,
    Server(Side),
}

#[derive(Clone, Debug)]
pub struct TransferConflict<E = Endpoint> {
    /// Tells this conflict apart from the next one in the queue, so a late
    /// answer from a closed dialog cannot resolve the wrong one.
    pub id: u64,
    pub name: String,
    pub from: E,
    pub to: E,
    /// How the dialog names the place the transfer lands in: "this computer"
    /// or the server's name.
    pub target_label: String,
    /// The path of the item at `from`.
    pub source_path: String,
    /// The folder at `to` the transfer lands in.
    pub target_dir: String,
    pub source: FileFacts,
    pub existing: FileFacts,
}

/// A view that holds transfers back until the user says what to do with a
/// name that is taken.
pub trait AnswersConflicts: Sized + 'static {
    fn conflict_count(&self) -> usize;
    fn is_choice_for_all(&self) -> bool;
    fn set_choice_for_all(&mut self, is_for_all: bool);

    /// Apply the answer to conflict `id`, and to every other waiting one when
    /// the "for all" box is ticked. Does nothing when `id` is no longer the
    /// one being asked about.
    fn resolve_conflict(&mut self, id: u64, choice: ConflictChoice, cx: &mut Context<Self>);
}

impl<E> TransferConflict<E> {
    /// A file cannot replace a folder, nor a folder a file.
    pub fn can_overwrite(&self) -> bool {
        self.source.is_folder == self.existing.is_folder
    }

    fn is_folder_merge(&self) -> bool {
        self.source.is_folder && self.existing.is_folder
    }
}

impl TransferConflict {
    /// True when the server on `side` is one end of the transfer.
    pub fn involves(&self, side: Side) -> bool {
        [self.from, self.to].contains(&Endpoint::Server(side))
    }
}

/// Archive endings that count as one extension, so a second `backup.tar.gz`
/// becomes `backup (1).tar.gz`.
const DOUBLE_EXTENSIONS: [&str; 4] = [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"];

/// Where the extension of a file name starts, dot included.
pub(crate) fn extension_start(name: &str) -> Option<usize> {
    // ASCII lowercasing keeps every byte in place, so the lengths match.
    let lower = name.to_ascii_lowercase();
    let double = DOUBLE_EXTENSIONS
        .iter()
        .find(|ending| lower.ends_with(**ending));
    match double {
        Some(ending) => Some(name.len() - ending.len()),
        None => name.rfind('.'),
    }
}

/// First name of the form `report (1).txt`, `report (2).txt`, ... that is not
/// taken. A folder name is never split at a dot.
pub fn free_name(name: &str, is_folder: bool, is_taken: impl Fn(&str) -> bool) -> String {
    let (stem, extension) = match extension_start(name) {
        // A leading dot is a hidden file, not an extension.
        Some(dot) if dot > 0 && !is_folder => name.split_at(dot),
        _ => (name, ""),
    };
    (1u32..)
        .map(|number| format!("{stem} ({number}){extension}"))
        .find(|candidate| !is_taken(candidate))
        .unwrap_or_else(|| format!("{stem} (copy){extension}"))
}

fn facts_line(label: &str, facts: &FileFacts) -> String {
    let mut parts = Vec::new();
    if facts.is_folder {
        parts.push(tr("folder").to_string());
    } else {
        parts.push(fmt_size(facts.size));
    }
    if facts.mtime != 0 {
        parts.push(trf!("changed {when}", when = fmt_mtime(facts.mtime)));
    }
    format!("{label}: {}", parts.join(", "))
}

fn for_all_label(other_count: usize) -> String {
    trn!(
        other_count,
        "Do the same for the {count} other conflict",
        "Do the same for the {count} other conflicts"
    )
}

fn explanation<E>(conflict: &TransferConflict<E>) -> Option<&'static str> {
    if !conflict.can_overwrite() {
        return Some(tr("A file cannot replace a folder, or a folder a file. \
             Skip it or keep both under a new name."));
    }
    if conflict.is_folder_merge() {
        return Some(tr(
            "Merge copies into the existing folder. Files inside it that have \
             the same name are replaced without asking.",
        ));
    }
    None
}

fn place_line<E>(conflict: &TransferConflict<E>) -> String {
    trf!(
        "In {folder} on {host}.",
        folder = conflict.target_dir,
        host = conflict.target_label
    )
}

fn resolve<V: AnswersConflicts>(
    view: &WeakEntity<V>,
    id: u64,
    choice: ConflictChoice,
    cx: &mut App,
) {
    view.update(cx, |view, cx| view.resolve_conflict(id, choice, cx))
        .ok();
}

fn choice_button<V: AnswersConflicts>(
    button: Button,
    view: &WeakEntity<V>,
    id: u64,
    choice: ConflictChoice,
) -> Button {
    let view = view.clone();
    button.on_click(move |_, window, cx| {
        window.close_dialog(cx);
        resolve(&view, id, choice, cx);
    })
}

/// Build the dialog for `conflict`. Called on every repaint of the dialog, so
/// the count and the checkbox are read from the view each time.
pub fn transfer_conflict_dialog<V: AnswersConflicts, E>(
    dialog: Dialog,
    conflict: &TransferConflict<E>,
    view: &WeakEntity<V>,
    cx: &mut App,
) -> Dialog {
    let (pending_count, is_for_all) = view
        .read_with(cx, |view, _| {
            (view.conflict_count(), view.is_choice_for_all())
        })
        .unwrap_or((1, false));
    let other_count = pending_count.saturating_sub(1);
    let muted = crate::theme::muted_gray();
    let id = conflict.id;

    let overwrite_label = if conflict.is_folder_merge() {
        tr("Merge")
    } else {
        tr("Overwrite")
    };

    let toggle_view = view.clone();
    let close_view = view.clone();
    let enter_view = view.clone();

    dialog_chrome(dialog)
        .w(scaled_px(px(480.), cx))
        // Enter keeps both, as the filled button does.
        .on_ok(move |_, window, cx| {
            if !is_enter_for_button(window, cx) {
                window.close_dialog(cx);
                resolve(&enter_view, id, ConflictChoice::KeepBoth, cx);
            }
            // Closed by hand above: the next conflict may have its dialog up already.
            false
        })
        // Escape, the close button or a click outside: this one item is not
        // transferred.
        .on_close(move |_, _, cx| {
            close_view
                .update(cx, |view, cx| {
                    // Only this one, whatever the "for all" box says.
                    view.set_choice_for_all(false);
                    view.resolve_conflict(id, ConflictChoice::Skip, cx)
                })
                .ok();
        })
        .child(
            v_flex()
                .gap(rems_from_px(10.))
                .child(controls::dialog_title(trf!(
                    "\"{name}\" already exists",
                    name = conflict.name
                )))
                .child(
                    div()
                        .text_size(rems_from_px(13.))
                        .text_color(crate::theme::text())
                        .child(place_line(conflict)),
                )
                .child(
                    v_flex()
                        .gap(rems_from_px(2.))
                        .text_size(rems_from_px(12.))
                        .text_color(muted)
                        .child(facts_line(tr("Incoming"), &conflict.source))
                        .child(facts_line(tr("Existing"), &conflict.existing)),
                )
                .children(explanation(conflict).map(|text| {
                    div()
                        .text_size(rems_from_px(13.))
                        .text_color(crate::theme::text())
                        .child(text)
                }))
                .when(other_count > 0, |this| {
                    this.child(
                        Checkbox::new("transfer-conflict-all")
                            .checked(is_for_all)
                            .label(for_all_label(other_count))
                            .on_click(move |checked: &bool, window, cx| {
                                toggle_view
                                    .update(cx, |view, _| view.set_choice_for_all(*checked))
                                    .ok();
                                window.refresh();
                            }),
                    )
                })
                // No `DialogAction` around the buttons: it turns every click
                // into a second, delayed close that can hit the next dialog.
                .child(
                    div().mt(rems_from_px(4.)).child(controls::dialog_footer(
                        choice_button(
                            controls::quiet_button("transfer-conflict-skip", tr("Skip")),
                            view,
                            id,
                            ConflictChoice::Skip,
                        ),
                        h_flex()
                            .gap(rems_from_px(8.))
                            .when(conflict.can_overwrite(), |this| {
                                this.child(choice_button(
                                    controls::quiet_button(
                                        "transfer-conflict-overwrite",
                                        overwrite_label,
                                    ),
                                    view,
                                    id,
                                    ConflictChoice::Overwrite,
                                ))
                            })
                            .child(choice_button(
                                controls::primary_button(
                                    "transfer-conflict-keep-both",
                                    tr("Keep both"),
                                ),
                                view,
                                id,
                                ConflictChoice::KeepBoth,
                            )),
                    )),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(is_folder: bool) -> FileFacts {
        FileFacts {
            is_folder,
            size: 0,
            mtime: 0,
        }
    }

    fn conflict(source_is_folder: bool, existing_is_folder: bool) -> TransferConflict {
        TransferConflict {
            id: 1,
            name: "item".to_string(),
            from: Endpoint::Local,
            to: Endpoint::Server(Side::Right),
            target_label: "web-01".to_string(),
            source_path: "/home/me/item".to_string(),
            target_dir: "/srv".to_string(),
            source: facts(source_is_folder),
            existing: facts(existing_is_folder),
        }
    }

    #[test]
    fn free_name_numbers_before_the_extension() {
        assert_eq!(free_name("config.yml", false, |_| false), "config (1).yml");
    }

    #[test]
    fn free_name_skips_taken_numbers() {
        let taken = ["config (1).yml", "config (2).yml"];
        assert_eq!(
            free_name("config.yml", false, |name| taken.contains(&name)),
            "config (3).yml"
        );
    }

    #[test]
    fn free_name_splits_only_the_last_extension() {
        assert_eq!(
            free_name("site.min.js", false, |_| false),
            "site.min (1).js"
        );
    }

    #[test]
    fn free_name_keeps_a_tar_archive_ending_whole() {
        assert_eq!(
            free_name("backup.tar.gz", false, |_| false),
            "backup (1).tar.gz"
        );
        assert_eq!(
            free_name("Backup.TAR.XZ", false, |_| false),
            "Backup (1).TAR.XZ"
        );
        // Nothing but the ending: a hidden file, as `.bashrc` is.
        assert_eq!(free_name(".tar.gz", false, |_| false), ".tar.gz (1)");
        assert_eq!(free_name("logs.tar.gz", true, |_| false), "logs.tar.gz (1)");
    }

    #[test]
    fn free_name_keeps_hidden_and_plain_names_whole() {
        assert_eq!(free_name(".bashrc", false, |_| false), ".bashrc (1)");
        assert_eq!(free_name("Makefile", false, |_| false), "Makefile (1)");
    }

    #[test]
    fn free_name_never_splits_a_folder_name() {
        assert_eq!(free_name("site.d", true, |_| false), "site.d (1)");
    }

    #[test]
    fn overwrite_needs_the_same_kind_on_both_sides() {
        assert!(conflict(false, false).can_overwrite());
        assert!(conflict(true, true).can_overwrite());
        assert!(!conflict(false, true).can_overwrite());
        assert!(!conflict(true, false).can_overwrite());
    }

    #[test]
    fn the_dialog_names_the_place_the_transfer_lands_in() {
        assert_eq!(place_line(&conflict(false, false)), "In /srv on web-01.");
    }

    #[test]
    fn a_conflict_involves_the_servers_at_its_two_ends() {
        let upload = conflict(false, false);
        assert!(upload.involves(Side::Right));
        assert!(!upload.involves(Side::Left));
        let copy = TransferConflict {
            from: Endpoint::Server(Side::Left),
            ..upload
        };
        assert!(copy.involves(Side::Left));
    }

    #[test]
    fn only_two_folders_merge() {
        assert!(conflict(true, true).is_folder_merge());
        assert!(!conflict(false, false).is_folder_merge());
    }

    #[test]
    fn explanation_covers_merge_and_mismatch_only() {
        assert!(explanation(&conflict(false, false)).is_none());
        assert!(explanation(&conflict(true, true)).is_some_and(|text| text.contains("Merge")));
        assert!(explanation(&conflict(true, false)).is_some_and(|text| text.contains("cannot")));
    }

    #[test]
    fn facts_line_hides_what_is_unknown() {
        let file = FileFacts {
            is_folder: false,
            size: 2048,
            mtime: 0,
        };
        assert_eq!(facts_line("Existing", &file), "Existing: 2 KB");
        assert_eq!(facts_line("Incoming", &facts(true)), "Incoming: folder");
    }
}
