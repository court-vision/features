//! What each move in the move ledger earned ("Facts in Python, processing in Rust", step 3b): a
//! port of the backend's `services/move_ledger.py` scoring (`windows_of`, `score_window`, `_side`).
//!
//! The data platform finds the moves (the day-to-day differences in a league's stored rosters, and
//! who made each), reads the box scores of the players they touched, and sends both here with the
//! league's scoring. Each move is scored over three windows that start on the day it counted: the
//! day itself, the rest of that matchup, and two weeks. Each side's games are all of its player's
//! games in the window (the dropped player's are what the team gave up); the add also carries the
//! games he sat in an active slot on this team (`counted`), which is what the move put on the
//! scoreboard. A window that ends after the last box score is not `complete` yet.
//!
//! Points leagues: each side's points (the league's weights per game, summed as Python sums) and
//! the window's `net` (add minus drop). Category leagues: each side's category totals, and when
//! both sides are there the categories the add won, lost and tied (`edge`).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::valuation::{check_categories, check_weights, Category, StatLine, Weights};
use crate::{round, Refused};

const BAD: &str = "LEDGER_BAD_REQUEST";
/// The two-week window, in days.
pub const TWO_WEEKS: i64 = 14;
/// A rate category's tie band (`CategoryScoring.RATE_EPS`).
const RATE_EPS: f64 = 1e-6;
const RATE_DECIMALS: usize = 4;
/// The most moves one request scores (a busy league's season is a few hundred).
pub const MAX_MOVES: usize = 20_000;
/// The most game lines one request carries.
pub const MAX_GAMES: usize = 200_000;
pub const MAX_CATEGORIES: usize = 32;
pub const MAX_WEIGHTS: usize = 64;

// ---- the request -------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Points,
    Categories,
}

/// The league's scoring (`cv_core.league_scoring`): its points weights, and its categories when it
/// plays categories.
#[derive(Clone, Debug, Deserialize)]
pub struct Scoring {
    pub format: Format,
    /// The weights a points league scores, in the league's order, zeros and rate stats left out.
    #[serde(default)]
    pub point_weights: Weights,
    #[serde(default)]
    pub categories: Vec<Category>,
}

/// One box score line of a player.
#[derive(Clone, Debug, Deserialize)]
pub struct GameIn {
    pub player_id: i64,
    pub date: NaiveDate,
    /// The stat table's columns (`StatLine.ROW_KEYS`); the double-double flags are made here.
    pub line: BTreeMap<String, f64>,
}

