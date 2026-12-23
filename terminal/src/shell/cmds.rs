//! The shell's commands. Where you are (`cd`, `ls`, `pwd`) moves only the prompt and `nav` moves
//! the app (James, 2026-12-21); a team day to day (`matchup`, `fa` and the like: `team.rs`); players
//! (`stats`, `view`, `open`); the writes (`writes.rs`); `dime` (`dime.rs`); `plays` (`plays.rs`);
//! and the shell's own (`help`, `history`, `clear`). A command prints through its [`Cx`]; what it
//! reads, it asks the host for.

use std::rc::Rc;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::widgets::{Sparkline, Widget};
use serde_json::json;

use super::data::{DayKind, DayPts, Found, Me, Picks, Seat, TeamStanding, TeamWeek, Who};
use super::paths::{
    fold, match_players, parse_macro, path_text, place_path, resolve_path, unquote, ArgKind, Macro,
    Place, ShellPlayer, ShellTeam, DESK_DIRS, MACROS, WEEK_DIR, WRITE_FLAGS,
};
use super::print::{
    acc, app_link, bold, dim, down, err, live, mid, note, plain, up, warn, Block, Doc, Seg, Table,
};
use super::{dime, game, paths, pipe, plays, team, unix, writes, Cx, Failure, Fut};
use crate::data::{GameLog, PlayerStats};

/// Each command: its name, what Tab completes after it, and its line in `help`.
pub(crate) const TABLE: [(&str, ArgKind, &str); 32] = [
    (
        "cd",
        ArgKind::Path,
        "move the prompt (the app stays where it is: nav moves it)",
    ),
    (
        "ls",
        ArgKind::Path,
        "what is here: your teams, a week, a day",
    ),
    (
        "cat",
        ArgKind::Path,
        "a lineup, spot by spot: any team's today, or a day's (cat . is where the prompt is)",
    ),
    ("pwd", ArgKind::None, "where the prompt is"),
    (
        "nav",
        ArgKind::Path,
        "open a place in the app: bare nav opens where the prompt is",
    ),
    (
        "today",
        ArgKind::None,
        "the moves worth making today, and the command that makes each",
    ),
    (
        "matchup",
        ArgKind::Words {
            days: true,
            words: &[],
            flags: &team::MATCHUP_FLAGS,
        },
        "the score, and a day of it spot against spot (today, unless you name one)",
    ),
    (
        "roster",
        ArgKind::Words {
            days: false,
            words: &[("them", "the opponent's")],
            flags: &[],
        },
        "your players: this week's games, what each is worth, who is hurt",
    ),
    (
        "fa",
        ArgKind::Words {
            days: true,
            words: &[],
            flags: &team::FA_FLAGS,
        },
        "the free agents by what each adds to your week, or to a day they play",
    ),
    (
        "pickups",
        ArgKind::None,
        "the pickups scheduled, how the last ones went, and your adds left",
    ),
    (
        "games",
        ArgKind::Words {
            days: true,
            words: &[
                ("today", "tonight's games"),
                ("tomorrow", "the next night's"),
                ("yesterday", "the last night's"),
            ],
            flags: &[],
        },
        "a night's NBA games and scores, with who of your matchup plays",
    ),
    (
        "plays",
        ArgKind::Plays,
        "a game's plays as they happen: your matchup's in a team, else tonight's",
    ),
    (
        "news",
        ArgKind::Player,
        "a player's status and latest news; alone, the latest on your roster",
    ),
    (
        "stats",
        ArgKind::Player,
        "a player's season and last five games",
    ),
    (
        "view",
        ArgKind::View,
        "a player's season, or a game or your matchup live, on the full screen until q",
    ),
    (
        "open",
        ArgKind::Player,
        "open a player in the app: the Week desk's stats pane, else Scout",
    ),
    (
        "auto",
        ArgKind::Words {
            days: true,
            words: &[("week", "every day left in the week")],
            flags: &WRITE_FLAGS,
        },
        "the best lineup, for the day you're in or for every day left",
    ),
    (
        "swap",
        ArgKind::Roster,
        "two of yours trade spots on the day (on the week: today)",
    ),
    (
        "start",
        ArgKind::Roster,
        "a bench player into an open spot he can play",
    ),
    ("bench", ArgKind::Roster, "a starter to the bench"),
    (
        "ir",
        ArgKind::Roster,
        "an injured player to an IR spot (start or bench brings him back)",
    ),
    (
        "add",
        ArgKind::Add,
        "pick up a free agent (on a later day: scheduled for it)",
    ),
    ("drop", ArgKind::Roster, "let a player go, now"),
    (
        "cancel",
        ArgKind::None,
        "call off a pickup that is still waiting for its day",
    ),
    (
        "protect",
        ArgKind::Roster,
        "a player nothing drops, not Dime or a scheduled pickup, until unprotect",
    ),
    ("unprotect", ArgKind::Roster, "he can be dropped again"),
    (
        "macros",
        ArgKind::None,
        "the @words that name players for you",
    ),
    (
        "dime",
        ArgKind::None,
        "ask Dime about where the prompt is (and the page behind it); -c follows up",
    ),
    ("help", ArgKind::Command, "the commands, or one of them"),
    ("history", ArgKind::None, "the lines you ran"),
    ("clear", ArgKind::None, "clear the screen (⌃L)"),
    ("exit", ArgKind::None, "close the terminal"),
];

/// The command line's own: what signs it in and out. The app's pane is signed in as the app is.
pub(crate) const SIGN_IN: [(&str, &str); 3] = [
    ("login", "sign this terminal in: approve it on Court Vision"),
    ("logout", "sign this terminal out"),
    ("whoami", "the account this terminal is signed in to"),
];

/// The commands where the shell runs: the command line has its own beside the rest.
pub(crate) fn commands(home: &str) -> Vec<(&'static str, ArgKind, &'static str)> {
    let mut all = TABLE.to_vec();
    all.extend(unix::NAMES.map(|(name, kind, _, about)| (name, kind, about)));
    if home == "cli" {
        all.extend(SIGN_IN.map(|(name, about)| (name, ArgKind::None, about)));
    }
    all
}

