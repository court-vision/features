//! What the shell reads through its host, as JSON. Each answer is data, never drawn rows: the shell
//! words and lays out everything it prints, so the same answers can come from the page (the web
//! pane, for now) or from the API (the `cv` command line).

use serde::Deserialize;

use super::paths::{ShellDay, ShellPlayer, TeamIn};

/// Where the shell runs: your teams, the sample data or the real thing, and the page behind it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorldIn {
    /// Your teams; None until they are read (or nobody is signed in: an empty list).
    pub teams: Option<Vec<TeamIn>>,
    /// Why they couldn't be read. A command that needs them asks for them again (`teams`).
    pub failed: Option<String>,
    /// Sample data: the demo's team, and nothing is sent anywhere.
    pub demo: bool,
    /// The page behind the pane; None in the command line.
    pub page: Option<PageIn>,
    /// Signed in: your teams and Dime can be read.
    pub signed_in: bool,
    /// Who is signed in, as a key only: `dime -c` follows each account's own chats.
    pub user: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct PageIn {
    /// "Week · Paint Beasts · Tue 11/10"
    pub label: String,
    /// Where the page is, as a path (`["home"]`, `["week"]`), when it isn't one of your teams: a
    /// first prompt starts here.
    pub path: Vec<String>,
    /// The team the page is on, by id: the shell names its folder (a first prompt starts there).
    pub team: Option<i64>,
    /// The day of that team's week the page is turned to, as its folder (`tue`).
    pub day: Option<String>,
    /// The page is still finding out where it is: a first prompt waits for it.
    pub pending: bool,
    /// What `dime` tells Dime of the page (its desk, team, day and view).
    pub dime: Option<String>,
}

/// A player as an answer names him: enough to print his name as a link.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Who {
    pub name: String,
    pub nba_id: Option<i64>,
    pub espn_id: Option<i64>,
}

impl From<&ShellPlayer> for Who {
    fn from(p: &ShellPlayer) -> Self {
        Who {
            name: p.name.clone(),
            nba_id: p.nba_id,
            espn_id: p.espn_id,
        }
    }
}

/// A side's points in a matchup.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Side {
    pub name: String,
    pub now: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Pair {
    pub you: Option<f64>,
    pub opp: Option<f64>,
}

/// One side's points on a day: the final (or so far, today), and the projection.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DayPts {
    pub actual: Option<f64>,
    pub projected: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DayKind {
    Past,
    Today,
    #[default]
    Future,
}

/// A player's game on a day of the lineup.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Game {
    /// `none` (no game), `out`, `dnp`, `live`, `final`, or `pre` (not started).
    pub state: String,
    /// "@LAL 7:30p", "v BOS 3rd 4:12", "@LAL OUT": as the Week desk words it, in your time zone.
    pub text: String,
}

/// One spot of a day's lineup.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Seat {
    /// "PG", "UT", "BE", "IR"
    pub slot: String,
    /// One of the slots that score (the bench and IR don't).
    pub active: bool,
    pub player: Option<Who>,
    pub game: Option<Game>,
    /// His points that day: scored (final or live) or projected.
    pub value: Option<f64>,
    pub played: bool,
    /// "o", "dtd", "staged", "dropping"
    pub notes: Vec<String>,
}

/// A day of the week, as a folder and as a line of `ls`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WeekDay {
    pub key: String,
    pub label: String,
    pub index: usize,
    pub today: bool,
    /// `2026-12-22`
    pub date: String,
    pub kind: DayKind,
    /// Your starters with a game.
    pub starts: u32,
    pub you: DayPts,
    pub opp: DayPts,
    pub lineup: Vec<Seat>,
    /// What `dime` tells Dime of the place from this day's folder ("Paint Beasts, week 4, Tue 12/22").
    pub dime: Option<String>,
}

impl WeekDay {
    pub fn shell(&self) -> ShellDay {
        ShellDay {
            key: self.key.clone(),
            label: self.label.clone(),
            index: self.index,
            today: self.today,
        }
    }
}

/// A player's game today, for `stats` to put above his season.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Tonight {
    pub espn_id: i64,
    pub line: Option<StatLine>,
    pub fpts: Option<f64>,
    /// "@LAL 7:30p", "v BOS final · out"
    pub label: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct StatLine {
    /// None until the box score has his minutes.
    pub min: Option<f64>,
    pub pts: f64,
    pub reb: f64,
    pub ast: f64,
    pub stl: f64,
    pub blk: f64,
    pub tov: f64,
    pub fgm: f64,
    pub fga: f64,
    pub ftm: f64,
    pub fta: f64,
    pub fg3m: f64,
}

