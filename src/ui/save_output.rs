//! "Save Output…" of the terminal menu: the scrollback and the screen as a text file.

use gpui::{Anchor, Context, Styled as _, Window};
use gpui_component::{notification::Notification, WindowExt as _};

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::trf;
use crate::ui::file_pane::{local_offset_secs, unix_to_ymd};
use crate::ui::phrase_view::write_private_file;
use crate::ui::sidebar::unix_now;
use crate::ui::terminal_view::TerminalView;
use crate::ui::TOAST_PADDING;
use crate::update::is_windows_device_name;

/// Four bytes each at most: the name with its date stays under the 255 bytes of a file name.
const MAX_NAME_CHARS: usize = 50;

impl TerminalView {
    pub(crate) fn save_output(&self, window: &mut Window, cx: &mut Context<Self>) {
        let shell = self.shell.clone();
        let now = unix_now();
        let name = self.title.as_ref().unwrap_or(&self.host_name);
        let file_name = output_file_name(name, now + local_offset_secs(now));
        cx.spawn_in(window, async move |_, cx| {
            let toast = match shell.all_text().await {
                Some(text) => save_as(text, file_name, cx).await,
                None => Some(failed(
                    tr("The terminal is closed, so nothing was saved.").to_string(),
                )),
            };
            let Some(toast) = toast else { return };
            // The tab may be gone by now; the window still tells.
            cx.update(|window, cx| {
                window.push_notification(toast.placement(Anchor::BottomRight), cx)
            })
            .ok();
        })
        .detach();
    }
}

/// `None` when the user cancels.
async fn save_as(
    text: String,
    file_name: String,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<Notification> {
    let handle = rfd::AsyncFileDialog::new()
        .set_file_name(file_name)
        .add_filter(tr("Text"), &["txt"])
        .save_file()
        .await?;
    let path = handle.path().to_path_buf();
    let shown = path.display().to_string();
    let written = cx
        .background_executor()
        .spawn(async move { write_private_file(&path, &output_file_text(text)) })
        .await;
    Some(match written {
        Ok(()) => {
            tracing::info!(path = %shown, "terminal output saved");
            Notification::success(trf!("Saved to {path}", path = shown)).py(TOAST_PADDING)
        }
        Err(e) => {
            tracing::error!(?e, path = %shown, "failed to save terminal output");
            failed(trf!("Could not save the file: {e}", e = tr_error(&e)))
        }
    })
}

pub(crate) fn failed(message: String) -> Notification {
    Notification::error(message)
        .autohide(false)
        .py(TOAST_PADDING)
}

fn output_file_text(mut text: String) -> String {
    text.truncate(text.trim_end_matches('\n').len());
    text.push('\n');
    text
}

/// "web-1 2026-12-28 14-05-33.txt", with nothing in it that Windows or macOS refuses.
pub(crate) fn output_file_name(name: &str, local_secs: i64) -> String {
    let name: String = flint_core::term_emulator::clean_text(name)
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c => c,
        })
        .take(MAX_NAME_CHARS)
        .collect();
    // A dot in front would hide the file.
    let name = name.trim_matches(['.', ' ']);
    let (year, month, day) = unix_to_ymd(local_secs);
    let of_day = local_secs.rem_euclid(86_400);
    let (hour, minute, second) = (of_day / 3600, of_day % 3600 / 60, of_day % 60);
    let file_name =
        format!("{name} {year}-{month:02}-{day:02} {hour:02}-{minute:02}-{second:02}.txt");
    match is_windows_device_name(&file_name) {
        true => format!("_{file_name}"),
        false => file_name.trim_start().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2025-10-09 08:53:20
    const AT: i64 = 1_760_000_000;

    #[test]
    fn the_file_name_has_the_host_and_the_time_and_nothing_a_system_refuses() {
        for (name, expected) in [
            ("web-1", "web-1"),
            ("10.0.0.1", "10.0.0.1"),
            ("Сервер 日本", "Сервер 日本"),
            ("root@web:~/logs", "root@web-~-logs"),
            (r#"a\b*c?d"e<f>g|h"#, "a-b-c-d-e-f-g-h"),
            ("tab\tbell\u{7}\u{202E}x\n", "tabbellx"),
            ("..hidden. ", "hidden"),
            ("con.web", "_con.web"),
            ("console", "console"),
        ] {
            let file_name = output_file_name(name, AT);
            assert_eq!(file_name, format!("{expected} 2025-10-09 08-53-20.txt"));
        }
        assert_eq!(output_file_name(" .. ", AT), "2025-10-09 08-53-20.txt");
        assert!(output_file_name(&"日".repeat(500), AT).len() <= 255);
    }

    #[test]
    fn the_file_ends_with_one_newline_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("output.txt");
        for (text, expected) in [
            ("$ ls\na\n\nb", "$ ls\na\n\nb\n"),
            ("a\n\n", "a\n"),
            ("", "\n"),
        ] {
            write_private_file(&path, &output_file_text(text.to_string())).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
