//! Theme files: one JSON file per theme, a flat map of named tokens.
//!
//! A theme file is data only. Just `name`, `appearance`, `base`, `colors`,
//! `sizes` and `fonts` are read (`$schema` is ignored); nothing in it is run,
//! fetched or treated as a path. A font is only a family name to look up.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::channel::mpsc;
use futures::StreamExt as _;
use gpui::{App, Hsla};
use notify::{EventKind, RecursiveMode, Watcher as _};
use serde_json::Value;

use super::{
    OnScreen, Palette, ThemePreview, Translucency, COLOR_TOKENS, FONT_TOKENS, SIZE_TOKENS,
};
use crate::key;
use crate::preferences::Preferences;

pub const DEFAULT_DARK: &str = "glass-dark";
pub const DEFAULT_LIGHT: &str = "glass-light";

const BUILTIN: [(&str, &str); 26] = [
    (
        DEFAULT_DARK,
        include_str!("../../assets/themes/glass-dark.json"),
    ),
    (
        DEFAULT_LIGHT,
        include_str!("../../assets/themes/glass-light.json"),
    ),
    (
        "graphite",
        include_str!("../../assets/themes/graphite.json"),
    ),
    (
        "midnight",
        include_str!("../../assets/themes/midnight.json"),
    ),
    ("paper", include_str!("../../assets/themes/paper.json")),
    (
        "phosphor",
        include_str!("../../assets/themes/phosphor.json"),
    ),
    (
        "synthwave",
        include_str!("../../assets/themes/synthwave.json"),
    ),
    (
        "compact-slate",
        include_str!("../../assets/themes/compact-slate.json"),
    ),
    (
        "high-contrast",
        include_str!("../../assets/themes/high-contrast.json"),
    ),
    ("dracula", include_str!("../../assets/themes/dracula.json")),
    (
        "one-dark",
        include_str!("../../assets/themes/one-dark.json"),
    ),
    (
        "tokyo-night",
        include_str!("../../assets/themes/tokyo-night.json"),
    ),
    (
        "catppuccin-mocha",
        include_str!("../../assets/themes/catppuccin-mocha.json"),
    ),
    ("nord", include_str!("../../assets/themes/nord.json")),
    (
        "gruvbox-dark",
        include_str!("../../assets/themes/gruvbox-dark.json"),
    ),
    (
        "solarized-dark",
        include_str!("../../assets/themes/solarized-dark.json"),
    ),
    ("monokai", include_str!("../../assets/themes/monokai.json")),
    (
        "github-dark",
        include_str!("../../assets/themes/github-dark.json"),
    ),
    (
        "night-owl",
        include_str!("../../assets/themes/night-owl.json"),
    ),
    (
        "ayu-dark",
        include_str!("../../assets/themes/ayu-dark.json"),
    ),
    (
        "rose-pine",
        include_str!("../../assets/themes/rose-pine.json"),
    ),
    (
        "kanagawa",
        include_str!("../../assets/themes/kanagawa.json"),
    ),
    (
        "catppuccin-latte",
        include_str!("../../assets/themes/catppuccin-latte.json"),
    ),
    (
        "solarized-light",
        include_str!("../../assets/themes/solarized-light.json"),
    ),
    (
        "github-light",
        include_str!("../../assets/themes/github-light.json"),
    ),
    (
        "one-light",
        include_str!("../../assets/themes/one-light.json"),
    ),
];

const MAX_FILE_BYTES: u64 = 256 * 1024;
const MAX_BASE_DEPTH: usize = 8;
const MAX_NAME_CHARS: usize = 60;
const MAX_SIZE: f64 = 640.;

/// Something in a theme file that was skipped.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeWarning {
    pub file: String,
    pub key: String,
    pub reason: String,
}

