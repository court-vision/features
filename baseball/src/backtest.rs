//! How the model does on seasons it hadn't seen: on every Monday of one, everybody's games ahead are built as the
//! service would have (`state::build`) from what was known that morning, and held against what then happened and
//! against ESPN's projection alone. Only `src/bin/fit.rs` runs it.
//!
//! What was known is made up where nobody kept it: ESPN's word is the preseason's, less the share of the season behind it,
//! and one is out who had missed three games and stayed away for as long as an injured list lasts.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{Duration, NaiveDate, TimeZone, Utc};
use serde_json::{json, Value};
use sport::Scoring;

use crate::coefficients::Coefficients;
use crate::facts::files::History;
use crate::facts::{Facts, Game, PlayerGame, Projection, Word, FINAL};
use crate::fit::{coefficients, evidence, GAMES, GONE, SAID};
use crate::history::{Did, Job, Past};
use crate::state::{build, Work};
use crate::stats::{Kind, Line, GS, N};
use crate::worth::Weights;

/// What ESPN's own points leagues pay (cv-core's `DEFAULT_WEIGHTS`).
const PAID: [(&str, f64); 15] = [
    ("tb", 1.0),
    ("r", 1.0),
    ("rbi", 1.0),
    ("bb", 1.0),
    ("so", -1.0),
    ("sb", 1.0),
    ("outs", 1.0),
    ("k", 1.0),
    ("p_h", -1.0),
    ("p_bb", -1.0),
    ("er", -2.0),
    ("w", 2.0),
    ("l", -2.0),
    ("sv", 5.0),
    ("hld", 2.0),
];
/// ESPN names who starts on this many days, today's the first: which ones it named when, nobody kept. Of those it names,
/// all but one in 25 start (`chance::NAMED`), and here all of them do, so the test is run with no names at all too.
const NAMED_DAYS: i64 = 3;
/// A season's builds go this far back, as the service's do.
const SEASONS_BACK: i16 = 2;

/// How far a set of projections lands from what came of them.
#[derive(Clone, Copy, Debug, Default)]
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

    fn say(&self) -> Value {
        let round = |v: f64| (v * 1000.0).round() / 1000.0;
        let n = self.n.max(1.0);
        json!({"mae": round(self.abs / n), "rmse": round((self.square / n).sqrt()), "off": round(self.off / n)})
    }
}

/// One player's weeks from a Monday on, in ESPN's points: what is expected of him, by the model and by ESPN alone, and
/// what he did.
struct Ahead {
    id: i64,
    group: &'static str,
    ours: Vec<f64>,
    espn: Vec<f64>,
    got: Vec<Option<f64>>,
    /// The first day alone.
    today: [f64; 3],
    /// The chance he is in a game on it, the model's and whether he was; for a starter that he starts.
    plays: [f64; 2],
}

/// Weeks a Monday is held against.
const WEEKS: usize = 6;

/// What a line of a kind pays in ESPN's points.
fn points() -> impl Fn(Kind, &Line) -> f64 {
    let scoring = Scoring::points(&PAID.map(|(key, w)| (key.to_string(), w)).into());
    let weights = Kind::ALL.map(|kind| Weights::of(&scoring, kind, ""));
    move |kind, line| weights[kind as usize].value(line)
}

fn group(kind: Kind, work: &Work) -> &'static str {
    let starts: f64 = work.days.iter().map(|(_, by)| by[1]).sum();
    match kind {
        Kind::Hitter => "hitters",
        Kind::Pitcher if starts > 0.05 * work.days.len() as f64 => "starters",
        Kind::Pitcher => "relievers",
    }
}

/// Everything of a season that a Monday's build is made from.
struct Season<'a> {
    history: &'a History,
    past: &'a Past<'a>,
    season: i16,
    projections: &'a [Projection],
    days: HashMap<i64, &'a Game>,
    /// This season's rows and the ones before it, by day.
    rows: Vec<(NaiveDate, &'a PlayerGame)>,
}

