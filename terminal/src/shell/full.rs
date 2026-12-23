//! What the shell's own full-screen views share ([`GameView`](super::game_view::GameView),
//! [`MatchupView`](super::matchup_view::MatchupView)): how each is read for (one read of a thing at a
//! time, tried again when it fails, a game's plays with the pushes laid over them), and the parts of
//! the screen they draw alike.

use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line as Row, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use ratatui::Frame;
use serde_json::Value;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::find::{Find, Typed};
use super::plays::{lay, Change, Keep, Kind, Laid, People, Play, Plays, Side};
use super::print::{self, Seg};
use crate::view::{middle, wrap, Screen, ACCENT, FORM, MUTED, SOFT, TEXT};

/// A read that failed is asked again this much later, then twice that, and so on, this many times.
const RETRY_MS: u32 = 4000;
const RETRIES: u32 = 4;
/// How often what is live is read while nothing pushes.
pub(super) const TICK_MS: u32 = 30_000;

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

/// One thing a view asks of the host.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Call {
    pub(super) kind: &'static str,
    pub(super) args: Value,
    /// The event its answer comes back as, with what was asked. None: it is only told.
    pub(super) to: Option<Value>,
}

impl Call {
    pub(super) fn new(kind: &'static str, args: Value, to: Value) -> Call {
        let to = Some(to);
        Call { kind, args, to }
    }

    /// What is on screen now has this name, for the pane's head.
    pub(super) fn title(title: String) -> Call {
        Call {
            kind: "mode",
            args: serde_json::json!({ "view": title }),
            to: None,
        }
    }
}

/// A view its command reads for: it says what it wants, and is handed each answer and each push of
/// the live wire as an event.
pub(super) trait Reads: Screen {
    fn calls(&mut self) -> Vec<Call>;
    fn event(&mut self, e: &Value);
}

/// The stream of the night's pushes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Wire {
    /// None is held: the night is over, or not tonight.
    None,
    /// It isn't up yet, or dropped and is asked for again.
    Away,
    Up,
    /// It ended by itself, or can't be held: what is live is read on a timer.
    Ended,
}

/// One read of a thing: whether it is out, wanted again once it is back, and how the last one went.
#[derive(Debug, Clone, Default)]
pub(super) struct Reading {
    pub(super) out: bool,
    again: bool,
    pub(super) done: bool,
    pub(super) failed: Option<String>,
    fails: u32,
}

impl Reading {
    /// Whether to ask now: a read that is out is asked again when it is back.
    pub(super) fn ask(&mut self) -> bool {
        if self.out {
            self.again = true;
            return false;
        }
        self.out = true;
        true
    }

    /// It came back; whether it was wanted again meanwhile.
    pub(super) fn back(&mut self) -> bool {
        self.out = false;
        self.done = true;
        self.failed = None;
        self.fails = 0;
        std::mem::take(&mut self.again)
    }

    /// It failed: how long until it is tried again, a few times and ever later.
    pub(super) fn failed(&mut self, why: String) -> Option<u32> {
        self.out = false;
        self.again = false;
        self.failed = Some(why);
        self.fails += 1;
        (self.fails <= RETRIES).then(|| RETRY_MS << (self.fails - 1))
    }
}

/// A game's plays as held: its read, with the pushed changes laid over it.
#[derive(Debug, Clone, Default)]
pub(super) struct Log {
    pub(super) held: Plays,
    pub(super) read: Reading,
    /// Changes that wait for the read that is out.
    waiting: Vec<Change>,
    /// The stream dropped since they were read, or a change was missed: some may be missing.
    pub(super) stale: bool,
}

/// What a read that came back leads to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Then {
    Nothing,
    /// It was wanted again meanwhile.
    Ask,
    /// It failed, and is tried again in this many ms.
    Later(u32),
}

impl Log {
    /// Whether to ask for them now.
    pub(super) fn ask(&mut self) -> bool {
        let now = self.read.ask();
        if now {
            self.stale = false;
        }
        now
    }

    /// The stream was away: what was pushed meanwhile nothing says.
    pub(super) fn lapsed(&mut self) {
        self.stale = self.read.done || self.read.out;
    }