/// One of your teams' week, as the shell reads it: the matchup, each day and its lineup (ESPN's as
/// set), and who the shell can name (yours, theirs, the free agents read).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TeamWeek {
    pub team_id: i64,
    /// Why the week can't be read (signed out, an error, no week under way); nothing else is set.
    pub failed: Option<String>,
    /// "Paint Beasts · week 4"
    pub label: String,
    pub period: i64,
    /// "Dec 21 – 27"
    pub range: Option<String>,
    pub you: Side,
    pub opp: Side,
    /// Where the week ends, as projected.
    pub projected: Pair,
    pub days: Vec<WeekDay>,
    pub players: Vec<ShellPlayer>,
    /// The free agents are read (adds and `@fa` need them).
    pub market_ready: bool,
    pub tonight: Vec<Tonight>,
    /// What `dime` tells Dime of the place from the team's folder (each day says its own).
    pub dime: Option<String>,
}

impl TeamWeek {
    pub fn shell_days(&self) -> Vec<ShellDay> {
        self.days.iter().map(WeekDay::shell).collect()
    }
}

/// A player a macro names, with why.
#[derive(Debug, Clone, Deserialize)]
pub struct Pick {
    pub player: ShellPlayer,
    #[serde(default)]
    pub note: String,
}

/// What a macro names: its players, and what it is.
#[derive(Debug, Clone, Deserialize)]
pub struct Picks {
    pub picks: Vec<Pick>,
    #[serde(default)]
    pub about: String,
}

/// A player in a write's plan.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PlanPlayer {
    pub who: Who,
    /// "SAS", "F-C · SAS"
    pub team: Option<String>,
    /// His rest-of-season value a game (None: his average stands in).
    pub ros: Option<f64>,
    pub avg: Option<f64>,
}

/// One move of a lineup plan.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PlanMove {
    pub who: Who,
    /// "start", "bench" or "move"
    pub role: String,
    pub from: String,
    pub to: String,
    /// "@LAL 7:30p"
    pub game: Option<String>,
    /// "out", "day to day"
    pub status: Option<String>,
    pub proj: Option<f64>,
    pub has_game: bool,
}

/// What a write will do, as the app plans it against your team now. Sent only after the y.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Plan {
    /// The plan's number, for the send.
    pub id: i64,
    /// `lineup`, `add` or `drop`
    pub kind: String,
    pub team: String,
    /// "Tue 12/22": the lineup's day, or the day a pickup is scheduled for.
    pub day: Option<String>,
    pub moves: Vec<PlanMove>,
    /// The days after it that ESPN carries a lineup into ("Wed–Sun").
    pub carries: Option<String>,
    pub add: Option<PlanPlayer>,
    /// The free agent's games: how many, and from which day (None: the rest of the week).
    pub games: Option<u32>,
    pub lands: Option<String>,
    pub drop: Option<PlanPlayer>,
    /// "Made now, counts today"
    pub timing: Option<String>,
    /// The day a drop made after today's first tip leaves your roster ("Wed").
    pub leaves: Option<String>,
    /// Scheduled for a later day, not made now.
    pub scheduled: bool,
    /// What it does to your week, as projected.
    pub gain: Option<f64>,
    /// Adds left this matchup before this one.
    pub adds_left: Option<u32>,
}

/// How a send went. `ok` must be there: an answer without it says neither sent nor not made.
#[derive(Debug, Clone, Deserialize)]
pub struct Sent {
    pub ok: bool,
    #[serde(default)]
    pub message: String,
    /// How long the send took.
    #[serde(default)]
    pub ms: Option<u64>,
}

/// A team on `ls /week`: where it stands (the overview's state, this week's score, the chance).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TeamStanding {
    pub team_id: i64,
    pub league_name: Option<String>,
    /// `needs_you`, `your_call`, `set`, `autopilot`, `cant_read`
    pub state: String,
    pub matchup: Option<Matchup>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Matchup {
    pub scoring_format: Option<String>,
    pub your_score: f64,
    pub opponent_score: f64,
    pub opponent_name: String,
    pub win_chance: Option<f64>,
}

/// The account the command line is signed in to, and what this terminal is called there.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Me {
    pub email: String,
    pub name: String,
}

/// A hit of the player directory.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Found {
    pub id: Option<i64>,
    pub name: String,
    pub team: Option<String>,
    pub position: Option<String>,
    pub espn_id: Option<i64>,
}
