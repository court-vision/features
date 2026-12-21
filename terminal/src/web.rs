//! The Wasm face of the views, for the web app's terminal pane. The pane owns the emulator
//! (xterm.js) and the keyboard; a view draws into a string of escape codes the pane writes to it.
//!
//! ```js
//! const view = new WebStatsView(JSON.stringify({ stats, pos }), term.cols, term.rows, "ratatui · Wasm");
//! term.write(view.frame());
//! el.onkeydown = (e) => view.key(e.key, e.shiftKey) ? term.write(view.frame()) : close();
//! term.onResize(({ cols, rows }) => { view.resize(cols, rows); term.write(view.frame()); });
//! ```

use ratatui::Terminal;
use wasm_bindgen::prelude::*;

use crate::ansi::AnsiBackend;
use crate::data::ViewInput;
use crate::view::{Flow, Key, StatsView};

#[wasm_bindgen]
pub struct WebStatsView {
    term: Terminal<AnsiBackend>,
    view: StatsView,
}

#[wasm_bindgen]
impl WebStatsView {
    /// `input` is `{"stats": <the API's player stats>, "pos": "F-C"}`; the screen is `cols`×`rows` cells.
    #[wasm_bindgen(constructor)]
    pub fn new(input: &str, cols: u16, rows: u16, credit: &str) -> Result<WebStatsView, JsError> {
        let input: ViewInput = serde_json::from_str(input)?;
        let mut view = StatsView::new(input);
        view.credit = credit.to_string();
        let mut term = Terminal::new(AnsiBackend::new(cols, rows))
            .map_err(|e| JsError::new(&e.to_string()))?;
        // Start from a blank screen with no cursor showing.
        term.clear().map_err(|e| JsError::new(&e.to_string()))?;
        term.hide_cursor()
            .map_err(|e| JsError::new(&e.to_string()))?;
        Ok(WebStatsView { term, view })
    }

    /// The emulator's new size; the next frame clears and draws it all again.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.term.backend_mut().resize(cols, rows);
    }

    /// A DOM key (`KeyboardEvent.key`). False once the view is done (q or Esc).
    pub fn key(&mut self, key: &str, shift: bool) -> bool {
        match Key::from_dom(key, shift) {
            Some(k) => self.view.key(k) == Flow::Go,
            None => true,
        }
    }

    /// The escape codes that bring the emulator's screen up to date: only the cells that changed.
    pub fn frame(&mut self) -> String {
        let view = &self.view;
        let _ = self.term.draw(|f| view.draw(f));
        self.term.backend_mut().take()
    }
}
