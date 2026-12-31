//! What the search field above the settings sections finds.

use crate::i18n::{tr, tr_known};
use crate::key;
use std::cell::Cell;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use gpui::{App, Bounds, Pixels, ScrollHandle, Window};

use super::SettingsSection;
use crate::ui::keymap::COMMANDS;
use SettingsSection::*;

pub(crate) const HIGHLIGHT_TIME: Duration = Duration::from_millis(1500);

/// The row a search result leads to. The sidebar and the settings view share
/// no entity, so the label travels here.
#[derive(Default)]
struct FoundRow {
    requested: Option<&'static str>,
    highlighted: Option<HighlightedRow>,
}

struct HighlightedRow {
    label: &'static str,
    until: Instant,
    scroll: ScrollHandle,
    is_scrolled_to: Cell<bool>,
}

impl gpui::Global for FoundRow {}

/// The next section to open shows this row.
pub(crate) fn request_row(label: &'static str, cx: &mut App) {
    cx.default_global::<FoundRow>().requested = Some(label);
}

pub(super) fn take_requested_row(cx: &mut App) -> Option<&'static str> {
    cx.default_global::<FoundRow>().requested.take()
}

pub(super) fn highlight_row(label: Option<&'static str>, scroll: ScrollHandle, cx: &mut App) {
    cx.default_global::<FoundRow>().highlighted = label.map(|label| HighlightedRow {
        label,
        until: Instant::now() + HIGHLIGHT_TIME,
        scroll,
        is_scrolled_to: Cell::new(false),
    });
}

/// Whether the row drawn at `bounds` is the found one. The first draw also
/// scrolls the page to it.
pub(super) fn reveal_found_row(
    label: &str,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &App,
) -> bool {
    let Some(row) = cx
        .try_global::<FoundRow>()
        .and_then(|found| found.highlighted.as_ref())
        .filter(|row| tr(row.label) == label && Instant::now() < row.until)
    else {
        return false;
    };
    if !row.is_scrolled_to.replace(true) {
        let shift = scroll_shift(bounds, row.scroll.bounds());
        if shift != Pixels::ZERO {
            let mut offset = row.scroll.offset();
            offset.y += shift;
            row.scroll.set_offset(offset);
            window.on_next_frame(|window, _| window.refresh());
        }
    }
    true
}

/// How far to move the page so the row sits in its middle; nothing for a row
/// already in full view. The page clamps the result to its ends.
fn scroll_shift(row: Bounds<Pixels>, page: Bounds<Pixels>) -> Pixels {
    if row.top() >= page.top() && row.bottom() <= page.bottom() {
        return Pixels::ZERO;
    }
    page.center().y - row.center().y
}

pub(crate) struct SearchEntry {
    pub section: SettingsSection,
    pub label: &'static str,
    keywords: &'static str,
    /// The row is under the page's "Advanced".
    is_advanced: bool,
}

const fn entry(
    section: SettingsSection,
    label: &'static str,
    keywords: &'static str,
) -> SearchEntry {
    SearchEntry {
        section,
        label,
        keywords,
        is_advanced: false,
    }
}

const fn advanced(
    section: SettingsSection,
    label: &'static str,
    keywords: &'static str,
) -> SearchEntry {
    SearchEntry {
        is_advanced: true,
        ..entry(section, label, keywords)
    }
}

/// Whether the row `label` is folded away until "Advanced" is open.
pub(super) fn is_advanced(section: SettingsSection, label: &str) -> bool {
    ENTRIES
        .iter()
        .any(|entry| entry.is_advanced && entry.section == section && entry.label == label)
}

