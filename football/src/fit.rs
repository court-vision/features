//! The fit: the past seasons walked week by week, what was known before each game beside what came of it, and
//! the lines through them. Only `src/bin/fit.rs` runs it.
//!
//! ESPN's part of each stat, and the backtest, are found on seasons the fit hadn't seen: each season is
//! projected by a fit on the ones before it alone, as it would have been at the time.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::json;
use sport::linear::Linear;

use crate::before::{starters_work, Before};
use crate::chance::{missed_row, part, practiced, Standing, AHEAD, MISSED, STARTS_AGAIN};
use crate::coefficients::{Chances, Coefficients, Defending, Kicking, Role, Yield, RANKS};
use crate::facts::{Facts, Player, WeekReport, FINAL};
use crate::history::{
    team_lines, weeks, History, Seen, Side, TeamLine, T, TEAM_ATT, TEAM_POINTS, TEAM_RUSH, TEAM_TARGETS,
};
use crate::model::{
    chances, defense, defense_facts, gets, kicker, kicker_facts, made_of, offense, share_facts, team_facts, with_espn,
    Day, Matchup, Vacated, DEFENDS, KICKS, TEAM_DAY,
};
use crate::stats::*;
use crate::worth::LONG_GAMES;

/// The first season fitted on: the ones before it only fill the history.
pub const FROM: i16 = 2013;
/// ESPN's weekly projections begin here.
const ESPN_FROM: i16 = 2019;
/// The league dropped "Probable" here, which changed what the other words mean.
const WORDS_FROM: i16 = 2016;

/// How hard the lines are held, in rows.
const HOLD_IMPLIED: f64 = 1.0;
const HOLD_TEAM: f64 = 50.0;
const HOLD_SHARE: f64 = 30.0;
const HOLD_YIELD: f64 = 30.0;
const HOLD_SIMPLE: f64 = 200.0;

struct TeamRow {
    season: i16,
    side: Side,
    home: bool,
    indoors: bool,
    line: Option<(f64, f64)>,
    did: TeamLine,
    /// What its defense did.
    defense: Option<Line>,
}

struct PlayerRow {
    season: i16,
    week: i16,
    team: usize,
    before: Before,
    gone: Vacated,
    did: Line,
    espn: Option<Line>,
    /// His team's games from this one to the season's end: the week of each, and whether he played it.
    games: Vec<(i16, bool)>,
}

struct ChanceRow {
    season: i16,
    standing: Standing,
    position: Position,
    missed: usize,
    part: usize,
    regular: bool,
    starter: bool,
    practice: usize,
    /// Whether he played this game of his team's and each after it, as far as the season goes.
    played: Vec<bool>,
}

pub struct Rows {
    teams: Vec<TeamRow>,
    players: Vec<PlayerRow>,
    chances: Vec<ChanceRow>,
    last: i16,
}

