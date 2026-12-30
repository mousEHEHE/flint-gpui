//! Copies between the panes of the SFTP tab, in any direction.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{div, AnyElement, Context};
use gpui_component::{h_flex, tooltip::Tooltip, v_flex, ActiveTheme as _, Icon, IconName};

use super::{FilesView, FilesViewEvent, Pane, PaneId, Place};
use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::ssh::{is_single_local_component, CancelFlag, TransferOutcome};
use crate::theme;
use crate::transfer_resume::TransferCheckpoint;
use crate::ui::file_pane::{fmt_size, EntryRef};
use crate::ui::sftp_browser::{
    copy_route, entry_facts, is_same_dir, local_facts, not_listed_message, paste_targets,
    unsafe_name_message, NEXT_TRANSFER_ID,
};
use crate::ui::transfer_conflict::{
    free_name, AnswersConflicts, ConflictChoice, FileFacts, TransferConflict,
};
use crate::ui::transfer_rate::TransferRate;
use crate::ui::{controls, rems_from_px};
use crate::{trf, trn};

/// How long a finished copy stays in the list.
const DONE_SHOWN: Duration = Duration::from_secs(4);

pub(super) struct Transfer {
    id: u64,
    name: String,
    from: Place,
    to: Place,
    source_path: String,
    target_dir: String,
    /// "from web to db"
    route: String,
    /// The panes whose connections it runs over.
    panes: Vec<PaneId>,
    cancel: CancelFlag,
    /// What has arrived, for a retry. Empty for a copy between servers.
    checkpoint: TransferCheckpoint,
    state: State,
    done: u64,
    total: u64,
    rate: TransferRate,
}

#[derive(PartialEq)]
enum State {
    Queued,
    Running,
    Done,
    Failed(String),
}

impl Transfer {
    fn is_running(&self) -> bool {
        matches!(self.state, State::Queued | State::Running)
    }

    pub(super) fn is_running_on(&self, pane: PaneId) -> bool {
        self.is_running() && self.panes.contains(&pane)
    }

    pub(super) fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn progress_text(&self) -> String {
        match &self.state {
            State::Queued => tr("Queued").to_string(),
            State::Done => tr("Done").to_string(),
            State::Failed(error) => tr_error(error),
            State::Running if self.total == 0 => fmt_size(self.done),
            State::Running => {
                let percent = (self.done.min(self.total) * 100) / self.total;
                let size = fmt_size(self.total);
                match self.rate.bytes_per_sec(Instant::now()) {
                    Some(speed) => {
                        format!("{percent}% \u{b7} {size} \u{b7} {}/s", fmt_size(speed))
                    }
                    None => format!("{percent}% \u{b7} {size}"),
                }
            }
        }
    }
}

fn file_name(path: &str) -> Option<&str> {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
}

/// Copying onto itself would empty the file, and a folder into itself never ends.
fn is_onto_itself(item: &str, target_dir: &str) -> bool {
    let target = Path::new(target_dir);
    Path::new(item).parent() == Some(target) || target.starts_with(item)
}

