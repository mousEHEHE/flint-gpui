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

#[cfg(test)]
mod tests {
    use super::*;

    fn check_icons(folder: &std::path::Path) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                check_icons(&path);
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            for icon in source.split('"').filter(|text| {
                text.starts_with("icons/") && text.ends_with(".svg") && !text.contains('{')
            }) {
                assert!(
                    matches!(Assets.load(icon), Ok(Some(_))),
                    "{icon}, used in {}, is not embedded",
                    path.display()
                );
            }
        }
    }

    /// gpui-kit-assets ships only part of its icon folder.
    #[test]
    fn every_icon_the_code_names_is_embedded() {
        check_icons(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
    }
}