impl<'a> Season<'a> {
    fn of(history: &'a History, past: &'a Past<'a>, season: i16) -> Season<'a> {
        let facts = &history.facts;
        let days: HashMap<i64, &Game> = facts.games.iter().map(|g| (g.id, g)).collect();
        let lately = |g: &Game| (season - SEASONS_BACK..=season).contains(&g.season);
        let mut rows: Vec<(NaiveDate, &PlayerGame)> = facts
            .player_games
            .iter()
            .filter_map(|row| days.get(&row.game_id).filter(|g| lately(g)).map(|g| (g.day, row)))
            .collect();
        rows.sort_by_key(|(day, _)| *day);
        Season { history, past, season, projections: &history.preseason[&season], days, rows }
    }

    /// The team he was on: the one of his last game before `day`, or of his first after it. One who didn't play at all
    /// had been expected to by somebody, and is still on his last.
    fn team(&self, id: i64, day: NaiveDate) -> Option<&'a str> {
        let its = Kind::ALL.into_iter().filter_map(|kind| self.past.did.get(&(id, kind))).flatten();
        let mut its: Vec<&Did> = its.filter(|one| one.season <= self.season).collect();
        its.sort_by_key(|one| one.day);
        let first = its.iter().position(|one| one.season == self.season);
        let (earlier, its) = its.split_at(first.unwrap_or(its.len()));
        let before = its.iter().rfind(|one| one.day < day);
        before.or(its.first()).or(earlier.last()).map(|one| one.team)
    }

    /// Whether he was on an injured list on `day`, as far as his games tell.
    fn out(&self, id: i64, day: NaiveDate, team: &str) -> bool {
        let played = &self.past.played[team][&self.season];
        let his = Kind::ALL.map(|kind| -> Vec<NaiveDate> {
            let his = self.past.did.get(&(id, kind)).into_iter().flatten();
            his.filter(|one| one.season == self.season).map(|one| one.day).collect()
        });
        let away = |kind: Kind, last: Option<NaiveDate>, next: Option<NaiveDate>| {
            let since = last.unwrap_or(played[0]);
            let missed = played.iter().filter(|on| last.is_none_or(|last| **on > last) && **on < day).count();
            // a starter misses four games between two of his own
            next.is_none_or(|next| (next - since).num_days() >= GONE[kind as usize])
                && missed >= if kind == Kind::Pitcher { 2 * SAID } else { SAID }
        };
        let seen = his.iter().flatten().any(|on| *on < day);
        // for one who hasn't played this season: his first game, at whatever it is
        let first = his.iter().flatten().filter(|on| **on >= day).min().copied();
        Kind::ALL.into_iter().any(|kind| {
            let his = &his[kind as usize];
            let (last, next) = (his.iter().rfind(|on| **on < day), his.iter().find(|on| **on >= day));
            match last {
                Some(_) => away(kind, last.copied(), next.copied()),
                None => !seen && self.past.did.contains_key(&(id, kind)) && away(kind, None, first),
            }
        })
    }

    /// The facts of the morning of `day`, with the starters of its first `named` days.
    fn morning(&self, day: NaiveDate, named: i64) -> Facts {
        let known = self.rows.partition_point(|(on, _)| *on < day);
        let games: Vec<Game> = self
            .history
            .facts
            .games
            .iter()
            .filter(|g| (self.season - SEASONS_BACK..=self.season).contains(&g.season) && g.status == FINAL)
            .map(|g| Game { status: if g.day < day { FINAL } else { 1 }, ..g.clone() })
            .collect();
        let all = games.iter().filter(|g| g.season == self.season).count() as f64;
        let left = games.iter().filter(|g| g.status == 1).count() as f64 / all;
        let share = |line: &[f32; N]| Box::new(line.map(|n| n * left as f32));
        let projections = self.projections.iter().map(|p| {
            let mut line = p.line.clone();
            line.bat = line.bat.as_deref().map(share);
            line.arm = line.arm.as_deref().map(share);
            Projection { player_id: p.player_id, line }
        });
        let players = self.history.facts.players.iter().filter_map(|p| {
            let team = self.team(p.id, day)?;
            let status = if self.out(p.id, day, team) { "OUT" } else { "ACTIVE" };
            let mut p = p.clone();
            (p.team, p.injury_status) = (Some(team.into()), Some(status.into()));
            Some(p)
        });
        let soon = self.rows[known..].iter().take_while(|(on, _)| (*on - day).num_days() < named);
        let starters = soon
            .filter(|(_, row)| row.line.arm.as_ref().is_some_and(|line| line[GS] > 0.0))
            .map(|(_, row)| Word { game_id: row.game_id, player_id: row.player_id, status: Some("PROBABLE".into()) });
        Facts {
            players: players.collect(),
            starters: starters.collect(),
            projections: projections.collect(),
            player_games: self.rows[..known].iter().map(|(_, row)| (*row).clone()).collect(),
            games,
        }
    }

