//! The week's race: both teams' running totals at the end of every day of the matchup, and the lead
//! between them. A port of the frontend's `lib/matchup-race.ts`.
//!
//! Finished days come from ESPN's nightly snapshots where one exists (the snapshot dated day k holds the
//! totals through day k - 1) and from the week's own day totals where it doesn't; today is the live
//! score; the days ahead are the projection. Category leagues race on categories won instead, with no
//! projection.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::duel::Leader;
use crate::week::grid::{round1, DayTotal, WeekGrid};
use crate::week::source::{DayKind, MatchupCategory, WeekDay, WeekSource};

/// One morning's stored score (`DailyScorePoint`).
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "ScoreSnapshot")]
#[serde(default)]
pub struct Snapshot {
    /// The day of the matchup it was taken on, before that day's games.
    pub day_of_matchup: usize,
    pub your_score: f64,
    pub opponent_score: f64,
    pub your_categories: Option<BTreeMap<String, f64>>,
    pub opponent_categories: Option<BTreeMap<String, f64>>,
}

/// What a point of the race is: its start, a finished day, now, or a day ahead.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, JsonSchema)]
#[schemars(rename = "RacePointKind")]
#[serde(rename_all = "lowercase")]
pub enum PointKind {
    Start,
    Final,
    Now,
    Projected,
}

/// Where a finished day's totals came from: ESPN's nightly snapshot, or the week's own day totals.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, JsonSchema)]
#[schemars(rename = "DayTotalsFrom")]
#[serde(rename_all = "lowercase")]
pub enum From {
    Espn,
    Week,
}

/// The score at one point of the week.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, JsonSchema)]
pub struct RacePoint {
    /// On the week's axis: 0 before the first day, i + 1 the end of day i; now sits halfway through
    /// today.
    pub x: f64,
    pub you: f64,
    pub opp: f64,
    pub margin: f64,
    pub kind: PointKind,
    pub from: Option<From>,
}

/// One day of the race.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
pub struct RaceDay {
    #[serde(flatten)]
    pub day: WeekDay,
    /// The day's own points: the final, or what today and the days ahead are expected to finish at.
    pub you: f64,
    pub opp: f64,
    /// The running margin at the day's end.
    pub margin: f64,
    pub projected: bool,
}

/// A lead that changed hands.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, JsonSchema)]
pub struct LeadChange {
    /// Where on the week's axis the margin crossed zero, and the day it happened in.
    pub x: f64,
    pub day: usize,
    pub to: Leader,
    pub projected: bool,
}

/// The widest lead each side has held; the projection doesn't count.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "WidestLeads")]
pub struct Widest {
    pub you: Option<RacePoint>,
    pub opp: Option<RacePoint>,
}

/// The matchup's score over the week, and where it is heading.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Race {
    pub points: Vec<RacePoint>,
    pub days: Vec<RaceDay>,
    pub changes: Vec<LeadChange>,
    pub best: Widest,
    /// Where the race ends: the projected finish (points), or where it stands now (categories).
    pub end: RacePoint,
    /// Finished days whose totals are ESPN's own snapshots.
    pub from_espn: usize,
    /// A category league's days: each category's standing at the end of the day.
    pub columns: Vec<CategoryColumn>,
}

const START: RacePoint = RacePoint { x: 0.0, you: 0.0, opp: 0.0, margin: 0.0, kind: PointKind::Start, from: None };

fn point(x: f64, you: f64, opp: f64, kind: PointKind, from: Option<From>) -> RacePoint {
    RacePoint { x, you: round1(you), opp: round1(opp), margin: round1(you - opp), kind, from }
}

/// The matchup's race, in points or in categories won. `finished`: a week opened after it ended. It ends
/// on its official score, whatever its stored days add up to, and its category race is its one final
/// column, since no nightly snapshot holds a week's last day.
pub fn race(source: &WeekSource, grid: &WeekGrid, history: &[Snapshot], finished: bool) -> Race {
    if source.format != "categories" || source.categories.is_empty() {
        let score = source.you.current.zip(source.opp.current).filter(|_| finished);
        return points_race(grid, history, score);
    }
    let columns = if finished {
        final_column(source, &grid.days).into_iter().collect()
    } else {
        category_columns(source, &grid.days, history)
    };
    let mut points = vec![START];
    points.extend(columns.iter().map(|c| RacePoint {
        x: c.x,
        you: c.won as f64,
        opp: c.lost as f64,
        margin: c.won as f64 - c.lost as f64,
        kind: c.kind,
        from: (c.kind == PointKind::Final).then_some(From::Espn),
    }));
    finish(points, Vec::new(), columns)
}