impl Rows {
    pub fn walk(facts: &Facts) -> Rows {
        let people: HashMap<i64, &Player> = facts.players.iter().map(|p| (p.id, p)).collect();
        let mut out = Rows { teams: vec![], players: vec![], chances: vec![], last: 0 };
        let mut history = History::default();
        let weeks = weeks(facts);
        // the weeks each team played, and who played in each
        let mut calendar: HashMap<(i16, &str), Vec<i16>> = HashMap::new();
        let mut took_part: HashSet<(i16, i16, i64)> = HashSet::new();
        // who was on whose practice squad in the team's last game
        let mut squads: HashMap<i64, (i16, &str)> = HashMap::new();
        for ((season, week), facts) in &weeks {
            for game in facts.games.iter().filter(|g| g.status == FINAL) {
                for team in [&game.home_team, &game.away_team] {
                    calendar.entry((*season, team)).or_default().push(*week);
                }
            }
            took_part.extend(facts.did.iter().map(|d| (*season, *week, d.player_id)));
        }
        for ((season, week), facts) in &weeks {
            let (season, week) = (*season, *week);
            let lines = team_lines(facts);
            let defenses: HashMap<&str, Line> = facts
                .did
                .iter()
                .filter(|d| d.position == Position::Dst.name())
                .map(|d| (d.team.as_str(), d.line.0))
                .collect();
            let mut team_at: HashMap<&str, usize> = HashMap::new();
            for game in facts.games.iter().filter(|g| g.status == FINAL && season >= FROM) {
                out.last = season;
                for (team, other, sign) in
                    [(&game.home_team, &game.away_team, 1.0), (&game.away_team, &game.home_team, -1.0)]
                {
                    let Some(did) = lines.get(team.as_str()) else { continue };
                    team_at.insert(team, out.teams.len());
                    out.teams.push(TeamRow {
                        season,
                        side: history.side(team, other, season),
                        home: sign > 0.0,
                        indoors: game.indoors(),
                        line: game.spread.zip(game.total).map(|(spread, total)| (sign * spread, total)),
                        did: *did,
                        defense: defenses.get(team.as_str()).copied(),
                    });
                }
            }
            let mut gone: HashMap<&str, Vacated> = HashMap::new();
            let mut reports = HashMap::new();
            let starting = starters(&facts.reports);
            let before = |id: i64, position: Position, team: &str, report: Option<&WeekReport>| {
                let mut before =
                    Before::of(&history, (id, position), people.get(&id).copied(), (season, team), report, None);
                before.said.starter = starting.contains(&id);
                before
            };
            for report in facts.reports.iter().filter(|_| season >= FROM) {
                reports.insert(report.player_id, *report);
                let Some(position) = Position::of(&report.position) else { continue };
                if !team_at.contains_key(report.team.as_str()) || position == Position::Dst {
                    continue;
                }
                let before = before(report.player_id, position, &report.team, Some(report));
                let inactive = report.roster_status.as_deref() == Some("INA");
                if inactive
                    || matches!(before.standing, Standing::Doubtful | Standing::Out | Standing::Aside | Standing::Squad)
                {
                    let sum = gone.entry(&report.team).or_default();
                    *sum = sum.plus(&before.leaving(1.0));
                }
                if season >= WORDS_FROM && report.roster_status.is_some() {
                    let calendar = &calendar[&(season, report.team.as_str())];
                    let usually = before.seen.fast.snaps / before.seen.fast.games.max(1e-9);
                    // The week's rosters are as of its games, when whoever was called up is off the squad. Who was on
                    // it a game ago is what is known before.
                    let squad = |s: Standing| matches!(s, Standing::Squad | Standing::CalledUp);
                    let was = squads.get(&report.player_id) == Some(&(season, report.team.as_str()));
                    let called = if report.projected().is_some() { Standing::CalledUp } else { Standing::Squad };
                    let now = Some(before.standing).filter(|s| !squad(*s));
                    out.chances.extend(now.into_iter().chain(was.then_some(called)).map(|standing| {
                        ChanceRow {
                            season,
                            standing,
                            position,
                            missed: before.seen.missed,
                            part: part(&before.seen, before.said.rank),
                            regular: before.said.rank == 1 || usually > 0.3,
                            starter: before.said.starter,
                            practice: practiced(report.practice.as_deref()),
                            played: calendar
                                .iter()
                                .filter(|w| **w >= week)
                                .take(AHEAD + 1)
                                .map(|w| took_part.contains(&(season, *w, report.player_id)))
                                .collect(),
                        }
                    }));
                }
                if report.roster_status.as_deref() == Some("DEV") {
                    squads.insert(report.player_id, (season, &report.team));
                } else {
                    squads.remove(&report.player_id);
                }
            }
            for did in &facts.did {
                let Some(&team) = team_at.get(did.team.as_str()) else { continue };
                let Some(position) = Position::of(&did.position).filter(|p| *p != Position::Dst) else { continue };
                let report = reports.get(&did.player_id).copied();
                out.players.push(PlayerRow {
                    season,
                    week,
                    team,
                    before: before(did.player_id, position, &did.team, report),
                    gone: gone.get(did.team.as_str()).copied().unwrap_or_default(),
                    did: did.line.0,
                    espn: report.and_then(WeekReport::projected).copied(),
                    games: calendar[&(season, did.team.as_str())]
                        .iter()
                        .filter(|w| **w >= week)
                        .map(|w| (*w, took_part.contains(&(season, *w, did.player_id))))
                        .collect(),
                });
            }
            history.take(season, week, facts);
        }
        out
    }
}

