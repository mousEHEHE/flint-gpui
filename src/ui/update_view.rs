//! The dialog behind the title bar's update mark: what is new, and the
//! download and install of it. It only shows what `UpdateService` knows.

use gpui::prelude::*;
use gpui::{div, relative, App, Context, Div, EventEmitter, Pixels, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    dialog::DialogHeader,
    v_flex, ActiveTheme as _, Sizable as _,
};

use crate::announcement::{Announcement, Highlight};
use crate::i18n::{tr, tr_in};
use crate::release_notes::{self, Section};
use crate::ui::file_pane::fmt_size;
use crate::ui::notes_view::{self, Screen, ScreenState};
use crate::ui::update_service::{Download, UpdateService};
use crate::ui::{controls, rems_from_px};
use crate::update::Release;
use crate::version;
use crate::{key, trf, trn};

pub(crate) const REVEAL_LABEL: &str = if cfg!(target_os = "macos") {
    key!("Show in Finder")
} else if cfg!(target_os = "windows") {
    key!("Show in Explorer")
} else {
    key!("Show in folder")
};

pub enum UpdateViewEvent {
    Closed,
}

pub struct UpdateView {
    /// Sessions a restart would cut off. Fixed while the dialog is up: it is modal.
    open_sessions: usize,
    screen: ScreenState,
}

impl EventEmitter<UpdateViewEvent> for UpdateView {}

impl UpdateView {
    pub fn new(open_sessions: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&UpdateService::global(cx), |_, _, cx| cx.notify())
            .detach();
        // The pressed button is often gone after its click, and Esc must still get here.
        cx.on_focus_lost(window, |this, window, cx| {
            this.screen.focus_handle.focus(window, cx);
        })
        .detach();
        Self {
            open_sessions,
            screen: ScreenState::new(cx),
        }
    }

    pub fn width(cx: &App) -> Pixels {
        notes_view::width(UpdateService::global(cx).read(cx).announcement())
    }

    fn skip_button(cx: &mut Context<Self>) -> Button {
        Button::new("update-skip")
            .small()
            .h(controls::button_height())
            .ghost()
            .text_color(crate::theme::muted_gray())
            .child(tr("Skip this version"))
            .on_click(cx.listener(|_, _, _, cx| {
                UpdateService::global(cx).update(cx, |service, cx| service.skip_release(cx));
                cx.emit(UpdateViewEvent::Closed);
            }))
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
                Self::close_button(tr("Later"), cx),
                Self::download_button(tr_in("verb", "Update")),
            ],
            Download::Failed(_) => vec![
                Self::close_button(tr("Later"), cx),
                Self::download_button(tr("Try again")),
            ],
            Download::Running { .. } => vec![
                Button::new("update-cancel")
                    .small()
                    .h(crate::ui::controls::button_height())
                    .ghost()
                    .child(tr("Cancel"))
                    .on_click(|_, _, cx| {
                        UpdateService::global(cx)
                            .update(cx, |service, cx| service.cancel_download(cx));
                    }),
                // The download goes on; the title bar keeps showing it.
                Button::new("update-hide")
                    .small()
                    .h(crate::ui::controls::button_height())
                    .child(tr("Hide"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(UpdateViewEvent::Closed))),
            ],
            Download::Installing => Vec::new(),
            Download::Installed { .. } => vec![
                Self::close_button(tr("Later"), cx),
                Button::new("update-restart")
                    .small()
                    .h(crate::ui::controls::button_height())
                    .primary()
                    .child(tr("Restart now"))
                    .on_click(|_, _, cx| {
                        UpdateService::global(cx).update(cx, |service, cx| service.restart(cx));
                    }),
            ],
            Download::Done { .. } => vec![
                Self::close_button(tr("Close"), cx),
                Button::new("update-reveal")
                    .small()
                    .h(crate::ui::controls::button_height())
                    .primary()
                    .child(tr(REVEAL_LABEL))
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
    let start = tr("Installed. It starts when flint restarts.");
    if open_sessions == 0 {
        return start.into();
    }
    let cost = trn!(
        open_sessions,
        "{count} open session will be disconnected.",
        "{count} open sessions will be disconnected."
    );
    format!("{start} {cost}")
}

