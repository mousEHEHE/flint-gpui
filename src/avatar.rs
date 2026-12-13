//! The signed-in user's GitHub picture: fetched anonymously, kept on disk
//! per login, shown in the account UI.

use std::io::{Cursor, Read};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{bail, ensure, Context as _, Result};
use gpui::{Image, ImageFormat};

const MAX_BYTES: u64 = 512 * 1024;
const MAX_SIDE: u32 = 1024;
const MAX_REDIRECTS: usize = 3;
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const ALLOWED_HOSTS: [&str; 2] = ["github.com", "avatars.githubusercontent.com"];
const CONTENT_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

pub struct Cached {
    pub image: Arc<Image>,
    pub is_stale: bool,
}

/// GitHub's rule: 1 to 39 letters, digits or hyphens, no leading hyphen.
pub fn is_valid_login(login: &str) -> bool {
    let mut chars = login.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && login.len() <= 39
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn is_allowed_redirect(location: &str) -> bool {
    let location = location.to_ascii_lowercase();
    let Some(rest) = location.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    ALLOWED_HOSTS.contains(&host)
}

fn is_stale(age: Option<Duration>) -> bool {
    age.is_none_or(|age| age > MAX_AGE)
}

fn cache_path(login: &str) -> Option<PathBuf> {
    let dir = flint_core::vault::app_data_dir()?.join("avatars");
    Some(dir.join(format!("{}.img", login.to_ascii_lowercase())))
}

/// The picture kept on disk, if there is one that still decodes.
pub fn read_cache(login: &str) -> Option<Cached> {
    let path = cache_path(login)?;
    let bytes = std::fs::read(&path).ok()?;
    let image = decode(bytes)
        .inspect_err(|e| tracing::debug!(?e, "cached avatar does not decode"))
        .ok()?;
    let age = std::fs::metadata(&path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| SystemTime::now().duration_since(at).ok());
    Some(Cached {
        image,
        is_stale: is_stale(age),
    })
}

/// Download the picture and keep it on disk. Blocking: run it in the background.
pub fn fetch(login: &str) -> Result<Arc<Image>> {
    ensure!(is_valid_login(login), "not a GitHub login");
    let bytes = download(&login.to_ascii_lowercase())?;
    let image = decode(bytes.clone())?;
    if let Err(e) = write_cache(login, &bytes) {
        tracing::debug!(?e, "could not keep the avatar on disk");
    }
    Ok(image)
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .user_agent(&format!("Flint/{}", flint_core::app::version()))
        // Redirects are followed by hand, only to the hosts in ALLOWED_HOSTS.
        .redirects(0)
        .build()
}

fn download(login: &str) -> Result<Vec<u8>> {
    let agent = agent();
    let mut url = format!("https://github.com/{login}.png?size=96");
    for _ in 0..=MAX_REDIRECTS {
        let response = agent.get(&url).call().context("avatar request failed")?;
        if !(300..400).contains(&response.status()) {
            return read_image(response);
        }
        let location = response
            .header("location")
            .context("redirect without a location")?;
        ensure!(
            is_allowed_redirect(location),
            "redirect to a host that is not allowed"
        );
        url = location.to_string();
    }
    bail!("too many redirects")
}

fn read_image(response: ureq::Response) -> Result<Vec<u8>> {
    let content_type = response.content_type().to_ascii_lowercase();
    ensure!(
        CONTENT_TYPES.contains(&content_type.as_str()),
        "unexpected content type {content_type}"
    );
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_BYTES, "avatar is too large");
    Ok(bytes)
}

fn decode(bytes: Vec<u8>) -> Result<Arc<Image>> {
    let format = match image::guess_format(&bytes)? {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::Gif => ImageFormat::Gif,
        image::ImageFormat::WebP => ImageFormat::Webp,
        other => bail!("unsupported image format {other:?}"),
    };
    let (width, height) = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()?
        .into_dimensions()?;
    ensure!(width <= MAX_SIDE && height <= MAX_SIDE, "avatar is too big");
    image::load_from_memory(&bytes)?;
    Ok(Arc::new(Image::from_bytes(format, bytes)))
}

fn write_cache(login: &str, bytes: &[u8]) -> Result<()> {
    let path = cache_path(login).context("no data folder")?;
    let dir = path.parent().context("cache path has no folder")?;
    std::fs::create_dir_all(dir)?;
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, &path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins_follow_githubs_rule() {
        assert!(is_valid_login("a"));
        assert!(is_valid_login("Alex-Kim9"));
        assert!(is_valid_login(&"a".repeat(39)));
        assert!(!is_valid_login(&"a".repeat(40)));
        assert!(!is_valid_login(""));
        assert!(!is_valid_login("-alex"));
        for bad in ["a/b", "a.b", "a%2fb", "a_b", "älex", "a b", "../x"] {
            assert!(!is_valid_login(bad), "{bad}");
        }
    }

    #[test]
    fn redirects_go_only_to_github_hosts() {
        assert!(is_allowed_redirect(
            "https://avatars.githubusercontent.com/u/1?v=4"
        ));
        assert!(is_allowed_redirect("https://github.com/x.png"));
        assert!(is_allowed_redirect("HTTPS://GitHub.com"));
        assert!(!is_allowed_redirect("http://github.com/x.png"));
        assert!(!is_allowed_redirect("https://evil.com/github.com"));
        assert!(!is_allowed_redirect("https://github.com.evil.com/x"));
        assert!(!is_allowed_redirect("https://github.com@evil.com/x"));
        assert!(!is_allowed_redirect("https://github.com:444/x"));
        assert!(!is_allowed_redirect("/u/1"));
    }

    #[test]
    fn a_picture_is_stale_after_seven_days() {
        assert!(!is_stale(Some(Duration::from_secs(60))));
        assert!(!is_stale(Some(MAX_AGE)));
        assert!(is_stale(Some(MAX_AGE + Duration::from_secs(1))));
        assert!(is_stale(None));
    }

    #[test]
    fn only_bytes_that_decode_are_kept() {
        assert!(decode(b"not an image".to_vec()).is_err());
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert!(decode(png).is_ok());
    }
}
