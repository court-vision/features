//! Court Vision's terminal views, drawn with [ratatui]. One crate, two homes:
//!
//! - **The web app's terminal pane**: compiled to Wasm (`--target wasm32-unknown-unknown`), a view
//!   takes DOM keys and hands back the escape codes that redraw it, which the pane writes into a
//!   terminal emulator (xterm.js). See `web.rs` and the README.
//! - **The `cv` command line**: built natively (`--features cli`), the same view draws in your own
//!   terminal through crossterm. See `src/bin/cv.rs`.
//!
//! A view only draws and answers keys; it never fetches. The host reads the public API and hands it
//! the answer, so the same view needs no network code of its own on either side.

pub mod ansi;
pub mod data;
pub mod shell;
pub mod view;

#[cfg(target_arch = "wasm32")]
mod web;

pub use data::{PlayerStats, ViewInput};
pub use view::{Flow, Key, StatsView};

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
            "Escape" => Key::Esc,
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
