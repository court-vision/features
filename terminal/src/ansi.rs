//! A ratatui backend that writes the escape codes a terminal reads into a string, instead of to a
//! tty: the web app hands that string to the terminal emulator in its pane (xterm.js). It is what
//! ratatui's crossterm backend writes to stdout, so the same frame looks the same in both.

use std::convert::Infallible;
use std::fmt::Write as _;

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
use ratatui::style::{Color, Modifier};

/// Holds the codes written since the last [`AnsiBackend::take`], and the screen's size in cells.
#[derive(Debug, Default)]
pub struct AnsiBackend {
    out: String,
    size: Size,
    cursor: Position,
}

impl AnsiBackend {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            out: String::new(),
            size: Size::new(cols, rows),
            cursor: Position::ORIGIN,
        }
    }

    /// The screen was resized: the next draw clears it and draws everything again.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.size = Size::new(cols, rows);
    }

    /// Everything written since the last take.
    pub fn take(&mut self) -> String {
        std::mem::take(&mut self.out)
    }

    fn move_to(&mut self, x: u16, y: u16) {
        let _ = write!(self.out, "\x1b[{};{}H", y + 1, x + 1);
    }
}

impl Backend for AnsiBackend {
    type Error = Infallible;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let mut style: Option<(Color, Color, Modifier)> = None;
        let mut last: Option<Position> = None;
        for (x, y, cell) in content {
            // Move only when this cell doesn't follow the last one (a wide glyph covers two).
            if !matches!(last, Some(p) if x == p.x + 1 && y == p.y) {
                self.move_to(x, y);
            }
            last = Some(Position { x, y });
            let want = (cell.fg, cell.bg, cell.modifier);
            if style != Some(want) {
                self.out.push_str(&sgr(cell.fg, cell.bg, cell.modifier));
                style = Some(want);
            }
            self.out.push_str(cell.symbol());
        }
        // The emulator's cursor now rests just past the last cell written (the last column holds it).
        if let Some(p) = last {
            self.cursor = Position {
                x: (p.x + 1).min(self.size.width.saturating_sub(1)),
                y: p.y,
            };
        }
        self.out.push_str("\x1b[0m");
        Ok(())
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.out.push_str("\x1b[?25l");
        Ok(())
    }

    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.out.push_str("\x1b[?25h");
        Ok(())
    }

    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        Ok(self.cursor)
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        let p = position.into();
        self.cursor = p;
        self.move_to(p.x, p.y);
        Ok(())
    }

    fn clear(&mut self) -> Result<(), Self::Error> {
        self.out.push_str("\x1b[0m\x1b[2J");
        Ok(())
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.out.push_str(match clear_type {
            ClearType::All => "\x1b[2J",
            ClearType::AfterCursor => "\x1b[0J",
            ClearType::BeforeCursor => "\x1b[1J",
            ClearType::CurrentLine => "\x1b[2K",
            ClearType::UntilNewLine => "\x1b[0K",
        });
        Ok(())
    }

    fn size(&self) -> Result<Size, Self::Error> {
        Ok(self.size)
    }

    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        Ok(WindowSize {
            columns_rows: self.size,
            pixels: Size::default(),
        })
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// One cell's look as a single SGR sequence, starting from a reset. The named colors are the
/// terminal's own palette, so the web app's theme (or your terminal's) decides what they look like.
pub(crate) fn sgr(fg: Color, bg: Color, modifier: Modifier) -> String {
    let mut codes: Vec<String> = vec!["0".into()];
    for (m, code) in [
        (Modifier::BOLD, "1"),
        (Modifier::DIM, "2"),
        (Modifier::ITALIC, "3"),
        (Modifier::UNDERLINED, "4"),
        (Modifier::SLOW_BLINK, "5"),
        (Modifier::RAPID_BLINK, "6"),
        (Modifier::REVERSED, "7"),
        (Modifier::HIDDEN, "8"),
        (Modifier::CROSSED_OUT, "9"),
    ] {
        if modifier.contains(m) {
            codes.push(code.into());
        }
    }
    if let Some(c) = color(fg, false) {
        codes.push(c);
    }
    if let Some(c) = color(bg, true) {
        codes.push(c);
    }
    format!("\x1b[{}m", codes.join(";"))
}

/// A color's SGR parameter; None for the terminal's default (the reset already set it).
fn color(c: Color, bg: bool) -> Option<String> {
    let base = if bg { 10 } else { 0 };
    let named = |n: u8| Some((n + base).to_string());
    match c {
        Color::Reset => None,
        Color::Black => named(30),
        Color::Red => named(31),
        Color::Green => named(32),
        Color::Yellow => named(33),
        Color::Blue => named(34),
        Color::Magenta => named(35),
        Color::Cyan => named(36),
        Color::Gray => named(37),
        Color::DarkGray => named(90),
        Color::LightRed => named(91),
        Color::LightGreen => named(92),
        Color::LightYellow => named(93),
        Color::LightBlue => named(94),
        Color::LightMagenta => named(95),
        Color::LightCyan => named(96),
        Color::White => named(97),
        Color::Indexed(i) => Some(format!("{};5;{i}", 38 + base)),
        Color::Rgb(r, g, b) => Some(format!("{};2;{r};{g};{b}", 38 + base)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Stylize;
    use ratatui::text::Line;
    use ratatui::Terminal;

    #[test]
    fn draws_moves_and_styles() {
        let mut term = Terminal::new(AnsiBackend::new(10, 2)).unwrap();
        term.draw(|f| f.render_widget(Line::from("hi".cyan().bold()), f.area()))
            .unwrap();
        let out = term.backend_mut().take();
        assert!(out.starts_with("\x1b[1;1H"), "{out:?}");
        assert!(out.contains("\x1b[0;1;36mhi"), "{out:?}");
        assert!(out.contains("hi\x1b[0m"), "{out:?}");
    }

    #[test]
    fn second_draw_sends_only_what_changed() {
        let mut term = Terminal::new(AnsiBackend::new(10, 1)).unwrap();
        term.draw(|f| f.render_widget(Line::from("abc"), f.area()))
            .unwrap();
        term.backend_mut().take();
        term.draw(|f| f.render_widget(Line::from("abd"), f.area()))
            .unwrap();
        let out = term.backend_mut().take();
        assert!(out.contains("\x1b[1;3H"), "{out:?}");
        assert!(out.contains('d') && !out.contains('a'), "{out:?}");
        // The cursor is where the emulator's is: just past the d.
        assert_eq!(
            term.backend_mut().get_cursor_position().unwrap(),
            Position::new(3, 0)
        );
    }

    #[test]
    fn resize_clears_and_redraws() {
        let mut term = Terminal::new(AnsiBackend::new(4, 1)).unwrap();
        term.draw(|f| f.render_widget(Line::from("ab"), f.area()))
            .unwrap();
        term.backend_mut().take();
        term.backend_mut().resize(6, 2);
        term.draw(|f| f.render_widget(Line::from("ab"), f.area()))
            .unwrap();
        let out = term.backend_mut().take();
        assert!(out.contains("\x1b[2J") && out.contains("ab"), "{out:?}");
    }

    #[test]
    fn colors() {
        assert_eq!(color(Color::DarkGray, false).as_deref(), Some("90"));
        assert_eq!(color(Color::Green, true).as_deref(), Some("42"));
        assert_eq!(
            color(Color::Rgb(1, 2, 3), false).as_deref(),
            Some("38;2;1;2;3")
        );
        assert_eq!(color(Color::Reset, true), None);
    }
}