/// Who starts a week's games at the positions that have one man each: the one ESPN projects to, else the one named.
fn starters(reports: &[&WeekReport]) -> HashSet<i64> {
    let mut best: HashMap<(&str, &str), (f64, i64)> = HashMap::new();
    for r in reports {
        let Some(position @ (Position::Qb | Position::K)) = Position::of(&r.position) else { continue };
        let named = if r.starter == Some(true) { 0.5 } else { 0.0 }; // less than any projection
        let work = r.projected().map_or(0.0, |line| starters_work(position, line)).max(named);
        let to = best.entry((&r.team, &r.position)).or_insert((0.0, 0));
        if work > to.0 {
            *to = (work, r.player_id);
        }
    }
    best.into_values().filter(|(work, _)| *work > 0.0).map(|(_, id)| id).collect()
}

/// The past up to and with `through`, fitted; ESPN is given no part yet.
fn fit_through(rows: &Rows, through: i16) -> Coefficients {
    let teams: Vec<&TeamRow> = rows.teams.iter().filter(|t| t.season <= through).collect();
    let mut c = Coefficients {
        seasons: [FROM, through],
        implied: Linear::fit(
            &teams
                .iter()
                .filter_map(|t| {
                    let (spread, total) = t.line?;
                    let x = vec![t.side.offense[TEAM_POINTS], t.side.allowed[TEAM_POINTS], f64::from(t.home)];
                    Some((x, (total + spread) / 2.0))
                })
                .collect::<Vec<_>>(),
            HOLD_IMPLIED,
        ),
        team: vec![None; T],
        ..Coefficients::default()
    };
    let games: Vec<Matchup> = rows.teams.iter().map(|t| Matchup::of(t.home, t.indoors, t.line, &t.side, &c)).collect();
    let past = || rows.teams.iter().zip(&games).filter(|(t, _)| t.season <= through);
    for at in TEAM_DAY {
        let fitted: Vec<_> = past().map(|(t, game)| (team_facts(at, &t.side, game), t.did[at])).collect();
        c.team[at] = Some(Linear::fit(&fitted, HOLD_TEAM));
    }
    let days: Vec<Day> = rows.teams.iter().zip(&games).map(|(t, game)| Day::of(&t.side, game, &c)).collect();
    for position in Position::OFFENSE {
        let his: Vec<&PlayerRow> =
            rows.players.iter().filter(|p| p.season <= through && p.before.seen.position == position).collect();
        let role = role(position, &his, &rows.teams, &days);
        c.roles.insert(position.name().into(), role);
    }
    c.kicking = kicking(rows, &games, through);
    c.defending = defending(rows, &games, through);
    c
}

fn of_the_team(did: &TeamLine, of: usize) -> f64 {
    did[[TEAM_ATT, TEAM_RUSH, TEAM_TARGETS][of]]
}

fn role(position: Position, his: &[&PlayerRow], teams: &[TeamRow], days: &[Day]) -> Role {
    let mut role = Role::default();
    let stat = |of: usize| [PASS_ATT, RUSH_ATT, TARGETS][of];
    for &of in gets(position) {
        let share = |p: &PlayerRow| p.did[stat(of)] / of_the_team(&teams[p.team].did, of).max(1.0);
        let mut sums = [(0.0, 0.0); RANKS];
        for p in his {
            let at = &mut sums[p.before.said.rank.clamp(1, RANKS) - 1];
            *at = (at.0 + share(p), at.1 + 1.0);
        }
        role.usual[of] = sums.map(|(sum, n)| sum / f64::max(n, 1.0));
        let fitted: Vec<_> = his
            .iter()
            .map(|p| (share_facts(&p.before.seen, &p.before.said, &p.gone, of, &role.usual[of]), share(p)))
            .collect();
        role.shares[of] = Some(Linear::fit(&fitted, HOLD_SHARE));
    }
    let his_chances: Vec<[f64; 3]> =
        his.iter().map(|p| chances(&p.before.seen, &p.before.said, &p.gone, &days[p.team], &role)).collect();
    for comes in made_of(position) {
        let (sum, n) = his.iter().fold((0.0, 0.0), |(s, n), p| (s + p.did[comes.stat], n + comes.chances(&p.did)));
        let rate = sum / f64::max(n, 1.0);
        let fitted: Vec<_> = his
            .iter()
            .zip(&his_chances)
            .map(|(p, got)| (comes.yields(got, &p.before.seen.rates, &days[p.team], rate), p.did[comes.stat]))
            .collect();
        let line = Linear::fit(&fitted, HOLD_YIELD);
        role.yields.insert(KEYS[comes.stat].into(), Yield { rate, line, espn: 0.0 });
    }
    role
}

