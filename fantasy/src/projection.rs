//! League projections: every roster's weeks ahead under the league's own scoring, the league's
//! projections as the benchmark a team is tested against, and playoff odds (the backend's
//! `services/league_projection.py`, whose docstring has the reasoning).
//!
//! A roster's day is its players seated best first (`seat`), each at his night's value times his
//! chance. A week sums its days from today; a matchup sums its calendar weeks. The current matchup
//! starts from the score so far, and today adds only what is left of each game under way. A week
//! with more empty days than its span explains is `incomplete` (games the NBA hasn't set yet): its
//! rows are flagged and the per-week averages leave it out. Only days from the engine's morning on
//! are counted for that, since the schedule it reads holds no earlier ones.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::NaiveDate;
use serde_json::{json, Map, Value};

use crate::odds::{self, playoff_rounds, simulate, Record, Season};
use crate::price::{Player, Priced, Roster, Week};
use crate::request::{LeagueRequest, Pairing, Standing};
use crate::seat::{active_slots, day_value};
use crate::{r1, round};

/// The calendar weeks a matchup is played over (its own number when ESPN maps none).
pub fn matchup_weeks(periods: &BTreeMap<i64, Vec<i64>>, matchup: i64) -> Vec<i64> {
    match periods.get(&matchup) {
        Some(weeks) if !weeks.is_empty() => weeks.clone(),
        _ => vec![matchup],
    }
}

/// Weeks with more days without a game than their span explains: one quiet day a week, and in a
/// longer week its extra days. Days before `known_from` aren't counted (the schedule read holds
/// none), so a week already played is never incomplete.
pub fn incomplete_weeks(weeks: &[Week], known_from: NaiveDate) -> BTreeSet<i64> {
    weeks
        .iter()
        .filter(|w| {
            let empty = w.dates().zip(&w.days).filter(|(d, teams)| *d >= known_from && teams.is_empty()).count();
            empty > 1 + w.days.len().saturating_sub(7)
        })
        .map(|w| w.number)
        .collect()
}

/// A roster's expected points in each calendar week, counting days from `first_day` (that day read
/// with `today_left`, when given) and, with `until`, before that day.
pub fn week_values(
    players: &[Player],
    weeks: &[Week],
    first_day: NaiveDate,
    slots: &[String],
    today_left: Option<&BTreeMap<String, f64>>,
    until: Option<NaiveDate>,
) -> HashMap<i64, f64> {
    let refs: Vec<&Player> = players.iter().collect();
    let mut out = HashMap::new();
    for w in weeks {
        let mut total = 0.0;
        for (day, teams) in w.dates().zip(&w.days) {
            if day >= first_day && !teams.is_empty() && until.is_none_or(|u| day < u) {
                total += day_value(&refs, day, slots, if day == first_day { today_left } else { None });
            }
        }
        out.insert(w.number, total);
    }
    out
}

