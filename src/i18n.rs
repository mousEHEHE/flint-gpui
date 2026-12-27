//! The language of the interface. The English text in the code is the key, and
//! `assets/<code>/*.json` hold the other languages. A test below fails for a text without one.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use anyhow::Context as _;
use gpui::AssetSource as _;
use serde::{Deserialize, Serialize};

use crate::assets::Assets;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    /// Follow the language of the computer.
    #[default]
    System,
    Russian,
    SimplifiedChinese,
    Spanish,
    Hindi,
    BrazilianPortuguese,
    Japanese,
    German,
    French,
    Korean,
    /// Also for a language that only a newer flint knows.
    #[serde(other)]
    English,
}

/// One text, or the forms that a language has after a number: 1 файл, 2 файла, 5 файлов.
#[derive(Deserialize)]
#[serde(untagged)]
enum Entry {
    Text(String),
    Forms(Vec<String>),
}

pub struct Translation {
    pub language: Language,
    /// The name of its folder in `assets` and of its files in `assets/whats-new`.
    pub code: &'static str,
    /// In the language itself.
    pub name: &'static str,
    /// What stands between the thousands of a number.
    thousands: &'static str,
    /// Which form of a text goes with a number.
    form_after: fn(u64) -> usize,
    entries: OnceLock<HashMap<String, Entry>>,
}

const FILES: [&str; 4] = ["common", "import", "settings", "work"];

const fn translation(
    language: Language,
    code: &'static str,
    name: &'static str,
    thousands: &'static str,
    form_after: fn(u64) -> usize,
) -> Translation {
    Translation {
        language,
        code,
        name,
        thousands,
        form_after,
        entries: OnceLock::new(),
    }
}

/// In the order of the language list in the settings.
#[rustfmt::skip]
pub static TRANSLATIONS: [Translation; 9] = [
    translation(Language::German, "de", "Deutsch", ".", |count| usize::from(count != 1)),
    translation(Language::Spanish, "es", "Español", ".", |count| usize::from(count != 1)),
    translation(Language::French, "fr", "Français", "\u{202f}", |count| usize::from(count > 1)),
    translation(Language::BrazilianPortuguese, "pt-BR", "Português (Brasil)", ".", |count| usize::from(count > 1)),
    translation(Language::Russian, "ru", "Русский", "\u{a0}", russian_form),
    translation(Language::Hindi, "hi", "हिन्दी", ",", |count| usize::from(count > 1)),
    translation(Language::SimplifiedChinese, "zh-Hans", "中文（简体）", ",", |_| 0),
    translation(Language::Japanese, "ja", "日本語", ",", |_| 0),
    translation(Language::Korean, "ko", "한국어", ",", |_| 0),
];

fn russian_form(count: u64) -> usize {
    match (count % 10, count % 100) {
        (1, rest) if rest != 11 => 0,
        (2..=4, rest) if !(12..=14).contains(&rest) => 1,
        _ => 2,
    }
}

impl Translation {
    fn entries(&self) -> &HashMap<String, Entry> {
        self.entries.get_or_init(|| {
            let files = FILES.iter().filter_map(|name| {
                self.read(name)
                    .inspect_err(|e| tracing::error!(?e, code = self.code, name, "no translation"))
                    .ok()
            });
            files.flatten().collect()
        })
    }

    fn read(&self, name: &str) -> anyhow::Result<HashMap<String, Entry>> {
        let file = Assets.load(&format!("{}/{name}.json", self.code))?;
        Ok(serde_json::from_slice(&file.context("not in the app")?)?)
    }

    pub fn text(&self, text: &str) -> Option<&str> {
        match self.entries().get(text)? {
            Entry::Text(text) => Some(text),
            Entry::Forms(forms) => forms.last().map(String::as_str),
        }
    }

    fn plural(&self, count: u64, many: &str) -> Option<&str> {
        match self.entries().get(many)? {
            Entry::Text(text) => Some(text),
            Entry::Forms(forms) => forms.get((self.form_after)(count)).map(String::as_str),
        }
    }
}

