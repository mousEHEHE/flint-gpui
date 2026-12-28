//! "Record server sessions": what each terminal on a server prints, in a text file of its own.

use std::path::PathBuf;
use std::time::Duration;

use flint_core::session_log::{SessionLog, SessionLogs};
use gpui::{Anchor, App, AsyncApp, Context, WeakEntity};
use gpui_component::WindowExt as _;

use crate::core_errors::tr_error;
use crate::preferences::Preferences;
use crate::trf;
use crate::ui::file_pane::local_offset_secs;
use crate::ui::save_output::{failed, output_file_name};
use crate::ui::server_session::ServerSession;
use crate::ui::sidebar::unix_now;

static LOGS: SessionLogs = SessionLogs::new();

/// For a shell about to open. `None` when recording is off.
pub(crate) fn start(session: &WeakEntity<ServerSession>, cx: &mut AsyncApp) -> Option<SessionLog> {
    session.update(cx, start_for).ok().flatten()
}

fn start_for(session: &mut ServerSession, cx: &mut Context<ServerSession>) -> Option<SessionLog> {
    if !Preferences::is_session_recording(cx) {
        return None;
    }
    let host = session.conn_info.display_name().to_string();
    let Some(folder) = Preferences::session_log_folder(cx) else {
        tell_stopped(&host, "could not find the config directory", cx);
        return None;
    };
    let now = unix_now();
    let file_name = output_file_name(&host, now + local_offset_secs(now));
    let (log, failure) = LOGS.start(folder, file_name);
    // Not a task of the session: the tab may be gone when its last lines fail.
    cx.spawn(async move |_, cx| {
        if let Ok(error) = failure.recv().await {
            cx.update(|cx| tell_stopped(&host, error, cx));
        }
    })
    .detach();
    Some(log)
}

fn tell_stopped(host: &str, error: impl std::fmt::Display, cx: &mut App) {
    let message = trf!(
        "Recording of {host} stopped: {e}",
        host = host,
        e = tr_error(error)
    );
    // Later, as the window may be in the middle of an update.
    cx.defer(move |cx| {
        let Some(window) = cx.windows().first().copied() else {
            return;
        };
        let toast = failed(message).placement(Anchor::BottomRight);
        window
            .update(cx, |_, window, cx| window.push_notification(toast, cx))
            .ok();
    });
}

/// Ends the open recordings.
pub(crate) fn stop() {
    LOGS.stop();
}

pub(crate) fn finish_on_quit(cx: &mut App) {
    cx.on_app_quit(|_| {
        LOGS.finish(Duration::from_secs(1));
        async {}
    })
    .detach();
}

pub(crate) fn default_folder() -> Option<PathBuf> {
    flint_core::vault::app_data_dir().map(|dir| dir.join("session-logs"))
}
