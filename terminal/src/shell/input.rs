//! The bytes a terminal sends a program for each key, read back into keys. xterm.js hands the pane
//! exactly what macOS Terminal hands a program on stdin (`\r` for Enter, `\x1b[A` for ↑, `\x03` for
//! ⌃C), so the shell reads the same keys in the browser and in your own terminal.

/// One key, or one paste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum In {
    Char(char),
    Enter,
    Backspace,
    Delete,
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    WordLeft,
    WordRight,
    /// ⌥⌫: the word before the caret.
    WordBackspace,
    Esc,
    /// ⌃ and a letter (lower case): ⌃C is `Ctrl('c')`.
    Ctrl(char),
    /// Text pasted whole (bracketed paste): typed as it is, line breaks as spaces.
    Paste(String),
}

/// Reads keys out of what the terminal sent. A paste may arrive in pieces: it is held until its end.
#[derive(Debug, Default)]
pub struct Reader {
    paste: Option<String>,
}

const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

impl Reader {
    pub fn read(&mut self, data: &str) -> Vec<In> {
        let mut out = vec![];
        let mut rest = data;
        while !rest.is_empty() {
            if let Some(buf) = self.paste.as_mut() {
                // The end mark can itself arrive in two pieces: it is looked for in all that has
                // come since the paste began.
                buf.push_str(rest);
                if let Some(i) = buf.find(PASTE_END) {
                    let after = buf.split_off(i);
                    let text = self.paste.take().unwrap_or_default();
                    out.push(In::Paste(text));
                    out.extend(self.read(&after[PASTE_END.len()..]));
                }
                break;
            }
            if let Some(r) = rest.strip_prefix(PASTE_START) {
                self.paste = Some(String::new());
                rest = r;
                continue;
            }
            let (key, used) = one(rest);
            if let Some(k) = key {
                out.push(k);
            }
            rest = &rest[used..];
        }
        out
    }
}

/// The first key in `s`, and how many bytes it took.
fn one(s: &str) -> (Option<In>, usize) {
    let mut chars = s.chars();
    let Some(c) = chars.next() else {
        return (None, 0);
    };
    let n = c.len_utf8();
    match c {
        '\r' | '\n' => (Some(In::Enter), n),
        '\t' => (Some(In::Tab), n),
        '\x7f' | '\x08' => (Some(In::Backspace), n),
        '\x1b' => escape(s),
        c if (c as u32) < 0x20 => (Some(In::Ctrl((b'a' + (c as u8) - 1) as char)), n),
        c => (Some(In::Char(c)), n),
    }
}

/// A key that starts with ESC: a CSI or SS3 sequence, ⌥ and a key, or Esc alone.
fn escape(s: &str) -> (Option<In>, usize) {
    let b = s.as_bytes();
    match b.get(1) {
        None => (Some(In::Esc), 1),
        Some(b'[') => csi(s),
        Some(b'O') => match b.get(2) {
            Some(b'A') => (Some(In::Up), 3),
            Some(b'B') => (Some(In::Down), 3),
            Some(b'C') => (Some(In::Right), 3),
            Some(b'D') => (Some(In::Left), 3),
            Some(b'H') => (Some(In::Home), 3),
            Some(b'F') => (Some(In::End), 3),
            Some(_) => (None, 3),
            None => (Some(In::Esc), 1),
        },
        Some(b'b') => (Some(In::WordLeft), 2),
        Some(b'f') => (Some(In::WordRight), 2),
        Some(0x7f) | Some(0x08) => (Some(In::WordBackspace), 2),
        Some(b'\x1b') => (Some(In::Esc), 1),
        // ⌥ and some other key: the shell has no use for it.
        Some(_) => {
            let n = s[1..].chars().next().map(char::len_utf8).unwrap_or(0);
            (None, 1 + n)
        }
    }
}

/// `ESC [ params final`: arrows (with ⌃ or ⌥ for words), Home, End, Delete, ⇧⇥.
fn csi(s: &str) -> (Option<In>, usize) {
    let b = s.as_bytes();
    let mut i = 2;
    while i < b.len() && !(0x40..=0x7e).contains(&b[i]) {
        i += 1;
    }
    if i >= b.len() {
        return (None, b.len());
    }
    let params = &s[2..i];
    let fin = b[i] as char;
    let used = i + 1;
    // "1;5" is ⌃, "1;3" ⌥ (and "1;9" ⌘ on some terminals): the arrows move by a word.
    let modified = params
        .split(';')
        .nth(1)
        .and_then(|m| m.parse::<u8>().ok())
        .is_some_and(|m| m > 1);
    let key = match (fin, params) {
        ('A', _) => In::Up,
        ('B', _) => In::Down,
        ('C', _) if modified => In::WordRight,
        ('D', _) if modified => In::WordLeft,
        ('C', _) => In::Right,
        ('D', _) => In::Left,
        ('H', _) => In::Home,
        ('F', _) => In::End,
        ('Z', _) => In::BackTab,
        ('~', p) => match p.split(';').next().unwrap_or("") {
            "1" | "7" => In::Home,
            "4" | "8" => In::End,
            "3" => In::Delete,
            _ => return (None, used),
        },
        _ => return (None, used),
    };
    (Some(key), used)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        let mut r = Reader::default();
        assert_eq!(
            r.read("ab\r"),
            vec![In::Char('a'), In::Char('b'), In::Enter]
        );
        assert_eq!(
            r.read("\x1b[A\x1b[1;5D\x1bb\x1b[3~\x7f"),
            vec![
                In::Up,
                In::WordLeft,
                In::WordLeft,
                In::Delete,
                In::Backspace
            ]
        );
        assert_eq!(
            r.read("\x03\x0c\x1b"),
            vec![In::Ctrl('c'), In::Ctrl('l'), In::Esc]
        );
        assert_eq!(r.read("\x1b[Z\t"), vec![In::BackTab, In::Tab]);
        assert_eq!(r.read("é"), vec![In::Char('é')]);
    }

    #[test]
    fn pastes_whole() {
        let mut r = Reader::default();
        assert_eq!(r.read("\x1b[200~add wemby"), vec![]);
        assert_eq!(
            r.read("\ndrop x\x1b[201~\r"),
            vec![In::Paste("add wemby\ndrop x".into()), In::Enter]
        );
        // The end mark split across two reads still ends it.
        assert_eq!(r.read("\x1b[200~hello\x1b[20"), vec![]);
        assert_eq!(
            r.read("1~\x03"),
            vec![In::Paste("hello".into()), In::Ctrl('c')]
        );
    }
}