/// Links to folders are left out, as in every other transfer: they can loop.
fn copy_tree(from: &Path, to: &Path, cancel: &CancelFlag) -> std::io::Result<usize> {
    if cancel.load(Ordering::Relaxed) {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    if !std::fs::metadata(from)?.is_dir() {
        return std::fs::copy(from, to).map(|_| 0);
    }
    std::fs::create_dir_all(to)?;
    let mut skipped = 0;
    for child in std::fs::read_dir(from)? {
        let child = child?;
        let is_link = child.file_type()?.is_symlink();
        if is_link && !child.path().is_file() {
            skipped += 1;
            continue;
        }
        skipped += copy_tree(&child.path(), &to.join(child.file_name()), cancel)?;
    }
    Ok(skipped)
}

impl FilesView {
    pub fn running_transfers(&self) -> usize {
        self.transfers.iter().filter(|t| t.is_running()).count()
    }

    pub fn running_transfers_with(&self, hosts: &[String]) -> usize {
        let is_with = |place: &Place| matches!(place, Place::Server(id) if hosts.contains(id));
        self.transfers
            .iter()
            .filter(|t| t.is_running() && (is_with(&t.from) || is_with(&t.to)))
            .count()
    }

    pub fn pending_conflict(&self) -> Option<&TransferConflict<Place>> {
        self.conflicts.front()
    }

    pub(super) fn paste(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some((from, items)) = self.copied.clone() else {
            cx.emit(FilesViewEvent::Status(
                tr("Nothing to paste. Copy files first.").to_string(),
            ));
            return;
        };
        let Some(pane) = self.pane(id) else { return };
        let Some(files) = pane.files() else { return };
        let listing = files.pane.read(cx);
        // From the folder on screen it is a second copy under another name.
        let is_from_here = pane.place().as_ref() == Some(&from)
            && items
                .iter()
                .all(|item| Path::new(&item.path).parent() == Some(Path::new(&listing.path)));
        if is_from_here {
            let pairs = paste_targets(&items, &listing.path, |name| {
                listing.entries.iter().any(|entry| entry.name == name)
            });
            self.copy_within(id, pairs, cx);
            return;
        }
        self.request_transfers(from, items, id, cx);
    }

    /// Copy `items` into the folder the pane `to` shows. A name that is taken
    /// there is asked about.
    pub(super) fn request_transfers(
        &mut self,
        from: Place,
        items: Vec<EntryRef>,
        to: PaneId,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane(to) else { return };
        let (Some(target), Some(files)) = (pane.place(), pane.files()) else {
            return;
        };
        let listing = files.pane.read(cx);
        if !listing.is_listed() {
            cx.emit(FilesViewEvent::Failed(not_listed_message(&pane.label())));
            return;
        }
        let target_dir = listing.path.clone();
        let is_same_place = from == target;
        let mut running = self.running_names(&target, &target_dir);
        let mut starts = Vec::new();
        let mut conflicts = Vec::new();
        let mut refusals = Vec::new();
        for item in items {
            let Some(name) = file_name(&item.path).map(str::to_string) else {
                continue;
            };
            // A server may name a file `..\x` or `C:\x`, which would leave the folder here.
            if target == Place::Local && !is_single_local_component(&name) {
                refusals.push(unsafe_name_message(&name));
                continue;
            }
            let source = self.source_facts(&from, &item, cx);
            let existing = match &target {
                Place::Local => local_facts(&Path::new(&target_dir).join(&name)),
                Place::Server(_) => listing
                    .entries
                    .iter()
                    .find(|entry| entry.name == name)
                    .map(entry_facts),
            };
            // The same size and date: most likely the same file by another path.
            let is_same_file = is_same_place && existing == Some(source) && !source.is_folder;
            if is_same_place && (is_onto_itself(&item.path, &target_dir) || is_same_file) {
                refusals.push(trf!("{name} is already in this folder", name = name));
                continue;
            }
            match existing.or_else(|| running.contains(&name).then_some(source)) {
                Some(existing) => conflicts.push(TransferConflict {
                    id: 0,
                    name,
                    from: from.clone(),
                    to: target.clone(),
                    target_label: self.label_of(&target),
                    source_path: item.path,
                    target_dir: target_dir.clone(),
                    source,
                    existing,
                }),
                None => {
                    running.insert(name.clone());
                    starts.push((item.path, name));
                }
            }
        }
        for refusal in refusals {
            cx.emit(FilesViewEvent::Failed(refusal));
        }
        for (path, name) in starts {
            let to = target.clone();
            self.start(from.clone(), path, to, &target_dir, &name, None, cx);
        }
        for mut conflict in conflicts {
            self.next_conflict_id += 1;
            conflict.id = self.next_conflict_id;
            if self.conflicts.is_empty() {
                self.is_conflict_choice_for_all = false;
            }
            self.conflicts.push_back(conflict);
        }
        if !self.conflicts.is_empty() {
            cx.emit(FilesViewEvent::TransferConflict);
        }
    }

    fn source_facts(&self, from: &Place, item: &EntryRef, cx: &Context<Self>) -> FileFacts {
        let unknown = FileFacts {
            is_folder: item.is_dir,
            size: 0,
            mtime: 0,
        };
        if *from == Place::Local {
            return local_facts(Path::new(&item.path)).unwrap_or(unknown);
        }
        let dir = Path::new(&item.path).parent();
        self.panes
            .iter()
            .filter(|pane| pane.place().as_ref() == Some(from))
            .filter_map(Pane::files)
            .map(|files| files.pane.read(cx))
            .filter(|listing| dir == Some(Path::new(&listing.path)))
            .find_map(|listing| listing.entry_at(&item.path).map(entry_facts))
            .unwrap_or(unknown)
    }

    fn running_names(&self, to: &Place, dir: &str) -> HashSet<String> {
        self.transfers
            .iter()
            .filter(|t| t.is_running() && t.to == *to && is_same_dir(&t.target_dir, dir))
            .map(|t| t.name.clone())
            .collect()
    }

    fn pane_with(&self, place: &Place) -> Option<PaneId> {
        self.panes
            .iter()
            .find(|pane| pane.place().as_ref() == Some(place) && pane.sftp().is_some())
            .map(|pane| pane.id)
    }

    #[allow(clippy::too_many_arguments)]
    fn start(
        &mut self,
        from: Place,
        source_path: String,
        to: Place,
        target_dir: &str,
        name: &str,
        checkpoint: Option<TransferCheckpoint>,
        cx: &mut Context<Self>,
    ) {
        // Either server may have gone while a taken name was asked about.
        let is_up = |place: &Place| *place == Place::Local || self.sftp_of(place).is_some();
        if !is_up(&from) || !is_up(&to) {
            cx.emit(FilesViewEvent::Failed(
                tr("The server of this pane is not connected.").to_string(),
            ));
            return;
        }
        let id = NEXT_TRANSFER_ID.fetch_add(1, Ordering::Relaxed);
        let transfer = Transfer {
            id,
            name: name.to_string(),
            source_path: source_path.clone(),
            target_dir: target_dir.to_string(),
            route: copy_route(&self.label_of(&from), &self.label_of(&to)),
            panes: [&from, &to]
                .into_iter()
                .filter_map(|place| self.pane_with(place))
                .collect(),
            cancel: CancelFlag::default(),
            checkpoint: checkpoint.unwrap_or_default(),
            state: State::Running,
            done: 0,
            total: 0,
            rate: TransferRate::default(),
            from,
            to,
        };
        let (cancel, checkpoint) = (transfer.cancel.clone(), transfer.checkpoint.clone());
        let remote = format!("{}/{name}", target_dir.trim_end_matches('/'));
        let local = PathBuf::from(target_dir).join(name);
        tracing::info!(
            id,
            source_path,
            target_dir,
            route = transfer.route,
            "copying between panes"
        );
        match (self.sftp_of(&transfer.from), self.sftp_of(&transfer.to)) {
            (None, Some(target)) => {
                target.upload_resumable(source_path.into(), remote, id, cancel, checkpoint)
            }
            (Some(source), None) => {
                source.download_resumable(source_path, local, id, cancel, checkpoint)
            }
            // The target's worker pulls the files and reports the progress.
            (Some(source), Some(target)) => target.relay(source, source_path, remote, id, cancel),
            (None, None) => self.copy_local(id, source_path.into(), local, cancel, cx),
        }
        self.transfers.push(transfer);
        cx.notify();
    }

    fn copy_local(
        &self,
        id: u64,
        from: PathBuf,
        to: PathBuf,
        cancel: CancelFlag,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let flag = cancel.clone();
            let result = cx
                .background_executor()
                .spawn(async move { copy_tree(&from, &to, &flag) })
                .await;
            let outcome = match result {
                Ok(skipped_links) => TransferOutcome::Done { skipped_links },
                Err(_) if cancel.load(Ordering::Relaxed) => TransferOutcome::Canceled,
                Err(e) => TransferOutcome::Failed(e.to_string()),
            };
            this.update(cx, |this, cx| this.transfer_ended(id, outcome, cx))
                .ok();
        })
        .detach();
    }

    pub(super) fn transfer_moved(
        &mut self,
        id: u64,
        done: u64,
        total: u64,
        cx: &mut Context<Self>,
    ) {
        if let Some(transfer) = self.transfers.iter_mut().find(|t| t.id == id) {
            (transfer.done, transfer.total) = (done, total);
            transfer.rate.record(Instant::now(), done);
            cx.notify();
        }
    }

    pub(super) fn transfer_waits(&mut self, id: u64, is_waiting: bool, cx: &mut Context<Self>) {
        let transfer = self.transfers.iter_mut().find(|t| t.id == id);
        if let Some(transfer) = transfer.filter(|t| t.is_running()) {
            transfer.state = match is_waiting {
                true => State::Queued,
                false => State::Running,
            };
            cx.notify();
        }
    }

    pub(super) fn transfer_ended(
        &mut self,
        id: u64,
        outcome: TransferOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.transfers.iter().position(|t| t.id == id) else {
            return;
        };
        let (to, dir) = {
            let transfer = &self.transfers[at];
            (transfer.to.clone(), transfer.target_dir.clone())
        };
        match outcome {
            TransferOutcome::Done { skipped_links } => {
                self.transfers[at].state = State::Done;
                if skipped_links > 0 {
                    cx.emit(FilesViewEvent::Status(trn!(
                        skipped_links,
                        "{count} link was left out",
                        "{count} links were left out"
                    )));
                }
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(DONE_SHOWN).await;
                    this.update(cx, |this, cx| {
                        this.transfers.retain(|t| t.id != id);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
            // Stopped because its server is gone. The row says so and offers a retry.
            TransferOutcome::Canceled if !self.transfers[at].is_running() => return,
            TransferOutcome::Canceled => {
                let transfer = self.transfers.remove(at);
                self.discard_part(&transfer);
            }
            TransferOutcome::Failed(error) => {
                tracing::warn!(id, error, "copy between panes failed");
                self.transfers[at].state = State::Failed(error);
            }
        }
        self.reload(&to, &dir, cx);
        cx.notify();
    }

    fn discard_part(&self, transfer: &Transfer) {
        transfer.checkpoint.remove_local_part();
        if let Some(sftp) = self.sftp_of(&transfer.to) {
            sftp.discard_part(transfer.checkpoint.clone());
        }
    }

    /// The connection of the pane is gone, and the workers on it with it.
    pub(super) fn fail_transfers_of(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        for transfer in &mut self.transfers {
            if transfer.is_running_on(pane) {
                transfer.stop();
                transfer.state = State::Failed(tr("The connection was lost").to_string());
                cx.notify();
            }
        }
    }

    fn cancel_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(at) = self.transfers.iter().position(|t| t.id == id) else {
            return;
        };
        // A running one goes when its worker says that it stopped.
        if self.transfers[at].is_running() {
            self.transfers[at].stop();
        } else {
            let transfer = self.transfers.remove(at);
            if transfer.state != State::Done {
                self.discard_part(&transfer);
            }
        }
        cx.notify();
    }

    fn retry_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(at) = self.transfers.iter().position(|t| t.id == id) else {
            return;
        };
        let is_up = |place: &Place| *place == Place::Local || self.sftp_of(place).is_some();
        if !is_up(&self.transfers[at].from) || !is_up(&self.transfers[at].to) {
            cx.emit(FilesViewEvent::Failed(
                tr("The server of this pane is not connected.").to_string(),
            ));
            return;
        }
        let old = self.transfers.remove(at);
        self.start(
            old.from,
            old.source_path,
            old.to,
            &old.target_dir,
            &old.name,
            Some(old.checkpoint),
            cx,
        );
    }

    pub(super) fn render_transfers(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.transfers.is_empty() {
            return None;
        }
        let rows: Vec<_> = self
            .transfers
            .iter()
            .map(|transfer| self.render_transfer(transfer, cx))
            .collect();
        Some(
            v_flex()
                .id("sftp-transfers")
                .flex_none()
                .max_h(rems_from_px(28. * 5. + 8.))
                .overflow_y_scroll()
                .py(rems_from_px(4.))
                .border_t(rems_from_px(theme::border_width()))
                .border_color(theme::seam())
                .children(rows)
                .into_any_element(),
        )
    }

    fn render_transfer(&self, transfer: &Transfer, cx: &mut Context<Self>) -> AnyElement {
        let id = transfer.id;
        let (icon, color) = match &transfer.state {
            State::Done => (Icon::new(IconName::Check), theme::status_online()),
            State::Failed(_) => (Icon::new(IconName::TriangleAlert), cx.theme().danger),
            _ => (
                Icon::empty().path("icons/arrow-left-right.svg"),
                theme::accent(),
            ),
        };
        let is_failed = matches!(transfer.state, State::Failed(_));
        let fraction = match transfer.total {
            0 => 0.,
            total => (transfer.done as f32 / total as f32).min(1.),
        };
        h_flex()
            .id(("sftp-transfer", id as usize))
            .relative()
            .flex_none()
            .h(rems_from_px(28.))
            .px(rems_from_px(20.))
            .gap(rems_from_px(8.))
            .items_center()
            .text_size(rems_from_px(12.))
            .text_color(theme::text_dim())
            .child(icon.size(rems_from_px(13.)).flex_none().text_color(color))
            .child(
                div()
                    .min_w(rems_from_px(60.))
                    .truncate()
                    .text_color(theme::text())
                    .child(transfer.name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(transfer.route.clone()),
            )
            .child(
                div()
                    .max_w(gpui::relative(0.5))
                    .truncate()
                    .when(is_failed, |el| el.text_color(cx.theme().danger))
                    .child(transfer.progress_text()),
            )
            .when(is_failed, |el| {
                el.child(
                    controls::quiet_button(("sftp-retry-transfer", id as usize), tr("Retry"))
                        .h(rems_from_px(22.))
                        .on_click(cx.listener(move |this, _, _, cx| this.retry_transfer(id, cx))),
                )
            })
            .child(
                controls::icon_button(
                    ("sftp-cancel-transfer", id as usize),
                    Icon::new(IconName::Close),
                    false,
                    cx,
                )
                .size(rems_from_px(22.))
                .tooltip(move |window, cx| {
                    let text = match is_failed {
                        true => tr("Remove"),
                        false => tr("Cancel"),
                    };
                    Tooltip::new(text).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| this.cancel_transfer(id, cx))),
            )
            .when(transfer.state == State::Running, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .bottom_0()
                        .h(rems_from_px(2.))
                        .w(gpui::relative(fraction))
                        .bg(theme::accent()),
                )
            })
            .into_any_element()
    }
}

