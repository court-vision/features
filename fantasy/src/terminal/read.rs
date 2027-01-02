//! What the terminal reads to manage a team day to day: one ask (`ReadAsk`) of the team's week as ESPN
//! holds it, answered as data the shell prints (`matchup`, `fa`, `roster`, `games`, `pickups`).
//!
//! Every answer names a day the way the shell's folders do (`DayTag`), a player the way it links one
//! (`Who`, `ShellPlayer`), and a game in the lineup's own words (`Game`), with the tip in the reader's
//! zone. An ask that can't be answered is refused with the sentence the shell prints
//! (`WEEK_BAD_ASK`).

use chrono_tz::Tz;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Source;

use super::free_agents::{self, FreeAgents, FreeAgentsAsk};
use super::games::{self, NbaGame, Night};
use super::matchup::{self, Matchup};
use super::pickups::{self, Pickup, Pickups};
use super::roster::{self, Roster};
use crate::desk::check_days;
use crate::desk::choices::Choices;
use crate::desk::market::FreeAgent;
use crate::desk::state::{Desk, DeskFacts};
use crate::week::facts::Facts;
use crate::week::grid::{default_view_day, CellState, GridCell};
use crate::week::source::{DayGame, DayKind, GameStatus, WeekDay, WeekSource};
use crate::week::terminal::{day_keys, game_of, period_range, Game, Who};
use crate::week::BAD_ASK;
use crate::Refused;

/// One ask, with the facts the backend read for it: only those the ask needs.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[schemars(rename = "TerminalReadRequest")]
#[serde(default)]
pub struct ReadRequest {
    /// The team's week. No days for the night's games asked outside a team.
    pub week: Facts,
    /// The stream lanes, pickups still to be made, protections and add limits, and the pool's teams' games.
    pub desk: DeskFacts,
    /// For `free_agents`: the week's free agents, as the backend's search ranks them.
    pub pool: Vec<FreeAgent>,
    /// For `games`: the night's games.
    pub games: Vec<NbaGame>,
    /// For `pickups`: those still to be made, soonest first, then the last week's, newest first.
    pub pickups: Vec<Pickup>,
    /// What to read; the pickups when none is named.
    pub ask: ReadAsk,
    /// The reader's IANA zone, for times; ET when none or unknown.
    pub tz: Option<String>,
}

/// What to read.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum ReadAsk {
    /// The pickups scheduled, and what became of the last week's.
    #[default]
    Pickups,
    /// The score, and one day of it spot against spot (none: today's).
    Matchup {
        #[serde(default)]
        day: Option<usize>,
    },
    /// The free agents, by what each adds.
    FreeAgents(FreeAgentsAsk),
    /// A roster over the week.
    Roster {
        /// The opponent's.
        #[serde(default)]
        them: bool,
    },
    /// A night's games, and who of the matchup plays in each.
    Games {
        /// YYYY-MM-DD.
        date: String,
    },
}

/// What was read, under the ask's own word.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "TerminalRead")]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum ReadAnswer {
    Matchup(Box<Matchup>),
    FreeAgents(Box<FreeAgents>),
    Roster(Roster),
    Games(Night),
    Pickups(Box<Pickups>),
}

/// `model`: the sport's model as it stands, for what the opponent's games to come are worth, as the desk has them.
pub fn answer(req: &ReadRequest, model: Option<&dyn Source>) -> Result<ReadAnswer, Refused> {
    let tz = req.tz.as_deref().and_then(|t| t.parse().ok()).unwrap_or(chrono_tz::America::New_York);
    let day = match &req.ask {
        ReadAsk::Matchup { day } => *day,
        ReadAsk::FreeAgents(ask) => ask.day,
        _ => None,
    };
    check_days(&req.week, day)?;
    let desk = Desk::modeled(&req.week, &req.desk, Choices::default(), model);
    let read = Read { desk: &desk, tz };
    Ok(match &req.ask {
        ReadAsk::Matchup { day } => ReadAnswer::Matchup(Box::new(matchup::matchup(&read, *day))),
        ReadAsk::FreeAgents(ask) => ReadAnswer::FreeAgents(Box::new(free_agents::free_agents(&read, &req.pool, ask)?)),
        ReadAsk::Roster { them } => ReadAnswer::Roster(roster::roster(&read, *them)),
        ReadAsk::Games { date } => ReadAnswer::Games(games::night(&read, date, &req.games)),
        ReadAsk::Pickups => ReadAnswer::Pickups(Box::new(pickups::pickups(&read, &req.pickups))),
    })
}

