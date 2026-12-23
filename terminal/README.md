# terminal: Court Vision's shell, in Rust

The whole terminal: the shell that runs in the web app's terminal pane, drawn with
[ratatui](https://ratatui.rs). It reads typed bytes the way a program reads stdin, keeps the line,
the history and Tab, runs every command (`cd`, `ls`, `cat`, `today`, `matchup`, `roster`, `fa`, `games`,
`news`, `plays`, `stats`, `view`, `swap`, `add`, `drop`, `auto`, `dime`, the macros), and paints what they
print as escape codes. One crate, two homes:

- **The web app's terminal pane.** Compiled to Wasm (`WebShell`), the shell writes into
  [xterm.js](https://xtermjs.org), a real terminal emulator, which draws the characters and hands
  back the keys. Player names are links (OSC 8): a click opens him in the page's stats pane or on
  Scout.
- **`cv`, a command line.** Built natively, the same shell runs in your own terminal, signed in to
  your account with a token of its own.

## cv, in your own terminal

```bash
cargo install --locked --path terminal --features cli   # from the root of this repository
cv login                 # shows a code; approve it on Court Vision, where you are signed in
cv                       # the shell, starting where you left it; ⌃D or exit leaves
cv ls                    # one line of it, then back to your own shell
cv stats wemby
cv dime "who sits tonight?"
cv logout
```

- **Signing in** never asks for a password or a pasted key. `cv login` shows a code and opens Court
  Vision; you check that the page shows the same code and approve it, and this terminal gets a token
  that reaches only what the terminal uses. The Account desk lists every terminal signed in, and
  signs any of them out.
- **It keeps** the token (`auth.json`) and the shell's history and place (`state.json`) in
  `~/.config/cv`, or `$XDG_CONFIG_HOME/cv`, readable by you alone.
- **A line on its own** starts where the prompt was left (`cv cd paint-beasts`, then `cv ls`). Into
  a pipe or a file it prints plain text. It exits with 0, with 1 when it failed, 127 for a command
  there isn't, and 130 for ⌃C. A write asks `Send to ESPN? [y/N]` as in the shell; in a pipe, where
  there is nobody to ask, it sends only with `-y`.
- **`nav` and `open`** print the address and open it in your browser (over SSH they only print it).
- **`plays`** needs no sign-in outside a team's folder. It follows the live wire until the games end
  or ⌃C; into a pipe it prints what has happened so far. Words after the name keep only some kinds of
  play: `plays spurs rebounds`, `plays wembanyama threes blocks`, `plays steals`.
- **`matchup --watch`** follows it the same way.
- `CV_API` points it at another API (https, or one on this computer), `CV_WIRE` at another live wire
  and `CV_APP` at another app; each API has a sign-in of its own. `NO_COLOR` turns the colors off.

## The one boundary

The shell reaches nothing by itself. Everything outside it is a call to its host, by name, with
JSON in and out (`Host` in `src/shell/mod.rs` has the table): your teams' weeks, a write's plan and
its send, Dime's answer as a stream, a game's plays as they are pushed, moving the page. Answers are
data, never drawn rows: the shell words and lays out everything it prints. In the pane the page
answers (`terminal-host.ts` in the frontend); in `cv` the API and the live wire do (`src/cli/calls.rs`
has each call's request), with your terminal and your browser. So nothing in the shell may depend on
the browser. A call the server doesn't answer yet says so instead of failing.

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
| `src/shell/team.rs` | a team day to day: `today`, `matchup`, `roster`, `fa`, `games`, `news`, `pickups` |
| `src/shell/writes.rs` | `swap`, `start`, `bench`, `add`, `drop`, `ir`, `auto`, `cancel`: the plan, `Send to ESPN? [y/N]`, the send |
| `src/shell/dime.rs` | `dime`: Dime's answer as it streams |
| `src/shell/watch.rs` | `matchup --watch`: the matchup redrawn as the live wire pushes box scores |
| `src/shell/plays.rs` | `plays`: a game's plays (your matchup's, every game's) as the live wire pushes them |
| `src/shell/data.rs` | the host's answers, as the shell reads them |
| `src/shell/tests.rs` | the shell end to end: keys in, a terminal model's screen out (vt100) |
| `src/view.rs` | the stats view (`view`) |
| `src/data.rs` | the API's player stats |
| `src/ansi.rs` | a ratatui backend that writes escape codes into a string |
| `src/web.rs` | the Wasm face (`WebShell`), wasm32 only |
| `src/cli/mod.rs` | `cv` (`--features cli`): what it was asked to do |
| `src/cli/run.rs` | the shell's host and event loop in your own terminal |
| `src/cli/calls.rs` | the shell's calls as the API's requests, and its answers as the shell reads them |
| `src/cli/api.rs` | the API over HTTP: envelopes, errors, Dime's stream |
| `src/cli/screen.rs` | your terminal: its keys, its size, and giving it back as it was |
| `src/cli/sign_in.rs` | `login` and `logout` |
| `src/cli/store.rs` | what is kept in `~/.config/cv` |
| `src/bin/cv.rs` | the program |
| `tests/cli.rs` | the program end to end, against a stand-in for the API |
| `build-web.sh` | builds the Wasm and copies it into the frontend |

## Build

```bash
cargo test                                   # the shell and the view, drawn into terminal models
cargo test --features cli                    # and `cv`
CV_API=http://localhost:8000 cargo run --features cli -- login   # against a backend you run

# The web app's copy (commit the frontend's changes it makes):
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130   # the version Cargo.toml pins
./build-web.sh ../../frontend           # from a committed tree; the copy names the commit
./build-web.sh --check ../../frontend   # is the app's copy exactly this commit's build?
```

The frontend carries the built module (about 915 KB, 330 KB gzipped, loaded only when the pane
first opens), so Vercel needs no Rust. Its `wasm.ts` names the commit the module was built from, and
the build leaves this machine's paths out, so the same toolchain at that commit builds the same
bytes: `--check` there shows the app ships the reviewed shell, whose tests hold the y/N rule for
writes. Nothing here deploys with the features service: the
Dockerfile and `railway.json`'s watch patterns leave `terminal/` out.
