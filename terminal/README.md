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

How to use it, command by command with examples, is on the Developer desk:
[courtvision.dev/developer?view=cli](https://www.courtvision.dev/developer?view=cli). This file is for
who works on it.

## cv, in your own terminal

```bash
cargo install --locked --git https://github.com/court-vision/features cv-terminal --features cli
# or from a checkout, at the root of this repository:
cargo install --locked --path terminal --features cli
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
  play: `plays spurs rebounds`, `plays wembanyama threes blocks`, `plays steals`. `view` needs no sign-in
  there either, except for a team's matchup.
- **`matchup --watch`** follows it the same way.
- `CV_API` points it at another API (https, or one on this computer), `CV_WIRE` at another live wire
  and `CV_APP` at another app; each API has a sign-in of its own. `NO_COLOR` turns the colors off.

## Folders, files and commands

What a team has is a file, and a command is something you do.

```
~
├── paint-beasts/
│   ├── lineup  today  matchup  roster  fa  pickups  news  plays  log
│   └── week/
│       └── thu/            (lineup  matchup  fa  games)
├── games  news  plays      (the whole NBA)
├── scout/  draft/  ai/ …   (the app's desks: nav opens them)
└── bin/                    (every command)
```

`ls` lists a folder, `cat matchup` prints a file, and so does its name alone. A file is a name and
the line that prints it (`src/shell/files.rs`), run in its folder, so `cat ~/paint-beasts/week/thu/fa` is
`fa` as typed there. `help` is about the folder the prompt is in; `help --all` lists every command.
So something new to look at is a file in the folder it is about, and a new command only something new
to do.

## The cat

A command that waits says what for (`cx.wait("reading the games…")`). When the answer takes longer than
a second, a cat dribbles down a court under that line after a mouse, dunks and celebrates while the mouse
slips back past it, and turns around to do it at the other basket, until the answer is in
(`src/shell/cat.rs`). More cats watch from the stands between the baskets, and cheer when it scores.
`dime` has it until the first word of its answer. A quicker command never shows it, and none is held
back for it.

It greets you too when you open the terminal (`Shell::greet`: `cv`, or the pane), under the prompt, once
there and back or until you type. `cat cat` plays it until ⌃C, and every `cat` after that sends out one
more, a little behind the one before it: `cat cat cat` has two.

It stays in where there is no room for the court (56 columns, and 10 rows more than what is shown), into a
pipe, and where the reader has asked for less motion.

## The one boundary

The shell reaches nothing by itself. Everything outside it is a call to its host, by name, with
JSON in and out (`Host` in `src/shell/mod.rs` has the table): your teams' weeks, a write's plan and
its send, Dime's answer as a stream, a game's plays as they are pushed, moving the page. Answers are
data, never drawn rows: the shell words and lays out everything it prints. In the pane the page
answers (`terminal-host.ts` in the frontend); in `cv` the API and the live wire do (`src/cli/calls.rs`
has each call's request), with your terminal and your browser. So nothing in the shell may depend on
the browser. A call the server doesn't answer yet says so instead of failing.

## Named as on any Unix

Where a Unix name means the same thing, it works (`src/shell/unix.rs`). Most are another name for a
command of the shell's own, and the writes among them print their plan and ask, whatever they are called:

- **To watch:** `top` (the matchup, kept up to date), `tail -f` (the plays as they come), `watch <command>`
  (any reading the scores change, run again each time they do; nothing asks on a timer), `who` (who is on
  the court now).
- **To move and let go:** `mv wemby bench` (or `ir`, `UT`, or a player whose place he takes), `rm <player>`,
  `at thu add <player>`, `atq`, `atrm <player>`. `chmod -w <player>` so that nothing drops him
  (`protect`), `chmod +w` to lift it. `-f` doesn't ask, as `-y`.
- **To look things up:** `diff wemby jokic` and `diff tue wed`, `git log` (the moves made) and `git status`
  (those worth making), `df` (the adds and spots left), `whereis <player>`, `less`, `man`.
- **Pipes** (`src/shell/pipe.rs`): `fa | grep C | sort -r fpts | head -5`. `grep`, `sort`, `head`, `tail` and
  `wc` work on a table's rows, so its heading stays and a name stays a link. A pipe on `plays` searches the
  whole game, and `plays spurs | grep dunk` goes on with it: each new play goes through the `grep` as it
  comes (the other filters need an end, so they get what has happened so far). In your own terminal
  `cv fa | grep C` is your shell's pipe, and gets plain text.

- **One after another** (`src/shell/chain.rs`): `cd paint-beasts && view matchup`. Each command runs in the
  folder the one before it left the prompt in, and only once that one worked: a command that fails, a write
  answered no, one ESPN refuses and ⌃C each end the line there. Each has pipes and a `y/N` of its own, and
  what is wrong with how the line is written is said before any of it runs. Tab after a `&&` completes
  where the `cd` before it leads.

What everyone calls a player names him too: `wemby`, `joker`, `sga` (`CALLED` in `src/shell/paths.rs`).

## The docs on the Developer desk

The app's CLI docs take the command list from here: `shell::reference()` (`src/shell/reference.rs`) is
the table `help` prints, with each command's words and flags, the macros, the places and the nicknames,
and `build-web.sh` writes it beside the module (`reference.json`). The words around it, the examples and
their recorded output are in the frontend (`src/components/dev/cli/`), whose tests fail when a command
here has no page there. So a new or changed command is: this crate, `build-web.sh`, then its page.

`Shell::put` types a line on the prompt without running it, for the docs' "try it": a write is still
read, entered and answered by a person, and nothing is typed while a question is in front. For a line
that needs a team it takes a prompt outside one into one first (the page's, else your first).

## `view`: the whole screen

`view` is the one way into anything that takes the whole screen (the alternate screen, as a TUI
does) until q; every other command prints and leaves the prompt. What follows it says which view, and
a word before it settles a name that could be either (`view player washington`):

- **A player's season** (`view wembanyama`, `src/view.rs`): the stat you pick game by game with his
  five-game form and the season's average, every stat as a sparkline, the season's line and his games
  newest first.
- **A game** (`view spurs`, `view sas@dal`, `view game`, `view game wembanyama`; a night after it:
  `view spurs 12/20`; `src/shell/game_view.rs`): the score by period, both box scores sorted by any
  column, the plays, and the margin through the game with the chance to win at each moment. It is
  live: scores and lines come from the live wire's sheet and the plays from its game, on one stream,
  and it reads on a timer only while that stream is away. `[` and `]` turn to the night's other games.
  The plays keep the kinds and the players you pick, by the same rules as `plays` and Scout, and `/`
  searches them as you type, as in `less` and by Scout's rule (`/warriors q4`, `/step-back three`).
  ⏎ on a player opens his season over the game. As much of it is on screen as fits: three panels
  across, two over two, or one at a time.
- **Your matchup** (`view matchup`, `view .`, `view paint-beasts`; a day of it: `view matchup thu`;
  `src/shell/matchup_view.rs`): both lineups spot against spot with each player's line and points, the
  plays of every game the matchup's players are in as one story by the time each happened, and the
  week day by day (the categories, in a category league). `[` and `]` turn the day, `p` keeps one
  player's plays, `/` searches them all, `o` opens his game and ⏎ his season over the matchup. Lines
  and plays change with each push; the points are the server's, by the league's own scoring, read
  again when a push has a line of one of its players. A finished day's plays are read once, when the
  day is opened.

What the two live views share (the plays they hold and how they catch up after a gap, their frames
and keys, the picker of kinds and players) is `src/shell/full.rs`, and `game.rs` runs both on one
stream (`Reads`: a view says what it is missing and is handed each answer).

A view (`Screen` in `src/view.rs`) only draws and answers keys; its command does the reading. Colors
are named by the terminal's palette (cyan, green, dark gray), so the pane's theme, or your
terminal's, decides how it looks.

## Files

| File | What it is |
|---|---|
| `src/shell/mod.rs` | the shell: its host, keys, the live region above the prompt, running a command |
| `src/shell/input.rs` | typed bytes as keys (escape sequences, paste) |
| `src/shell/line.rs` | the line being typed (readline's keys) |
| `src/shell/paths.rs` | the folders (`/<team>/week/<day>`, the desks, `/bin`), the words of a line, Tab |
| `src/shell/files.rs` | the files in each folder: a name, and the command that prints it |
| `src/shell/print.rs` | output as ratatui buffers, then rows of escape codes, links included |
| `src/shell/cmds.rs` | the commands, and `help` |
| `src/shell/team.rs` | a team day to day: `today`, `matchup`, `roster`, `fa`, `games`, `news`, `pickups` |
| `src/shell/unix.rs`, `src/shell/pipe.rs` | the Unix names (`top`, `mv`, `at`, `git log`), and pipes (`grep`, `sort`, `head`, `wc`) |
| `src/shell/chain.rs` | a line's commands, one after another (`&&`), and what runs each |
| `src/shell/writes.rs` | `swap`, `start`, `bench`, `add`, `drop`, `ir`, `auto`, `cancel`, `protect`: the plan, `Send to ESPN? [y/N]`, the send |
| `src/shell/dime.rs` | `dime`: Dime's answer as it streams |
| `src/shell/watch.rs` | `matchup --watch`: the matchup redrawn as the live wire pushes box scores |
| `src/shell/plays.rs` | `plays`: a game's plays (your matchup's, every game's) as the live wire pushes them |
| `src/shell/game.rs` | `view`: which view was asked for, and what a live view reads and is pushed |
| `src/shell/game_view.rs` | the game view: what it holds, its keys, its drawing |
| `src/shell/matchup_view.rs` | the matchup view, the same |
| `src/shell/full.rs` | what the two live views share |
| `src/shell/find.rs` | their `/`: what is typed, and the plays that have it |
| `src/shell/reference.rs`, `examples/reference.rs` | the commands as data, for the CLI docs |
| `src/shell/data.rs` | the shell's names for the answers it reads, and what the host itself says |
| `src/generated/` | the API's routes and answers and the live wire's messages, by their contracts: written by `generate-types.sh`, never by hand |
| `src/shell/tests.rs` | the shell end to end: keys in, a terminal model's screen out (vt100) |
| `src/view.rs` | what a full-screen view is, and the stats view |
| `src/data.rs` | what the stats view reads |
| `src/ansi.rs` | a ratatui backend that writes escape codes into a string |
| `src/web.rs` | the Wasm face (`WebShell`), wasm32 only |
| `src/cli/mod.rs` | `cv` (`--features cli`): what it was asked to do |
| `src/cli/run.rs` | the shell's host and event loop in your own terminal |
| `src/cli/calls.rs` | the shell's calls as the API's requests |
| `src/cli/api.rs` | the API over HTTP: envelopes, errors, Dime's stream |
| `src/cli/screen.rs` | your terminal: its keys, its size, and giving it back as it was |
| `src/cli/sign_in.rs` | `login` and `logout` |
| `src/cli/store.rs` | what is kept in `~/.config/cv` |
| `src/bin/cv.rs` | the program |
| `tests/cli.rs` | the program end to end, against a stand-in for the API |
| `generate-types.sh` | writes `src/generated/` from the backend's code, with [typestry](https://github.com/court-vision/typestry) |
| `build-web.sh` | builds the Wasm and copies it into the frontend |

## Build

```bash
cargo test                                   # the shell and the view, drawn into terminal models
cargo test --features cli                    # and `cv`
CV_API=http://localhost:8000 cargo run --features cli -- login   # against a backend you run

# The web app's copy (commit the frontend's changes it makes):
cargo install --locked wasm-bindgen-cli --version 0.2.130   # the version Cargo.toml pins
./build-web.sh ../../frontend           # from a committed tree; the copy names the commit
./build-web.sh --check ../../frontend   # is the app's copy exactly this commit's build?
```

A new route or field of the API's: write it in the backend, name the route in `generate-types.sh`, and
run that with the backend's checkout beside this repo. The answers' types are the backend's own, so
nothing here says again what is in one.

The frontend carries the built module (about 1.3 MB, 450 KB gzipped, loaded only when the pane
first opens), so Vercel needs no Rust. Its `wasm.ts` names the commit the module was built from, and
the build leaves this machine's paths out and pins its Rust (`rust-toolchain.toml`), so any machine
builds the same bytes at that commit: `--check` there shows the app ships the reviewed shell, whose
tests hold the y/N rule for writes. The frontend's "Terminal module" workflow runs it for every change
to its copy. Nothing here deploys with the features service: the
Dockerfile and the service's watch paths on Railway leave `terminal/` out.