fn points_race(grid: &WeekGrid, history: &[Snapshot], score: Option<(f64, f64)>) -> Race {
    let mut points = vec![START];
    let mut days = Vec::new();
    let (mut you, mut opp) = (0.0, 0.0);
    let expected = |side: &[DayTotal], i: usize| side.get(i).and_then(|t| t.projected).unwrap_or(0.0);
    let so_far = |side: &[DayTotal], i: usize| side.get(i).and_then(|t| t.actual);
    for d in &grid.days {
        let i = d.index;
        let end = i as f64 + 1.0;
        let start = (you, opp);
        match d.kind {
            DayKind::Past => {
                let snap = history.iter().rev().find(|h| h.day_of_matchup == i + 1);
                if let Some(snap) = snap {
                    (you, opp) = (snap.your_score, snap.opponent_score);
                } else {
                    you += so_far(&grid.you, i).unwrap_or_else(|| expected(&grid.you, i));
                    opp += so_far(&grid.opp, i).unwrap_or_else(|| expected(&grid.opp, i));
                }
                let from = if snap.is_some() { From::Espn } else { From::Week };
                points.push(point(end, you, opp, PointKind::Final, Some(from)));
            }
            DayKind::Today => {
                let now = &grid.now;
                points.push(point(i as f64 + 0.5, now.you, now.opp, PointKind::Now, None));
                you = now.you + expected(&grid.you, i) - so_far(&grid.you, i).unwrap_or(0.0);
                opp = now.opp + expected(&grid.opp, i) - so_far(&grid.opp, i).unwrap_or(0.0);
                points.push(point(end, you, opp, PointKind::Projected, None));
            }
            DayKind::Future => {
                you += expected(&grid.you, i);
                opp += expected(&grid.opp, i);
                points.push(point(end, you, opp, PointKind::Projected, None));
            }
        }
        days.push(RaceDay {
            day: d.clone(),
            you: round1(you - start.0),
            opp: round1(opp - start.1),
            margin: round1(you - opp),
            projected: d.kind != DayKind::Past,
        });
    }
    if let (Some((you, opp)), Some(last), Some(day)) = (score, points.last_mut(), days.last_mut()) {
        *last = point(last.x, you, opp, last.kind, last.from);
        day.margin = last.margin;
    }
    finish(points, days, Vec::new())
}

fn finish(points: Vec<RacePoint>, days: Vec<RaceDay>, columns: Vec<CategoryColumn>) -> Race {
    let played = points.iter().filter(|p| matches!(p.kind, PointKind::Final | PointKind::Now));
    let mut best = Widest { you: None, opp: None };
    for p in played {
        if p.margin > best.you.map_or(0.0, |b| b.margin) {
            best.you = Some(*p);
        }
        if p.margin < best.opp.map_or(0.0, |b| b.margin) {
            best.opp = Some(*p);
        }
    }
    Race {
        changes: lead_changes(&points),
        best,
        end: points.last().copied().unwrap_or(START),
        from_espn: points.iter().filter(|p| p.from == Some(From::Espn)).count(),
        points,
        days,
        columns,
    }
}

/// Where the lead changed hands: the margin crossing zero from one side to the other. A tie isn't a
/// lead.
fn lead_changes(points: &[RacePoint]) -> Vec<LeadChange> {
    let mut out = Vec::new();
    let mut leader: Option<Leader> = None;
    for pair in points.windows(2) {
        let (prev, p) = (&pair[0], &pair[1]);
        let to = match p.margin {
            m if m > 0.0 => Leader::You,
            m if m < 0.0 => Leader::Opp,
            _ => continue,
        };
        if leader.is_some_and(|l| l != to) {
            // The point before is the old leader's or a tie: the line meets zero between them.
            let x = if prev.margin == 0.0 {
                prev.x
            } else {
                prev.x + ((p.x - prev.x) * prev.margin) / (prev.margin - p.margin)
            };
            out.push(LeadChange {
                x: (x * 100.0 + 0.5).floor() / 100.0,
                day: (x.ceil() - 1.0).max(0.0) as usize,
                to,
                projected: p.kind == PointKind::Projected,
            });
        }
        leader = Some(to);
    }
    out
}