    /// A pushed change. Whether they must be read again for it, which a view does for plays it
    /// shows (`shown`); others are only marked, and those never asked for are read when they are.
    pub(super) fn change(&mut self, change: Change, shown: bool) -> bool {
        if self.read.out {
            self.waiting.push(change);
            return false;
        }
        if !self.read.done {
            return false;
        }
        match lay(&self.held, &change) {
            Laid::Held => {}
            Laid::Next(plays) => self.held = plays,
            Laid::Missed if shown => {
                self.waiting.push(change);
                return true;
            }
            Laid::Missed => self.stale = true,
        }
        false
    }

    /// A read came back, with the changes that waited for it.
    pub(super) fn back(&mut self, read: Result<Plays, String>) -> Then {
        let then = match read {
            Ok(read) => {
                let again = self.read.back();
                if read.rev >= self.held.rev {
                    self.held = read;
                }
                if again {
                    Then::Ask
                } else {
                    Then::Nothing
                }
            }
            Err(why) => self.read.failed(why).map_or(Then::Nothing, Then::Later),
        };
        for change in std::mem::take(&mut self.waiting) {
            if let Laid::Next(plays) = lay(&self.held, &change) {
                self.held = plays;
            }
        }
        then
    }
}

/// Why an event's read failed: what the host said, or that its answer isn't what was asked for.
pub(super) fn answer<T: serde::de::DeserializeOwned>(e: &Value) -> Result<T, String> {
    match e["message"].as_str() {
        Some(why) => Err(why.to_string()),
        None => serde_json::from_value(e["data"].clone())
            .map_err(|e| format!("the answer didn't read: {e}")),
    }
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

pub(super) fn bold(color: Color) -> Style {
    Style::new().fg(color).add_modifier(Modifier::BOLD)
}

pub(super) fn wide(s: &[Span]) -> usize {
    s.iter().map(Span::width).sum()
}

/// A panel's frame: the one the keys go to is lit.
pub(super) fn frame(
    lit: bool,
    title: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    w: u16,
) -> Block<'static> {
    let edge = if lit { ACCENT } else { MUTED };
    let mut left = vec![Span::raw(" ")];
    left.extend(title);
    left.push(Span::raw(" "));
    // What goes on the right gives way on a narrow panel.
    let fits = wide(&left) + wide(&right) + 6 <= w as usize;
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(edge))
        .title(Row::from(left));
    if right.is_empty() || !fits {
        return block;
    }
    let mut end = vec![Span::raw(" ")];
    end.extend(right);
    end.push(Span::raw(" "));
    block.title(Row::from(end).alignment(Alignment::Right))
}

/// Cells in a line (the night's games, the week's days) with the one on screen always there, and as
/// many around it as fit: "‹" and "›" where there are more.
pub(super) fn strip(all: Vec<Vec<Span<'static>>>, at: usize, width: u16) -> Row<'static> {
    let (mut from, mut to) = (at, at + 1);
    let room = (width as usize).saturating_sub(2);
    let mut used = all.get(at).map_or(0, |s| wide(s));
    loop {
        let right = all.get(to).map(|s| wide(s) + 1);
        let left = from.checked_sub(1).map(|i| wide(&all[i]) + 1);
        if let Some(w) = right.filter(|w| used + w <= room) {
            used += w;
            to += 1;
        } else if let Some(w) = left.filter(|w| used + w <= room) {
            used += w;
            from -= 1;
        } else {
            break;
        }
    }
    let quiet = Style::new().fg(MUTED);
    let more = to < all.len();
    let mut line = vec![Span::styled(if from > 0 { "‹" } else { " " }, quiet)];
    for (i, spans) in all.into_iter().enumerate().take(to).skip(from) {
        if i > from {
            line.push(Span::styled("│", quiet));
        }
        line.extend(spans);
    }
    if more {
        line.push(Span::styled("›", quiet));
    }
    Row::from(line)
}

/// The panels there are, where they aren't all on screen; the one the keys go to lit.
pub(super) fn tabs(names: Vec<(String, bool)>) -> Row<'static> {
    let mut line = vec![];
    for (i, (name, here)) in names.into_iter().enumerate() {
        if i > 0 {
            line.push(Span::styled("│", Style::new().fg(MUTED)));
        }
        let style = if here {
            bold(ACCENT).add_modifier(Modifier::UNDERLINED)
        } else {
            Style::new().fg(SOFT)
        };
        line.extend([Span::raw(" "), Span::styled(name, style), Span::raw(" ")]);
    }
    Row::from(line)
}