impl AnswersConflicts for FilesView {
    fn conflict_count(&self) -> usize {
        self.conflicts.len()
    }

    fn is_choice_for_all(&self) -> bool {
        self.is_conflict_choice_for_all
    }

    fn set_choice_for_all(&mut self, is_for_all: bool) {
        self.is_conflict_choice_for_all = is_for_all;
    }

    fn resolve_conflict(&mut self, id: u64, choice: ConflictChoice, cx: &mut Context<Self>) {
        if self.pending_conflict().map(|conflict| conflict.id) != Some(id) {
            return;
        }
        let count = match self.is_conflict_choice_for_all {
            true => self.conflicts.len(),
            false => 1,
        };
        let answered: Vec<_> = self.conflicts.drain(..count).collect();
        for conflict in answered {
            let name = match choice {
                ConflictChoice::Overwrite if conflict.can_overwrite() => conflict.name.clone(),
                ConflictChoice::KeepBoth => self.free_target_name(&conflict, cx),
                // Also an "overwrite all" that reaches a file against a folder.
                ConflictChoice::Overwrite | ConflictChoice::Skip => {
                    cx.emit(FilesViewEvent::Status(trf!(
                        "Skipped: {name}",
                        name = conflict.name
                    )));
                    continue;
                }
            };
            self.start(
                conflict.from,
                conflict.source_path,
                conflict.to,
                &conflict.target_dir,
                &name,
                None,
                cx,
            );
        }
        self.is_conflict_choice_for_all = false;
        if !self.conflicts.is_empty() {
            cx.emit(FilesViewEvent::TransferConflict);
        }
    }
}