/// One theme as its file states it, before inheritance.
#[derive(Clone)]
pub struct ThemeSource {
    pub id: String,
    pub name: String,
    pub is_light: bool,
    base: Option<String>,
    colors: Vec<(&'static str, Hsla)>,
    sizes: Vec<(&'static str, f32)>,
    fonts: Vec<(&'static str, String)>,
    is_builtin: bool,
}

impl ThemeSource {
    /// A user theme with no `base` builds on the glass theme of its appearance.
    fn base_id(&self) -> Option<&str> {
        match (&self.base, self.is_builtin) {
            (Some(base), _) => Some(base),
            (None, true) => None,
            (None, false) if self.is_light => Some(DEFAULT_LIGHT),
            (None, false) => Some(DEFAULT_DARK),
        }
    }
}

/// Every theme found, plus what went wrong while reading and picking them.
pub struct ThemeLibrary {
    pub themes: Vec<ThemeSource>,
    pub warnings: Vec<ThemeWarning>,
    /// Why a chosen theme was replaced by the default, for Settings.
    pub notes: Vec<String>,
    /// One per theme that builds, in the order of `themes`.
    previews: Vec<ThemePreview>,
}

impl gpui::Global for ThemeLibrary {}

impl Default for ThemeLibrary {
    fn default() -> Self {
        let mut warnings = Vec::new();
        let themes = builtin_themes(&mut warnings);
        let mut library = Self {
            themes,
            warnings,
            notes: Vec::new(),
            previews: Vec::new(),
        };
        library.build_previews();
        library
    }
}

impl ThemeLibrary {
    /// Built-in themes and every `*.json` in the themes folder.
    pub fn load() -> Self {
        let mut library = Self::default();
        if let Some(dir) = themes_dir() {
            load_user_themes(&dir, &mut library.themes, &mut library.warnings);
            library.build_previews();
        }
        for warning in &library.warnings {
            tracing::warn!(
                file = %warning.file,
                key = %warning.key,
                reason = %warning.reason,
                "skipped part of a theme file"
            );
        }
        library
    }

    fn find(&self, id: &str) -> Option<&ThemeSource> {
        self.themes.iter().find(|theme| theme.id == id)
    }

    /// The theme and its bases, the theme first.
    fn chain(&self, id: &str) -> Result<Vec<&ThemeSource>, String> {
        let mut chain: Vec<&ThemeSource> = Vec::new();
        let mut next = Some(id);
        while let Some(current) = next {
            let theme = self
                .find(current)
                .ok_or_else(|| format!("Theme \"{current}\" was not found"))?;
            if chain.len() >= MAX_BASE_DEPTH || chain.iter().any(|seen| seen.id == theme.id) {
                return Err(format!("The bases of theme \"{id}\" form a loop"));
            }
            chain.push(theme);
            next = theme.base_id();
        }
        Ok(chain)
    }

    fn build(&self, id: &str, translucency: Translucency) -> Result<Palette, String> {
        let chain = self.chain(id)?;
        let mut palette = Palette::empty();
        let mut set: Vec<&'static str> = Vec::new();
        for theme in chain.iter().rev() {
            for (token, color) in &theme.colors {
                palette.set_color(token, *color);
                set.push(token);
            }
            for (token, size) in &theme.sizes {
                palette.set_size(token, *size);
                set.push(token);
            }
            for (token, family) in &theme.fonts {
                if let Some(slot) = palette.fonts.get_mut(token) {
                    *slot = Some(family.clone());
                }
            }
        }
        if !chain[0].is_builtin {
            derive_primary(&mut palette, &chain[0].colors);
        }
        finish(&mut palette, &set, chain[0].is_light, translucency);
        Ok(palette)
    }

    /// The palette for `id`, or the built-in default with a note saying why.
    fn build_or_default(
        &mut self,
        id: &str,
        is_light: bool,
        translucency: Translucency,
    ) -> Palette {
        let error = match self.build(id, translucency) {
            Ok(palette) => return palette,
            Err(error) => error,
        };
        let fallback = if is_light {
            DEFAULT_LIGHT
        } else {
            DEFAULT_DARK
        };
        let note = format!("{error}. Using {fallback} instead.");
        tracing::warn!(%note, "theme fallback");
        self.notes.push(note);
        self.build(fallback, translucency)
            .expect("built-in themes have no base")
    }

    /// Resolves the dark and the light palette and records any fallback.
    pub(super) fn select(
        &mut self,
        dark_id: &str,
        light_id: &str,
        translucency: Translucency,
    ) -> (Palette, Palette) {
        self.notes.clear();
        let dark = self.build_or_default(dark_id, false, translucency);
        let light = self.build_or_default(light_id, true, translucency);
        (dark, light)
    }

    fn build_previews(&mut self) {
        self.previews = self
            .themes
            .iter()
            .filter_map(|theme| {
                let palette = self.build(&theme.id, Translucency::uniform(0.)).ok()?;
                Some(ThemePreview::new(theme, &palette))
            })
            .collect();
    }

    /// Every usable theme for one appearance, built-ins first.
    pub fn previews(&self, is_light: bool) -> Vec<&ThemePreview> {
        self.previews
            .iter()
            .filter(|preview| preview.is_light == is_light)
            .collect()
    }

    /// The preview of the theme in use: `id`, or the default when `id` does not build.
    pub fn preview_or_default(&self, id: &str, is_light: bool) -> Option<&ThemePreview> {
        let fallback = if is_light {
            DEFAULT_LIGHT
        } else {
            DEFAULT_DARK
        };
        let find = |id: &str| self.previews.iter().find(|preview| preview.id == id);
        find(id).or_else(|| find(fallback))
    }
}

/// A person's theme that sets only some of the filled button's colours would get the
/// rest from the theme under it, such as white text on a pale accent.
fn derive_primary(palette: &mut Palette, own: &[(&'static str, gpui::Hsla)]) {
    let is_own = |token: &str| own.iter().any(|(name, _)| *name == token);
    if !is_own("button.primary.background") {
        if !is_own("accent") {
            return;
        }
        palette.button_primary_background = palette.accent;
    }
    let fill = palette.button_primary_background;
    let text = super::opposite(fill.alpha(1.));
    // Away from the text, so it never gets harder to read.
    let away = super::opposite(text);
    if !is_own("button.primary.hover") {
        palette.button_primary_hover = super::mix(fill, away, 0.1);
    }
    if !is_own("button.primary.active") {
        palette.button_primary_active = super::mix(fill, away, 0.2);
    }
    if !is_own("button.primary.text") {
        palette.button_primary_text = text;
    }
}

/// Fallbacks go last, so a token copied from a pane colour or a border gets
/// the value the code painted before the token existed.
fn finish(palette: &mut Palette, set: &[&str], is_light: bool, translucency: Translucency) {
    if palette.sizes.border_width <= 0. {
        palette.hide_borders();
    }
    palette.apply_translucency(translucency);
    palette.apply_fallbacks(set, is_light);
    palette.on_screen = OnScreen::new(palette);
    let ansi = palette.ansi().map(|color| {
        let rgba = gpui::Rgba::from(color);
        let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
        (channel(rgba.r), channel(rgba.g), channel(rgba.b))
    });
    palette.terminal_xterm = intern_xterm(crate::ui::terminal_palette::make_xterm_palette(ansi));
}

/// The terminal keeps a `&'static` table, so each distinct table is leaked
/// once and reused: a translucency change never adds one.
fn intern_xterm(table: [(u8, u8, u8); 256]) -> &'static [(u8, u8, u8); 256] {
    static TABLES: std::sync::Mutex<Vec<&'static [(u8, u8, u8); 256]>> =
        std::sync::Mutex::new(Vec::new());
    let mut tables = TABLES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(known) = tables.iter().find(|known| ***known == table) {
        return known;
    }
    let table: &'static _ = Box::leak(Box::new(table));
    tables.push(table);
    table
}

fn builtin_themes(warnings: &mut Vec<ThemeWarning>) -> Vec<ThemeSource> {
    BUILTIN
        .iter()
        .filter_map(|(id, text)| {
            let file = format!("{id}.json (built-in)");
            let mut theme = parse_theme(id, &file, text, warnings)?;
            theme.is_builtin = true;
            Some(theme)
        })
        .collect()
}

/// The built-in palette before the first preference is read: the window
/// starts at full translucency where it can blur.
pub(super) fn default_palette(is_light: bool) -> Palette {
    let id = if is_light {
        DEFAULT_LIGHT
    } else {
        DEFAULT_DARK
    };
    let translucency = if super::can_blur() { 1. } else { 0. };
    ThemeLibrary::default()
        .build(id, Translucency::uniform(translucency))
        .expect("built-in themes have no base")
}

pub fn themes_dir() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("Flint").join("themes"))
}

fn load_user_themes(dir: &Path, themes: &mut Vec<ThemeSource>, warnings: &mut Vec<ThemeWarning>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            tracing::warn!(?e, dir = %dir.display(), "failed to list the themes folder");
            return;
        }
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    for path in paths {
        if let Some(theme) = load_user_theme(&path, themes, warnings) {
            themes.push(theme);
        }
    }
}

fn load_user_theme(
    path: &Path,
    existing: &[ThemeSource],
    warnings: &mut Vec<ThemeWarning>,
) -> Option<ThemeSource> {
    let file = path.file_name()?.to_string_lossy().into_owned();
    let id = path.file_stem()?.to_string_lossy().into_owned();
    let mut skip = |reason: String| {
        warnings.push(ThemeWarning {
            file: file.clone(),
            key: String::new(),
            reason,
        });
    };
    if existing.iter().any(|theme| theme.id == id) {
        skip(key!("has the same file name as another theme; rename it").into());
        return None;
    }
    match std::fs::metadata(path) {
        Ok(meta) if meta.len() > MAX_FILE_BYTES => {
            skip(key!("is larger than 256 KB").into());
            return None;
        }
        Ok(_) => {}
        Err(e) => {
            skip(format!("could not be read: {e}"));
            return None;
        }
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => {
            skip(format!("could not be read: {e}"));
            return None;
        }
    };
    parse_theme(&id, &file, &text, warnings)
}

struct Warnings<'a> {
    file: &'a str,
    list: &'a mut Vec<ThemeWarning>,
}

