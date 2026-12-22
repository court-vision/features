# terminal: Court Vision's shell, in Rust

The whole terminal: the shell that runs in the web app's terminal pane, drawn with
[ratatui](https://ratatui.rs). It reads typed bytes the way a program reads stdin, keeps the line,
the history and Tab, runs every command (`cd`, `ls`, `stats`, `view`, `swap`, `add`, `drop`,
`dime`, the macros), and paints what they print as escape codes. One crate, two homes:

- **The web app's terminal pane.** Compiled to Wasm (`WebShell`), the shell writes into
  [xterm.js](https://xtermjs.org), a real terminal emulator, which draws the characters and hands
  back the keys. Player names are links (OSC 8): a click opens him in the page's stats pane or on
  Scout.
- **`cv`, a command line.** Built natively, the same code draws in your own terminal through
  crossterm. Today it runs the stats view (`cargo run --release --features cli -- stats wembanyama`,
  the public API, no sign-in); the whole shell runs there once sign-in outside the browser exists
  (step 3 of the plan on the Backboard row `terminal-wasm-shell`).

## The one boundary

The shell reaches nothing by itself. Everything outside it is a call to its host, by name, with
JSON in and out (`Host` in `src/shell/mod.rs` has the table): your teams' weeks, a write's plan and
its send, Dime's answer as a stream, moving the page. Answers are data, never drawn rows: the shell
words and lays out everything it prints. In the pane the page answers (`terminal-host.ts` in the
frontend); in `cv` the API and your terminal will. So nothing in the shell may depend on the browser.

`view` takes the whole screen (the alternate screen, as a TUI does) until q: one player's season,
the stat you pick game by game with his five-game form and the season's average, every stat as a
sparkline, the season's line and his games newest first (`src/view.rs`). Colors are named by the
terminal's palette (cyan, green, dark gray), so the pane's theme, or your terminal's, decides how it
looks.

## Files

| File | What it is |
|---|---|
| `src/shell/mod.rs` | the shell: its host, keys, the live region above the prompt, running a command |
| `src/shell/input.rs` | typed bytes as keys (escape sequences, paste) |
| `src/shell/line.rs` | the line being typed (readline's keys) |
| `src/shell/paths.rs` | the folders (`/week/<team>/<day>`, the desks), the words of a line, Tab |
| `src/shell/print.rs` | output as ratatui buffers, then rows of escape codes, links included |
| `src/shell/cmds.rs` | the commands, and `help` |
| `src/shell/writes.rs` | `swap`, `start`, `bench`, `add`, `drop`: the plan, `Send to ESPN? [y/N]`, the send |
| `src/shell/dime.rs` | `dime`: Dime's answer as it streams |
| `src/shell/data.rs` | the host's answers, as the shell reads them |
| `src/shell/tests.rs` | the shell end to end: keys in, a terminal model's screen out (vt100) |
| `src/view.rs` | the stats view (`view`) |
| `src/data.rs` | the API's player stats |
| `src/ansi.rs` | a ratatui backend that writes escape codes into a string |
| `src/web.rs` | the Wasm face (`WebShell`), wasm32 only |
| `src/bin/cv.rs` | the command line (`--features cli`) |
| `build-web.sh` | builds the Wasm and copies it into the frontend |

## Build

```bash
cargo test                                   # the shell and the view, drawn into terminal models
cargo run --release --features cli -- stats wembanyama

# The web app's copy (commit the frontend's changes it makes):
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130   # the version Cargo.toml pins
./build-web.sh ../../frontend           # from a committed tree; the copy names the commit
./build-web.sh --check ../../frontend   # is the app's copy exactly this commit's build?
```

The frontend carries the built module (about 785 KB, 290 KB gzipped, loaded only when the pane
first opens), so Vercel needs no Rust. Its `wasm.ts` names the commit the module was built from, and
the build leaves this machine's paths out, so the same toolchain at that commit builds the same
bytes: `--check` there shows the app ships the reviewed shell, whose tests hold the y/N rule for
writes. Nothing here deploys with the features service: the
Dockerfile and `railway.json`'s watch patterns leave `terminal/` out.
