//! Court Vision's shell: the program that runs in the web app's terminal pane, and in your own
//! terminal as `cv`. It reads typed bytes the way a program reads stdin ([`input`]), keeps the line
//! being typed ([`line`](mod@line)), the prompt, history and Tab ([`paths`]), runs the commands, and paints
//! everything it prints with ratatui ([`print`](mod@print)).
//!
//! The shell reaches nothing by itself. Everything outside it goes through its [`Host`]: the screen
//! (escape codes), and calls by name for what the app knows or does (your teams' weeks, a write's
//! plan and its send, Dime's answer, moving the page). In the browser the host is the pane (xterm.js
//! and the page); in your terminal it is the `cv` binary (crossterm and the API). So the same shell,
//! byte for byte, runs in both.
//!
//! What it shows: the output printed so far, in the terminal's scrollback, and under it a live
//! region the shell redraws: what a running command shows until it lands (a read, Dime writing),
//! then the prompt and the line, then Tab's choices. `view` takes the whole screen (the alternate
//! screen, as a TUI does) until q.

pub mod data;
pub mod input;
pub mod line;
pub mod paths;
pub mod print;

mod cat;
mod chain;
mod cmds;
mod dime;
mod files;
mod find;
mod full;
mod game;
mod game_view;
mod matchup_view;
mod pipe;
mod plays;
mod reference;
mod team;
pub(crate) mod unix;
mod watch;
mod writes;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::future::{poll_fn, Future};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use ratatui::Terminal;
use serde::Deserialize;
use serde_json::{json, Value};
use unicode_width::UnicodeWidthStr;

use crate::ansi::AnsiBackend;
use crate::data::ViewInput;
use crate::generated::api::PlayerSearchData;
use crate::view::{Flow, Key, Screen, StatsView};
use data::{PageIn, TeamWeek, WorldIn};
use input::{In, Reader};
use line::Line;
use paths::{
    path_text, place_of, place_path, place_team, shell_teams, Candidate, Place, ShellDay,
    ShellPlayer, ShellTeam, World,
};
use print::{acc, dim, paint, plain, rows, Block, Doc, Mark, Row, Seg};

pub use reference::reference;

/// Codes that take the cursor from row `from` of the live region to the caret, or hide it.
fn caret_codes(from: u16, caret: Option<(u16, u16)>) -> String {
    let Some((r, c)) = caret else {
        return "\x1b[?25l".into();
    };
    let mut s = String::new();
    if from > r {
        s.push_str(&format!("\x1b[{}A", from - r));
    } else if r > from {
        s.push_str(&format!("\x1b[{}B", r - from));
    }
    s.push('\r');
    if c > 0 {
        s.push_str(&format!("\x1b[{c}C"));
    }
    s.push_str("\x1b[?25h");
    s
}

/// The rows of a live region that changed, each written over itself, from the cursor on row `from`
/// back to the caret, or to where [`State::frame`] leaves a hidden one: after the last row's last cell.
fn changed_codes(old: &[Row], new: &[Row], from: u16, caret: Option<(u16, u16)>) -> String {
    // The cursor isn't seen on its way to the rows and back.
    let mut s = String::from(caret.map_or("", |_| "\x1b[?25l"));
    let mut at = i32::from(from);
    let mut to = |s: &mut String, row: usize| {
        match row as i32 - at {
            0 => {}
            up if up < 0 => s.push_str(&format!("\x1b[{}A", -up)),
            down => s.push_str(&format!("\x1b[{down}B")),
        }
        s.push('\r');
        at = row as i32;
    };
    for (i, (was, row)) in old.iter().zip(new).enumerate() {
        if was != row {
            to(&mut s, i);
            s.push_str(&row.codes);
            if row.width < was.width {
                s.push_str("\x1b[K");
            }
        }
    }
    if caret.is_some() {
        s.push_str(&caret_codes(at as u16, caret));
        return s;
    }
    let last = new.len() - 1;
    to(&mut s, last);
    if new[last].width > 0 {
        s.push_str(&format!("\x1b[{}C", new[last].width));
    }
    s
}

/// The caret's row changed only at its end, where the caret was and is: the codes for just that
/// (the letters added, or a step back and an erase). None when the row changed any other way.
/// A row's codes leave out the blanks at its end, so the caret may sit past them.
fn typed_codes(
    old: &Row,
    old_caret: Option<(u16, u16)>,
    new: &Row,
    caret: Option<(u16, u16)>,
) -> Option<String> {
    let (Some((_, was)), Some((_, at))) = (old_caret, caret) else {
        return None;
    };
    // A styled row ends in a reset; what the row holds comes before it.
    let body = |r: &Row| {
        r.codes
            .strip_suffix("\x1b[0m")
            .unwrap_or(&r.codes)
            .to_string()
    };
    let spaces = |s: &str| s.len() - s.trim_start_matches(' ').len();
    if at > was && at == new.width && was >= old.width {
        let before = body(old);
        let added = new.codes.strip_prefix(before.as_str())?;
        // The blanks the caret sat past are on screen already.
        let gap = usize::from(was - old.width);
        let added = added.get(gap..).filter(|_| spaces(added) >= gap)?;
        // The row ended in the reset, so the letters added must be in the plain look or set their own.
        let plain_end = before
            .rfind("\x1b[")
            .is_none_or(|i| before[i..].starts_with("\x1b[0m"));
        (plain_end || added.starts_with("\x1b[0")).then(|| added.to_string())
    } else if at < was && was >= old.width && at >= new.width {
        let rest = old.codes.strip_prefix(body(new).as_str())?;
        (spaces(rest) >= usize::from(at - new.width)).then(|| format!("\x1b[{}D\x1b[K", was - at))
    } else {
        None
    }
}

/// A future the shell awaits: a host's answer, a command.
pub type Fut<T> = Pin<Box<dyn Future<Output = T>>>;

/// Why a host's call didn't answer.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Failure {
    /// The API's error code (`AI_CONVERSATION_NOT_FOUND`), or the host's own.
    pub code: String,
    pub message: String,
    /// A stream that dropped after the other side took the request (Dime finishes the turn anyway).
    pub cut: bool,
}

impl Failure {
    pub fn new(message: impl Into<String>) -> Self {
        Failure {
            message: message.into(),
            ..Default::default()
        }
    }
}

/// Where the shell runs, and everything it reaches there.
///
/// The calls, by name (`args` and the answer are JSON; see `data.rs` for the answers):
///
/// | call | args | answer |
/// |---|---|---|
/// | `persist` | `{history, cwd, dimeLast}` | nothing: keep them for the next start |
/// | `cwd` | `{path, teamId}` | nothing: the prompt moved (the pane reads that team's week) |
/// | `week` | `{teamId}` | [`TeamWeek`], once it is read |
/// | `market` | `{teamId}` | [`TeamWeek`] with the free agents read |
/// | `macro` | `{teamId, name, n, word, day}` | [`data::Picks`], or a failure saying why not |
/// | `plan` | `{teamId, day, op}` | `{plan}` ([`data::Plan`]), or a failure saying why not |
/// | `send` / `forget` | `{id, teamId}` | [`data::Sent`] / nothing |
/// | `terminal` | `{teamId, what, query}` | what the server answers `today`, `matchup`, `fa`, `roster`, `games`, `pickups` or `news` with ([`data::MatchupRead`] and the like): `GET /v1/internal/terminal/{teamId}/{what}?query`, or with no team `GET /v1/terminal/{what}?query` (`games` and `news` only). The host adds the reader's zone (`tz`); an answer with no data is a failure with its message |
/// | `overview` | `{}` | the API's [`TeamsOverviewData`](crate::generated::api::TeamsOverviewData) |
/// | `stats` | `{nbaId}` or `{espnId}` | the API's player stats, or null |
/// | `search` | `{q, limit}` (no limit: 12) | the API's [`PlayerSearchData`] |
/// | `dime_new` | `{teamId}` | `{id}`: a new chat |
/// | `dime_turn` | `{conversationId, question, place, stream}` | nothing once the stream ends; its events come through [`Shell::event`], with `{"event": "_sent"}` once the question is taken and `{"event": "_open"}` once the chat holds it |
/// | `dime_stop` | `{stream}` | nothing: stop reading that stream |
/// | `dime_settle` | `{conversationId}` | nothing: the chat's turn ended (the app rereads it) |
/// | `games` | `{date}` (null: tonight, by the NBA's day) | the API's games of that date |
/// | `team_games` | `{team}` (`SAS`) | the API's schedule of that team, the whole season, or null |
/// | `game_detail` | `{date, gameId}` | the API's read of that game (its score by period, its score's history, its box lines), or null |
/// | `team_live` | `{team}` (`SAS`) | the API's read of that team's next game, with who may miss it, or null |
/// | `game_plays` | `{date, gameId}` | the API's plays of that game (`{rev, final, plays}`), or null |
/// | `plays` | `{games, sheet, stream}` (game ids) | nothing, once stopped: holds the live wire's stream of those games' plays (with `sheet`, of the night's scores and lines too), and reconnects it when it drops; through [`Shell::event`] come `{"event": "_up"}` each time it is up (the shell then reads the games), `{"event": "_lost"}` when it drops, and `{"event": "plays", "data": …}` with each change as the wire sent it (of the sheet: `snapshot`, `lines` and `final`) |
/// | `live` | `{stream}` | the same for the night's box scores: `{"event": "lines", "data": …}` with the players' lines that changed, and `{"event": "final", "data": …}` when a game ends |
/// | `plays_stop` | `{stream}` | nothing: stop that stream (of `plays` or `live`) |
/// | `nav` | `{path, href, teamId, day}` | nothing, or a failure: move the page (the command line opens it in a browser) |
/// | `open` | `{name, nbaId, espnId}` | `{where}`: open a player (the stats pane, Scout, a browser) |
/// | `mode` | `{view}` | nothing: a full-screen view opened (its title) or closed (null) |
/// | `sleep` | `{ms}` | nothing, after that long |
/// | `beat` | `{ms}` | nothing, after that long, to the cat that plays while a command waits and when the terminal opens; a failure where nothing should move (a reader who asked for less motion), and it stays in |
/// | `moving` | `{on}` | nothing: the cat came out, or went. Told before what is written then. A screen that is read aloud as it is written isn't, meanwhile |
/// | `blur` | `{}` | nothing: give the keyboard back to the page |
/// | `exit` | `{code, then}` | nothing: close the shell. `code` is how a line run on its own went (0, 1, or 130 for ⌃C), `then` what the command line does next (`login`, `logout`) |
/// | `teams` | `{}` | nothing: read your teams again, they couldn't be read ([`WorldIn::failed`]); the world says how it went |
/// | `whoami` | `{}` | [`data::Me`]: the account the command line is signed in to |
pub trait Host {
    /// Escape codes for the screen.
    fn write(&self, codes: &str);
    /// One call to the app's side.
    fn call(&self, kind: &str, args: Value) -> Fut<Result<Value, Failure>>;
    /// Runs a task on the event loop (the page's, or the command line's).
    fn spawn(&self, task: Fut<()>);
}

/// How the shell starts: the screen's size, what was kept from last time, and where it runs.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Init {
    pub cols: u16,
    pub rows: u16,
    /// The app's address, for links (`https://www.courtvision.dev`).
    pub origin: String,
    pub history: Vec<String>,
    pub cwd: Option<Vec<String>>,
    /// The last chat `dime -c` follows from each place.
    pub dime_last: HashMap<String, i64>,
    /// `pane` or `cli`: a few words differ (the pane's backtick, the command line's ⌃D).
    pub home: String,
    /// The viewer's time zone, for the times Dime's asks carry: minutes east of UTC, and its name.
    pub tz_offset: i32,
    pub tz_name: String,
    /// One line run on its own (`cv ls`), then the shell closes: it shows what the line prints and
    /// nothing of its own (no welcome, no prompt), and the history stays as it was.
    pub once: bool,
    /// Nothing to draw on and nobody to ask (a pipe, a file): only what a command prints for good.
    pub batch: bool,
}

const HISTORY_MAX: usize = 200;