/// The last line: the keys there are, as many as fit (closing it is always said), and `says` at its
/// right end.
pub(super) fn draw_keys(
    f: &mut Frame,
    area: Rect,
    keys: Vec<(&'static str, &'static str)>,
    close: &'static str,
    says: Option<(String, Color)>,
) {
    let right = match says {
        Some((text, color)) => vec![Span::styled(format!("{text} "), Style::new().fg(color))],
        None => vec![],
    };
    let close = hint(("q", close));
    let room = (area.width as usize).saturating_sub(wide(&close) + wide(&right));
    let mut line = vec![];
    for k in keys {
        let k = hint(k);
        if wide(&line) + wide(&k) > room {
            break;
        }
        line.extend(k);
    }
    line.extend(close);
    f.render_widget(Row::from(line), area);
    f.render_widget(Row::from(right).alignment(Alignment::Right), area);
}

/// A key and what it does.
fn hint((key, does): (&'static str, &'static str)) -> Vec<Span<'static>> {
    vec![
        Span::raw(" "),
        Span::styled(key, bold(TEXT)),
        Span::styled(format!(" {does} "), Style::new().fg(MUTED)),
    ]
}

/// The last line while it is typed into, as `less` has it: what plays are searched for, and how many
/// of those listed without it have it.
pub(super) fn draw_find(f: &mut Frame, area: Rect, typed: &Typed, found: usize, of: usize) {
    let count = match typed.asks() {
        true => format!("{found} of {of} plays "),
        false => format!("{of} plays "),
    };
    let keys = [hint(("⏎", "done")), hint(("esc", "clear"))].concat();
    // What is typed has the room it needs, the end of it last to go.
    let room = (area.width as usize).saturating_sub(3);
    let mut text = typed.text.as_str();
    while text.width() > room {
        let mut rest = text.chars();
        rest.next();
        text = rest.as_str();
    }
    let mut line = vec![
        Span::styled(" /", bold(ACCENT)),
        Span::styled(text.to_string(), bold(TEXT)),
        Span::styled(" ", Style::new().add_modifier(Modifier::REVERSED)),
    ];
    if wide(&line) + count.width() < area.width as usize {
        let right = Row::from(Span::styled(count.clone(), Style::new().fg(MUTED)));
        f.render_widget(right.alignment(Alignment::Right), area);
        if wide(&line) + wide(&keys) + count.width() < area.width as usize {
            line.extend(keys);
        }
    }
    let used = wide(&line) as u16;
    f.render_widget(
        Row::from(line),
        Rect {
            width: used,
            ..area
        },
    );
}

/// How a player's name looks: yours, theirs, or anyone's.
pub(super) fn name_color(people: &People, id: i64, plain: Color) -> Color {
    match people.get(&id).map(|m| m.side) {
        Some(Side::Asked | Side::Yours) => ACCENT,
        Some(Side::Theirs) => FORM,
        None => plain,
    }
}

/// The kinds of play to pick from, by number, those `picked` lit, with how many there are of what
/// `keep` lists of a kind: with one player picked they read as his line.
pub(super) fn picker(
    picked: &[Kind],
    keep: impl Fn(Vec<Kind>) -> Keep,
    plays: &[&Play],
    width: u16,
) -> Vec<Row<'static>> {
    let cells = Kind::ALL.into_iter().enumerate().map(|(i, k)| {
        let keep = keep(vec![k]);
        let n = plays.iter().filter(|p| keep.takes(p)).count();
        let style = if picked.contains(&k) {
            bold(ACCENT).add_modifier(Modifier::UNDERLINED)
        } else if n == 0 {
            Style::new().fg(MUTED)
        } else {
            Style::new().fg(SOFT)
        };
        vec![
            Span::styled(format!("{} ", i + 1), Style::new().fg(MUTED)),
            Span::styled(k.word(), style),
            Span::styled(format!(" {n}"), Style::new().fg(MUTED)),
        ]
    });
    let mut rows = wrap(cells.collect(), width.saturating_sub(2), 3);
    for r in &mut rows {
        r.spans.insert(0, Span::raw(" "));
    }
    rows
}