fn kicking(rows: &Rows, games: &[Matchup], through: i16) -> Kicking {
    let his = || rows.players.iter().filter(|p| p.season <= through && p.before.seen.position == Position::K);
    let n = his().count().max(1) as f64;
    let mut out = Kicking::default();
    for stat in KICKS {
        let usual = his().map(|p| p.did[stat]).sum::<f64>() / n;
        let fitted: Vec<_> = his()
            .map(|p| (kicker_facts(stat, &p.before.seen, &rows.teams[p.team].side, &games[p.team], usual), p.did[stat]))
            .collect();
        out.usual.insert(KEYS[stat].into(), usual);
        out.lines.insert(KEYS[stat].into(), Linear::fit(&fitted, HOLD_SIMPLE));
    }
    out
}

fn defending(rows: &Rows, games: &[Matchup], through: i16) -> Defending {
    let past = || {
        rows.teams
            .iter()
            .zip(games)
            .filter(|(t, _)| t.season <= through)
            .filter_map(|(t, game)| Some((t, game, t.defense?)))
    };
    let mut out = Defending::default();
    let mut off = |stat: usize| {
        let fitted: Vec<_> = past().map(|(t, game, did)| (defense_facts(stat, &t.side, game), did[stat])).collect();
        let line = Linear::fit(&fitted, HOLD_SIMPLE);
        let squares: f64 = fitted.iter().map(|(x, y)| (y - line.of(x)).powi(2)).sum();
        out.lines.insert(KEYS[stat].into(), line);
        (squares / fitted.len().max(1) as f64).sqrt()
    };
    let [points, yards] = {
        for stat in DEFENDS.into_iter().filter(|s| ![PTS_ALLOWED, YDS_ALLOWED].contains(s)) {
            off(stat);
        }
        [off(PTS_ALLOWED), off(YDS_ALLOWED)]
    };
    (out.points_off, out.yards_off) = (points, yards);
    out
}

/// A player's game as it was projected before it, and what came of it.
#[derive(Clone)]
struct Projected<'a> {
    row: &'a PlayerRow,
    ours: Line,
}

fn projected<'a>(rows: &'a Rows, c: &Coefficients, seasons: impl Fn(i16) -> bool) -> Vec<Projected<'a>> {
    rows.players
        .iter()
        .filter(|p| seasons(p.season))
        .map(|p| {
            let team = &rows.teams[p.team];
            let game = Matchup::of(team.home, team.indoors, team.line, &team.side, c);
            let Before { seen, said, .. } = &p.before;
            let ours = match c.role(seen.position) {
                Some(role) => offense(seen, said, &p.gone, &Day::of(&team.side, &game, c), role),
                None => kicker(seen, &team.side, &game, c),
            };
            Projected { row: p, ours }
        })
        .collect()
}

/// How much of ESPN's word each stat takes: the share of the way from ours to ESPN's that misses by the least.
fn espn_parts(seen: &[Projected], roles: &mut BTreeMap<String, Role>) {
    for (name, role) in roles.iter_mut() {
        for (stat, key) in KEYS.iter().enumerate() {
            let Some(y) = role.yields.get_mut(*key) else { continue };
            let (mut toward, mut apart, mut missed, mut n) = (0.0, 0.0, 0.0, 0.0_f64);
            for p in seen.iter().filter(|p| p.row.before.seen.position.name() == name) {
                let Some(espn) = &p.row.espn else { continue };
                let gap = espn[stat] - p.ours[stat];
                let miss = p.row.did[stat] - p.ours[stat];
                (toward, apart) = (toward + gap * miss, apart + gap * gap);
                (missed, n) = (missed + miss * miss, n + 1.0);
            }
            // Held toward none of it, by as much as ESPN's word on a stat is usually worth (0.3 either way): only a
            // stat that says little, a two-point try, is moved by that.
            let held = missed / n.max(1.0) / (0.3 * 0.3);
            y.espn = if apart > 0.0 { (toward / (apart + held)).clamp(0.0, 1.0) } else { 0.0 };
        }
    }
}