/// What stops a running command on ⌃C.
#[derive(Clone)]
pub(crate) enum Interrupt {
    /// It stops where it is: what it showed goes, and "^C" is printed.
    Cancel,
    /// It is told ([`Cx::stopped`]) and ends in its own words; the call, if any, tells the host.
    Soft(Option<(&'static str, Value)>),
    /// It can't be stopped now (a send is out): ⌃C waits for it, and stops what the line would run next.
    Hold,
}

struct Ask {
    prompt: Vec<Seg>,
    answer: Option<String>,
    waker: Option<Waker>,
}

/// A view on the whole screen. Its command holds it too, where what it reads changes what is drawn
/// ([`Cx::redraw`]).
struct ViewRun {
    view: Rc<RefCell<dyn Screen>>,
    term: Terminal<AnsiBackend>,
    /// Where its command listens: a key that asks for something is an event of it (`_key`).
    stream: Option<u32>,
    done: bool,
    waker: Option<Waker>,
}

impl ViewRun {
    /// Draws the view, and what changed on screen as codes.
    fn draw(&mut self) -> String {
        let view = self.view.borrow();
        let Ok(_) = self.term.draw(|f| view.draw(f));
        self.term.backend_mut().take()
    }
}

#[derive(Default)]
struct CancelFlag {
    /// ⌃C under [`Interrupt::Cancel`]: the job ends now.
    set: Cell<bool>,
    /// ⌃C under [`Interrupt::Soft`].
    stop: Cell<bool>,
    /// ⌃C under [`Interrupt::Hold`]: the job goes on, and the line ends with it.
    held: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

struct Job {
    token: u32,
    live: Doc,
    /// How far into `live` is printed above it already (a live doc taller than the screen). A
    /// place in the doc, not a count of rows: at another width the rest is laid out from there.
    printed: Mark,
    /// How far into `live` can't change any more ([`Cx::live_until`]): only that much is printed
    /// before the command ends.
    settled: Mark,
    /// What `live` says is that it waits for an answer ([`Cx::wait`]): the cat may play under it.
    waits: bool,
    /// The picture the cat is at, once it is out.
    cat: Option<usize>,
    /// How many cats are on the court (`cat cat cat`).
    cats: usize,
    /// Someone counts the cat's beats ([`cat::play`]).
    beating: bool,
    interrupt: Interrupt,
    ask: Option<Ask>,
    view: Option<ViewRun>,
    cancel: Rc<CancelFlag>,
    /// It closes the shell when it ends (`exit`), and what the command line does then (`login`).
    leaves: Option<Option<String>>,
}

/// Tab's choices under the prompt.
struct Menu {
    start: usize,
    candidates: Vec<Candidate>,
    /// The one lit, and on the line.
    index: Option<usize>,
    /// The line up to the caret as it stood when the menu opened, for Esc.
    base: String,
    /// What followed the caret.
    tail: String,
    /// The first of the rows shown: the picker scrolls to keep the lit one in view.
    top: usize,
}

/// What a stream's host pushed, waiting for its reader.
#[derive(Default)]
struct StreamQ {
    events: std::collections::VecDeque<Value>,
    waker: Option<Waker>,
}

/// A question whose reading ⌃C stopped before the server said it took it.
pub(crate) struct LetGo {
    /// Whose chat `-c` follows, by [`State::dime_last`]'s key.
    pub key: String,
    pub chat: i64,
    /// The chat it followed then.
    pub was: Option<i64>,
}

/// A Tab that waits on an answer: the line and what stood before the caret, and whether it was ⇧⇥.
#[derive(Clone)]
struct Waiting {
    line: String,
    before: String,
    back: bool,
}

impl Waiting {
    fn on(line: &str, before: &str, back: bool) -> Waiting {
        Waiting {
            line: line.into(),
            before: before.into(),
            back,
        }
    }
}

pub(crate) struct State {
    cols: u16,
    rows: u16,
    origin: String,
    home: String,
    tz_offset: i32,
    tz_name: String,
    once: bool,
    batch: bool,
    /// How the command in front (or the last one) went: 0, 1 once it printed an error or said it
    /// failed, 127 when there is no such command.
    code: i32,
    /// ⌃C was its answer, or closed its view.
    interrupted: bool,
    reader: Reader,
    line: Line,
    history: Vec<String>,
    walk: Option<(usize, String)>,
    cwd: Option<Vec<String>>,
    /// The team the cwd's folder named when the teams were last read: a folder is only the
    /// team's name for now, so a new list of teams moves the prompt with the team, not the name.
    cwd_team_id: Option<i64>,
    prev: Option<Vec<String>>,
    teams: Option<Vec<ShellTeam>>,
    /// Why your teams couldn't be read, until they are asked for again.
    teams_failed: Option<String>,
    demo: bool,
    signed_in: bool,
    page: Option<PageIn>,
    /// The cwd's team's week, as last read, and its days as folders.
    week: Option<Rc<TeamWeek>>,
    days: Vec<ShellDay>,
    /// Who is signed in (an opaque key): `dime -c` follows each account's own chats.
    user: Option<String>,
    menu: Option<Menu>,
    job: Option<Job>,
    dime_last: HashMap<String, i64>,
    /// A line whose Tab waits on an answer (the free agents, a macro), and whether it was ⇧⇥: Tab
    /// runs again, the same way, when it comes.
    tab_when_ready: Option<Waiting>,
    /// The line put on the prompt wants a team's folder, and your teams weren't read yet.
    team_wanted: bool,
    /// A macro's players, by its word and the day, for Tab (dropped after each command).
    macro_tab: HashMap<String, Vec<Candidate>>,
    /// Counts the times `macro_tab` was forgotten, so a late answer can tell it is stale.
    macro_gen: u64,
    /// The players the directory found, by the letters looked up, for Tab: None while they are
    /// looked for. Kept and dropped as `macro_tab` is.
    name_tab: BTreeMap<String, Option<Vec<ShellPlayer>>>,
    streams: HashMap<u32, StreamQ>,
    /// Questions ⌃C let go of before the server's answer began, by their streams.
    let_go: HashMap<u32, LetGo>,
    waiters: Vec<Waker>,
    /// The live region on screen: how many rows, and the row the cursor sits on.
    shown: (u16, u16),
    /// The cat is among them, as the host was told (`moving`).
    moving: bool,
    /// The cat that greets you: which opening of the terminal it is for, and the picture it is at.
    door: Option<(u32, usize)>,
    /// Its rows as written, and where the caret was (None: hidden), so the next frame can write
    /// only what changed.
    drawn: Vec<Row>,
    drawn_caret: Option<(u16, u16)>,
    seq: u32,
    /// Escape codes to write, and calls to make, once the state is let go.
    out: String,
    calls: Vec<(&'static str, Value)>,
    wake: Vec<Waker>,
}

pub(crate) struct Core {
    host: Rc<dyn Host>,
    st: RefCell<State>,
}

/// The shell. Its host hands it what was typed ([`Shell::input`]), the screen's size, and what the
/// app tells it ([`Shell::set_world`]); it writes to the screen through the host.
pub struct Shell {
    core: Rc<Core>,
}

impl Shell {
    pub fn new(host: Rc<dyn Host>, init: Init) -> Shell {
        let st = State {
            cols: init.cols.max(20),
            rows: init.rows.max(4),
            origin: init.origin,
            home: if init.home.is_empty() {
                "pane".into()
            } else {
                init.home
            },
            tz_offset: init.tz_offset,
            tz_name: init.tz_name,
            once: init.once,
            batch: init.batch,
            code: 0,
            interrupted: false,
            reader: Reader::default(),
            line: Line::default(),
            history: init.history,
            walk: None,
            cwd: init.cwd.map(paths::kept),
            cwd_team_id: None,
            prev: None,
            teams: None,
            teams_failed: None,
            demo: false,
            signed_in: false,
            page: None,
            week: None,
            days: vec![],
            user: None,
            menu: None,
            job: None,
            dime_last: init.dime_last,
            tab_when_ready: None,
            team_wanted: false,
            macro_tab: HashMap::new(),
            macro_gen: 0,
            name_tab: BTreeMap::new(),
            streams: HashMap::new(),
            let_go: HashMap::new(),
            waiters: vec![],
            shown: (0, 0),
            moving: false,
            door: None,
            drawn: vec![],
            drawn_caret: None,
            seq: 0,
            out: String::new(),
            calls: vec![],
            wake: vec![],
        };
        let shell = Shell {
            core: Rc::new(Core {
                host,
                st: RefCell::new(st),
            }),
        };
        shell.core.update(|st| {
            if st.once {
                return;
            }
            // Bracketed paste: a pasted line is typed, never run.
            st.out.push_str("\x1b[?2004h");
            let close = if st.home == "cli" {
                "⌃D quits"
            } else {
                "` closes"
            };
            let welcome = vec![line_block(vec![dim(format!(
                "Court Vision terminal · help lists the commands · ⇥ completes · {close}"
            ))])];
            st.print(&welcome);
        });
        shell
    }

    /// You opened the terminal (it started, or its pane came back): the cat greets you under the
    /// prompt, unless something is in front or on the line already.
    pub fn greet(&self) {
        let visit = self.core.update(|st| {
            let free = st.job.is_none() && st.line.is_empty() && st.menu.is_none() && !st.once;
            free.then(|| {
                st.seq += 1;
                st.door = Some((st.seq, 0));
                st.seq
            })
        });
        if let Some(visit) = visit {
            let greet = cat::greet(self.core.clone(), visit);
            self.core.host.spawn(Box::pin(greet));
        }
    }

    /// What was typed (or pasted), as the terminal sends it.
    pub fn input(&self, data: &str) {
        let keys = self.core.update(|st| {
            st.door = None;
            st.reader.read(data)
        });
        for k in keys {
            self.key(k);
        }
        self.core.update(|st| {
            // The line that waited for a team is gone, and so is what it waited for.
            if st.line.is_empty() {
                st.team_wanted = false;
            }
            st.frame()
        });
    }

    /// Runs a line as if it were typed and entered (a click on the pane's path).
    pub fn run(&self, line: &str) {
        let idle = self.core.update(|st| st.job.is_none());
        if !idle {
            return;
        }
        self.core.update(|st| {
            st.line.set(line);
            st.menu = None;
            st.door = None;
        });
        self.enter();
        self.core.update(|st| st.frame());
    }

    /// Puts a line on the prompt and leaves it there, to be read or changed and then entered (the
    /// docs' "try it", which may offer a write). What was being typed gives way, and ⌃Y brings it
    /// back. False, and nothing is typed, while a command, a view or a question is in front: a
    /// line that lands in a `[y/N]` would answer it.
    ///
    /// `team`: the line needs a team's folder, so a prompt outside one goes into the page's team,
    /// else your first, and says so before you press ⏎.
    pub fn put(&self, line: &str, team: bool) -> bool {
        let took = self.core.update(|st| {
            if st.job.is_some() {
                return false;
            }
            st.menu = None;
            st.door = None;
            st.walk = None;
            st.tab_when_ready = None;
            st.line.end();
            if !st.line.is_empty() {
                st.line.kill_start();
            }
            st.line.insert(&line.replace(['\r', '\n'], " "));
            st.team_wanted = team;
            st.enter_team();
            st.frame();
            true
        });
        self.read_cwd_week();
        took
    }

    /// A click on one of Tab's choices: it goes on the line, as Tab to it and Enter would.
    pub fn pick(&self, index: usize) {
        self.core.update(|st| {
            let Some(m) = st.menu.take() else { return };
            let Some(c) = m.candidates.get(index) else {
                return;
            };
            let lead = format!("{}{}", prefix_chars(&m.base, m.start), c.value);
            let at = lead.chars().count();
            st.line.set_at(&join_tail(&lead, &m.tail), at);
            st.frame();
        });
    }

    /// The codes that take the live region off the screen, before the emulator resizes (it reflows
    /// what is printed, so the region is drawn again only after, at the new size).
    pub fn before_resize(&self) -> String {
        let mut st = self.core.st.borrow_mut();
        if st.job.as_ref().is_some_and(|j| j.view.is_some()) {
            return String::new();
        }
        st.erase()
    }

    /// The screen's new size. A host that couldn't call [`Shell::before_resize`] first (your own
    /// terminal says it was resized only once it was) has the region taken off as it now lies.
    pub fn resize(&self, cols: u16, rows: u16) {
        self.core.update(|st| {
            if cols != st.cols {
                let e = st.erase_rewrapped(cols);
                st.out.push_str(&e);
            }
            st.cols = cols.max(20);
            st.rows = rows.max(4);
            if let Some(v) = st.job.as_mut().and_then(|j| j.view.as_mut()) {
                v.term.backend_mut().resize(cols, rows);
                let _ = v.term.resize(ratatui::layout::Rect::new(0, 0, cols, rows));
                let codes = v.draw();
                st.out.push_str(&codes);
                return;
            }
            st.frame();
        });
    }

    /// What the app says of where the shell runs: your teams, the demo, the page.
    pub fn set_world(&self, world: WorldIn) {
        self.core.update(|st| {
            st.demo = world.demo;
            st.signed_in = world.signed_in;
            st.user = world.user;
            st.teams = world.teams.map(|t| shell_teams(&t));
            st.teams_failed = world.failed;
            st.page = world.page;
            st.settle_cwd();
            st.enter_team();
            st.notify();
            if st.job.is_none() {
                st.frame();
            }
        });
        self.read_cwd_week();
    }

    /// One event of a stream a host call is reading (Dime's answer).
    pub fn event(&self, stream: u32, event: Value) {
        self.core.update(|st| {
            let Some(q) = st.streams.get_mut(&stream) else {
                if event["event"] == "_open" {
                    st.opened_after_all(stream);
                }
                return;
            };
            q.events.push_back(event);
            if let Some(w) = q.waker.take() {
                st.wake.push(w);
            }
        });
    }

    // -----------------------------------------------------------------------
    // Keys
    // -----------------------------------------------------------------------

    fn key(&self, k: In) {
        enum Busy {
            Idle,
            Ask,
            View,
            Run,
        }
        let busy = {
            let st = self.core.st.borrow();
            match &st.job {
                None => Busy::Idle,
                Some(j) if j.view.as_ref().is_some_and(|v| !v.done) => Busy::View,
                Some(j) if j.ask.as_ref().is_some_and(|a| a.answer.is_none()) => Busy::Ask,
                Some(_) => Busy::Run,
            }
        };
        match busy {
            Busy::View => self.core.update(|st| st.view_key(k)),
            Busy::Ask => self.core.update(|st| st.ask_key(k)),
            Busy::Run => match k {
                In::Ctrl('c') => self.interrupt(),
                In::Esc => self.core.update(|st| st.calls.push(("blur", json!({})))),
                _ => {}
            },
            Busy::Idle => self.prompt_key(k),
        }
    }

    fn interrupt(&self) {
        self.core.update(|st| {
            let Some(job) = st.job.as_mut() else { return };
            let flag = job.cancel.clone();
            match job.interrupt.clone() {
                Interrupt::Cancel => flag.set.set(true),
                Interrupt::Soft(call) => {
                    flag.stop.set(true);
                    st.calls.extend(call);
                }
                Interrupt::Hold => {
                    flag.held.set(true);
                    return;
                }
            }
            let waker = flag.waker.borrow_mut().take();
            st.wake.extend(waker);
        });
    }

    fn prompt_key(&self, k: In) {
        // Anything but the menu's keys lets it go, keeping what is lit on the line (Esc and Enter
        // decide what stays). ↑ and ↓ move through it as ⇧⇥ and ⇥ do.
        let menu_open = self.core.st.borrow().menu.is_some();
        let walks = matches!(k, In::Up | In::Down | In::Ctrl('p') | In::Ctrl('n'));
        if menu_open && !walks && !matches!(k, In::Tab | In::BackTab | In::Esc | In::Enter) {
            self.core.update(|st| st.menu = None);
        }
        if menu_open && walks {
            self.tab(matches!(k, In::Up | In::Ctrl('p')));
            return;
        }
        match k {
            In::Enter => {
                let lit = self.core.update(|st| match &st.menu {
                    Some(m) if m.index.is_some() => {
                        st.menu = None;
                        true
                    }
                    _ => false,
                });
                if !lit {
                    self.enter();
                }
            }
            In::Tab => self.tab(false),
            In::BackTab => self.tab(true),
            In::Esc => self.core.update(|st| {
                if let Some(m) = st.menu.take() {
                    let at = m.base.chars().count();
                    st.line.set_at(&format!("{}{}", m.base, m.tail), at);
                } else {
                    st.calls.push(("blur", json!({})));
                }
            }),
            In::Ctrl('c') => self.core.update(|st| {
                let mut segs = st.prompt_segs();
                segs.push(plain(format!("{}^C", st.line.text())));
                st.print(&[line_block(segs)]);
                st.line.clear();
                st.walk = None;
            }),
            In::Ctrl('l') => self.core.update(|st| st.clear_screen()),
            In::Ctrl('d') => self.core.update(|st| {
                if st.line.is_empty() {
                    st.calls.push(("exit", json!({})));
                } else {
                    st.line.delete();
                }
            }),
            In::Up | In::Ctrl('p') => self.core.update(|st| st.history_walk(true)),
            In::Down | In::Ctrl('n') => self.core.update(|st| st.history_walk(false)),
            other => self.core.update(|st| {
                let ghost = st.ghost();
                match &other {
                    In::Char(c) => st.line.insert(&c.to_string()),
                    In::Paste(t) => st.line.insert(&t.replace(['\r', '\n'], " ")),
                    In::Backspace | In::Ctrl('h') => st.line.backspace(),
                    In::Delete => st.line.delete(),
                    In::Left | In::Ctrl('b') => st.line.left(),
                    In::Right | In::Ctrl('f') | In::End | In::Ctrl('e')
                        if st.line.at_end() && !ghost.is_empty() =>
                    {
                        st.line.insert(&ghost)
                    }
                    In::Right | In::Ctrl('f') => st.line.right(),
                    In::Home | In::Ctrl('a') => st.line.home(),
                    In::End | In::Ctrl('e') => st.line.end(),
                    In::WordLeft => st.line.word_left(),
                    In::WordRight => st.line.word_right(),
                    In::WordBackspace | In::Ctrl('w') => st.line.kill_word(),
                    In::Ctrl('k') => st.line.kill_end(),
                    In::Ctrl('u') => st.line.kill_start(),
                    In::Ctrl('y') => st.line.yank(),
                    _ => return,
                }
                if matches!(
                    other,
                    In::Char(_)
                        | In::Paste(_)
                        | In::Backspace
                        | In::Delete
                        | In::WordBackspace
                        | In::Ctrl(_)
                ) {
                    st.walk = None;
                }
            }),
        }
    }

    /// Enter on the prompt: the line is printed as typed, remembered, and run. A line run on its
    /// own is in your own shell's history, and printed there.
    fn enter(&self) {
        // A line put here for a team waits for one: run now, it would say it needs one.
        let early = self.core.update(|st| {
            let early = st.team_wanted && st.teams.is_none() && !st.line.is_empty();
            if early {
                st.print(&[print::note(
                    "your teams are still being read: ⏎ again in a moment",
                )]);
            }
            early
        });
        if early {
            return;
        }
        let (line, once) = self.core.update(|st| {
            let line = st.line.text();
            if !st.once {
                let mut segs = st.prompt_segs();
                segs.push(plain(line.clone()));
                st.print(&[line_block(segs)]);
            }
            st.line.clear();
            st.walk = None;
            st.menu = None;
            st.tab_when_ready = None;
            st.team_wanted = false;
            st.forget_macros();
            let kept = line.trim_end().to_string();
            if !st.once && !kept.trim().is_empty() && st.history.last() != Some(&kept) {
                st.history.push(kept);
                let n = st.history.len();
                if n > HISTORY_MAX {
                    st.history.drain(..n - HISTORY_MAX);
                }
                st.persist();
            }
            (line, st.once)
        });
        let close = |code: i32| {
            let end = ("exit", json!({ "code": code }));
            self.core.update(|st| st.calls.extend(once.then_some(end)))
        };
        if line.trim().is_empty() {
            return close(0);
        }
        match chain::steps(&line, once) {
            Ok(steps) => self.start(steps),
            Err((name, why)) => {
                self.core.update(|st| st.print(&[print::err(&name, why)]));
                close(1);
            }
        }
    }

    /// Runs a line's commands: each is the job in front until it lands, and the next one starts
    /// once it has worked. The prompt waits for the last.
    fn start(&self, steps: Vec<chain::Step>) {
        let core = self.core.clone();
        let mut job = core.begin();
        let task = async move {
            let mut steps = steps.into_iter().peekable();
            while let Some(step) = steps.next() {
                let (cx, flag) = job;
                let token = cx.token;
                let done = Cancellable {
                    inner: Box::pin(step.run(cx)),
                    flag,
                }
                .await;
                if !core.finish(token, done.is_none(), steps.peek().is_some()) {
                    break;
                }
                job = core.begin();
            }
            read_cwd_week(&core);
        };
        self.core.host.spawn(Box::pin(task));
    }

    // -----------------------------------------------------------------------
    // Tab
    // -----------------------------------------------------------------------

    fn tab(&self, back: bool) {
        // Tab completes; the gray guess from the history is → and ⌃E's (James, 2026-12-22).
        // Tab through the menu that is open.
        let walked = self.core.update(|st| {
            let Some(m) = st.menu.as_mut() else {
                return false;
            };
            let n = m.candidates.len();
            let i = match m.index {
                None if back => n - 1,
                None => 0,
                Some(i) if back => (i + n - 1) % n,
                Some(i) => (i + 1) % n,
            };
            m.index = Some(i);
            let lead = format!(
                "{}{}",
                prefix_chars(&m.base, m.start),
                m.candidates[i].value
            );
            let tail = m.tail.clone();
            let at = lead.chars().count();
            st.line.set_at(&join_tail(&lead, &tail), at);
            st.scroll_menu();
            true
        });
        if walked {
            return;
        }
        let (line, before) = self.core.update(|st| (st.line.text(), st.line.before()));
        // An add names free agents: they are read the first time Tab asks for one.
        let own = &before[chain::last_start(&before)..];
        let typed = &own[unix::inner_start(own)..];
        // What a `cd` before a `&&` leads to isn't read yet: only what is needed here is.
        let here = self.core.update(|st| st.runs_here(&before));
        if here && paths::fold(typed).starts_with("add ") {
            let want = self
                .core
                .update(|st| st.cwd_week().filter(|w| !w.market_ready).map(|w| w.team_id));
            if let Some(team) = want {
                self.core
                    .update(|st| st.tab_when_ready = Some(Waiting::on(&line, &before, back)));
                self.read_market(team);
            }
        }
        // A whole macro under the caret names players the host has to work out first.
        if let Some(word) = macro_word(own).filter(|_| here) {
            let known = self
                .core
                .update(|st| st.macro_tab.contains_key(&st.macro_key(&word)));
            if !known && self.core.update(|st| st.cwd_week().is_some()) {
                self.core
                    .update(|st| st.tab_when_ready = Some(Waiting::on(&line, &before, back)));
                self.read_macro_tab(word);
                return;
            }
        }
        // A name nobody here has: the player directory knows every player there is.
        if let Some(name) = self.core.update(|st| st.unknown_name(&before)) {
            let asked = self.core.update(|st| {
                st.tab_when_ready = Some(Waiting::on(&line, &before, back));
                st.name_tab.contains_key(&name)
            });
            if !asked {
                self.read_names(name);
            }
            return;
        }
        self.core.update(|st| st.complete(&line, &before, back));
    }

    /// Looks `name` up in the player directory for Tab, which runs again with the answer.
    fn read_names(&self, name: String) {
        let q = paths::called(&name).unwrap_or(&name);
        let call = self
            .core
            .host
            .call("search", json!({ "q": q, "limit": paths::PICK_MAX }));
        let asked = self.core.update(|st| {
            st.name_tab.insert(name.clone(), None);
            st.macro_gen
        });
        let core = self.core.clone();
        self.core.host.spawn(Box::pin(async move {
            let found = call
                .await
                .ok()
                .and_then(|v| serde_json::from_value::<PlayerSearchData>(v).ok());
            core.update(|st| {
                if st.macro_gen != asked {
                    return;
                }
                // With no answer, the next Tab asks again.
                let Some(found) = found else {
                    st.name_tab.remove(&name);
                    return;
                };
                let players = found.players.iter().map(data::Found::player).collect();
                st.name_tab.insert(name, Some(players));
                st.retab();
            });
        }));
    }

    fn read_market(&self, team: i64) {
        let core = self.core.clone();
        let call = self.core.host.call("market", json!({ "teamId": team }));
        self.core.host.spawn(Box::pin(async move {
            if let Ok(v) = call.await {
                if let Ok(w) = serde_json::from_value::<TeamWeek>(v) {
                    core.week_read(w);
                }
            }
        }));
    }

    fn read_macro_tab(&self, word: String) {
        // The answer belongs to the place it was asked from: it is kept under that place's key,
        // and dropped if the prompt has run a line (and maybe moved) since.
        let Some((args, key, asked)) = self.core.update(|st| {
            let w = st.cwd_week()?;
            let m = paths::parse_macro(&word)?;
            let args = json!({ "teamId": w.team_id, "name": m.name, "n": m.n, "word": m.word, "day": st.cwd_day_index() });
            Some((args, st.macro_key(&word), st.macro_gen))
        }) else {
            return;
        };
        let core = self.core.clone();
        let call = self.core.host.call("macro", args);
        self.core.host.spawn(Box::pin(async move {
            let picks = match call
                .await
                .ok()
                .and_then(|v| serde_json::from_value::<data::Picks>(v).ok())
            {
                Some(p) => p
                    .players()
                    .iter()
                    .enumerate()
                    .map(|(i, p)| Candidate {
                        value: format!("{} ", p.player.name),
                        label: format!("{:>2}  {}", i + 1, p.player.name),
                        note: Some(p.note.clone()),
                    })
                    .collect(),
                None => vec![],
            };
            core.update(|st| {
                if st.macro_gen != asked {
                    return;
                }
                st.macro_tab.insert(key, picks);
                st.retab();
            });
        }));
    }

    /// Reads the cwd's team's week (for Tab, the prompt's day folders), if the prompt is in a team.
    fn read_cwd_week(&self) {
        read_cwd_week(&self.core);
    }
}

/// Reads the cwd's team's week (for Tab, the prompt's day folders) when the prompt is in a team
/// whose week isn't read: after the world changes, and after each command (`cd` moves the prompt).
fn read_cwd_week(core: &Rc<Core>) {
    // A line run on its own has no Tab: its command reads what it needs.
    let Some(team) = core.update(|st| st.cwd_team().filter(|_| !st.once).map(|t| t.id)) else {
        return;
    };
    let fresh = core.update(|st| st.week.as_ref().is_some_and(|w| w.team_id == team));
    if fresh {
        return;
    }
    let call = core.host.call("week", json!({ "teamId": team }));
    let core = core.clone();
    core.host.clone().spawn(Box::pin(async move {
        if let Ok(v) = call.await {
            if let Ok(w) = serde_json::from_value::<TeamWeek>(v) {
                core.week_read(w);
            }
        }
    }));
}

/// The first `n` bytes of `s`, as a String.
fn prefix_chars(s: &str, n: usize) -> String {
    s.get(..n).unwrap_or(s).to_string()
}

/// A completed word, then the rest of the line, without doubling the space between them.
fn join_tail(lead: &str, tail: &str) -> String {
    if lead.ends_with(' ') && tail.starts_with(' ') {
        format!("{lead}{}", &tail[1..])
    } else {
        format!("{lead}{tail}")
    }
}

/// The whole macro at the end of `before` (`@fa:5`), after a command that names players.
fn macro_word(before: &str) -> Option<String> {
    let word = before.rsplit(' ').next()?;
    let cmd = paths::fold(before.split_whitespace().next().unwrap_or(""));
    let names = matches!(
        cmd.as_str(),
        "stats" | "view" | "open" | "swap" | "start" | "bench" | "ir" | "add" | "drop"
    );
    (names && before.contains(' ') && paths::parse_macro(word).is_some()).then(|| word.to_string())
}

fn line_block(segs: Vec<Seg>) -> Block {
    Block::Line(segs)
}

// ---------------------------------------------------------------------------
// The state, and the screen
// ---------------------------------------------------------------------------

impl Core {
    /// Changes the state, then writes what it printed and makes the calls it queued.
    pub(crate) fn update<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let (r, out, calls, wake) = {
            let mut st = self.st.borrow_mut();
            let r = f(&mut st);
            (
                r,
                std::mem::take(&mut st.out),
                std::mem::take(&mut st.calls),
                std::mem::take(&mut st.wake),
            )
        };
        let tell = |(kind, args): (&'static str, Value)| {
            let call = self.host.call(kind, args);
            self.host.spawn(Box::pin(async move {
                let _ = call.await;
            }));
        };
        // That the cat comes out is told before it is drawn, and that it went before what takes its
        // place: who hears the screen read aloud misses the one and hears the other.
        let (moving, calls): (Vec<_>, Vec<_>) = calls.into_iter().partition(|c| c.0 == "moving");
        moving.into_iter().for_each(tell);
        if !out.is_empty() {
            self.host.write(&out);
        }
        calls.into_iter().for_each(tell);
        for w in wake {
            w.wake();
        }
        r
    }

    /// Puts a command in front: what it reaches the shell with, and what ⌃C sets.
    fn begin(self: &Rc<Self>) -> (Cx, Rc<CancelFlag>) {
        let cancel = Rc::new(CancelFlag::default());
        let token = self.update(|st| {
            st.seq += 1;
            let token = st.seq;
            st.code = 0;
            st.interrupted = false;
            st.job = Some(Job {
                token,
                live: vec![],
                printed: Mark::default(),
                settled: Mark::END,
                waits: false,
                cat: None,
                cats: 1,
                beating: false,
                interrupt: Interrupt::Cancel,
                ask: None,
                view: None,
                cancel: cancel.clone(),
                leaves: None,
            });
            st.frame();
            token
        });
        let cx = Cx {
            core: self.clone(),
            token,
            caught: None,
            sieve: None,
            folder: None,
        };
        (cx, cancel)
    }

    /// A command ended (or ⌃C stopped it): what it left live lands, and the prompt comes back. True
    /// when the line goes on instead: there is `more` of it, and this command worked.
    fn finish(&self, token: u32, cancelled: bool, more: bool) -> bool {
        self.update(|st| {
            if st.job.as_ref().is_none_or(|j| j.token != token) {
                return false;
            }
            let e = st.erase();
            st.out.push_str(&e);
            let job = st.job.take().expect("the job");
            if let Some(v) = &job.view {
                if !v.done {
                    st.out.push_str("\x1b[?1049l");
                    st.calls.push(("mode", json!({ "view": null })));
                }
            }
            if cancelled {
                st.print(&[line_block(vec![dim("^C")])]);
            } else if !job.live.is_empty() {
                st.says(&job.live);
                let (painted, _) = print::paint_from(&job.live, job.printed, st.cols);
                st.print_rows(&rows(&painted));
            }
            st.forget_macros();
            st.settle_cwd();
            let mut stopped = cancelled || st.interrupted || job.cancel.stop.get();
            if more && !stopped && st.code == 0 && job.leaves.is_none() {
                if !job.cancel.held.get() {
                    return true;
                }
                // ⌃C came while this one couldn't be stopped: it was for the rest of the line.
                stopped = true;
                st.print(&[line_block(vec![dim("^C")])]);
            }
            if let Some(then) = job.leaves {
                st.calls.push(("exit", json!({ "code": 0, "then": then })));
            } else if st.once {
                let code = if stopped { 130 } else { st.code };
                st.calls.push(("exit", json!({ "code": code })));
            }
            st.frame();
            false
        })
    }

    /// The next picture of the cat that greets you, while the visit it came out for has it still.
    fn greets(&self, visit: u32) -> bool {
        self.update(|st| {
            let Some((_, beat)) = st.door.filter(|d| d.0 == visit) else {
                return false;
            };
            let on = cat::court(st.cols, st.rows, 2, 1).is_some_and(|w| beat < cat::both_ways(w));
            st.door = on.then_some((visit, beat + 1));
            st.frame();
            on
        })
    }

    fn week_read(&self, w: TeamWeek) {
        self.update(|st| {
            if st.cwd_team().is_some_and(|t| t.id == w.team_id) {
                st.set_week(Some(Rc::new(w)));
                st.settle_cwd();
                st.notify();
                st.retab();
                if st.job.is_none() {
                    st.frame();
                }
            }
        });
    }
}

impl State {
    fn notify(&mut self) {
        self.wake.append(&mut self.waiters);
    }

    fn persist(&mut self) {
        self.calls.push((
            "persist",
            json!({ "history": self.history, "cwd": self.cwd, "dimeLast": self.dime_last }),
        ));
    }

    /// The server took a question after ⌃C let go of it: `-c` follows that chat, unless another
    /// question went since.
    fn opened_after_all(&mut self, stream: u32) {
        let Some(LetGo { key, chat, was }) = self.let_go.remove(&stream) else {
            return;
        };
        if self.dime_last.get(&key).copied() == was {
            self.dime_last.insert(key, chat);
            self.persist();
        }
    }

    /// What paths resolve against: your teams, and the days of the week read.
    pub(crate) fn world(&self) -> World<'_> {
        let read = self
            .week
            .as_ref()
            .filter(|w| w.failed.is_none())
            .map(|w| (w.team_id, self.days.as_slice()));
        World {
            teams: self.teams.as_deref().unwrap_or(&[]),
            read,
        }
    }

    fn set_week(&mut self, w: Option<Rc<TeamWeek>>) {
        self.days = w.as_ref().map(|w| w.shell_days()).unwrap_or_default();
        self.week = w;
    }

    pub(crate) fn cwd_place(&self) -> Option<Place> {
        place_of(&self.world(), self.cwd.as_ref()?).ok()
    }

    /// The file of this name in the prompt's folder.
    pub(crate) fn file_here(&self, name: &str) -> Option<&'static files::File> {
        files::find(paths::files_of(&self.cwd_place()?), name)
    }

    /// A folder's files that no command is called after (`lineup`), as commands: their names alone
    /// print them there.
    fn files_alone(&self, folder: &[String]) -> Vec<(&'static str, paths::ArgKind, &'static str)> {
        let here = place_of(&self.world(), folder).ok();
        let files = here.as_ref().map_or(&[][..], paths::files_of).iter();
        let alone = files.filter(|f| cmds::find(f.name).is_none());
        alone
            .map(|f| (f.name, paths::ArgKind::None, f.about))
            .collect()
    }

    fn cwd_team(&self) -> Option<ShellTeam> {
        self.cwd_place().as_ref().and_then(place_team).cloned()
    }

    /// The cwd's team's week, as last read (None outside a team, or another team's).
    fn cwd_week(&self) -> Option<Rc<TeamWeek>> {
        self.week_of(self.cwd_team()?.id)
    }

    /// A team's week, if it is the one last read.
    pub(crate) fn week_of(&self, team: i64) -> Option<Rc<TeamWeek>> {
        let read = |w: &Rc<TeamWeek>| w.team_id == team && w.failed.is_none();
        self.week.clone().filter(read)
    }

    /// The day folder the cwd is in, as an index of the week read (None: the week as a whole).
    fn cwd_day_index(&self) -> Option<usize> {
        match self.cwd_place()? {
            Place::Day { day: Some(d), .. } => Some(d.index),
            _ => None,
        }
    }

    fn macro_key(&self, word: &str) -> String {
        format!(
            "{}@{:?}@{:?}",
            word,
            self.cwd_team().map(|t| t.id),
            self.cwd_day_index()
        )
    }

    /// Macro picks (and the names Tab looked up) are good for one line: each line run forgets
    /// them, and answers still on their way are dropped.
    fn forget_macros(&mut self) {
        self.macro_tab.clear();
        self.name_tab.clear();
        self.macro_gen += 1;
    }

    /// Where a first prompt starts: the page's team, or the day of it the page is turned to, and
    /// the top for a page that is about none. None while the page is still saying (or its team's
    /// folder waits on your teams).
    fn page_path(&self) -> Option<Vec<String>> {
        let p = self.page.as_ref().filter(|p| !p.pending)?;
        let Some(id) = p.team else {
            return Some(vec![]);
        };
        let team = self.teams.as_ref()?.iter().find(|t| t.id == id);
        Some(team.map_or(vec![], |team| match &p.day {
            Some(day) => paths::week_path(&team.slug, Some(day)),
            None => vec![team.slug.clone()],
        }))
    }

    /// The cwd as it should stand: a first prompt starts where the page is; a team that is gone
    /// goes back to the top; a day folder becomes the day it is once the week is read.
    fn settle_cwd(&mut self) {
        let before = self.cwd.clone();
        if self.cwd.is_none() {
            match self.page_path() {
                Some(path) => self.cwd = Some(path),
                None if self.page.is_none() && self.home == "cli" => self.cwd = Some(vec![]),
                None => return,
            }
        }
        let mut cwd = self.cwd.clone().unwrap_or_default();
        let in_team = paths::in_team;
        if let (Some(id), Some(teams)) = (self.cwd_team_id, &self.teams) {
            if in_team(&cwd) {
                match teams.iter().find(|t| t.id == id) {
                    // Renamed, or its folder's name changed with the others: the prompt follows it.
                    Some(t) if t.slug != cwd[0] => cwd[0] = t.slug.clone(),
                    Some(_) => {}
                    // Gone: a team that took its folder's name is another team.
                    None => cwd.clear(),
                }
                self.cwd = Some(cwd.clone());
            }
        }
        if self.teams.is_some() && in_team(&cwd) {
            let world = self.world();
            match place_of(&world, &cwd) {
                Ok(p) => {
                    let norm = place_path(&p);
                    if norm != cwd {
                        self.cwd = Some(norm);
                    }
                }
                Err(_) => {
                    let team = place_of(&world, &cwd[..1]);
                    match team {
                        Err(_) => self.cwd = Some(vec![]),
                        // A day the week doesn't have, once it is read: the team's own folder.
                        Ok(t) if place_team(&t).is_some_and(|x| world.days_of(x.id).is_some()) => {
                            self.cwd = Some(place_path(&t))
                        }
                        Ok(_) => {}
                    }
                }
            }
        }
        if self.cwd != before {
            self.cwd_moved();
        } else if self.teams.is_some() {
            self.cwd_team_id = self.folder_team();
        }
    }

    /// The team whose folder the cwd is in, by the teams as last read.
    fn folder_team(&self) -> Option<i64> {
        let slug = self.cwd.as_ref()?.first()?;
        self.teams
            .as_ref()?
            .iter()
            .find(|t| &t.slug == slug)
            .map(|t| t.id)
    }

    /// The prompt moved: kept, and the host told (the pane reads that team's week).
    fn cwd_moved(&mut self) {
        self.cwd_team_id = self.folder_team();
        let team = self.cwd_team().map(|t| t.id);
        if self.week.as_ref().is_some_and(|w| Some(w.team_id) != team) {
            self.set_week(None);
        }
        self.calls
            .push(("cwd", json!({ "path": self.cwd, "teamId": team })));
        self.persist();
    }

    /// Moves the prompt (`cd`).
    pub(crate) fn set_cwd(&mut self, path: Vec<String>) {
        self.prev = self.cwd.clone();
        self.cwd = Some(path);
        self.cwd_moved();
        self.settle_cwd();
    }

    /// Takes a prompt that is in no team into one, for a line put there that needs it (`put`), as
    /// soon as your teams are known.
    fn enter_team(&mut self) {
        let Some(teams) = self.teams.as_ref().filter(|_| self.team_wanted) else {
            return;
        };
        let page = self.page.as_ref().and_then(|p| p.team);
        let team = teams.iter().find(|t| Some(t.id) == page).or(teams.first());
        let path = team.map(|t| vec![t.slug.clone()]);
        self.team_wanted = false;
        if let Some(path) = path.filter(|_| self.cwd_team().is_none()) {
            self.set_cwd(path);
        }
    }

    fn prompt_segs(&self) -> Vec<Seg> {
        let cwd = self
            .cwd
            .as_ref()
            .map(|c| path_text(c))
            .unwrap_or_else(|| "…".into());
        vec![acc(cwd), dim(" ❯ ")]
    }

    /// A gray guess after the caret, → or ⌃E takes it (Tab completes): the latest line from the history that starts
    /// with what is typed and still leads somewhere from here, or else for `cd`, the folder Tab
    /// would offer first (James, Dec 22: among your teams, `cd ` should guess one of them).
    fn ghost(&self) -> String {
        let text = self.line.text();
        if text.is_empty() || self.menu.is_some() || !self.line.at_end() || self.job.is_some() {
            return String::new();
        }
        for h in self.history.iter().rev() {
            if h.len() > text.len() && h.starts_with(&text) && self.leads_somewhere(h, &text) {
                return h[text.len()..].to_string();
            }
        }
        self.folder_guess(&text).unwrap_or_default()
    }

    /// Whether a line from the history leads somewhere from the prompt's folder: `cd`, `ls` and
    /// `nav` must name a place there is from here, and `cd` one other than where the prompt is.
    /// Before any of `cd`'s folder is typed, only a folder under this one fits (a team at the top,
    /// not a desk).
    fn leads_somewhere(&self, line: &str, typed: &str) -> bool {
        // The first of its commands says: what it leads to is where the rest of the line runs.
        let words = paths::tokenize(chain::commands(line)[0]);
        let Some(cmd) = words.first().map(|w| paths::fold(w)) else {
            return true;
        };
        if !matches!(cmd.as_str(), "cd" | "ls" | "nav") {
            // A file's name alone prints it only where it is (`lineup`).
            return cmds::find(&cmd).is_some()
                || self.file_here(&cmd).is_some()
                || files::anywhere(&cmd).is_none();
        }
        let cwd = self.cwd.clone().unwrap_or_default();
        // The word the command runs: each of them reads its first word, whatever it looks like.
        let arg = words.get(1);
        let segs = match arg {
            // `cd -` goes back, and `ls @out` lists a macro: neither names a folder. Only `cd` goes
            // back and only `ls` lists, so `nav -` or `cd @out` is a folder that isn't there.
            Some(a) if (cmd == "cd" && a == "-") || (cmd == "ls" && a.starts_with('@')) => {
                return true;
            }
            Some(a) => paths::resolve_path(&cwd, a),
            // A bare `cd` goes home; a bare `ls` or `nav` is about here.
            None if cmd == "cd" => vec![],
            None => return true,
        };
        let Ok(place) = place_of(&self.world(), &segs) else {
            return false;
        };
        let to = place_path(&place);
        if cmd != "cd" {
            return true;
        }
        if paths::tokenize(typed).len() <= 1 {
            let holds = !matches!(place, Place::Desk { .. } | Place::Bin);
            return holds && to.len() > cwd.len() && to.starts_with(&cwd);
        }
        to != cwd
    }

    /// `cd ` and the start of a folder, with nothing from the history: the folder Tab would offer
    /// first (today's, among a week's days), if it leads somewhere from here.
    fn folder_guess(&self, text: &str) -> Option<String> {
        let rest = text.strip_prefix("cd ")?;
        if rest.contains(char::is_whitespace) {
            return None;
        }
        let cwd = self.cwd.clone().unwrap_or_default();
        let c = paths::complete(&paths::CompleteIn {
            line: text,
            commands: &cmds::TABLE,
            world: self.world(),
            cwd: &cwd,
            players: &[],
            macro_picks: None,
        })?;
        let typed = &text[c.start..];
        let today = c
            .candidates
            .iter()
            .find(|x| x.note.as_deref().is_some_and(|n| n.ends_with("· today")));
        let pick = today.or_else(|| c.candidates.first())?;
        // The same test as the history's lines: a guess that leaves the prompt where it is (today's
        // day, from inside it) is no guess.
        pick.value
            .strip_prefix(typed)
            .filter(|g| !g.is_empty() && self.leads_somewhere(&format!("{text}{g}"), text))
            .map(str::to_string)
    }

    fn history_walk(&mut self, up: bool) {
        self.menu = None;
        if self.history.is_empty() {
            return;
        }
        let n = self.history.len();
        if up {
            let at = self
                .walk
                .as_ref()
                .map(|(i, _)| i.saturating_sub(1))
                .unwrap_or(n - 1);
            let draft = self
                .walk
                .as_ref()
                .map(|(_, d)| d.clone())
                .unwrap_or_else(|| self.line.text());
            self.walk = Some((at, draft));
            let h = self.history[at].clone();
            self.line.set(&h);
        } else if let Some((at, draft)) = self.walk.clone() {
            if at + 1 >= n {
                self.line.set(&draft);
                self.walk = None;
            } else {
                self.walk = Some((at + 1, draft));
                let h = self.history[at + 1].clone();
                self.line.set(&h);
            }
        }
    }

    fn clear_screen(&mut self) {
        self.out.push_str("\x1b[H\x1b[2J");
        if self.home == "pane" {
            // The scrollback too. In your own terminal it holds more than cv's lines.
            self.out.push_str("\x1b[3J");
        }
        self.shown = (0, 0);
        self.drawn.clear();
        self.frame();
    }

    /// The folder the command being typed will run in: the prompt's, moved by each `cd` before it on
    /// the line (`cd paint-beasts && view `).
    fn folder_then(&self, before: &str) -> Vec<String> {
        let mut at = self.cwd.clone().unwrap_or_default();
        let mut prev = self.prev.clone();
        for done in chain::commands(&before[..chain::last_start(before)]) {
            let words = paths::tokenize(chain::bare(done, self.home == "cli"));
            if words.first().is_none_or(|w| paths::fold(w) != "cd") {
                continue;
            }
            let to = match words.get(1).map_or("", String::as_str) {
                "-" => prev.clone(),
                arg => Some(paths::resolve_path(&at, arg)),
            };
            if let Some(place) = to.and_then(|to| place_of(&self.world(), &to).ok()) {
                prev = Some(std::mem::replace(&mut at, place_path(&place)));
            }
        }
        at
    }

    /// Whether the command being typed will run where the prompt is.
    fn runs_here(&self, before: &str) -> bool {
        self.folder_then(before) == self.cwd.clone().unwrap_or_default()
    }

    /// The week of the team the command being typed will run in, if it is the one read.
    fn week_then(&self, before: &str) -> Option<Rc<TeamWeek>> {
        let place = place_of(&self.world(), &self.folder_then(before)).ok()?;
        self.week_of(place_team(&place)?.id)
    }

    /// What `f` makes of the command the caret is in, with these players to name, and where on the
    /// line that command starts.
    fn at_caret<R>(
        &self,
        before: &str,
        players: &[ShellPlayer],
        f: impl FnOnce(&paths::CompleteIn) -> R,
    ) -> (usize, R) {
        // The command the caret is in: after a `&&` or a `|`, or the one that `at thu` or `watch`
        // runs.
        let own = chain::last_start(before);
        let piped = pipe::last_start(&before[own..]);
        let from = own + piped.unwrap_or(0);
        let from = from + unix::inner_start(&before[from..]);
        let cwd = self.folder_then(before);
        let commands = match piped {
            None => {
                let mut all = cmds::commands(&self.home);
                all.extend(self.files_alone(&cwd));
                all
            }
            Some(_) => pipe::FILTERS
                .map(|(name, kind, _, about)| (name, kind, about))
                .to_vec(),
        };
        let world = self.world();
        // A macro's players are the prompt's folder's.
        let here = self.runs_here(before);
        let picks_of = |word: &str| {
            let picks = self.macro_tab.get(&self.macro_key(word));
            picks.filter(|_| here).cloned()
        };
        let c = paths::CompleteIn {
            line: &before[from..],
            commands: &commands,
            world,
            cwd: &cwd,
            players,
            macro_picks: Some(&picks_of),
        };
        (from, f(&c))
    }

    /// What Tab offers with the players here: the team's week's.
    fn offered_here(&self, before: &str) -> (usize, Option<paths::Completion>) {
        let week = self.week_then(before);
        let players = week.as_ref().map_or(&[][..], |w| &w.players);
        self.at_caret(before, players, paths::complete)
    }

    /// The name typed that nobody here has, until the player directory has answered for it. A
    /// player it found stays known with more typed after his name (`plays victor wembanyama thr`):
    /// any longer name was in the same answer.
    fn unknown_name(&self, before: &str) -> Option<String> {
        if self.offered_here(before).1.is_some() {
            return None;
        }
        let name = self
            .at_caret(before, &self.found(before, ""), paths::name_typed)
            .1?;
        let goes_on = |p: &ShellPlayer| {
            let rest = name.strip_prefix(&paths::fold(&p.name));
            rest.is_some_and(|r| !r.starts_with(char::is_alphanumeric))
        };
        let mut found = self.name_tab.values().flatten().flatten();
        let known = matches!(self.name_tab.get(&name), Some(Some(_))) || found.any(goes_on);
        (!known).then_some(name)
    }

    /// What Tab offers: from the players here, else from those the player directory found.
    fn offered(&self, before: &str) -> (usize, Option<paths::Completion>) {
        let (from, here) = self.offered_here(before);
        if here.is_some() {
            return (from, here);
        }
        let known = self.found(before, "");
        let Some(name) = self.at_caret(before, &known, paths::name_typed).1 else {
            return (from, None);
        };
        self.at_caret(before, &self.found(before, &name), paths::complete)
    }

    /// Everyone the directory found, those for `name` first, then the week's: once a player stands
    /// on the line, Tab goes on from him (`plays victor wembanyama` and a space: what to see).
    fn found(&self, before: &str, name: &str) -> Vec<ShellPlayer> {
        let own = self.name_tab.get(name).into_iter();
        let found = own.chain(self.name_tab.values()).flatten().flatten();
        let week = self.week_then(before);
        let here = week.iter().flat_map(|w| &w.players);
        found.chain(here).cloned().collect()
    }

    /// Tab on the line as it stands.
    fn complete(&mut self, line: &str, before: &str, back: bool) {
        let (from, c) = self.offered(before);
        let Some(mut c) = c else {
            let same = |w: &Waiting| w.line == line && w.before == before;
            if !self.tab_when_ready.as_ref().is_some_and(same) {
                self.tab_when_ready = None;
            }
            return;
        };
        c.start += from;
        self.tab_when_ready = None;
        let tail = line[before.len()..].to_string();
        // One choice goes on the line. Several open the picker with the first lit and on the line
        // (the last for ⇧⇥), as zsh's menu-select does in sprite (James, 2026-12-22).
        let n = c.candidates.len();
        let i = if back { n - 1 } else { 0 };
        let lead = format!("{}{}", &before[..c.start], c.candidates[i].value);
        let at = lead.chars().count();
        self.line.set_at(&join_tail(&lead, &tail), at);
        if n == 1 {
            return;
        }
        self.menu = Some(Menu {
            start: c.start,
            candidates: c.candidates,
            index: Some(i),
            base: before.to_string(),
            tail,
            top: 0,
        });
        self.scroll_menu();
    }

    /// A Tab that waited (on the free agents, a macro's players) runs once its answer is in, if the
    /// line still stands as it was.
    fn retab(&mut self) {
        let Some(Waiting { line, before, back }) = self.tab_when_ready.clone() else {
            return;
        };
        let moved = self.line.text() != line || self.line.before() != before;
        if self.job.is_some() || self.menu.is_some() || moved {
            return;
        }
        // Another answer than the one it waits on: the name is still being looked for.
        if self.unknown_name(&before).is_some() {
            return;
        }
        self.complete(&line, &before, back);
        self.frame();
    }

    fn ask_key(&mut self, k: In) {
        let answer = match k {
            In::Enter => Some(self.line.text()),
            In::Esc => Some(String::new()),
            In::Ctrl('c') => {
                self.interrupted = true;
                Some("^C".to_string())
            }
            In::Char(c) => {
                self.line.insert(&c.to_string());
                None
            }
            In::Paste(t) => {
                self.line.insert(&t.replace(['\r', '\n'], " "));
                None
            }
            In::Backspace => {
                self.line.backspace();
                None
            }
            In::Left => {
                self.line.left();
                None
            }
            In::Right => {
                self.line.right();
                None
            }
            In::Ctrl('u') => {
                self.line.kill_start();
                None
            }
            _ => None,
        };
        let Some(answer) = answer else { return };
        let Some(ask) = self.job.as_mut().and_then(|j| j.ask.as_mut()) else {
            return;
        };
        let mut segs = ask.prompt.clone();
        segs.push(plain(answer.clone()));
        ask.answer = Some(answer);
        if let Some(w) = ask.waker.take() {
            self.wake.push(w);
        }
        self.line.clear();
        self.print(&[line_block(segs)]);
    }

    fn view_key(&mut self, k: In) {
        let Some(v) = self.job.as_mut().and_then(|j| j.view.as_mut()) else {
            return;
        };
        let flow = match k {
            // ⌃C closes a view from anywhere in it.
            In::Ctrl('c') => {
                self.interrupted = true;
                Flow::Quit
            }
            In::Paste(text) => {
                let mut view = v.view.borrow_mut();
                if !view.typing() {
                    return;
                }
                // A line break or a tab still parts two words.
                let text = text.replace(char::is_whitespace, " ");
                for c in text.chars().filter(|c| !c.is_control()) {
                    view.key(Key::Char(c));
                }
                Flow::Go
            }
            k => {
                let key = match k {
                    In::Enter => Key::Enter,
                    In::Left => Key::Left,
                    In::Right => Key::Right,
                    In::Up => Key::Up,
                    In::Down => Key::Down,
                    In::Tab => Key::Tab,
                    In::BackTab => Key::BackTab,
                    In::Home => Key::Home,
                    In::End => Key::End,
                    In::Esc => Key::Esc,
                    In::Backspace | In::Ctrl('h') => Key::Backspace,
                    In::WordBackspace | In::Ctrl('w') => Key::BackWord,
                    In::Ctrl('u') => Key::BackAll,
                    In::Char(c) => Key::Char(c),
                    _ => return,
                };
                v.view.borrow_mut().key(key)
            }
        };
        if flow == Flow::Quit {
            v.done = true;
            if let Some(w) = v.waker.take() {
                self.wake.push(w);
            }
            self.out.push_str("\x1b[?1049l");
            self.calls.push(("mode", json!({ "view": null })));
            return;
        }
        let codes = v.draw();
        self.out.push_str(&codes);
        let asks = v.stream.filter(|_| v.view.borrow().asks());
        if let Some(q) = asks.and_then(|s| self.streams.get_mut(&s)) {
            q.events.push_back(json!({ "event": "_key" }));
            self.wake.extend(q.waker.take());
        }
    }

    // ---- the live region ----

    /// The codes that take the live region off the screen, leaving the cursor where it began.
    fn erase(&mut self) -> String {
        let (n, cur) = self.shown;
        self.shown = (0, 0);
        self.drawn.clear();
        if n == 0 {
            return String::new();
        }
        let mut s = String::new();
        if cur > 0 {
            s.push_str(&format!("\x1b[{cur}A"));
        }
        s.push_str("\r\x1b[J");
        s
    }

    /// [`State::erase`] on a screen already `cols` wide: a terminal made narrower has wrapped each
    /// row that no longer fits, so the region is that many rows taller than it was drawn.
    fn erase_rewrapped(&mut self, cols: u16) -> String {
        let (n, cur) = self.shown;
        if n == 0 || cols == 0 {
            return self.erase();
        }
        let above: u16 = self.drawn[..usize::from(cur).min(self.drawn.len())]
            .iter()
            .map(|r| r.width.max(1).div_ceil(cols))
            .sum();
        let at = match self.drawn_caret {
            Some((_, col)) => col,
            // Hidden: it rests after the last cell written.
            None => self.drawn.last().map_or(0, |r| r.width.saturating_sub(1)),
        };
        self.shown = (n, above + at / cols);
        self.erase()
    }

    /// Prints rows above the live region: they go into the scrollback, the region is drawn again under them.
    fn print_rows(&mut self, printed: &[Row]) {
        let e = self.erase();
        self.out.push_str(&e);
        for r in printed {
            self.out.push_str(&r.codes);
            self.out.push_str("\r\n");
        }
    }

    /// Marks the command failed when what it prints is an error.
    fn says(&mut self, doc: &[Block]) {
        if doc.iter().any(|b| matches!(b, Block::Err(_))) {
            self.code = self.code.max(1);
        }
    }

    pub(crate) fn print(&mut self, doc: &[Block]) {
        self.says(doc);
        let painted = paint(doc, self.cols);
        let r = rows(&painted);
        self.print_rows(&r);
        self.frame();
    }

    /// Draws the live region: the running command's doc, the prompt and the line, Tab's menu.
    fn frame(&mut self) {
        if self
            .job
            .as_ref()
            .is_some_and(|j| j.view.as_ref().is_some_and(|v| !v.done))
            || self.batch
        {
            self.moves(false);
            return;
        }
        let cols = self.cols;
        let mut caret: Option<(u16, u16)> = None;
        // The prompt shows at rest, or as a write's y/N.
        let ask = self
            .job
            .as_ref()
            .and_then(|j| j.ask.as_ref())
            .filter(|a| a.answer.is_none())
            .map(|a| a.prompt.clone());
        let prompt = if self.job.is_none() {
            (!self.once).then(|| self.prompt_segs())
        } else {
            ask
        };
        let mut prompt_rows: Vec<Row> = vec![];
        if let Some(mut segs) = prompt {
            let mut lead = segs.clone();
            lead.push(plain(self.line.before()));
            let (r, c) = print::line_end(&lead, cols);
            segs.push(plain(self.line.text()));
            let ghost = self.ghost();
            if !ghost.is_empty() {
                segs.push(dim(ghost));
            }
            let painted = paint(&[Block::Line(segs)], cols);
            prompt_rows = rows(&painted);
            while prompt_rows.len() <= r as usize {
                prompt_rows.push(Row {
                    codes: String::new(),
                    width: 0,
                });
            }
            caret = Some((r, c));
        }
        let menu_rows = self.menu_rows();
        // A running command's doc, as much as fits over the prompt; what doesn't fit goes above.
        let mut above: Vec<Row> = vec![];
        let mut live: Vec<Row> = vec![];
        if let Some(job) = self.job.as_mut() {
            if !job.live.is_empty() {
                let (painted, starts) = print::paint_from(&job.live, job.printed, cols);
                let mut all = rows(&painted);
                let room = (self.rows as usize)
                    .saturating_sub(prompt_rows.len() + menu_rows.len() + 1)
                    .max(1);
                if all.len() > room {
                    // Printed for good: as many top rows as it takes to fit, of those the doc
                    // can't change any more. A part still changing that is taller than the
                    // screen shows its top until it settles.
                    let over = all.len() - room;
                    let k = (1..=over)
                        .rev()
                        .find(|&i| starts[i].is_some_and(|m| m.settled_by(job.settled)))
                        .unwrap_or(0);
                    if k > 0 {
                        job.printed = starts[k].expect("a settled row starts somewhere");
                    }
                    above = all.drain(..k).collect();
                    all.truncate(room);
                }
                live = all;
            }
        }
        let cat = self.cat_rows(live.len() + prompt_rows.len() + menu_rows.len());
        self.moves(!cat.is_empty());
        // Under what a command says it waits for, or under the prompt, which stays where it is when
        // the cat goes.
        let mut top = live.len() as u16;
        if self.job.is_some() {
            top += cat.len() as u16;
            live.extend(cat);
            live.extend(prompt_rows);
        } else {
            live.extend(prompt_rows);
            live.extend(cat);
        }
        live.extend(menu_rows);
        let caret = caret.map(|(r, c)| (top + r, c));
        if above.is_empty() && self.redraw(&live, caret) {
            return;
        }
        let e = self.erase();
        self.out.push_str(&e);
        for r in &above {
            self.out.push_str(&r.codes);
            self.out.push_str("\r\n");
        }
        if live.is_empty() {
            self.out.push_str("\x1b[?25l");
            return;
        }
        let n = live.len() as u16;
        let codes: Vec<&str> = live.iter().map(|r| r.codes.as_str()).collect();
        self.out.push_str(&codes.join("\r\n"));
        self.out.push_str(&caret_codes(n - 1, caret));
        self.shown = (n, caret.map_or(n - 1, |c| c.0));
        self.drawn = live;
        self.drawn_caret = caret;
    }

    /// The cat, under a command that waits for an answer or at the door, where the screen has room
    /// for it beside the `taken` rows it shows.
    fn cat_rows(&self, taken: usize) -> Vec<Row> {
        let cats = self.job.as_ref().map_or(1, |j| j.cats);
        let beat = match &self.job {
            Some(j) => j.cat.filter(|_| j.waits && j.ask.is_none()),
            // Before its first beat nobody knows that anything may move.
            None => self.door.and_then(|(_, n)| n.checked_sub(1)),
        };
        let Some(beat) = beat else {
            return vec![];
        };
        match cat::court(self.cols, self.rows, taken, cats) {
            Some(w) => rows(&paint(&cat::doc(beat, w, cats), self.cols)),
            None => vec![],
        }
    }

    /// Tells the host when the cat comes out and when it goes.
    fn moves(&mut self, on: bool) {
        if self.moving != on {
            self.moving = on;
            self.calls.push(("moving", json!({ "on": on })));
        }
    }

    /// Writes only what changed in a live region already on screen, if it can: nothing when
    /// nothing did, the letters typed (or taken back) at the end of the line, or the rows from
    /// the first that changed. A screen reader reads what is written, so typing reads as the
    /// letters typed, not the prompt again at every key.
    fn redraw(&mut self, live: &[Row], caret: Option<(u16, u16)>) -> bool {
        let (n_old, cur) = self.shown;
        if n_old == 0 || live.is_empty() || self.drawn.len() != n_old as usize {
            return false;
        }
        let n = live.len();
        let old = &self.drawn;
        let first = (0..n).find(|&i| old.get(i).is_none_or(|d| *d != live[i]));
        let codes = match first {
            // The same rows: the caret may have moved.
            None if n == old.len() => {
                if caret == self.drawn_caret {
                    String::new()
                } else {
                    caret_codes(cur, caret)
                }
            }
            // As many rows as there were, and the caret and its row as they were (the cat at play):
            // each that changed, in place.
            Some(_)
                if n == old.len()
                    && caret == self.drawn_caret
                    && caret.is_none_or(|(r, _)| old[r as usize] == live[r as usize]) =>
            {
                changed_codes(old, live, cur, caret)
            }
            first => {
                let f = first.unwrap_or(n - 1).min(old.len() - 1);
                let one_row = n == old.len() && (f + 1..n).all(|i| old[i] == live[i]);
                let on_f = |c: Option<(u16, u16)>| c.is_some_and(|c| c.0 as usize == f);
                let typed = (one_row && on_f(caret) && on_f(self.drawn_caret))
                    .then(|| typed_codes(&old[f], self.drawn_caret, &live[f], caret))
                    .flatten();
                match typed {
                    Some(t) => t,
                    None => {
                        let mut s = String::new();
                        let f16 = f as u16;
                        if cur > f16 {
                            s.push_str(&format!("\x1b[{}A", cur - f16));
                        } else if f16 > cur {
                            s.push_str(&format!("\x1b[{}B", f16 - cur));
                        }
                        s.push_str("\r\x1b[J");
                        let rows: Vec<&str> = live[f..].iter().map(|r| r.codes.as_str()).collect();
                        s.push_str(&rows.join("\r\n"));
                        s.push_str(&caret_codes(n as u16 - 1, caret));
                        s
                    }
                }
            }
        };
        self.out.push_str(&codes);
        let landed = match caret {
            Some((r, _)) => r,
            None if first.is_none() && n == old.len() => cur,
            None => n as u16 - 1,
        };
        self.shown = (n as u16, landed);
        self.drawn = live.to_vec();
        self.drawn_caret = caret;
        true
    }

    /// How many of Tab's choices show at once.
    fn menu_window(&self) -> usize {
        // Half the screen, and never so many that the prompt and the picker's last line don't fit.
        let rows = self.rows as usize;
        (rows / 2).clamp(3, 12).min(rows.saturating_sub(2)).max(1)
    }

    /// Moves the picker's window so the lit choice is in it.
    fn scroll_menu(&mut self) {
        let shown = self.menu_window();
        let Some(m) = self.menu.as_mut() else { return };
        let at = m.index.unwrap_or(0);
        if at < m.top {
            m.top = at;
        } else if at >= m.top + shown {
            m.top = at + 1 - shown;
        }
    }

    /// Tab's picker under the prompt: a row per choice with its note, the lit one reversed, as many
    /// as fit with the rest scrolled to, and a line that says where in the list it is.
    fn menu_rows(&self) -> Vec<Row> {
        let Some(m) = &self.menu else { return vec![] };
        let cols = self.cols as usize;
        let n = m.candidates.len();
        let shown = self.menu_window().min(n);
        // The window as last scrolled, moved if a resize left the lit choice outside it.
        let at = m.index.unwrap_or(0);
        let top = m
            .top
            .min(n - shown)
            .clamp((at + 1).saturating_sub(shown), at);
        let pick = |i: usize| (self.home == "pane").then(|| format!("cv:pick/{i}"));
        let label_w = m
            .candidates
            .iter()
            .map(|c| c.label.width())
            .max()
            .unwrap_or(0);
        let mut doc: Doc = vec![];
        for (i, c) in m.candidates.iter().enumerate().skip(top).take(shown) {
            let mut row = plain(format!(" {:<label_w$} ", c.label)).linked(pick(i));
            if m.index == Some(i) {
                row.style = row.style.add_modifier(ratatui::style::Modifier::REVERSED);
            }
            let mut segs = vec![row];
            if let Some(note) = &c.note {
                segs.push(dim(format!(" {note}")));
            }
            doc.push(Block::Line(trim_to(segs, cols)));
        }
        doc.push(Block::Line(trim_to(
            vec![dim(format!(
                " {} of {n} · ⇥ ↓ next · ⇧⇥ ↑ back · ⏎ take · esc undo",
                at + 1
            ))],
            cols,
        )));
        rows(&paint(&doc, self.cols))
    }
}

/// Segments cut to fit one row.
fn trim_to(segs: Vec<Seg>, cols: usize) -> Vec<Seg> {
    let mut out = vec![];
    let mut used = 0;
    for s in segs {
        let w = s.width();
        if used + w <= cols {
            used += w;
            out.push(s);
            continue;
        }
        let mut text = String::new();
        for ch in s.text.chars() {
            let cw = ch.to_string().width();
            if used + cw + 1 > cols {
                break;
            }
            used += cw;
            text.push(ch);
        }
        text.push('…');
        out.push(Seg { text, ..s });
        break;
    }
    out
}

// ---------------------------------------------------------------------------
// What a command reaches
// ---------------------------------------------------------------------------

/// A running command's hold on the shell: it prints, shows what it is doing, asks y/N, reads
/// through the host, and opens a view.
#[derive(Clone)]
pub(crate) struct Cx {
    core: Rc<Core>,
    token: u32,
    /// Where it prints, when that isn't the screen: a pipe, or what `watch` redraws.
    caught: Option<Rc<Caught>>,
    /// The pipe its lines go through on their way to the screen, each as it comes.
    sieve: Option<Rc<Sieve>>,
    /// The folder it works in, when that isn't the prompt's (`at thu`).
    folder: Option<Rc<[String]>>,
}

/// What a command printed that isn't on the screen (yet).
struct Caught {
    out: RefCell<Doc>,
    /// What it shows while it runs: printed when it ends, as on the screen.
    live: RefCell<Doc>,
    /// Errors too; else they go to the screen, past the pipe.
    errors: bool,
    /// A pipe works on it before anyone reads it.
    piped: bool,
}

/// A pipe that takes a line at a time.
struct Sieve {
    filters: Vec<pipe::Filter>,
    /// Something reached the screen: what it let through, or what isn't a row to work on.
    told: Cell<bool>,
}

impl Cx {
    fn mine(&self, st: &State) -> bool {
        st.job.as_ref().is_some_and(|j| j.token == self.token)
    }