impl Warnings<'_> {
    fn add(&mut self, key: &str, reason: impl Into<String>) {
        self.list.push(ThemeWarning {
            file: self.file.to_string(),
            key: key.to_string(),
            reason: reason.into(),
        });
    }
}

/// Reads what it can; anything unknown or malformed becomes a warning.
fn parse_theme(
    id: &str,
    file: &str,
    text: &str,
    warnings: &mut Vec<ThemeWarning>,
) -> Option<ThemeSource> {
    let mut warnings = Warnings {
        file,
        list: warnings,
    };
    let root = match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(root)) => root,
        Ok(_) => {
            warnings.add("", key!("is not a JSON object"));
            return None;
        }
        Err(e) => {
            warnings.add("", format!("is not valid JSON: {e}"));
            return None;
        }
    };
    let mut theme = ThemeSource {
        id: id.to_string(),
        name: id.to_string(),
        is_light: false,
        base: None,
        colors: Vec::new(),
        sizes: Vec::new(),
        fonts: Vec::new(),
        is_builtin: false,
    };
    for (key, value) in &root {
        match key.as_str() {
            "name" => match value.as_str().map(str::trim) {
                Some(name) if !name.is_empty() => {
                    theme.name = name.chars().take(MAX_NAME_CHARS).collect();
                }
                _ => warnings.add(key, key!("expected a text value")),
            },
            "appearance" => match value.as_str() {
                Some("dark") => theme.is_light = false,
                Some("light") => theme.is_light = true,
                _ => warnings.add(key, key!("expected \"dark\" or \"light\"")),
            },
            "base" => match value.as_str() {
                Some(base) => theme.base = Some(base.to_string()),
                None => warnings.add(key, key!("expected a theme id")),
            },
            "colors" => {
                theme.colors =
                    parse_group(value, key, COLOR_TOKENS, &mut warnings, parse_color_value)
            }
            "sizes" => {
                theme.sizes = parse_group(value, key, SIZE_TOKENS, &mut warnings, parse_size_value)
            }
            "fonts" => {
                theme.fonts = parse_group(value, key, FONT_TOKENS, &mut warnings, parse_font_value)
            }
            // For an editor's autocomplete; the app never follows it.
            "$schema" => {}
            _ => warnings.add(key, key!("unknown key")),
        }
    }
    Some(theme)
}

