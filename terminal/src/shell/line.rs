//! The line being typed: its text, the caret, and the keys that edit it, as readline has them.

/// The line and the caret (a count of characters from the start).
#[derive(Debug, Default, Clone)]
pub struct Line {
    chars: Vec<char>,
    caret: usize,
    /// What ⌃K, ⌃U and ⌃W cut, for ⌃Y.
    kill: String,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '\'' || c == '-' || c == '_' || c == '@' || c == ':'
}

impl Line {
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    /// The line up to the caret.
    pub fn before(&self) -> String {
        self.chars[..self.caret].iter().collect()
    }

    /// The line after the caret.
    pub fn after(&self) -> String {
        self.chars[self.caret..].iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    /// The line as `text`, the caret at its end.
    pub fn set(&mut self, text: &str) {
        self.chars = text.chars().collect();
        self.caret = self.chars.len();
    }

    /// The line as `text`, the caret after `at` characters.
    pub fn set_at(&mut self, text: &str, at: usize) {
        self.chars = text.chars().collect();
        self.caret = at.min(self.chars.len());
    }

    pub fn clear(&mut self) {
        self.chars.clear();
        self.caret = 0;
    }

    pub fn insert(&mut self, text: &str) {
        for c in text.chars() {
            self.chars.insert(self.caret, c);
            self.caret += 1;
        }
    }

    pub fn backspace(&mut self) {
        if self.caret > 0 {
            self.caret -= 1;
            self.chars.remove(self.caret);
        }
    }

    pub fn delete(&mut self) {
        if self.caret < self.chars.len() {
            self.chars.remove(self.caret);
        }
    }

    pub fn left(&mut self) {
        self.caret = self.caret.saturating_sub(1);
    }

    pub fn right(&mut self) {
        self.caret = (self.caret + 1).min(self.chars.len());
    }

    pub fn home(&mut self) {
        self.caret = 0;
    }

    pub fn end(&mut self) {
        self.caret = self.chars.len();
    }

    pub fn at_end(&self) -> bool {
        self.caret == self.chars.len()
    }

    fn word_start(&self) -> usize {
        let mut i = self.caret;
        while i > 0 && !is_word(self.chars[i - 1]) {
            i -= 1;
        }
        while i > 0 && is_word(self.chars[i - 1]) {
            i -= 1;
        }
        i
    }

    pub fn word_left(&mut self) {
        self.caret = self.word_start();
    }

    pub fn word_right(&mut self) {
        let n = self.chars.len();
        let mut i = self.caret;
        while i < n && !is_word(self.chars[i]) {
            i += 1;
        }
        while i < n && is_word(self.chars[i]) {
            i += 1;
        }
        self.caret = i;
    }

    /// ⌃W and ⌥⌫: the word before the caret.
    pub fn kill_word(&mut self) {
        let from = self.word_start();
        self.kill = self.chars.drain(from..self.caret).collect();
        self.caret = from;
    }

    /// ⌃K: the rest of the line.
    pub fn kill_end(&mut self) {
        self.kill = self.chars.drain(self.caret..).collect();
    }

    /// ⌃U: the line before the caret.
    pub fn kill_start(&mut self) {
        self.kill = self.chars.drain(..self.caret).collect();
        self.caret = 0;
    }

    /// ⌃Y: what the last cut took.
    pub fn yank(&mut self) {
        let k = self.kill.clone();
        self.insert(&k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_like_readline() {
        let mut l = Line::default();
        l.insert("swap jalen cade");
        l.kill_word();
        assert_eq!(l.text(), "swap jalen ");
        l.yank();
        assert_eq!(l.text(), "swap jalen cade");
        l.word_left();
        l.word_left();
        assert_eq!(l.caret(), 5);
        l.kill_end();
        assert_eq!(l.text(), "swap ");
        l.home();
        l.insert("x");
        l.end();
        l.backspace();
        assert_eq!(l.text(), "xswap");
        l.kill_start();
        assert_eq!((l.text().as_str(), l.caret()), ("", 0));
    }
}
