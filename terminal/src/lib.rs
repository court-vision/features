//! Court Vision's terminal views, drawn with [ratatui]. One crate, two homes:
//!
//! - **The web app's terminal pane**: compiled to Wasm (`--target wasm32-unknown-unknown`), the
//!   shell takes typed bytes and hands back the escape codes that redraw it, which the pane writes
//!   into a terminal emulator (xterm.js). See `web.rs` and the README.
//! - **The `cv` command line**: built natively (`--features cli`), the same shell and views run in
//!   your own terminal. See `cli/mod.rs`.
//!
//! Neither the shell nor a view fetches anything. The host asks the API and hands them the answers,
//! so they need no network code of their own on either side.

pub mod ansi;
#[cfg(all(feature = "cli", not(target_arch = "wasm32")))]
pub mod cli;
pub mod data;
pub mod generated;
pub mod shell;
pub mod view;

#[cfg(target_arch = "wasm32")]
mod web;