    /// The same command with what it prints kept ([`Cx::caught`]), and with nobody to ask: as it
    /// runs into another program. Errors go to the screen, unless it is to keep them too; `piped` when
    /// a pipe works on it ([`Cx::piped`]).
    pub fn catching(&self, errors: bool, piped: bool) -> Cx {
        Cx {
            caught: Some(Rc::new(Caught {
                out: RefCell::default(),
                live: RefCell::default(),
                errors,
                piped,
            })),
            ..self.clone()
        }
    }

    /// The same command with each line it prints put through `filters` as it comes, and only what
    /// they leave printed: a pipe on a command that goes on (`plays spurs | grep dunk`).
    pub fn sifting(&self, filters: Vec<pipe::Filter>) -> Cx {
        Cx {
            sieve: Some(Rc::new(Sieve {
                filters,
                told: Cell::new(false),
            })),
            ..self.clone()
        }
    }

    /// Whether anything of a [`Cx::sifting`] command reached the screen.
    pub fn told(&self) -> bool {
        self.sieve.as_ref().is_some_and(|s| s.told.get())
    }

    /// The screen, past the pipe its lines go through, as errors go: for what is said about them.
    pub fn past_pipe(&self) -> Cx {
        if let Some(s) = &self.sieve {
            s.told.set(true);
        }
        Cx {
            sieve: None,
            caught: self.caught.clone().filter(|c| c.errors),
            ..self.clone()
        }
    }

