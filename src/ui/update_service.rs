//! Knows whether a newer build is out, and downloads and installs it when
//! asked. Lives for the whole run of the app, so the title bar and Settings
//! show one state.
//!
//! The requests themselves are in `crate::update`. This file decides when
//! they are made: never on an OS without builds, on a timer only when the
//! user chose checks on start, and otherwise only when Check now is pressed.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui::{App, AppContext as _, Context, Entity, Global};

use crate::account::api::base_url;
use crate::announcement::Announcement;
use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::preferences::{Preferences, UpdateChecks};
use crate::trf;
use crate::update::{self, Release, UpdateError};
use crate::version;

/// Long enough that the check does not compete with the window coming up.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(10);
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// How often the service looks whether a check is due. Also the wait before
/// a failed check is tried again.
const DUE_LOOK_INTERVAL: Duration = Duration::from_secs(15 * 60);

#[derive(Clone)]
pub enum Download {
    Idle,
    Running {
        percent: u8,
    },
    Installing,
    /// The new build is in place and starts with the next start of `app`.
    Installed {
        app: PathBuf,
    },
    /// Saved, but it could not be installed: `problem` says why. The user
    /// can still open the file by hand.
    Done {
        path: PathBuf,
        problem: String,
    },
    Failed(String),
}

pub struct UpdateService {
    pub is_checking: bool,
    /// How the last check ended, and when if it went well. `None` before
    /// the first one.
    last_check: Option<Result<SystemTime, String>>,
    /// The build the server offers, when it is newer than this app.
    pub release: Option<Release>,
    pub download: Download,
    download_started_at: Option<Instant>,
    announcement: Option<Announcement>,
    /// The version whose announcement was asked for. Asked once, even if that failed.
    announcement_asked: Option<String>,
    /// The version this run was updated from, until "What's new" is opened.
    pub updated_from: Option<String>,
    is_cancelled: Arc<AtomicBool>,
    /// Counts cancels and resets, so an answer to work nobody waits for any
    /// more is ignored.
    generation: u64,
    /// The "Check for updates?" question was put this run. Asked once per
    /// run at most, even when it was closed without an answer.
    is_question_asked: bool,
}

struct GlobalUpdateService(Entity<UpdateService>);

impl Global for GlobalUpdateService {}

enum DownloadEvent {
    Progress(u8),
    /// The build that was saved, which is the server's current build, and
    /// where it is. Installing it starts right away.
    Finished(Result<(Release, PathBuf), UpdateError>),
    Installed {
        zip: PathBuf,
        result: Result<PathBuf, String>,
    },
}

impl UpdateService {
    pub fn install(cx: &mut App) {
        let updated_from = Preferences::take_updated_from(cx);
        let service = cx.new(|cx| Self::new(updated_from, cx));
        cx.set_global(GlobalUpdateService(service));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalUpdateService>().0.clone()
    }

