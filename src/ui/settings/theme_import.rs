use std::path::Path;

use gpui::prelude::*;
use gpui::{Context, Window};

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::preferences::{Preferences, ThemePreference};
use crate::theme::ThemeLibrary;
use crate::{key, trf};

use super::appearance::set_theme_preference;
use super::view::SettingsView;

struct ImportedTheme {
    id: String,
    name: String,
    is_light: bool,
    library: ThemeLibrary,
}

impl SettingsView {
    pub(super) fn import_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let handle = rfd::AsyncFileDialog::new()
                .add_filter("JSON", &["json"])
                .pick_file()
                .await;
            let Some(handle) = handle else { return };
            let path = handle.path().to_path_buf();
            let imported = cx
                .background_executor()
                .spawn(async move { import_theme_file(&path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.theme_file_note = Some(match imported {
                    Ok(theme) => {
                        let name = theme.name.clone();
                        tracing::info!(id = %theme.id, "theme imported");
                        let mode_note = if theme.is_light {
                            tr("It is used in light mode.")
                        } else {
                            tr("It is used in dark mode.")
                        };
                        select_theme(theme, window, cx);
                        let imported = trf!("Imported \"{name}\".", name = name);
                        Ok(format!("{imported} {mode_note}"))
                    }
                    Err(reason) => {
                        tracing::warn!(%reason, "theme import refused");
                        Err(trf!("Not imported: {reason}", reason = tr_error(&reason)))
                    }
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Makes a copy of the theme in use, puts it on screen and opens its file.
    /// The folder watcher shows every later save.
    pub(super) fn duplicate_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = crate::theme::current_theme(cx);
        cx.spawn_in(window, async move |this, cx| {
            let copied = cx
                .background_executor()
                .spawn(async move {
                    let current = current?;
                    let dir = crate::theme::themes_dir().ok_or(NO_THEMES_FOLDER)?;
                    let json = current.json(&format!("{} (copy)", current.name));
                    let path = crate::theme::write_new_theme(&dir, &current.id, &json)
                        .map_err(|e| format!("the copy could not be saved ({e})."))?;
                    let id = path
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let theme = find_theme(ThemeLibrary::load(), id)?;
                    Ok::<_, String>((path, theme))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.theme_file_note = Some(match copied {
                    Ok((path, theme)) => {
                        tracing::info!(path = %path.display(), "theme duplicated");
                        let name = theme.name.clone();
                        select_theme(theme, window, cx);
                        cx.open_with_system(&path);
                        Ok(trf!(
                            "\"{name}\" is now in use. Changes show when you save {path}.",
                            name = name,
                            path = path.display()
                        ))
                    }
                    Err(reason) => {
                        tracing::error!(%reason, "failed to duplicate the theme");
                        Err(trf!("Not duplicated: {reason}", reason = tr_error(&reason)))
                    }
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Saves the theme in use where the user picks, as a file others can import.
    pub(super) fn share_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let theme = match crate::theme::current_theme(cx) {
            Ok(theme) => theme,
            Err(error) => {
                tracing::error!(%error, "failed to share the theme");
                self.theme_file_note =
                    Some(Err(trf!("Not saved: {error}", error = tr_error(&error))));
                cx.notify();
                return;
            }
        };
        cx.spawn_in(window, async move |this, cx| {
            let handle = rfd::AsyncFileDialog::new()
                .set_file_name(theme.file_name())
                .add_filter("JSON", &["json"])
                .save_file()
                .await;
            let Some(handle) = handle else { return };
            let path = handle.path().to_path_buf();
            let shown = path.display().to_string();
            let json = theme.json(&theme.name);
            let written = cx
                .background_executor()
                .spawn(async move { std::fs::write(&path, json) })
                .await;
            let note = match written {
                Ok(()) => {
                    tracing::info!(path = %shown, "theme shared");
                    Ok(trf!(
                        "Saved to {shown}. Anyone can add it with Import…",
                        shown = shown
                    ))
                }
                Err(e) => {
                    tracing::error!(?e, path = %shown, "failed to share the theme");
                    Err(trf!("Could not save the file: {e}", e = tr_error(&e)))
                }
            };
            this.update(cx, |this, cx| {
                this.theme_file_note = Some(note);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

const NO_THEMES_FOLDER: &str = key!("there is no themes folder on this computer.");

/// Puts the theme on screen, which can mean leaving a fixed dark or light mode.
fn select_theme(theme: ImportedTheme, window: &mut Window, cx: &mut Context<SettingsView>) {
    cx.set_global(theme.library);
    crate::theme::set_theme_choice(theme.is_light, theme.id, cx);
    let mode = if theme.is_light {
        ThemePreference::Light
    } else {
        ThemePreference::Dark
    };
    let current = cx.global::<Preferences>().theme;
    if current != ThemePreference::System && current != mode {
        set_theme_preference(mode, window, cx);
    }
}

/// The theme `id` of a library just read from disk, or why it is not usable.
fn find_theme(library: ThemeLibrary, id: String) -> Result<ImportedTheme, String> {
    let found = [false, true]
        .into_iter()
        .flat_map(|is_light| library.previews(is_light))
        .find(|theme| theme.id == id)
        .map(|theme| (theme.name.clone(), theme.is_light));
    if let Some((name, is_light)) = found {
        return Ok(ImportedTheme {
            id,
            name,
            is_light,
            library,
        });
    }
    let file = format!("{id}.json");
    let warning = library.warnings.iter().find(|w| w.file == file);
    Err(match warning {
        Some(warning) if warning.key.is_empty() => format!("the file {}.", warning.reason),
        _ => key!("the theme it builds on (\"base\") is not installed.").into(),
    })
}

/// Copies the file to the themes folder and reads it back with the rest, so
/// it passes the same checks as any theme there. A refused copy is removed.
fn import_theme_file(source: &Path) -> Result<ImportedTheme, String> {
    let could_not_read = |e: std::io::Error| format!("the file could not be read ({e}).");
    // The limit the theme loader has too; checked first so a huge file is never read.
    if std::fs::metadata(source).map_err(could_not_read)?.len() > 256 * 1024 {
        return Err(key!("the file is larger than 256 KB.").into());
    }
    let data = std::fs::read(source).map_err(could_not_read)?;
    check_is_theme(&data)?;
    let stem = source
        .file_stem()
        .map_or("theme".into(), |stem| stem.to_string_lossy().into_owned());
    let dir = crate::theme::themes_dir().ok_or(NO_THEMES_FOLDER)?;

    let built_in = ThemeLibrary::default();
    let is_taken = |id: &str| built_in.themes.iter().any(|theme| theme.id == id);
    let (id, is_new) = copy_theme(&dir, &stem, &data, is_taken)
        .map_err(|e| format!("the theme could not be saved ({e})."))?;

    let file = dir.join(format!("{id}.json"));
    let theme = find_theme(ThemeLibrary::load(), id);
    if theme.is_err() && is_new {
        if let Err(e) = std::fs::remove_file(&file) {
            tracing::warn!(?e, file = %file.display(), "could not remove the refused theme");
        }
    }
    theme
}

/// The loader takes any JSON object as a theme, a settings export included.
fn check_is_theme(data: &[u8]) -> Result<(), String> {
    let json: serde_json::Value =
        serde_json::from_slice(data).map_err(|e| format!("the file is not valid JSON ({e})."))?;
    let is_theme = ["colors", "sizes", "fonts"]
        .iter()
        .any(|key| json.get(key).is_some_and(|group| group.is_object()));
    if !is_theme {
        return Err(key!("this is not a theme file: it has no colors, sizes or fonts.").into());
    }
    Ok(())
}

/// Writes `<stem>.json`, or `<stem>-2.json` and up when the name belongs to
/// another theme. Gives the theme's id and whether a file was written: the
/// same theme imported twice keeps its first file.
fn copy_theme(
    dir: &Path,
    stem: &str,
    data: &[u8],
    is_taken: impl Fn(&str) -> bool,
) -> std::io::Result<(String, bool)> {
    use std::io::Write as _;
    std::fs::create_dir_all(dir)?;
    for attempt in 1..100 {
        let id = match attempt {
            1 => stem.to_string(),
            n => format!("{stem}-{n}"),
        };
        if is_taken(&id) {
            continue;
        }
        let path = dir.join(format!("{id}.json"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(e) = file.write_all(data) {
                    // Half a theme must not stay behind.
                    let _ = std::fs::remove_file(&path);
                    return Err(e);
                }
                return Ok((id, true));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if std::fs::read(&path).is_ok_and(|existing| existing == data) {
                    return Ok((id, false));
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(key!(
        "too many themes with this name"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_import_never_overwrites_another_theme() {
        let dir = tempfile::tempdir().unwrap();
        let copy = |stem: &str, data: &[u8]| {
            copy_theme(dir.path(), stem, data, |id| id == "nord").unwrap()
        };
        assert_eq!(copy("sea", b"one"), ("sea".into(), true));
        assert_eq!(copy("sea", b"two"), ("sea-2".into(), true));
        assert_eq!(copy("sea", b"one"), ("sea".into(), false));
        assert_eq!(copy("nord", b"one"), ("nord-2".into(), true));
        assert_eq!(std::fs::read(dir.path().join("sea.json")).unwrap(), b"one");
    }

    #[test]
    fn only_a_theme_file_is_imported() {
        assert!(check_is_theme(br##"{"colors": {"text": "#fff"}}"##).is_ok());
        assert!(check_is_theme(br#"{"theme": "Dark"}"#).is_err());
        assert!(check_is_theme(b"[]").is_err());
        assert!(check_is_theme(b"{").is_err());
    }
}
