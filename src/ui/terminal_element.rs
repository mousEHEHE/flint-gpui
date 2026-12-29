use flint_core::highlight::{HighlightColor, HighlightRange, HighlightRule, Highlighter};
use gpui::{
    fill, font, outline, px, relative, size, App, BorderStyle, Bounds, CursorStyle, DispatchPhase,
    Element, ElementId, Entity, Font, FontStyle, FontWeight, GlobalElementId, Hitbox,
    HitboxBehavior, Hsla, InputHandler, InspectorElementId, IntoElement, LayoutId, Modifiers,
    MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, ShapedLine, SharedString,
    StrikethroughStyle, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, WeakEntity,
    Window,
};
use gpui_component::ActiveTheme as _;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use crate::preferences::{Preferences, TerminalCursorShape, TerminalFont};
use crate::shell::{AppCursorShape, GridPoint, GridSelectionRange, SelectionSide, TermSnapshot};
use crate::shell::{SnapshotCell, SnapshotColor};
use crate::theme as flint_theme;
use crate::ui::terminal_link::TerminalLink;
use crate::ui::terminal_palette::{self, ColorKey, TerminalColors};
use crate::ui::terminal_view::{ScrollbarGeom, TerminalView};

pub struct TerminalElement {
    view: Entity<TerminalView>,
}

impl TerminalElement {
    pub fn new(view: Entity<TerminalView>) -> Self {
        Self { view }
    }
}

pub fn pixel_to_grid(
    pos: Point<Pixels>,
    bounds: Bounds<Pixels>,
    cell_width: Pixels,
    line_height: Pixels,
    display_offset: usize,
) -> (GridPoint, SelectionSide) {
    let rel_x = (pos.x - bounds.origin.x).as_f32().max(0.0_f32);
    let rel_y = (pos.y - bounds.origin.y).as_f32().max(0.0_f32);

    let viewport_line = (rel_y / line_height.as_f32()).floor() as i32;
    let absolute_line = viewport_line - display_offset as i32;
    let col_f = rel_x / cell_width.as_f32();
    let column = col_f.floor() as usize;

    let side = if col_f - col_f.floor() < 0.5 {
        SelectionSide::Left
    } else {
        SelectionSide::Right
    };

    (
        GridPoint {
            line: absolute_line,
            column,
        },
        side,
    )
}

/// Pull a viewport point back onto a grid of `rows` by `cols` cells.
pub(crate) fn clamp_to_grid(point: GridPoint, rows: u16, cols: u16) -> GridPoint {
    GridPoint {
        line: point.line.clamp(0, (rows as i32 - 1).max(0)),
        column: point.column.min((cols as usize).saturating_sub(1)),
    }
}

