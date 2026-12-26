//! Release notes: text that reads well as it is, because 0.2.8 and older show it raw.
//! A `- ` line is an item, a line right before an item is a heading, others are paragraphs.
//!
//! There are no links and no images: the release signature does not cover the notes,
//! so they must never become something to click.

use std::ops::Range;

use gpui::AssetSource as _;

use crate::assets::Assets;
use crate::version::{self, Version};

const MAX_TITLE_CHARS: usize = 48;

/// A text without its backticks, and where the code between them is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Text {
    pub plain: String,
    pub code: Vec<Range<usize>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Item { title: Option<Text>, text: Text },
    Paragraph(Text),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Section {
    pub heading: Option<String>,
    pub blocks: Vec<Block>,
}

/// The notes of one version.
#[derive(Debug, PartialEq)]
pub struct VersionNotes {
    pub version: String,
    pub sections: Vec<Section>,
}

pub fn parse(notes: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let lines = notes.lines().map(str::trim);
    let mut lines = lines.filter(|line| !matches!(*line, "" | "-")).peekable();
    while let Some(line) = lines.next() {
        let item = line.strip_prefix("- ");
        if item.is_none() && lines.peek().is_some_and(|next| next.starts_with("- ")) {
            sections.push(Section {
                heading: Some(line.into()),
                blocks: Vec::new(),
            });
            continue;
        }
        // A paragraph after a list is not part of what the list's heading names.
        let is_apart = |last: &Section| item.is_none() && last.heading.is_some();
        if sections.last().is_none_or(is_apart) {
            sections.push(Section::default());
        }
        if let Some(section) = sections.last_mut() {
            let block = item.map_or_else(|| Block::Paragraph(parse_code(line)), parse_item);
            section.blocks.push(block);
        }
    }
    sections
}

fn parse_item(item: &str) -> Block {
    let titled = item
        .split_once(": ")
        .filter(|(title, _)| (1..=MAX_TITLE_CHARS).contains(&title.chars().count()));
    match titled {
        Some((title, text)) => Block::Item {
            title: Some(parse_code(title)),
            text: parse_code(text),
        },
        None => Block::Item {
            title: None,
            text: parse_code(item),
        },
    }
}

fn parse_code(text: &str) -> Text {
    let mut parsed = Text::default();
    let mut rest = text;
    while let Some((before, code, after)) = next_code(rest) {
        parsed.plain.push_str(before);
        let start = parsed.plain.len();
        parsed.plain.push_str(code);
        parsed.code.push(start..parsed.plain.len());
        rest = after;
    }
    parsed.plain.push_str(rest);
    parsed
}

fn next_code(text: &str) -> Option<(&str, &str, &str)> {
    let (before, rest) = text.split_once('`')?;
    let (code, after) = rest.split_once('`')?;
    Some((before, code, after))
}

/// The notes in the app for the versions after `since`, newest first. Without `since`
/// those of this version only. A version that the language does not have is in English.
pub fn whats_new(since: Option<&str>) -> Vec<VersionNotes> {
    let english = file("en").unwrap_or_default();
    let translated = file(crate::i18n::code()).unwrap_or_default();
    let mut notes = notes_between(&english, since, version::CURRENT);
    for shown in &mut notes {
        let same = versions_in(&translated).find(|(version, _)| *version == shown.version);
        if let Some((_, text)) = same {
            shown.sections = parse(text);
        }
    }
    notes
}

/// `None` for a language without release notes.
fn file(code: &str) -> Option<String> {
    let file = Assets.load(&format!("whats-new/{code}.txt")).ok()??;
    String::from_utf8(file.into_owned()).ok()
}

fn notes_between(file: &str, since: Option<&str>, current: &str) -> Vec<VersionNotes> {
    let since = since.and_then(Version::parse);
    let current = Version::parse(current);
    let is_wanted = |version: &str| {
        let version = Version::parse(version);
        match since {
            Some(since) => version > Some(since) && version <= current,
            None => version == current,
        }
    };
    versions_in(file)
        .filter(|(version, _)| is_wanted(version))
        .map(|(version, notes)| VersionNotes {
            version: version.into(),
            sections: parse(notes),
        })
        .collect()
}

