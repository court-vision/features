//! What the shell prints, and how it reaches the screen. A command says what it prints as a [`Doc`]:
//! lines, prose that wraps, tables and small drawings (a sparkline), in the terminal's palette. The
//! doc is painted with ratatui into a [`Buffer`] as wide as the screen, then each row is written as
//! escape codes, the way any program prints to a terminal. Player names and app links are terminal
//! hyperlinks (OSC 8): the pane opens them in the app, and iTerm or Ghostty open the page.

use std::rc::Rc;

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
    /// What a table too wide for the screen prints instead: a player's name with his first name's
    /// letter.
    pub short: Option<String>,
}

/// "Victor Wembanyama" as "V. Wembanyama".
pub fn initial(name: &str) -> String {
    match (name.chars().next(), name.split_once(' ')) {
        (Some(c), Some((_, rest))) if !name.contains(". ") => format!("{c}. {rest}"),
        _ => name.to_string(),
    }
}

impl Seg {
    /// A player's name: a table with no room for it whole prints it as [`initial`] does.
    pub fn name(name: &str, style: Style) -> Self {
        Seg {
            short: Some(initial(name)),
            ..Seg::new(name, style)
        }
    }

    pub fn new(text: impl Into<String>, style: Style) -> Self {
        Seg {
            text: text.into(),
            style,
            link: None,
            short: None,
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

    /// Its text in a table, `short` where that is too wide for the screen.
    fn told(&self, short: bool) -> &str {
        match &self.short {
            Some(s) if short => s,
            _ => &self.text,
        }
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
pub type Draw = Rc<dyn Fn(Rect, &mut Buffer)>;

/// One piece of what a command prints.
#[derive(Clone)]
pub enum Block {
    /// One line. Longer than the screen, it runs on to the next row, as a terminal wraps a line.
    Line(Vec<Seg>),
    /// The same, saying what went wrong ([`err`]).
    Err(Vec<Seg>),
    /// Prose: words wrap at the screen's edge, every row `indent` cells in.
    Para { segs: Vec<Seg>, indent: u16 },
    /// Rows of cells in columns, `indent` cells in, two cells between columns. A column fits its
    /// widest cell; on a narrow screen players go by their first name's letter, then the widest
    /// columns give way and their cells end in "…".
    Table(Table),
    /// A drawing of its own, `height` rows tall, from `indent` cells in.
    Draw {
        height: u16,
        indent: u16,
        draw: Draw,
    },
}

#[derive(Default, Clone)]
pub struct Table {
    pub head: Option<Vec<String>>,
    /// Columns whose cells sit against their right edge (numbers).
    pub right: Vec<bool>,
    pub rows: Vec<Vec<Vec<Seg>>>,
    pub indent: u16,
    /// The last column gives way first, down to this many cells: remarks, which read on when cut.
    tail: Option<usize>,
    /// Rows (the heading counts as one) printed already: still measured for the columns' widths,
    /// not drawn again.
    skip: usize,
    /// The same rows laid out for a narrower screen, widest first ([`Table::fitted`]).
    pub narrower: Vec<Table>,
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
            tail: None,
            skip: 0,
            narrower: vec![],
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

    /// The same table, its last column cut first where it is wider than the screen, down to `cells`.
    pub fn tail(mut self, cells: usize) -> Self {
        self.tail = Some(cells);
        self
    }

    /// Its rows at these places, in this order, here and in its narrower layouts.
    pub fn pick(&mut self, places: &[usize]) {
        let rows = places.iter().filter_map(|i| self.rows.get(*i).cloned());
        self.rows = rows.collect();
        self.narrower.iter_mut().for_each(|t| t.pick(places));
    }

    /// The widest of its layouts that fits a screen `cols` wide, or the narrowest.
    pub fn fitted(mut self, cols: u16) -> Table {
        let narrower = std::mem::take(&mut self.narrower);
        let mut out = self;
        for t in narrower {
            if out.fits(cols) {
                break;
            }
            out = t;
        }
        out
    }

    /// How wide each column is with nothing cut, the players' names whole or `short`.
    fn widths(&self, short: bool) -> Vec<usize> {
        let heads = self.head.iter().map(|h| {
            h.iter()
                .map(|s| UnicodeWidthStr::width(s.as_str()))
                .collect()
        });
        let rows = self
            .rows
            .iter()
            .map(|r| r.iter().map(|c| cell_width(c, short)).collect());
        let mut out: Vec<usize> = vec![];
        for row in heads.chain(rows).collect::<Vec<Vec<usize>>>() {
            out.resize(out.len().max(row.len()), 0);
            for (w, cell) in out.iter_mut().zip(row) {
                *w = (*w).max(cell);
            }
        }
        out
    }

    /// Whether it fits a screen `cols` wide with nothing cut but its last column, and that only as
    /// far as [`Table::tail`] lets it: what a command with a narrower layout to fall back on asks first.
    pub fn fits(&self, cols: u16) -> bool {
        let mut widths = self.widths(false);
        if let (Some(last), Some(tail)) = (widths.last_mut(), self.tail) {
            *last = (*last).min(tail);
        }
        // A column of nothing takes no room.
        let shown = widths.iter().filter(|w| **w > 0).count();
        let gaps = 2 * shown.saturating_sub(1);
        usize::from(self.indent) + widths.iter().sum::<usize>() + gaps <= usize::from(cols)
    }

    /// Its rows, the heading counted as one.
    fn units(&self) -> usize {
        self.rows.len() + usize::from(self.head.is_some())
    }
}

pub type Doc = Vec<Block>;

/// A line of output.
pub fn line(segs: Vec<Seg>) -> Block {
    Block::Line(segs)
}

/// What went wrong, in a shell's way: "cd: no such place: /x".
pub fn err(cmd: &str, msg: impl Into<String>) -> Block {
    Block::Err(vec![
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

/// A place in a doc: a block, and how far into it. Into a line or prose that is a byte of its
/// text (always where a row starts, so on a character's edge); into a table, a row (the heading
/// counts as one). A drawing is whole: a place is its start or past its end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Mark {
    pub block: usize,
    pub unit: usize,
}

impl Mark {
    /// Past the end of any doc.
    pub const END: Mark = Mark {
        block: usize::MAX,
        unit: usize::MAX,
    };

    /// Whether the rows above a row that starts here are settled when nothing before `settled`
    /// can change: all they hold comes before it, and so does what decided where this row starts.
    /// Prose breaks before a word that doesn't fit, so a row that starts with a word still being
    /// written (or one whose marks may yet close) is never settled, unless it starts its block.
    pub fn settled_by(self, settled: Mark) -> bool {
        self < settled || (self.unit == 0 && self.block == settled.block)
    }
}

/// Paints `doc` as wide as `width`.
pub fn paint(doc: &[Block], width: u16) -> Canvas {
    paint_from(doc, Mark::default(), width).0
}

/// Paints `doc` from `from` on, as wide as `width`, and says where each painted row starts (None
/// inside a drawing, which can't be cut). What comes before `from` was printed already; the rest
/// is laid out afresh, so at another width it starts on a new row and nothing is drawn twice.
pub fn paint_from(doc: &[Block], from: Mark, width: u16) -> (Canvas, Vec<Option<Mark>>) {
    let width = width.max(8);
    let first = doc
        .get(from.block)
        .filter(|_| from.unit > 0)
        .and_then(|b| cut(b, from.unit));
    let mut starts: Vec<Option<Mark>> = vec![];
    let mut placed: Vec<(&Block, u16)> = vec![];
    for (i, b) in doc.iter().enumerate().skip(from.block) {
        let (b, off) = match (&first, i == from.block) {
            (Some(c), true) => (c, from.unit),
            _ => (b, 0),
        };
        let s = block_starts(b, width);
        placed.push((b, s.len() as u16));
        starts.extend(s.into_iter().map(|u| {
            u.map(|u| Mark {
                block: i,
                unit: u + off,
            })
        }));
    }
    let total: u16 = placed.iter().fold(0u16, |a, (_, h)| a.saturating_add(*h));
    let mut canvas = Canvas {
        buf: Buffer::empty(Rect::new(0, 0, width, total)),
        links: vec![],
    };
    let mut y = 0u16;
    for (b, h) in placed {
        draw(b, &mut canvas, y, width);
        y = y.saturating_add(h);
    }
    (canvas, starts)
}

/// Where each of a block's rows starts, in its own units ([`Mark`]); as many as it has rows.
fn block_starts(b: &Block, width: u16) -> Vec<Option<usize>> {
    match b {
        Block::Line(segs) | Block::Err(segs) => {
            line_starts(segs, width).into_iter().map(Some).collect()
        }
        Block::Para { segs, indent } => para_layout(segs, width, *indent)
            .into_iter()
            .map(|(start, _)| Some(start))
            .collect(),
        Block::Table(t) => (0..t.units().saturating_sub(t.skip)).map(Some).collect(),
        Block::Draw { height, .. } => (0..*height).map(|i| (i == 0).then_some(0)).collect(),
    }
}

/// The block from `unit` on (None for a drawing).
fn cut(b: &Block, unit: usize) -> Option<Block> {
    match b {
        Block::Line(segs) | Block::Err(segs) => Some(Block::Line(cut_segs(segs, unit))),
        Block::Para { segs, indent } => Some(Block::Para {
            segs: cut_segs(segs, unit),
            indent: *indent,
        }),
        Block::Table(t) => Some(Block::Table(Table {
            skip: t.skip + unit,
            ..t.clone()
        })),
        Block::Draw { .. } => None,
    }
}

/// The segments' text from byte `at` of them all on.
fn cut_segs(segs: &[Seg], at: usize) -> Vec<Seg> {
    let mut out = vec![];
    let mut base = 0usize;
    for s in segs {
        let end = base + s.text.len();
        if end > at {
            let mut from = at.saturating_sub(base);
            while !s.text.is_char_boundary(from) {
                from += 1;
            }
            out.push(Seg {
                text: s.text[from..].to_string(),
                ..s.clone()
            });
        }
        base = end;
    }
    out
}

/// Where each row of a line starts (a byte of its text), wrapped as [`walk_line`] wraps it.
fn line_starts(segs: &[Seg], width: u16) -> Vec<usize> {
    let mut starts = vec![0];
    let (mut x, mut base) = (0u16, 0usize);
    for seg in segs {
        for (i, g) in seg.text.grapheme_indices(true) {
            let w = g.width() as u16;
            if w == 0 {
                continue;
            }
            if x + w > width {
                x = 0;
                starts.push(base + i);
            }
            x += w;
        }
        base += seg.text.len();
    }
    starts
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
        Block::Line(segs) | Block::Err(segs) => {
            walk_line(segs, width, |x, y, s, seg| {
                put(canvas, x, top + y, s, seg.style, seg.link.as_ref());
            });
        }
        Block::Para { segs, indent } => {
            for (i, (_, row)) in para_layout(segs, width, *indent).into_iter().enumerate() {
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

/// Prose broken into rows: each row is where it starts (a byte of the text) and the segments on
/// it, words kept whole where they fit.
fn para_layout(segs: &[Seg], width: u16, indent: u16) -> Vec<(usize, Vec<Seg>)> {
    // Each piece with the byte of the whole text it starts at.
    enum Piece<'a> {
        Word(usize, &'a str, &'a Seg),
        Space(&'a str, &'a Seg),
        Break(usize),
    }
    let mut pieces = vec![];
    let mut base = 0usize;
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
                        Piece::Word(base + start, t, seg)
                    });
                }
                pieces.push(Piece::Break(base + i + 1));
                start = i + 1;
                continue;
            }
            let space = ch == ' ';
            if kind.is_some_and(|k| k != space) {
                let t = &seg.text[start..i];
                pieces.push(if space {
                    Piece::Word(base + start, t, seg)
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
                Piece::Word(base + start, t, seg)
            });
        }
        base += seg.text.len();
    }
    let room = (width.saturating_sub(indent)).max(4) as usize;
    let mut rows: Vec<(usize, Vec<Seg>)> = vec![(0, vec![])];
    let mut x = 0usize;
    let mut gap: Option<(&str, &Seg)> = None;
    for piece in pieces {
        match piece {
            Piece::Break(at) => {
                rows.push((at, vec![]));
                x = 0;
                gap = None;
            }
            // Spaces wait for the word after them; at the start of a row they go.
            Piece::Space(t, seg) => {
                if x > 0 {
                    gap = Some((t, seg));
                }
            }
            Piece::Word(at, t, seg) => {
                let w = t.width();
                let gw = gap.map(|(g, _)| g.width()).unwrap_or(0);
                if x > 0 && x + gw + w > room {
                    rows.push((at, vec![]));
                    x = 0;
                    gap = None;
                }
                if let Some((g, gs)) = gap.take() {
                    if x > 0 {
                        rows.last_mut().expect("a row").1.push(Seg {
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
                        rows.last_mut().expect("a row").1.push(Seg {
                            text: rest[..cut].into(),
                            ..seg.clone()
                        });
                        rest = &rest[cut..];
                    }
                    rows.push((at + t.len() - rest.len(), vec![]));
                    x = 0;
                }
                if !rest.is_empty() {
                    rows.last_mut().expect("a row").1.push(Seg {
                        text: rest.into(),
                        ..seg.clone()
                    });
                    x += rest.width();
                }
            }
        }
    }
    while rows.len() > 1 && rows.last().is_some_and(|r| r.1.is_empty()) {
        rows.pop();
    }
    rows
}

fn cell_width(cell: &[Seg], short: bool) -> usize {
    cell.iter().map(|s| s.told(short).width()).sum()
}

fn draw_table(t: &Table, canvas: &mut Canvas, top: u16, width: u16) {
    // Every name in it whole, or none.
    let short = !t.fits(width);
    let widths = t.widths(short);
    if widths.is_empty() {
        return;
    }
    // A trailing column of nothing takes no room.
    let room = (width as usize).saturating_sub(t.indent as usize);
    let total = |w: &[usize], gap: usize| {
        w.iter().sum::<usize>() + gap * w.iter().filter(|x| **x > 0).count().saturating_sub(1)
    };
    // The widest column gives a cell at a time, down to three, once the last has given what it may.
    let fit = |gap: usize| {
        let mut widths = widths.clone();
        let over = total(&widths, gap).saturating_sub(room);
        if let (Some(last), Some(tail)) = (widths.last_mut(), t.tail) {
            *last -= over.min(last.saturating_sub(tail));
        }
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
    let head: Option<Vec<Vec<Seg>>> = t
        .head
        .as_ref()
        .map(|h| h.iter().map(|s| vec![dim(s.clone())]).collect());
    let columns = Columns { widths, gap, short };
    // Rows printed already (`skip`) are measured above, not drawn.
    for (y, cells) in (top..).zip(head.iter().chain(&t.rows).skip(t.skip)) {
        draw_row(canvas, cells, &columns, &right, t.indent, y);
    }
}

/// A table's columns as a screen shows them.
struct Columns {
    widths: Vec<usize>,
    /// The cells between two of them.
    gap: usize,
    /// Whether the players go by their first name's letter.
    short: bool,
}

fn draw_row(
    canvas: &mut Canvas,
    cells: &[Vec<Seg>],
    columns: &Columns,
    right: &dyn Fn(usize) -> bool,
    indent: u16,
    y: u16,
) {
    let short = columns.short;
    let mut x = indent as usize;
    for (i, w) in columns.widths.iter().enumerate() {
        if *w == 0 {
            continue;
        }
        let cell = cells.get(i).map(Vec::as_slice).unwrap_or(&[]);
        let have = cell_width(cell, short);
        let fits = have <= *w;
        let mut cx = if right(i) && fits { x + w - have } else { x };
        let end = x + w;
        let mut after_space = false;
        'cell: for seg in cell {
            for s in seg.told(short).graphemes(true) {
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
        x = end + columns.gap;
    }
}

// ---------------------------------------------------------------------------
// Writing a canvas as escape codes
// ---------------------------------------------------------------------------

/// An underline in the dim tone, under a link. Emulators that don't know it (macOS Terminal) read
/// blinking and hidden text out of it, so the command line leaves it out (`cli/run.rs`).
pub const LINK_TONE: &str = "\x1b[58;5;8m";

/// A painted row as escape codes, without the blanks after its last mark, and how wide it is.
#[derive(Clone, Debug, PartialEq)]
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
                out.push_str(LINK_TONE);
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
    fn a_table_fits_with_its_last_column_cut() {
        let t = Table::headed(&["A", ">B", ""]).row(vec![
            vec![plain("0123456789")],
            vec![plain("42")],
            vec![plain("a long remark on him")],
        ]);
        // Two cells in, ten, two, twenty, and two between each.
        assert!(t.fits(38) && !t.fits(37));
        let t = t.tail(6);
        assert!(t.fits(24) && !t.fits(23));
        // It is drawn as it was measured: the remark gives way, though it isn't the only wide column.
        let doc = [Block::Table(t)];
        assert_eq!(show(&doc, 28)[1], "  0123456789  42  a long re…");
        assert_eq!(show(&doc, 24)[1], "  0123456789  42  a lon…");
        assert_eq!(show(&doc, 22)[1], "  0123456…  42  a lon…");
        let bare = Table::headed(&["A", ">B", ""]).row(vec![vec![plain("0123456789")]]);
        let bare = bare.tail(6);
        assert!(
            bare.fits(15) && !bare.fits(14),
            "a column of nothing takes no room"
        );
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
    fn a_table_too_wide_shortens_every_name_before_it_cuts() {
        let named = |n: &str| vec![Seg::name(n, Style::default())];
        let t = Table::headed(&["NAME", ">PTS"])
            .row(vec![named("Victor Wembanyama"), vec![plain("24.1")]])
            .row(vec![named("Cade Cunningham"), vec![plain("9.0")]])
            .row(vec![named("P.J. Washington"), vec![plain("7.0")]]);
        let doc = [Block::Table(t)];
        assert_eq!(show(&doc, 25)[1], "  Victor Wembanyama  24.1");
        // One cell short: every name gives its first name, and nothing is cut.
        assert_eq!(
            show(&doc, 24),
            vec![
                "  NAME              PTS",
                "  V. Wembanyama    24.1",
                "  C. Cunningham     9.0",
                "  P.J. Washington   7.0"
            ]
        );
        assert_eq!(show(&doc, 18)[1], "  V. Wemban…  24.1");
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