/// statistics.median
pub fn median(sorted_any: &[f64]) -> f64 {
    let mut v = sorted_any.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    if n == 0 {
        0.0
    } else if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

/// numpy.percentile, linear.
fn percentile(values: &[f64], q: f64) -> f64 {
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pos = q / 100.0 * (v.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = (lo + 1).min(v.len() - 1);
    v[lo] + (v[hi] - v[lo]) * (pos - lo as f64)
}

fn opt(x: Option<f64>) -> Value {
    x.map_or(Value::Null, |v| json!(r1(v)))
}

/// One measure across the league: the median, the playoff line (the `line_rank`-th best), the best
/// and worst, the middle half, and where `mine` stands (rank 1 = best).
pub fn benchmark(values: &[(i64, f64)], mine: Option<i64>, line_rank: usize) -> Map<String, Value> {
    let mut m = Map::new();
    if values.is_empty() {
        for k in ["you", "rank", "median", "low", "high", "line", "best", "worst"] {
            m.insert(k.into(), Value::Null);
        }
        m.insert("teams".into(), json!(0));
        return m;
    }
    let mut ordered: Vec<f64> = values.iter().map(|(_, v)| *v).collect();
    ordered.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    let you = mine.and_then(|t| values.iter().find(|(id, _)| *id == t).map(|(_, v)| *v));
    let rank = you.map(|y| 1 + ordered.iter().filter(|&&v| v > y).count());
    let line = (line_rank > 0 && line_rank <= ordered.len()).then(|| ordered[line_rank - 1]);
    m.insert("you".into(), opt(you));
    m.insert("rank".into(), rank.map_or(Value::Null, |r| json!(r)));
    m.insert("median".into(), json!(r1(median(&ordered))));
    m.insert("low".into(), json!(r1(percentile(&ordered, 25.0))));
    m.insert("high".into(), json!(r1(percentile(&ordered, 75.0))));
    m.insert("line".into(), opt(line));
    m.insert("best".into(), json!(r1(ordered[0])));
    m.insert("worst".into(), json!(r1(ordered[ordered.len() - 1])));
    m.insert("teams".into(), json!(ordered.len()));
    m
}

/// 1 = most; ties share the better rank.
pub fn ranks(values: &[(i64, f64)]) -> HashMap<i64, usize> {
    values.iter().map(|&(t, v)| (t, 1 + values.iter().filter(|(_, x)| *x > v).count())).collect()
}

fn score_of(p: &Pairing, tid: i64) -> Option<f64> {
    if p.home == tid {
        p.home_score
    } else {
        p.away_score
    }
}

/// The league's moved rosters for `project`: league team id -> its roster after a move, played from
/// `from` on.
pub struct Moved<'a> {
    pub rosters: &'a HashMap<i64, Roster>,
    pub from: NaiveDate,
}

/// Every roster projected, the benchmarks, the matchups, and the odds. With `moved`, those teams play
/// their league roster before the move's day and the moved one from it on.
pub fn project(req: &LeagueRequest, priced: &Priced, moved: Option<&Moved>) -> Value {
    let today = req.today;
    let slots = active_slots(&req.roster_slots);
    let weeks = &priced.weeks;
    let by_number: HashMap<i64, &Week> = weeks.iter().map(|w| (w.number, w)).collect();
    let incomplete = incomplete_weeks(weeks, priced.known_from);
    let team_ids: Vec<i64> = priced.rosters.iter().map(|r| r.league_team_id).collect();
    let names: HashMap<i64, &str> = priced.rosters.iter().map(|r| (r.league_team_id, r.team_name.as_str())).collect();
    let standings: HashMap<i64, &Standing> = req.standings.iter().map(|s| (s.league_team_id, s)).collect();
    let mine = req.mine;
    let line_rank =
        if req.playoff_teams > 0 { (req.playoff_teams.min(team_ids.len() as i64)).max(1) as usize } else { 0 };
    let left = req.today_left.as_ref();

    // every roster's weeks from today; a moved roster's from the day its move counts
    let switch = moved.map_or(today, |m| m.from.max(today));
    let week_points: HashMap<i64, HashMap<i64, f64>> = priced
        .rosters
        .iter()
        .map(|r| {
            let after = moved.and_then(|m| m.rosters.get(&r.league_team_id));
            let points = match after {
                None => week_values(&r.players, weeks, today, &slots, left, None),
                Some(after) => {
                    let old = week_values(&r.players, weeks, today, &slots, left, Some(switch));
                    let new = week_values(
                        &after.players,
                        weeks,
                        switch,
                        &slots,
                        if switch == today { left } else { None },
                        None,
                    );
                    let mut all = old.clone();
                    for (w, v) in new {
                        *all.entry(w).or_insert(0.0) += v;
                    }
                    all
                }
            };
            (r.league_team_id, points)
        })
        .collect();

    let (current, regular) = (req.current_matchup, req.regular_season_matchups);
    let rounds = playoff_rounds(req.playoff_teams.min(team_ids.len() as i64));
    let playoff_matchups: Vec<i64> = (1..=rounds as i64).map(|i| regular + i).collect();
    let last = playoff_matchups.last().copied().unwrap_or(regular);
    let all_matchups: Vec<i64> = (1..=last).collect();

    let projected = |tid: i64, matchup: i64| -> f64 {
        engine::pyfloat::sum(
            matchup_weeks(&req.periods, matchup).iter().map(|w| week_points[&tid].get(w).copied().unwrap_or(0.0)),
        )
    };
    // the per-week averages: whole weeks still to come, the calendar's gaps left out
    let per_week = |matchups: &[i64]| -> Option<Vec<(i64, f64)>> {
        let cal: Vec<i64> = matchups
            .iter()
            .flat_map(|&m| matchup_weeks(&req.periods, m))
            .filter(|w| by_number.get(w).is_some_and(|wk| wk.start > today) && !incomplete.contains(w))
            .collect();
        if cal.is_empty() {
            return None;
        }
        Some(
            team_ids
                .iter()
                .map(|&t| {
                    let total =
                        engine::pyfloat::sum(cal.iter().map(|w| week_points[&t].get(w).copied().unwrap_or(0.0)));
                    (t, total / cal.len() as f64)
                })
                .collect(),
        )
    };
    let regular_list: Vec<i64> = all_matchups.iter().copied().filter(|&m| current <= m && m <= regular).collect();
    let regular_avg = per_week(&regular_list);
    let playoff_avg = per_week(&playoff_matchups);
    let typical = match (&regular_avg, &playoff_avg) {
        (Some(r), _) => median(&r.iter().map(|x| x.1).collect::<Vec<_>>()),
        (None, Some(p)) => median(&p.iter().map(|x| x.1).collect::<Vec<_>>()),
        _ => 0.0,
    };

    // the schedule as played and to come
    let mut pairings: HashMap<(i64, i64), &Pairing> = HashMap::new();
    for p in &req.schedule {
        pairings.insert((p.matchup, p.home), p);
        if let Some(a) = p.away {
            pairings.insert((p.matchup, a), p);
        }
    }
    let mut base: HashMap<(i64, i64), f64> = HashMap::new();
    let mut mean: HashMap<(i64, i64), f64> = HashMap::new();
    for &tid in &team_ids {
        for &m in &all_matchups {
            if m < current {
                continue;
            }
            mean.insert((tid, m), projected(tid, m));
            if m == current {
                let score = pairings.get(&(m, tid)).and_then(|p| score_of(p, tid)).unwrap_or(0.0);
                base.insert((tid, m), score);
            }
        }
    }
    let games: Vec<(i64, i64, i64)> = req
        .schedule
        .iter()
        .filter_map(|p| p.away.map(|a| (p.matchup, p.home, a)))
        // every game left between two league teams; one ESPN hasn't given a record starts from 0-0
        // in the runs, as `simulate` plays it
        .filter(|&(m, _, _)| current <= m && m <= regular)
        .collect();
    let in_playoffs = current > regular;
    let odds = (!in_playoffs && !team_ids.is_empty()).then(|| {
        let records: HashMap<i64, Record> = standings
            .iter()
            .map(|(&t, s)| (t, Record { wins: s.wins as f64 + s.ties as f64 / 2.0, points_for: s.points_for }))
            .collect();
        simulate(
            &Season {
                team_ids: &team_ids,
                records: &records,
                games: &games,
                base: &base,
                mean: &mean,
                playoff_matchups: &playoff_matchups,
                playoff_teams: req.playoff_teams,
                typical_week: typical,
                reseed: req.reseed,
            },
            req.runs,
            req.seed,
        )
    });

    // one row per matchup: the league's scores (final) or projections (to come)
    let mut matchups = Vec::new();
    for &m in &all_matchups {
        let cal = matchup_weeks(&req.periods, m);
        let dated: Vec<&Week> = cal.iter().filter_map(|w| by_number.get(w).copied()).collect();
        let status = if m < current {
            "final"
        } else if m == current {
            "current"
        } else {
            "upcoming"
        };
        let mut values: Vec<(i64, f64)> = Vec::new();
        for &tid in &team_ids {
            if status == "final" {
                if let Some(score) = pairings.get(&(m, tid)).and_then(|p| score_of(p, tid)) {
                    values.push((tid, score));
                }
            } else {
                let v = base.get(&(tid, m)).copied().unwrap_or(0.0) + mean.get(&(tid, m)).copied().unwrap_or(0.0);
                values.push((tid, v));
            }
        }
        let mut row = Map::new();
        row.insert("matchup".into(), json!(m));
        row.insert("weeks".into(), json!(cal));
        row.insert("start".into(), dated.first().map_or(Value::Null, |w| json!(w.start.to_string())));
        row.insert("end".into(), dated.last().map_or(Value::Null, |w| json!(w.end().to_string())));
        row.insert("status".into(), json!(status));
        row.insert("playoffs".into(), json!(m > regular));
        row.insert("schedule_incomplete".into(), json!(cal.iter().any(|w| incomplete.contains(w))));
        row.extend(benchmark(&values, mine, line_rank));
        if let Some(p) = mine.and_then(|me| pairings.get(&(m, me)).map(|p| (me, *p))).filter(|(_, p)| p.away.is_some())
        {
            let (me, p) = p;
            let opp = if p.home == me { p.away.expect("checked") } else { p.home };
            row.insert("opponent".into(), names.get(&opp).map_or(Value::Null, |n| json!(n)));
            row.insert("opponent_league_team_id".into(), json!(opp));
            if status == "final" {
                row.insert("opponent_score".into(), opt(score_of(p, opp)));
                if let Some(w) = &p.winner {
                    let result = if w == "tie" {
                        "T"
                    } else if (w == "home") == (p.home == me) {
                        "W"
                    } else {
                        "L"
                    };
                    row.insert("result".into(), json!(result));
                }
            } else {
                row.insert("opponent_score".into(), opt(values.iter().find(|(t, _)| *t == opp).map(|x| x.1)));
                let chance = odds::win_chance(
                    base.get(&(me, m)).copied().unwrap_or(0.0),
                    mean.get(&(me, m)).copied().unwrap_or(0.0),
                    base.get(&(opp, m)).copied().unwrap_or(0.0),
                    mean.get(&(opp, m)).copied().unwrap_or(0.0),
                    typical,
                );
                row.insert("win_chance".into(), json!(round(chance, 3)));
            }
        }
        matchups.push(Value::Object(row));
    }

    let reg_rank = regular_avg.as_ref().map(|v| ranks(v)).unwrap_or_default();
    let po_rank = playoff_avg.as_ref().map(|v| ranks(v)).unwrap_or_default();
    let avg_of = |avg: &Option<Vec<(i64, f64)>>, t: i64| -> Value {
        avg.as_ref().and_then(|v| v.iter().find(|x| x.0 == t)).map_or(Value::Null, |x| json!(r1(x.1)))
    };
    let mut teams: Vec<(i64, i64, Value)> = Vec::new();
    for &tid in &team_ids {
        let st = standings.get(&tid);
        let roster = moved
            .and_then(|m| m.rosters.get(&tid))
            .or_else(|| priced.rosters.iter().find(|r| r.league_team_id == tid))
            .expect("every team has a roster");
        let row = json!({
            "league_team_id": tid,
            "team_name": names[&tid],
            "mine": Some(tid) == mine,
            "standing": st.map(|s| s.rank),
            "wins": st.map_or(0, |s| s.wins),
            "losses": st.map_or(0, |s| s.losses),
            "ties": st.map_or(0, |s| s.ties),
            "points_for": st.map(|s| r1(s.points_for)),
            "points_against": st.map(|s| r1(s.points_against)),
            "regular_season_week": avg_of(&regular_avg, tid),
            "regular_season_rank": reg_rank.get(&tid),
            "playoff_week": avg_of(&playoff_avg, tid),
            "playoff_rank": po_rank.get(&tid),
            "projected_wins": odds.as_ref().map(|o| r1(o.wins[&tid])),
            "playoff_odds": odds.as_ref().map(|o| round(o.playoffs[&tid], 3)),
            "title_odds": odds.as_ref().map(|o| round(o.title[&tid], 3)),
            "seed_odds": odds.as_ref().map_or_else(Vec::new, |o| o.seeds[&tid].iter().map(|x| round(*x, 3)).collect()),
            "players_projected": roster.players.iter().filter(|p| p.projected).count(),
            "players_unprojected": roster.players.iter().filter(|p| !p.projected).map(|p| p.name.clone()).collect::<Vec<_>>(),
        });
        teams.push((st.map_or(99, |s| s.rank), tid, row));
    }
    teams.sort_by_key(|(standing, tid, _)| (*standing, *tid));

    let all_weeks: BTreeSet<i64> = all_matchups.iter().flat_map(|&m| matchup_weeks(&req.periods, m)).collect();
    let empty: Vec<(i64, f64)> = Vec::new();
    json!({
        "current_matchup": current,
        "regular_season_matchups": regular,
        "playoff_matchups": playoff_matchups,
        "playoff_weeks": playoff_matchups.iter().flat_map(|&m| matchup_weeks(&req.periods, m)).collect::<Vec<_>>(),
        "incomplete_weeks": incomplete.iter().filter(|w| all_weeks.contains(w)).collect::<Vec<_>>(),
        "typical_week": r1(typical),
        "simulations": odds.as_ref().map_or(0, |o| o.runs),
        "in_playoffs": in_playoffs,
        "benchmarks": {
            "regular_season": benchmark(regular_avg.as_ref().unwrap_or(&empty), mine, line_rank),
            "playoffs": benchmark(playoff_avg.as_ref().unwrap_or(&empty), mine, line_rank),
        },
        "teams": teams.into_iter().map(|t| t.2).collect::<Vec<_>>(),
        "matchups": matchups,
    })
}