// shortcut: hand-kept list of the rows on each page; add a line with each new row.
const ENTRIES: &[SearchEntry] = &[
    entry(
        Appearance,
        key!("Mode"),
        "dark light system mode тёмная светлая системная режим оформление",
    ),
    entry(
        Appearance,
        key!("Dark theme"),
        "colors glass graphite midnight phosphor synthwave compact slate high contrast dracula \
         one tokyo night catppuccin mocha nord gruvbox solarized monokai github night owl ayu \
         rosé rose pine kanagawa цвета темы стекло графит контраст",
    ),
    entry(
        Appearance,
        key!("Light theme"),
        "colors glass paper catppuccin latte solarized github one цвета темы стекло",
    ),
    entry(
        Appearance,
        key!("Termius-like layout"),
        "termius tabs top cards switch migrate термиус вкладки сверху карточки раскладка",
    ),
    entry(
        Appearance,
        key!("Tabs"),
        "tabs top sidebar placement termius вкладки сверху боковая панель",
    ),
    entry(
        Appearance,
        key!("Host list"),
        "cards rows grid termius карточки строки список хостов",
    ),
    entry(
        Files,
        key!("Show files when a server opens"),
        "sftp terminal only default open файлы терминал открытие сервера",
    ),
    entry(Appearance, key!("App icon"), "dock icon значок док"),
    entry(
        Appearance,
        key!("Your themes"),
        "themes folder export import duplicate edit share папка тема дублировать поделиться",
    ),
    entry(
        Appearance,
        key!("Window transparency"),
        "translucency blur transparent opacity размытие прозрачный фон окно",
    ),
    advanced(
        Appearance,
        key!("Adjust panes separately"),
        "transparency translucency panes прозрачность панелей",
    ),
    entry(
        Appearance,
        key!("Language"),
        "english russian русский язык locale",
    ),
    entry(
        Appearance,
        key!("Scale"),
        "interface size zoom ui размер интерфейса увеличить",
    ),
    entry(
        Appearance,
        key!("Font"),
        "interface ui font family typeface интерфейс гарнитура семейство",
    ),
    entry(
        Appearance,
        key!("Text size"),
        "interface font size кегль шрифт интерфейс",
    ),
    advanced(
        Appearance,
        key!("Monospaced font"),
        "data mono monospace addresses paths адреса пути размеры",
    ),
    entry(
        Appearance,
        key!("Reset all appearance settings"),
        "defaults стандартные по умолчанию",
    ),
    entry(
        SidebarPanels,
        key!("Docker and services"),
        "what you use containers systemd processes ports tmux tools чем пользуетесь докер \
         контейнеры службы процессы порты инструменты",
    ),
    entry(
        SidebarPanels,
        key!("Server load"),
        "what you use cpu memory disks network metrics чем пользуетесь процессор память диски \
         сеть нагрузка",
    ),
    entry(
        SidebarPanels,
        key!("Terminal on this computer"),
        "what you use local shell чем пользуетесь локальный терминал",
    ),
    entry(
        SidebarPanels,
        key!("AI agents"),
        "what you use mcp claude code чем пользуетесь ассистент ии",
    ),
    entry(
        SidebarPanels,
        key!("Old servers and routers"),
        "what you use legacy weak encryption algorithms чем пользуетесь старые слабое \
         шифрование алгоритмы роутер",
    ),
    entry(
        SidebarPanels,
        key!("Programs with windows on servers"),
        "what you use x11 forwarding gui xquartz vcxsrv чем пользуетесь окна графика \
         программы проброс",
    ),
    entry(
        SidebarPanels,
        key!("Show recent hosts"),
        "sidebar recent боковая панель последние",
    ),
    entry(
        SidebarPanels,
        key!("Recent hosts"),
        "sidebar recent count limit боковая панель последние количество",
    ),
    entry(
        SidebarPanels,
        key!("Next to a host's name"),
        "sidebar subtitle address user боковая панель подпись адрес логин",
    ),
    entry(
        SidebarPanels,
        key!("Compact rows"),
        "sidebar density боковая панель плотность",
    ),
    entry(
        SidebarPanels,
        key!("Colored host icons"),
        "sidebar coloured distro боковая панель иконки дистрибутив",
    ),
    entry(
        SidebarPanels,
        key!("Show groups"),
        "sidebar folders боковая панель папки",
    ),
    entry(
        SidebarPanels,
        key!("Show pinned"),
        "sidebar starred favorites боковая панель избранное звёздочка",
    ),
    entry(
        SidebarPanels,
        key!("Show the feedback button"),
        "sidebar feedback боковая панель обратная связь",
    ),
    entry(
        SidebarPanels,
        key!("CPU"),
        "server panel section inspector processor load панель сервера цп нагрузка",
    ),
    entry(
        SidebarPanels,
        key!("Memory"),
        "server panel section inspector ram swap панель сервера озу подкачка",
    ),
    entry(
        SidebarPanels,
        key!("Network"),
        "server panel section inspector traffic speed панель сервера трафик скорость",
    ),
    entry(
        SidebarPanels,
        key!("Disks"),
        "server panel section inspector storage space панель сервера место накопитель",
    ),
    entry(
        SidebarPanels,
        key!("System info"),
        "server panel section inspector os kernel uptime панель сервера ос ядро время работы",
    ),
    entry(
        SidebarPanels,
        key!("IP addresses"),
        "server panel section inspector ip панель сервера айпи",
    ),
    entry(
        SidebarPanels,
        key!("Connection"),
        "server panel section inspector ping панель сервера соединение пинг",
    ),
    entry(
        SidebarPanels,
        key!("Snippets tab"),
        "server panel section inspector commands панель сервера команды",
    ),
    entry(
        SidebarPanels,
        key!("Tools tab"),
        "server panel section inspector docker containers services processes ports tmux \
         панель сервера контейнеры службы процессы порты",
    ),
    entry(
        SidebarPanels,
        key!("Reset all sidebar and panel settings"),
        "defaults стандартные по умолчанию боковая",
    ),
    entry(
        Terminal,
        key!("Font"),
        "terminal font family monospace терминал моноширинный",
    ),
    entry(
        Terminal,
        key!("Size"),
        "terminal font zoom text терминал шрифт масштаб текст",
    ),
    entry(
        Terminal,
        key!("Colors"),
        "terminal color scheme palette colour терминал цветовая схема палитра",
    ),
    entry(
        Terminal,
        key!("Highlight words"),
        "terminal color colour keyword pattern regular expression error warning терминал цвет \
         выделить ключевые регулярное выражение шаблон ошибки",
    ),
    entry(
        Terminal,
        key!("Suggest commands from history"),
        "autocomplete suggestions автодополнение подсказки",
    ),
    entry(
        Terminal,
        key!("Copy on select"),
        "clipboard selection буфер обмена выделение",
    ),
    advanced(
        Terminal,
        key!("Use Option as Meta"),
        "alt key meta клавиша alt",
    ),
    advanced(
        Terminal,
        key!("Line height"),
        "terminal row spacing leading терминал межстрочный интервал",
    ),
    advanced(
        Terminal,
        key!("Padding"),
        "terminal margin space edges терминал поля края",
    ),
    entry(
        Terminal,
        key!("Shape"),
        "terminal cursor block bar underline caret терминал блок черта подчёркивание",
    ),
    entry(
        Terminal,
        key!("Blinking"),
        "terminal cursor blinking caret терминал мигание",
    ),
    entry(
        Terminal,
        key!("Bell"),
        "terminal flash beep sound alert терминал вспышка сигнал звук",
    ),
    entry(
        Terminal,
        key!("Jump between commands"),
        "shell integration bash zsh fish prompt marks copy output failed exit code \
         терминал команды переход вывод ошибка",
    ),
    entry(
        Terminal,
        key!("Notify when a command finishes"),
        "notification long done failed background alert shell integration терминал уведомление \
         команда закончилась завершилась",
    ),
    entry(
        Terminal,
        key!("Record server sessions"),
        "terminal log file folder save output history transcript терминал запись журнал лог \
         файл папка сохранять вывод",
    ),
    advanced(
        Terminal,
        key!("Scrollback"),
        "terminal history lines buffer терминал история буфер прокрутка строк",
    ),
    advanced(
        Terminal,
        key!("Keepalive"),
        "terminal connection timeout ping idle терминал таймаут пинг простой",
    ),
    entry(
        Terminal,
        key!("Reset all terminal settings"),
        "defaults стандартные по умолчанию",
    ),
    entry(
        Files,
        key!("Editor command"),
        "vim nano edit remote files правка файлов на хосте",
    ),
    entry(
        Files,
        key!("Common editors"),
        "presets vim vi nvim nano готовые варианты",
    ),
    entry(
        Files,
        key!("Open files in this editor on double-click and Enter"),
        "editor default open открыть редактор по умолчанию",
    ),
    entry(
        Files,
        key!("Reset all file settings"),
        "defaults стандартные по умолчанию",
    ),
    entry(
        Shortcuts,
        key!("Keyboard shortcuts"),
        "keys bindings keymap hotkeys клавиши горячие хоткеи",
    ),
    entry(
        Security,
        key!("Lock now"),
        "lock vault блокировка хранилище",
    ),
    entry(
        Security,
        key!("Unlock with Touch ID"),
        "windows hello biometric fingerprint отпечаток палец биометрия разблокировка",
    ),
    entry(
        Security,
        key!("When idle"),
        "auto lock after inactivity timeout minutes автоблокировка простой минуты",
    ),
    entry(
        Security,
        key!("When the computer sleeps"),
        "auto lock lid suspend автоблокировка сон крышка",
    ),
    entry(
        Security,
        key!("Remember unlock"),
        "stay unlocked password timeout оставаться разблокированным пароль",
    ),
    entry(
        Security,
        key!("Master password"),
        "change password сменить пароль",
    ),
    entry(
        Security,
        key!("Recovery phrase"),
        "recovery words backup слова восстановить",
    ),
    entry(
        Security,
        key!("Backup"),
        "export to a file vault hosts keys encrypted экспорт в файл резервная копия бэкап хосты ключи",
    ),
    entry(
        Security,
        key!("Delete vault"),
        "erase remove reset стереть сброс",
    ),
    entry(
        Sync,
        key!("Sign in with GitHub"),
        "account login cloud аккаунт вход облако",
    ),
    entry(
        Sync,
        key!("Sync now"),
        "status cloud синхронизировать состояние облако",
    ),
    entry(
        Sync,
        key!("Apply settings from other devices automatically"),
        "auto preferences автоматически настройки",
    ),
    entry(Sync, key!("Devices"), "computers sign out компьютеры выйти"),
    entry(
        Sync,
        key!("Delete account"),
        "remove account удалить учётная запись",
    ),
    entry(
        Teams,
        key!("Create or join a team"),
        "share invite members поделиться пригласить участники",
    ),
    entry(
        Teams,
        key!("Team vaults"),
        "shared hosts who sees it общие хосты доступ",
    ),
    entry(Keys, key!("SSH keys"), "private key identity закрытый ключ"),
    entry(
        Keys,
        key!("Add key"),
        "import generate paste private key импорт создать вставить закрытый ключ",
    ),
    #[cfg(unix)]
    entry(
        Keys,
        key!("SSH agent"),
        "1password secretive bitwarden socket ssh_auth_sock forwarding сокет проброс",
    ),
    entry(
        Forwards,
        key!("Port forwarding"),
        "tunnel socks local remote dynamic туннель проброс порт",
    ),
    entry(
        Snippets,
        key!("Snippets"),
        "commands scripts команды скрипты",
    ),
    entry(Network, key!("Proxies"), "socks http jump сокс"),
    entry(Network, key!("Add proxy"), "socks http новый"),
    entry(Network, key!("Default proxy"), "routing маршруты"),
    entry(
        Network,
        key!("Hosts without their own choice"),
        "proxy routing direct rule маршруты прокси напрямую правило",
    ),
    entry(
        Agents,
        key!("Let AI agents use hosts"),
        "mcp claude code coding assistant enable ассистент ии включить",
    ),
    entry(
        Agents,
        key!("Connect an agent"),
        "mcp claude setup command copy настройка команда скопировать",
    ),
    entry(
        Agents,
        key!("What each host allows"),
        "permission ask allow deny agent разрешение спрашивать запретить",
    ),
    entry(
        Agents,
        key!("Last calls"),
        "agent log history commands журнал история команд",
    ),
    entry(
        Trash,
        key!("Recently deleted"),
        "trash bin restore undo recover lost host key snippet корзина восстановить",
    ),
    entry(About, key!("Version"), "release build сборка выпуск"),
    entry(About, key!("License"), "gpl лицензия"),
    entry(
        About,
        key!("Log file"),
        "logs debug diagnostics журнал лог диагностика",
    ),
    entry(
        About,
        key!("Check for updates"),
        "auto update автообновление",
    ),
    entry(
        About,
        key!("Updates"),
        "check now new version проверить новая версия",
    ),
    entry(
        About,
        key!("Settings file"),
        "preferences json open reveal finder explorer настройки открыть показать",
    ),
    entry(
        About,
        key!("Export or import"),
        "settings backup save restore load preferences настройки сохранить загрузить перенести",
    ),
    entry(
        About,
        key!("Help"),
        "repository report issue diagnostics репозиторий сообщить ошибка диагностика",
    ),
];