/// The added player: his NBA id (None when it isn't known: no games) and the days he sat in an
/// active slot on this team.
#[derive(Clone, Debug, Deserialize)]
pub struct AddIn {
    #[serde(default)]
    pub player_id: Option<i64>,
    #[serde(default)]
    pub active_days: Vec<NaiveDate>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DropIn {
    #[serde(default)]
    pub player_id: Option<i64>,
}

/// One move: the day it counted, the last day of that matchup, and its sides.
#[derive(Clone, Debug, Deserialize)]
pub struct MoveIn {
    pub day: NaiveDate,
    #[serde(default)]
    pub matchup_end: Option<NaiveDate>,
    #[serde(default)]
    pub add: Option<AddIn>,
    #[serde(default)]
    pub drop: Option<DropIn>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LedgerRequest {
    pub scoring: Scoring,
    /// The last day with box scores (None before the first).
    #[serde(default)]
    pub stats_through: Option<NaiveDate>,
    #[serde(default)]
    pub games: Vec<GameIn>,
    pub moves: Vec<MoveIn>,
}

// ---- the answer --------------------------------------------------------------------------------

/// One side of a window: its games and points (a points league) or category totals.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Side {
    pub games: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub points: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub totals: Option<BTreeMap<String, f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counted_games: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counted_points: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counted_totals: Option<BTreeMap<String, f64>>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Edge {
    pub won: Vec<String>,
    pub lost: Vec<String>,
    pub tied: Vec<String>,
}

/// One window's result (`score_window`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Window {
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub complete: bool,
    pub add: Option<Side>,
    pub drop: Option<Side>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge: Option<Edge>,
}

/// A move's three windows.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Windows {
    pub day: Window,
    pub matchup: Window,
    pub two_weeks: Window,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LedgerAnswer {
    /// One per move sent, in the order sent.
    pub moves: Vec<Windows>,
}

// ---- scoring -----------------------------------------------------------------------------------

/// A one-game line from a stat row, with its double-double flags (`StatLine.from_game_row`).
fn game_line(map: &BTreeMap<String, f64>) -> StatLine {
    const ROW_KEYS: [&str; 13] =
        ["pts", "reb", "ast", "stl", "blk", "tov", "fgm", "fga", "fg3m", "fg3a", "ftm", "fta", "min"];
    let mut line = StatLine::default();
    for key in ROW_KEYS {
        if let Some(v) = map.get(key) {
            line.set(key, *v);
        }
    }
    line.set("gp", 1.0);
    let tens = ["pts", "reb", "ast", "stl", "blk"].iter().filter(|k| line.get(k) >= 10.0).count();
    line.set("dd", if tens >= 2 { 1.0 } else { 0.0 });
    line.set("td", if tens >= 3 { 1.0 } else { 0.0 });
    line
}

/// One game's points (`PointsScoring.score`: Python's `sum` over the weights in order).
fn points_of(line: &StatLine, weights: &Weights) -> f64 {
    engine::pyfloat::sum(weights.iter().filter(|(_, w)| *w != 0.0).map(|(k, w)| w * line.get(k)))
}

/// The lines summed field by field in order (`StatLine.sum`).
fn total(lines: &[&StatLine]) -> StatLine {
    lines.iter().fold(StatLine::default(), |t, l| t.plus(l))
}

/// Each category's value on `total`, a rate rounded to four places (`totals_from_line`).
fn totals(total: &StatLine, categories: &[Category]) -> BTreeMap<String, f64> {
    categories
        .iter()
        .map(|c| {
            let v = c.on(total);
            (c.key.clone(), if c.is_rate() { round(v, RATE_DECIMALS) } else { v })
        })
        .collect()
}

fn side(lines: &[&StatLine], counted: Option<&[&StatLine]>, scoring: &Scoring) -> Side {
    let mut out = Side {
        games: lines.len(),
        points: None,
        totals: None,
        counted_games: counted.map(<[_]>::len),
        counted_points: None,
        counted_totals: None,
    };
    let points =
        |ls: &[&StatLine]| round(engine::pyfloat::sum(ls.iter().map(|l| points_of(l, &scoring.point_weights))), 1);
    match scoring.format {
        Format::Categories => {
            out.totals = Some(totals(&total(lines), &scoring.categories));
            out.counted_totals = counted.map(|c| totals(&total(c), &scoring.categories));
        }
        Format::Points => {
            out.points = Some(points(lines));
            out.counted_points = counted.map(points);
        }
    }
    out
}

/// The categories the add won, lost and tied against the drop (`CategoryScoring.compare`).
fn edge(add: &BTreeMap<String, f64>, drop: &BTreeMap<String, f64>, categories: &[Category]) -> Edge {
    let mut out = Edge { won: Vec::new(), lost: Vec::new(), tied: Vec::new() };
    for c in categories {
        let (y, o) = (add[&c.key], drop[&c.key]);
        let diff = y - o;
        let bucket = if (c.is_rate() && diff.abs() < RATE_EPS) || diff == 0.0 {
            &mut out.tied
        } else if (diff > 0.0) == c.higher_is_better {
            &mut out.won
        } else {
            &mut out.lost
        };
        bucket.push(c.key.clone());
    }
    out
}

type Games = BTreeMap<i64, Vec<(NaiveDate, StatLine)>>;

fn window(m: &MoveIn, start: NaiveDate, end: NaiveDate, req: &LedgerRequest, games: &Games) -> Window {
    let played = |id: Option<i64>| -> Vec<&(NaiveDate, StatLine)> {
        id.and_then(|id| games.get(&id))
            .map(|g| g.iter().filter(|(d, _)| start <= *d && *d <= end).collect())
            .unwrap_or_default()
    };
    let scoring = &req.scoring;
    let add = m.add.as_ref().map(|a| {
        let on: BTreeSet<NaiveDate> = a.active_days.iter().copied().collect();
        let mine = played(a.player_id);
        let lines: Vec<&StatLine> = mine.iter().map(|(_, l)| l).collect();
        let counted: Vec<&StatLine> = mine.iter().filter(|(d, _)| on.contains(d)).map(|(_, l)| l).collect();
        side(&lines, Some(&counted), scoring)
    });
    let drop = m.drop.as_ref().map(|d| {
        let lines: Vec<&StatLine> = played(d.player_id).iter().map(|(_, l)| l).collect();
        side(&lines, None, scoring)
    });
    let mut out = Window {
        start,
        end,
        complete: req.stats_through.is_some_and(|through| end <= through),
        add,
        drop,
        net: None,
        edge: None,
    };
    match scoring.format {
        Format::Categories => {
            if let (Some(a), Some(d)) = (&out.add, &out.drop) {
                out.edge = Some(edge(a.totals.as_ref().unwrap(), d.totals.as_ref().unwrap(), &scoring.categories));
            }
        }
        Format::Points => {
            let gained = out.add.as_ref().and_then(|s| s.points).unwrap_or(0.0);
            let lost = out.drop.as_ref().and_then(|s| s.points).unwrap_or(0.0);
            out.net = Some(round(gained - lost, 1));
        }
    }
    out
}

fn check(req: &LedgerRequest) -> Result<(), Refused> {
    let s = &req.scoring;
    if req.moves.len() > MAX_MOVES {
        return Err(Refused::new(BAD, format!("{} moves is more than one request scores", req.moves.len())));
    }
    if req.games.len() > MAX_GAMES {
        return Err(Refused::new(BAD, format!("{} game lines is more than one request carries", req.games.len())));
    }
    if s.categories.len() > MAX_CATEGORIES || s.point_weights.len() > MAX_WEIGHTS {
        return Err(Refused::new(BAD, "the scoring names more categories or weights than a league has"));
    }
    check_weights(&s.point_weights).map_err(|r| Refused::new(BAD, r.message))?;
    check_categories(&s.categories).map_err(|r| Refused::new(BAD, r.message))?;
    if s.format == Format::Categories && s.categories.is_empty() {
        return Err(Refused::new(BAD, "a category league needs its categories"));
    }
    if s.point_weights.iter().any(|(_, w)| !w.is_finite()) {
        return Err(Refused::new(BAD, "a points weight is not a number"));
    }
    if let Some(g) = req.games.iter().find(|g| g.line.values().any(|v| !v.is_finite())) {
        return Err(Refused::new(BAD, format!("player {}'s line on {} is not a number", g.player_id, g.date)));
    }
    // every window's last day is the move's day plus at most two weeks, or its matchup's end
    if req.moves.iter().any(|m| m.day.checked_add_signed(Duration::days(TWO_WEEKS - 1)).is_none()) {
        return Err(Refused::new(BAD, "a move's day runs past the last date there is"));
    }
    Ok(())
}

/// Every move's three windows (`build_rows`' scoring half).
pub fn score(req: &LedgerRequest) -> Result<LedgerAnswer, Refused> {
    check(req)?;
    // each player's games in date order, as the backend reads them (`ORDER BY game_date`)
    let mut games: Games = BTreeMap::new();
    for g in &req.games {
        games.entry(g.player_id).or_default().push((g.date, game_line(&g.line)));
    }
    for lines in games.values_mut() {
        lines.sort_by_key(|(d, _)| *d);
    }
    let moves = req
        .moves
        .iter()
        .map(|m| {
            let start = m.day;
            let end = m.matchup_end.filter(|e| *e >= start).unwrap_or(start);
            Windows {
                day: window(m, start, start, req, &games),
                matchup: window(m, start, end, req, &games),
                two_weeks: window(m, start, start + Duration::days(TWO_WEEKS - 1), req, &games),
            }
        })
        .collect();
    let answer = LedgerAnswer { moves };
    let finite = |w: &Window| {
        let sides = [&w.add, &w.drop];
        w.net.is_none_or(f64::is_finite)
            && sides.iter().all(|s| {
                s.as_ref().is_none_or(|s| {
                    s.points.is_none_or(f64::is_finite)
                        && s.counted_points.is_none_or(f64::is_finite)
                        && s.totals.as_ref().is_none_or(|t| t.values().all(|v| v.is_finite()))
                        && s.counted_totals.as_ref().is_none_or(|t| t.values().all(|v| v.is_finite()))
                })
            })
    };
    if answer.moves.iter().any(|m| !(finite(&m.day) && finite(&m.matchup) && finite(&m.two_weeks))) {
        return Err(Refused::new(BAD, "a window's score is not a number (lines or weights too large)"));
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn a_game_line_carries_its_double_double_flags() {
        let line = game_line(&BTreeMap::from([("pts".into(), 25.0), ("reb".into(), 12.0), ("ast".into(), 9.0)]));
        assert_eq!((line.get("dd"), line.get("td"), line.get("gp")), (1.0, 0.0, 1.0));
        let line = game_line(&BTreeMap::from([("pts".into(), 25.0), ("reb".into(), 12.0), ("ast".into(), 10.0)]));
        assert_eq!(line.get("td"), 1.0);
    }

    #[test]
    fn a_rate_ties_inside_its_band() {
        let cats = vec![
            Category {
                key: "fg_pct".into(),
                higher_is_better: true,
                numerator: Some("fgm".into()),
                denominator: Some("fga".into()),
            },
            Category { key: "tov".into(), higher_is_better: false, numerator: None, denominator: None },
            Category { key: "pts".into(), higher_is_better: true, numerator: None, denominator: None },
        ];
        let add = BTreeMap::from([("fg_pct".into(), 0.5), ("tov".into(), 3.0), ("pts".into(), 10.0)]);
        let drop = BTreeMap::from([("fg_pct".into(), 0.5000005), ("tov".into(), 2.0), ("pts".into(), 10.0)]);
        let e = edge(&add, &drop, &cats);
        assert_eq!(
            (e.won, e.lost, e.tied),
            (vec![], vec!["tov".to_string()], vec!["fg_pct".to_string(), "pts".into()])
        );
    }

    #[test]
    fn a_move_s_day_past_the_last_date_is_refused() {
        let req: LedgerRequest = serde_json::from_value(serde_json::json!({
            "scoring": {"format": "points", "point_weights": [["pts", 1.0]]},
            "moves": [{"day": NaiveDate::MAX.format("%Y-%m-%d").to_string(), "add": {"player_id": 1}}],
        }))
        .unwrap();
        assert_eq!(score(&req).unwrap_err().code, BAD);
        let ok: LedgerRequest = serde_json::from_value(serde_json::json!({
            "scoring": {"format": "points", "point_weights": [["pts", 1.0]]},
            "stats_through": "2026-12-10",
            "games": [{"player_id": 1, "date": "2026-12-08", "line": {"pts": 20.0}}],
            "moves": [{"day": "2026-12-08", "matchup_end": "2026-12-06", "add": {"player_id": 1}}],
        }))
        .unwrap();
        let w = &score(&ok).unwrap().moves[0];
        // a matchup that ended before the move is the day alone
        assert_eq!((w.matchup.start, w.matchup.end), (d("2026-12-08"), d("2026-12-08")));
        assert_eq!(w.day.net, Some(20.0));
        assert!(w.day.complete && !w.two_weeks.complete);
    }
}