    /// What it printed since.
    pub fn caught(&self) -> Doc {
        let Some(c) = &self.caught else {
            return vec![];
        };
        let mut doc = c.out.take();
        doc.append(&mut c.live.borrow_mut());
        doc
    }

    /// The same command in another folder than the prompt's.
    pub fn in_folder(&self, folder: Vec<String>) -> Cx {
        Cx {
            folder: Some(folder.into()),
            ..self.clone()
        }
    }

    /// Its output is worked on, not read as it is printed.
    pub fn piped(&self) -> bool {
        self.sieve.is_some() || self.caught.as_ref().is_some_and(|c| c.piped)
    }

    /// Prints above the live region (into the scrollback).
    pub fn print(&self, doc: Doc) {
        let doc = match &self.caught {
            None => doc,
            Some(c) => {
                let past = |b: &Block| matches!(b, Block::Err(_)) && !c.errors;
                let (errors, kept): (Doc, Doc) = doc.into_iter().partition(past);
                c.out.borrow_mut().extend(kept);
                if errors.is_empty() {
                    return;
                }
                errors
            }
        };
        let doc = match &self.sieve {
            None => doc,
            Some(s) => {
                let failed = |b: &Block| matches!(b, Block::Err(_));
                let (mut out, rows): (Doc, Doc) = doc.into_iter().partition(failed);
                out.extend(pipe::through(&s.filters, rows));
                if out.is_empty() {
                    return;
                }
                s.told.set(true);
                out
            }
        };
        self.core.update(|st| {
            if self.mine(st) {
                st.print(&doc);
            }
        });
    }