/// The language for a locale name such as `pt_BR` or `zh-Hans-CN`.
fn language_of_locale(name: &str) -> Language {
    let mut parts = name.split(['-', '_', '.']);
    let language = parts.next().unwrap_or_default();
    match language {
        // Traditional Chinese has no translation.
        "zh" => match parts.find(|part| matches!(*part, "Hans" | "Hant" | "TW" | "HK" | "MO")) {
            None | Some("Hans") => Language::SimplifiedChinese,
            Some(_) => Language::English,
        },
        _ => TRANSLATIONS
            .iter()
            .find(|translation| translation.code.split('-').next() == Some(language))
            .map_or(Language::English, |translation| translation.language),
    }
}

/// An index in `TRANSLATIONS`; English is out of its bounds.
static ACTIVE: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Until this is called the interface is English.
pub fn set(language: Language) {
    let language = match language {
        Language::System => {
            sys_locale::get_locale().map_or(Language::English, |name| language_of_locale(&name))
        }
        chosen => chosen,
    };
    let index = TRANSLATIONS
        .iter()
        .position(|translation| translation.language == language);
    ACTIVE.store(index.unwrap_or(usize::MAX), Ordering::Relaxed);
}

fn active() -> Option<&'static Translation> {
    TRANSLATIONS.get(ACTIVE.load(Ordering::Relaxed))
}

/// The code of the language in use, `en` for English.
pub fn code() -> &'static str {
    active().map_or("en", |translation| translation.code)
}

/// `12,345` the way the language writes it.
pub fn group_thousands(number: usize) -> String {
    let mark = active().map_or(",", |translation| translation.thousands);
    match number {
        0..1_000 => number.to_string(),
        _ => format!("{}{mark}{:03}", number / 1_000, number % 1_000),
    }
}

/// `text` in the language of the interface. Give it a literal, or a name for a `key!`.
pub fn tr(text: &'static str) -> &'static str {
    tr_known(text).unwrap_or(text)
}

/// For a word that needs another translation in this place: `context` tells the places apart.
/// The key in the file is `text|context`.
pub fn tr_in(context: &'static str, text: &'static str) -> &'static str {
    tr_known(&format!("{text}|{context}")).unwrap_or(text)
}

/// The translation of a text that was put together elsewhere, such as an error of the core.
pub fn tr_known(text: &str) -> Option<&'static str> {
    active()?.text(text)
}

/// `one` for a single thing and `many` otherwise. The key in the file is `many`.
pub fn plural(count: u64, one: &'static str, many: &'static str) -> &'static str {
    let translated = active().and_then(|translation| translation.plural(count, many));
    translated.unwrap_or(if count == 1 { one } else { many })
}

/// Puts the values in place of `{name}`. A value that itself holds `{name}` stays as it is.
pub fn fill(text: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut filled = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, name, after)) = next_name(rest) {
        filled.push_str(before);
        match values.iter().find(|(known, _)| *known == name) {
            Some((_, value)) => filled.push_str(&value.to_string()),
            None => filled.push_str(&format!("{{{name}}}")),
        }
        rest = after;
    }
    filled + rest
}

pub(crate) fn next_name(text: &str) -> Option<(&str, &str, &str)> {
    let (before, rest) = text.split_once('{')?;
    let (name, after) = rest.split_once('}')?;
    Some((before, name, after))
}

/// `trf!("Connected to {host}", host = name)`: a translated text with values in it.
#[macro_export]
macro_rules! trf {
    ($text:expr, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::i18n::fill(
            $crate::i18n::tr($text),
            &[$((stringify!($name), &$value as &dyn std::fmt::Display)),+],
        )
    };
}

/// `trn!(files, "{count} file", "{count} files")`: the form that goes with a number.
/// `{count}` is the number, and more values may follow.
#[macro_export]
macro_rules! trn {
    ($count:expr, $one:expr, $many:expr $(, $name:ident = $value:expr)* $(,)?) => {{
        let count = $count as u64;
        $crate::i18n::fill(
            $crate::i18n::plural(count, $one, $many),
            &[("count", &count as &dyn std::fmt::Display) $(, (stringify!($name), &$value as &dyn std::fmt::Display))*],
        )
    }};
}

