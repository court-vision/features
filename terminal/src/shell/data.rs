//! What the shell reads through its host, as JSON. Each answer is data, never drawn rows: the shell
//! words and lays out everything it prints, so the same answers can come from the page (the web
//! pane, for now) or from the API (the `cv` command line).

use serde::Deserialize;

use super::paths::{ShellDay, ShellPlayer, TeamIn, Where};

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

/// One day's lineup in a plan for several.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PlanDay {
    /// "Tue 12/22"
    pub day: String,
    pub moves: Vec<PlanMove>,
}

/// What a write will do, as the app plans it against your team now. Sent only after the y.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Plan {
    /// The plan's number, for the send.
    pub id: i64,
    /// `lineup`, `add`, `drop`, `cancel`, `protect` or `unprotect`
    pub kind: String,
    pub team: String,
    /// "Tue 12/22": the lineup's day, or the day a pickup is scheduled for.
    pub day: Option<String>,
    pub moves: Vec<PlanMove>,
    /// The lineups of a plan for several days, soonest first; `day` and `moves` are a single day's.
    pub days: Vec<PlanDay>,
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
    /// What protecting a player (`add`) calls off, since it would have dropped him: "Thu's pickup of
    /// Coby White".
    pub cancels: Vec<String>,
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

impl Found {
    /// The hit as a player the shell can name.
    pub fn player(&self) -> ShellPlayer {
        ShellPlayer {
            name: self.name.clone(),
            team: self.team.clone(),
            pos: self.position.clone(),
            nba_id: self.id,
            espn_id: self.espn_id,
            r#where: Where::Nba,
        }
    }
}

// ---------------------------------------------------------------------------
// A team day to day: the `terminal` call's answers, one for each command (`team.rs`). The server
// works them out (`fantasy::terminal` in the features service; the news in the backend).
// ---------------------------------------------------------------------------

/// The week an answer is about.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct WeekTag {
    pub period: Option<i64>,
    /// "Dec 21 – 27"
    pub range: Option<String>,
}

/// A day of it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DayTag {
    pub index: usize,
    pub key: String,
    /// "Tue 12/22"
    pub label: String,
    pub kind: DayKind,
}

/// `matchup`: the score, and one day of it spot against spot.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MatchupRead {
    pub week: WeekTag,
    pub you: SideScore,
    pub opp: SideScore,
    /// A category league: the categories each side leads now.
    pub record: Option<Record>,
    pub categories: Vec<Category>,
    pub day: Option<MatchDay>,
    /// The chance to win, 0 to 1.
    pub chance: Option<f64>,
    /// How many seconds ago the scores were read.
    pub age: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SideScore {
    pub name: String,
    /// None in a category league, which the record scores.
    pub now: Option<f64>,
    pub projected: Option<f64>,
    /// Starts still to play this week.
    pub left: u32,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default)]
pub struct Record {
    pub won: u32,
    pub lost: u32,
    pub tied: u32,
}

/// Who leads.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Leader {
    You,
    Opp,
    Tie,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Category {
    pub label: String,
    pub you: f64,
    pub opp: f64,
    pub is_rate: bool,
    pub lower_is_better: bool,
    pub leader: Option<Leader>,
    /// A projection, not a result.
    pub projected: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MatchDay {
    #[serde(flatten)]
    pub tag: DayTag,
    pub you: DaySide,
    pub opp: DaySide,
    pub rows: Vec<MatchRow>,
    /// The spots are today's, not the day's own.
    pub as_today: AsToday,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DaySide {
    pub actual: Option<f64>,
    pub projected: Option<f64>,
    /// Starters whose game is on, over, and still to come.
    pub live: u32,
    pub done: u32,
    pub to_play: u32,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default)]
pub struct AsToday {
    pub you: bool,
    pub opp: bool,
}

/// One spot of the day, both sides.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MatchRow {
    pub slot: String,
    /// `active`, `bench`, `ir` or `drop`
    pub group: String,
    pub you: Option<Man>,
    pub opp: Option<Man>,
    pub edge: Option<Leader>,
}

/// A player in an answer, with his night: `points` scored so far, or expected (`projected`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Man {
    pub player: Who,
    pub game: Option<Game>,
    pub points: Option<f64>,
    pub projected: bool,
    /// His points count: he is in the lineup.
    pub counts: bool,
    /// "out", "day to day"
    pub health: Option<String>,
}

/// The adds a matchup allows, as the league sets them.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Adds {
    pub used: i64,
    /// `total`, `uncounted` (the league counts them no further) or `none` (no limit)
    pub kind: String,
    pub total: Option<i64>,
    pub left: Option<i64>,
    /// Pickups waiting on this matchup's days.
    pub scheduled: Option<i64>,
    pub season_left: Option<i64>,
}

/// `fa`: the free agents, best first.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FreeAgentsRead {
    pub week: WeekTag,
    /// The day they play, when a day was asked for.
    pub day: Option<DayTag>,
    /// The first day an add made now counts, once that isn't today any more.
    pub adds_from: Option<DayTag>,
    /// The gains are a pickup's made for that day, not now.
    pub scheduled: bool,
    /// The day's lineup spots with no game in them.
    pub open: Option<u32>,
    /// Open roster spots.
    pub room: i64,
    /// Who every row gives up, when it is the same player.
    pub drop: Option<Who>,
    pub adds: Option<Adds>,
    pub found: usize,
    pub rows: Vec<FreeAgentRow>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FreeAgentRow {
    pub player: ShellPlayer,
    pub opp: Option<String>,
    /// What he adds to the day, and to the week.
    pub day: Option<f64>,
    pub week: f64,
    /// Points a game.
    pub worth: f64,
    /// The days left he plays, by index.
    #[serde(default)]
    pub plays: Vec<usize>,
    pub health: Option<String>,
    #[serde(default)]
    pub waivers: bool,
    pub drop: Option<Who>,
}