    /// What the command shows while it runs; whatever is left there when it ends is printed.
    pub fn live(&self, doc: Doc) {
        self.live_until(doc, Mark::END);
    }

    /// [`Cx::live`] for a doc that is still being written: nothing from `settled` on is printed
    /// until it lands, as the words there may yet change (or move to another row). The doc only
    /// grows past what it settled: the blocks before keep their place and their words.
    pub fn live_until(&self, doc: Doc, settled: Mark) {
        self.live_for(doc, settled, None);
    }

    /// What it is waiting for ("reading your teams…"). An answer that takes its time brings the cat
    /// out under it; one that comes sooner never does, and the cat never holds one back.
    pub fn wait(&self, what: impl Into<String>) {
        let doc = vec![print::note(what)];
        self.live_for(doc, Mark::END, Some(cat::PATIENCE_MS));
    }

    /// [`Cx::live_until`], and how long it is until the cat comes out, if it waits for an answer:
    /// until the next thing shown that doesn't.
    pub fn live_for(&self, doc: Doc, settled: Mark, patience: Option<u32>) {
        if let Some(c) = &self.caught {
            c.live.replace(doc);
            return;
        }
        let plays = self.core.update(|st| {
            let batch = st.batch;
            let j = st.job.as_mut().filter(|j| j.token == self.token)?;
            j.live = doc;
            j.settled = settled;
            j.waits = patience.is_some();
            let plays = patience.filter(|_| !j.beating && !batch);
            j.beating |= plays.is_some();
            st.frame();
            plays
        });
        if let Some(ms) = plays {
            self.beside(cat::play(self.clone(), ms));
        }
    }