    /// Everybody's weeks from `monday` on, with the starters of its first `named` days known.
    fn ahead(&self, monday: NaiveDate, named: i64, c: &Coefficients) -> Vec<Ahead> {
        let now = Utc.from_utc_datetime(&monday.and_hms_opt(15, 0, 0).expect("it is an hour"));
        let built = build(&self.morning(monday, named), now, c).expect("the season has games");
        let value = points();
        let espn: HashMap<i64, &Projection> = self.projections.iter().map(|p| (p.player_id, p)).collect();
        let week = |day: NaiveDate| ((day - monday).num_days() / 7) as usize;
        let mut out = Vec::new();
        for (id, player) in &built.players {
            for kind in Kind::ALL {
                let Some(work) = &player.work[kind as usize] else { continue };
                if work.out {
                    continue;
                }
                let said = espn.get(id).and_then(|p| p.line.of(kind)).map(|line| line.map(f64::from));
                let group = group(kind, work);
                // what a game of his team's is worth by ESPN's season alone
                let a_game = said.map_or(0.0, |line| value(kind, &line) / GAMES);
                let mut one = Ahead {
                    id: *id,
                    group,
                    ours: vec![0.0; WEEKS],
                    espn: vec![0.0; WEEKS],
                    got: vec![None; WEEKS],
                    today: [0.0; 3],
                    plays: [0.0; 2],
                };
                for (day, by) in work.days.iter().take_while(|(day, _)| week(*day) < WEEKS) {
                    let (line, chance) = work.on(*day).expect("it is one of his days");
                    let worth = value(kind, &line) * chance;
                    one.ours[week(*day)] += worth;
                    if *day == monday {
                        one.today[0] = worth;
                        one.plays[0] = if group == "starters" { by[1] } else { chance };
                    }
                }
                let days = &self.past.played[player.team.as_str()][&self.season];
                for day in days.iter().filter(|day| **day >= monday && week(**day) < WEEKS) {
                    one.espn[week(*day)] += a_game;
                    if *day == monday {
                        one.today[1] += a_game;
                    }
                }
                let did = self.past.did.get(&(*id, kind)).into_iter().flatten();
                for did in did.filter(|d| d.season == self.season && d.day >= monday && week(d.day) < WEEKS) {
                    let got = value(kind, &did.line.map(f64::from));
                    *one.got[week(did.day)].get_or_insert(0.0) += got;
                    if did.day == monday {
                        one.today[2] += got;
                        one.plays[1] += f64::from(group != "starters" || Job::of(kind, did.line) == Job::Start);
                    }
                }
                out.push(one);
            }
        }
        out.sort_by_key(|one| (one.id, one.group));
        out
    }