/// The footer's text: how far the download is, or what went wrong.
fn status_line(
    download: &Download,
    release: &Release,
    seconds_left: Option<u64>,
    open_sessions: usize,
) -> String {
    let size = release.size_bytes;
    match download {
        Download::Idle => String::new(),
        Download::Running { percent } => {
            let done = trf!(
                "{done} of {total}",
                done = fmt_size(size / 100 * u64::from(*percent)),
                total = fmt_size(size)
            );
            match seconds_left {
                Some(seconds) => format!("{done} \u{b7} {}", time_left(seconds)),
                None => done,
            }
        }
        Download::Installing => tr("Installing\u{2026}").into(),
        Download::Installed { .. } => restart_note(open_sessions),
        Download::Done { problem, .. } | Download::Failed(problem) => problem.clone(),
    }
}

fn time_left(seconds: u64) -> String {
    if seconds > 90 {
        return trf!("about {minutes} min left", minutes = (seconds + 30) / 60);
    }
    trf!("about {seconds} s left", seconds = seconds)
}

/// The line under the title: when the new version came out, its size, and the version in use.
fn version_line(release: &Release) -> String {
    let date = release.published_at.as_deref().and_then(date_text);
    let released = date.map(|date| trf!("Released {date}", date = date));
    let parts = [
        released,
        Some(fmt_size(release.size_bytes)),
        Some(trf!("you have {version}", version = version::CURRENT)),
    ];
    parts
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

const MONTHS: [&str; 12] = [
    key!("January"),
    key!("February"),
    key!("March"),
    key!("April"),
    key!("May"),
    key!("June"),
    key!("July"),
    key!("August"),
    key!("September"),
    key!("October"),
    key!("November"),
    key!("December"),
];

/// "23 December 2026" from an RFC 3339 time.
fn date_text(time: &str) -> Option<String> {
    let (date, _) = time.split_once('T')?;
    let parts: Vec<&str> = date.split('-').collect();
    let is_date = parts.iter().map(|part| part.len()).eq([4, 2, 2])
        && parts.concat().bytes().all(|byte| byte.is_ascii_digit());
    if !is_date {
        return None;
    }
    let month = MONTHS.get(parts[1].parse::<usize>().ok()?.checked_sub(1)?)?;
    let day: u8 = parts[2].parse().ok()?;
    (1..=31)
        .contains(&day)
        .then(|| format!("{day} {} {}", tr(month), parts[0]))
}

fn progress_bar(percent: u8) -> Div {
    let radius = rems_from_px(2.);
    div()
        .h(rems_from_px(4.))
        .rounded(radius)
        .bg(crate::theme::float_border())
        .child(
            div()
                .h_full()
                .rounded(radius)
                .bg(crate::theme::accent())
                .w(relative(f32::from(percent) / 100.)),
        )
}

impl UpdateView {
    fn render_footer(&self, release: &Release, cx: &mut Context<Self>) -> Div {
        let service = UpdateService::global(cx);
        let service = service.read(cx);
        let download = service.download.clone();
        let is_skippable =
            matches!(download, Download::Idle) && service.unskipped_release(cx).is_some();
        let seconds_left = service.download_seconds_left();

        let color = match download {
            Download::Failed(_) | Download::Done { .. } => cx.theme().danger,
            Download::Installed { .. } => crate::theme::text(),
            _ => crate::theme::muted_gray(),
        };
        let percent = match download {
            Download::Running { percent } => Some(percent),
            Download::Installing => Some(100),
            _ => None,
        };
        // A long problem is cut, and its tooltip has the rest.
        let line_limit = match download {
            Download::Done { .. } => Some(1),
            Download::Failed(_) => Some(2),
            _ => None,
        };
        let text = status_line(&download, release, seconds_left, self.open_sessions);
        let line = controls::status_line(text.clone(), color)
            .id("update-status")
            .when_some(line_limit, |line, limit| {
                line.line_clamp(limit)
                    .text_ellipsis()
                    .tooltip(controls::long_tooltip(text))
            });
        let by_hand = matches!(download, Download::Done { .. }).then(|| {
            // Not always in Downloads: a computer without that folder gets it in the home folder.
            controls::status_line(
                tr("The file is saved. Open it to update by hand."),
                crate::theme::muted_gray(),
            )
        });
        let status = v_flex()
            .flex_1()
            .min_w_0()
            .pl(rems_from_px(7.))
            // As high as the buttons, which are not always there.
            .min_h(controls::button_height())
            .justify_center()
            .children(percent.map(|percent| progress_bar(percent).mb(rems_from_px(6.))))
            .child(line)
            .children(by_hand);
        notes_view::footer()
            .when(is_skippable, |footer| footer.child(Self::skip_button(cx)))
            .child(status)
            .children(Self::render_buttons(&download, cx))
    }
}

impl Render for UpdateView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let service = UpdateService::global(cx);
        let service = service.read(cx);
        let release = service.release.clone();
        let announcement = service.announcement().cloned();
        let highlight = announcement.as_ref().map(Announcement::highlight);

        let screen = match release {
            // The offer can go away under an open dialog: the build was withdrawn.
            None => Screen {
                line: String::new(),
                highlight: None,
                header: DialogHeader::new().child(controls::dialog_title(tr("Update"))),
                notes: controls::description_text(tr("No update available.")),
                footer: notes_view::footer()
                    .justify_end()
                    .child(Self::close_button(tr("Close"), cx)),
            },
            Some(release) => Screen {
                line: trf!(
                    "flint {version}, you have {current}",
                    version = release.version,
                    current = version::CURRENT
                ),
                highlight,
                header: notes_view::header(
                    format!("flint {}", release.version),
                    Some(version_line(&release)),
                    cx,
                ),
                notes: notes_view::sections(&all_changes(highlight, &release)),
                footer: self.render_footer(&release, cx),
            },
        };
        self.screen.render(
            screen,
            cx.listener(|this, _, _, cx| {
                this.screen.swap();
                cx.notify();
            }),
            cx.listener(|_, _, _, cx| cx.emit(UpdateViewEvent::Closed)),
            window,
            cx,
        )
    }
}

