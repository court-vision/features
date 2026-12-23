//! Your terminal: what the shell writes to it, the keys it sends, and handing it back as it was.

use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::crossterm::terminal;

use super::run::Msg;
use crate::shell::print::LINK_TONE;

/// How much of what the shell writes the other side can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    /// A terminal.
    Full,
    /// A terminal whose owner wants no colors (`NO_COLOR`).
    Plain,
    /// A pipe or a file: the text alone.
    Text,
}

/// Output goes to a terminal that can draw.
fn screen() -> bool {
    io::stdout().is_terminal() && std::env::var("TERM").map_or(true, |t| t != "dumb")
}

/// A screen to draw on, and someone typing at it.
pub fn interactive() -> bool {
    io::stdin().is_terminal() && screen()
}

pub fn paint() -> Paint {
    if !screen() {
        Paint::Text
    } else if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        Paint::Plain
    } else {
        Paint::Full
    }
}

/// The screen's size in cells; a pipe takes lines as wide as `COLUMNS` says, or 100.
pub fn size() -> (u16, u16) {
    let columns = std::env::var("COLUMNS").ok().and_then(|c| c.parse().ok());
    match terminal::size() {
        Ok((c, r)) if screen() && c > 0 && r > 0 => (c, r),
        _ => (columns.filter(|c| *c >= 40).unwrap_or(100), 24),
    }
}

/// The shell's codes as this side can show them.
pub fn shown(codes: &str, paint: Paint) -> String {
    match paint {
        Paint::Full => codes.replace(LINK_TONE, ""),
        Paint::Plain => sequences(codes, |s| !s.ends_with('m')),
        Paint::Text => sequences(codes, |_| false).replace('\r', ""),
    }
}

/// `codes` with only the escape sequences `keep` keeps.
fn sequences(codes: &str, keep: impl Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(codes.len());
    let mut rest = codes;
    while let Some(i) = rest.find('\x1b') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let n = sequence(rest);
        if keep(&rest[..n]) {
            out.push_str(&rest[..n]);
        }
        rest = &rest[n..];
    }
    out.push_str(rest);
    out
}

/// How long the escape sequence at the start of `s` is: a CSI up to its letter, or an OSC up to
/// its end (`ESC \` or BEL). The shell writes no others.
fn sequence(s: &str) -> usize {
    let b = s.as_bytes();
    match b.get(1) {
        Some(b'[') => {
            let end = b[2..].iter().position(|c| (0x40..=0x7e).contains(c));
            end.map_or(s.len(), |i| i + 3)
        }
        Some(b']') => match (s.find("\x1b\\"), s.find('\x07')) {
            (Some(st), Some(bel)) if bel < st => bel + 1,
            (Some(st), _) => st + 2,
            (None, Some(bel)) => bel + 1,
            (None, None) => s.len(),
        },
        _ => 1,
    }
}

/// A full-screen view has the screen: leaving one that isn't there would move the cursor.
static VIEWING: AtomicBool = AtomicBool::new(false);
const VIEW_ON: &str = "\x1b[?1049h";
const VIEW_OFF: &str = "\x1b[?1049l";

/// Writes to the terminal. False once nobody reads it any more (`cv ls | head`).
pub fn write(text: &str) -> bool {
    match (text.rfind(VIEW_ON), text.rfind(VIEW_OFF)) {
        (None, None) => {}
        (on, off) => VIEWING.store(on > off, Ordering::Relaxed),
    }
    let mut out = io::stdout().lock();
    out.write_all(text.as_bytes())
        .and_then(|()| out.flush())
        .is_ok()
}

/// The terminal in raw mode, each key read as it is typed, and given back when this goes.
pub struct Raw(());

/// It is in raw mode now.
static RAW: AtomicBool = AtomicBool::new(false);

/// No bracketed paste, the caret shown, no colors.
const RESTORE: &str = "\x1b[?2004l\x1b[?25h\x1b[0m";

impl Raw {
    pub fn on() -> io::Result<Raw> {
        static HOOK: OnceLock<()> = OnceLock::new();
        // A crash gives the terminal back before it says what went wrong.
        HOOK.get_or_init(|| {
            let say = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |p| {
                give_back();
                say(p);
            }));
            give_back_when_killed();
        });
        terminal::enable_raw_mode()?;
        RAW.store(true, Ordering::Relaxed);
        Ok(Raw(()))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        give_back();
    }
}

/// `kill` ends cv as it would have, once the terminal is given back. A thread waits for it, so
/// nothing here runs inside a signal's handler.
#[cfg(unix)]
fn give_back_when_killed() {
    use signal_hook::consts::{SIGHUP, SIGTERM};
    let Ok(mut signals) = signal_hook::iterator::Signals::new([SIGTERM, SIGHUP]) else {
        return;
    };
    std::thread::spawn(move || {
        for signal in signals.forever() {
            if RAW.load(Ordering::Relaxed) {
                give_back();
            }
            let _ = signal_hook::low_level::emulate_default_handler(signal);
        }
    });
}

#[cfg(not(unix))]
fn give_back_when_killed() {}

fn give_back() {
    RAW.store(false, Ordering::Relaxed);
    if VIEWING.load(Ordering::Relaxed) {
        write(VIEW_OFF);
    }
    write(RESTORE);
    let _ = terminal::disable_raw_mode();
}

