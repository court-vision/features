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
use schemars::JsonSchema;
use serde::Serialize;

use crate::odds::{self, playoff_rounds, simulate, Record, Season};
use crate::price::{Player, Priced, Roster, Week};
use crate::request::{LeagueRequest, Pairing, Standing};
use crate::seat::{active_slots, day_value};
use crate::{r1, round};

/// A league projected: every roster's weeks ahead, the benchmarks, the matchups and the odds.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct LeagueProjection {
    pub current_matchup: i64,
    pub regular_season_matchups: i64,
    pub playoff_matchups: Vec<i64>,
    /// The calendar weeks the playoffs are played over.
    pub playoff_weeks: Vec<i64>,
    /// Weeks with games the NBA hasn't set yet.
    pub incomplete_weeks: Vec<i64>,
    /// The median roster's points in a whole week.
    pub typical_week: f64,
    /// The seasons played out for the odds; 0 once the playoffs are on.
    pub simulations: usize,
    pub in_playoffs: bool,
    pub benchmarks: Benchmarks,
    /// Best place in the standings first.
    pub teams: Vec<TeamProjection>,
    pub matchups: Vec<MatchupProjection>,
}

/// An average week still to come, across the league.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Benchmarks {
    pub regular_season: Benchmark,
    pub playoffs: Benchmark,
}

/// One measure across the league, and where your team stands in it. Null where there is nothing to
/// measure.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct Benchmark {
    pub you: Option<f64>,
    /// 1 is best.
    pub rank: Option<usize>,
    pub median: Option<f64>,
    /// The 25th percentile.
    pub low: Option<f64>,
    /// The 75th percentile.
    pub high: Option<f64>,
    /// The playoff line: the last playoff place's value.
    pub line: Option<f64>,
    pub best: Option<f64>,
    pub worst: Option<f64>,
    pub average: Option<f64>,
    /// The teams measured.
    pub teams: usize,
}

/// A roster's weeks ahead and its odds. The odds are null once the playoffs are on.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct TeamProjection {
    pub league_team_id: i64,
    pub team_name: String,
    pub mine: bool,
    /// Its place in the league's standings.
    pub standing: Option<i64>,
    pub wins: i64,
    pub losses: i64,
    pub ties: i64,
    pub points_for: Option<f64>,
    pub points_against: Option<f64>,
    /// Its average whole week still to come in the regular season.
    pub regular_season_week: Option<f64>,
    pub regular_season_rank: Option<usize>,
    /// Its average week in the playoffs.
    pub playoff_week: Option<f64>,
    pub playoff_rank: Option<usize>,
    pub projected_wins: Option<f64>,
    pub playoff_odds: Option<f64>,
    pub title_odds: Option<f64>,
    /// Its chance of each playoff seed, the first seed first.
    pub seed_odds: Vec<f64>,
    pub players_projected: usize,
    /// The names of the players the engine carries no projection for.
    pub players_unprojected: Vec<String>,
}

/// Where a matchup stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum MatchupStatus {
    Final,
    Current,
    Upcoming,
}

/// How a finished matchup went for your team.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub enum MatchupResult {
    W,
    L,
    T,
}

/// One matchup of the season: the league's scores once it is final, its projections until then.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MatchupProjection {
    pub matchup: i64,
    /// The calendar weeks it is played over.
    pub weeks: Vec<i64>,
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
    pub status: MatchupStatus,
    pub playoffs: bool,
    /// Whether one of its weeks has games the NBA hasn't set yet.
    pub schedule_incomplete: bool,
    #[serde(flatten)]
    pub benchmark: Benchmark,
    /// Your opponent's name; null when it isn't known yet.
    pub opponent: Option<String>,
    pub opponent_league_team_id: Option<i64>,
    pub opponent_score: Option<f64>,
    /// Null until it is final.
    pub result: Option<MatchupResult>,
    /// Your chance to win; null once it is final.
    pub win_chance: Option<f64>,
    /// What every roster has or is heading for, in the rosters' order: what the benchmark is of.
    pub scores: Vec<TeamScore>,
}

