//! What the shell prints, and how it reaches the screen. A command says what it prints as a [`Doc`]:
//! lines, prose that wraps, tables and small drawings (a sparkline), in the terminal's palette. The
//! doc is painted with ratatui into a [`Buffer`] as wide as the screen, then each row is written as
//! escape codes, the way any program prints to a terminal. Player names and app links are terminal
//! hyperlinks (OSC 8): the pane opens them in the app, and iTerm or Ghostty open the page.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// A run of text in one look, maybe a link.
#[derive(Debug, Clone, PartialEq)]
pub struct Seg {
    pub text: String,
    pub style: Style,
    pub link: Option<String>,
}

impl Seg {
    pub fn new(text: impl Into<String>, style: Style) -> Self {
        Seg {
            text: text.into(),
            style,
            link: None,
        }
    }

    /// Links the text. A link is written inside an escape sequence (OSC 8), so one holding a
    /// control character, which could end that sequence early, is dropped: the text shows unlinked.
    pub fn linked(mut self, link: Option<String>) -> Self {
        self.link = link.filter(|l| !l.chars().any(char::is_control));
        self
    }

    pub fn width(&self) -> usize {
        self.text.width()
    }
}

/// The looks the shell prints in. They name the terminal's own palette, so the pane's theme (or
/// your terminal's) decides what each one looks like.
pub mod tone {
    use super::*;

    pub fn plain() -> Style {
        Style::default()
    }
    /// The quiet tone of notes and units (the theme's third text tone).
    pub fn dim() -> Style {
        Style::default().fg(Color::DarkGray)
    }
    /// Between plain and dim (the theme's second text tone).
    pub fn mid() -> Style {
        Style::default().fg(Color::Gray)
    }
    pub fn up() -> Style {
        Style::default().fg(Color::Green)
    }
    pub fn down() -> Style {
        Style::default().fg(Color::Red)
    }
    pub fn warn() -> Style {
        Style::default().fg(Color::Yellow)
    }
    pub fn live() -> Style {
        Style::default().fg(Color::Magenta)
    }
    /// The theme's accent: folders, the prompt's place, code.
    pub fn acc() -> Style {
        Style::default().fg(Color::Cyan)
    }
    pub fn bold() -> Style {
        Style::default().add_modifier(Modifier::BOLD)
    }
}

pub fn plain(t: impl Into<String>) -> Seg {
    Seg::new(t, tone::plain())
}
pub fn dim(t: impl Into<String>) -> Seg {
    Seg::new(t, tone::dim())
}
pub fn mid(t: impl Into<String>) -> Seg {
    Seg::new(t, tone::mid())
}
pub fn up(t: impl Into<String>) -> Seg {
    Seg::new(t, tone::up())
}
pub fn down(t: impl Into<String>) -> Seg {
    Seg::new(t, tone::down())
}
pub fn warn(t: impl Into<String>) -> Seg {
    Seg::new(t, tone::warn())
}
pub fn live(t: impl Into<String>) -> Seg {
    Seg::new(t, tone::live())
}
pub fn acc(t: impl Into<String>) -> Seg {
    Seg::new(t, tone::acc())
}
pub fn bold(t: impl Into<String>) -> Seg {
    Seg::new(t, tone::bold())
}

/// A drawing a command paints itself (a sparkline), `height` rows tall.
pub type Draw = Box<dyn Fn(Rect, &mut Buffer)>;

/// One piece of what a command prints.
pub enum Block {
    /// One line. Longer than the screen, it runs on to the next row, as a terminal wraps a line.
    Line(Vec<Seg>),
    /// Prose: words wrap at the screen's edge, every row `indent` cells in.
    Para { segs: Vec<Seg>, indent: u16 },
    /// Rows of cells in columns, `indent` cells in, two cells between columns. A column fits its
    /// widest cell; on a narrow screen the widest columns give way and their cells end in "…".
    Table(Table),
    /// A drawing of its own, `height` rows tall, from `indent` cells in.
    Draw {
        height: u16,
        indent: u16,
        draw: Draw,
    },
}

#[derive(Default)]
pub struct Table {
    pub head: Option<Vec<String>>,
    /// Columns whose cells sit against their right edge (numbers).
    pub right: Vec<bool>,
    pub rows: Vec<Vec<Vec<Seg>>>,
    pub indent: u16,
}