/// Byte offset in `text` of a UTF-16 offset, which is what the platform's
/// input method counts in. An offset past the end gives the end; one inside a
/// surrogate pair gives the start of that character.
fn utf16_to_byte_offset(text: &str, offset_utf16: usize) -> usize {
    let mut units = 0;
    for (byte_offset, character) in text.char_indices() {
        if units + character.len_utf16() > offset_utf16 {
            return byte_offset;
        }
        units += character.len_utf16();
    }
    text.len()
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

#[derive(Clone)]
pub struct LayoutRect {
    line: i32,
    start_col: i32,
    num_cells: usize,
    color: Hsla,
}

#[derive(Clone)]
pub struct BatchedTextRun {
    line: i32,
    start_col: i32,
    text: SharedString,
    font_size: Pixels,
    style: TextRun,
    /// The grid step each glyph is put on. `None` keeps the font's own positions: a mark
    /// beside its letter would be taken for the next character.
    glyph_cells: Option<u8>,
}

#[derive(Clone)]
pub struct CursorLayout {
    line: i32,
    col: i32,
    fg_under: Hsla,
    bg_under: Hsla,
    text_under: SharedString,
}

/// Cell-grid geometry derived from a `TermSnapshot`. Building this walks every
/// cell. It is an intermediate that gets shaped into a [`CachedGrid`].
pub struct GridLayout {
    pub bg_rects: Vec<LayoutRect>,
    pub text_runs: Vec<BatchedTextRun>,
    pub cursor: Option<CursorLayout>,
    /// Rows with the prompt of a command that failed.
    pub failed_lines: Vec<i32>,
}

/// Shaped lines by their text. The same text in another style is a separate
/// entry, so the list per text is almost always one long.
#[derive(Default)]
pub struct ShapedLines(HashMap<SharedString, Vec<ShapedEntry>>);

struct ShapedEntry {
    style: TextRun,
    font_size: Pixels,
    glyph_cells: Option<u8>,
    shaped: ShapedLine,
}

impl ShapedLines {
    fn get(&self, run: &BatchedTextRun) -> Option<ShapedLine> {
        self.0.get(&run.text)?.iter().find_map(|entry| {
            let is_same = entry.style == run.style
                && entry.font_size == run.font_size
                && entry.glyph_cells == run.glyph_cells;
            is_same.then(|| entry.shaped.clone())
        })
    }

    fn insert(&mut self, run: &BatchedTextRun, shaped: ShapedLine) {
        self.0
            .entry(run.text.clone())
            .or_default()
            .push(ShapedEntry {
                style: run.style.clone(),
                font_size: run.font_size,
                glyph_cells: run.glyph_cells,
                shaped,
            });
    }
}

/// A text run already shaped into glyphs, positioned by grid coordinates.
struct ShapedRun {
    line: i32,
    start_col: i32,
    shaped: ShapedLine,
}

/// Cell-grid geometry plus shaped text lines for a `TermSnapshot`.
///
/// Building this walks every cell and shapes every run, so it is cached on the
/// `TerminalView`, keyed by `snapshot_version`, in an `Rc`. Repaints that leave
/// the terminal contents alone (resize drags, hover, focus changes, sibling
/// re-renders while a session connects) reuse it.
pub struct CachedGrid {
    bg_rects: Vec<LayoutRect>,
    shaped_runs: Vec<ShapedRun>,
    cursor: Option<CursorLayout>,
    failed_lines: Vec<i32>,
}

pub struct LayoutState {
    cell_width: Pixels,
    line_height: Pixels,
    font_size: Pixels,
    term_font: Font,
    colors: TerminalColors,
    /// Covers the whole grid. Tells whether the pointer is really on the
    /// terminal and not on something drawn over it, and carries the pointer
    /// cursor shown over a link.
    hitbox: Hitbox,
    cached: Rc<CachedGrid>,
    selection_range: Option<GridSelectionRange>,
    /// Search hits on the visible rows. Kept out of `CachedGrid` on purpose: they
    /// change on every keystroke in the search bar while the grid does not, and
    /// the cache is what keeps repaints from re-walking and re-shaping the screen.
    search_matches: Vec<GridSelectionRange>,
    current_match: Option<GridSelectionRange>,
    total_cols: usize,
    display_offset: usize,
    history_size: usize,
    rows: usize,
}

/// The rectangle a range covers on each row. Rows outside the viewport are
/// skipped, so off-screen ranges cost nothing.
fn range_row_bounds(
    range: &GridSelectionRange,
    origin: Point<Pixels>,
    layout: &LayoutState,
) -> impl Iterator<Item = Bounds<Pixels>> {
    let range = *range;
    let total_cols = layout.total_cols;
    let display_offset = layout.display_offset as i32;
    let rows = layout.rows as i32;
    let cell_width = layout.cell_width;
    let line_height = layout.line_height;

    (range.start.line..=range.end.line).filter_map(move |abs_line| {
        let viewport_row = abs_line + display_offset;
        if viewport_row < 0 || viewport_row >= rows {
            return None;
        }

        let (start_col, end_col) = if abs_line == range.start.line && abs_line == range.end.line {
            (range.start.column, range.end.column.saturating_add(1))
        } else if abs_line == range.start.line {
            (range.start.column, total_cols)
        } else if abs_line == range.end.line {
            (0usize, range.end.column.saturating_add(1))
        } else {
            (0usize, total_cols)
        };

        let start_col = start_col.min(total_cols);
        let end_col = end_col.min(total_cols);
        if start_col >= end_col {
            return None;
        }

        let x = origin.x + cell_width * start_col as f32;
        let y = origin.y + line_height * viewport_row as f32;
        let w = cell_width * (end_col - start_col) as f32;
        Some(Bounds::new(Point::new(x, y), size(w, line_height)))
    })
}

/// Paint one highlight band per row a range covers.
fn paint_range(
    range: &GridSelectionRange,
    color: Hsla,
    origin: Point<Pixels>,
    layout: &LayoutState,
    window: &mut Window,
) {
    for row_bounds in range_row_bounds(range, origin, layout) {
        window.paint_quad(fill(row_bounds, color));
    }
}

/// Underline a link the pointer is on, one line per row it covers.
fn paint_link_underline(
    range: &GridSelectionRange,
    origin: Point<Pixels>,
    layout: &LayoutState,
    window: &mut Window,
) {
    let thickness = px(1.0);
    for row_bounds in range_row_bounds(range, origin, layout) {
        // Two pixels up from the cell's bottom edge, where text underlines sit.
        let y = row_bounds.origin.y + row_bounds.size.height - px(2.0);
        window.paint_quad(fill(
            Bounds::new(
                Point::new(row_bounds.origin.x, y),
                size(row_bounds.size.width, thickness),
            ),
            layout.colors.fg,
        ));
    }
}

/// The link to draw as clickable this frame. `None` while something drawn over
/// the terminal (a dialog, the search bar) has the pointer.
fn hovered_link(
    view: &TerminalView,
    hitbox: &Hitbox,
    position: Point<Pixels>,
    modifiers: Modifiers,
    window: &Window,
) -> Option<TerminalLink> {
    if !hitbox.is_hovered(window) {
        return None;
    }
    view.hovered_link(position, modifiers)
}

/// Ask for a repaint when the link under the pointer is not the one on screen.
/// Idle mouse movement without the modifier compares `None` to `None` and
/// costs nothing.
fn repaint_if_link_changed(
    view: &Entity<TerminalView>,
    hitbox: &Hitbox,
    painted: Option<GridSelectionRange>,
    position: Point<Pixels>,
    modifiers: Modifiers,
    window: &Window,
    cx: &mut App,
) {
    let hovered = hovered_link(view.read(cx), hitbox, position, modifiers, window);
    if hovered.map(|link| link.range) != painted {
        cx.notify(view.entity_id());
    }
}

struct TerminalInputHandler {
    view: WeakEntity<TerminalView>,
    cursor_bounds: Option<Bounds<Pixels>>,
}

impl InputHandler for TerminalInputHandler {
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<UTF16Selection> {
        None
    }

    fn marked_text_range(&mut self, _window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        let view = self.view.upgrade()?;
        let marked = view.read(cx).marked_text.as_ref()?;
        Some(0..utf16_len(marked))
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        let view = self.view.upgrade()?;
        let marked = view.read(cx).marked_text.clone()?;
        let start = utf16_to_byte_offset(&marked, range_utf16.start);
        let end = utf16_to_byte_offset(&marked, range_utf16.end).max(start);
        *adjusted_range = Some(utf16_len(&marked[..start])..utf16_len(&marked[..end]));
        Some(marked[start..end].to_string())
    }

    fn replace_text_in_range(
        &mut self,
        _replacement_range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut App,
    ) {
        let _ = self.view.update(cx, |view, cx| {
            view.clear_marked_text(cx);
            view.commit_text(text, cx);
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut App,
    ) {
        let _ = self.view.update(cx, |view, cx| {
            // An input method ends a composition by marking an empty text.
            if new_text.is_empty() {
                view.clear_marked_text(cx);
                return;
            }
            view.set_marked_text(new_text.to_string(), cx);
        });
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut App) {
        if let Some(view) = self.view.upgrade() {
            view.update(cx, |view, cx| view.clear_marked_text(cx));
        }
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.cursor_bounds
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&mut self, _window: &mut Window, _cx: &mut App) -> bool {
        true
    }

    fn prefers_ime_for_printable_keys(&mut self, _window: &mut Window, _cx: &mut App) -> bool {
        false
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum BgKey {
    Normal(ColorKey),
    Inverted(ColorKey),
}

#[derive(PartialEq, Eq, Clone, Copy, Default)]
struct TextStyleKey {
    // ColorKey of the effective fg after inverse swap.
    fg_source: ColorKey,
    // The ground that `fg` was changed for.
    changed_for: Option<ColorKey>,
    // Reverse video with default colours has the same `fg_source` as plain
    // text next to it, and would be drawn in that text's colour: light on
    // light. Text pasted into bash or zsh is highlighted exactly this way.
    inverse: bool,
    bold: bool,
    italic: bool,
    underline: bool,
    strikethrough: bool,
    dim: bool,
    is_symbol: bool,
}

/// The bundled face for Powerline and Nerd Font icons. gpui loads no font
/// without an "m", so it is a whole Cascadia with them, not the symbols only.
const SYMBOLS_FONT: &str = "CaskaydiaMono Nerd Font Mono";

/// Private use characters: Powerline arrows and Nerd Font icons live there,
/// and a regular face draws them as boxes. A font fallback cannot reach a
/// font the app loaded itself on macOS, so these cells pick the face directly.
fn is_symbol(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}')
}

fn cell_text(cell: &SnapshotCell) -> SharedString {
    let mut text = String::new();
    cell.push_to(&mut text);
    text.into()
}

/// Whether `next` belongs to the emoji in `text`: 👩, a joiner and 💻 are one picture, but
/// each part has cells of its own. The font draws it once and the later cells stay empty.
/// Letters are left out: in Persian and Hindi a joiner stands between them.
fn joins_emoji(text: &str, next: char) -> bool {
    let is_skin_tone = matches!(next, '\u{1F3FB}'..='\u{1F3FF}');
    is_skin_tone || (text.ends_with('\u{200D}') && !next.is_alphabetic())
}

/// The default face is the one the rest of the app uses. A system monospace
/// such as Menlo has a larger x-height and a wider advance, so it reads as a
/// size up from the file panes right above it at the same point size. The
/// bundled file is a variable font with a 200-700 weight axis, so bold output
/// gets a real weight, not a synthesised one.
///
/// A saved font can be missing: it was removed, or the preferences file came
/// from another machine. gpui would then fall back to a proportional font,
/// so the bundled face is used instead.
pub(crate) fn terminal_font_family(cx: &App) -> SharedString {
    let family: SharedString = Preferences::terminal_font_family(cx).map_or_else(
        || Preferences::terminal_font(cx).family().into(),
        Into::into,
    );
    let text_system = cx.text_system();
    let resolved = text_system.get_font_for_id(text_system.resolve_font(&font(family.clone())));
    if resolved.is_some_and(|resolved| resolved.family == family) {
        return family;
    }
    TerminalFont::default().family().into()
}

/// The shape an app asked for wins over the user's setting, as in other terminals.
fn cursor_shape(app_shape: Option<AppCursorShape>, cx: &App) -> TerminalCursorShape {
    match app_shape {
        Some(AppCursorShape::Block) => TerminalCursorShape::Block,
        Some(AppCursorShape::Bar) => TerminalCursorShape::Bar,
        Some(AppCursorShape::Underline) => TerminalCursorShape::Underline,
        None => Preferences::terminal_cursor_shape(cx),
    }
}

/// The compiled rules of the preferences, shared by every terminal.
struct CompiledHighlights {
    rules: Vec<HighlightRule>,
    highlighter: Rc<Highlighter>,
}

impl gpui::Global for CompiledHighlights {}

/// `None` without rules. Compiles only when the rules changed.
fn highlighter(cx: &mut App) -> Option<Rc<Highlighter>> {
    let rules = Preferences::terminal_highlights(cx);
    if rules.is_empty() {
        return None;
    }
    let compiled = cx.try_global::<CompiledHighlights>();
    if let Some(compiled) = compiled.filter(|compiled| compiled.rules == rules) {
        return Some(compiled.highlighter.clone());
    }
    let rules = rules.to_vec();
    let highlighter = Rc::new(Highlighter::new(&rules));
    cx.set_global(CompiledHighlights {
        rules,
        highlighter: highlighter.clone(),
    });
    Some(highlighter)
}

/// The rule colour of each cell, row after row. Empty without highlights.
fn highlighted_cells(
    highlights: &[HighlightRange],
    cell_count: usize,
) -> Vec<Option<HighlightColor>> {
    if highlights.is_empty() {
        return Vec::new();
    }
    let mut cells = vec![None; cell_count];
    for highlight in highlights {
        cells[highlight.cells.clone()].fill(Some(highlight.color));
    }
    cells
}

/// Text and ground of a cell whose own text colour is `fg`, and whether the text was changed
/// to stay readable.
fn cell_colors(
    cell: &SnapshotCell,
    fg: &SnapshotColor,
    colors: &TerminalColors,
) -> (Hsla, Hsla, bool) {
    // Inverse swaps the two colours first, then dim fades the foreground.
    let mut text = colors.resolve(fg, false);
    let mut ground = colors.resolve(&cell.bg, true);
    if cell.inverse {
        std::mem::swap(&mut text, &mut ground);
    }
    let is_own_pair = matches!(
        (fg, &cell.bg),
        (SnapshotColor::Default, SnapshotColor::Default)
    );
    let readable = (!cell.inverse && !is_own_pair)
        .then(|| colors.readable(text, &cell.bg, cell.c))
        .flatten();
    text = readable.unwrap_or(text);
    if cell.dim {
        text.a *= 0.7;
    }
    (text, ground, readable.is_some())
}

fn layout_grid(
    snapshot: &TermSnapshot,
    highlights: &[HighlightRange],
    term_font: &Font,
    font_size: Pixels,
    colors: &TerminalColors,
) -> GridLayout {
    let mut bg_rects: Vec<LayoutRect> = Vec::new();
    let mut text_runs: Vec<BatchedTextRun> = Vec::new();
    let mut cursor: Option<CursorLayout> = None;
    let mut failed_lines: Vec<i32> = Vec::new();

    // BG batch state
    let mut bg_active = false;
    let mut bg_line = 0i32;
    let mut bg_start = 0i32;
    let mut bg_count = 0usize;
    let mut bg_key = BgKey::Normal(ColorKey::Default);
    let mut bg_color = colors.bg;

    // Text batch state
    let mut txt_active = false;
    let mut txt_line = 0i32;
    let mut txt_start = 0i32;
    let mut txt_cells = 0i32;
    let mut txt_buf = String::new();
    let mut txt_key = TextStyleKey::default();
    let mut txt_color = colors.fg;
    let mut txt_font = term_font.clone();
    let mut txt_underline: Option<UnderlineStyle> = None;
    let mut txt_strikethrough: Option<StrikethroughStyle> = None;
    // The cell right after the last run that holds one character.
    let mut own_run_end: Option<(i32, i32)> = None;

    let columns = usize::from(snapshot.cols);
    let highlighted = highlighted_cells(highlights, snapshot.cells.len() * columns);
    let cursor_row = snapshot.cursor.0 as i32;
    let cursor_col = snapshot.cursor.1 as i32;

    for (row_idx, row) in snapshot.cells.iter().enumerate() {
        let line = row_idx as i32;
        if row.iter().any(|cell| cell.is_failed_prompt) {
            failed_lines.push(line);
        }

        // Flush batches at row boundary.
        if bg_active {
            bg_rects.push(LayoutRect {
                line: bg_line,
                start_col: bg_start,
                num_cells: bg_count,
                color: bg_color,
            });
            bg_active = false;
        }
        if txt_active && !txt_buf.is_empty() {
            text_runs.push(BatchedTextRun {
                line: txt_line,
                start_col: txt_start,
                text: SharedString::from(txt_buf.clone()),
                font_size,
                style: TextRun {
                    len: txt_buf.len(),
                    font: txt_font.clone(),
                    color: txt_color,
                    background_color: None,
                    underline: txt_underline,
                    strikethrough: txt_strikethrough,
                },
                glyph_cells: Some(1),
            });
            txt_buf.clear();
            txt_active = false;
        }

        let mut col_idx = 0;
        while col_idx < row.len() {
            let cell = &row[col_idx];
            let col = col_idx as i32;

            if cell.wide_char_spacer {
                col_idx += 1;
                continue;
            }

            // A highlighted cell is drawn as if the program had printed it in that colour.
            let highlight = highlighted
                .get(row_idx * columns + col_idx)
                .copied()
                .flatten()
                .filter(|_| !cell.inverse)
                .map(|color| SnapshotColor::Indexed(color.ansi_index()));
            let cell_fg = highlight.as_ref().unwrap_or(&cell.fg);
            let (fg, bg, is_fg_changed) = cell_colors(cell, cell_fg, colors);

            let cell_bg_key = if cell.inverse {
                BgKey::Inverted(terminal_palette::color_key(&cell.fg))
            } else {
                BgKey::Normal(terminal_palette::color_key(&cell.bg))
            };
            let cell_txt_key = TextStyleKey {
                fg_source: if cell.inverse {
                    terminal_palette::color_key(&cell.bg)
                } else {
                    terminal_palette::color_key(cell_fg)
                },
                changed_for: is_fg_changed.then(|| terminal_palette::color_key(&cell.bg)),
                inverse: cell.inverse,
                bold: cell.bold,
                italic: cell.italic,
                underline: cell.underline,
                strikethrough: cell.strikethrough,
                dim: cell.dim,
                is_symbol: is_symbol(cell.c),
            };

            let mut cell_font = if cell_txt_key.is_symbol {
                font(SYMBOLS_FONT)
            } else {
                term_font.clone()
            };
            if cell.bold {
                cell_font.weight = FontWeight::BOLD;
            }
            if cell.italic {
                cell_font.style = FontStyle::Italic;
            }
            let cell_underline = if cell.underline {
                Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(fg),
                    wavy: false,
                })
            } else {
                None
            };
            let cell_strikethrough = if cell.strikethrough {
                Some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(fg),
                })
            } else {
                None
            };

            // Record cursor position when visible and viewport is at bottom.
            if snapshot.cursor_visible
                && snapshot.display_offset == 0
                && line == cursor_row
                && col == cursor_col
            {
                cursor = Some(CursorLayout {
                    line,
                    col,
                    fg_under: cell_colors(cell, &cell.fg, colors).0,
                    bg_under: bg,
                    text_under: cell_text(cell),
                });
            }

            let joins_run = own_run_end == Some((line, col))
                && text_runs
                    .last()
                    .is_some_and(|run| joins_emoji(&run.text, cell.c));
            // A run of its own, so marks and wide glyphs cannot push the text after them
            // off the grid.
            let has_own_run = cell.wide_char || cell.zerowidth.is_some() || joins_run;
            if has_own_run {
                if txt_active && !txt_buf.is_empty() {
                    text_runs.push(BatchedTextRun {
                        line: txt_line,
                        start_col: txt_start,
                        text: SharedString::from(txt_buf.clone()),
                        font_size,
                        style: TextRun {
                            len: txt_buf.len(),
                            font: txt_font.clone(),
                            color: txt_color,
                            background_color: None,
                            underline: txt_underline,
                            strikethrough: txt_strikethrough,
                        },
                        glyph_cells: Some(1),
                    });
                    txt_buf.clear();
                    txt_active = false;
                }
                let text = cell_text(cell);
                match text_runs.last_mut().filter(|_| joins_run) {
                    Some(run) => {
                        run.text = format!("{}{text}", run.text).into();
                        run.style.len = run.text.len();
                        run.glyph_cells = Some(2);
                    }
                    None => text_runs.push(BatchedTextRun {
                        line,
                        start_col: col,
                        font_size,
                        style: TextRun {
                            len: text.len(),
                            font: cell_font.clone(),
                            color: fg,
                            background_color: None,
                            underline: cell_underline,
                            strikethrough: cell_strikethrough,
                        },
                        text,
                        glyph_cells: cell.zerowidth.is_none().then_some(2),
                    }),
                }
                own_run_end = Some((line, col + if cell.wide_char { 2 } else { 1 }));
            }

            // Wide char: a background of its own, two cells wide.
            if cell.wide_char {
                if bg_active {
                    bg_rects.push(LayoutRect {
                        line: bg_line,
                        start_col: bg_start,
                        num_cells: bg_count,
                        color: bg_color,
                    });
                    bg_active = false;
                }
                bg_rects.push(LayoutRect {
                    line,
                    start_col: col,
                    num_cells: 2,
                    color: bg,
                });

                col_idx += 2;
                continue;
            }

            // Normal cell: background batch.
            if bg_active && bg_key == cell_bg_key && bg_start + bg_count as i32 == col {
                bg_count += 1;
            } else {
                if bg_active {
                    bg_rects.push(LayoutRect {
                        line: bg_line,
                        start_col: bg_start,
                        num_cells: bg_count,
                        color: bg_color,
                    });
                }
                bg_active = true;
                bg_line = line;
                bg_start = col;
                bg_count = 1;
                bg_key = cell_bg_key;
                bg_color = bg;
            }

            if has_own_run {
                col_idx += 1;
                continue;
            }

            // Normal cell: text batch.
            if txt_active && txt_key == cell_txt_key && txt_start + txt_cells == col {
                txt_buf.push(cell.c);
                txt_cells += 1;
            } else {
                if txt_active && !txt_buf.is_empty() {
                    text_runs.push(BatchedTextRun {
                        line: txt_line,
                        start_col: txt_start,
                        text: SharedString::from(txt_buf.clone()),
                        font_size,
                        style: TextRun {
                            len: txt_buf.len(),
                            font: txt_font.clone(),
                            color: txt_color,
                            background_color: None,
                            underline: txt_underline,
                            strikethrough: txt_strikethrough,
                        },
                        glyph_cells: Some(1),
                    });
                    txt_buf.clear();
                }
                txt_active = true;
                txt_line = line;
                txt_start = col;
                txt_cells = 1;
                txt_buf.push(cell.c);
                txt_key = cell_txt_key;
                txt_color = fg;
                txt_font = cell_font;
                txt_underline = cell_underline;
                txt_strikethrough = cell_strikethrough;
            }

            col_idx += 1;
        }
    }

    // Final flush after the last row.
    if bg_active {
        bg_rects.push(LayoutRect {
            line: bg_line,
            start_col: bg_start,
            num_cells: bg_count,
            color: bg_color,
        });
    }
    if txt_active && !txt_buf.is_empty() {
        let txt_len = txt_buf.len();
        text_runs.push(BatchedTextRun {
            line: txt_line,
            start_col: txt_start,
            text: SharedString::from(txt_buf),
            font_size,
            style: TextRun {
                len: txt_len,
                font: txt_font,
                color: txt_color,
                background_color: None,
                underline: txt_underline,
                strikethrough: txt_strikethrough,
            },
            glyph_cells: Some(1),
        });
    }

    GridLayout {
        bg_rects,
        text_runs,
        cursor,
        failed_lines,
    }
}

