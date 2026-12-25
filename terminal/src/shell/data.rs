//! What the shell reads through its host, as JSON. Each answer is data, never drawn rows: the shell
//! words and lays out everything it prints, so the same answers can come from the page (the web
//! pane) or from the API (the `cv` command line).
//!
//! What the API answers is written in `generated/`, from the API's own contract; here are the
//! shell's names for it. Only what the host itself says ([`WorldIn`]) is written by hand.

use serde::{de::Error, Deserialize};
use serde_json::Value;

use super::paths::{ShellDay, TeamIn, Where};
use super::Failure;
pub use crate::generated::api::features::{
    AddsLimitKind, BoxScore as StatLine, CellState, DayKind, DayTag, FreeAgentRow, Leader,
    MacroAnswer as Picks, MacroPick, MatchDay, MatchDayPlayer as Man, MatchDayRow as MatchRow,
    MatchDaySide as DaySide, MatchupAdds as Adds, NightGame, NightGamePlayer, NightGameState,
    PickupRow, RosterCell, RosterRow, SeatGroup, ShellPlayer, SideScore, StatBar as Category,
    TeamWeek, TerminalDay as WeekDay, TerminalPlayer as Who, TerminalPoints as DayPts,
    TerminalReadFreeAgents as FreeAgentsRead, TerminalReadGames as NightRead,
    TerminalReadPickups as PickupsRead, TerminalReadRoster as RosterRead, TerminalSeat as Seat,
    WeekTag, WritePlanMove as PlanMove, WritePlanPlayer as PlanPlayer,
};
use crate::generated::api::TerminalPlanData;
pub use crate::generated::api::{
    CvMe as Me, KeptLockPlan as LockPlan, KeptWritePlan as MovesPlan, PlayerSearchItem as Found,
    TerminalLog as LogRead, TerminalLogEntry as LogEntry, TerminalMatchup as MatchupRead,
    TerminalMove as TodayMove, TerminalMovePlayer as MovePlayer, TerminalNews as NewsRead,
    TerminalNewsItem as NewsItem, TerminalNewsPlayer as NewsPlayer, TerminalSent as Sent,
    TerminalToday as TodayRead, TerminalWhere as WhereRead,
};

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

impl From<&ShellPlayer> for Who {
    fn from(p: &ShellPlayer) -> Self {
        Who {
            name: p.name.clone(),
            nba_id: p.nba_id,
            espn_id: p.espn_id,
        }
    }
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

impl TeamWeek {
    pub fn shell_days(&self) -> Vec<ShellDay> {
        self.days.iter().map(WeekDay::shell).collect()
    }
}

impl Picks {
    pub fn players(&self) -> &[MacroPick] {
        self.picks.as_deref().unwrap_or_default()
    }

    /// What the macro is.
    pub fn about(&self) -> &str {
        self.about.as_deref().unwrap_or_default()
    }
}

impl MatchDay {
    pub fn tag(&self) -> DayTag {
        DayTag {
            index: self.index,
            key: self.key.clone(),
            label: self.label.clone(),
            kind: self.kind,
        }
    }
}

/// What a write will do, as the app plans it against your team now. Sent only after the y.
#[derive(Debug, Clone)]
pub enum Plan {
    Moves(Box<MovesPlan>),
    /// The roster lock, put on a player or lifted.
    Lock(LockPlan),
}

/// From what the app answers a plan with. The two are told apart by their kinds, and one that can't
/// be sent by its number is none.
impl<'de> Deserialize<'de> for Plan {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let plan = TerminalPlanData::deserialize(d)?.plan;
        match plan["kind"].as_str().filter(|_| plan["id"].is_i64()) {
            Some("protect" | "unprotect") => serde_json::from_value(plan).map(Plan::Lock),
            Some(_) => serde_json::from_value(plan).map(Plan::Moves),
            None => return Err(D::Error::custom("there is no plan in it")),
        }
        .map_err(D::Error::custom)
    }
}

impl Plan {
    /// The plan's number, for the send.
    pub fn id(&self) -> i64 {
        match self {
            Plan::Moves(p) => p.id,
            Plan::Lock(p) => p.id,
        }
    }

    /// `lineup`, `add`, `drop`, `cancel`, `protect` or `unprotect`
    pub fn kind(&self) -> &str {
        match self {
            Plan::Moves(p) => &p.kind,
            Plan::Lock(p) => &p.kind,
        }
    }
}

impl Sent {
    /// `ok` must be there: an answer without it says neither sent nor not made.
    pub fn read(answer: Value) -> Result<Sent, Failure> {
        let said = answer["ok"].is_boolean();
        let sent = said.then(|| serde_json::from_value(answer).ok()).flatten();
        sent.ok_or_else(|| Failure::new("the answer didn't read"))
    }
}

impl Found {
    /// The hit as a player the shell can name.
    pub fn player(&self) -> ShellPlayer {
        ShellPlayer {
            name: self.name.clone(),
            team: self.team.clone(),
            pos: self.position.clone(),
            nba_id: Some(self.id),
            espn_id: self.espn_id,
            r#where: Where::Nba.word().into(),
        }
    }
}