impl Table {
    /// A table with headings; a heading that starts with ">" sits its column to the right.
    pub fn headed(head: &[&str]) -> Self {
        Table {
            right: head.iter().map(|h| h.starts_with('>')).collect(),
            head: Some(
                head.iter()
                    .map(|h| h.trim_start_matches('>').to_string())
                    .collect(),
            ),
            rows: vec![],
            indent: 2,
        }
    }

    pub fn plain() -> Self {
        Table {
            indent: 2,
            ..Default::default()
        }
    }

    pub fn row(mut self, cells: Vec<Vec<Seg>>) -> Self {
        self.rows.push(cells);
        self
    }
}

pub type Doc = Vec<Block>;

/// A line of output.
pub fn line(segs: Vec<Seg>) -> Block {
    Block::Line(segs)
}

/// What went wrong, in a shell's way: "cd: no such place: /x".
pub fn err(cmd: &str, msg: impl Into<String>) -> Block {
    Block::Line(vec![
        down(format!("{cmd}:")),
        plain(format!(" {}", msg.into())),
    ])
}

/// A quiet line two cells in.
pub fn note(msg: impl Into<String>) -> Block {
    Block::Line(vec![dim(format!("  {}", msg.into()))])
}

/// A link inside the app, as the screen prints it: the app's address with this path.
pub fn app_link(origin: &str, path: &str) -> String {
    format!("{}{}", origin.trim_end_matches('/'), path)
}

// ---------------------------------------------------------------------------
// Painting a doc into a buffer
// ---------------------------------------------------------------------------

/// A painted doc: the cells, and where its links are (row, first cell, past the last, address).
pub struct Canvas {
    pub buf: Buffer,
    pub links: Vec<(u16, u16, u16, String)>,
}

impl Canvas {
    pub fn height(&self) -> u16 {
        self.buf.area.height
    }
}

/// Paints `doc` as wide as `width`.
pub fn paint(doc: &[Block], width: u16) -> Canvas {
    let width = width.max(8);
    let heights: Vec<u16> = doc.iter().map(|b| height(b, width)).collect();
    let total: u16 = heights.iter().fold(0u16, |a, h| a.saturating_add(*h));
    let mut canvas = Canvas {
        buf: Buffer::empty(Rect::new(0, 0, width, total)),
        links: vec![],
    };
    let mut y = 0u16;
    for (b, h) in doc.iter().zip(heights) {
        draw(b, &mut canvas, y, width);
        y = y.saturating_add(h);
    }
    canvas
}

/// How many rows each block of `doc` takes at `width`, as [`paint`] lays them out.
pub fn heights(doc: &[Block], width: u16) -> Vec<u16> {
    let width = width.max(8);
    doc.iter().map(|b| height(b, width)).collect()
}

fn height(b: &Block, width: u16) -> u16 {
    match b {
        Block::Line(segs) => line_rows(segs, width),
        Block::Para { segs, indent } => para_layout(segs, width, *indent).len().max(1) as u16,
        Block::Table(t) => (t.rows.len() + usize::from(t.head.is_some())) as u16,
        Block::Draw { height, .. } => *height,
    }
}

fn line_rows(segs: &[Seg], width: u16) -> u16 {
    walk_line(segs, width, |_, _, _, _| {}).0 + 1
}

/// Where the next character after `segs` goes, as (row, column), when they are drawn as one line
/// `width` wide: the prompt's caret.
pub fn line_end(segs: &[Seg], width: u16) -> (u16, u16) {
    let width = width.max(8);
    let (y, x) = walk_line(segs, width, |_, _, _, _| {});
    if x >= width {
        (y + 1, 0)
    } else {
        (y, x)
    }
}

/// Places a line's characters as a terminal wraps them: a wide character that would straddle the
/// edge starts the next row whole. Calls `at` with each one's (column, row) and returns the
/// (row, column) the walk ended on.
fn walk_line(segs: &[Seg], width: u16, mut at: impl FnMut(u16, u16, &str, &Seg)) -> (u16, u16) {
    let (mut x, mut y) = (0u16, 0u16);
    for seg in segs {
        for g in seg.text.graphemes(true) {
            let w = g.width() as u16;
            if w == 0 {
                continue;
            }
            if x + w > width {
                x = 0;
                y += 1;
            }
            at(x, y, g, seg);
            x += w;
        }
    }
    (y, x)
}