fn chances_of(rows: &Rows, through: i16) -> Chances {
    let past: Vec<&ChanceRow> = rows.chances.iter().filter(|r| r.season <= through && !r.played.is_empty()).collect();
    let share = |of: &dyn Fn(&ChanceRow) -> bool, usual: f64| {
        let (n, played) =
            past.iter().filter(|r| of(r)).fold((0.0, 0.0), |(n, played), r| (n + 1.0, played + f64::from(r.played[0])));
        // twenty of the usual ones beside, so that a handful doesn't speak for itself
        (played + 20.0 * usual) / (n + 20.0)
    };
    let regular = |s: Standing| move |r: &ChanceRow| r.standing == s && r.regular;
    let questionable = share(&regular(Standing::Questionable), 0.7);
    let open =
        |r: &ChanceRow| matches!(r.standing, Standing::Fit | Standing::Back) && Position::OFFENSE.contains(&r.position);
    let field = |r: &ChanceRow| open(r) && r.position != Position::Qb;
    let mut out = Chances {
        questionable: std::array::from_fn(|at| {
            share(&|r| regular(Standing::Questionable)(r) && r.practice == at, questionable)
        }),
        doubtful: share(&regular(Standing::Doubtful), 0.02),
        unsaid: (0..MISSED.len())
            .map(|row| {
                let usual = share(&|r| field(r) && missed_row(r.missed) == row, 0.5);
                std::array::from_fn(|at| share(&|r| field(r) && missed_row(r.missed) == row && r.part == at, usual))
            })
            .collect(),
        starts: share(&|r| open(r) && r.position == Position::Qb && r.starter, 0.98),
        relief: share(&|r| open(r) && r.position == Position::Qb && !r.starter, 0.2),
        ahead: BTreeMap::new(),
    };
    let curve = |of: &dyn Fn(&ChanceRow) -> bool| -> Vec<f64> {
        let share = |k: usize| {
            let his = past.iter().filter(|r| r.played.len() > k && of(r));
            let (n, played) = his.fold((0.0, 0.0), |(n, sum), r| (n + 1.0, sum + f64::from(r.played[k])));
            played / f64::max(n, 1.0)
        };
        (0..=AHEAD).map(share).collect()
    };
    for standing in Standing::ALL {
        // nobody on a practice squad is a regular
        let squad = matches!(standing, Standing::Squad | Standing::CalledUp);
        out.ahead.insert(standing.key().into(), curve(&|r| r.standing == standing && (r.regular || squad)));
    }
    out.ahead.insert(STARTS_AGAIN.into(), curve(&|r| r.standing == Standing::Back && r.starter));
    out
}

/// The chance of each game a league pays extra for, by the yards expected (`worth::reaches`): the likeliest two
/// numbers for each (Newton's steps).
fn long_chances(seen: &[Projected], c: &Coefficients) -> BTreeMap<String, [f64; 2]> {
    let one = |(key, stat, at): (&'static str, usize, f64)| {
        let games: Vec<(f64, f64)> = seen
            .iter()
            .map(|p| (blended(p, c)[stat] / at, f64::from(p.row.did[stat] >= at)))
            .filter(|(expected, _)| *expected > 0.05)
            .map(|(expected, was)| (expected.ln(), was))
            .collect();
        let mut by = [0.0, 3.0];
        for _ in 0..30 {
            let (mut g, mut h) = ([0.0; 2], [[1e-9, 0.0], [0.0, 1e-9]]);
            for (x, was) in &games {
                let chance = 1.0 / (1.0 + (-by[0] - by[1] * x).exp());
                let (miss, weight) = (was - chance, chance * (1.0 - chance));
                for (i, xi) in [1.0, *x].into_iter().enumerate() {
                    g[i] += miss * xi;
                    h[i][0] += weight * xi;
                    h[i][1] += weight * xi * x;
                }
            }
            let det = h[0][0] * h[1][1] - h[0][1] * h[1][0];
            by[0] += (g[0] * h[1][1] - g[1] * h[0][1]) / det;
            by[1] += (g[1] * h[0][0] - g[0] * h[1][0]) / det;
        }
        (key.to_string(), by)
    };
    LONG_GAMES.into_iter().map(one).collect()
}

fn blended(p: &Projected, c: &Coefficients) -> Line {
    match (&p.row.espn, c.role(p.row.before.seen.position)) {
        (Some(espn), Some(role)) => with_espn(p.ours, espn, role),
        _ => p.ours,
    }
}