    /// How many cats come out while it waits, where it isn't one.
    fn brings(&self, cats: usize) {
        self.core.update(|st| {
            if let Some(j) = st.job.as_mut().filter(|j| j.token == self.token) {
                j.cats = cats;
            }
        });
    }

    /// The cat's next picture, if the command still waits; else it is gone.
    fn cat_moves(&self) -> bool {
        self.core.update(|st| {
            let Some(j) = st.job.as_mut().filter(|j| j.token == self.token) else {
                return false;
            };
            j.beating = j.waits;
            j.cat = j.waits.then(|| j.cat.map_or(0, |t| t + 1));
            let waits = j.waits;
            if waits {
                st.frame();
            }
            waits
        })
    }

    /// Prints what the command ends with, in place of what it showed while it ran. A live doc
    /// taller than the screen has had its top printed already: the doc that lands starts the same
    /// way (an answer, then how it ended), so only the rest of it is printed.
    pub fn land(&self, doc: Doc) {
        if let Some(c) = &self.caught {
            c.live.take();
            return self.print(doc);
        }
        if let Some(s) = self.sieve.as_ref().filter(|_| !doc.is_empty()) {
            s.told.set(true);
        }
        self.core.update(|st| {
            let Some(j) = st.job.as_mut().filter(|j| j.token == self.token) else {
                return;
            };
            let printed = std::mem::take(&mut j.printed);
            j.live.clear();
            j.settled = Mark::END;
            j.waits = false;
            st.says(&doc);
            let (painted, _) = print::paint_from(&doc, printed, st.cols);
            st.print_rows(&rows(&painted));
            st.frame();
        });
    }

