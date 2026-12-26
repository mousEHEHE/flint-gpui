//! What a version brings at a glance: a headline, a few items and a picture, in every
//! language it has a text for. The one of this version comes with the app, the one of an offered build
//! from the server (`update::announcement`, which checks its signature first).

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

use anyhow::{ensure, Context as _, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use gpui::{AssetSource as _, Image, ImageFormat};
use serde::Deserialize;

use crate::assets::Assets;
use crate::release_notes::{self, Section};
use crate::update::plain_text;
use crate::version;

const MAX_ITEMS: usize = 5;
const MAX_PICTURE_BYTES: usize = 512 * 1024;
const MAX_PICTURE_SIDE: u32 = 2048;

#[derive(Clone)]
pub struct Announcement {
    pub version: String,
    english: Highlight,
    /// By the code of the language, such as `pt-BR`.
    others: HashMap<String, Highlight>,
}

#[derive(Clone)]
pub struct Highlight {
    pub title: String,
    pub text: String,
    pub items: Vec<String>,
    /// The full list. Empty in the app's own highlight: `release_notes` has it.
    pub notes: Vec<Section>,
    dark: Option<Arc<Image>>,
    light: Option<Arc<Image>>,
}

#[derive(Deserialize)]
struct Body {
    version: String,
    languages: HashMap<String, Part>,
}

/// `highlight.json` has no notes and no pictures; `sign_release announce` adds them.
#[derive(Deserialize)]
struct Part {
    title: String,
    text: String,
    items: Vec<String>,
    #[serde(default)]
    notes: String,
    dark: Option<String>,
    light: Option<String>,
}

impl Announcement {
    /// In the language of the interface, or in English when it has no text.
    pub fn highlight(&self) -> &Highlight {
        self.highlight_in(crate::i18n::code())
    }

    fn highlight_in(&self, code: &str) -> &Highlight {
        self.others.get(code).unwrap_or(&self.english)
    }

    /// A language without its own pictures shows the English ones.
    fn share_pictures(&mut self) {
        for highlight in self.others.values_mut() {
            if highlight.dark.is_none() && highlight.light.is_none() {
                highlight.dark = self.english.dark.clone();
                highlight.light = self.english.light.clone();
            }
        }
    }
}

impl Highlight {
    /// The one that goes with the active theme.
    pub fn picture(&self) -> Option<&Arc<Image>> {
        match crate::theme::is_light() {
            true => self.light.as_ref(),
            false => self.dark.as_ref(),
        }
    }
}

pub fn parse(body: &str) -> Result<Announcement> {
    let body: Body = serde_json::from_str(body)?;
    let mut others = HashMap::new();
    for (code, part) in body.languages {
        let highlight = part.check().with_context(|| code.clone())?;
        others.insert(code, highlight);
    }
    let mut announcement = Announcement {
        version: body.version,
        english: others.remove("en").context("no English text")?,
        others,
    };
    announcement.share_pictures();
    Ok(announcement)
}

impl Part {
    fn check(self) -> Result<Highlight> {
        let title = one_line(&self.title);
        ensure!(!title.is_empty(), "no headline");
        ensure!(self.items.len() <= MAX_ITEMS, "too many items");
        let picture = |text: Option<String>| {
            text.map(|text| check_picture(STANDARD.decode(text)?))
                .transpose()
        };
        Ok(Highlight {
            title,
            text: one_line(&self.text),
            items: self.items.iter().map(|item| one_line(item)).collect(),
            notes: release_notes::parse(&plain_text(&self.notes)),
            dark: picture(self.dark)?,
            light: picture(self.light)?,
        })
    }
}

fn one_line(text: &str) -> String {
    plain_text(text).replace(['\n', '\t'], " ")
}

fn check_picture(bytes: Vec<u8>) -> Result<Arc<Image>> {
    ensure!(bytes.len() <= MAX_PICTURE_BYTES, "a picture is too large");
    let reader = image::ImageReader::with_format(Cursor::new(&bytes), image::ImageFormat::Png);
    let (width, height) = reader.into_dimensions()?;
    ensure!(
        width.max(height) <= MAX_PICTURE_SIDE,
        "a picture has too many pixels"
    );
    image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)?;
    Ok(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
}

/// The highlight in the app, when it is about this version.
pub fn built_in() -> Option<Announcement> {
    read_built_in()
        .inspect_err(|e| tracing::warn!(?e, "the built-in highlight is broken"))
        .ok()
        .flatten()
        .filter(|announcement| announcement.version == version::CURRENT)
}

fn read_built_in() -> Result<Option<Announcement>> {
    let Some(json) = asset("highlight.json") else {
        return Ok(None);
    };
    let mut announcement = parse(std::str::from_utf8(&json)?)?;
    let english = ("en", &mut announcement.english);
    let others = announcement.others.iter_mut();
    let others = others.map(|(code, highlight)| (code.as_str(), highlight));
    for (language, highlight) in others.chain([english]) {
        let picture = |mode: &str| {
            asset(&format!("highlight-{language}-{mode}.png"))
                .map(check_picture)
                .transpose()
        };
        highlight.dark = picture("dark")?;
        highlight.light = picture("light")?;
    }
    announcement.share_pictures();
    Ok(Some(announcement))
}

/// `None` for a file that is not there.
fn asset(name: &str) -> Option<Vec<u8>> {
    let file = Assets.load(&format!("whats-new/{name}")).ok().flatten()?;
    Some(file.into_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::version::Version;

    fn picture(width: u32, height: u32, format: image::ImageFormat) -> String {
        let mut bytes = Vec::new();
        image::DynamicImage::new_rgb8(width, height)
            .write_to(&mut Cursor::new(&mut bytes), format)
            .unwrap();
        STANDARD.encode(bytes)
    }

    fn body() -> Value {
        let part = json!({"title": "Docker", "text": "Status and logs.", "items": ["Grid"]});
        json!({"version": "0.3.0", "languages": {"en": part, "ru": part}})
    }

    fn with(name: &str, value: Value) -> Result<Announcement> {
        let mut body = body();
        body["languages"]["ru"][name] = value;
        parse(&body.to_string())
    }

    #[test]
    fn notes_and_pictures_may_be_missing() {
        let bare = parse(&body().to_string()).unwrap();
        assert_eq!(bare.version, "0.3.0");
        assert_eq!(bare.english.title, "Docker");
        assert!(bare.english.notes.is_empty());
        assert!(bare.english.dark.is_none() && bare.english.light.is_none());

        let png = picture(592, 744, image::ImageFormat::Png);
        let half = with("dark", png.into()).unwrap();
        assert!(half.others["ru"].dark.is_some() && half.others["ru"].light.is_none());
        assert_eq!(
            with("notes", "- A\n- B".into()).unwrap().others["ru"]
                .notes
                .len(),
            1
        );
        assert!(with("items", json!([])).unwrap().others["ru"]
            .items
            .is_empty());
    }

    #[test]
    fn a_language_without_a_text_or_pictures_takes_the_english_ones() {
        let mut body = body();
        let png = picture(2, 2, image::ImageFormat::Png);
        body["languages"]["en"]["dark"] = png.clone().into();
        body["languages"]["ru"]["title"] = "Докер".into();
        let read = parse(&body.to_string()).unwrap();
        assert_eq!(read.highlight_in("ru").title, "Докер");
        assert!(read.highlight_in("ru").dark.is_some());
        assert_eq!(read.highlight_in("ja").title, "Docker");

        body["languages"]["ru"]["light"] = png.into();
        let read = parse(&body.to_string()).unwrap();
        assert!(read.highlight_in("ru").dark.is_none());
    }

    #[test]
    fn texts_are_cleaned_like_notes() {
        let cleaned = with("title", " Do\u{202e}ck\u{7}er\nand\tmore ".into()).unwrap();
        assert_eq!(cleaned.others["ru"].title, "Docker and more");
        let cleaned = with("items", json!(["Gr\u{200b}id\nnow"])).unwrap();
        assert_eq!(cleaned.others["ru"].items, ["Grid now"]);
    }

    #[test]
    fn a_broken_body_is_refused() {
        assert!(parse("").is_err() && parse("{}").is_err());
        let mut one_language = body();
        one_language["languages"]
            .as_object_mut()
            .unwrap()
            .remove("en");
        assert!(parse(&one_language.to_string()).is_err());
        assert!(with("title", "\u{200b} ".into()).is_err());
        assert!(with("title", 1.into()).is_err());
        assert!(with("items", vec!["x"; 5].into()).is_ok());
        assert!(with("items", vec!["x"; 6].into()).is_err());
    }

    #[test]
    fn only_a_png_of_a_sane_size_is_a_picture() {
        use image::ImageFormat::{Gif, Jpeg, Png};
        let is_taken = |picture: String| with("light", picture.into()).is_ok();
        assert!(is_taken(picture(MAX_PICTURE_SIDE, 1, Png)));
        assert!(!is_taken(picture(MAX_PICTURE_SIDE + 1, 1, Png)));
        assert!(!is_taken(picture(1, MAX_PICTURE_SIDE + 1, Png)));
        assert!(!is_taken(picture(2, 2, Jpeg)));
        assert!(!is_taken(picture(2, 2, Gif)));
        assert!(!is_taken("not base64!".into()));
        assert!(!is_taken(String::new()));

        let png = STANDARD.decode(picture(64, 64, Png)).unwrap();
        // The size at the start is right, the pixels are cut off.
        assert!(check_picture(png[..png.len() / 2].to_vec()).is_err());
        let mut padded = png;
        padded.resize(MAX_PICTURE_BYTES, 0);
        assert!(check_picture(padded.clone()).is_ok());
        padded.push(0);
        assert!(check_picture(padded).is_err());
    }

    #[test]
    fn the_built_in_highlight_is_for_this_version_or_the_next() {
        let Some(built_in) = read_built_in().unwrap() else {
            return;
        };
        let version = Version::parse(&built_in.version).expect("a version");
        assert!(
            Some(version) >= Version::parse(version::CURRENT),
            "write the highlight of {} in assets/whats-new or delete the old one",
            version::CURRENT
        );
        assert!(built_in.others.contains_key("ru"));
        for (code, highlight) in &built_in.others {
            let is_known = crate::i18n::TRANSLATIONS.iter().any(|t| t.code == code);
            assert!(is_known, "{code} is not a language of flint");
            assert_eq!(highlight.items.len(), built_in.english.items.len());
            assert!(!highlight.text.is_empty(), "{code}");
            assert!(highlight.items.iter().all(|item| !item.is_empty()));
        }
        // An older highlight must not show up in this version's window.
        assert_eq!(
            super::built_in().is_some(),
            built_in.version == version::CURRENT
        );
    }
}