fn parse_group<T>(
    group: &Value,
    group_key: &str,
    tokens: &[&'static str],
    warnings: &mut Warnings,
    parse: fn(&Value) -> Result<T, &'static str>,
) -> Vec<(&'static str, T)> {
    let Some(entries) = group.as_object() else {
        warnings.add(group_key, key!("expected an object"));
        return Vec::new();
    };
    let mut parsed = Vec::new();
    for (key, value) in entries {
        let Some(token) = tokens.iter().find(|token| **token == key) else {
            warnings.add(key, key!("unknown token"));
            continue;
        };
        match parse(value) {
            Ok(value) => parsed.push((*token, value)),
            Err(reason) => warnings.add(key, reason),
        }
    }
    parsed
}

fn parse_color_value(value: &Value) -> Result<Hsla, &'static str> {
    value.as_str().and_then(parse_color).ok_or(key!(
        "expected #RGB, #RRGGBB, #RRGGBBAA, rgba(r, g, b, a) or \"transparent\""
    ))
}

fn parse_font_value(value: &Value) -> Result<String, &'static str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|family| !family.is_empty() && family.chars().count() <= MAX_NAME_CHARS)
        .map(str::to_string)
        .ok_or(key!("expected a font family name of up to 60 characters"))
}

fn parse_size_value(value: &Value) -> Result<f32, &'static str> {
    value
        .as_f64()
        .filter(|size| (0. ..=MAX_SIZE).contains(size))
        .map(|size| size as f32)
        .ok_or(key!("expected a number from 0 to 640"))
}

/// `#RGB`, `#RRGGBB`, `#RRGGBBAA`, `rgba(r, g, b, a)` with `a` from 0 to 1, or `transparent`.
pub(super) fn parse_color(text: &str) -> Option<Hsla> {
    let text = text.trim();
    if text == "transparent" {
        return Some(gpui::transparent_black());
    }
    if let Some(hex) = text.strip_prefix('#') {
        return parse_hex(hex);
    }
    let inner = text.strip_prefix("rgba(")?.strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    let [r, g, b, a] = parts.as_slice() else {
        return None;
    };
    let channel = |part: &str| part.parse::<u8>().ok().map(|v| f32::from(v) / 255.);
    let alpha = a.parse::<f32>().ok().filter(|a| (0. ..=1.).contains(a))?;
    let rgba = gpui::Rgba {
        r: channel(r)?,
        g: channel(g)?,
        b: channel(b)?,
        a: alpha,
    };
    Some(rgba.into())
}

fn parse_hex(hex: &str) -> Option<Hsla> {
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    let rgba = match hex.len() {
        3 => {
            let nibble = |shift: u32| ((value >> shift) & 0xF) * 0x11;
            (nibble(8) << 24) | (nibble(4) << 16) | (nibble(0) << 8) | 0xFF
        }
        6 => (value << 8) | 0xFF,
        8 => value,
        _ => return None,
    };
    Some(gpui::rgba(rgba).into())
}

fn hex(color: Hsla) -> String {
    let rgba = gpui::Rgba::from(color);
    let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
    let (r, g, b, a) = (
        channel(rgba.r),
        channel(rgba.g),
        channel(rgba.b),
        channel(rgba.a),
    );
    if a == 255 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    }
}

/// Every resolved token of `palette`, in the same layout as the built-in
/// files: the full list a user can copy and edit.
fn theme_json(name: &str, is_light: bool, palette: &Palette) -> String {
    let colors: Vec<String> = COLOR_TOKENS
        .iter()
        .filter(|token| !palette.component_unset.contains(token))
        .filter_map(|token| {
            Some(format!(
                "    \"{token}\": \"{}\"",
                hex(palette.color(token)?)
            ))
        })
        .collect();
    let sizes: Vec<String> = SIZE_TOKENS
        .iter()
        .filter_map(|token| Some(format!("    \"{token}\": {}", palette.sizes.get(token)?)))
        .collect();
    let fonts: Vec<String> = FONT_TOKENS
        .iter()
        .map(|token| {
            let family = match (palette.fonts.get(token), *token) {
                (Some(Some(family)), _) => family.as_str(),
                (_, "ui.family") => super::DEFAULT_UI_FONT,
                _ => super::DEFAULT_MONO_FONT,
            };
            format!("    \"{token}\": {}", Value::from(family))
        })
        .collect();
    let appearance = if is_light { "light" } else { "dark" };
    format!(
        "{{\n  \"name\": {},\n  \"appearance\": \"{appearance}\",\n  \"colors\": {{\n{}\n  }},\n  \"sizes\": {{\n{}\n  }},\n  \"fonts\": {{\n{}\n  }}\n}}\n",
        Value::from(name),
        colors.join(",\n"),
        sizes.join(",\n"),
        fonts.join(",\n"),
    )
}