/// A roster's points in one matchup.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct TeamScore {
    pub league_team_id: i64,
    /// Its score once it is final; before that, what it has and what the rest is expected to add.
    pub score: f64,
    /// What of that it has already.
    pub so_far: f64,
}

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

/// One measure across the league: the median, the playoff line (the `line_rank`-th best), the best
/// and worst, the middle half, and where `mine` stands (rank 1 = best).
pub fn benchmark(values: &[(i64, f64)], mine: Option<i64>, line_rank: usize) -> Benchmark {
    if values.is_empty() {
        return Benchmark::default();
    }
    let mut ordered: Vec<f64> = values.iter().map(|(_, v)| *v).collect();
    ordered.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    let you = mine.and_then(|t| values.iter().find(|(id, _)| *id == t).map(|(_, v)| *v));
    let line = (line_rank > 0 && line_rank <= ordered.len()).then(|| ordered[line_rank - 1]);
    Benchmark {
        you: you.map(r1),
        rank: you.map(|y| 1 + ordered.iter().filter(|&&v| v > y).count()),
        median: Some(r1(median(&ordered))),
        low: Some(r1(percentile(&ordered, 25.0))),
        high: Some(r1(percentile(&ordered, 75.0))),
        line: line.map(r1),
        best: Some(r1(ordered[0])),
        worst: Some(r1(ordered[ordered.len() - 1])),
        average: Some(r1(engine::pyfloat::sum(ordered.iter().copied()) / ordered.len() as f64)),
        teams: ordered.len(),
    }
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
pub fn project(req: &LeagueRequest, priced: &Priced, moved: Option<&Moved>) -> LeagueProjection {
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
    let typical = match (&regular_avg, &playoff_avg) {
        (Some(r), _) => median(&r.iter().map(|x| x.1).collect::<Vec<_>>()),
        (None, Some(p)) => median(&p.iter().map(|x| x.1).collect::<Vec<_>>()),
        // The season's last matchup has no whole week after it, so its own weeks are the typical ones
        (None, None) => {
            let weeks = matchup_weeks(&req.periods, current).len().max(1) as f64;
            let total = |t: &i64| base.get(&(*t, current)).unwrap_or(&0.0) + mean.get(&(*t, current)).unwrap_or(&0.0);
            median(&team_ids.iter().map(|t| total(t) / weeks).collect::<Vec<_>>())
        }
    };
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
                noise: req.sport.noise(),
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
            MatchupStatus::Final
        } else if m == current {
            MatchupStatus::Current
        } else {
            MatchupStatus::Upcoming
        };
        let mut values: Vec<(i64, f64)> = Vec::new();
        for &tid in &team_ids {
            if status == MatchupStatus::Final {
                if let Some(score) = pairings.get(&(m, tid)).and_then(|p| score_of(p, tid)) {
                    values.push((tid, score));
                }
            } else {
                let v = base.get(&(tid, m)).copied().unwrap_or(0.0) + mean.get(&(tid, m)).copied().unwrap_or(0.0);
                values.push((tid, v));
            }
        }
        let mut row = MatchupProjection {
            matchup: m,
            start: dated.first().map(|w| w.start),
            end: dated.last().map(|w| w.end()),
            status,
            playoffs: m > regular,
            schedule_incomplete: cal.iter().any(|w| incomplete.contains(w)),
            weeks: cal,
            benchmark: benchmark(&values, mine, line_rank),
            opponent: None,
            opponent_league_team_id: None,
            opponent_score: None,
            result: None,
            win_chance: None,
            scores: values
                .iter()
                .map(|&(tid, v)| TeamScore {
                    league_team_id: tid,
                    score: r1(v),
                    so_far: match status {
                        MatchupStatus::Final => r1(v),
                        _ => base.get(&(tid, m)).copied().map_or(0.0, r1),
                    },
                })
                .collect(),
        };
        if let Some(p) = mine.and_then(|me| pairings.get(&(m, me)).map(|p| (me, *p))).filter(|(_, p)| p.away.is_some())
        {
            let (me, p) = p;
            let opp = if p.home == me { p.away.expect("checked") } else { p.home };
            row.opponent = names.get(&opp).map(|n| n.to_string());
            row.opponent_league_team_id = Some(opp);
            if status == MatchupStatus::Final {
                row.opponent_score = score_of(p, opp).map(r1);
                row.result = p.winner.as_ref().map(|w| {
                    if w == "tie" {
                        MatchupResult::T
                    } else if (w == "home") == (p.home == me) {
                        MatchupResult::W
                    } else {
                        MatchupResult::L
                    }
                });
            } else {
                row.opponent_score = values.iter().find(|(t, _)| *t == opp).map(|x| r1(x.1));
                let chance = odds::win_chance(
                    base.get(&(me, m)).copied().unwrap_or(0.0),
                    mean.get(&(me, m)).copied().unwrap_or(0.0),
                    base.get(&(opp, m)).copied().unwrap_or(0.0),
                    mean.get(&(opp, m)).copied().unwrap_or(0.0),
                    typical,
                    req.sport.noise(),
                );
                row.win_chance = Some(round(chance, 3));
            }
        }
        matchups.push(row);
    }

    let reg_rank = regular_avg.as_ref().map(|v| ranks(v)).unwrap_or_default();
    let po_rank = playoff_avg.as_ref().map(|v| ranks(v)).unwrap_or_default();
    let avg_of = |avg: &Option<Vec<(i64, f64)>>, t: i64| -> Option<f64> {
        avg.as_ref().and_then(|v| v.iter().find(|x| x.0 == t)).map(|x| r1(x.1))
    };
    let mut teams: Vec<(i64, TeamProjection)> = Vec::new();
    for &tid in &team_ids {
        let st = standings.get(&tid);
        let roster = moved
            .and_then(|m| m.rosters.get(&tid))
            .or_else(|| priced.rosters.iter().find(|r| r.league_team_id == tid))
            .expect("every team has a roster");
        let row = TeamProjection {
            league_team_id: tid,
            team_name: names[&tid].to_string(),
            mine: Some(tid) == mine,
            standing: st.map(|s| s.rank),
            wins: st.map_or(0, |s| s.wins),
            losses: st.map_or(0, |s| s.losses),
            ties: st.map_or(0, |s| s.ties),
            points_for: st.map(|s| r1(s.points_for)),
            points_against: st.map(|s| r1(s.points_against)),
            regular_season_week: avg_of(&regular_avg, tid),
            regular_season_rank: reg_rank.get(&tid).copied(),
            playoff_week: avg_of(&playoff_avg, tid),
            playoff_rank: po_rank.get(&tid).copied(),
            projected_wins: odds.as_ref().map(|o| r1(o.wins[&tid])),
            playoff_odds: odds.as_ref().map(|o| round(o.playoffs[&tid], 3)),
            title_odds: odds.as_ref().map(|o| round(o.title[&tid], 3)),
            seed_odds: odds.as_ref().map_or_else(Vec::new, |o| o.seeds[&tid].iter().map(|x| round(*x, 3)).collect()),
            players_projected: roster.players.iter().filter(|p| p.projected).count(),
            players_unprojected: roster.players.iter().filter(|p| !p.projected).map(|p| p.name.clone()).collect(),
        };
        teams.push((st.map_or(99, |s| s.rank), row));
    }
    teams.sort_by_key(|(standing, row)| (*standing, row.league_team_id));

    let all_weeks: BTreeSet<i64> = all_matchups.iter().flat_map(|&m| matchup_weeks(&req.periods, m)).collect();
    let empty: Vec<(i64, f64)> = Vec::new();
    LeagueProjection {
        current_matchup: current,
        regular_season_matchups: regular,
        playoff_weeks: playoff_matchups.iter().flat_map(|&m| matchup_weeks(&req.periods, m)).collect(),
        playoff_matchups,
        incomplete_weeks: incomplete.into_iter().filter(|w| all_weeks.contains(w)).collect(),
        typical_week: r1(typical),
        simulations: odds.as_ref().map_or(0, |o| o.runs),
        in_playoffs,
        benchmarks: Benchmarks {
            regular_season: benchmark(regular_avg.as_ref().unwrap_or(&empty), mine, line_rank),
            playoffs: benchmark(playoff_avg.as_ref().unwrap_or(&empty), mine, line_rank),
        },
        teams: teams.into_iter().map(|t| t.1).collect(),
        matchups,
    }
}