/// The announcement has the list in both languages, the offer only in English.
fn all_changes(highlight: Option<&Highlight>, release: &Release) -> Vec<Section> {
    let announced = highlight.map(|highlight| highlight.notes.clone());
    announced
        .filter(|notes| !notes.is_empty())
        .unwrap_or_else(|| release_notes::parse(&release.notes))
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
            published_at: None,
            announcement_path: None,
        }
    }

    #[test]
    fn the_date_comes_from_a_whole_rfc_3339_time() {
        let shown = date_text("2026-12-03T23:59:00.5+03:00");
        assert_eq!(shown.as_deref(), Some("3 December 2026"));
        let strange = [
            "",
            "yesterday",
            "2026-12-03",
            "2026-13-03T00:00:00Z",
            "2026-00-03T00:00:00Z",
            "2026-12-32T00:00:00Z",
            "26-12-03T00:00:00Z",
            "2026-+1-03T00:00:00Z",
        ];
        for time in strange {
            assert_eq!(date_text(time), None, "{time}");
        }
    }

    #[test]
    fn the_version_line_does_without_a_date() {
        let mut release = release();
        let rest = format!("50.0 MB \u{b7} you have {}", version::CURRENT);
        assert_eq!(version_line(&release), rest);
        release.published_at = Some("2026-12-23T20:13:55Z".into());
        let dated = format!("Released 23 December 2026 \u{b7} {rest}");
        assert_eq!(version_line(&release), dated);
    }

    #[test]
    fn the_full_list_comes_from_the_announcement_when_it_has_one() {
        let mut release = release();
        release.notes = "- From the offer".into();
        let shown = |notes: &str| {
            let part = serde_json::json!({"title": "x", "text": "", "items": [], "notes": notes});
            let body =
                serde_json::json!({"version": "0.2.0", "languages": {"en": part, "ru": part}});
            let announcement = crate::announcement::parse(&body.to_string()).unwrap();
            all_changes(Some(announcement.highlight()), &release)
        };
        let from_offer = release_notes::parse(&release.notes);
        assert_eq!(all_changes(None, &release), from_offer);
        assert_eq!(shown(""), from_offer);
        assert_eq!(shown("- Announced"), release_notes::parse("- Announced"));
    }

    #[test]
    fn the_time_left_is_in_minutes_above_90_seconds() {
        assert_eq!(time_left(90), "about 90 s left");
        assert_eq!(time_left(91), "about 2 min left");
        assert_eq!(time_left(200), "about 3 min left");
    }

    #[test]
    fn the_status_line_follows_the_download() {
        let release = release();
        let status_line = |download: &Download, release| status_line(download, release, None, 0);
        assert_eq!(status_line(&Download::Idle, &release), "");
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
        assert_eq!(done, "Could not install.");
    }

    #[test]
    fn the_restart_note_counts_open_sessions() {
        assert_eq!(restart_note(0), "Installed. It starts when flint restarts.");
        assert!(restart_note(1).ends_with("1 open session will be disconnected."));
        assert!(restart_note(3).ends_with("3 open sessions will be disconnected."));
    }
}