/// Puts one grapheme-sized piece of text at (x, y); its width in cells.
fn put(
    canvas: &mut Canvas,
    x: u16,
    y: u16,
    text: &str,
    style: Style,
    link: Option<&String>,
) -> u16 {
    let w = text.width() as u16;
    if w == 0 {
        return 0;
    }
    // Nothing is drawn past the canvas's edge, and no link is kept there.
    if x.saturating_add(w) > canvas.buf.area.width || y >= canvas.buf.area.height {
        return w;
    }
    canvas.buf.set_stringn(x, y, text, w as usize, style);
    if let Some(l) = link {
        // Runs of the same link on a row join into one.
        match canvas.links.last_mut() {
            Some((ly, _, end, url)) if *ly == y && *end == x && url == l => *end = x + w,
            _ => canvas.links.push((y, x, x + w, l.clone())),
        }
    }
    w
}

fn draw(b: &Block, canvas: &mut Canvas, top: u16, width: u16) {
    match b {
        Block::Line(segs) => {
            walk_line(segs, width, |x, y, s, seg| {
                put(canvas, x, top + y, s, seg.style, seg.link.as_ref());
            });
        }
        Block::Para { segs, indent } => {
            for (i, row) in para_layout(segs, width, *indent).into_iter().enumerate() {
                let mut x = *indent;
                for seg in row {
                    for g in seg.text.graphemes(true) {
                        x += put(canvas, x, top + i as u16, g, seg.style, seg.link.as_ref());
                    }
                }
            }
        }
        Block::Table(t) => draw_table(t, canvas, top, width),
        Block::Draw {
            height,
            indent,
            draw,
        } => {
            let area = Rect::new(*indent, top, width.saturating_sub(*indent), *height);
            draw(area, &mut canvas.buf);
        }
    }
}

/// Prose broken into rows: each row is the segments on it, words kept whole where they fit.
fn para_layout(segs: &[Seg], width: u16, indent: u16) -> Vec<Vec<Seg>> {
    enum Piece<'a> {
        Word(&'a str, &'a Seg),
        Space(&'a str, &'a Seg),
        Break,
    }
    let mut pieces = vec![];
    for seg in segs {
        let mut start = 0;
        let mut kind: Option<bool> = None; // Some(true): in spaces
        for (i, ch) in seg.text.char_indices() {
            if ch == '\n' {
                if let Some(k) = kind.take() {
                    let t = &seg.text[start..i];
                    pieces.push(if k {
                        Piece::Space(t, seg)
                    } else {
                        Piece::Word(t, seg)
                    });
                }
                pieces.push(Piece::Break);
                start = i + 1;
                continue;
            }
            let space = ch == ' ';
            if kind.is_some_and(|k| k != space) {
                let t = &seg.text[start..i];
                pieces.push(if space {
                    Piece::Word(t, seg)
                } else {
                    Piece::Space(t, seg)
                });
                start = i;
            }
            if kind.is_none() || kind != Some(space) {
                kind = Some(space);
            }
        }
        if let Some(k) = kind {
            let t = &seg.text[start..];
            pieces.push(if k {
                Piece::Space(t, seg)
            } else {
                Piece::Word(t, seg)
            });
        }
    }
    let room = (width.saturating_sub(indent)).max(4) as usize;
    let mut rows: Vec<Vec<Seg>> = vec![vec![]];
    let mut x = 0usize;
    let mut gap: Option<(&str, &Seg)> = None;
    for piece in pieces {
        match piece {
            Piece::Break => {
                rows.push(vec![]);
                x = 0;
                gap = None;
            }
            // Spaces wait for the word after them; at the start of a row they go.
            Piece::Space(t, seg) => {
                if x > 0 {
                    gap = Some((t, seg));
                }
            }
            Piece::Word(t, seg) => {
                let w = t.width();
                let gw = gap.map(|(g, _)| g.width()).unwrap_or(0);
                if x > 0 && x + gw + w > room {
                    rows.push(vec![]);
                    x = 0;
                    gap = None;
                }
                if let Some((g, gs)) = gap.take() {
                    if x > 0 {
                        rows.last_mut().expect("a row").push(Seg {
                            text: g.into(),
                            ..gs.clone()
                        });
                        x += gw;
                    }
                }
                // A word longer than a row breaks where the row ends.
                let mut rest = t;
                while x + rest.width() > room {
                    let mut cut = 0;
                    let mut used = 0;
                    for (i, g) in rest.grapheme_indices(true) {
                        let cw = g.width();
                        if x + used + cw > room {
                            break;
                        }
                        used += cw;
                        cut = i + g.len();
                    }
                    if cut == 0 {
                        if x == 0 {
                            break;
                        }
                    } else {
                        rows.last_mut().expect("a row").push(Seg {
                            text: rest[..cut].into(),
                            ..seg.clone()
                        });
                        rest = &rest[cut..];
                    }
                    rows.push(vec![]);
                    x = 0;
                }
                if !rest.is_empty() {
                    rows.last_mut().expect("a row").push(Seg {
                        text: rest.into(),
                        ..seg.clone()
                    });
                    x += rest.width();
                }
            }
        }
    }
    while rows.len() > 1 && rows.last().is_some_and(|r| r.is_empty()) {
        rows.pop();
    }
    rows
}