    /// Everybody's whole season before its first game, in ESPN's points: by the model, by ESPN, and what came of it.
    fn whole(&self, c: &Coefficients) -> Vec<(&'static str, [f64; 3])> {
        let (first, _) = self.ends();
        let now = Utc.from_utc_datetime(&first.and_hms_opt(15, 0, 0).expect("it is an hour"));
        let built = build(&self.morning(first, 0), now, c).expect("the season has games");
        let value = points();
        let one = |p: &Projection| {
            let player = built.players.get(&p.player_id)?;
            let of = |kind: Kind| {
                let work = player.work[kind as usize].as_ref()?;
                let ours = work.days.iter().filter_map(|(day, _)| work.on(*day));
                let ours: f64 = ours.map(|(line, chance)| chance * value(kind, &line)).sum();
                let espn = p.line.of(kind).map_or(0.0, |line| value(kind, &line.map(f64::from)));
                let did = self.past.did.get(&(p.player_id, kind)).into_iter().flatten();
                let did = did.filter(|d| d.season == self.season).map(|d| value(kind, &d.line.map(f64::from)));
                Some((group(kind, work), [ours, espn, did.sum()]))
            };
            Some(Kind::ALL.into_iter().filter_map(of).collect::<Vec<_>>())
        };
        self.projections.iter().filter_map(one).flatten().collect()
    }

    /// Its first day and its last.
    fn ends(&self) -> (NaiveDate, NaiveDate) {
        let its = self.days.values().filter(|g| g.season == self.season && g.status == FINAL).map(|g| g.day);
        its.fold((NaiveDate::MAX, NaiveDate::MIN), |(a, b), day| (a.min(day), b.max(day)))
    }

    fn mondays(&self) -> Vec<NaiveDate> {
        let (first, last) = self.ends();
        let to = |day: NaiveDate| {
            day + Duration::days(7 - i64::from(chrono::Datelike::weekday(&day).num_days_from_monday()))
        };
        // from the second week on: the season's first has a few games abroad in it
        (1..)
            .map(|week| to(first) + Duration::days(7 * week))
            .take_while(|day| *day + Duration::days(6) <= last)
            .collect()
    }
}

