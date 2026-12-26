//! An image pasted into a shell on a server: it is uploaded to a private
//! folder there, and its path is typed at the prompt. Coding agents take that.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use gpui::{BackgroundExecutor, Image};

use crate::ssh::SftpHandle;
use crate::ui::file_pane::{local_offset_secs, unix_to_ymd};

const MAX_BYTES: usize = 20 * 1024 * 1024;

/// The copy the upload reads. Removed however the upload ends.
struct LocalCopy(PathBuf);

impl LocalCopy {
    fn write(name: &str, bytes: &[u8]) -> std::io::Result<Self> {
        let mut options = std::fs::OpenOptions::new();
        // A name nobody has: another file or a link there is never written to.
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let path = std::env::temp_dir().join(format!("flint-{name}"));
        let mut file = options.open(&path)?;
        let copy = Self(path);
        file.write_all(bytes)?;
        Ok(copy)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for LocalCopy {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.0) {
            tracing::warn!(?e, path = %self.0.display(), "could not remove a pasted image");
        }
    }
}

/// Upload `image` below `home` and return where it is.
pub async fn upload(
    sftp: SftpHandle,
    executor: BackgroundExecutor,
    home: String,
    image: Image,
) -> anyhow::Result<String> {
    anyhow::ensure!(
        image.bytes.len() <= MAX_BYTES,
        crate::key!("it is larger than 20 MB")
    );
    let name = file_name(
        unix_now(),
        uuid::Uuid::new_v4().as_fields().0,
        image.format.extension(),
    );
    let cache = format!("{}/.cache", home.trim_end_matches('/'));
    let folder = format!("{cache}/flint");
    // Both fail when the folder is there. A real problem shows at the next step.
    let _ = sftp.make_dir(cache).await;
    let _ = sftp.make_dir(folder.clone()).await;
    // Before the upload: nobody else may see the file while it is written.
    sftp.set_permissions(folder.clone(), 0o700).await?;

    let copy = {
        let name = name.clone();
        executor
            .spawn(async move { LocalCopy::write(&name, &image.bytes) })
            .await?
    };
    let remote = format!("{folder}/{name}");
    sftp.upload_file(copy.path().to_path_buf(), remote.clone())
        .await?;
    if let Err(e) = sftp.set_permissions(remote.clone(), 0o600).await {
        let _ = sftp.remove_file(remote).await;
        return Err(e);
    }
    Ok(remote)
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

/// `paste-20261224-091500-3fa1b2c4.png`, in local time. The last part keeps
/// two images of the same second apart.
fn file_name(now: i64, unique: u32, extension: &str) -> String {
    let local = now + local_offset_secs(now);
    let (year, month, day) = unix_to_ymd(local);
    let seconds = local.rem_euclid(86_400);
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    format!(
        "paste-{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}-{unique:08x}.{extension}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_tells_when_and_is_safe_to_type() {
        // Noon in UTC, whatever the zone of this computer.
        let noon = 1_798_113_600;
        let name = file_name(noon - local_offset_secs(noon), 0x3f, "png");
        assert_eq!(name, "paste-20261224-120000-0000003f.png");
        assert_ne!(file_name(0, 1, "png"), file_name(0, 2, "png"));
    }

    #[test]
    fn the_local_copy_is_private_and_goes_away() {
        let name = format!("test-{}.png", uuid::Uuid::new_v4());
        let copy = LocalCopy::write(&name, b"image").unwrap();
        let path = copy.path().to_path_buf();
        assert_eq!(std::fs::read(&path).unwrap(), b"image");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Never over a file that is there.
        assert!(LocalCopy::write(&name, b"other").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"image");
        drop(copy);
        assert!(!path.exists());
    }
}