    /// What ⌃C does from here on.
    pub fn on_interrupt(&self, i: Interrupt) {
        self.core.update(|st| {
            if let Some(j) = st.job.as_mut().filter(|j| j.token == self.token) {
                j.interrupt = i;
            }
        });
    }

    /// A call as a future to hand on (to [`Cx::read_stream`]).
    pub fn call_fut(&self, kind: &'static str, args: Value) -> Fut<Result<Value, Failure>> {
        self.core.host.call(kind, args)
    }

    pub async fn call(&self, kind: &'static str, args: Value) -> Result<Value, Failure> {
        let call = self.core.host.call(kind, args);
        call.await
    }

    /// Calls and reads the answer as `T`.
    pub async fn get<T: serde::de::DeserializeOwned>(
        &self,
        kind: &'static str,
        args: Value,
    ) -> Result<T, Failure> {
        let v = self.call(kind, args).await?;
        serde_json::from_value(v).map_err(|e| Failure::new(format!("the answer didn't read: {e}")))
    }

    /// Runs a future beside the command: what it finds comes back as an event ([`Cx::push`]).
    pub fn beside(&self, task: impl Future<Output = ()> + 'static) {
        self.core.host.spawn(Box::pin(task));
    }

    /// Fires a call without waiting for it.
    pub fn tell(&self, kind: &'static str, args: Value) {
        self.core.update(|st| st.calls.push((kind, args)));
    }