/// One category's standing at the end of a day.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, JsonSchema)]
pub struct CategoryCell {
    pub you: Option<f64>,
    pub opp: Option<f64>,
    pub leader: Option<Leader>,
}

/// Every category's standing at the end of a finished day, or today so far.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
pub struct CategoryColumn {
    pub day: usize,
    pub x: f64,
    pub kind: PointKind,
    pub cells: BTreeMap<String, CategoryCell>,
    pub won: usize,
    pub lost: usize,
    pub tied: usize,
}

fn category_leader(c: &MatchupCategory, you: Option<f64>, opp: Option<f64>) -> Option<Leader> {
    let (you, opp) = (you?, opp?);
    if you == opp {
        return Some(Leader::Tie);
    }
    Some(if (you > opp) == c.higher_is_better { Leader::You } else { Leader::Opp })
}

fn column(
    categories: &[MatchupCategory],
    (day, x, kind): (usize, f64, PointKind),
    of: impl Fn(&str) -> (Option<f64>, Option<f64>),
) -> CategoryColumn {
    let cell = |c: &MatchupCategory| {
        let (you, opp) = of(&c.key);
        (c.key.clone(), CategoryCell { you, opp, leader: category_leader(c, you, opp) })
    };
    let cells: Vec<(String, CategoryCell)> = categories.iter().map(cell).collect();
    let count = |to: Leader| cells.iter().filter(|(_, c)| c.leader == Some(to)).count();
    let (won, lost, tied) = (count(Leader::You), count(Leader::Opp), count(Leader::Tie));
    CategoryColumn { day, x, kind, won, lost, tied, cells: cells.into_iter().collect() }
}

/// Whether the live comparison was read.
fn is_compared(source: &WeekSource) -> bool {
    source.week_categories.as_ref().is_some_and(|c| !c.is_empty())
}

/// Both sides' standing in a category, from the live comparison.
fn standing(source: &WeekSource, key: &str) -> (Option<f64>, Option<f64>) {
    let now = source.week_categories.iter().flatten().rev().find(|c| c.key == key);
    let without = source.categories.iter().find(|c| c.key == key).map(|c| source.without(c)).unwrap_or_default();
    (now.map(|c| c.you).filter(|_| !without.you), now.map(|c| c.opp).filter(|_| !without.opp))
}

/// Each finished day's standing from ESPN's snapshots (a day without one is left out: the week has no
/// day totals by category to fall back on), and today's from the live week so far.
fn category_columns(source: &WeekSource, days: &[WeekDay], history: &[Snapshot]) -> Vec<CategoryColumn> {
    let categories = &source.categories;
    let day = |d: &WeekDay| {
        let at = d.index as f64;
        match d.kind {
            DayKind::Past => {
                let snap = history.iter().rev().find(|h| h.day_of_matchup == d.index + 1)?;
                let (you, opp) = (snap.your_categories.as_ref()?, snap.opponent_categories.as_ref()?);
                let of = |key: &str| (you.get(key).copied(), opp.get(key).copied());
                Some(column(categories, (d.index, at + 1.0, PointKind::Final), of))
            }
            DayKind::Today if is_compared(source) => {
                Some(column(categories, (d.index, at + 0.5, PointKind::Now), |key| standing(source, key)))
            }
            _ => None,
        }
    };
    days.iter().filter_map(day).collect()
}

/// A finished category week's one column: its final comparison, on its last day.
fn final_column(source: &WeekSource, days: &[WeekDay]) -> Option<CategoryColumn> {
    let day = days.last().filter(|_| is_compared(source))?;
    let at = (day.index, day.index as f64 + 1.0, PointKind::Final);
    Some(column(&source.categories, at, |key| standing(source, key)))
}
