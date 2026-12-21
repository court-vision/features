# terminal: Court Vision's terminal views in Rust

Views drawn with [ratatui](https://ratatui.rs), in two homes from one crate:

- **The web app's terminal pane.** Compiled to Wasm, a view takes DOM keys and hands back the
  escape codes that redraw it; the pane writes them into [xterm.js](https://xtermjs.org), a real
  terminal emulator. `view wemby` in the pane opens the stats view.
- **`cv`, a command line.** Built natively, the same view draws in your own terminal through
  crossterm: `cargo run --release --features cli -- stats wembanyama`. It reads the public API
  (`CV_API` to point it elsewhere), so it needs no sign-in.

A view only draws and answers keys. The host reads the API and hands it the answer, so a view has no
network code and the same code runs in both places.

## The stats view (`src/view.rs`)

One player's season: the stat you pick game by game with his five-game form and the season's
average (a braille line chart), every stat as a sparkline a bar per game, the season's line, the
game under the cursor, and his games newest first with a bar each. ←→ moves through the games,
⇥ or 1-8 picks the stat, q closes. It names colors by the terminal's palette (cyan, green, dark
gray), so the pane's theme, or your terminal's, decides how it looks.

## Files

| File | What it is |
|---|---|
| `src/view.rs` | the stats view: state, keys, drawing |
| `src/data.rs` | the API's player stats, as the view reads them |
| `src/ansi.rs` | a ratatui backend that writes escape codes into a string (the web's tty) |
| `src/web.rs` | the Wasm face (`WebStatsView`), wasm32 only |
| `src/bin/cv.rs` | the command line (`--features cli`) |
| `build-web.sh` | builds the Wasm and copies it into the frontend |

## Build

```bash
cargo test                                   # the view drawn into ratatui's test backend
cargo run --release --features cli -- stats wembanyama

# The web app's copy (commit the frontend's changes it makes):
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130   # the version Cargo.toml pins
./build-web.sh ../../frontend
```

The frontend carries the built module (about 330 KB, 130 KB gzipped, loaded only when a view opens),
so Vercel needs no Rust. Nothing here deploys with the features service: the Dockerfile and
`railway.json`'s watch patterns leave `terminal/` out.