/// What follows each command's name in `help`, in the order of [`TABLE`].
pub(crate) const USAGE: [&str; 32] = [
    " [place | .. | - | ~]",
    " [place | @macro]",
    " [team | day | .]",
    "",
    " [place]",
    "",
    " [day] [--watch]",
    " [them]",
    " [day] [--pos C] [--n 15] [--waivers | --free]",
    "",
    " [day | 12/25]",
    " [team | player] [threes blocks] [-n 20]",
    " [player | --league]",
    " <player>",
    " <player> | [game] [team | player] [day]",
    " <player>",
    " [day | week] [-y | --dry]",
    " <player> <player> [-y | --dry]",
    " <player> [-y | --dry]",
    " <player> [-y | --dry]",
    " <player> [-y | --dry]",
    " <free agent> [drop <player>] [-y | --dry]",
    " <player> [-y | --dry]",
    " <player> [-y | --dry]",
    " <player> [-y | --dry]",
    " <player> [-y | --dry]",
    "",
    " [-c] \"question\"",
    " [command]",
    "",
    "",
    "",
];

/// The command a name is.
pub(crate) fn find(name: &str) -> Option<usize> {
    TABLE.iter().position(|(n, _, _)| *n == name)
}

/// Runs a line of one command, as it was typed or as another command hands it on (`at`, `rm`).
pub(crate) fn run_line(cx: Cx, line: String) -> Fut<()> {
    Box::pin(async move {
        let words = paths::tokenize(&line);
        let Some(first) = words.first() else { return };
        let name = fold(first);
        let lead = line.trim_start();
        let rest = lead.find(char::is_whitespace).map_or("", |i| &lead[i..]);
        match find(&name) {
            Some(cmd) => run(cx, cmd, words[1..].to_vec(), rest.to_string()).await,
            None if unix::knows(&name) => unix::run(cx, words).await,
            None => {
                cx.fail();
                cx.print(vec![no_such(first)]);
            }
        }
    })
}

/// What a line that names no command prints.
pub(crate) fn no_such(name: &str) -> Block {
    let why = match pipe::FILTERS.iter().any(|(n, ..)| *n == fold(name)) {
        true => format!(" {name} works on what a command prints "),
        false => format!(" command not found: {name} "),
    };
    let say = match why.contains("not found") {
        true => "· help lists them".to_string(),
        false => format!("· fa | {name}"),
    };
    Block::Line(vec![down("cv:"), plain(why), dim(say)])
}