/// How many of the plays `keep` lists there are, and how many there'd be with nothing searched for.
pub(super) fn found<'a>(
    mut keep: Keep,
    plays: impl Iterator<Item = &'a Play> + Clone,
) -> (usize, usize) {
    let found = plays.clone().filter(|p| keep.takes(p)).count();
    keep.find = Find::default();
    (found, plays.filter(|p| keep.takes(p)).count())
}

/// `kinds` with one more picked, or one fewer if it was: always in their own order.
pub(super) fn toggled(kinds: &[Kind], digit: char) -> Vec<Kind> {
    let picked = Kind::ALL[digit as usize - '1' as usize];
    let is = |k: &Kind| kinds.contains(k) != (*k == picked);
    Kind::ALL.into_iter().filter(is).collect()
}

/// A line in the middle of a panel with nothing to show.
pub(super) fn empty(f: &mut Frame, area: Rect, why: &str) {
    if area.height == 0 {
        return;
    }
    let rows = (why.width() as u16).div_ceil(area.width.max(1)).max(1);
    f.render_widget(
        Paragraph::new(why.to_string())
            .style(Style::new().fg(MUTED))
            .alignment(Alignment::Center)
            .wrap(ratatui::widgets::Wrap { trim: true }),
        middle(area, rows.min(area.height)),
    );
}

/// A text in exactly `w` columns.
pub(super) fn cut(text: &str, w: usize) -> String {
    let have = text.width();
    if have <= w {
        return format!("{text}{}", " ".repeat(w - have));
    }
    if w == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw + 1 > w {
            break;
        }
        used += cw;
        out.push(c);
    }
    out.push('…');
    out + &" ".repeat(w.saturating_sub(used + 1))
}

/// A printed line as a row of a view.
pub(super) fn spans(b: &print::Block) -> Row<'static> {
    let segs: &[Seg] = match b {
        print::Block::Line(s) => s,
        _ => &[],
    };
    Row::from_iter(segs.iter().map(|s| Span::styled(s.text.clone(), s.style)))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::view::{Flow, Key};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    /// What a view draws on a screen of this size, row by row.
    pub(in crate::shell) fn screen(v: &dyn Screen, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| v.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        let row = |y: u16| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>();
        (0..h).map(row).collect::<Vec<_>>().join("\n")
    }

    /// Presses keys, none of which closes the view.
    pub(in crate::shell) fn keys(v: &mut dyn Screen, keys: &str) {
        for c in keys.chars() {
            let key = match c {
                '←' => Key::Left,
                '→' => Key::Right,
                '↑' => Key::Up,
                '↓' => Key::Down,
                '\t' => Key::Tab,
                '\r' => Key::Enter,
                '\x7f' => Key::Backspace,
                '\x1b' => Key::Esc,
                c => Key::Char(c),
            };
            assert_eq!(v.key(key), Flow::Go, "{c:?}");
        }
    }

    #[test]
    fn a_text_takes_exactly_its_columns() {
        assert_eq!(cut("Wemby", 7), "Wemby  ");
        assert_eq!(cut("Wembanyama", 7), "Wemban…");
        assert_eq!(cut("Wembanyama", 0), "");
    }

    #[test]
    fn a_strip_keeps_the_one_on_screen() {
        let cells = |n: usize| (0..n).map(|i| vec![Span::raw(format!(" d{i} "))]).collect();
        let text = |r: Row| {
            r.spans
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        assert_eq!(text(strip(cells(3), 0, 40)), "  d0 │ d1 │ d2 ");
        assert_eq!(text(strip(cells(5), 4, 12)), "‹ d3 │ d4 ");
        assert_eq!(text(strip(cells(5), 1, 12)), "‹ d1 │ d2 ›");
    }
}