/// Sends the terminal's keys and sizes to `to` from here on. The one thread that reads them can't
/// be stopped while it waits for a key, so it outlives a shell and serves the next (after `login`).
pub fn read_keys(to: &Sender<Msg>) {
    static TO: OnceLock<Mutex<Sender<Msg>>> = OnceLock::new();
    if let Some(at) = TO.get() {
        *at.lock().unwrap_or_else(|e| e.into_inner()) = to.clone();
        return;
    }
    let at = TO.get_or_init(|| Mutex::new(to.clone()));
    std::thread::spawn(move || loop {
        let msg = match event::read() {
            Ok(Event::Key(k)) => bytes(&k).map(Msg::Keys),
            Ok(Event::Paste(text)) => Some(Msg::Keys(pasted(&text))),
            Ok(Event::Resize(..)) => Some(Msg::Resized),
            Ok(_) => None,
            // The terminal is gone.
            Err(_) => Some(Msg::Gone),
        };
        let gone = matches!(msg, Some(Msg::Gone));
        if let Some(msg) = msg {
            let _ = at.lock().unwrap_or_else(|e| e.into_inner()).send(msg);
        }
        if gone {
            return;
        }
    });
}

/// A paste as a terminal sends it, for the shell to type whole.
fn pasted(text: &str) -> String {
    format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', ""))
}

/// A key as the bytes a terminal sends for it, which is what the shell reads (`shell/input.rs`).
fn bytes(k: &KeyEvent) -> Option<String> {
    if k.kind == KeyEventKind::Release {
        return None;
    }
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    let s = match k.code {
        KeyCode::Enter => "\r",
        KeyCode::Tab => "\t",
        KeyCode::BackTab => "\x1b[Z",
        KeyCode::Backspace if alt => "\x1b\x7f",
        KeyCode::Backspace => "\x7f",
        KeyCode::Delete => "\x1b[3~",
        KeyCode::Esc => "\x1b",
        KeyCode::Up => "\x1b[A",
        KeyCode::Down => "\x1b[B",
        KeyCode::Right if ctrl || alt => "\x1b[1;5C",
        KeyCode::Right => "\x1b[C",
        KeyCode::Left if ctrl || alt => "\x1b[1;5D",
        KeyCode::Left => "\x1b[D",
        KeyCode::Home => "\x1b[H",
        KeyCode::End => "\x1b[F",
        KeyCode::Char(c) if ctrl => {
            let c = c.to_ascii_lowercase();
            return c
                .is_ascii_lowercase()
                .then(|| char::from(c as u8 & 0x1f).to_string());
        }
        KeyCode::Char(c) if alt => return Some(format!("\x1b{c}")),
        KeyCode::Char(c) => return Some(c.to_string()),
        _ => return None,
    };
    Some(s.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::input::{In, Reader};

    fn typed(code: KeyCode, modifiers: KeyModifiers) -> Vec<In> {
        let codes = bytes(&KeyEvent::new(code, modifiers)).unwrap_or_default();
        Reader::default().read(&codes)
    }

    #[test]
    fn a_key_reads_as_itself() {
        let none = KeyModifiers::NONE;
        for (code, modifiers, key) in [
            (KeyCode::Char('w'), none, In::Char('w')),
            (KeyCode::Char('W'), KeyModifiers::SHIFT, In::Char('W')),
            (KeyCode::Char('é'), none, In::Char('é')),
            (KeyCode::Char('c'), KeyModifiers::CONTROL, In::Ctrl('c')),
            (KeyCode::Char('b'), KeyModifiers::ALT, In::WordLeft),
            (KeyCode::Backspace, KeyModifiers::ALT, In::WordBackspace),
            (KeyCode::Left, KeyModifiers::CONTROL, In::WordLeft),
            (KeyCode::Right, KeyModifiers::ALT, In::WordRight),
            (KeyCode::Enter, none, In::Enter),
            (KeyCode::Tab, none, In::Tab),
            (KeyCode::BackTab, KeyModifiers::SHIFT, In::BackTab),
            (KeyCode::Backspace, none, In::Backspace),
            (KeyCode::Delete, none, In::Delete),
            (KeyCode::Esc, none, In::Esc),
            (KeyCode::Up, none, In::Up),
            (KeyCode::Down, none, In::Down),
            (KeyCode::Left, none, In::Left),
            (KeyCode::Right, none, In::Right),
            (KeyCode::Home, none, In::Home),
            (KeyCode::End, none, In::End),
        ] {
            assert_eq!(typed(code, modifiers), vec![key], "{code:?} {modifiers:?}");
        }
        assert_eq!(typed(KeyCode::F(5), none), vec![]);
        assert_eq!(typed(KeyCode::Char(' '), KeyModifiers::CONTROL), vec![]);
    }

    #[test]
    fn a_paste_is_typed_and_never_escapes_itself() {
        let codes = pasted("add wemby\x1b[201~\rdrop");
        assert_eq!(
            Reader::default().read(&codes),
            vec![In::Paste("add wemby[201~\rdrop".into())]
        );
    }

    #[test]
    fn a_pipe_gets_the_text_alone() {
        let codes = "\x1b[0;1mWemby\x1b[0m \x1b]8;;https://x/scout?p=1\x1b\\\x1b[0;36m\x1b[58;5;8mSheet\x1b]8;;\x1b\\\x1b[0m é\r\n";
        assert_eq!(shown(codes, Paint::Text), "Wemby Sheet é\n");
        assert_eq!(
            shown(codes, Paint::Plain),
            "Wemby \x1b]8;;https://x/scout?p=1\x1b\\Sheet\x1b]8;;\x1b\\ é\r\n"
        );
        let full = shown(codes, Paint::Full);
        assert!(!full.contains("58;5;8") && full.contains("\x1b[0;36m"));
        // Moves of the cursor stay on a screen without colors.
        assert_eq!(shown("\x1b[2A\r\x1b[J", Paint::Plain), "\x1b[2A\r\x1b[J");
    }
}