    fn new(updated_from: Option<String>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            let mut delay = FIRST_CHECK_DELAY;
            loop {
                cx.background_executor().timer(delay).await;
                if this.update(cx, |this, cx| this.check_if_due(cx)).is_err() {
                    break;
                }
                // The timer stands still while the machine sleeps, so it
                // cannot count the six hours. The clock can.
                delay = DUE_LOOK_INTERVAL;
            }
        })
        .detach();

        Self {
            is_checking: false,
            last_check: None,
            release: None,
            download: Download::Idle,
            download_started_at: None,
            announcement: None,
            announcement_asked: None,
            updated_from,
            is_cancelled: Arc::new(AtomicBool::new(false)),
            generation: 0,
            is_question_asked: false,
        }
    }

    /// The offered build, unless the user skipped it.
    pub fn unskipped_release(&self, cx: &App) -> Option<&Release> {
        let skipped = &cx.global::<Preferences>().skipped_version;
        unless_skipped(self.release.as_ref(), skipped.as_deref())
    }

    /// Hide the offered version from the title bar.
    pub fn skip_release(&mut self, cx: &mut Context<Self>) {
        let version = self.release.as_ref().map(|release| release.version.clone());
        tracing::info!(?version, "update skipped");
        Preferences::update(cx, |prefs| prefs.skipped_version = version);
        cx.notify();
    }

    /// Whether the "Check for updates?" question should be put now. Marks it
    /// as asked, so the caller must show it when this says yes.
    pub fn take_question(&mut self, cx: &App) -> bool {
        let is_due = !self.is_question_asked
            && update::platform().is_some()
            && Preferences::update_checks(cx).is_none();
        if is_due {
            self.is_question_asked = true;
        }
        is_due
    }

    /// Leaves the question for the next start.
    pub fn postpone_question(&mut self) {
        self.is_question_asked = true;
    }

    /// The timer's check. Only in automatic mode: with no answer yet, or
    /// with manual checks, the app makes no request on its own.
    fn check_if_due(&mut self, cx: &mut Context<Self>) {
        if Preferences::update_checks(cx) != Some(UpdateChecks::OnStart) {
            return;
        }
        if is_check_due(&self.last_check, SystemTime::now()) {
            self.check(cx);
        }
    }

    /// Ask the server which build is current. Does nothing when this OS has
    /// no builds.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        let Some(platform) = update::platform() else {
            return;
        };
        if self.is_checking {
            return;
        }
        self.is_checking = true;
        cx.notify();

        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.try_send(update::newer_release(
                &base_url(),
                platform,
                version::CURRENT,
            ));
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let Ok(answer) = rx.recv().await else { return };
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.finish_check(answer, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn finish_check(
        &mut self,
        answer: Result<Option<Release>, UpdateError>,
        cx: &mut Context<Self>,
    ) {
        self.is_checking = false;
        match answer {
            Ok(offered) => {
                self.last_check = Some(Ok(SystemTime::now()));
                self.take_offer(offered);
                self.fetch_announcement(cx);
            }
            // Shown on the About page only. A laptop that is offline must
            // not be told about it every time.
            Err(e) => {
                tracing::debug!(error = %e, "update check failed");
                self.last_check = Some(Err(e.to_string()));
            }
        }
        cx.notify();
    }

    fn take_offer(&mut self, offered: Option<Release>) {
        // The download on screen belongs to the release on screen. An
        // installed build waits for the restart, whatever the server says now.
        let is_downloading = matches!(
            self.download,
            Download::Running { .. } | Download::Installing | Download::Installed { .. }
        );
        if is_downloading || self.release == offered {
            return;
        }
        if let Some(release) = &offered {
            tracing::info!(version = %release.version, "a newer version is available");
        }
        self.release = offered;
        self.download = Download::Idle;
    }

    /// What the offered version brings, once it is here.
    pub fn announcement(&self) -> Option<&Announcement> {
        let version = &self.release.as_ref()?.version;
        let announcement = self.announcement.as_ref();
        announcement.filter(|announcement| announcement.version == *version)
    }

    /// The dialog does without an announcement until one is here, and for good if none comes.
    fn fetch_announcement(&mut self, cx: &mut Context<Self>) {
        let Some(release) = self.take_unannounced() else {
            return;
        };
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let fetched = update::announcement(&base_url(), &release);
            let _ = tx.try_send(fetched.inspect_err(|e| {
                tracing::warn!(error = format!("{e:#}"), version = %release.version, "no announcement");
            }));
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(announcement)) = rx.recv().await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.announcement = Some(announcement);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The offered build, if its announcement was not asked for yet. Marks it as asked.
    fn take_unannounced(&mut self) -> Option<Release> {
        let release = self.release.as_ref()?;
        release.announcement_path.as_ref()?;
        if self.announcement_asked.as_ref() == Some(&release.version) {
            return None;
        }
        self.announcement_asked = Some(release.version.clone());
        Some(release.clone())
    }

    /// Save the user's answer. Checks on start begin right away, unless a
    /// check went well within the last six hours. Manual keeps what is known and a
    /// download the user started: it only stops the timer's requests.
    pub fn set_update_checks(&mut self, answer: UpdateChecks, cx: &mut Context<Self>) {
        tracing::info!(?answer, "update checks set");
        Preferences::update(cx, |prefs| prefs.update_checks = Some(answer));
        self.check_if_due(cx);
        cx.notify();
    }

    /// Fetch the offered build into the Downloads folder and install it.
    pub fn start_download(&mut self, cx: &mut Context<Self>) {
        let Some(platform) = update::platform() else {
            return;
        };
        let Some(release) = self.release.clone() else {
            return;
        };
        if matches!(
            self.download,
            Download::Running { .. } | Download::Installing
        ) {
            return;
        }
        let Some(folder) = dirs::download_dir().or_else(dirs::home_dir) else {
            self.download = Download::Failed(tr("Could not find your Downloads folder.").into());
            cx.notify();
            return;
        };
        // Its progress shows in the title bar.
        if self.unskipped_release(cx).is_none() {
            Preferences::update(cx, |prefs| prefs.skipped_version = None);
        }
        self.download = Download::Running { percent: 0 };
        self.download_started_at = Some(Instant::now());
        self.is_cancelled = Arc::new(AtomicBool::new(false));
        cx.notify();
        tracing::info!(version = %release.version, folder = %folder.display(), "update download started");

        let (tx, rx) = async_channel::unbounded();
        let is_cancelled = self.is_cancelled.clone();
        std::thread::spawn(move || {
            let mut last_percent = 0;
            // One event for each percent, not one for each block read.
            let on_progress = |received, total| {
                let percent = percent_of(received, total);
                if percent != last_percent {
                    last_percent = percent;
                    let _ = tx.try_send(DownloadEvent::Progress(percent));
                }
            };
            let done = update::download_offer(
                &base_url(),
                platform,
                &release,
                version::CURRENT,
                &folder,
                &is_cancelled,
                on_progress,
            );
            let zip = done.as_ref().ok().map(|(_, path)| path.clone());
            let _ = tx.try_send(DownloadEvent::Finished(done));
            // A cancel that came as the download ended must not replace the app.
            if let Some(zip) = zip.filter(|_| !is_cancelled.load(Ordering::Relaxed)) {
                let _ = tx.try_send(install(zip));
            }
        });

        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let handled = this.update(cx, |this, cx| {
                    if this.generation == generation {
                        this.take_download_event(event);
                        // The server may have replaced the build that was offered.
                        this.fetch_announcement(cx);
                        cx.notify();
                    }
                });
                if handled.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// How long the running download still takes.
    pub fn download_seconds_left(&self) -> Option<u64> {
        let Download::Running { percent } = self.download else {
            return None;
        };
        seconds_left(self.download_started_at?.elapsed(), percent)
    }

    pub fn cancel_download(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.download, Download::Running { .. }) {
            return;
        }
        self.stop_work();
        cx.notify();
    }

    /// The worker thread sees the flag, deletes its part file and ends.
    fn stop_work(&mut self) {
        self.is_cancelled.store(true, Ordering::Relaxed);
        self.generation += 1;
        self.is_checking = false;
        self.download = Download::Idle;
    }

    fn take_download_event(&mut self, event: DownloadEvent) {
        self.download = match event {
            DownloadEvent::Progress(percent) => Download::Running { percent },
            DownloadEvent::Finished(Ok((release, path))) => {
                tracing::info!(version = %release.version, path = %path.display(), "update downloaded");
                // Not always the build that was offered: the server may have
                // replaced it since the check.
                self.release = Some(release);
                Download::Installing
            }
            DownloadEvent::Installed {
                result: Ok(app), ..
            } => Download::Installed { app },
            DownloadEvent::Installed {
                zip,
                result: Err(problem),
            } => Download::Done { path: zip, problem },
            // Only a cancel the service did not ask for ends up here.
            DownloadEvent::Finished(Err(UpdateError::Cancelled)) => Download::Idle,
            // The server has nothing newer any more, so there is no offer.
            DownloadEvent::Finished(Err(UpdateError::Withdrawn)) => {
                tracing::info!("the offered build is no longer on the server");
                self.release = None;
                Download::Idle
            }
            DownloadEvent::Finished(Err(e)) => {
                tracing::warn!(error = %e, "update download failed");
                Download::Failed(trf!("Could not download: {e}.", e = tr_error(&e)))
            }
        };
    }

    /// Quit, and start the installed build once this one is gone.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        let Download::Installed { app } = &self.download else {
            return;
        };
        match crate::self_update::relaunch_after_quit(app) {
            Ok(()) => cx.quit(),
            Err(e) => {
                tracing::warn!(?e, "could not restart into the new version");
                self.download = Download::Failed(
                    tr("The new version is installed, but flint could not restart. Quit and open it again.")
                        .into(),
                );
                cx.notify();
            }
        }
    }

    /// Show the downloaded build in Finder or Explorer.
    pub fn reveal_download(&mut self, cx: &mut Context<Self>) {
        if self.forget_missing_download() {
            cx.notify();
            return;
        }
        let Download::Done { path, .. } = &self.download else {
            return;
        };
        let path = path.clone();
        std::thread::spawn(move || {
            if let Err(e) = crate::file_open::reveal_in_file_manager(&path) {
                tracing::warn!(?e, path = %path.display(), "could not show the downloaded build");
            }
        });
    }

    /// The user moved or deleted the downloaded build: say so, which also
    /// brings the Download button back. Returns whether that happened.
    fn forget_missing_download(&mut self) -> bool {
        let Download::Done { path, .. } = &self.download else {
            return false;
        };
        if path.exists() {
            return false;
        }
        self.download = Download::Failed(trf!("{path} is no longer there.", path = path.display()));
        true
    }

    /// When the last check that reached the server was made.
    pub fn checked_at(&self) -> Option<SystemTime> {
        self.last_check.as_ref()?.as_ref().ok().copied()
    }

    /// The line beside Check now on the About page.
    pub fn result_line(&self, is_automatic: bool) -> String {
        if self.is_checking {
            return tr("Checking\u{2026}").into();
        }
        match (&self.last_check, &self.release) {
            (Some(Err(problem)), _) => {
                trf!("Could not check: {problem}", problem = tr_error(problem))
            }
            (_, Some(release)) => trf!("{version} is available", version = release.version),
            (Some(Ok(_)), None) => tr("Up to date").into(),
            (None, None) if is_automatic => tr("Not checked yet").into(),
            (None, None) => tr("Checks only when you press Check now").into(),
        }
    }
}

