//! The bytes of a file as the text the built-in editor shows, and back.
//! Everything the editor does not show (a byte order mark, CRLF line ends)
//! is remembered here, so that saving changes only what the user typed.

use std::io::Write as _;
use std::path::Path;
use std::time::SystemTime;

use crate::i18n::tr;
use crate::trf;
use crate::ui::file_preview::MAX_LINE_CHARS;

pub const EDIT_MAX_BYTES: u64 = 2 * 1024 * 1024;

const BOM: &str = "\u{FEFF}";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    /// Every line. Shown as LF and written back as CRLF.
    Crlf,
    /// Several kinds, or a lone CR. The file is only shown: the editor cannot
    /// show which line ends how.
    Mixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileFormat {
    pub has_bom: bool,
    pub ending: LineEnding,
}

#[derive(Debug, PartialEq, Eq)]
pub struct FileText {
    pub text: String,
    pub format: FileFormat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotEditable {
    Binary,
    NotUtf8,
    TooLarge,
    LongLine,
}

impl NotEditable {
    pub fn message(self, name: &str) -> String {
        let reason = match self {
            Self::Binary => trf!("{name} is not a text file.", name = name),
            Self::NotUtf8 => trf!("{name} is not UTF-8 text.", name = name),
            Self::TooLarge => trf!("{name} is larger than 2 MB.", name = name),
            Self::LongLine => trf!(
                "{name} has a line longer than {count} characters.",
                name = name,
                count = MAX_LINE_CHARS
            ),
        };
        let hint = tr("Use \u{201C}Open\u{201D} to edit it in an app on this computer.");
        format!("{reason} {hint}")
    }
}

pub fn decode(bytes: &[u8]) -> Result<FileText, NotEditable> {
    if bytes.len() as u64 > EDIT_MAX_BYTES {
        return Err(NotEditable::TooLarge);
    }
    if bytes.contains(&0) {
        return Err(NotEditable::Binary);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| NotEditable::NotUtf8)?;
    let (has_bom, text) = match text.strip_prefix(BOM) {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    if text
        .split('\n')
        .any(|line| line.chars().count() > MAX_LINE_CHARS)
    {
        return Err(NotEditable::LongLine);
    }
    let ending = line_ending(text);
    let text = match ending {
        LineEnding::Crlf => text.replace("\r\n", "\n"),
        LineEnding::Lf | LineEnding::Mixed => text.to_string(),
    };
    Ok(FileText {
        text,
        format: FileFormat { has_bom, ending },
    })
}

fn line_ending(text: &str) -> LineEnding {
    let returns = text.matches('\r').count();
    if returns == 0 {
        return LineEnding::Lf;
    }
    let pairs = text.matches("\r\n").count();
    if pairs == returns && pairs == text.matches('\n').count() {
        LineEnding::Crlf
    } else {
        LineEnding::Mixed
    }
}

pub fn encode(text: &str, format: FileFormat) -> Vec<u8> {
    let bom = if format.has_bom { BOM } else { "" };
    // Text pasted from Windows brings its own CRLF.
    let body = match format.ending {
        LineEnding::Lf => text.replace("\r\n", "\n"),
        LineEnding::Crlf => text.replace("\r\n", "\n").replace('\n', "\r\n"),
        LineEnding::Mixed => text.to_string(),
    };
    [bom.as_bytes(), body.as_bytes()].concat()
}

/// Whether Tab should type a tab: as the first indented line does, and always
/// in a Makefile, where spaces do not work.
pub fn indents_with_tabs(text: &str, language: &str) -> bool {
    let first_indented = text.lines().find(|line| line.starts_with([' ', '\t']));
    language == "make" || first_indented.is_some_and(|line| line.starts_with('\t'))
}

/// Put `bytes` at `path` in one step, with the permissions of the file there.
/// Whoever reads `path` meanwhile gets the old or the new file, never a part.
pub fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<SystemTime> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let part = path.with_file_name(format!("{name}.flint-save"));
    // One left by a crash.
    let _ = std::fs::remove_file(&part);
    let written = write_beside(&part, path, bytes).and_then(|()| std::fs::rename(&part, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written?;
    std::fs::metadata(path)?.modified()
}

fn write_beside(part: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(part)?;
    file.write_all(bytes)?;
    drop(file);
    // Still a file from the server, as the one it replaces.
    crate::update::mark_as_downloaded(part);
    if let Ok(old) = std::fs::metadata(path) {
        std::fs::set_permissions(part, old.permissions())?;
    }
    Ok(())
}

/// A screenful of lines, and how many characters it may hold in colour. Each
/// drawn character costs time on the UI thread at every key press: this many
/// of dense code take about 20 ms, lines at the limit took 180 ms.
const SCREEN_LINES: usize = 50;
const MAX_COLOURED_CHARS: usize = 12_500;

/// The language to colour the file with: "text" when that would be too slow.
pub fn colour_language(name: &str, text: &str) -> &'static str {
    let widths: Vec<usize> = text.split('\n').map(|line| line.chars().count()).collect();
    let is_light = widths
        .windows(SCREEN_LINES.min(widths.len()))
        .all(|screen| screen.iter().sum::<usize>() <= MAX_COLOURED_CHARS);
    if is_light {
        language_for(name)
    } else {
        "text"
    }
}

/// The gpui-component language whose colours fit the file, "text" for none.
pub fn language_for(name: &str) -> &'static str {
    let name = name.to_lowercase();
    match name.as_str() {
        "makefile" | "gnumakefile" => return "make",
        ".bashrc" | ".bash_profile" | ".bash_aliases" | ".bash_logout" | ".profile" | ".zshrc"
        | ".zshenv" | ".zprofile" | ".env" | "pkgbuild" => return "bash",
        // No grammar for these.
        "dockerfile" | "nginx.conf" => return "text",
        _ => {}
    }
    // `.env.production` and the like.
    if name.starts_with(".env.") {
        return "bash";
    }
    match name.rsplit_once('.').map_or("", |(_, extension)| extension) {
        "sh" | "bash" | "zsh" | "env" => "bash",
        "json" | "jsonc" => "json",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "py" | "pyi" => "python",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" | "mts" | "cts" => "typescript",
        "go" => "go",
        "rs" => "rust",
        "sql" => "sql",
        "md" | "markdown" => "markdown",
        "html" | "htm" => "html",
        "css" => "css",
        "php" => "php",
        "mk" => "make",
        "diff" | "patch" => "diff",
        _ => "text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(bytes: &[u8]) -> Vec<u8> {
        let file = decode(bytes).unwrap();
        encode(&file.text, file.format)
    }

    #[test]
    fn a_file_saved_without_an_edit_keeps_every_byte() {
        for bytes in [
            &b""[..],
            b"\n",
            b"\r\n",
            b"\r",
            b"a",
            b"a\nb\n",
            b"a\nb",
            b"a\r\nb\r\n",
            b"a\r\nb",
            b"a\r\nb\nc\r\n",
            b"a\rb\n",
            b"a\r\r\nb\r\n",
            b"\xEF\xBB\xBFa\r\n",
            b"\xEF\xBB\xBF\xEF\xBB\xBFa\n",
            b"\xEF\xBB\xBF",
            b"\ttab \t \n\n\n",
            "привет\u{2028}\u{0085}\u{000B}\u{000C}\n".as_bytes(),
        ] {
            assert_eq!(round_trip(bytes), bytes, "{bytes:?}");
        }
    }

    #[test]
    fn crlf_is_shown_as_lf_and_written_back() {
        let file = decode(b"a\r\nb\r\n").unwrap();
        assert_eq!(file.text, "a\nb\n");
        assert_eq!(file.format.ending, LineEnding::Crlf);
        assert_eq!(encode("a\nnew\nb\n", file.format), b"a\r\nnew\r\nb\r\n");
        // Pasted text with its own CRLF does not double it.
        assert_eq!(encode("a\r\nb\n", file.format), b"a\r\nb\r\n");
    }

    #[test]
    fn a_crlf_paste_does_not_bring_crlf_into_an_lf_file() {
        let file = decode(b"a\nb\n").unwrap();
        assert_eq!(encode("a\npasted\r\nb\n", file.format), b"a\npasted\nb\n");
    }

    #[test]
    fn mixed_line_ends_and_a_lone_cr_are_told_apart() {
        for bytes in [&b"a\r\nb\n"[..], b"a\rb", b"a\rb\r\n", b"a\r\r\n"] {
            let ending = decode(bytes).unwrap().format.ending;
            assert_eq!(ending, LineEnding::Mixed, "{bytes:?}");
        }
    }

    #[test]
    fn a_bom_is_hidden_and_kept() {
        let file = decode(b"\xEF\xBB\xBFkey=1\n").unwrap();
        assert_eq!(file.text, "key=1\n");
        assert_eq!(encode("key=2\n", file.format), b"\xEF\xBB\xBFkey=2\n");
    }

    #[test]
    fn a_missing_last_newline_stays_missing() {
        let file = decode(b"a\nb").unwrap();
        assert_eq!(encode("a\nbc", file.format), b"a\nbc");
    }

    #[test]
    fn files_that_are_not_text_are_refused() {
        assert_eq!(decode(b"ab\0c"), Err(NotEditable::Binary));
        assert_eq!(decode(b"caf\xE9\n"), Err(NotEditable::NotUtf8));
        // Cut in the middle of a character.
        assert_eq!(decode(b"\xD0"), Err(NotEditable::NotUtf8));
        assert!(NotEditable::Binary.message("a.bin").contains("Open"));
    }

    #[test]
    fn the_limits_are_inclusive() {
        let line = "я".repeat(MAX_LINE_CHARS);
        assert!(decode(line.as_bytes()).is_ok());
        assert_eq!(
            decode(format!("{line}я").as_bytes()),
            Err(NotEditable::LongLine)
        );

        let mut bytes = b"0123456\n".repeat(EDIT_MAX_BYTES as usize / 8);
        assert!(decode(&bytes).is_ok());
        bytes.push(b'x');
        assert_eq!(decode(&bytes), Err(NotEditable::TooLarge));
    }

    #[test]
    fn tab_types_what_the_file_indents_with() {
        assert!(indents_with_tabs("a\n\tb\n  c", "text"));
        assert!(!indents_with_tabs("a\n  b\n\tc", "yaml"));
        assert!(!indents_with_tabs("a\nb", "text"));
        assert!(indents_with_tabs("all: a", "make"));
    }

    #[cfg(unix)]
    #[test]
    fn a_save_replaces_the_file_in_one_step_and_keeps_its_mode() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.sh");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750)).unwrap();
        std::fs::write(dir.path().join("run.sh.flint-save"), "left by a crash").unwrap();
        let inode = std::fs::metadata(&path).unwrap().ino();

        let mtime = replace_file(&path, b"new").unwrap();

        let meta = std::fs::metadata(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(meta.permissions().mode() & 0o777, 0o750);
        assert_eq!(meta.modified().unwrap(), mtime);
        // A new file took its place: an upload that reads the old one is safe.
        assert_ne!(meta.ino(), inode);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_save_leaves_the_file_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.conf");
        std::fs::write(&path, "old").unwrap();
        let mode = |mode| std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(dir.path(), mode(0o500)).unwrap();
        let result = replace_file(&path, b"new");
        std::fs::set_permissions(dir.path(), mode(0o700)).unwrap();
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// A name for every language the map knows.
    const NAMES: [(&str, &str); 24] = [
        ("deploy.sh", "bash"),
        (".bashrc", "bash"),
        (".env", "bash"),
        (".env.local", "bash"),
        ("package.json", "json"),
        ("docker-compose.yml", "yaml"),
        ("Cargo.toml", "toml"),
        ("app.py", "python"),
        ("index.js", "javascript"),
        ("index.ts", "typescript"),
        ("main.go", "go"),
        ("main.rs", "rust"),
        ("dump.SQL", "sql"),
        ("README.md", "markdown"),
        ("index.html", "html"),
        ("style.css", "css"),
        ("index.php", "php"),
        ("Makefile", "make"),
        ("fix.patch", "diff"),
        ("Dockerfile", "text"),
        ("nginx.conf", "text"),
        ("php.ini", "text"),
        ("hosts", "text"),
        ("", "text"),
    ];

    #[test]
    fn a_screen_of_long_lines_is_not_coloured() {
        let row = |width: usize| format!("{}\n", "x".repeat(width));
        assert_eq!(colour_language("a.js", ""), "javascript");
        assert_eq!(
            colour_language("a.js", &row(120).repeat(5000)),
            "javascript"
        );
        // One long line, as a key or a token in a config file.
        let one = format!("{}{}{}", row(80).repeat(99), row(2000), row(80).repeat(99));
        assert_eq!(colour_language("a.yaml", &one), "yaml");
        assert_eq!(colour_language("a.js", &row(2000).repeat(7)), "text");
        let deep = format!("{}{}", row(80).repeat(9000), row(400).repeat(50));
        assert_eq!(colour_language("a.js", &deep), "text");
    }

    #[test]
    fn every_language_of_the_map_has_a_grammar_and_the_rest_is_plain() {
        use gpui_component::highlighter::LanguageRegistry;
        for (name, language) in NAMES {
            assert_eq!(language_for(name), language, "{name}");
            let config = LanguageRegistry::singleton().language(language).unwrap();
            assert_eq!(config.has_grammar(), language != "text", "{language}");
        }
    }
}