impl FilesView {
    fn free_target_name(&self, conflict: &TransferConflict<Place>, cx: &Context<Self>) -> String {
        let mut taken = self.running_names(&conflict.to, &conflict.target_dir);
        let shown = self
            .panes
            .iter()
            .filter(|pane| pane.place().as_ref() == Some(&conflict.to))
            .filter_map(Pane::files)
            .map(|files| files.pane.read(cx))
            .find(|listing| listing.path == conflict.target_dir);
        taken.extend(
            shown
                .into_iter()
                .flat_map(|listing| listing.entries.iter().map(|entry| entry.name.clone())),
        );
        let dir = Path::new(&conflict.target_dir);
        let is_local = conflict.to == Place::Local;
        free_name(&conflict.name, conflict.source.is_folder, |name| {
            taken.contains(name) || (is_local && dir.join(name).symlink_metadata().is_ok())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_onto_itself_is_seen() {
        assert!(is_onto_itself("/srv/a.txt", "/srv"));
        assert!(is_onto_itself("/srv/a.txt", "/srv/"));
        assert!(is_onto_itself("/srv/www", "/srv/www/old"));
        assert!(!is_onto_itself("/srv/www", "/srv/www-old"));
        assert!(!is_onto_itself("/srv/a.txt", "/tmp"));
    }

    #[test]
    fn a_folder_is_copied_with_what_is_in_it() {
        let dir = std::env::temp_dir().join(format!("flint-copy-tree-{}", uuid::Uuid::new_v4()));
        let (from, to) = (dir.join("from"), dir.join("to"));
        std::fs::create_dir_all(from.join("inner")).unwrap();
        std::fs::write(from.join("inner/a.txt"), "a").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&from, from.join("inner/loop")).unwrap();

        let skipped = copy_tree(&from, &to, &CancelFlag::default()).unwrap();
        assert_eq!(skipped, usize::from(cfg!(unix)));
        assert_eq!(std::fs::read(to.join("inner/a.txt")).unwrap(), b"a");

        let canceled = CancelFlag::default();
        canceled.store(true, Ordering::Relaxed);
        assert!(copy_tree(&from, &dir.join("other"), &canceled).is_err());
        assert!(!dir.join("other").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