/// `roster`: a side's players in lineup order.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RosterRead {
    pub week: WeekTag,
    pub team: String,
    pub them: bool,
    pub days: Vec<DayTag>,
    /// The day the spots are from.
    pub spots: Option<DayTag>,
    pub rows: Vec<RosterRow>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RosterRow {
    pub slot: String,
    pub group: String,
    /// None: an open spot.
    pub player: Option<ShellPlayer>,
    /// Each day's game, none on a day without one.
    pub days: Vec<Option<RosterCell>>,
    /// His games still to finish.
    pub left: u32,
    /// Expected points a game this week, and over the rest of the season.
    pub worth: Option<f64>,
    pub season: Option<f64>,
    pub health: Option<String>,
    pub reason: Option<String>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RosterCell {
    /// `final`, `live`, `upcoming`, `out` or `dnp`
    pub state: String,
    /// "@LAL"
    pub opp: Option<String>,
    pub points: Option<f64>,
    pub counts: bool,
}

/// `games`: a night's games.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NightRead {
    /// "Tue 12/22"
    pub label: String,
    /// The night's day of the team's week, if it is one of its days.
    pub day: Option<DayTag>,
    pub games: Vec<NightGame>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NightGame {
    pub away: String,
    pub home: String,
    pub away_score: Option<i64>,
    pub home_score: Option<i64>,
    /// `pre`, `live` or `final`
    pub state: String,
    /// "7:30P", "Q3 4:12", "final"
    pub when: String,
    /// Who of the matchup plays in it.
    pub you: Vec<Man>,
    pub opp: Vec<Man>,
}

/// `pickups`: those scheduled, soonest first, and what became of the last ones.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PickupsRead {
    pub week: WeekTag,
    pub adds: Option<Adds>,
    pub waiting: Vec<PickupRow>,
    pub done: Vec<PickupRow>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PickupRow {
    pub id: i64,
    /// "Thu 12/24"
    pub day: String,
    pub add: Who,
    pub team: Option<String>,
    pub drop: Option<Who>,
    pub status: String,
    /// When it is tried, or was made: "Wed 12/23 7:05P".
    pub at: Option<String>,
    pub note: Option<String>,
    /// A stream lane's.
    pub lane: bool,
}

/// `news`: a player's status and latest items, or the latest on the roster (or the league).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NewsRead {
    pub player: Option<NewsPlayer>,
    pub verdict: Option<Verdict>,
    pub items: Vec<NewsItem>,
}

/// As the API names him in the news: its fields are the backend's, in snake case.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NewsPlayer {
    pub name: String,
    pub nba_id: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Verdict {
    /// "out", "day to day", "available"
    pub word: String,
    /// The game it is about: "Wed 12/23".
    pub day: Option<String>,
    pub why: Option<String>,
    /// Who decided it: "the NBA injury report".
    pub source: Option<String>,
    pub back: Option<String>,
    pub since: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NewsItem {
    pub at: Option<String>,
    pub source: String,
    pub headline: String,
    pub body: Option<String>,
    pub url: Option<String>,
    pub players: Vec<NewsPlayer>,
}

/// `git log`: the changes made to the roster and the lineups lately. Its fields are the backend's.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LogRead {
    /// How far back it goes: "12/9".
    pub since: String,
    pub entries: Vec<LogEntry>,
    pub more: bool,
    /// ESPN's own list was read; else a move made in its app may be missing.
    pub espn_read: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LogEntry {
    /// "w812", "p44"
    pub id: String,
    pub at: Option<String>,
    /// "you", "auto-lineup", "Dime"
    pub by: String,
    /// The day it is for, when it wasn't made that day: "Thu 12/24".
    pub day: Option<String>,
    pub moves: Vec<LogMove>,
    pub ok: bool,
    pub why: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LogMove {
    pub name: String,
    pub nba_id: Option<i64>,
    /// "start", "bench", "shift", "add", "drop"
    pub action: String,
    pub from_slot: Option<String>,
    pub to_slot: Option<String>,
    pub why: Option<String>,
}

/// `whereis`: who in the league has a player.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct WhereRead {
    pub player: NewsPlayer,
    pub nba_team: Option<String>,
    /// "yours", "taken", "waivers", "free"
    pub place: String,
    /// The fantasy team that has him.
    pub holder: Option<String>,
    /// On waivers: the day the claims are settled.
    pub until: Option<String>,
}

/// `today`: the moves worth making today, as the Week desk lists them. Its fields are the backend's.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TodayRead {
    /// "Wed 12/23"
    pub day: Option<String>,
    pub moves: Vec<TodayMove>,
    /// Bench players with a game today and no spot to play it in.
    pub idle: Vec<String>,
    /// Why no pickup is offered, when it is the league's adds.
    pub adds_blocked: Option<String>,
    /// The free agents couldn't be read, so no pickup was looked for.
    pub no_pool: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TodayMove {
    pub title: String,
    pub detail: Option<String>,
    /// The command that makes it (`start`, `swap`, `add`); None when no one command does.
    pub write: Option<String>,
    pub player: NewsPlayer,
    /// Who he trades spots with, or who is dropped for him.
    pub other: Option<NewsPlayer>,
}
