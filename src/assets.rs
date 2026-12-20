use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

#[derive(rust_embed::RustEmbed)]
#[folder = "assets"]
// These three are for the bundle and the .exe. The app itself loads graphite, night and light.
#[exclude = "app-icon/icon.png"]
#[exclude = "app-icon/icon@2x.png"]
#[exclude = "app-icon/icon_512.png"]
// Built-in themes are compiled in with `include_str!` by `theme::files`.
#[exclude = "themes/*"]
struct AppAssets;

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(file) = AppAssets::get(path) {
            return Ok(Some(file.data));
        }
        gpui_kit_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths: Vec<SharedString> = AppAssets::iter()
            .filter(|p| p.starts_with(path))
            .map(Into::into)
            .collect();
        paths.extend(gpui_kit_assets::Assets.list(path)?);
        Ok(paths)
    }
}
