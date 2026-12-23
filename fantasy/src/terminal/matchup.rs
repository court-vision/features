//! `matchup`: the score, and one day of it spot against spot. The Week desk's own duel
//! (`desk::duel`), on the lineups as ESPN holds them.

use schemars::JsonSchema;
use serde::Serialize;

use super::read::{health, who, DayTag, Read, WeekTag};
use crate::desk::duel::{duel_days, week_bars, DuelRow, Fighter, Leader, SideDay, StatBar};
use crate::week::grid::{SeatGroup, WeekGrid};
use crate::week::source::PerSide;
use crate::week::terminal::{Game, Who};

/// The score, and one day of it spot against spot.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "MatchupRead")]
#[serde(rename_all = "camelCase")]
pub struct Matchup {
    pub week: WeekTag,
    /// "points" or "categories".
    pub format: String,
    pub you: SideScore,
    pub opp: SideScore,
    /// A category league: the categories each side leads now.
    pub record: Option<Record>,
    pub categories: Vec<StatBar>,
    pub day: Option<MatchDay>,
}

/// One side of the matchup.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SideScore {
    pub name: String,
    /// Points so far and the projected finish; none in a category league, which `record` scores.
    pub now: Option<f64>,
    pub projected: Option<f64>,
    /// Starts still to play this week.
    pub left: u32,
}

/// A category league's score.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[schemars(rename = "MatchupRecord")]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub won: usize,
    pub lost: usize,
    pub tied: usize,
}

/// One day, spot against spot.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MatchDay {
    #[serde(flatten)]
    pub tag: DayTag,
    pub you: DaySide,
    pub opp: DaySide,
    pub rows: Vec<Row>,
    /// The spots are today's, not the day's own: how the opponent stands on a day ahead, and either
    /// side on a finished day nobody recorded.
    pub as_today: PerSide<bool>,
}

/// One side's day: its points, and how many of its players are live, done and still to play.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "MatchDaySide")]
#[serde(rename_all = "camelCase")]
pub struct DaySide {
    pub actual: Option<f64>,
    pub projected: Option<f64>,
    pub live: usize,
    pub done: usize,
    pub to_play: usize,
}

/// One lineup spot, and who is in it on each side.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "MatchDayRow")]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub slot: String,
    pub group: SeatGroup,
    pub you: Option<Man>,
    pub opp: Option<Man>,
    /// Who leads the spot, by the points that count.
    pub edge: Option<Leader>,
}

/// A player in a spot, with his night.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "MatchDayPlayer")]
#[serde(rename_all = "camelCase")]
pub struct Man {
    pub player: Who,
    pub game: Option<Game>,
    /// Scored, or expected (`projected`).
    pub points: Option<f64>,
    pub projected: bool,
    pub counts: bool,
    pub health: Option<&'static str>,
}

pub(super) fn matchup(read: &Read, asked: Option<usize>) -> Matchup {
    let source = read.source();
    let grid = read.desk.unstaged();
    let days = duel_days(source, &grid, &[]);
    let categories = source.format == "categories" && !source.categories.is_empty();
    let bars = if categories { week_bars(source, &grid, &days) } else { Vec::new() };
    let leads = |side: Option<Leader>| bars.iter().filter(|b| b.leader == side).count();
    let record = categories.then(|| Record {
        won: leads(Some(Leader::You)),
        lost: leads(Some(Leader::Opp)),
        tied: bars.len() - leads(Some(Leader::You)) - leads(Some(Leader::Opp)),
    });
    let (you, opp) = scores(read, &grid, categories);
    let on = asked.unwrap_or_else(|| read.default_day());
    let day = days.into_iter().nth(on).zip(read.day(on)).map(|(d, tag)| MatchDay {
        tag,
        you: day_side(&d.you),
        opp: day_side(&d.opp),
        rows: d.rows.iter().map(|r| row(read, r, on)).collect(),
        as_today: d.spots_as_today,
    });
    Matchup { week: read.week(), format: source.format.clone(), you, opp, record, categories: bars, day }
}

fn scores(read: &Read, grid: &WeekGrid, categories: bool) -> (SideScore, SideScore) {
    let source = read.source();
    let side = |name: &str, now: f64, projected: f64, left: u32| SideScore {
        name: name.to_string(),
        now: (!categories).then_some(now),
        projected: (!categories).then_some(projected),
        left,
    };
    (
        side(&source.you.name, grid.now.you, grid.projected.you, grid.starts_left.you),
        side(&source.opp.name, grid.now.opp, grid.projected.opp, grid.starts_left.opp),
    )
}

fn day_side(s: &SideDay) -> DaySide {
    DaySide { actual: s.actual, projected: s.projected, live: s.live, done: s.done, to_play: s.to_play }
}

fn row(read: &Read, r: &DuelRow, day: usize) -> Row {
    let man = |f: &Fighter| {
        let game = read.game(f.game.as_ref(), day);
        // A game he sat out made no points, and none are to come from it.
        let sat = game.as_ref().is_some_and(|g| g.state == "dnp");
        Man {
            player: who(&f.name, f.nba_id, f.id),
            game,
            points: f.fpts.filter(|_| !sat),
            projected: f.projected && !sat,
            counts: f.counts,
            health: health(f.injury.as_deref()),
        }
    };
    Row {
        slot: r.slot.clone(),
        group: r.group,
        you: r.you.as_ref().map(man),
        opp: r.opp.as_ref().map(man),
        edge: r.edge,
    }
}