/// Beside the text while there is padding for it, else over the edge of the first cell.
fn failed_mark_bounds(
    line: i32,
    origin: Point<Pixels>,
    line_height: Pixels,
    padding: Pixels,
) -> Bounds<Pixels> {
    let x = origin.x - padding.min(px(6.));
    let y = origin.y + line_height * line as f32;
    Bounds::new(Point::new(x, y), size(px(2.), line_height))
}

impl IntoElement for TerminalElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = LayoutState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> LayoutState {
        let term_font = font(terminal_font_family(cx));
        let font_size = px(Preferences::terminal_font_size(cx));
        let colors = TerminalColors::current(cx);
        let font_id = window.text_system().resolve_font(&term_font);
        let cell_width = window
            .text_system()
            .advance(font_id, font_size, 'm')
            .map(|s| s.width)
            .unwrap_or(px(8.0));
        let line_height = font_size * Preferences::terminal_line_height(cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        if bounds.size.width.as_f32() > 0.0 && bounds.size.height.as_f32() > 0.0 {
            let cols = (bounds.size.width / cell_width).floor() as u16;
            let rows = (bounds.size.height / line_height).floor() as u16;
            let cols = cols.max(1);
            let rows = rows.max(1);

            self.view.update(cx, |view, cx| {
                view.last_element_bounds = Some(bounds);
                view.last_cell_size = Some((cell_width, line_height));

                let new_size = (rows, cols);
                // Dragging a border of the grid changes many sizes per frame: the shells
                // hear of the last one, when gpui draws again after the drag.
                let is_dragging = view.is_in_grid && cx.has_active_drag();
                if view.last_size != Some(new_size) && !is_dragging {
                    view.last_size = Some(new_size);
                    let shell = view.shell.clone();
                    cx.spawn(async move |_, _| {
                        shell.resize(rows, cols).await;
                    })
                    .detach();
                }
            });
        }

        // The cache lookup needs `&mut view` and the shaping needs `&mut Window`,
        // so on a miss the grid is built inside `update`, shaped out here and
        // stored back. See [`CachedGrid`].
        enum GridSource {
            Cached(Rc<CachedGrid>),
            Fresh(GridLayout),
        }

        struct Prepared {
            source: GridSource,
            version: u64,
            selection_range: Option<GridSelectionRange>,
            search_matches: Vec<GridSelectionRange>,
            current_match: Option<GridSelectionRange>,
            total_cols: usize,
            display_offset: usize,
            history_size: usize,
            rows: usize,
        }

        let generation = crate::theme::generation();
        let prepared = self.view.update(cx, |view, cx| {
            let snapshot = view.last_snapshot.as_ref()?;
            let version = view.snapshot_version;

            // The cache bakes resolved colours, so a theme switch must drop it.
            // A change of font, size or scheme drops it from the view, which
            // watches the preferences.
            let source = match &view.cached_grid {
                Some((v, g, cached)) if *v == version && *g == generation => {
                    GridSource::Cached(cached.clone())
                }
                _ => {
                    let highlights = highlighter(cx).map(|words| words.ranges(snapshot));
                    let highlights = highlights.unwrap_or_default();
                    GridSource::Fresh(layout_grid(
                        snapshot,
                        &highlights,
                        &term_font,
                        font_size,
                        &colors,
                    ))
                }
            };

            Some(Prepared {
                source,
                version,
                selection_range: view.selection.as_ref().and_then(|sel| sel.range),
                search_matches: snapshot.search_matches.clone(),
                current_match: snapshot.current_match,
                total_cols: snapshot.cols as usize,
                display_offset: snapshot.display_offset,
                history_size: snapshot.history_size,
                rows: snapshot.rows as usize,
            })
        });

        let Some(prepared) = prepared else {
            return LayoutState {
                cell_width,
                line_height,
                font_size,
                term_font,
                colors,
                hitbox,
                cached: Rc::new(CachedGrid {
                    bg_rects: vec![],
                    shaped_runs: vec![],
                    cursor: None,
                    failed_lines: vec![],
                }),
                selection_range: None,
                search_matches: Vec::new(),
                current_match: None,
                total_cols: 80,
                display_offset: 0,
                history_size: 0,
                rows: 0,
            };
        };
        let Prepared {
            source,
            version,
            selection_range,
            search_matches,
            current_match,
            total_cols,
            display_offset,
            history_size,
            rows,
        } = prepared;

        let cached = match source {
            GridSource::Cached(cached) => cached,
            GridSource::Fresh(grid) => {
                let previous = self
                    .view
                    .update(cx, |view, _| std::mem::take(&mut view.shaped_lines));
                let mut current = ShapedLines::default();
                // Runs of plain spaces with no underline/strikethrough draw nothing,
                // so skip shaping and emitting them. Terminals are mostly blank, so
                // this drops the bulk of the screen. Positions are absolute via
                // `start_col`, so dropping blank runs shifts nothing.
                let shaped_runs = grid
                    .text_runs
                    .iter()
                    .filter(|run| {
                        !(run.style.underline.is_none()
                            && run.style.strikethrough.is_none()
                            && run.text.bytes().all(|b| b == b' '))
                    })
                    .map(|run| {
                        let force_w = run.glyph_cells.map(|cells| cell_width * f32::from(cells));
                        // A run repeated on screen is shaped once.
                        let shaped = match current.get(run) {
                            Some(shaped) => shaped,
                            None => {
                                let shaped = previous.get(run).unwrap_or_else(|| {
                                    window.text_system().shape_line(
                                        run.text.clone(),
                                        run.font_size,
                                        std::slice::from_ref(&run.style),
                                        force_w,
                                    )
                                });
                                current.insert(run, shaped.clone());
                                shaped
                            }
                        };
                        ShapedRun {
                            line: run.line,
                            start_col: run.start_col,
                            shaped,
                        }
                    })
                    .collect();
                // The terminal block fills the pane under the element, so the
                // default background's runs would double it.
                let bg_rects: Vec<LayoutRect> = grid
                    .bg_rects
                    .into_iter()
                    .filter(|r| r.color != colors.bg)
                    .collect();
                let cached = Rc::new(CachedGrid {
                    bg_rects,
                    shaped_runs,
                    cursor: grid.cursor,
                    failed_lines: grid.failed_lines,
                });
                self.view.update(cx, |view, _cx| {
                    view.cached_grid = Some((version, generation, cached.clone()));
                    view.shaped_lines = current;
                });
                cached
            }
        };

        LayoutState {
            cell_width,
            line_height,
            font_size,
            term_font,
            colors,
            hitbox,
            cached,
            selection_range,
            search_matches,
            current_match,
            total_cols,
            display_offset,
            history_size,
            rows,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        layout: &mut LayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Nothing is stored for the hovered link: it follows from the pointer,
        // the held modifiers and the snapshot, so it is worked out per frame.
        // The listeners below repaint when their own answer differs from it.
        let hovered_link = hovered_link(
            self.view.read(cx),
            &layout.hitbox,
            window.mouse_position(),
            window.modifiers(),
            window,
        );
        let painted_link = hovered_link.as_ref().map(|link| link.range);

        // Register global drag handlers so selection extends outside the element bounds.
        let view_for_move = self.view.downgrade();
        let view_for_up = self.view.downgrade();
        let view_for_modifiers = self.view.downgrade();
        let hitbox_for_move = layout.hitbox.clone();
        let hitbox_for_modifiers = layout.hitbox.clone();

        // Pressing or letting go of Cmd/Ctrl with the pointer at rest.
        window.on_modifiers_changed(move |event, window, cx| {
            let Some(view) = view_for_modifiers.upgrade() else {
                return;
            };
            repaint_if_link_changed(
                &view,
                &hitbox_for_modifiers,
                painted_link,
                window.mouse_position(),
                event.modifiers,
                window,
                cx,
            );
        });

        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let Some(view) = view_for_move.upgrade() else {
                return;
            };
            if event.pressed_button.is_none() {
                repaint_if_link_changed(
                    &view,
                    &hitbox_for_move,
                    painted_link,
                    event.position,
                    event.modifiers,
                    window,
                    cx,
                );
                return;
            }
            // A scrollbar drag takes priority and keeps tracking even when the
            // pointer leaves the element bounds; it works regardless of focus.
            if view.read(cx).is_scrollbar_dragging() {
                if event.pressed_button == Some(MouseButton::Left) {
                    view.update(cx, |view, cx| view.scrollbar_drag_move(event.position, cx));
                }
                return;
            }
            if event.pressed_button != Some(MouseButton::Left) {
                return;
            }
            if !view.read(cx).focus_handle.is_focused(window) {
                return;
            }
            view.update(cx, |view, cx| {
                if view.is_link_click {
                    return;
                }
                let Some(bounds) = view.last_element_bounds else {
                    return;
                };
                let Some((cell_width, line_height)) = view.last_cell_size else {
                    return;
                };
                if view.report_mouse_drag(event, cx) {
                    return;
                }
                let display_offset = view
                    .last_snapshot
                    .as_ref()
                    .map(|s| s.display_offset)
                    .unwrap_or(0);
                let (abs_point, side) = pixel_to_grid(
                    event.position,
                    bounds,
                    cell_width,
                    line_height,
                    display_offset,
                );

                if view.is_selecting {
                    // Track the cursor so the autoscroll timer can keep scrolling
                    // even when the mouse is held still past an edge.
                    view.set_drag_position(event.position);
                    view.update_selection_head(abs_point, side, cx);
                }
            });
        });

        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let Some(view) = view_for_up.upgrade() else {
                return;
            };
            // This listener sees every release in the window. Only the one that
            // ends a press the remote app was told about is reported to it.
            if view.update(cx, |view, cx| view.report_mouse_release(event, cx)) {
                return;
            }
            if event.button != MouseButton::Left {
                return;
            }
            // Finish a scrollbar drag before falling through to selection handling.
            if view.update(cx, |view, _| view.end_scrollbar_drag()) {
                return;
            }
            view.update(cx, |view, cx| {
                if std::mem::take(&mut view.is_link_click) {
                    return;
                }
                view.end_selection(cx);
            });
        });

        // The terminal block under the element already paints the pane.

        let origin = bounds.origin;
        let cell_width = layout.cell_width;
        let line_height = layout.line_height;

        for rect in &layout.cached.bg_rects {
            let x = origin.x + cell_width * rect.start_col as f32;
            let y = origin.y + line_height * rect.line as f32;
            let w = cell_width * rect.num_cells as f32;
            window.paint_quad(fill(
                Bounds::new(Point::new(x, y), size(w, line_height)),
                rect.color,
            ));
        }

        // Highlights are painted over the cell backgrounds and under the text, so
        // the text stays readable. The selection goes first: a scheme's own
        // selection colour is opaque and would hide the search hits under it.
        // The hits are see-through, so they still show on top of a selection.
        if let Some(range) = &layout.selection_range {
            let selection = layout
                .colors
                .selection
                .unwrap_or_else(flint_theme::terminal_selection);
            paint_range(range, selection, origin, layout, window);
        }

        for range in layout.search_matches.iter() {
            // The stepped-to hit is in this list too; painting it twice would
            // stack the two alphas into a colour neither of them describes.
            if Some(*range) == layout.current_match {
                continue;
            }
            paint_range(range, flint_theme::search_hit(), origin, layout, window);
        }

        if let Some(range) = &layout.current_match {
            paint_range(
                range,
                flint_theme::search_hit_active(),
                origin,
                layout,
                window,
            );
        }

        // Text runs were shaped in prepaint and are only positioned here.
        for run in &layout.cached.shaped_runs {
            let x = origin.x + cell_width * run.start_col as f32;
            let y = origin.y + line_height * run.line as f32;
            let _ = run.shaped.paint(
                Point::new(x, y),
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }

        let padding = px(Preferences::terminal_padding(cx));
        for line in &layout.cached.failed_lines {
            let mark = failed_mark_bounds(*line, origin, line_height, padding);
            window.paint_quad(fill(mark, cx.theme().danger));
        }

        if let Some(link) = &hovered_link {
            paint_link_underline(&link.range, origin, layout, window);
            window.set_cursor_style(CursorStyle::PointingHand, &layout.hitbox);
        }

        let cursor_bounds = layout.cached.cursor.as_ref().map(|cur| {
            let x = origin.x + cell_width * cur.col as f32;
            let y = origin.y + line_height * cur.line as f32;
            Bounds::new(Point::new(x, y), size(cell_width, line_height))
        });

        let is_focused = self.view.read(cx).focus_handle.is_focused(window);
        let (shape, is_blink_hidden, is_bell_flashing) = {
            let view = self.view.read(cx);
            (
                cursor_shape(view.shell.app_cursor_shape(), cx),
                view.is_cursor_blink_hidden,
                view.is_bell_flashing,
            )
        };
        self.view
            .update(cx, |view, _| view.was_painted_focused = is_focused);
        let is_cursor_drawn = is_focused && !is_blink_hidden;
        let cursor = layout.cached.cursor.as_ref().zip(cursor_bounds);
        let themed_cursor = flint_theme::terminal_cursor();
        if let Some((cur, cur_bounds)) = cursor.filter(|_| !is_focused) {
            // Keys do not go to this terminal: a hollow cursor, as other
            // terminals draw it. The character under it is already painted.
            let color = themed_cursor.unwrap_or(cur.fg_under);
            window.paint_quad(outline(cur_bounds, color, BorderStyle::Solid));
        }

        if let Some((cur, cur_bounds)) =
            cursor.filter(|_| is_cursor_drawn && shape != TerminalCursorShape::Block)
        {
            let thickness = px(2.);
            let bar = if shape == TerminalCursorShape::Underline {
                Bounds::new(
                    Point::new(cur_bounds.origin.x, cur_bounds.bottom() - thickness),
                    size(cur_bounds.size.width, thickness),
                )
            } else {
                Bounds::new(cur_bounds.origin, size(thickness, cur_bounds.size.height))
            };
            window.paint_quad(fill(bar, themed_cursor.unwrap_or(cur.fg_under)));
        }

        if let Some((cur, cur_bounds)) =
            cursor.filter(|_| is_cursor_drawn && shape == TerminalCursorShape::Block)
        {
            // Block cursor: fill in fg color, draw character in bg color (swap).
            window.paint_quad(fill(cur_bounds, themed_cursor.unwrap_or(cur.fg_under)));

            let cursor_style = TextRun {
                len: cur.text_under.len(),
                font: layout.term_font.clone(),
                color: cur.bg_under,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window.text_system().shape_line(
                cur.text_under.clone(),
                layout.font_size,
                std::slice::from_ref(&cursor_style),
                None,
            );
            let _ = shaped.paint(
                cur_bounds.origin,
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }

        if is_bell_flashing {
            window.paint_quad(fill(bounds, layout.colors.fg.opacity(0.12)));
        }

        // IME composition overlay: the marked text at the cursor, underlined.
        let marked = self.view.read(cx).marked_text.clone();
        if let Some(marked) = marked {
            let cursor_pos = layout
                .cached
                .cursor
                .as_ref()
                .map(|c| (c.line, c.col))
                .unwrap_or((0, 0));
            let pos = Point::new(
                origin.x + cell_width * cursor_pos.1 as f32,
                origin.y + line_height * cursor_pos.0 as f32,
            );

            let marked_style = TextRun {
                len: marked.len(),
                font: layout.term_font.clone(),
                color: layout.colors.fg,
                background_color: None,
                underline: Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(layout.colors.fg),
                    wavy: false,
                }),
                strikethrough: None,
            };
            // No forced cell width: a wide (CJK) character keeps its own
            // advance, and the background is as wide as the shaped text.
            let shaped = window.text_system().shape_line(
                SharedString::from(marked),
                layout.font_size,
                std::slice::from_ref(&marked_style),
                None,
            );
            window.paint_quad(fill(
                Bounds::new(pos, size(shaped.width, line_height)),
                layout.colors.bg,
            ));
            let _ = shaped.paint(pos, line_height, TextAlign::Left, None, window, cx);
        }

        // Scrollbar: in the padding beside the text, shown whenever there is
        // scrollback. Hit-testing for the drag lives in TerminalView's mouse
        // handlers.
        if layout.history_size > 0 {
            let track_color = cx.theme().scrollbar;
            let thumb_color = cx.theme().scrollbar_thumb;

            let margin = px(2.0); // inset from the edges
            let width = px(6.0);
            let radius = width * 0.5; // pill ends

            let padding = px(Preferences::terminal_padding(cx));
            let beside = padding.min(width + margin);
            let track_x = bounds.origin.x + bounds.size.width - width - margin + beside;
            let track_y = bounds.origin.y + margin;
            let track_h = (bounds.size.height - margin * 2.0).max(px(0.0));

            window.paint_quad(
                fill(
                    Bounds::new(Point::new(track_x, track_y), size(width, track_h)),
                    track_color,
                )
                .corner_radii(radius),
            );

            // Thumb sized to the visible fraction, with a floor so it stays grabbable
            // on long scrollback. The top is placed along the remaining travel.
            let total = (layout.history_size + layout.rows) as f32;
            let viewport = layout.rows as f32;
            let thumb_frac = (viewport / total).clamp(0.05, 1.0);
            let offset_frac = layout.display_offset as f32 / total;
            let top_frac = (1.0 - offset_frac - thumb_frac).clamp(0.0, 1.0 - thumb_frac);

            let min_thumb = px(24.0).min(track_h);
            let thumb_h = (track_h * thumb_frac).max(min_thumb);
            let travel = (track_h - thumb_h).max(px(0.0));
            let denom = (1.0 - thumb_frac).max(f32::EPSILON);
            let thumb_y = track_y + travel * (top_frac / denom).clamp(0.0, 1.0);

            window.paint_quad(
                fill(
                    Bounds::new(Point::new(track_x, thumb_y), size(width, thumb_h)),
                    thumb_color,
                )
                .corner_radii(radius),
            );

            // The clickable band is wider than the painted bar: a few pixels to
            // its left, the right margin and the view's side padding out to the
            // window edge, and the full height, so the thin bar is easy to grab.
            let grab_pad = px(4.0);
            self.view.update(cx, |view, _| {
                view.scrollbar_geom = Some(ScrollbarGeom {
                    hit_x0: track_x - grab_pad,
                    hit_x1: bounds.origin.x + bounds.size.width + padding,
                    hit_y0: bounds.origin.y,
                    hit_y1: bounds.origin.y + bounds.size.height,
                    track_y,
                    track_h,
                    thumb_y,
                    thumb_h,
                    history_size: layout.history_size,
                });
            });
        } else {
            self.view.update(cx, |view, _| view.scrollbar_geom = None);
        }

        let focus_handle = self.view.read(cx).focus_handle.clone();
        let input_handler = TerminalInputHandler {
            view: self.view.downgrade(),
            cursor_bounds,
        };
        window.handle_input(&focus_handle, input_handler, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::TerminalScheme;

    fn snapshot_of(row: Vec<SnapshotCell>) -> TermSnapshot {
        TermSnapshot {
            rows: 1,
            cols: row.len() as u16,
            cells: vec![row],
            is_row_wrapped: vec![false],
            cursor: (0, 0),
            cursor_visible: false,
            alt_screen: false,
            bracketed_paste: false,
            is_app_cursor: false,
            is_alternate_scroll: true,
            mouse_mode: Default::default(),
            display_offset: 0,
            history_size: 0,
            selection: None,
            search_matches: Vec::new(),
            current_match: None,
        }
    }

    #[test]
    fn a_point_outside_the_grid_is_pulled_onto_its_edge() {
        let inside = GridPoint { line: 3, column: 7 };
        assert_eq!(clamp_to_grid(inside, 24, 80), inside);
        assert_eq!(
            clamp_to_grid(
                GridPoint {
                    line: 30,
                    column: 200
                },
                24,
                80
            ),
            GridPoint {
                line: 23,
                column: 79
            }
        );
        assert_eq!(
            clamp_to_grid(
                GridPoint {
                    line: -2,
                    column: 0
                },
                24,
                80
            ),
            GridPoint { line: 0, column: 0 }
        );
        assert_eq!(
            clamp_to_grid(GridPoint { line: 1, column: 1 }, 0, 0),
            GridPoint { line: 0, column: 0 }
        );
    }

    #[test]
    fn utf16_offsets_are_turned_into_byte_offsets() {
        // One UTF-16 unit and three bytes per character.
        assert_eq!(utf16_to_byte_offset("日本語", 0), 0);
        assert_eq!(utf16_to_byte_offset("日本語", 1), 3);
        assert_eq!(utf16_to_byte_offset("日本語", 3), 9);
        assert_eq!(utf16_to_byte_offset("日本語", 10), 9);
        // An emoji is two UTF-16 units and four bytes.
        assert_eq!(utf16_to_byte_offset("a😀b", 1), 1);
        assert_eq!(utf16_to_byte_offset("a😀b", 2), 1);
        assert_eq!(utf16_to_byte_offset("a😀b", 3), 5);
        assert_eq!(utf16_len("a😀b"), 4);
    }

    /// Where each run starts, its text and its glyph step.
    fn runs_of(line: &str) -> Vec<(i32, String, Option<u8>)> {
        let mut emulator = flint_core::term_emulator::TermEmulator::new(1, 40);
        emulator.advance(line.as_bytes());
        let colors = TerminalColors::for_scheme(TerminalScheme::Andromeda);
        layout_grid(
            &emulator.snapshot(),
            &[],
            &gpui::font("Menlo"),
            px(13.),
            &colors,
        )
        .text_runs
        .into_iter()
        .map(|run| {
            assert_eq!(run.style.len, run.text.len());
            (
                run.start_col,
                run.text.trim_end().to_string(),
                run.glyph_cells,
            )
        })
        .filter(|(_, text, _)| !text.is_empty())
        .collect()
    }

    fn run(start_col: i32, text: &str, glyph_cells: Option<u8>) -> (i32, String, Option<u8>) {
        (start_col, text.to_string(), glyph_cells)
    }

    #[test]
    fn a_letter_with_a_mark_is_a_run_of_its_own_and_the_text_after_it_keeps_its_column() {
        assert_eq!(
            runs_of("мои\u{306} файл"),
            [
                run(0, "мо", Some(1)),
                run(2, "и\u{306}", None),
                run(3, " файл", Some(1)),
            ]
        );
        // Plain text is still one run.
        assert_eq!(runs_of("мой файл"), [run(0, "мой файл", Some(1))]);
    }

    #[test]
    fn the_parts_of_one_emoji_are_drawn_together_in_the_first_cells() {
        assert_eq!(
            runs_of("\u{1F469}\u{200D}\u{1F4BB}x"),
            [
                run(0, "\u{1F469}\u{200D}\u{1F4BB}", Some(2)),
                run(4, "x", Some(1)),
            ]
        );
        assert_eq!(
            runs_of("\u{1F937}\u{1F3FD}\u{200D}\u{2642}\u{FE0F}!"),
            [
                run(0, "\u{1F937}\u{1F3FD}\u{200D}\u{2642}\u{FE0F}", Some(2)),
                run(5, "!", Some(1)),
            ]
        );
        // Two emoji side by side stay two, and a joiner between letters joins nothing.
        assert_eq!(
            runs_of("\u{1F600}\u{1F600}"),
            [run(0, "\u{1F600}", Some(2)), run(2, "\u{1F600}", Some(2)),]
        );
        assert_eq!(
            runs_of("\u{645}\u{200D}\u{6CC}"),
            [run(0, "\u{645}\u{200D}", None), run(1, "\u{6CC}", Some(1)),]
        );
    }

    #[test]
    fn the_block_cursor_draws_the_letter_with_its_mark() {
        let mut emulator = flint_core::term_emulator::TermEmulator::new(1, 10);
        emulator.advance("и\u{306}\r".as_bytes());
        let colors = TerminalColors::for_scheme(TerminalScheme::Andromeda);
        let grid = layout_grid(
            &emulator.snapshot(),
            &[],
            &gpui::font("Menlo"),
            px(13.),
            &colors,
        );
        assert_eq!(grid.cursor.unwrap().text_under.as_ref(), "и\u{306}");
    }

    #[test]
    fn a_failed_command_is_marked_beside_its_prompt_and_moves_no_text() {
        let grid_of = |code: &str| {
            let mut emulator = flint_core::term_emulator::TermEmulator::new(4, 20);
            let prompt = "\x1b]133;A\x07$ \x1b]133;B\x07";
            let output = format!("{prompt}ls\r\n\x1b]133;C\x07x\r\n\x1b]133;D;{code}\x07{prompt}");
            emulator.advance(output.as_bytes());
            let colors = TerminalColors::for_scheme(TerminalScheme::Andromeda);
            layout_grid(
                &emulator.snapshot(),
                &[],
                &gpui::font("Menlo"),
                px(13.),
                &colors,
            )
        };
        let (failed, fine) = (grid_of("1"), grid_of("0"));
        assert_eq!(failed.failed_lines, [0]);
        assert!(fine.failed_lines.is_empty());
        let places = |grid: &GridLayout| {
            grid.text_runs
                .iter()
                .map(|run| (run.line, run.start_col, run.text.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(places(&failed), places(&fine));

        let origin = Point::new(px(100.), px(50.));
        for (padding, x) in [(0., 100.), (4., 96.), (24., 94.)] {
            let mark = failed_mark_bounds(2, origin, px(10.), px(padding));
            assert_eq!(mark.origin, Point::new(px(x), px(70.)));
            assert_eq!(mark.size, size(px(2.), px(10.)));
        }
    }

    /// bash and zsh show pasted text in reverse video. With default colours
    /// it must not join the run of the prompt before it and take its colour.
    #[test]
    fn reverse_video_text_is_not_drawn_in_the_colour_of_the_text_before_it() {
        let plain = |c| SnapshotCell {
            c,
            ..Default::default()
        };
        let pasted = |c| SnapshotCell {
            c,
            inverse: true,
            ..Default::default()
        };
        let snapshot = snapshot_of(vec![plain('$'), plain(' '), pasted('l'), pasted('s')]);
        let colors = TerminalColors::for_scheme(TerminalScheme::Andromeda);

        let grid = layout_grid(&snapshot, &[], &gpui::font("Menlo"), px(13.), &colors);

        let runs: Vec<(&str, Hsla)> = grid
            .text_runs
            .iter()
            .map(|run| (run.text.as_ref(), run.style.color))
            .collect();
        assert_eq!(runs, [("$ ", colors.fg), ("ls", colors.bg)]);
        // The highlight behind the pasted text is the text colour.
        let highlight = grid
            .bg_rects
            .iter()
            .find(|rect| rect.start_col == 2)
            .unwrap();
        assert_eq!((highlight.num_cells, highlight.color), (2, colors.fg));
    }

    #[test]
    fn highlighted_words_change_only_the_colour_of_their_own_text() {
        let rule = |pattern: &str, color| HighlightRule {
            pattern: pattern.into(),
            color,
        };
        let rules = [
            rule("not ok|日本", HighlightColor::Red),
            rule("ok", HighlightColor::Green),
        ];
        let colors = TerminalColors::for_scheme(TerminalScheme::Andromeda);
        let (red, green) = (colors.ansi(1), colors.ansi(2));
        let grid_of = |rules: &[HighlightRule], line: &str| {
            let mut emulator = flint_core::term_emulator::TermEmulator::new(1, 20);
            emulator.advance(line.as_bytes());
            let snapshot = emulator.snapshot();
            let highlights = Highlighter::new(rules).ranges(&snapshot);
            layout_grid(
                &snapshot,
                &highlights,
                &gpui::font("Menlo"),
                px(13.),
                &colors,
            )
        };
        let runs = |line: &str| {
            let runs = grid_of(&rules, line).text_runs.into_iter();
            runs.map(|run| (run.start_col, run.text.trim().to_string(), run.style.color))
                .filter(|(_, text, _)| !text.is_empty())
                .collect::<Vec<_>>()
        };
        let part = |start_col, text: &str, color| (start_col, text.to_string(), color);

        // The later rule wins where both match.
        assert_eq!(
            runs("is not ok!"),
            [
                part(0, "is", colors.fg),
                part(3, "not", red),
                part(7, "ok", green),
                part(9, "!", colors.fg),
            ]
        );
        assert_eq!(
            runs("日本x"),
            [
                part(0, "日", red),
                part(2, "本", red),
                part(4, "x", colors.fg)
            ]
        );
        // Its own colour gives way, reverse video stays as it is.
        assert_eq!(runs("\x1b[34mok"), [part(0, "ok", green)]);
        assert_eq!(runs("\x1b[7mok"), [part(0, "ok", colors.bg)]);

        // The ground and the cursor on a coloured letter are as without rules.
        let line = "\x1b[44mok\x1b[2D";
        let (with, without) = (grid_of(&rules, line), grid_of(&[], line));
        assert_eq!(with.text_runs[0].style.color, green);
        let grounds = |grid: &GridLayout| {
            let rects = grid.bg_rects.iter();
            rects
                .map(|r| (r.start_col, r.num_cells, r.color))
                .collect::<Vec<_>>()
        };
        assert_eq!(grounds(&with), grounds(&without));
        assert_eq!(
            with.cursor.unwrap().fg_under,
            without.cursor.unwrap().fg_under
        );
    }
}