fn draw_table(t: &Table, canvas: &mut Canvas, top: u16, width: u16) {
    let cols = t
        .head
        .as_ref()
        .map(Vec::len)
        .unwrap_or(0)
        .max(t.rows.iter().map(Vec::len).max().unwrap_or(0));
    if cols == 0 {
        return;
    }
    let cell_w = |cell: &[Seg]| cell.iter().map(Seg::width).sum::<usize>();
    let mut widths = vec![0usize; cols];
    if let Some(h) = &t.head {
        for (i, s) in h.iter().enumerate() {
            widths[i] = widths[i].max(s.width());
        }
    }
    for r in &t.rows {
        for (i, c) in r.iter().enumerate() {
            widths[i] = widths[i].max(cell_w(c));
        }
    }
    // A trailing column of nothing takes no room.
    let room = (width as usize).saturating_sub(t.indent as usize);
    let total = |w: &[usize], gap: usize| {
        w.iter().sum::<usize>() + gap * w.iter().filter(|x| **x > 0).count().saturating_sub(1)
    };
    // The widest column gives a cell at a time, down to three.
    let fit = |gap: usize| {
        let mut widths = widths.clone();
        while total(&widths, gap) > room {
            let (i, w) = widths
                .iter()
                .enumerate()
                .max_by_key(|(_, w)| **w)
                .map(|(i, w)| (i, *w))
                .unwrap_or((0, 0));
            if w <= 3 {
                break;
            }
            widths[i] = w - 1;
        }
        widths
    };
    // Still too wide (a dozen numbers on a narrow screen): closer columns, then the last ones go.
    let mut gap = 2usize;
    let mut widths = fit(gap);
    if total(&widths, gap) > room {
        gap = 1;
        widths = fit(gap);
    }
    while total(&widths, gap) > room && widths.iter().filter(|w| **w > 0).count() > 1 {
        if let Some(last) = widths.iter().rposition(|w| *w > 0) {
            widths[last] = 0;
        }
    }
    let right = |i: usize| t.right.get(i).copied().unwrap_or(false);
    let mut y = top;
    if let Some(h) = &t.head {
        let cells: Vec<Vec<Seg>> = h.iter().map(|s| vec![dim(s.clone())]).collect();
        draw_row(canvas, &cells, &widths, &right, t.indent, y, gap);
        y += 1;
    }
    for r in &t.rows {
        draw_row(canvas, r, &widths, &right, t.indent, y, gap);
        y += 1;
    }
}

fn draw_row(
    canvas: &mut Canvas,
    cells: &[Vec<Seg>],
    widths: &[usize],
    right: &dyn Fn(usize) -> bool,
    indent: u16,
    y: u16,
    gap: usize,
) {
    let mut x = indent as usize;
    for (i, w) in widths.iter().enumerate() {
        if *w == 0 {
            continue;
        }
        let cell = cells.get(i).map(Vec::as_slice).unwrap_or(&[]);
        let have: usize = cell.iter().map(Seg::width).sum();
        let fits = have <= *w;
        let mut cx = if right(i) && fits { x + w - have } else { x };
        let end = x + w;
        let mut after_space = false;
        'cell: for seg in cell {
            for s in seg.text.graphemes(true) {
                let cw = s.width();
                // Too long: the last cell that fits says so, right after the last letter.
                if !fits && cx + cw >= end {
                    if after_space && cx > x {
                        cx -= 1;
                    }
                    put(canvas, cx as u16, y, "…", seg.style, seg.link.as_ref());
                    break 'cell;
                }
                after_space = s == " ";
                cx += put(canvas, cx as u16, y, s, seg.style, seg.link.as_ref()) as usize;
            }
        }
        x = end + gap;
    }
}