/// Runs on the download's worker thread. A build that is in place needs its
/// zip no more.
fn install(zip: PathBuf) -> DownloadEvent {
    let result = crate::self_update::install(&zip)
        .inspect(|_| {
            if let Err(e) = std::fs::remove_file(&zip) {
                tracing::debug!(?e, "could not remove the installed zip");
            }
        })
        .map_err(|e| {
            tracing::warn!(error = format!("{e:#}"), "could not install the update");
            let causes: Vec<String> = e.chain().map(tr_error).collect();
            trf!("Could not install: {reason}.", reason = causes.join(": "))
        });
    DownloadEvent::Installed { zip, result }
}

/// A check is due when the last one failed, or went well six hours ago.
fn is_check_due(last_check: &Option<Result<SystemTime, String>>, now: SystemTime) -> bool {
    let Some(Ok(checked_at)) = last_check else {
        return true;
    };
    // A clock that was set back gives no age: check then.
    !now.duration_since(*checked_at)
        .is_ok_and(|age| age < CHECK_INTERVAL)
}

fn unless_skipped<'a>(
    release: Option<&'a Release>,
    skipped_version: Option<&str>,
) -> Option<&'a Release> {
    release.filter(|release| Some(release.version.as_str()) != skipped_version)
}

/// `None` while it would be a wild guess, and when nothing is left.
fn seconds_left(elapsed: Duration, percent: u8) -> Option<u64> {
    if elapsed < Duration::from_secs(2) || !(3..100).contains(&percent) {
        return None;
    }
    let left = elapsed.as_secs_f64() * f64::from(100 - percent) / f64::from(percent);
    Some(left.ceil() as u64)
}