/// Marks a text that reaches `tr` later through a name, so that the test finds it.
#[macro_export]
macro_rules! key {
    ($text:literal) => {
        $text
    };
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::{BTreeSet, HashMap};
    use std::path::Path;

    use super::*;

    /// The string literal at the start of `code`, as the compiler reads it.
    fn literal(code: &str) -> Option<(String, &str)> {
        let mut rest = code.trim_start().strip_prefix('"')?;
        let mut text = String::new();
        loop {
            let plain = rest.find(['"', '\\'])?;
            text.push_str(&rest[..plain]);
            let mark = &rest[plain..];
            if let Some(after) = mark.strip_prefix('"') {
                return Some((text, after));
            }
            let escaped = mark[1..].chars().next()?;
            rest = &mark[1 + escaped.len_utf8()..];
            match escaped {
                'n' => text.push('\n'),
                '\n' => rest = rest.trim_start(),
                'u' => {
                    let (digits, after) = rest.strip_prefix('{')?.split_once('}')?;
                    text.push(char::from_u32(u32::from_str_radix(digits, 16).ok()?)?);
                    rest = after;
                }
                other => text.push(other),
            }
        }
    }

    /// The code without its tests and comments.
    pub(crate) fn shown_code(path: &Path) -> String {
        let code = std::fs::read_to_string(path).unwrap();
        let code = code.split("\n#[cfg(test)]\nmod ").next().unwrap();
        let lines = code
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"));
        lines.collect::<Vec<_>>().join("\n")
    }

    pub(crate) fn rust_files(folder: &Path, files: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => rust_files(&path, files),
                false if path.extension().is_some_and(|end| end == "rs") => files.push(path),
                false => {}
            }
        }
    }

    fn after_calls<'a>(code: &'a str, call: &'a str) -> impl Iterator<Item = &'a str> {
        code.match_indices(call).filter_map(move |(at, _)| {
            let is_name = code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
            (!is_name).then(|| &code[at + call.len()..])
        })
    }

    fn keys_in(code: &str, keys: &mut BTreeSet<String>) {
        for call in ["tr(", "trf!(", "key!("] {
            keys.extend(after_calls(code, call).filter_map(|rest| Some(literal(rest)?.0)));
        }
        keys.extend(after_calls(code, "tr_in(").filter_map(|rest| {
            let (context, rest) = literal(rest)?;
            let (text, _) = literal(rest.trim_start().strip_prefix(',')?)?;
            Some(format!("{text}|{context}"))
        }));
        keys.extend(after_calls(code, "trn!(").filter_map(|rest| {
            let (_, rest) = literal(&rest[rest.find('"')?..])?;
            Some(literal(rest.trim_start().strip_prefix(',')?)?.0)
        }));
    }

    fn keys_in_code() -> BTreeSet<String> {
        let mut files = Vec::new();
        rust_files(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let mut keys = BTreeSet::new();
        for path in files.iter().filter(|path| !path.ends_with("i18n.rs")) {
            keys_in(&shown_code(path), &mut keys);
        }
        keys
    }

    fn names(text: &str) -> BTreeSet<&str> {
        let (mut names, mut rest) = (BTreeSet::new(), text);
        while let Some((_, name, after)) = next_name(rest) {
            names.insert(name);
            rest = after;
        }
        names
    }

    fn forms(entry: &Entry) -> &[String] {
        match entry {
            Entry::Text(text) => std::slice::from_ref(text),
            Entry::Forms(forms) => forms,
        }
    }

    #[test]
    fn every_text_has_a_translation_and_every_translation_a_text() {
        let used = keys_in_code();
        for translation in &TRANSLATIONS {
            let known: BTreeSet<String> = translation.entries().keys().cloned().collect();
            let missing: Vec<_> = used.difference(&known).collect();
            // `settings::search` checks the extra search words.
            let unused: Vec<_> = known
                .difference(&used)
                .filter(|key| !key.ends_with("|search"))
                .collect();
            let code = translation.code;
            assert!(missing.is_empty(), "not in assets/{code}: {missing:#?}");
            assert!(
                unused.is_empty(),
                "in assets/{code} but not in the code: {unused:#?}"
            );
        }
    }

    #[test]
    fn the_files_are_read_and_share_no_key() {
        for translation in &TRANSLATIONS {
            let files = FILES.map(|name| translation.read(name).unwrap());
            assert_eq!(
                files.iter().map(HashMap::len).sum::<usize>(),
                translation.entries().len(),
                "{}",
                translation.code
            );
        }
    }

    #[test]
    fn a_translation_takes_the_same_values() {
        for translation in &TRANSLATIONS {
            for (key, entry) in translation.entries() {
                for text in forms(entry) {
                    assert_eq!(names(text), names(key), "{}: {key}", translation.code);
                    // A part of a line that keeps its space before the dot.
                    assert_eq!(text.starts_with(" ·"), key.starts_with(" ·"), "{text}");
                }
            }
        }
    }

    #[test]
    fn a_text_with_a_number_has_every_form_of_its_language() {
        let russian = TRANSLATIONS.iter().find(|t| t.code == "ru").unwrap();
        for translation in &TRANSLATIONS {
            let count = (0..200).map(translation.form_after).max().unwrap() + 1;
            for (key, entry) in translation.entries() {
                let is_plural = matches!(russian.entries().get(key), Some(Entry::Forms(_)));
                let expected = if is_plural { count } else { 1 };
                assert_eq!(forms(entry).len(), expected, "{}: {key}", translation.code);
            }
        }
    }

    #[test]
    fn each_language_picks_the_form_after_a_number() {
        let forms_in = |code: &str| {
            let translation = TRANSLATIONS.iter().find(|t| t.code == code).unwrap();
            [0, 1, 2, 4, 5, 11, 12, 14, 21, 22, 25, 101, 111].map(translation.form_after)
        };
        assert_eq!(forms_in("ru"), [2, 0, 1, 1, 2, 2, 2, 2, 0, 1, 2, 0, 2]);
        for code in ["de", "es"] {
            assert_eq!(forms_in(code), [1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
        }
        for code in ["fr", "pt-BR", "hi"] {
            assert_eq!(forms_in(code), [0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
        }
        for code in ["zh-Hans", "ja", "ko"] {
            assert_eq!(forms_in(code), [0; 13]);
        }
    }

    #[test]
    fn values_are_put_in_once() {
        assert_eq!(
            fill("{a} and {b}", &[("a", &"{b}"), ("b", &2)]),
            "{b} and 2"
        );
        assert_eq!(fill("a { b", &[("a", &1)]), "a { b");
        assert_eq!(crate::trn!(1, "{count} file", "{count} files"), "1 file");
        assert_eq!(
            crate::trn!(3, "{count} file in {to}", "{count} files in {to}", to = "x"),
            "3 files in x"
        );
    }

    #[test]
    fn the_locale_of_the_computer_picks_the_language() {
        use Language::*;
        for (locale, language) in [
            ("ru", Russian),
            ("ru_KZ", Russian),
            ("en-RU", English),
            ("rug", English),
            ("de-AT", German),
            ("fr_CA.UTF-8", French),
            ("es-419", Spanish),
            ("pt-PT", BrazilianPortuguese),
            ("hi-IN", Hindi),
            ("ja-JP", Japanese),
            ("ko-KR", Korean),
            ("zh", SimplifiedChinese),
            ("zh-CN", SimplifiedChinese),
            ("zh_SG", SimplifiedChinese),
            ("zh-Hans-HK", SimplifiedChinese),
            ("zh-Hant-TW", English),
            ("zh-TW", English),
            ("zh_HK", English),
            ("ar-EG", English),
            ("", English),
        ] {
            assert_eq!(language_of_locale(locale), language, "{locale}");
        }
    }

    #[test]
    fn a_saved_language_is_read_and_an_unknown_one_is_english() {
        let read = |text: &str| serde_json::from_str::<Language>(text).unwrap();
        assert_eq!(read(r#""system""#), Language::System);
        assert_eq!(read(r#""russian""#), Language::Russian);
        assert_eq!(read(r#""english""#), Language::English);
        assert_eq!(read(r#""klingon""#), Language::English);
        for translation in &TRANSLATIONS {
            let saved = serde_json::to_string(&translation.language).unwrap();
            assert_eq!(read(&saved), translation.language);
        }
    }

    #[test]
    fn keys_are_found_in_code() {
        let code = r#"tr("One"); trf!(
            "Two {x}\n", x = 1); xtr("no"); trn!(n, "{count} a", "{count} b"); key!("Long \
              line"); tr_in("verb", "Open"); tr("a\u{201C}b"); tr(NAME)"#;
        let mut keys = BTreeSet::new();
        keys_in(code, &mut keys);
        let expected = [
            "Long line",
            "One",
            "Open|verb",
            "Two {x}\n",
            "a\u{201C}b",
            "{count} b",
        ];
        assert_eq!(
            keys.iter().map(String::as_str).collect::<Vec<_>>(),
            expected
        );
    }
}