/// Runs one command: `args` are the line's words after its name, `rest` the line after it as typed.
pub(crate) async fn run(cx: Cx, cmd: usize, args: Vec<String>, rest: String) {
    match TABLE[cmd].0 {
        "cd" => cd(&cx, &args).await,
        "ls" => ls(&cx, &args).await,
        "cat" => cat(&cx, &args).await,
        "pwd" => {
            cx.print(vec![Block::Line(vec![plain(path_text(&cx.cwd()))])]);
        }
        "nav" => nav(&cx, &args).await,
        "today" => team::today(&cx, &args).await,
        "matchup" => team::matchup(&cx, &args).await,
        "roster" => team::roster(&cx, &args).await,
        "fa" => team::free_agents(&cx, &args).await,
        "pickups" => team::pickups(&cx, &args).await,
        "games" => team::games(&cx, &args).await,
        "news" => team::news(&cx, &args).await,
        "stats" => stats(&cx, &rest).await,
        "view" => game::run(&cx, &args).await,
        "open" => open(&cx, &rest).await,
        "auto" | "swap" | "start" | "bench" | "ir" | "add" | "drop" | "cancel" | "protect"
        | "unprotect" => writes::run(&cx, TABLE[cmd].0, &args).await,
        "macros" => macros(&cx),
        "dime" => dime::run(&cx, &rest).await,
        "plays" => plays::run(&cx, &args).await,
        "help" => help(&cx, &args),
        "history" => history(&cx),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// What a command reads of the shell
// ---------------------------------------------------------------------------

impl Cx {
    pub(crate) fn cwd(&self) -> Vec<String> {
        match &self.folder {
            Some(f) => f.to_vec(),
            None => self.st(|s| s.cwd.clone().unwrap_or_default()),
        }
    }

    /// The pane (`pane`) or the command line (`cli`).
    pub(crate) fn home(&self) -> String {
        self.st(|s| s.home.clone())
    }

    /// The place a path names, as the shell knows the world now.
    pub(crate) fn place(&self, segs: &[String]) -> Result<Place, String> {
        let place = self.st(|s| super::paths::place_of(&s.world(), segs));
        // A team no one could look for isn't a team you don't have.
        match self.teams_failed() {
            Some(why) if segs.len() >= 2 && fold(&segs[0]) == WEEK_DIR => place.map_err(|_| why),
            _ => place,
        }
    }

    /// Why your teams couldn't be read, when they couldn't.
    pub(crate) fn teams_failed(&self) -> Option<String> {
        self.st(|s| s.teams_failed.clone())
    }

    /// Your teams, once the app has said them (a path into /week waits for them). None of them
    /// when they couldn't be read, asked for once more here: [`Cx::teams_failed`] says why.
    pub(crate) async fn teams(&self) -> Vec<ShellTeam> {
        let mut again = false;
        loop {
            if let Some(t) = self.st(|s| s.teams.clone()) {
                return t;
            }
            if self.teams_failed().is_some() {
                if again {
                    return vec![];
                }
                again = true;
                self.st_mut(|s| s.teams_failed = None);
                self.tell("teams", json!({}));
            }
            self.live(vec![note("reading your teams…")]);
            self.changed().await;
        }
    }

    /// The day a team path names, once its week is read: None for the team's own folder (the
    /// week, or today for a lineup), the day's index for a day folder, and why not for a day the
    /// week doesn't have. A command reads the path it started in, so a prompt that settles back
    /// to the team's folder while the week is read never turns a day into "no day".
    pub(crate) fn day_at(&self, path: &[String]) -> Result<Option<usize>, String> {
        if path.len() < 3 {
            return Ok(None);
        }
        match self.place(path) {
            Ok(Place::Day { day: Some(d), .. }) => Ok(Some(d.index)),
            Ok(Place::Day { key, .. }) => Err(format!("no day {key} this week")),
            Ok(_) => Ok(None),
            Err(_) => Err(format!("no day {} this week", path[2])),
        }
    }

    /// The team the prompt is in.
    pub(crate) fn cwd_team(&self) -> Option<ShellTeam> {
        self.st(|s| s.cwd_team())
    }

    /// The players the cwd's team's week names (yours, theirs, the free agents read); none outside one.
    pub(crate) fn players(&self) -> Vec<ShellPlayer> {
        self.st(|s| s.cwd_week().map(|w| w.players.clone()).unwrap_or_default())
    }

    /// The cwd's team's week as last read, if it is.
    pub(crate) fn read_week(&self) -> Option<Rc<TeamWeek>> {
        self.st(|s| s.cwd_week())
    }

    /// A player's name as a link: his Scout sheet (which the pane opens in its stats pane where the
    /// page on screen has him), or, with no NBA id, only the pane's own way to open him.
    pub(crate) fn name(&self, who: &Who, style: Style) -> Seg {
        Seg::name(&who.name, style).linked(self.player_link(who))
    }

    fn player_link(&self, who: &Who) -> Option<String> {
        let (origin, home) = self.st(|s| (s.origin.clone(), s.home.clone()));
        match (who.nba_id, who.espn_id) {
            (Some(n), Some(e)) => Some(super::print::app_link(
                &origin,
                &format!("/scout?p={n}&espn={e}"),
            )),
            (Some(n), None) => Some(super::print::app_link(&origin, &format!("/scout?p={n}"))),
            (None, Some(e)) if home == "pane" => Some(format!("cv:open?espn={e}")),
            _ => None,
        }
    }
}

/// Waits for your teams when a path goes into one of them.
async fn ready_for(cx: &Cx, segs: &[String]) {
    if segs.len() >= 2 && fold(&segs[0]) == WEEK_DIR {
        cx.teams().await;
        cx.live(vec![]);
    }
}

// ---------------------------------------------------------------------------
// Places: cd, nav, ls
// ---------------------------------------------------------------------------

async fn cd(cx: &Cx, args: &[String]) {
    let arg = args.first().map(String::as_str).unwrap_or("");
    let segs = if arg == "-" {
        match cx.st(|s| s.prev.clone()) {
            Some(p) => p,
            None => return cx.print(vec![err("cd", "no place before this one")]),
        }
    } else {
        resolve_path(&cx.cwd(), arg)
    };
    ready_for(cx, &segs).await;
    match cx.place(&segs) {
        Ok(place) => cx.st_mut(|s| s.set_cwd(place_path(&place))),
        Err(e) => cx.print(vec![err("cd", e)]),
    }
}

async fn nav(cx: &Cx, args: &[String]) {
    let segs = match args.first() {
        Some(a) => resolve_path(&cx.cwd(), a),
        None => cx.cwd(),
    };
    ready_for(cx, &segs).await;
    let place = match cx.place(&segs) {
        Ok(p) => p,
        Err(e) => return cx.print(vec![err("nav", e)]),
    };
    let (team, day) = match &place {
        Place::Team(t) => (Some(t.id), None),
        Place::Day { team, day, key } => (
            Some(team.id),
            Some(
                day.as_ref()
                    .map(|d| d.key.clone())
                    .unwrap_or_else(|| key.clone()),
            ),
        ),
        _ => (None, None),
    };
    let href = match &place {
        Place::Desk { href, .. } => Some(*href),
        _ => None,
    };
    let args = json!({ "path": place_path(&place), "href": href, "teamId": team, "day": day });
    match cx.get::<Option<Opened>>("nav", args).await {
        // The page moved, there to see; the command line says what it opened in the browser.
        Ok(o) => {
            if let Some(url) = o.and_then(|o| o.url) {
                cx.print(vec![address(&url)]);
            }
        }
        Err(f) => cx.print(vec![err("nav", f.message)]),
    }
}

/// How an open went: where the app opened it, or the address the command line opened in a browser.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct Opened {
    r#where: String,
    url: Option<String>,
}

/// An address on its own line, as a link.
fn address(url: &str) -> Block {
    Block::Line(vec![
        plain("  "),
        acc(url.to_string()).linked(Some(url.into())),
    ])
}

async fn ls(cx: &Cx, args: &[String]) {
    if let Some(word) = args.first().filter(|a| a.starts_with('@')) {
        if let Err(e) = macro_list(cx, word).await {
            cx.land(vec![err("ls", e)]);
        }
        return;
    }
    let segs = match args.first() {
        Some(a) => resolve_path(&cx.cwd(), a),
        None => cx.cwd(),
    };
    ready_for(cx, &segs).await;
    let place = match cx.place(&segs) {
        Ok(p) => p,
        Err(e) => return cx.print(vec![err("ls", e)]),
    };
    match place {
        Place::Root => {
            let mut t = Table::plain();
            for d in DESK_DIRS.iter() {
                t = t.row(vec![vec![acc(format!("{}/", d.name))], vec![dim(d.note)]]);
            }
            cx.print(vec![
                Block::Line(vec![
                    plain("  "),
                    acc(format!("{WEEK_DIR}/")),
                    dim("  your teams"),
                ]),
                Block::Table(t),
            ]);
        }
        Place::Teams => teams_list(cx).await,
        Place::Desk { name, .. } => {
            let about = DESK_DIRS
                .iter()
                .find(|d| d.name == name)
                .map(|d| d.note)
                .unwrap_or("");
            cx.print(vec![note(format!(
                "/{name} is a desk, {about}: nav /{name} opens it"
            ))]);
        }
        Place::Team(team) | Place::Day { team, .. } => {
            // The shell reads the team its prompt is in: another team's week waits for a cd there.
            if cx.cwd_team().map(|t| t.id) != Some(team.id) {
                let path = path_text(&place_path(&Place::Team(team)));
                return cx.print(vec![err(
                    "ls",
                    format!("the terminal reads the team you're in: cd {path} first"),
                )]);
            }
            let Some(week) = read_team(cx, &team, "ls").await else {
                return;
            };
            // Read again with the week's days in: a weekday taken on trust becomes that day.
            match cx.place(&segs) {
                Err(e) => cx.print(vec![err("ls", e)]),
                Ok(Place::Day { day: Some(d), .. }) => cx.print(day_list(cx, &week, d.index)),
                Ok(_) => {
                    let focus = cx.st(|s| s.cwd_day_index());
                    cx.print(week_list(&week, focus));
                }
            }
        }
    }
}

/// The team's week, read now (with a line while it reads), or None with why printed.
pub(crate) async fn read_team(cx: &Cx, team: &ShellTeam, cmd: &str) -> Option<Rc<TeamWeek>> {
    cx.live(vec![note(format!("reading {}'s week…", team.name))]);
    match cx.week(team.id).await {
        Ok(w) => {
            cx.live(vec![]);
            Some(w)
        }
        Err(e) => {
            cx.land(vec![err(cmd, e)]);
            None
        }
    }
}

/// The team whose lineup a path names, with the day of it when it is a day's folder. A team's name
/// alone will do from anywhere, and it needn't be the team the prompt is in.
pub(super) async fn lineup_at(cx: &Cx, arg: &str) -> Result<(ShellTeam, Option<String>), String> {
    cx.teams().await;
    cx.live(vec![]);
    let teams = [WEEK_DIR.to_string()];
    let in_week = cx.cwd().first() == teams.first();
    let lineup = |p: &Result<Place, String>| matches!(p, Ok(Place::Team(_) | Place::Day { .. }));
    let here = cx.place(&resolve_path(&cx.cwd(), arg));
    let place = if lineup(&here) {
        here
    } else {
        // A team's name, whatever else it names from here (a team can be called Scout).
        let named = cx.place(&resolve_path(&teams, arg));
        if lineup(&named) || (here.is_err() && !in_week) {
            named
        } else {
            here
        }
    };
    // `today` is the day the week says it is once it is read, not the one it was.
    let says_today = fold(arg.trim_end_matches('/').rsplit('/').next().unwrap_or("")) == "today";
    match place? {
        Place::Team(team) => Ok((team, None)),
        Place::Day { team, key, .. } => Ok((team, (!says_today).then_some(key))),
        _ => Err("that is no lineup: name a team, as ls ~ lists them, or a day of one".into()),
    }
}

/// `cat`: a lineup, spot by spot, as ESPN holds it: a team's on today, a day folder's on that day.
async fn cat(cx: &Cx, args: &[String]) {
    if let Some(w) = args.get(1) {
        return cx.print(vec![err(
            "cat",
            format!("one place at a time: what is \"{w}\"?"),
        )]);
    }
    let (team, day) = match lineup_at(cx, args.first().map_or(".", String::as_str)).await {
        Ok(found) => found,
        Err(why) => return cx.print(vec![err("cat", why)]),
    };
    let Some(week) = read_team(cx, &team, "cat").await else {
        return;
    };
    let found = week.days.iter().find(|d| match &day {
        Some(key) => d.key == *key,
        None => d.today,
    });
    cx.print(match (found, day) {
        (Some(d), _) => {
            let mut doc = day_list(cx, &week, d.index);
            if let Some(Block::Line(head)) = doc.first_mut() {
                head.insert(1, dim(format!("{} · ", team.name)));
            }
            doc
        }
        (None, Some(key)) => vec![err(
            "cat",
            format!("{} has no day {key} this week", team.slug),
        )],
        (None, None) => vec![err(
            "cat",
            format!(
                "today isn't in {}'s week: name a day, as cat {}/mon",
                team.name, team.slug
            ),
        )],
    });
}

/// `ls /week`: each team as a folder, with where it stands once the overview is read.
async fn teams_list(cx: &Cx) {
    let teams = cx.teams().await;
    if let Some(why) = cx.teams_failed() {
        return cx.land(vec![err("ls", why)]);
    }
    if teams.is_empty() {
        return cx.land(vec![note("no teams yet: add one on the Account desk")]);
    }
    let demo = cx.st(|s| s.demo);
    let overview: Option<Vec<TeamStanding>> = if demo {
        None
    } else {
        cx.live(vec![note("reading your teams…")]);
        cx.get("overview", json!({})).await.ok()
    };
    let Some(overview) = overview else {
        let mut t = Table::headed(&["TEAM", "NAME", ""]);
        for tm in &teams {
            t = t.row(vec![
                vec![acc(format!("{}/", tm.slug))],
                vec![plain(tm.name.clone())],
                vec![dim(tm.note.clone().unwrap_or_default())],
            ]);
        }
        return cx.land(vec![Block::Table(t)]);
    };
    let mut t = Table::headed(&["TEAM", "LEAGUE", "STATE", "THIS WEEK", ">WIN"]);
    for tm in &teams {
        let o = overview.iter().find(|o| o.team_id == tm.id);
        let league = o
            .and_then(|o| o.league_name.clone())
            .or_else(|| tm.note.clone())
            .unwrap_or_default();
        let state = o.map(|o| state_word(&o.state)).unwrap_or_else(|| plain(""));
        let m = o.and_then(|o| o.matchup.as_ref());
        let week = match m {
            Some(m) => {
                let cats = m.scoring_format.as_deref() == Some("categories");
                let score = |n: f64| if cats { format!("{n}") } else { pts(Some(n)) };
                vec![
                    plain(format!("{} ", score(m.your_score))),
                    dim("v"),
                    plain(format!(" {} ", score(m.opponent_score))),
                    dim(m.opponent_name.clone()),
                ]
            }
            None => vec![dim("no matchup")],
        };
        let win = match m.and_then(|m| m.win_chance) {
            Some(c) => plain(format!("{}%", (c * 100.0).round())),
            None => dim("·"),
        };
        t = t.row(vec![
            vec![acc(format!("{}/", tm.slug))],
            vec![dim(league)],
            vec![state],
            week,
            vec![win],
        ]);
    }
    cx.land(vec![Block::Table(t)]);
}

/// The Home desk's word for where a team stands.
fn state_word(state: &str) -> Seg {
    match state {
        "needs_you" => warn("needs you"),
        "your_call" => plain("your call"),
        "set" => up("set"),
        "autopilot" => acc("autopilot"),
        "cant_read" => down("can't read"),
        other => plain(other.replace('_', " ")),
    }
}

/// `ls` in a team's folder: the matchup, then each day of its week.
fn week_list(w: &TeamWeek, focus: Option<usize>) -> Doc {
    let mut head = vec![
        plain("  "),
        bold(w.you.name.clone()),
        plain(format!(" {} ", pts(w.you.now))),
        dim("v"),
        plain(" "),
        bold(w.opp.name.clone()),
    ];
    head.push(plain(format!(" {}", pts(w.opp.now))));
    let range = w
        .range
        .as_ref()
        .map(|r| format!(" · {r}"))
        .unwrap_or_default();
    head.push(dim(format!("   week {}{range}", w.period)));
    let mut t = Table::headed(&["DAY", "DATE", ">TO PLAY", ">YOU", ">THEM", ""]);
    for d in &w.days {
        let mut key = vec![acc(format!("{}/", d.key))];
        if focus == Some(d.index) {
            key.push(dim(" ◂"));
        }
        let date = d.label.split(' ').nth(1).unwrap_or(&d.date).to_string();
        let to_play = if d.kind == DayKind::Past {
            dim("·")
        } else {
            plain(d.starts.to_string())
        };
        let tail = match d.kind {
            DayKind::Today => live(format!(
                "today · proj {} v {}",
                pts(d.you.projected),
                pts(d.opp.projected)
            )),
            DayKind::Past => dim("final"),
            DayKind::Future => dim("projected"),
        };
        t = t.row(vec![
            key,
            vec![dim(date)],
            vec![to_play],
            vec![day_points(&d.you, d.kind)],
            vec![day_points(&d.opp, d.kind)],
            vec![tail],
        ]);
    }
    vec![
        Block::Line(head),
        Block::Table(t),
        Block::Line(vec![
            dim("  projected finish "),
            plain(pts(w.projected.you)),
            dim(" v "),
            plain(pts(w.projected.opp)),
            dim("   cd into a day for its lineup"),
        ]),
    ]
}

/// A day's points for one side: the final, so far (today), or the projection (dim) on a day ahead.
fn day_points(d: &DayPts, kind: DayKind) -> Seg {
    match kind {
        DayKind::Past => plain(pts(d.actual.or(d.projected))),
        DayKind::Today => plain(pts(Some(d.actual.unwrap_or(0.0)))),
        DayKind::Future => dim(pts(d.projected)),
    }
}

/// `ls` in a day's folder: that day's lineup, spot by spot, as ESPN holds it.
fn day_list(cx: &Cx, w: &TeamWeek, index: usize) -> Doc {
    let Some(d) = w.days.iter().find(|d| d.index == index) else {
        return vec![err("ls", "that day isn't in this week")];
    };
    let when = match d.kind {
        DayKind::Today => "today",
        DayKind::Past => "played",
        DayKind::Future => "ahead",
    };
    let mut head = vec![
        plain("  "),
        bold(d.label.clone()),
        dim(format!(" · {when}")),
    ];
    head.extend([
        dim("   you "),
        day_points(&d.you, d.kind),
        dim("  them "),
        day_points(&d.opp, d.kind),
    ]);
    if d.kind == DayKind::Today {
        head.push(dim(format!(
            "  (proj {} v {})",
            pts(d.you.projected),
            pts(d.opp.projected)
        )));
    }
    let mut t = Table::headed(&["SLOT", "PLAYER", "GAME", ">FPTS", ""]);
    for seat in &d.lineup {
        t = t.row(seat_row(cx, seat));
    }
    vec![Block::Line(head), Block::Table(t)]
}

fn seat_row(cx: &Cx, seat: &Seat) -> Vec<Vec<Seg>> {
    let slot = if seat.active {
        plain(seat.slot.clone())
    } else {
        dim(seat.slot.clone())
    };
    let Some(who) = &seat.player else {
        return vec![
            vec![dim(seat.slot.clone())],
            vec![dim("(open)")],
            vec![],
            vec![],
            vec![],
        ];
    };
    let game = match &seat.game {
        None => dim(""),
        Some(g) => match g.state.as_str() {
            "none" => dim("no game"),
            "out" => warn(g.text.clone()),
            "dnp" => dim(g.text.clone()),
            "live" => live(g.text.clone()),
            _ => mid(g.text.clone()),
        },
    };
    let value = match seat.value {
        None => dim("·"),
        Some(v) if seat.played => bold(format!("{v:.1}")),
        Some(v) => dim(format!("{v:.1}")),
    };
    vec![
        vec![slot],
        vec![cx.name(who, Style::default())],
        vec![game],
        vec![value],
        vec![dim(seat.notes.join(" · "))],
    ]
}

// ---------------------------------------------------------------------------
// Players: stats, view, open
// ---------------------------------------------------------------------------

/// The one player a name (or a macro) names: on the desk's week first, then the player directory.
/// Prints why when it names none, or several.
pub(crate) async fn name_player(cx: &Cx, cmd: &str, q: &str) -> Option<ShellPlayer> {
    if q.is_empty() {
        cx.print(vec![err(cmd, format!("name a player: {cmd} wembanyama"))]);
        return None;
    }
    if q.starts_with('@') {
        return match macro_picks(cx, q).await {
            Ok(p) if p.picks.len() == 1 => {
                cx.live(vec![]);
                p.picks.into_iter().next().map(|p| p.player)
            }
            Ok(p) => {
                cx.land(macro_doc(cx, q, &p));
                None
            }
            Err(e) => {
                cx.land(vec![err(cmd, e)]);
                None
            }
        };
    }
    // In a team, its week names your players, theirs and the free agents read: read it first.
    if let Some(team) = cx.cwd_team() {
        if cx.read_week().is_none() {
            cx.live(vec![note(format!("reading {}'s week…", team.name))]);
            let _ = cx.week(team.id).await;
            cx.live(vec![]);
        }
    }
    let players = cx.players();
    let hits = match_players(&players, q);
    if hits.len() == 1 || hits.first().is_some_and(|h| fold(&h.name) == fold(q)) {
        return Some(hits[0].clone());
    }
    if !hits.is_empty() {
        let many: Vec<ShellPlayer> = hits.into_iter().cloned().collect();
        cx.print(many_doc(cmd, q, &many));
        return None;
    }
    if q.chars().count() < 2 {
        cx.print(vec![err(cmd, "a name needs two letters")]);
        return None;
    }
    cx.live(vec![note(format!("looking for {q}…"))]);
    let q = paths::called(q).unwrap_or(q);
    let found: Vec<Found> = match cx.get("search", json!({ "q": q })).await {
        Ok(f) => f,
        Err(_) => {
            cx.land(vec![err(cmd, "the player directory didn't answer")]);
            return None;
        }
    };
    cx.live(vec![]);
    if found.is_empty() {
        cx.print(vec![err(cmd, format!("no player named {q}"))]);
        return None;
    }
    let exact = found.iter().find(|h| fold(&h.name) == fold(q));
    match exact.or(if found.len() == 1 {
        found.first()
    } else {
        None
    }) {
        Some(one) => Some(one.player()),
        None => {
            let many: Vec<ShellPlayer> = found.iter().map(Found::player).collect();
            cx.print(many_doc(cmd, q, &many));
            None
        }
    }
}

/// A name that could be several players: who they are.
pub(crate) fn many_doc(cmd: &str, q: &str, players: &[ShellPlayer]) -> Doc {
    let mut t = Table::plain();
    for p in players.iter().take(8) {
        t = t.row(vec![
            vec![plain(p.name.clone())],
            vec![dim(paths::player_note(p))],
        ]);
    }
    vec![
        err(
            cmd,
            format!("\"{q}\" could be {} players: ⇥ picks one", players.len()),
        ),
        Block::Table(t),
    ]
}

/// A player's season as the API stores it; None (said) when it has none.
pub(crate) async fn read_stats(cx: &Cx, p: &ShellPlayer) -> Option<PlayerStats> {
    let args = match (p.nba_id, p.espn_id) {
        (Some(n), _) => json!({ "nbaId": n }),
        (None, Some(e)) => json!({ "espnId": e }),
        _ => {
            cx.print(vec![Block::Line(vec![
                plain(format!("  {}", p.name)),
                dim(" · no stats stored"),
            ])]);
            return None;
        }
    };
    cx.live(vec![note(format!("reading {}…", p.name))]);
    let read: Result<Option<PlayerStats>, Failure> = cx.get("stats", args).await;
    cx.live(vec![]);
    // A read that failed says so; only an answer of nothing means he has no stats.
    let stats = match read {
        Ok(s) => s,
        Err(f) => {
            cx.print(vec![err("stats", f.message)]);
            return None;
        }
    };
    if stats.is_none() {
        cx.print(vec![Block::Line(vec![
            plain("  "),
            cx.name(&Who::from(p), Style::default()),
            dim(" · no stats stored"),
        ])]);
    }
    stats
}

async fn stats(cx: &Cx, rest: &str) {
    let q = unquote(rest);
    let Some(p) = name_player(cx, "stats", &q).await else {
        return;
    };
    let Some(s) = read_stats(cx, &p).await else {
        return;
    };
    let tonight = p.espn_id.and_then(|e| {
        cx.read_week()
            .and_then(|w| w.tonight.iter().find(|t| t.espn_id == e).cloned())
    });
    let who = Who::from(&p);
    let team = if s.team.is_empty() {
        p.team.clone()
    } else {
        Some(s.team.clone())
    };
    let about = [
        team,
        p.pos.clone(),
        Some(format!("{} games", s.games_played)),
    ]
    .into_iter()
    .flatten()
    .filter(|x| !x.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let mut head = vec![
        plain("  "),
        cx.name(&who, super::print::tone::bold()),
        dim(format!("  {about}")),
    ];
    if let Some(t) = &tonight {
        head.push(dim(" · tonight "));
        head.push(plain(t.label.clone()));
    }
    let mut t = Table::headed(&[
        "", ">MIN", ">PTS", ">REB", ">AST", ">STL", ">BLK", ">TO", ">FG", ">FT", ">3PM", ">FPTS",
    ]);
    if let Some(tn) = &tonight {
        if let Some(l) = &tn.line {
            let cells = [
                num(l.min, 0),
                int(l.pts),
                int(l.reb),
                int(l.ast),
                int(l.stl),
                int(l.blk),
                int(l.tov),
                format!("{}/{}", int(l.fgm), int(l.fga)),
                format!("{}/{}", int(l.ftm), int(l.fta)),
                int(l.fg3m),
            ];
            let mut row = vec![vec![mid("tonight")]];
            row.extend(cells.into_iter().map(|c| vec![plain(c)]));
            row.push(vec![bold(num(tn.fpts, 1))]);
            t = t.row(row);
        }
    }
    let a = &s.avg_stats;
    let pair = |m: Option<f64>, n: Option<f64>| format!("{}/{}", num(m, 1), num(n, 1));
    let cells = [
        num(Some(a.avg_minutes), 0),
        num(Some(a.avg_points), 1),
        num(Some(a.avg_rebounds), 1),
        num(Some(a.avg_assists), 1),
        num(Some(a.avg_steals), 1),
        num(Some(a.avg_blocks), 1),
        num(Some(a.avg_turnovers), 1),
        pair(a.avg_fgm, a.avg_fga),
        pair(a.avg_ftm, a.avg_fta),
        num(Some(a.avg_fg3m), 1),
    ];
    let mut row = vec![vec![mid("season")]];
    row.extend(cells.into_iter().map(|c| vec![plain(c)]));
    row.push(vec![bold(num(Some(a.avg_fpts), 1))]);
    t = t.row(row);
    let mut logs: Vec<&GameLog> = s.game_logs.iter().collect();
    logs.sort_by(|x, y| y.date.cmp(&x.date));
    for g in logs.iter().take(5) {
        t = t.row(log_row(g));
    }
    let mut doc = vec![Block::Line(head), Block::Table(t)];
    doc.extend(spark(&s));
    cx.print(doc);
}

fn log_row(g: &GameLog) -> Vec<Vec<Seg>> {
    let at = match (g.home, &g.opponent) {
        (_, None) => String::new(),
        (Some(false), Some(o)) => format!("@{o}"),
        (Some(true), Some(o)) => format!("v {o}"),
        (None, Some(o)) => o.clone(),
    };
    // "12/9", as the app writes a date.
    let mut md = g.date.split('-').skip(1).map(|x| {
        x.parse::<u32>()
            .map(|n| n.to_string())
            .unwrap_or_else(|_| x.to_string())
    });
    let date = match (md.next(), md.next()) {
        (Some(m), Some(d)) => format!("{m}/{d}"),
        _ => g.date.clone(),
    };
    let first = format!("{date} {at}").trim().to_string();
    let cells = [
        format!("{}", g.min.round()),
        int(g.pts),
        int(g.reb),
        int(g.ast),
        int(g.stl),
        int(g.blk),
        int(g.tov),
        format!("{}/{}", int(g.fgm), int(g.fga)),
        format!("{}/{}", int(g.ftm), int(g.fta)),
        int(g.fg3m),
        num(Some(g.fpts), 1),
    ];
    let mut row = vec![vec![dim(first)]];
    row.extend(cells.into_iter().map(|c| vec![plain(c)]));
    row
}

/// His fantasy points game by game, oldest first, as a ratatui sparkline under the table: the
/// shell paints it into the same buffer as the lines around it, so it prints like any output.
fn spark(s: &PlayerStats) -> Option<Block> {
    let mut games: Vec<&GameLog> = s.game_logs.iter().collect();
    if games.len() < 3 {
        return None;
    }
    games.sort_by(|x, y| x.date.cmp(&y.date));
    let values: Vec<u64> = games
        .iter()
        .map(|g| g.fpts.max(0.0).round() as u64)
        .collect();
    let n = values.len();
    let (lo, hi) = games.iter().fold((f64::MAX, f64::MIN), |(lo, hi), g| {
        (lo.min(g.fpts), hi.max(g.fpts))
    });
    let label = format!("FPTS by game · {n} games · {lo:.0} to {hi:.0}");
    Some(Block::Draw {
        height: 3,
        indent: 2,
        draw: Rc::new(move |area: Rect, buf: &mut Buffer| {
            // The newest games, as many as fit; a label under them.
            let width = area.width as usize;
            let shown = &values[n.saturating_sub(width)..];
            let bars = Rect { height: 2, ..area };
            Sparkline::default()
                .data(shown)
                .style(Style::default().fg(Color::Cyan))
                .render(bars, buf);
            let foot = Rect {
                y: area.y + 2,
                height: 1,
                ..area
            };
            buf.set_stringn(
                foot.x,
                foot.y,
                &label,
                foot.width as usize,
                Style::default().fg(Color::DarkGray),
            );
        }),
    })
}

async fn open(cx: &Cx, rest: &str) {
    let q = unquote(rest);
    let Some(p) = name_player(cx, "open", &q).await else {
        return;
    };
    match cx
        .get::<Opened>(
            "open",
            json!({ "name": p.name, "nbaId": p.nba_id, "espnId": p.espn_id }),
        )
        .await
    {
        Ok(Opened { url: Some(url), .. }) => cx.print(vec![address(&url)]),
        Ok(o) => cx.print(vec![note(
            format!("opened {} {}", p.name, o.r#where)
                .trim_end()
                .to_string(),
        )]),
        Err(f) => cx.print(vec![err("open", f.message)]),
    }
}

// ---------------------------------------------------------------------------
// Macros
// ---------------------------------------------------------------------------

/// What a macro names in the cwd's team (and the day folder the prompt is in), as the app works
/// it out.
pub(crate) async fn macro_picks(cx: &Cx, word: &str) -> Result<Picks, String> {
    let Some(m) = parse_macro(word) else {
        return Err(format!("no macro {word}: macros lists them"));
    };
    let Some(team) = cx.cwd_team() else {
        return Err(format!(
            "{} needs a team's week: cd into one of your teams",
            m.word
        ));
    };
    let asked = cx.cwd();
    read_team(cx, &team, "")
        .await
        .ok_or_else(|| format!("{}'s week can't be read", team.name))?;
    let day = cx
        .day_at(&asked)
        .map_err(|e| format!("{} has {e}", team.slug))?;
    macro_picks_in(cx, &m, &team, day).await
}

/// What a macro names in the team and day given (a write's own, fixed when it started), wherever
/// the prompt is by the time it is asked.
pub(crate) async fn macro_picks_in(
    cx: &Cx,
    m: &Macro,
    team: &ShellTeam,
    day: Option<usize>,
) -> Result<Picks, String> {
    cx.live(vec![note(if m.name == "fa" {
        "reading free agents…".to_string()
    } else {
        format!("working out {}…", m.word)
    })]);
    let answer = cx
        .get::<Picks>(
            "macro",
            json!({ "teamId": team.id, "name": m.name, "n": m.n, "word": m.word, "day": day }),
        )
        .await;
    cx.live(vec![]);
    answer.map_err(|f| f.message)
}

/// `ls @out`: what a macro names, numbered.
pub(crate) fn macro_doc(cx: &Cx, word: &str, p: &Picks) -> Doc {
    if p.picks.is_empty() {
        return vec![note(format!("{word} names nobody: {}", p.about))];
    }
    let mut t = Table::plain();
    for (i, pick) in p.picks.iter().enumerate() {
        t = t.row(vec![
            vec![dim(format!("{}", i + 1))],
            vec![cx.name(&Who::from(&pick.player), Style::default())],
            vec![dim(pick.note.clone())],
        ]);
    }
    vec![note(format!("{word} · {}", p.about)), Block::Table(t)]
}

async fn macro_list(cx: &Cx, word: &str) -> Result<(), String> {
    let p = macro_picks(cx, word).await?;
    cx.land(macro_doc(cx, word, &p));
    Ok(())
}

fn macros(cx: &Cx) {
    let mut t = Table::plain();
    for m in MACROS.iter() {
        let name = if m.counted {
            format!("@{}:N", m.name)
        } else {
            format!("@{}", m.name)
        };
        t = t.row(vec![
            vec![mid(name)],
            vec![plain(m.about)],
            vec![dim(m.example)],
        ]);
    }
    cx.print(vec![
        Block::Table(t),
        Block::Para { segs: vec![dim("⇥ on a macro walks the players it names · ls @out lists them · in a day's folder they read that day, on the week today")], indent: 2 },
    ]);
}

// ---------------------------------------------------------------------------
// The shell's own: help, history
// ---------------------------------------------------------------------------

/// `whoami`: the account the command line is signed in to, and what this terminal is called there.
pub(crate) async fn whoami(cx: Cx) {
    cx.live(vec![note("asking Court Vision…")]);
    cx.land(match cx.get::<Me>("whoami", json!({})).await {
        Ok(me) => vec![Block::Line(vec![
            plain(format!("  {}", me.email)),
            dim(format!(
                " · this terminal is \"{}\" on the Account desk",
                me.name
            )),
        ])],
        Err(f) => vec![err("whoami", f.message)],
    });
}

fn help(cx: &Cx, args: &[String]) {
    type Line = (&'static str, &'static str, &'static str);
    let own = TABLE.iter().zip(USAGE);
    let mut own: Vec<Line> = own
        .map(|((name, _, about), usage)| (*name, usage, *about))
        .collect();
    if cx.home() == "cli" {
        own.extend(SIGN_IN.map(|(name, about)| (name, "", about)));
    }
    let of = |all: &[(&'static str, ArgKind, &'static str, &'static str)]| {
        let lines = all
            .iter()
            .map(|(name, _, usage, about)| (*name, *usage, *about));
        lines.collect::<Vec<Line>>()
    };
    let parts = [
        ("", own),
        ("as on any Unix, for a fantasy team", of(&unix::NAMES)),
        (
            "after a |, on what a command prints: fa | grep C | head -5",
            of(&pipe::FILTERS),
        ),
    ];
    let one = args.first().map(|a| fold(a));
    let cols = cx.st(|s| s.cols);
    if let Some(name) = &one {
        if !parts
            .iter()
            .any(|(_, lines)| lines.iter().any(|(n, ..)| n == name))
        {
            return cx.print(vec![err("help", format!("no command {}", args[0]))]);
        }
    }
    let mut doc = vec![];
    let mut narrow = false;
    for (title, lines) in parts {
        let lines = lines
            .into_iter()
            .filter(|(n, ..)| one.as_ref().is_none_or(|o| o == n));
        let lines: Vec<Line> = lines.collect();
        if lines.is_empty() {
            continue;
        }
        if one.is_none() && !title.is_empty() {
            doc.push(Block::Line(vec![]));
            doc.push(team::para(vec![dim(title)]));
        }
        let t = lines
            .iter()
            .fold(Table::plain(), |t, (name, usage, about)| {
                t.row(vec![vec![bold(*name), plain(*usage)], vec![dim(*about)]])
            });
        if t.fits(cols) {
            doc.push(Block::Table(t));
            continue;
        }
        narrow = true;
        // No room for both side by side: one command's are under each other, and the list leaves
        // out what each takes. What it does is never cut.
        for (name, usage, about) in lines {
            if one.is_some() {
                let takes = vec![bold(name), plain(usage)];
                doc.push(Block::Para {
                    segs: takes,
                    indent: 2,
                });
                doc.push(Block::Para {
                    segs: vec![dim(about)],
                    indent: 4,
                });
                continue;
            }
            let lead = vec![plain("  "), bold(format!("{name:<9}")), plain("  ")];
            doc.extend(plays::hang(lead, vec![dim(about)], cols));
        }
    }
    if one.as_deref() == Some("plays") {
        doc.extend(plays::help_doc());
    }
    if one.as_deref() == Some("view") {
        doc.extend(game::help_doc());
    }
    if let Some(name) = &one {
        // A filter's page is the one on pipes.
        let own = is_command(name);
        let page = if own {
            format!("&c={name}")
        } else {
            "&g=pipes".into()
        };
        doc.push(docs(cx, "examples", &page));
    }
    if one.is_none() {
        let keys = if cx.home() == "cli" {
            "⇥ completes commands, places and names (any letters of one), ⇥ again walks the choices · → takes the gray guess from your history · ↑↓ history · ⌃L clears · ⌃D quits"
        } else {
            "⇥ completes commands, places and names (any letters of one), ⇥ again walks the choices · → takes the gray guess from your history · ↑↓ history · ⌃L clears · esc gives the page its keys · ` closes"
        };
        let desks: Vec<String> = DESK_DIRS.iter().map(|d| format!("/{}", d.name)).collect();
        let nav = if cx.home() == "cli" {
            "cd moves the prompt, and cv starts there next time; nav opens a place in your browser, bare nav where the prompt is"
        } else {
            "cd moves the prompt and the app stays; nav opens a place in the app, bare nav where the prompt is"
        };
        if narrow {
            doc.push(Block::Line(vec![]));
            doc.push(note("help <command> says what it takes"));
        }
        for line in [
            keys.to_string(),
            format!("places: /week is your teams (~ for short), /week/team its week, /week/team/tue one day; {} are desks", desks.join(" ")),
            nav.to_string(),
            "writes print what they do, then Send to ESPN? [y/N]: y sends · -y sends without asking · --dry sends nothing · in a day's folder they act on that day".to_string(),
        ] {
            doc.push(Block::Para { segs: vec![dim(line)], indent: 2 });
        }
        doc.push(docs(cx, "every command, with examples", ""));
    }
    cx.print(doc);
}

/// Whether a name is a command's, not only a filter's.
fn is_command(name: &str) -> bool {
    find(name).is_some() || unix::knows(name) || SIGN_IN.iter().any(|(n, _)| *n == name)
}

/// Where the Developer desk's CLI docs say more: the address is spelled out, for a terminal that
/// draws no links.
fn docs(cx: &Cx, what: &str, page: &str) -> Block {
    let link = app_link(
        &cx.st(|s| s.origin.clone()),
        &format!("/developer?view=cli{page}"),
    );
    let shown = link.split_once("://").map_or(&link[..], |(_, l)| l);
    let shown = mid(shown).linked(Some(link.clone()));
    Block::Para {
        segs: vec![dim(format!("{what}: ")), shown],
        indent: 2,
    }
}

fn history(cx: &Cx) {
    let all = cx.st(|s| s.history.clone());
    if all.is_empty() {
        return cx.print(vec![note("nothing yet")]);
    }
    let first = all.len().saturating_sub(20);
    let mut t = Table::plain();
    for (i, line) in all[first..].iter().enumerate() {
        t = t.row(vec![
            vec![dim(format!("{}", first + i + 1))],
            vec![plain(line.clone())],
        ]);
    }
    cx.print(vec![Block::Table(t)]);
}

// ---------------------------------------------------------------------------
// Numbers
// ---------------------------------------------------------------------------

/// Points to one place with thousands marked ("1,034.5"), or a dash for none.
pub(crate) fn pts(n: Option<f64>) -> String {
    let Some(n) = n.filter(|n| n.is_finite()) else {
        return "—".into();
    };
    // Halves round away from zero, as the app's numbers do.
    let s = format!("{:.1}", (n.abs() * 10.0).round() / 10.0);
    let (whole, frac) = s.split_once('.').unwrap_or((&s, "0"));
    let mut grouped = String::new();
    for (i, ch) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    format!(
        "{}{grouped}.{frac}",
        if n < 0.0 && s != "0.0" { "-" } else { "" }
    )
}

/// +83 → "+83.0", −19 → "−19.0" (a real minus sign).
pub(crate) fn signed(n: f64) -> String {
    if n.abs() < 0.05 {
        return "0.0".into();
    }
    format!("{}{}", if n > 0.0 { "+" } else { "−" }, pts(Some(n.abs())))
}

/// A number to `places`, or a dot for none.
pub(crate) fn num(n: Option<f64>, places: usize) -> String {
    match n.filter(|n| n.is_finite()) {
        Some(n) => {
            let scale = 10f64.powi(places as i32);
            format!("{:.places$}", (n * scale).round() / scale)
        }
        None => "·".into(),
    }
}

/// A count as a whole number.
fn int(n: f64) -> String {
    format!("{}", n.round() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(pts(Some(1034.54)), "1,034.5");
        assert_eq!(pts(Some(83.0)), "83.0");
        assert_eq!(pts(None), "—");
        assert_eq!(signed(-19.0), "−19.0");
        assert_eq!(signed(0.01), "0.0");
        assert_eq!(num(None, 1), "·");
        assert_eq!(num(Some(31.25), 0), "31");
        assert_eq!(num(Some(4.25), 1), "4.3");
        assert_eq!(pts(Some(990.25)), "990.3");
    }
}