/// Writes `<id>-copy.json` (or `-copy-2` and up) without touching an existing file.
pub fn write_new_theme(dir: &Path, id: &str, json: &str) -> std::io::Result<PathBuf> {
    use std::io::Write as _;
    std::fs::create_dir_all(dir)?;
    for attempt in 1..100 {
        let stem = match attempt {
            1 => format!("{id}-copy"),
            n => format!("{id}-copy-{n}"),
        };
        let path = dir.join(format!("{stem}.json"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(json.as_bytes())?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(key!("too many theme copies")))
}

/// The theme on screen, every token resolved.
pub struct CurrentTheme {
    pub id: String,
    pub name: String,
    is_light: bool,
    palette: Palette,
}

impl CurrentTheme {
    pub fn json(&self, name: &str) -> String {
        theme_json(name, self.is_light, &self.palette)
    }

    /// The theme's name without the characters a file name cannot hold.
    pub fn file_name(&self) -> String {
        let is_allowed = |c: char| !c.is_control() && !r#"<>:"/\|?*"#.contains(c);
        let name: String = self
            .name
            .chars()
            .map(|c| if is_allowed(c) { c } else { '-' })
            .collect();
        format!("{name}.json")
    }
}

pub fn current_theme(cx: &mut App) -> Result<CurrentTheme, String> {
    let is_light = super::is_light();
    let id = Preferences::theme_id(is_light, cx);
    let library = cx.default_global::<ThemeLibrary>();
    let fallback = if is_light {
        DEFAULT_LIGHT
    } else {
        DEFAULT_DARK
    };
    let id = if library.find(&id).is_some() {
        id
    } else {
        fallback.to_string()
    };
    let mut palette = library.build(&id, Translucency::uniform(1.))?;
    let name = library
        .find(&id)
        .map_or(id.clone(), |theme| theme.name.clone());
    // The live theme holds gpui-component's own value of what the file leaves unset.
    let mut live = gpui_component::theme::Theme::global(cx).colors;
    for (token, slot) in super::component_colors(&mut live) {
        palette.set_color(token, *slot);
    }
    palette.component_unset.clear();
    Ok(CurrentTheme {
        id,
        name,
        is_light,
        palette,
    })
}

pub fn open_themes_folder(cx: &mut App) {
    let Some(dir) = themes_dir() else {
        tracing::error!("no config directory, no themes folder");
        return;
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::error!(?e, dir = %dir.display(), "failed to create the themes folder");
        return;
    }
    cx.open_with_system(&dir);
}

/// Reloads every theme when a file in the themes folder changes. Events are
/// gathered for a moment first, since an editor save fires several.
pub(super) fn watch_themes_folder(cx: &mut App) {
    let Some(dir) = themes_dir() else {
        return;
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(?e, dir = %dir.display(), "no themes folder, live reload is off");
        return;
    }
    let (tx, mut rx) = mpsc::unbounded::<notify::Result<notify::Event>>();
    let watcher = notify::recommended_watcher(move |event| {
        let _ = tx.unbounded_send(event);
    })
    .and_then(|mut watcher| {
        watcher.watch(&dir, RecursiveMode::NonRecursive)?;
        Ok(watcher)
    });
    let watcher = match watcher {
        Ok(watcher) => watcher,
        Err(e) => {
            tracing::warn!(?e, "failed to watch the themes folder, live reload is off");
            return;
        }
    };
    cx.spawn(async move |cx| {
        let _watcher = watcher;
        // Sleep until an event arrives; once a burst is pending, wait out the debounce.
        while let Some(event) = rx.next().await {
            let mut is_changed = event.is_ok_and(|e| !matches!(e.kind, EventKind::Access(_)));
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let mut is_burst = false;
                while let Ok(event) = rx.try_recv() {
                    if event.is_ok_and(|e| !matches!(e.kind, EventKind::Access(_))) {
                        is_changed = true;
                        is_burst = true;
                    }
                }
                if !is_burst {
                    break;
                }
            }
            if is_changed {
                let library = cx
                    .background_executor()
                    .spawn(async { ThemeLibrary::load() })
                    .await;
                tracing::info!("theme files changed, reloading");
                cx.update(|cx| {
                    cx.set_global(library);
                    super::reapply(cx);
                });
            }
        }
    })
    .detach();
}

#[cfg(test)]
pub(super) fn builtin_ids() -> impl Iterator<Item = &'static str> {
    BUILTIN.iter().map(|(id, _)| *id)
}