/// PPR points, the measure ESPN's own projections are judged by.
pub fn ppr(l: &Line) -> f64 {
    0.04 * l[PASS_YDS] + 4.0 * l[PASS_TD] - 2.0 * l[PASS_INT]
        + 0.1 * (l[RUSH_YDS] + l[REC_YDS])
        + 6.0 * (l[RUSH_TD] + l[REC_TD] + l[RET_TD] + l[FUM_TD])
        + l[REC]
        + 2.0 * (l[PASS_2PT] + l[RUSH_2PT] + l[REC_2PT])
        - 2.0 * l[FUM_LOST]
        + 3.0 * l[FG_0_39]
        + 4.0 * l[FG_40_49]
        + 5.0 * l[FG_50]
        + l[PAT]
        - l[FG_MISS]
}

/// How far a set of projections lands from what came of them.
#[derive(Default)]
struct Miss {
    n: f64,
    abs: f64,
    square: f64,
    off: f64,
}

impl Miss {
    fn add(&mut self, expected: f64, got: f64) {
        let miss = got - expected;
        (self.n, self.off) = (self.n + 1.0, self.off + miss);
        (self.abs, self.square) = (self.abs + miss.abs(), self.square + miss * miss);
    }

    fn say(&self) -> serde_json::Value {
        let round = |v: f64| (v * 1000.0).round() / 1000.0;
        let n = self.n.max(1.0);
        json!({"mae": round(self.abs / n), "rmse": round((self.square / n).sqrt()), "off": round(self.off / n)})
    }
}

/// How far a lineup's score lands from its projection, as shares of it: a week's (`sport::Noise::week`), and what of
/// that stays with a roster week after week (`sport::Noise::team`).
///
/// Ten teams share out each season's best players as they are projected at the start of six weeks, the order
/// mixed by their ids, and keep them for the six: one quarterback, five who run and catch, a tight end and a
/// kicker. A defense's own misses are about a kicker's. Each week expects of a player what the league math does,
/// his projection times the chance that he plays. For one who then misses the game his team starts the best that
/// was left at his position.
fn lineups_stray(seen: &[Projected], c: &Coefficients) -> [f64; 2] {
    const TEAMS: usize = 10;
    const WEEKS: i16 = 6;
    const LINEUP: [(Position, usize); 5] =
        [(Position::Qb, 1), (Position::Rb, 2), (Position::Wr, 3), (Position::Te, 1), (Position::K, 1)];
    struct One<'a> {
        id: i64,
        projected: f64,
        did: f64,
        games: &'a [(i16, bool)],
    }
    // each week's players by position, the best projected first
    let mut by_week: BTreeMap<(i16, i16), BTreeMap<&str, Vec<One>>> = BTreeMap::new();
    for p in seen {
        let Seen { player_id: id, position, .. } = p.row.before.seen;
        let (projected, did) = (ppr(&blended(p, c)), ppr(&p.row.did));
        let its = by_week.entry((p.row.season, p.row.week)).or_default().entry(position.name()).or_default();
        its.push(One { id, projected, did, games: &p.row.games });
    }
    for all in by_week.values_mut().flat_map(|week| week.values_mut()) {
        all.sort_by(|a, b| b.projected.total_cmp(&a.projected).then(a.id.cmp(&b.id)));
    }
    // the rosters are shared out among those who played the first week
    let chance = |k: usize| match k {
        0 => 1.0,
        k => c.chances.ahead[Standing::Fit.key()][k.min(AHEAD)],
    };
    let (mut weekly, mut kept) = (Miss::default(), Miss::default());
    for (&(season, first), players) in by_week.iter().filter(|((_, week), _)| (week - 1) % WEEKS == 0) {
        let mut rosters: Vec<Vec<(&str, &One)>> = vec![Vec::new(); TEAMS];
        let mut taken: HashSet<i64> = HashSet::new();
        for (position, each) in LINEUP {
            let mut best: Vec<&One> = players.get(position.name()).into_iter().flatten().take(each * TEAMS).collect();
            taken.extend(best.iter().map(|one| one.id));
            best.sort_by_key(|one| (one.id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32);
            best.into_iter().enumerate().for_each(|(i, one)| rosters[i % TEAMS].push((position.name(), one)));
        }
        for roster in rosters {
            let strays: Vec<f64> = (first..first + WEEKS)
                .filter_map(|week| {
                    let played = by_week.get(&(season, week))?;
                    let (mut expected, mut got) = (0.0, 0.0);
                    for (position, one) in &roster {
                        // a week off is known long before, and counts on neither side
                        let Some(k) = one.games.iter().position(|(w, _)| *w == week) else { continue };
                        let that_week = &played[position];
                        let who = if one.games[k].1 {
                            that_week.iter().find(|p| p.id == one.id)
                        } else {
                            that_week.iter().find(|p| !taken.contains(&p.id))
                        };
                        (expected, got) = (expected + chance(k) * one.projected, got + who.map_or(0.0, |p| p.did));
                    }
                    (expected > 0.0).then(|| got / expected - 1.0)
                })
                .collect();
            strays.first().into_iter().for_each(|s| weekly.add(0.0, *s));
            if strays.len() == WEEKS as usize {
                kept.add(0.0, strays.iter().sum::<f64>() / f64::from(WEEKS));
            }
        }
    }
    let spread = |m: &Miss| m.square / m.n - (m.off / m.n).powi(2);
    let (week, all) = (spread(&weekly), spread(&kept));
    // the average of six weeks strays by a sixth of a week's (its square), and by all of what stays
    let team = (all - week / f64::from(WEEKS)) / (1.0 - 1.0 / f64::from(WEEKS));
    [(week - team).max(0.0).sqrt(), team.max(0.0).sqrt()]
}