/// How far a lineup's score lands from its projection, as shares of it: a week's (`sport::Noise::week`), and what of that
/// stays with a roster week after week (`sport::Noise::team`).
///
/// Ten teams share out the best players as they are projected on a Monday, nine hitters and seven pitchers each, the order
/// mixed by their ids, and keep them for six weeks. For one who then misses a whole week his team plays the best that was
/// left of his kind, whom no other team has that week.
fn lineups_stray(all: &[Vec<Ahead>]) -> [f64; 2] {
    const TEAMS: usize = 10;
    const LINEUP: [(&[&str], usize); 2] = [(&["hitters"], 9), (&["starters", "relievers"], 7)];
    let (mut weekly, mut kept) = (Miss::default(), Miss::default());
    for monday in all {
        let mut rosters: Vec<Vec<(usize, &Ahead)>> = vec![Vec::new(); TEAMS];
        let mut taken: HashSet<i64> = HashSet::new();
        let mut left: Vec<Vec<&Ahead>> = Vec::new();
        for (kind, (groups, each)) in LINEUP.iter().enumerate() {
            let mut its: Vec<&Ahead> = monday.iter().filter(|one| groups.contains(&one.group)).collect();
            let whole = |one: &Ahead| one.ours.iter().sum::<f64>();
            its.sort_by(|a, b| whole(b).total_cmp(&whole(a)).then(a.id.cmp(&b.id)));
            its.retain(|one| !taken.contains(&one.id));
            let rest = its.split_off((each * TEAMS).min(its.len()));
            taken.extend(its.iter().map(|one| one.id));
            its.sort_by_key(|one| (one.id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32);
            its.into_iter().enumerate().for_each(|(i, one)| rosters[i % TEAMS].push((kind, one)));
            left.push(rest);
        }
        // by week and kind
        let mut instead: Vec<Vec<_>> = (0..WEEKS)
            .map(|week| left.iter().map(|its| its.iter().filter_map(move |other| other.got[week])).collect())
            .collect();
        for roster in rosters {
            let strays: Vec<f64> = (0..WEEKS)
                .filter_map(|week| {
                    let expected: f64 = roster.iter().map(|(_, one)| one.ours[week]).sum();
                    let mut one = |(kind, one): &(usize, &Ahead)| {
                        one.got[week].or_else(|| instead[week][*kind].next()).unwrap_or(0.0)
                    };
                    (expected > 0.0).then(|| roster.iter().map(&mut one).sum::<f64>() / expected - 1.0)
                })
                .collect();
            strays.first().into_iter().for_each(|s| weekly.add(0.0, *s));
            if strays.len() == WEEKS {
                kept.add(0.0, strays.iter().sum::<f64>() / WEEKS as f64);
            }
        }
    }
    let spread = |m: &Miss| m.square / m.n - (m.off / m.n).powi(2);
    let (week, all) = (spread(&weekly), spread(&kept));
    // the average of six weeks strays by a sixth of a week's (its square), and by all of what stays
    let team = (all - week / WEEKS as f64) / (1.0 - 1.0 / WEEKS as f64);
    [(week - team).max(0.0).sqrt(), team.max(0.0).sqrt()]
}

/// The fit this build is to carry, and how it did on the last two of its seasons, each by a fit on the ones before it alone.
pub fn fit(history: &History, version: String) -> Coefficients {
    let past = Past::of(&history.facts);
    let evidence = evidence(history, &past);
    let seasons: Vec<i16> = evidence.keys().copied().collect();
    let tested = &seasons[seasons.len().saturating_sub(2).max(1)..];
    // of everybody a manager would look at, by group: the misses of a week, of the day, and of the chances
    let mut by_group: BTreeMap<&str, [Miss; 6]> = BTreeMap::new();
    let mut seasons_of: BTreeMap<&str, [Miss; 2]> = BTreeMap::new();
    let mut all: Vec<Vec<Ahead>> = Vec::new();
    for season in tested {
        let before: Vec<i16> = seasons.iter().copied().filter(|s| s < season).collect();
        let c = coefficients(&evidence, &before, version.clone());
        let its = Season::of(history, &past, *season);
        for (group, [ours, espn, got]) in its.whole(&c) {
            if ours.max(espn) >= DRAFTED {
                for name in [group, "all"] {
                    let [to_espn, to_ours] = seasons_of.entry(name).or_default();
                    to_espn.add(espn, got);
                    to_ours.add(ours, got);
                }
            }
        }
        for monday in its.mondays() {
            let ahead = its.ahead(monday, NAMED_DAYS, &c);
            let unnamed = its.ahead(monday, 0, &c);
            for (one, unnamed) in ahead.iter().zip(&unnamed) {
                // by either's word
                if one.ours[0].max(one.espn[0]) < LOOKED_AT {
                    continue;
                }
                let got = one.got[0].unwrap_or(0.0);
                for name in [one.group, "all"] {
                    let to = by_group.entry(name).or_default();
                    to[0].add(one.espn[0], got);
                    to[1].add(one.ours[0], got);
                    to[2].add(unnamed.ours[0], got);
                    to[3].add(one.today[1], one.today[2]);
                    to[4].add(one.today[0], one.today[2]);
                    to[5].add(one.plays[0], one.plays[1]);
                }
            }
            all.push(ahead);
        }
    }
    let of = |[espn, ours, unnamed, espn_day, ours_day, plays]: &[Miss; 6]| {
        json!({"player_weeks": espn.n,
               "week": {"espn": espn.say(), "served": ours.say(), "no_starter_named": unnamed.say()},
               "day": {"espn": espn_day.say(), "served": ours_day.say()}, "plays_on_the_day": plays.say()})
    };
    let whole = |[espn, ours]: &[Miss; 2]| json!({"players": espn.n, "espn": espn.say(), "served": ours.say()});
    let mut c = coefficients(&evidence, &seasons, version);
    c.backtest = json!({
        "seasons": tested,
        "points": by_group.iter().map(|(name, misses)| (name.to_string(), of(misses))).collect::<BTreeMap<_, _>>(),
        "season": seasons_of.iter().map(|(name, misses)| (name.to_string(), whole(misses))).collect::<BTreeMap<_, _>>(),
        "lineup_strays_by": lineups_stray(&all),
    });
    c
}

/// The points a week from which a manager would look at a player: some four hundred of them.
const LOOKED_AT: f64 = 7.0;
/// And a season, from which one is drafted: some three hundred.
const DRAFTED: f64 = 200.0;
