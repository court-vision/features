//! Court Vision's terminal views, drawn with [ratatui]. One crate, two homes:
//!
//! - **The web app's terminal pane**: compiled to Wasm (`--target wasm32-unknown-unknown`), a view
//!   takes DOM keys and hands back the escape codes that redraw it, which the pane writes into a
//!   terminal emulator (xterm.js). See `web.rs` and the README.
//! - **The `cv` command line**: built natively (`--features cli`), the same shell and views run in
//!   your own terminal. See `cli/mod.rs`.
//!
//! Neither the shell nor a view fetches anything. The host asks the API and hands them the answers,
//! so they need no network code of their own on either side.

pub mod ansi;
#[cfg(all(feature = "cli", not(target_arch = "wasm32")))]
pub mod cli;
pub mod data;
pub mod shell;
pub mod view;

#[cfg(target_arch = "wasm32")]
mod web;

pub use data::{PlayerStats, ViewInput};
pub use view::{Flow, Key, Screen, StatsView};

impl Key {
    /// A DOM `KeyboardEvent.key` (`ArrowLeft`, `Tab`, `q`…); None for keys a view doesn't use.
    pub fn from_dom(key: &str, shift: bool) -> Option<Key> {
        Some(match key {
            "ArrowLeft" => Key::Left,
            "ArrowRight" => Key::Right,
            "ArrowUp" => Key::Up,
            "ArrowDown" => Key::Down,
            "Tab" if shift => Key::BackTab,
            "Tab" => Key::Tab,
            "Home" => Key::Home,
            "End" => Key::End,
            "Enter" => Key::Enter,
            "Escape" => Key::Esc,
            "Backspace" => Key::Backspace,
            k => {
                let mut chars = k.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => Key::Char(c),
                    _ => return None,
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dom_keys() {
        assert_eq!(Key::from_dom("ArrowLeft", false), Some(Key::Left));
        assert_eq!(Key::from_dom("Tab", true), Some(Key::BackTab));
        assert_eq!(Key::from_dom("q", false), Some(Key::Char('q')));
        assert_eq!(Key::from_dom("Shift", true), None);
    }
}