#[cfg(test)]
pub(super) fn builtin_palette(id: &str) -> Palette {
    ThemeLibrary::default()
        .build(id, Translucency::uniform(1.))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::super::{Fallback, FALLBACKS};
    use super::*;

    fn rgba(color: Hsla) -> (u8, u8, u8, u8) {
        let rgba = gpui::Rgba::from(color);
        let channel = |value: f32| (value * 255.).round() as u8;
        (
            channel(rgba.r),
            channel(rgba.g),
            channel(rgba.b),
            channel(rgba.a),
        )
    }

    fn library_with(user: &[(&str, &str)]) -> ThemeLibrary {
        let mut library = ThemeLibrary::default();
        for (id, text) in user {
            let file = format!("{id}.json");
            if let Some(theme) = parse_theme(id, &file, text, &mut library.warnings) {
                library.themes.push(theme);
            }
        }
        library
    }

    #[test]
    fn colour_parsing_accepts_every_documented_form() {
        assert_eq!(rgba(parse_color("#abc").unwrap()), (0xAA, 0xBB, 0xCC, 255));
        assert_eq!(
            rgba(parse_color("#1E1E21").unwrap()),
            (0x1E, 0x1E, 0x21, 255)
        );
        assert_eq!(
            rgba(parse_color("#FFFFFF12").unwrap()),
            (255, 255, 255, 0x12)
        );
        assert_eq!(
            rgba(parse_color(" rgba(10, 20, 30, 0.5) ").unwrap()),
            (10, 20, 30, 128)
        );
        assert_eq!(rgba(parse_color("rgba(0,0,0,0)").unwrap()), (0, 0, 0, 0));
        assert_eq!(rgba(parse_color(" transparent ").unwrap()), (0, 0, 0, 0));
    }

    #[test]
    fn colour_parsing_rejects_malformed_values() {
        for bad in [
            "",
            "#",
            "#ab",
            "#abcd",
            "#12345",
            "#1234567",
            "#GGGGGG",
            "#+FFFFF",
            "red",
            "rgb(1, 2, 3)",
            "rgba(1, 2, 3)",
            "rgba(256, 0, 0, 1)",
            "rgba(0, 0, 0, 1.5)",
            "rgba(0, 0, 0, NaN)",
            "rgba(-1, 0, 0, 1)",
            "rgba(0, 0, 0, 1",
        ] {
            assert!(parse_color(bad).is_none(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn hex_round_trips() {
        for text in ["#1E1E21C7", "#8E9BFF", "#00000000"] {
            assert_eq!(hex(parse_color(text).unwrap()), text);
        }
    }

    fn has_fallback(token: &str) -> bool {
        FALLBACKS.iter().any(|(derived, _)| *derived == token)
    }

    #[test]
    fn every_builtin_parses_cleanly_and_resolves_every_token() {
        let library = ThemeLibrary::default();
        for (id, text) in BUILTIN {
            let mut warnings = Vec::new();
            parse_theme(id, id, text, &mut warnings).unwrap();
            assert!(warnings.is_empty(), "{id}: {warnings:?}");
            // A colour theme takes its sizes from its `base`.
            let chain = library.chain(id).unwrap();
            for token in COLOR_TOKENS {
                assert!(
                    chain
                        .iter()
                        .any(|t| t.colors.iter().any(|(set, _)| set == token))
                        || has_fallback(token),
                    "{id} lacks {token}"
                );
            }
            for token in SIZE_TOKENS {
                assert!(
                    chain
                        .iter()
                        .any(|t| t.sizes.iter().any(|(set, _)| set == token))
                        || has_fallback(token),
                    "{id} lacks {token}"
                );
            }
        }
    }

    #[test]
    fn every_fallback_names_a_token_of_its_own_group() {
        for (token, fallback) in FALLBACKS {
            let is_color = COLOR_TOKENS.contains(token);
            assert!(
                is_color || SIZE_TOKENS.contains(token),
                "{token} is not a token"
            );
            match fallback {
                Fallback::Token(source) if is_color => {
                    assert!(COLOR_TOKENS.contains(source), "{token} -> {source}")
                }
                Fallback::Token(source) => {
                    assert!(SIZE_TOKENS.contains(source), "{token} -> {source}")
                }
                Fallback::Color(_) | Fallback::ColorByAppearance(..) | Fallback::Component => {
                    assert!(is_color, "{token}")
                }
                Fallback::Size(_) | Fallback::SizeByAppearance(..) => {
                    assert!(!is_color, "{token}")
                }
            }
        }
    }

    /// The new tokens resolve to what the code painted before they existed,
    /// and the old ones keep the file's value.
    #[test]
    fn builtins_render_as_before() {
        // The rest set the new tokens on purpose.
        for (id, text) in &BUILTIN[..4] {
            let theme = parse_theme(id, id, text, &mut Vec::new()).unwrap();
            let palette = builtin_palette(id);
            for (token, color) in &theme.colors {
                assert_eq!(palette.color(token), Some(*color), "{id} {token}");
            }
            for (token, size) in &theme.sizes {
                assert_eq!(palette.sizes.get(token), Some(*size), "{id} {token}");
            }
            for (token, fallback) in FALLBACKS {
                if let Fallback::Token(source) = fallback {
                    assert_eq!(palette.color(token), palette.color(source), "{id} {token}");
                    assert_eq!(
                        palette.sizes.get(token),
                        palette.sizes.get(source),
                        "{id} {token}"
                    );
                }
            }
            let sizes = palette.sizes;
            assert_eq!(sizes.radius_button, sizes.radius_control);
            assert_eq!(
                (
                    sizes.tabbar_height,
                    sizes.statusbar_height,
                    sizes.button_height
                ),
                (34., 24., 28.)
            );
            assert_eq!(
                (sizes.sidebar_row_height, sizes.sidebar_row_height_compact),
                (28., 24.)
            );
            assert_eq!(sizes.opacity_disabled, 50.);
            let shadows = if theme.is_light {
                (14., 8.)
            } else {
                (36., 22.)
            };
            assert_eq!(
                (sizes.shadow_modal_opacity, sizes.shadow_float_opacity),
                shadows
            );
            assert_eq!(
                (sizes.shadow_modal_offset_y, sizes.shadow_modal_blur),
                (8., 24.)
            );
            assert_eq!(
                (sizes.shadow_float_offset_y, sizes.shadow_float_blur),
                (2., 8.)
            );
            assert_eq!(rgba(palette.scrollbar_track), (0, 0, 0, 0));
            assert_eq!(rgba(palette.tabbar_background), (0, 0, 0, 0));
            assert_eq!(rgba(palette.statusbar_background), (0, 0, 0, 0));
            assert_eq!(rgba(palette.terminal_cursor), (0, 0, 0, 0));
            let component: Vec<&str> = FALLBACKS
                .iter()
                .filter(|(_, fallback)| matches!(fallback, Fallback::Component))
                .map(|(token, _)| *token)
                .collect();
            assert_eq!(palette.component_unset, component, "{id}");
            assert_eq!(palette.fonts.ui_family, None);
            assert_eq!(palette.fonts.mono_family, None);
        }
    }

    #[test]
    fn an_old_theme_file_gets_new_tokens_from_its_own_colours() {
        let library = library_with(&[(
            "old",
            r##"{"colors": {"accent": "#FF0000", "row.selected": "#00FF00"}, "sizes": {"radius.control": 3}}"##,
        )]);
        assert!(library.warnings.is_empty(), "{:?}", library.warnings);
        let old = library.build("old", Translucency::uniform(1.)).unwrap();
        assert_eq!(rgba(old.focus_ring), (255, 0, 0, 255));
        assert_eq!(rgba(old.tab_active_background), (0, 255, 0, 255));
        assert_eq!(old.sizes.radius_button, 3.);
        let glass = builtin_palette(DEFAULT_DARK);
        assert_eq!(old.text, glass.text);
        assert_eq!(old.tab_hover, glass.row_hover);
    }

    #[test]
    fn new_tokens_and_fonts_override_their_fallback() {
        let library = library_with(&[(
            "new",
            r##"{
                "$schema": "https://example.com/flint-theme.json",
                "colors": {"focus.ring": "transparent", "button.danger.background": "#FF0000"},
                "sizes": {"tabbar.height": 40, "shadow.modal.opacity": 0},
                "fonts": {"ui.family": " Inter ", "mono.family": "Menlo"}
            }"##,
        )]);
        assert!(library.warnings.is_empty(), "{:?}", library.warnings);
        let new = library.build("new", Translucency::uniform(1.)).unwrap();
        assert_eq!(rgba(new.focus_ring), (0, 0, 0, 0));
        assert_eq!(rgba(new.button_danger_background), (255, 0, 0, 255));
        assert!(!new.component_unset.contains(&"button.danger.background"));
        assert!(new.component_unset.contains(&"button.info.hover"));
        assert_eq!(new.sizes.tabbar_height, 40.);
        assert_eq!(new.sizes.shadow_modal_opacity, 0.);
        assert_eq!(new.fonts.ui_family.as_deref(), Some("Inter"));
        assert_eq!(new.fonts.mono_family.as_deref(), Some("Menlo"));
    }

    #[test]
    fn a_bad_new_token_is_only_a_warning() {
        let library = library_with(&[(
            "bad",
            r##"{
                "colors": {"focus.ring": "#12", "text": "#00FF00"},
                "sizes": {"tabbar.height": 999},
                "fonts": {"ui.family": 3, "mono.family": ""}
            }"##,
        )]);
        let keys: Vec<&str> = library.warnings.iter().map(|w| w.key.as_str()).collect();
        assert_eq!(
            keys,
            ["focus.ring", "tabbar.height", "ui.family", "mono.family"]
        );
        let bad = library.build("bad", Translucency::uniform(1.)).unwrap();
        assert_eq!(rgba(bad.text), (0, 255, 0, 255));
        assert_eq!(bad.focus_ring, bad.accent);
        assert_eq!(bad.sizes.tabbar_height, 34.);
        assert_eq!(bad.fonts.ui_family, None);
    }

    #[test]
    fn a_user_theme_inherits_what_it_does_not_set() {
        let library = library_with(&[
            (
                "mine",
                r##"{"name": "Mine", "appearance": "dark", "colors": {"accent": "#FF0000"}}"##,
            ),
            (
                "child",
                r##"{"base": "mine", "colors": {"text": "#00FF00"}, "sizes": {"radius.row": 0}}"##,
            ),
            ("lit", r##"{"appearance": "light", "base": "graphite"}"##),
        ]);
        assert!(library.warnings.is_empty(), "{:?}", library.warnings);
        let glass = library
            .build(DEFAULT_DARK, Translucency::uniform(1.))
            .unwrap();
        let mine = library.build("mine", Translucency::uniform(1.)).unwrap();
        assert_eq!(rgba(mine.accent), (255, 0, 0, 255));
        assert_eq!(mine.text, glass.text);

        let child = library.build("child", Translucency::uniform(1.)).unwrap();
        assert_eq!(rgba(child.accent), (255, 0, 0, 255));
        assert_eq!(rgba(child.text), (0, 255, 0, 255));
        assert_eq!(child.sizes.radius_row, 0.);
        assert_eq!(child.sizes.radius_control, glass.sizes.radius_control);

        let lit = library.build("lit", Translucency::uniform(1.)).unwrap();
        assert_eq!(lit.accent, builtin_palette("graphite").accent);
    }

    #[test]
    fn the_filled_button_follows_a_user_themes_accent() {
        let library = library_with(&[(
            "mine",
            r##"{"appearance": "dark", "colors": {"accent": "#FFD866"}}"##,
        )]);
        let palette = library.build("mine", Translucency::uniform(0.)).unwrap();
        let text = palette.button_primary_text;
        for fill in [
            palette.button_primary_background,
            palette.button_primary_hover,
            palette.button_primary_active,
        ] {
            assert!(crate::theme::contrast(fill, text) >= 4.5);
        }
        assert_eq!(palette.button_primary_background, palette.accent);
    }

    #[test]
    fn a_base_loop_or_missing_theme_falls_back_with_a_note() {
        let mut library = library_with(&[("a", r#"{"base": "b"}"#), ("b", r#"{"base": "a"}"#)]);
        assert!(library.build("a", Translucency::uniform(1.)).is_err());
        let (dark, light) = library.select("a", "nope", Translucency::uniform(1.));
        assert_eq!(dark.accent, builtin_palette(DEFAULT_DARK).accent);
        assert_eq!(light.accent, builtin_palette(DEFAULT_LIGHT).accent);
        assert_eq!(library.notes.len(), 2);
    }

    #[test]
    fn unknown_keys_and_bad_values_warn_but_keep_the_rest() {
        let library = library_with(&[(
            "odd",
            r##"{
                "name": "Odd", "script": "rm -rf /",
                "colors": {"accent": "#12345", "text": "#00FF00", "nope": "#000"},
                "sizes": {"border.width": -1, "radius.control": 3, "row.width": 4}
            }"##,
        )]);
        let keys: Vec<&str> = library.warnings.iter().map(|w| w.key.as_str()).collect();
        assert_eq!(keys.len(), 5, "{:?}", library.warnings);
        for key in ["script", "accent", "nope", "border.width", "row.width"] {
            assert!(keys.contains(&key), "{key} missing from {keys:?}");
        }
        let odd = library.build("odd", Translucency::uniform(1.)).unwrap();
        assert_eq!(rgba(odd.text), (0, 255, 0, 255));
        assert_eq!(odd.sizes.radius_control, 3.);
        assert_eq!(odd.accent, builtin_palette(DEFAULT_DARK).accent);
    }

    #[test]
    fn every_builtin_gives_a_preview() {
        let library = ThemeLibrary::default();
        let ids: Vec<&str> = library.previews.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, BUILTIN.map(|(id, _)| id));
    }

    #[test]
    fn a_preview_follows_the_theme_file() {
        let mut library = library_with(&[
            (
                "mine",
                r##"{"colors": {"sidebar.background": "#FF000080"}, "sizes": {"radius.row": 1}}"##,
            ),
            ("loop", r#"{"base": "loop"}"#),
        ]);
        library.build_previews();
        let mine = library.preview_or_default("mine", false).unwrap();
        assert_eq!(rgba(mine.sidebar), (255, 0, 0, 255));
        assert_eq!(mine.radius_row, 1.);
        let fallback = library.preview_or_default("loop", false).unwrap();
        assert_eq!(fallback.id, DEFAULT_DARK);
    }

    #[test]
    fn broken_json_is_a_warning_not_a_theme() {
        let library = library_with(&[("broken", "{ not json")]);
        assert_eq!(library.warnings.len(), 1);
        assert!(library.find("broken").is_none());
    }

    #[test]
    fn zero_border_width_hides_borders() {
        let library = library_with(&[("flat", r#"{"sizes": {"border.width": 0}}"#)]);
        let flat = library.build("flat", Translucency::uniform(1.)).unwrap();
        assert_eq!(flat.border.a, 0.);
        assert_eq!(flat.border_focused.a, 0.);
        assert_eq!(flat.border_float.a, 0.);
    }

    #[test]
    fn export_writes_a_theme_that_loads_back_identically() {
        let palette = builtin_palette("midnight");
        let json = theme_json("Midnight \"copy\"", false, &palette);
        let mut warnings = Vec::new();
        let theme = parse_theme("copy", "copy.json", &json, &mut warnings).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(theme.name, "Midnight \"copy\"");
        assert_eq!(
            theme.colors.len(),
            COLOR_TOKENS.len() - palette.component_unset.len()
        );
        assert_eq!(theme.sizes.len(), SIZE_TOKENS.len());
        assert_eq!(theme.fonts.len(), FONT_TOKENS.len());
        let mut library = ThemeLibrary::default();
        library.themes.push(theme);
        let back = library.build("copy", Translucency::uniform(1.)).unwrap();
        for token in COLOR_TOKENS
            .iter()
            .filter(|token| !palette.component_unset.contains(token))
        {
            assert_eq!(
                rgba(back.color(token).unwrap()),
                rgba(palette.color(token).unwrap()),
                "{token}"
            );
        }
    }

    #[test]
    fn a_shared_theme_is_the_same_theme_on_another_computer() {
        let library = library_with(&[(
            "mine",
            r##"{"name": "Mine: A/B", "appearance": "light", "base": "paper", "colors": {"accent": "#FF000080"}}"##,
        )]);
        for id in ["mine", "nord", DEFAULT_DARK] {
            let source = library.find(id).unwrap();
            let shared = CurrentTheme {
                id: id.to_string(),
                name: source.name.clone(),
                is_light: source.is_light,
                palette: library.build(id, Translucency::uniform(1.)).unwrap(),
            };
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(shared.file_name());
            std::fs::write(&path, shared.json(&shared.name)).unwrap();

            let mut other = ThemeLibrary::default();
            load_user_themes(dir.path(), &mut other.themes, &mut other.warnings);
            assert!(other.warnings.is_empty(), "{:?}", other.warnings);
            let theme = other.themes.last().unwrap();
            assert_eq!(
                (&theme.name, theme.is_light),
                (&source.name, source.is_light)
            );
            let back = other.build(&theme.id, Translucency::uniform(1.)).unwrap();
            for token in COLOR_TOKENS {
                assert_eq!(
                    back.color(token).map(rgba),
                    shared.palette.color(token).map(rgba),
                    "{id} {token}"
                );
            }
            for token in SIZE_TOKENS {
                assert_eq!(back.sizes.get(token), shared.palette.sizes.get(token));
            }
        }
    }

    #[test]
    fn export_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let first = write_new_theme(dir.path(), "x", "{}").unwrap();
        let second = write_new_theme(dir.path(), "x", "{}").unwrap();
        assert_ne!(first, second);
        assert!(second.ends_with("x-copy-2.json"));
    }

    #[test]
    fn oversized_and_clashing_user_files_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("big.json"), vec![b' '; 300 * 1024]).unwrap();
        std::fs::write(dir.path().join("glass-dark.json"), "{}").unwrap();
        std::fs::write(dir.path().join("ok.json"), r#"{"name": "Ok"}"#).unwrap();
        std::fs::write(dir.path().join("notes.txt"), "ignored").unwrap();
        let mut library = ThemeLibrary::default();
        load_user_themes(dir.path(), &mut library.themes, &mut library.warnings);
        assert_eq!(library.warnings.len(), 2, "{:?}", library.warnings);
        assert!(library.find("ok").is_some());
        assert!(library.find("big").is_none());
    }
}