// ---------------------------------------------------------------------------
// Writing a canvas as escape codes
// ---------------------------------------------------------------------------

/// A painted row as escape codes, without the blanks after its last mark, and how wide it is.
pub struct Row {
    pub codes: String,
    pub width: u16,
}

/// Each row of a canvas as escape codes, links included.
pub fn rows(canvas: &Canvas) -> Vec<Row> {
    let area = canvas.buf.area;
    (0..area.height).map(|y| row(canvas, y)).collect()
}

fn blank(c: &ratatui::buffer::Cell) -> bool {
    c.symbol() == " "
        && c.bg == Color::Reset
        && !c.modifier.contains(Modifier::REVERSED)
        && !c.modifier.contains(Modifier::UNDERLINED)
}

fn row(canvas: &Canvas, y: u16) -> Row {
    let area = canvas.buf.area;
    let links: Vec<&(u16, u16, u16, String)> = canvas.links.iter().filter(|l| l.0 == y).collect();
    let last = (0..area.width)
        .rev()
        .find(|x| !blank(&canvas.buf[(*x, y)]) || links.iter().any(|l| *x >= l.1 && *x < l.2))
        .map(|x| x + 1)
        .unwrap_or(0);
    let mut out = String::new();
    let mut style: Option<(Color, Color, Modifier)> = None;
    let mut open: Option<&str> = None;
    let mut skip = 0usize;
    let mut x = 0u16;
    while x < last {
        let cell = &canvas.buf[(x, y)];
        let link = links
            .iter()
            .find(|l| x >= l.1 && x < l.2)
            .map(|l| l.3.as_str());
        if link != open {
            if open.is_some() {
                out.push_str("\x1b]8;;\x1b\\");
            }
            if let Some(l) = link {
                out.push_str(&format!("\x1b]8;;{l}\x1b\\"));
            }
            open = link;
            // A link's underline is in the dim tone (SGR 58), so a table of names isn't a wall of lines.
            style = None;
        }
        if skip > 0 {
            skip -= 1;
            x += 1;
            continue;
        }
        let want = (cell.fg, cell.bg, cell.modifier);
        if style != Some(want) {
            out.push_str(&crate::ansi::sgr(cell.fg, cell.bg, cell.modifier));
            if open.is_some() {
                out.push_str("\x1b[58;5;8m");
            }
            style = Some(want);
        }
        let sym = cell.symbol();
        out.push_str(sym);
        skip = sym.width().saturating_sub(1);
        x += 1;
    }
    if open.is_some() {
        out.push_str("\x1b]8;;\x1b\\");
    }
    if style.is_some() {
        out.push_str("\x1b[0m");
    }
    Row {
        codes: out,
        width: last,
    }
}

