//! One flint per data folder. Each process keeps the whole vault in memory and writes it whole,
//! so two of them would drop each other's changes.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;
use std::time::Duration;

use crate::i18n::{self, tr};
use crate::preferences::Preferences;

const LOCK_FILE: &str = "app.lock";
/// Three seconds in all: a flint that is quitting still saves the vault and its transfers.
const LOCK_TRIES: u32 = 60;
const LOCK_PAUSE: Duration = Duration::from_millis(50);

#[derive(Debug)]
struct AlreadyOpen;

/// Ends this process with a message when another flint works in the same data folder.
pub fn claim_data_folder() {
    let Some(dir) = flint_core::vault::app_data_dir() else {
        tracing::warn!("no data folder to lock");
        return;
    };
    // `cargo run` works beside the installed app, so a debug build must not hold it up either.
    if cfg!(debug_assertions) {
        if take(&dir, 1).is_err() {
            tracing::warn!("another flint uses the same data folder");
        }
        return;
    }
    match take(&dir, LOCK_TRIES) {
        // Never closed here: the system lets go of the lock when the process ends.
        Ok(lock) => std::mem::forget(lock),
        Err(AlreadyOpen) => {
            tracing::warn!("another flint uses the same data folder, quitting");
            show_message();
            std::process::exit(0);
        }
    }
}

/// `None` when the folder cannot be locked at all, which must not keep the user out.
fn take(dir: &Path, tries: u32) -> Result<Option<File>, AlreadyOpen> {
    // Missing at the very first start. An error shows again when the lock is taken.
    let _ = std::fs::create_dir_all(dir);
    match lock_file(&dir.join(LOCK_FILE), tries, LOCK_PAUSE) {
        Ok(lock) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Err(AlreadyOpen),
        Err(TryLockError::Error(error)) => {
            tracing::warn!(%error, dir = %dir.display(), "could not lock the data folder");
            Ok(None)
        }
    }
}

/// `WouldBlock` when another process still holds the lock after all `tries`.
pub fn lock_file(path: &Path, tries: u32, pause: Duration) -> Result<File, TryLockError> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    let file = options.open(path).map_err(TryLockError::Error)?;
    for _ in 0..tries {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => std::thread::sleep(pause),
            Err(error) => return Err(error),
        }
    }
    Err(TryLockError::WouldBlock)
}

fn show_message() {
    i18n::set(Preferences::load_or_default().language);
    rfd::MessageDialog::new()
        .set_title("flint")
        .set_description(tr(
            "flint is already open. Its window may be minimized or on another desktop.",
        ))
        .show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_lock_is_reported_and_a_released_one_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let first = take(dir.path(), 1).unwrap().unwrap();
        assert!(take(dir.path(), 2).is_err());
        drop(first);
        assert!(take(dir.path(), LOCK_TRIES).unwrap().is_some());
    }

    #[test]
    fn the_first_start_is_locked_too() {
        let dir = tempfile::tempdir().unwrap();
        let new = dir.path().join("flint").join("data");
        let _first = take(&new, 1).unwrap().unwrap();
        assert!(take(&new, 1).is_err());
    }

    #[test]
    fn a_folder_that_cannot_be_locked_does_not_stop_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(take(&file, 1).unwrap().is_none());
        std::fs::create_dir(dir.path().join(LOCK_FILE)).unwrap();
        assert!(take(dir.path(), 1).unwrap().is_none());
    }

    #[test]
    fn a_flint_that_is_quitting_is_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let quitting = take(dir.path(), 1).unwrap().unwrap();
        let quit = std::thread::spawn(move || {
            std::thread::sleep(LOCK_PAUSE * 4);
            drop(quitting);
        });
        assert!(take(dir.path(), LOCK_TRIES).unwrap().is_some());
        quit.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_program_started_by_flint_does_not_keep_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let lock = take(dir.path(), 1).unwrap().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        drop(lock);
        let next = take(dir.path(), LOCK_TRIES);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(next.unwrap().is_some());
    }
}