/// A refusal in the words the shell prints.
pub(super) fn refuse(message: impl Into<String>) -> Refused {
    Refused::new(BAD_ASK, message)
}

/// The week being read, for a reader in `tz`.
pub(super) struct Read<'r> {
    pub desk: &'r Desk<'r>,
    pub tz: Tz,
}

/// A day of the week as the shell names it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DayTag {
    pub index: usize,
    /// Its folder: "tue", or "tue-12-15" when a week has two Tuesdays.
    pub key: String,
    /// "Tue 12/15"
    pub label: String,
    pub kind: DayKind,
}

/// The week a team's answer is about.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WeekTag {
    pub period: i64,
    /// "Dec 14 – 20"
    pub range: Option<String>,
}

impl Read<'_> {
    pub fn source(&self) -> &WeekSource {
        &self.desk.source
    }

    pub fn week(&self) -> WeekTag {
        let days = &self.source().days;
        let range = days.first().zip(days.last()).and_then(|(f, l)| period_range(&f.date, &l.date));
        WeekTag { period: self.source().period, range }
    }

    pub fn days(&self) -> Vec<DayTag> {
        let tag = |(d, (key, label)): (&WeekDay, (String, String))| DayTag { index: d.index, key, label, kind: d.kind };
        self.source().days.iter().zip(day_keys(self.source())).map(tag).collect()
    }

    pub fn day(&self, day: usize) -> Option<DayTag> {
        self.days().into_iter().nth(day)
    }

    /// The day a command with none is about: today, else the week's first or last.
    pub fn default_day(&self) -> usize {
        self.desk.today.unwrap_or_else(|| default_view_day(self.source()))
    }

    /// A player's game on a day, worded as the day's lineup words it; none when he has none.
    pub fn game(&self, game: Option<&DayGame>, day: usize) -> Option<Game> {
        let (g, day) = game.zip(self.source().days.get(day))?;
        let state = match g.status {
            _ if day.kind == DayKind::Past && g.no_line() => CellState::Dnp,
            GameStatus::Final => CellState::Final,
            GameStatus::Live => CellState::Live,
            GameStatus::Scheduled if g.out => CellState::Out,
            GameStatus::Scheduled => CellState::Upcoming,
        };
        let note = if state == CellState::Live { &g.clock } else { &g.time };
        let cell = GridCell { state, opp: g.opp.clone(), note: note.clone(), date: g.date.clone(), ..GridCell::none() };
        let worded = game_of(&cell, &day.date, self.tz);
        Some(Game { text: worded.text.trim().to_string(), ..worded })
    }
}

pub(super) fn who(name: &str, nba_id: Option<i64>, id: i64) -> Who {
    Who { name: name.to_string(), nba_id, espn_id: Some(id) }
}

/// ESPN's word on a player's health in the shell's few letters; none when he is fine.
pub(super) fn health(status: Option<&str>) -> Option<&'static str> {
    match status?.to_uppercase().as_str() {
        "OUT" | "O" | "IL" | "IL+" | "INJURY_RESERVE" => Some("out"),
        "SUSPENSION" => Some("suspended"),
        "DOUBTFUL" => Some("doubtful"),
        "QUESTIONABLE" => Some("questionable"),
        "DAY_TO_DAY" => Some("day to day"),
        "PROBABLE" => Some("probable"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ask_names_what_it_reads() {
        let ask = |v: serde_json::Value| serde_json::from_value::<ReadAsk>(v);
        assert!(matches!(ask(serde_json::json!({"what": "matchup", "day": 2})), Ok(ReadAsk::Matchup { day: Some(2) })));
        assert!(matches!(ask(serde_json::json!({"what": "roster"})), Ok(ReadAsk::Roster { them: false })));
        assert!(
            matches!(ask(serde_json::json!({"what": "free_agents", "n": 5})), Ok(ReadAsk::FreeAgents(a)) if a.n == Some(5))
        );
        assert!(ask(serde_json::json!({"what": "draft"})).is_err());
    }

    #[test]
    fn health_is_said_in_a_word() {
        assert_eq!(health(Some("INJURY_RESERVE")), Some("out"));
        assert_eq!(health(Some("day_to_day")), Some("day to day"));
        assert_eq!(health(Some("IL+")), Some("out"), "another provider's word");
        assert_eq!(health(Some("ACTIVE")), None);
        assert_eq!(health(None), None);
    }
}