    pub fn st<R>(&self, f: impl FnOnce(&State) -> R) -> R {
        f(&self.core.st.borrow())
    }

    pub fn st_mut<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        self.core.update(f)
    }

    /// Asks on the prompt's line (`Send to ESPN? [y/N]`): what was typed, "" for Esc, "^C" for ⌃C.
    pub async fn ask(&self, prompt: Vec<Seg>) -> String {
        self.core.update(|st| {
            if let Some(j) = st.job.as_mut().filter(|j| j.token == self.token) {
                j.ask = Some(Ask {
                    prompt,
                    answer: None,
                    waker: None,
                });
                st.line.clear();
                st.frame();
            }
        });
        let answer = poll_fn(|cx| {
            let mut st = self.core.st.borrow_mut();
            let Some(ask) = st
                .job
                .as_mut()
                .filter(|j| j.token == self.token)
                .and_then(|j| j.ask.as_mut())
            else {
                return Poll::Ready(String::new());
            };
            match &ask.answer {
                Some(a) => Poll::Ready(a.clone()),
                None => {
                    ask.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await;
        self.core.update(|st| {
            if let Some(j) = st.job.as_mut().filter(|j| j.token == self.token) {
                j.ask = None;
                st.frame();
            }
        });
        answer
    }

    /// Draws a player's season on the whole screen (the alternate screen) until a key closes it.
    pub async fn view(&self, input: ViewInput, title: &str) {
        let mut view = StatsView::new(input);
        view.credit = "ratatui".into();
        self.show(Rc::new(RefCell::new(view)), title, None);
        self.closed().await;
    }

    /// Gives a view the whole screen, until a key closes it ([`Cx::closed`]).
    pub fn show(&self, view: Rc<RefCell<dyn Screen>>, title: &str, stream: Option<u32>) {
        self.core.update(|st| {
            if !self.mine(st) {
                return;
            }
            let Ok(mut term) = Terminal::new(AnsiBackend::new(st.cols, st.rows));
            let Ok(()) = term.clear();
            let Ok(()) = term.hide_cursor();
            let mut run = ViewRun {
                view,
                term,
                stream,
                done: false,
                waker: None,
            };
            let e = st.erase();
            st.out.push_str(&e);
            st.out.push_str("\x1b[?1049h");
            st.out.push_str(&run.draw());
            if let Some(j) = st.job.as_mut() {
                j.live.clear();
                j.printed = Mark::default();
                j.waits = false;
                j.view = Some(run);
            }
            st.moves(false);
            st.calls.push(("mode", json!({ "view": title })));
        });
    }

    /// Draws the view again: something it shows was read.
    pub fn redraw(&self) {
        self.core.update(|st| {
            let job = st.job.as_mut().filter(|j| j.token == self.token);
            if let Some(v) = job.and_then(|j| j.view.as_mut()).filter(|v| !v.done) {
                let codes = v.draw();
                st.out.push_str(&codes);
            }
        });
    }

    /// Once the view on screen is closed: the prompt's screen is back.
    pub async fn closed(&self) {
        poll_fn(|cx| {
            let mut st = self.core.st.borrow_mut();
            let Some(v) = st
                .job
                .as_mut()
                .filter(|j| j.token == self.token)
                .and_then(|j| j.view.as_mut())
            else {
                return Poll::Ready(());
            };
            if v.done {
                Poll::Ready(())
            } else {
                v.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
        self.core.update(|st| {
            if let Some(j) = st.job.as_mut().filter(|j| j.token == self.token) {
                j.view = None;
            }
        });
    }

    /// Nothing to draw on, nobody to ask ([`Init::batch`]).
    pub fn batch(&self) -> bool {
        self.caught.is_some() || self.st(|s| s.batch)
    }

    /// The command failed in words of its own (an error line says so by itself): a line run on its
    /// own ends with 1, and one with more to run (`&&`) ends here.
    pub fn fail(&self) {
        self.ends(1);
    }

    /// There is no command of this name.
    pub fn missing(&self, name: &str) {
        self.ends(127);
        self.print(vec![cmds::no_such(name)]);
    }

    /// How the command went, unless another is in front by now: what one it left running beside it
    /// (`watch`) comes to late is not that one's.
    fn ends(&self, code: i32) {
        self.st_mut(|s| {
            if self.mine(s) {
                s.code = s.code.max(code);
            }
        });
    }

    /// Closes the shell once this command ends: `then` is what the command line does next.
    pub fn leave(&self, then: Option<String>) {
        self.st_mut(|s| {
            if let Some(j) = s.job.as_mut().filter(|j| j.token == self.token) {
                j.leaves = Some(then);
            }
        });
    }

    /// ⌃C under [`Interrupt::Soft`] came.
    pub fn stopped(&self) -> bool {
        self.core
            .st
            .borrow()
            .job
            .as_ref()
            .is_some_and(|j| j.token == self.token && j.cancel.stop.get())
    }

    /// Awaits `fut` unless ⌃C (under [`Interrupt::Soft`]) comes first: None then.
    pub async fn or_stop<T>(&self, fut: impl Future<Output = T>) -> Option<T> {
        let mut fut = std::pin::pin!(fut);
        poll_fn(|cx| {
            if self.stopped() {
                return Poll::Ready(None);
            }
            fut.as_mut().poll(cx).map(Some)
        })
        .await
    }

    /// Waits `ms` (the host keeps the time).
    pub async fn sleep(&self, ms: u32) {
        let _ = self.call("sleep", json!({ "ms": ms })).await;
    }

    /// Waits until the app says something new (its world, a week read).
    pub async fn changed(&self) {
        let mut asked = false;
        poll_fn(|cx| {
            if asked {
                return Poll::Ready(());
            }
            asked = true;
            self.core.st.borrow_mut().waiters.push(cx.waker().clone());
            Poll::Pending
        })
        .await;
    }

    /// A new stream id, for a call whose events come through [`Shell::event`].
    pub fn stream(&self) -> u32 {
        self.core.update(|st| {
            st.seq += 1;
            st.streams.insert(st.seq, StreamQ::default());
            st.seq
        })
    }

    /// Runs `call`, handing each event its stream gets to `on` as it comes; the call's answer at the end.
    pub async fn read_stream(
        &self,
        stream: u32,
        mut call: Fut<Result<Value, Failure>>,
        mut on: impl FnMut(Value),
    ) -> Result<Value, Failure> {
        let mut done: Option<Result<Value, Failure>> = None;
        loop {
            let next = poll_fn(|cx| {
                let mut st = self.core.st.borrow_mut();
                let q = st.streams.entry(stream).or_default();
                if let Some(e) = q.events.pop_front() {
                    return Poll::Ready(Some(e));
                }
                if done.is_some() {
                    return Poll::Ready(None);
                }
                q.waker = Some(cx.waker().clone());
                drop(st);
                if let Poll::Ready(r) = call.as_mut().poll(cx) {
                    done = Some(r);
                    // Events pushed just before the end are still read.
                    let mut st = self.core.st.borrow_mut();
                    let q = st.streams.entry(stream).or_default();
                    return Poll::Ready(q.events.pop_front());
                }
                Poll::Pending
            })
            .await;
            match next {
                Some(e) => on(e),
                None => break,
            }
        }
        self.core.update(|st| {
            st.streams.remove(&stream);
        });
        done.unwrap_or_else(|| Err(Failure::new("the stream ended")))
    }

    /// ⌃C let go of a stream before its answer began: should it begin after all, `-c` follows its chat.
    pub fn let_go(&self, stream: u32, question: LetGo) {
        self.st_mut(|s| {
            s.let_go.insert(stream, question);
        });
    }

    /// The cwd's team's week, read now (it waits while the app reads it); kept for Tab.
    pub async fn week(&self, team: i64) -> Result<Rc<TeamWeek>, String> {
        let w: TeamWeek = self
            .get("week", json!({ "teamId": team }))
            .await
            .map_err(|f| f.message)?;
        if let Some(why) = &w.failed {
            return Err(why.clone());
        }
        let w = Rc::new(w);
        let kept = w.clone();
        self.core.update(|st| {
            if st.cwd_team().is_some_and(|t| t.id == kept.team_id) {
                st.set_week(Some(kept));
                st.settle_cwd();
                st.notify();
            }
        });
        Ok(w)
    }

    /// The same week with the free agents read.
    pub async fn market(&self, team: i64) -> Result<Rc<TeamWeek>, String> {
        let w: TeamWeek = self
            .get("market", json!({ "teamId": team }))
            .await
            .map_err(|f| f.message)?;
        if let Some(why) = &w.failed {
            return Err(why.clone());
        }
        let w = Rc::new(w);
        let kept = w.clone();
        self.core.update(|st| {
            if st.cwd_team().is_some_and(|t| t.id == kept.team_id) {
                st.set_week(Some(kept));
            }
        });
        Ok(w)
    }
}

/// A command that ⌃C can stop: it ends at once (None) when its flag is set.
struct Cancellable {
    inner: Fut<()>,
    flag: Rc<CancelFlag>,
}

impl Future for Cancellable {
    type Output = Option<()>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<()>> {
        if self.flag.set.get() {
            return Poll::Ready(None);
        }
        *self.flag.waker.borrow_mut() = Some(cx.waker().clone());
        self.inner.as_mut().poll(cx).map(Some)
    }
}

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