/// The fit this build is to carry, and how it did on the seasons from `test` on, none of them seen.
pub fn fit(facts: &Facts, test: i16, version: String) -> Coefficients {
    let rows = Rows::walk(facts);
    eprintln!("{} player games, {} team games, {} reports", rows.players.len(), rows.teams.len(), rows.chances.len());
    let mut unseen: Vec<Projected> = Vec::new();
    let mut backtest: BTreeMap<String, [Miss; 3]> = BTreeMap::new();
    let mut without_espn = Miss::default();
    let mut team_miss = [Miss::default(), Miss::default()];
    for season in ESPN_FROM..=rows.last {
        let mut c = fit_through(&rows, season - 1);
        let now = projected(&rows, &c, |s| s == season);
        if season >= test {
            espn_parts(&unseen, &mut c.roles);
            for p in &now {
                let position = p.row.before.seen.position.name();
                let (ours, both, got) = (ppr(&p.ours), ppr(&blended(p, &c)), ppr(&p.row.did));
                // only where both said something: no word of ESPN's isn't a projection of nothing
                let Some(espn) = p.row.espn.map(|line| ppr(&line)) else {
                    if ours >= 5.0 {
                        without_espn.add(ours, got);
                    }
                    continue;
                };
                // the ones a manager would look at: by either's word
                if ours.max(espn) < 5.0 {
                    continue;
                }
                for name in [position, "all"] {
                    let to = backtest.entry(name.into()).or_default();
                    to[0].add(espn, got);
                    to[1].add(ours, got);
                    to[2].add(both, got);
                }
            }
            for t in rows.teams.iter().filter(|t| t.season == season) {
                let Some(did) = &t.defense else { continue };
                let game = Matchup::of(t.home, t.indoors, t.line, &t.side, &c);
                let line = defense(&t.side, &game, &c);
                team_miss[0].add(line[PTS_ALLOWED], did[PTS_ALLOWED]);
                team_miss[1].add(line[YDS_ALLOWED], did[YDS_ALLOWED]);
            }
        }
        unseen.extend(now);
    }
    let mut c = fit_through(&rows, rows.last);
    c.version = version;
    espn_parts(&unseen, &mut c.roles);
    c.long_games = long_chances(&unseen, &c);
    c.chances = chances_of(&rows, rows.last);
    let by_position: serde_json::Map<String, serde_json::Value> = backtest
        .iter()
        .map(|(name, [espn, ours, both])| {
            let of = json!({"games": espn.n, "espn": espn.say(), "ours": ours.say(), "both": both.say()});
            (name.clone(), of)
        })
        .collect();
    c.backtest = json!({
        "seasons": [test, rows.last],
        "ppr": by_position,
        "without_espn": {"games": without_espn.n, "ours": without_espn.say()},
        "lineup_strays_by": lineups_stray(&unseen, &c),
        "defense": {"pts_allowed": team_miss[0].say(), "yds_allowed": team_miss[1].say()},
    });
    c
}