/// Each `# X.Y.Z` of a file with the notes under it.
fn versions_in(file: &str) -> impl Iterator<Item = (&str, &str)> {
    let entries = file.trim_start_matches("# ").split("\n# ");
    entries.filter_map(|entry| {
        let (version, notes) = entry.split_once('\n')?;
        Some((version.trim(), notes))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Text {
        Text {
            plain: text.into(),
            code: Vec::new(),
        }
    }

    fn item(title: Option<&str>, text: &str) -> Block {
        Block::Item {
            title: title.map(plain),
            text: plain(text),
        }
    }

    #[test]
    fn headings_items_and_paragraphs_are_told_apart() {
        let notes = "Hello.\n\nServer\n\n- Docker: status, logs: all\n- Faster\n-\nFixed\n- A\n\nThanks.\nBye.";
        let section = |heading: Option<&str>, blocks| Section {
            heading: heading.map(Into::into),
            blocks,
        };
        assert_eq!(
            parse(notes),
            [
                section(None, vec![Block::Paragraph(plain("Hello."))]),
                section(
                    Some("Server"),
                    vec![
                        item(Some("Docker"), "status, logs: all"),
                        item(None, "Faster")
                    ]
                ),
                section(Some("Fixed"), vec![item(None, "A")]),
                section(
                    None,
                    vec![
                        Block::Paragraph(plain("Thanks.")),
                        Block::Paragraph(plain("Bye."))
                    ]
                ),
            ]
        );
        assert_eq!(parse(&notes.replace('\n', "\r\n")), parse(notes));
    }

    #[test]
    fn items_need_no_heading_and_old_notes_are_one_paragraph() {
        assert_eq!(parse("- A\n- B")[0].blocks.len(), 2);
        let old = "lock screen fixes, Cmd+Q, no terminal redraw when hidden";
        assert_eq!(parse(old)[0].blocks, [Block::Paragraph(plain(old))]);
        assert!(parse("").is_empty() && parse(" \n\n").is_empty());
    }

    #[test]
    fn a_long_start_is_not_a_title() {
        let title = "й".repeat(MAX_TITLE_CHARS);
        assert_eq!(parse_item(&format!("{title}: x")), item(Some(&title), "x"));
        let long = format!("{title}й: x");
        assert_eq!(parse_item(&long), item(None, &long));
        assert_eq!(parse_item(": x"), item(None, ": x"));
    }

    #[test]
    fn code_is_what_stands_between_two_backticks() {
        let text = parse_code("ключ `flint mcp` and `ls` or ` alone");
        assert_eq!(text.plain, "ключ flint mcp and ls or ` alone");
        let code: Vec<_> = text.code.iter().map(|at| &text.plain[at.clone()]).collect();
        assert_eq!(code, ["flint mcp", "ls"]);
    }

    #[test]
    fn versions_after_the_last_seen_one_are_new() {
        let file = "# 0.10.0\n- C\n# 0.9.0\r\n- B\n\n# 0.8.0\n- A\n";
        let versions = |since, current| -> Vec<_> {
            let notes = notes_between(file, since, current);
            notes.into_iter().map(|notes| notes.version).collect()
        };
        assert_eq!(versions(Some("0.8.0"), "0.10.0"), ["0.10.0", "0.9.0"]);
        assert_eq!(versions(Some("0.8.0"), "0.9.0"), ["0.9.0"]);
        assert_eq!(versions(None, "0.9.0"), ["0.9.0"]);
        assert!(versions(Some("0.10.0"), "0.9.0").is_empty());
    }

    #[test]
    fn every_language_has_the_same_notes_and_english_one_for_this_version() {
        let outline = |code| -> Vec<_> {
            versions_in(&file(code).unwrap_or_default())
                .map(|(version, notes)| {
                    let items = parse(notes).iter().map(|part| part.blocks.len()).collect();
                    (version.to_string(), items)
                })
                .collect::<Vec<(_, Vec<_>)>>()
        };
        let english = outline("en");
        assert_eq!(english, outline("ru"));
        for translation in &crate::i18n::TRANSLATIONS {
            for version in outline(translation.code) {
                assert!(
                    english.contains(&version),
                    "{}: {version:?}",
                    translation.code
                );
            }
        }
        let versions: Vec<_> = english.iter().map(|(v, _)| Version::parse(v)).collect();
        assert!(versions.iter().all(Option::is_some), "{english:?}");
        assert!(versions.is_sorted_by(|a, b| a > b), "newest first");
        assert!(
            english
                .iter()
                .any(|(version, _)| *version == version::CURRENT),
            "write what is new in {} in assets/whats-new",
            version::CURRENT
        );
    }
}
