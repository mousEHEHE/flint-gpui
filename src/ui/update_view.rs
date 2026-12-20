//! The dialog behind the title bar's update mark: what is new, and the
//! download and install of it. It only shows what `UpdateService` knows.

use gpui::prelude::*;
use gpui::{div, relative, Context, EventEmitter, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    dialog::DialogHeader,
    h_flex, v_flex, ActiveTheme as _, Sizable as _,
};

use crate::ui::file_pane::fmt_size;
use crate::ui::rems_from_px;
use crate::ui::update_service::{Download, UpdateService};
use crate::update::Release;
use crate::version;

pub(crate) const REVEAL_LABEL: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else if cfg!(target_os = "windows") {
    "Show in Explorer"
} else {
    "Show in folder"
};

pub enum UpdateViewEvent {
    Closed,
}

pub struct UpdateView {
    /// Sessions a restart would cut off. Fixed while the dialog is up: it is modal.
    open_sessions: usize,
}

impl EventEmitter<UpdateViewEvent> for UpdateView {}

impl UpdateView {
    pub fn new(open_sessions: usize, cx: &mut Context<Self>) -> Self {
        cx.observe(&UpdateService::global(cx), |_, _, cx| cx.notify())
            .detach();
        Self { open_sessions }
    }

    fn close_button(label: &'static str, cx: &mut Context<Self>) -> Button {
        Button::new("update-close")
            .small()
            .h(crate::ui::controls::button_height())
            .ghost()
            .child(label)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(UpdateViewEvent::Closed)))
    }

    fn download_button(label: &'static str) -> Button {
        Button::new("update-download")
            .small()
            .h(crate::ui::controls::button_height())
            .primary()
            .child(label)
            .on_click(|_, _, cx| {
                UpdateService::global(cx).update(cx, |service, cx| service.start_download(cx));
            })
    }

    fn render_buttons(download: &Download, cx: &mut Context<Self>) -> Vec<Button> {
        match download {
            Download::Idle => vec![
                Self::close_button("Later", cx),
                Self::download_button("Download and install"),
            ],
            Download::Failed(_) => vec![
                Self::close_button("Later", cx),
                Self::download_button("Try again"),
            ],
            Download::Running { .. } => vec![
                Button::new("update-cancel")
                    .small()
                    .h(crate::ui::controls::button_height())
                    .ghost()
                    .child("Cancel")
                    .on_click(|_, _, cx| {
                        UpdateService::global(cx)
                            .update(cx, |service, cx| service.cancel_download(cx));
                    }),
                // The download goes on; the title bar keeps showing it.
                Button::new("update-hide")
                    .small()
                    .h(crate::ui::controls::button_height())
                    .child("Hide")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(UpdateViewEvent::Closed))),
            ],
            Download::Installing => Vec::new(),
            Download::Installed { .. } => vec![
                Self::close_button("Later", cx),
                Button::new("update-restart")
                    .small()
                    .h(crate::ui::controls::button_height())
                    .primary()
                    .child("Restart now")
                    .on_click(|_, _, cx| {
                        UpdateService::global(cx).update(cx, |service, cx| service.restart(cx));
                    }),
            ],
            Download::Done { .. } => vec![
                Self::close_button("Close", cx),
                Button::new("update-reveal")
                    .small()
                    .h(crate::ui::controls::button_height())
                    .primary()
                    .child(REVEAL_LABEL)
                    .on_click(|_, _, cx| {
                        UpdateService::global(cx)
                            .update(cx, |service, cx| service.reveal_download(cx));
                    }),
            ],
        }
    }
}

/// What a restart costs, so nobody loses a running session by surprise.
fn restart_note(open_sessions: usize) -> String {
    let start = "It starts when flint restarts.";
    match open_sessions {
        0 => start.into(),
        1 => format!("{start} 1 open session will be disconnected."),
        count => format!("{start} {count} open sessions will be disconnected."),
    }
}

/// The footer's left side: how far the download is, or what went wrong.
fn status_line(download: &Download, release: &Release) -> String {
    let size = release.size_bytes;
    match download {
        Download::Idle | Download::Installed { .. } => fmt_size(size),
        Download::Running { percent } => format!(
            "{} of {}",
            fmt_size(size / 100 * u64::from(*percent)),
            fmt_size(size)
        ),
        Download::Installing => "Installing\u{2026}".into(),
        Download::Done { path, problem } => format!(
            "{problem} The file is saved to {}, open it to update by hand.",
            path.display()
        ),
        Download::Failed(problem) => problem.clone(),
    }
}