/// Every command a shortcut can run. "Select all" is in two groups and leads to both.
static SHORTCUTS: LazyLock<Vec<SearchEntry>> = LazyLock::new(|| {
    let mut labels: Vec<&'static str> = Vec::new();
    for command in COMMANDS {
        if !labels.contains(&command.label) {
            labels.push(command.label);
        }
    }
    let entries = labels.into_iter().map(|label| entry(Shortcuts, label, ""));
    entries.collect()
});

/// So that "черта" and "чёрта" are the same word, whatever the case.
fn folded(text: &str) -> String {
    text.to_lowercase().replace('ё', "е")
}

/// Entries whose label, keywords or section name hold every word of `query`,
/// one with exactly that label first. English names are found in every language, and
/// languages other than English and Russian keep their keywords as `label|search`.
/// Shortcuts stand last, and "shortcuts" alone does not list them all.
pub(crate) fn search(query: &str) -> Vec<&'static SearchEntry> {
    let words: Vec<String> = query.split_whitespace().map(folded).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<_> = ENTRIES
        .iter()
        .filter(|entry| {
            let texts = [
                entry.label,
                tr(entry.label),
                entry.keywords,
                tr_known(&format!("{}|search", entry.label)).unwrap_or_default(),
                entry.section.name(),
                entry.section.label(),
            ];
            let text = folded(&texts.join(" "));
            words.iter().all(|word| text.contains(word.as_str()))
        })
        .collect();
    found.extend(SHORTCUTS.iter().filter(|entry| {
        let label = folded(&[entry.label, tr(entry.label)].join(" "));
        let section = folded(&[Shortcuts.name(), Shortcuts.label()].join(" "));
        words.iter().any(|word| label.contains(word.as_str()))
            && words
                .iter()
                .all(|word| label.contains(word.as_str()) || section.contains(word.as_str()))
    }));
    let name = words.join(" ");
    found.sort_by_key(|entry| folded(entry.label) != name && folded(tr(entry.label)) != name);
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::PanelSection;
    use crate::theme::ThemeLibrary;
    use crate::ui::settings::SECTION_GROUPS;
    use gpui::{point, px, size};

    #[test]
    fn panel_blocks_and_built_in_themes_are_found_by_name() {
        for section in PanelSection::ALL {
            let first = search(section.label())[0];
            assert_eq!(first.label, section.label());
            assert!(first.section == SidebarPanels);
        }
        let library = ThemeLibrary::default();
        for is_light in [false, true] {
            let label = if is_light {
                "Light theme"
            } else {
                "Dark theme"
            };
            for theme in library.previews(is_light) {
                let is_found = search(&theme.name).iter().any(|e| e.label == label);
                assert!(is_found, "{} is not found", theme.name);
            }
        }
    }

    #[test]
    fn used_features_are_found_and_so_is_the_agents_section() {
        for feature in &crate::preferences::USED_FEATURES {
            let first = search(feature.title)[0];
            assert_eq!(first.label, feature.title);
            assert!(first.section == SidebarPanels);
        }
        assert!(search("AI agents")
            .iter()
            .any(|entry| entry.section == Agents));
    }

    #[test]
    fn a_result_inside_advanced_opens_it() {
        let advanced = |section, query: &str| {
            let first = search(query)[0];
            assert!(first.section == section, "{query}");
            is_advanced(section, first.label)
        };
        for query in ["adjust panes separately", "data font"] {
            assert!(advanced(Appearance, query), "{query}");
        }
        for query in [
            "line height",
            "padding",
            "scrollback",
            "keepalive",
            "use option as meta",
        ] {
            assert!(advanced(Terminal, query), "{query}");
        }
        for query in ["translucency", "interface font", "interface size", "mode"] {
            assert!(!advanced(Appearance, query), "{query}");
        }
        assert!(!is_advanced(Appearance, "Padding"));
    }

    #[test]
    fn a_label_typed_in_full_comes_first() {
        assert!(search("snippets")[0].section == Snippets);
    }

    #[test]
    fn the_page_moves_only_for_a_row_out_of_view() {
        let area = |top: f32, height: f32| Bounds {
            origin: point(px(0.), px(top)),
            size: size(px(100.), px(height)),
        };
        let page = area(50., 400.);
        assert_eq!(scroll_shift(area(60., 40.), page), px(0.));
        assert_eq!(scroll_shift(area(430., 40.), page), px(-200.));
        assert_eq!(scroll_shift(area(-150., 40.), page), px(380.));
    }

    #[test]
    fn every_entry_is_in_a_listed_section_and_unique_there() {
        let mut seen = std::collections::HashSet::new();
        for entry in ENTRIES {
            assert!(
                SECTION_GROUPS
                    .iter()
                    .any(|sections| sections.contains(&entry.section)),
                "{} is in a section the settings do not list",
                entry.label
            );
            assert!(
                seen.insert((entry.section as usize, entry.label)),
                "{} is listed twice in {}",
                entry.label,
                entry.section.label()
            );
        }
    }

    /// A row is found on its page by the shown label, so no two of a page may share one.
    #[test]
    fn labels_are_unique_in_a_section_and_entries_have_keywords_in_every_language() {
        for translation in &crate::i18n::TRANSLATIONS {
            let code = translation.code;
            let mut seen = std::collections::HashSet::new();
            for entry in ENTRIES {
                let label = translation.text(entry.label).unwrap();
                assert!(
                    seen.insert((entry.section as usize, label)),
                    "{code}: {label} is listed twice in {}",
                    entry.section.label()
                );
                let has_words = match code {
                    "ru" => entry.keywords.contains(|c| ('а'..='я').contains(&c)),
                    _ => translation
                        .text(&format!("{}|search", entry.label))
                        .is_some(),
                };
                assert!(has_words, "{code}: {}", entry.label);
            }
        }
    }

    #[test]
    fn a_row_is_found_by_russian_words() {
        let finds = |query, label| search(query).iter().any(|e| e.label == label);
        assert!(finds("ОТПЕЧАТОК", "Unlock with Touch ID"));
        assert!(finds("подчёркивание терминал", "Shape"));
        assert!(finds("подчеркивание", "Shape"));
        assert!(finds("корзина", "Recently deleted"));
    }

    #[test]
    fn single_shortcuts_are_found_but_not_all_by_the_word_shortcuts() {
        let labels = |query| search(query).iter().map(|e| e.label).collect::<Vec<_>>();
        assert!(labels("split").contains(&"Split terminal"));
        assert!(labels("shortcut split").contains(&"Split terminal"));
        assert_eq!(labels("shortcuts"), ["Keyboard shortcuts"]);
        let all: Vec<_> = labels("select all");
        assert_eq!(all.iter().filter(|l| **l == "Select all").count(), 1);
    }

    #[test]
    fn search_matches_every_word_in_any_order() {
        let labels = |query| search(query).iter().map(|e| e.label).collect::<Vec<_>>();
        assert_eq!(labels("font size TERMINAL"), vec!["Size"]);
        assert!(labels("blur").contains(&"Window transparency"));
        assert!(labels("   ").is_empty());
        assert!(labels("nothing like this").is_empty());
    }
}