fn percent_of(received: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    (received.min(total) * 100 / total) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str) -> Release {
        Release {
            version: version.into(),
            notes: String::new(),
            filename: format!("Flint-{version}.dmg"),
            size_bytes: 1000,
            sha256: "00".into(),
            download_path: "/api/v1/downloads/macos".into(),
            published_at: None,
            announcement_path: None,
        }
    }

    fn service() -> UpdateService {
        UpdateService {
            is_checking: false,
            last_check: None,
            release: None,
            download: Download::Idle,
            download_started_at: None,
            announcement: None,
            announcement_asked: None,
            updated_from: None,
            is_cancelled: Arc::new(AtomicBool::new(false)),
            generation: 0,
            is_question_asked: false,
        }
    }

    #[test]
    fn only_the_skipped_version_is_hidden() {
        let offered = release("0.3.0");
        assert!(unless_skipped(Some(&offered), None).is_some());
        assert!(unless_skipped(Some(&offered), Some("0.3.0")).is_none());
        assert!(unless_skipped(Some(&offered), Some("0.2.9")).is_some());
        assert!(unless_skipped(None, None).is_none());
    }

    #[test]
    fn the_time_left_follows_from_the_time_spent() {
        let after = |seconds, percent| seconds_left(Duration::from_secs(seconds), percent);
        assert_eq!(after(1, 50), None);
        assert_eq!(after(60, 2), None);
        assert_eq!(after(2, 3), Some(65));
        assert_eq!(after(30, 60), Some(20));
        assert_eq!(after(30, 99), Some(1));
        assert_eq!(after(30, 100), None);
    }

    #[test]
    fn percent_is_whole_and_never_above_a_hundred() {
        assert_eq!(percent_of(0, 1000), 0);
        assert_eq!(percent_of(499, 1000), 49);
        assert_eq!(percent_of(1000, 1000), 100);
        assert_eq!(percent_of(5000, 1000), 100);
        assert_eq!(percent_of(5, 0), 0);
        assert_eq!(percent_of(300 * 1024 * 1024, 300 * 1024 * 1024), 100);
    }

    #[test]
    fn the_result_line_says_how_the_last_check_ended() {
        let mut service = service();
        assert_eq!(service.result_line(true), "Not checked yet");
        assert_eq!(
            service.result_line(false),
            "Checks only when you press Check now"
        );

        service.is_checking = true;
        assert_eq!(service.result_line(true), "Checking\u{2026}");
        service.is_checking = false;

        service.last_check = Some(Ok(SystemTime::now()));
        assert_eq!(service.result_line(true), "Up to date");

        assert_eq!(service.result_line(false), "Up to date");

        service.release = Some(release("0.2.0"));
        assert_eq!(service.result_line(true), "0.2.0 is available");
        // A manual check that found a build says so.
        assert_eq!(service.result_line(false), "0.2.0 is available");

        service.last_check = Some(Err("could not reach the server: timed out".into()));
        assert_eq!(
            service.result_line(true),
            "Could not check: could not reach the server: timed out"
        );
    }

    #[test]
    fn a_new_offer_replaces_the_old_one_and_its_download() {
        let mut service = service();
        service.take_offer(Some(release("0.2.0")));
        service.download = Download::Done {
            path: "/tmp/Flint-0.2.0.dmg".into(),
            problem: String::new(),
        };

        // The same offer again keeps the finished download.
        service.take_offer(Some(release("0.2.0")));
        assert!(matches!(service.download, Download::Done { .. }));

        service.take_offer(Some(release("0.3.0")));
        assert_eq!(service.release, Some(release("0.3.0")));
        assert!(matches!(service.download, Download::Idle));

        service.take_offer(None);
        assert_eq!(service.release, None);
    }

    fn announcement(version: &str) -> Announcement {
        let part = serde_json::json!({"title": "x", "text": "", "items": []});
        let body = serde_json::json!({"version": version, "languages": {"en": part, "ru": part}});
        crate::announcement::parse(&body.to_string()).unwrap()
    }

    #[test]
    fn an_announcement_is_asked_for_once_per_version() {
        let mut service = service();
        assert_eq!(service.take_unannounced(), None);
        // No path yet: a later check may bring one.
        service.take_offer(Some(release("0.3.0")));
        assert_eq!(service.take_unannounced(), None);

        let announced = |version: &str| Release {
            announcement_path: Some("/a".into()),
            ..release(version)
        };
        for version in ["0.3.0", "0.4.0"] {
            service.take_offer(Some(announced(version)));
            assert_eq!(service.take_unannounced(), Some(announced(version)));
            service.take_offer(Some(announced(version)));
            assert_eq!(service.take_unannounced(), None);
        }
    }

    #[test]
    fn an_announcement_shows_only_with_its_own_version() {
        let mut service = service();
        service.take_offer(Some(release("0.3.0")));
        assert!(service.announcement().is_none());
        service.announcement = Some(announcement("0.3.0"));
        assert!(service.announcement().is_some());

        service.take_offer(Some(release("0.4.0")));
        assert!(service.announcement().is_none());
        service.take_offer(None);
        assert!(service.announcement().is_none());
    }

    #[test]
    fn an_offer_does_not_change_under_a_running_download() {
        let mut service = service();
        service.take_offer(Some(release("0.2.0")));
        service.download = Download::Running { percent: 40 };

        service.take_offer(Some(release("0.3.0")));

        assert_eq!(service.release, Some(release("0.2.0")));
        assert!(matches!(
            service.download,
            Download::Running { percent: 40 }
        ));
    }

    #[test]
    fn download_events_move_the_state() {
        let mut service = service();
        service.release = Some(release("0.2.0"));

        service.take_download_event(DownloadEvent::Progress(7));
        assert!(matches!(service.download, Download::Running { percent: 7 }));

        service.take_download_event(DownloadEvent::Finished(Err(UpdateError::Cancelled)));
        assert!(matches!(service.download, Download::Idle));

        service.take_download_event(DownloadEvent::Finished(Err(UpdateError::WrongChecksum)));
        let Download::Failed(problem) = &service.download else {
            panic!("a wrong checksum must fail the download");
        };
        assert_eq!(
            problem,
            "Could not download: the file does not match the checksum the server announced, so it was \
             not kept."
        );
        assert_eq!(service.release, Some(release("0.2.0")));
    }

    #[test]
    fn a_finished_download_shows_the_build_that_was_saved() {
        let mut service = service();
        service.release = Some(release("0.2.0"));

        // The server had 0.3.0 by the time of the download.
        let saved = (release("0.3.0"), PathBuf::from("/tmp/Flint-0.3.0.dmg"));
        service.take_download_event(DownloadEvent::Finished(Ok(saved)));

        assert_eq!(service.release, Some(release("0.3.0")));
        assert!(matches!(service.download, Download::Installing));
        // A new offer does not take the install away under it.
        service.take_offer(Some(release("0.4.0")));
        assert_eq!(service.release, Some(release("0.3.0")));
    }

    #[test]
    fn an_install_ends_ready_to_restart_or_with_the_file_to_open_by_hand() {
        let mut service = service();
        service.download = Download::Installing;
        service.take_download_event(DownloadEvent::Installed {
            zip: "/tmp/Flint-0.3.0.zip".into(),
            result: Ok("/Applications/Flint.app".into()),
        });
        assert!(
            matches!(&service.download, Download::Installed { app } if app.ends_with("Flint.app"))
        );
        // The server withdrew the build or has a newer one: what is installed
        // still waits for the restart.
        service.take_offer(None);
        assert!(matches!(service.download, Download::Installed { .. }));

        service.download = Download::Installing;
        service.take_download_event(DownloadEvent::Installed {
            zip: "/tmp/Flint-0.3.0.zip".into(),
            result: Err("Could not install: no access.".into()),
        });
        let Download::Done { path, problem } = &service.download else {
            panic!("a failed install must leave the file to open by hand");
        };
        assert!(path.ends_with("Flint-0.3.0.zip"));
        assert_eq!(problem, "Could not install: no access.");
    }

    #[test]
    fn a_withdrawn_build_takes_the_offer_away() {
        let mut service = service();
        service.release = Some(release("0.2.0"));
        service.download = Download::Running { percent: 3 };

        service.take_download_event(DownloadEvent::Finished(Err(UpdateError::Withdrawn)));

        assert_eq!(service.release, None);
        assert!(matches!(service.download, Download::Idle));
    }

    #[test]
    fn a_failed_check_is_due_again_and_a_good_one_after_six_hours() {
        let now = SystemTime::now();
        let ago = |seconds| Some(Ok(now - Duration::from_secs(seconds)));

        assert!(is_check_due(&None, now));
        assert!(is_check_due(&Some(Err("offline".into())), now));
        assert!(!is_check_due(&ago(0), now));
        assert!(!is_check_due(&ago(6 * 60 * 60 - 1), now));
        assert!(is_check_due(&ago(6 * 60 * 60), now));
        // The clock was set back after the check.
        assert!(is_check_due(&Some(Ok(now + Duration::from_secs(60))), now));
    }

    #[test]
    fn a_downloaded_build_that_is_gone_can_be_downloaded_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Flint-0.2.0.dmg");
        std::fs::write(&path, "build").unwrap();
        let mut service = service();
        service.download = Download::Done {
            path: path.clone(),
            problem: String::new(),
        };

        assert!(!service.forget_missing_download());
        assert!(matches!(service.download, Download::Done { .. }));

        std::fs::remove_file(&path).unwrap();
        assert!(service.forget_missing_download());
        let Download::Failed(problem) = &service.download else {
            panic!("a missing file must bring the Download button back");
        };
        assert!(
            problem.ends_with("Flint-0.2.0.dmg is no longer there."),
            "{problem}"
        );
    }

    #[test]
    fn stopping_resets_the_download_and_tells_the_worker() {
        let mut service = service();
        service.download = Download::Running { percent: 40 };
        service.is_checking = true;
        let flag = service.is_cancelled.clone();

        service.stop_work();

        assert!(flag.load(Ordering::Relaxed));
        assert!(matches!(service.download, Download::Idle));
        assert!(!service.is_checking);
        assert_eq!(service.generation, 1);
    }
}