/// What a doc prints as plain text, row by row (for tests and for reading output back).
pub fn text(canvas: &Canvas) -> Vec<String> {
    let area = canvas.buf.area;
    (0..area.height)
        .map(|y| {
            let mut s = String::new();
            let mut skip = 0;
            for x in 0..area.width {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                let sym = canvas.buf[(x, y)].symbol();
                s.push_str(sym);
                skip = sym.width().saturating_sub(1);
            }
            s.trim_end().to_string()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(doc: &[Block], w: u16) -> Vec<String> {
        text(&paint(doc, w))
    }

    #[test]
    fn a_long_line_runs_on() {
        assert_eq!(
            show(&[line(vec![plain("abcdefghij")])], 8),
            vec!["abcdefgh", "ij"]
        );
    }

    #[test]
    fn prose_wraps_on_words() {
        let doc = [Block::Para {
            segs: vec![plain("the quick brown "), bold("fox"), plain(" jumps")],
            indent: 2,
        }];
        assert_eq!(
            show(&doc, 14),
            vec!["  the quick", "  brown fox", "  jumps"]
        );
    }

    #[test]
    fn tables_fit_and_align() {
        let t = Table::headed(&["NAME", ">PTS"])
            .row(vec![vec![plain("Victor Wembanyama")], vec![plain("24.1")]])
            .row(vec![vec![plain("Cade")], vec![plain("9.0")]]);
        assert_eq!(
            show(&[Block::Table(t)], 40),
            vec![
                "  NAME                PTS",
                "  Victor Wembanyama  24.1",
                "  Cade                9.0"
            ]
        );
        let t = Table::headed(&["NAME", ">PTS"])
            .row(vec![vec![plain("Victor Wembanyama")], vec![plain("24.1")]]);
        assert_eq!(
            show(&[Block::Table(t)], 16),
            vec!["  NAME       PTS", "  Victor…   24.1"]
        );
    }

    #[test]
    fn wide_letters_wrap_whole() {
        // A wide letter that would straddle the edge starts the next row, so this takes three rows.
        let segs = vec![plain(format!("{}中{}", "a".repeat(19), "b".repeat(19)))];
        assert_eq!(
            show(&[line(segs.clone())], 20),
            vec!["a".repeat(19), format!("中{}", "b".repeat(18)), "b".into()]
        );
        assert_eq!(line_end(&segs, 20), (2, 1));
        assert_eq!(line_end(&[plain("a".repeat(20))], 20), (1, 0));
    }

    #[test]
    fn accents_typed_as_their_own_mark_stay_on_their_letter() {
        let doc = [line(vec![plain("Jose\u{301} Calderon")])];
        let c = paint(&doc, 20);
        assert_eq!(c.buf[(3, 0)].symbol(), "e\u{301}");
        assert_eq!(c.buf[(5, 0)].symbol(), "C");
    }

    #[test]
    fn a_table_too_wide_drops_its_last_columns() {
        let head = [
            "", ">MIN", ">PTS", ">REB", ">AST", ">STL", ">BLK", ">TO", ">FG", ">FT", ">3PM",
            ">FPTS",
        ];
        let cells = [
            "season", "34", "20.0", "10.0", "3.0", "1.0", "3.5", "2.0", "8/15", "4/5", "1.0",
            "36.5",
        ];
        let table = || {
            Block::Table(
                Table::headed(&head).row(
                    cells
                        .iter()
                        .enumerate()
                        .map(|(i, c)| {
                            let link = (i == 11).then(|| "https://x/fpts".to_string());
                            vec![plain(*c).linked(link)]
                        })
                        .collect(),
                ),
            )
        };
        // 50 wide: the columns close up and all twelve fit.
        let shown = show(&[table()], 50);
        assert!(shown.iter().all(|r| r.width() <= 50), "{shown:?}");
        assert_eq!(shown[0].split_whitespace().count(), 11, "{shown:?}");
        // 30 wide: the last columns go, and nothing is drawn or linked past the edge.
        let c = paint(&[table()], 30);
        let shown = text(&c);
        assert!(shown.iter().all(|r| r.width() <= 30), "{shown:?}");
        assert!(shown[1].starts_with("  se…"), "{shown:?}");
        assert!(c.links.is_empty(), "{:?}", c.links);
    }

    #[test]
    fn links_print_as_hyperlinks() {
        let doc = [line(vec![
            plain("  "),
            plain("Wemby").linked(Some("https://x/scout?p=1".into())),
            dim(" · SAS"),
        ])];
        let c = paint(&doc, 30);
        let r = rows(&c);
        assert!(
            r[0].codes.contains("\x1b]8;;https://x/scout?p=1\x1b\\"),
            "{:?}",
            r[0].codes
        );
        assert!(
            r[0].codes.contains("Wemby\x1b]8;;\x1b\\"),
            "{:?}",
            r[0].codes
        );
        assert_eq!(r[0].width, 13);
        // A link holding a control character would end the sequence early: it is dropped.
        for bad in ["/scout?p=1\x07\x1b[2J", "/scout?p=1\x1b\\x"] {
            let s = plain("Wemby").linked(Some(bad.into()));
            assert_eq!(s.link, None, "{bad:?}");
        }
    }
}