impl Render for UpdateView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (fg, muted_fg, danger, accent) = (
            theme.foreground,
            theme.muted_foreground,
            theme.danger,
            theme.primary,
        );
        let dim = crate::theme::text_dim();
        let title = |text: String| {
            div()
                .text_size(rems_from_px(15.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(text)
        };
        let text = |text: String| {
            div()
                .text_size(rems_from_px(13.))
                .text_color(fg)
                .child(text)
        };
        let footer = || {
            h_flex()
                .pt(rems_from_px(12.))
                .gap(rems_from_px(8.))
                .border_t_1()
                .border_color(crate::theme::border())
        };
        let body = v_flex().gap(rems_from_px(12.));

        let service = UpdateService::global(cx);
        let (release, download) = {
            let service = service.read(cx);
            (service.release.clone(), service.download.clone())
        };
        // The offer can go away under an open dialog: the build was withdrawn.
        let Some(release) = release else {
            return body
                .child(DialogHeader::new().child(title("Update".into())))
                .child(text("No update available.".into()).text_color(muted_fg))
                .child(
                    h_flex()
                        .justify_end()
                        .child(Self::close_button("Close", cx)),
                );
        };

        let buttons = Self::render_buttons(&download, cx);
        if matches!(download, Download::Installed { .. }) {
            return body
                .child(
                    DialogHeader::new()
                        .child(title(format!("flint {} is installed", release.version))),
                )
                .child(text(restart_note(self.open_sessions)))
                .child(footer().justify_end().children(buttons));
        }

        let is_failed = matches!(download, Download::Failed(_) | Download::Done { .. });
        let percent = match download {
            Download::Running { percent } => Some(f32::from(percent)),
            Download::Installing => Some(100.),
            _ => None,
        };

        body.child(
            DialogHeader::new().child(
                h_flex()
                    .items_baseline()
                    .gap(rems_from_px(8.))
                    .child(title(format!("flint {}", release.version)))
                    .child(
                        div()
                            .text_size(rems_from_px(11.5))
                            .text_color(dim)
                            .child(format!("you have {}", version::CURRENT)),
                    ),
            ),
        )
        .when(!release.notes.is_empty(), |body| {
            body.child(
                div()
                    .id("update-notes")
                    .max_h(rems_from_px(200.))
                    .overflow_y_scroll()
                    .text_size(rems_from_px(13.))
                    .text_color(fg)
                    // Plain text: a string child is never read as markup.
                    .child(release.notes.clone()),
            )
        })
        .children(percent.map(|percent| {
            div()
                .h(rems_from_px(3.))
                .rounded(rems_from_px(2.))
                .bg(crate::theme::chrome())
                .child(
                    div()
                        .h_full()
                        .rounded(rems_from_px(2.))
                        .bg(accent)
                        .w(relative(percent / 100.)),
                )
        }))
        .child(
            footer()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(rems_from_px(11.5))
                        .text_color(if is_failed { danger } else { dim })
                        .child(status_line(&download, &release)),
                )
                .children(buttons),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> Release {
        Release {
            version: "0.2.0".into(),
            notes: String::new(),
            filename: "Flint-0.2.0.dmg".into(),
            size_bytes: 50 * 1024 * 1024,
            sha256: String::new(),
            download_path: String::new(),
        }
    }

    #[test]
    fn the_status_line_follows_the_download() {
        let release = release();
        assert_eq!(
            status_line(&Download::Idle, &release),
            fmt_size(release.size_bytes)
        );
        let running = status_line(&Download::Running { percent: 50 }, &release);
        assert_eq!(
            running,
            format!(
                "{} of {}",
                fmt_size(25 * 1024 * 1024),
                fmt_size(release.size_bytes)
            )
        );
        assert_eq!(
            status_line(&Download::Failed("Could not download: x.".into()), &release),
            "Could not download: x."
        );
        let done = status_line(
            &Download::Done {
                path: "/tmp/Flint.dmg".into(),
                problem: "Could not install.".into(),
            },
            &release,
        );
        assert!(done.starts_with("Could not install. The file is saved to /tmp/Flint.dmg"));
    }

    #[test]
    fn the_restart_note_counts_open_sessions() {
        assert_eq!(restart_note(0), "It starts when flint restarts.");
        assert!(restart_note(1).ends_with("1 open session will be disconnected."));
        assert!(restart_note(3).ends_with("3 open sessions will be disconnected."));
    }
}
