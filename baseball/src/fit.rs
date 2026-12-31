//! The fit: the past seasons walked game by game, what was known before each beside what came of it, and the
//! numbers that foretell it best. Only `src/bin/fit.rs` runs it.
//!
//! ESPN keeps no projection of a day that has passed. What it still has are the ones it made before 2019, 2021, 2022 and
//! 2023, so those seasons are what the fit is on, and the preseason's word stands in for the newer one that the
//! service has each day. 2020, sixty games long, is only the record of those after it.

use std::collections::BTreeMap;

use sport::linear::{solve, Sums};

use crate::chance::{facts, fresh_facts, missed, turn, turn_facts, AHEAD, LONG_GONE, MISSED, RELIEVED, TURNS};
use crate::coefficients::{Blend, Blends, Chances, Coefficients, Playing, Start};
use crate::facts::files::History;
use crate::history::{Did, Form, Job, Past, Record, LIVES};
use crate::model::{long, Espn, OPENING};
use crate::stats::{at, Kind, G, GS, N, PA, P_G};

/// What a record may be held by: chances, and games.
const HOLDS: [[f64; 10]; 2] = [
    [15.0, 30.0, 60.0, 120.0, 240.0, 480.0, 960.0, 1920.0, 3840.0, 7680.0],
    [0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0, 256.0],
];
/// How hard the lines of the chances are held, in rows.
const HOLD: f64 = 30.0;
/// A season's games: what ESPN's preseason counts are a share of.
pub const GAMES: f64 = 162.0;
/// A season is new for so many of a team's games.
const NEW: usize = 6;
/// One who then stays away this many days, by kind, was on an injured list or sent down. ESPN says so of the first within
/// a day or two, and the past doesn't: he is left out from his third missed game on.
pub const GONE: [i64; 2] = [10, 15];
pub const SAID: usize = 3;

/// What a least squares through nothing needs of its rows: how each of three numbers, and what came of them, goes with each.
#[derive(Clone, Copy, Debug, Default)]
struct Through {
    n: f64,
    with: [[f64; 4]; 4],
}

impl Through {
    fn add(&mut self, weight: f64, [x, y, z]: [f64; 3], got: f64) {
        let row = [x, y, z, got];
        self.n += 1.0;
        for i in 0..4 {
            for j in 0..=i {
                self.with[i][j] += weight * row[i] * row[j];
            }
        }
    }

    fn join(&mut self, other: &Through, weight: f64) {
        self.n += weight * other.n;
        self.with.iter_mut().flatten().zip(other.with.iter().flatten()).for_each(|(a, b)| *a += weight * b);
    }

    /// The weight of each number, and the sum of the squares left. One that is always nothing gets none.
    fn solve(&self) -> ([f64; 3], f64) {
        let scale: [f64; 3] = std::array::from_fn(|i| if self.with[i][i] > 0.0 { self.with[i][i].sqrt() } else { 1.0 });
        let mut a: Vec<Vec<f64>> =
            (0..3).map(|i| (0..3).map(|j| self.with[i.max(j)][i.min(j)] / scale[i] / scale[j]).collect()).collect();
        // two that say the same share it
        (0..3).for_each(|i| a[i][i] += 1e-9);
        let by = solve(&mut a, (0..3).map(|i| self.with[3][i] / scale[i]).collect());
        let by: [f64; 3] = std::array::from_fn(|i| by[i] / scale[i]);
        (by, self.with[3][3] - (0..3).map(|i| by[i] * self.with[3][i]).sum::<f64>())
    }
}

/// Which of a `Blend`'s starts a row is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum From {
    Espn,
    Alone,
    Opening,
}

/// One stat's rows, for each life and hold, by `From`.
#[derive(Clone, Debug)]
struct Grid([Vec<Through>; 3]);

impl Default for Grid {
    fn default() -> Self {
        let cells = || vec![Through::default(); LIVES.len() * HOLDS[0].len()];
        Grid([cells(), cells(), cells()])
    }
}

impl Grid {
    /// He did `got` for each of `weight` chances, with `own` (how much of it, over how many chances) behind him at each life.
    /// `said` is what ESPN projects and what he has long been doing.
    fn add(
        &mut self,
        holds: &[f64],
        young: bool,
        said: Option<[f64; 2]>,
        own: impl Fn(usize) -> (f64, f64),
        weight: f64,
        got: f64,
    ) {
        let from = match said {
            None => From::Alone,
            Some(_) if young => From::Opening,
            Some(_) => From::Espn,
        };
        let [espn, long] = said.unwrap_or_default();
        let cells = &mut self.0[from as usize];
        for life in 0..LIVES.len() {
            let (sum, of) = own(life);
            for (i, hold) in holds.iter().enumerate() {
                let part = hold / (hold + of);
                cells[life * holds.len() + i].add(weight, [part, part * espn, part * long], got - sum / (hold + of));
            }
        }
    }

    fn join(&mut self, other: &Grid, weight: f64) {
        for (ours, theirs) in self.0.iter_mut().zip(&other.0) {
            ours.iter_mut().zip(theirs).for_each(|(a, b)| a.join(b, weight));
        }
    }

    fn blend(&self, holds: &[f64]) -> Blend {
        // the best hold of a life, and what it leaves
        let best = |cells: &[Through], life: usize| {
            let its = holds.iter().enumerate().map(|(i, hold)| {
                let ([at, by, own], left) = cells[life * holds.len() + i].solve();
                (Start { hold: *hold, at, by, own }, left)
            });
            its.min_by(|(_, a), (_, b)| a.total_cmp(b)).expect("there are holds")
        };
        let [espn, alone, opening] = &self.0;
        // the life is the one of whom there are more
        let most = if espn[0].n >= alone[0].n { espn } else { alone };
        let life =
            (0..LIVES.len()).min_by(|a, b| best(most, *a).1.total_cmp(&best(most, *b).1)).expect("there are lives");
        let of = |cells: &[Through]| if cells[0].n > 0.0 { best(cells, life).0 } else { Start::default() };
        Blend { life, espn: of(espn), alone: of(alone), opening: (opening[0].n > 0.0).then(|| of(opening)) }
    }
}

/// What one season has to say.
#[derive(Clone, Debug)]
pub struct Evidence {
    /// By kind, by the stat's place.
    per_chance: [Vec<Grid>; 2],
    /// By job.
    per_game: [Vec<Grid>; 3],
    /// By `Job::Hit` and `Job::Relieve`: `Playing`'s lines.
    fresh: [[Vec<Sums>; 2]; 2],
    seen: [Vec<Vec<Sums>>; 2],
    first_start: [Vec<Sums>; 2],
    next_start: Vec<Sums>,
}

impl Default for Evidence {
    fn default() -> Self {
        let grids = || vec![Grid::default(); N];
        let ahead = || vec![Sums::default(); AHEAD.len()];
        Evidence {
            per_chance: [grids(), grids()],
            per_game: [grids(), grids(), grids()],
            fresh: [[ahead(), ahead()], [ahead(), ahead()]],
            seen: [(); 2].map(|_| vec![vec![Sums::default(); MISSED]; AHEAD.len()]),
            first_start: [ahead(), ahead()],
            next_start: vec![Sums::default(); TURNS],
        }
    }
}

/// The stats that belong to a game rather than to a time at bat or a batter.
fn per_game(job: Job) -> &'static [&'static str] {
    match job {
        Job::Hit => &["pa"],
        Job::Relieve => &["tbf", "outs", "w", "l", "sv", "bs", "hld"],
        Job::Start => &["tbf", "outs", "w", "l", "qs", "cg", "nh", "pg"],
    }
}

/// The rest of a line, but for the games themselves.
fn per_chance(kind: Kind) -> impl Iterator<Item = usize> {
    let of_a_game = move |i: usize| match kind {
        Kind::Hitter => i == G || i == PA,
        Kind::Pitcher => {
            let its = |job: Job| per_game(job).contains(&kind.keys()[i]);
            i == P_G || i == GS || its(Job::Relieve) || its(Job::Start)
        }
    };
    (0..kind.keys().len()).filter(move |i| !of_a_game(*i))
}

/// The seasons ESPN's preseason word is there for, each with what came of it.
pub fn evidence(history: &History, past: &Past) -> BTreeMap<i16, Evidence> {
    let mut out: BTreeMap<i16, Evidence> = BTreeMap::new();
    for (season, projections) in &history.preseason {
        let to = out.entry(*season).or_default();
        for kind in Kind::ALL {
            let (espn, _) = Espn::all(projections, kind);
            for ((id, its), did) in &past.did {
                if *its == kind {
                    of_lines(to, past, kind, *season, did, espn.get(id));
                    of_chances(to, past, kind, *season, did, espn.get(id));
                }
            }
            // the ones who then didn't play at all
            for (id, espn) in &espn {
                let did = past.did.get(&(*id, kind)).is_some_and(|did| did.iter().any(|one| one.season == *season));
                if !did {
                    (0..NEW).for_each(|n| new(to, kind, espn, n > 0, |_| None));
                }
            }
        }
    }
    out
}

/// What he did in each game of the season beside his record before it.
fn of_lines(to: &mut Evidence, past: &Past, kind: Kind, season: i16, did: &[Did], espn: Option<&Espn>) {
    let mut record = Record::default();
    for one in did.iter().take_while(|one| one.season <= season) {
        let level = past.levels.on(one.season, kind).unwrap_or_default();
        let (job, chances) = (Job::of(kind, one.line), f64::from(one.line[kind.chances()]));
        if one.season == season {
            let before = record.on(one.day);
            for key in per_game(job) {
                let i = at(kind, key);
                let own = |life: usize| (before[life].did(job)[i], before[life].games(job));
                let said = espn.and_then(|e| e.game(job, i)).map(|e| [e, long(&before, job, i).unwrap_or(e)]);
                to.per_game[job as usize][i].add(&HOLDS[1], one.at < OPENING, said, own, 1.0, f64::from(one.line[i]));
            }
            for i in per_chance(kind).filter(|i| chances > 0.0 && level[*i] > 0.0) {
                let own = |life: usize| (before[life].counts[i], before[life].chances);
                let got = f64::from(one.line[i]) / level[i] / chances;
                let said = espn.and_then(|e| e.chance(i)).map(|e| [e, 0.0]);
                to.per_chance[kind as usize][i].add(&HOLDS[0], false, said, own, chances, got);
            }
        }
        record.take(one.day, kind, one.line, &level);
    }
}

/// One who hasn't played yet, before one of the season's first games: `begun` after the very first.
fn new(to: &mut Evidence, kind: Kind, espn: &Espn, begun: bool, played: impl Fn(usize) -> Option<Job>) {
    let begun = usize::from(begun);
    let share = Job::ALL.map(|job| espn.games(job) / GAMES);
    for (i, ahead) in AHEAD.iter().enumerate() {
        let did = played(*ahead);
        let row = |job: Job| (fresh_facts(job, &share), f64::from(did == Some(job)));
        let add = |to: &mut [Vec<Sums>; 2], job: Job| {
            let (facts, did) = row(job);
            to[begun][i].add(&facts, did);
        };
        match kind {
            Kind::Hitter => add(&mut to.fresh[0], Job::Hit),
            Kind::Pitcher => {
                add(&mut to.fresh[1], Job::Relieve);
                add(&mut to.first_start, Job::Start);
            }
        }
    }
}

/// Whether he played each game of his team's, beside what was known before it.
fn of_chances(to: &mut Evidence, past: &Past, kind: Kind, season: i16, did: &[Did], espn: Option<&Espn>) {
    let Some(last) = did.iter().rfind(|one| one.season == season) else { return };
    let games = past.season(season, did, last.team);
    let played: Vec<Option<Job>> = games.iter().map(|(_, did)| did.map(|d| Job::of(kind, d.line))).collect();
    let share = |job: Job| espn.map_or(0.0, |e| e.games(job) / GAMES);
    let mut form = Form::default();
    for (n, (day, did)) in games.iter().enumerate() {
        if form.games == 0 {
            if let Some(espn) = espn.filter(|_| n < NEW) {
                let left = &played[n..];
                if left.len() > AHEAD[AHEAD.len() - 1] {
                    new(to, kind, espn, n > 0, |k| left[k]);
                }
            }
        } else {
            let next = (n..games.len()).find(|i| played[*i].is_some()).map(|i| games[i].0);
            let away =
                next.is_none_or(|next| form.last.is_some_and(|last| (next - last).num_days() >= GONE[kind as usize]));
            let job = if kind == Kind::Hitter { Job::Hit } else { Job::Relieve };
            let used = kind == Kind::Hitter || form.relief.is_some_and(|ago| ago <= RELIEVED);
            if used && form.missed < LONG_GONE && !(form.missed >= SAID && away) {
                for (i, ahead) in AHEAD.iter().enumerate() {
                    let Some((on, _)) = games.get(n + ahead) else { break };
                    let did = f64::from(played[n + ahead] == Some(job));
                    to.seen[job as usize][i][missed(form.missed)].add(&facts(&form, job, share(job), *on), did);
                }
            }
            if kind == Kind::Pitcher {
                let turn = form.start.map_or(TURNS - 1, |(ago, on)| turn(ago, (*day - on).num_days()));
                let facts = turn_facts(&form, share(Job::Start));
                to.next_start[turn].add(&facts, f64::from(played[n] == Some(Job::Start)));
            }
        }
        form.step(*day, did.map(|did| (Job::of(kind, did.line), did.line)));
    }
}

/// The numbers that so many seasons say, each counting half as much as the one after it: the game changes. Pitchers batted
/// for themselves until 2021, and whoever pinch hit for them played in more games and came to bat less in each.
pub fn coefficients(evidence: &BTreeMap<i16, Evidence>, seasons: &[i16], version: String) -> Coefficients {
    let newest = seasons.iter().max().copied().unwrap_or_default();
    let weight = |season: i16| 0.5f64.powi((newest - season).into());
    let its: Vec<(f64, &Evidence)> = seasons.iter().map(|season| (weight(*season), &evidence[season])).collect();
    let blend = |holds: &[f64], of: &dyn Fn(&Evidence) -> Grid| {
        let mut all = Grid::default();
        its.iter().for_each(|(weight, one)| all.join(&of(one), *weight));
        all.blend(holds)
    };
    let line = |of: &dyn Fn(&Evidence) -> Sums| {
        let mut all = Sums::default();
        its.iter().for_each(|(weight, one)| all.join(&of(one).times(*weight)));
        all.line(HOLD)
    };
    let playing = |job: Job| Playing {
        fresh: [0, 1]
            .map(|begun| (0..AHEAD.len()).map(|i| line(&|e| e.fresh[job as usize][begun][i].clone())).collect()),
        seen: (0..AHEAD.len())
            .map(|i| (0..MISSED).map(|m| line(&|e| e.seen[job as usize][i][m].clone())).collect())
            .collect(),
    };
    let of_kind = |kind: Kind| -> Blends {
        let one = |i: usize| (kind.keys()[i].into(), blend(&HOLDS[0], &|e| e.per_chance[kind as usize][i].clone()));
        per_chance(kind).map(one).collect()
    };
    let of_job = |job: Job| -> Blends {
        let one = |key: &&str| {
            let i = at(job.kind(), key);
            (key.to_string(), blend(&HOLDS[1], &|e| e.per_game[job as usize][i].clone()))
        };
        per_game(job).iter().map(one).collect()
    };
    Coefficients {
        version,
        seasons: seasons.to_vec(),
        per_chance: Kind::ALL.map(of_kind),
        per_game: Job::ALL.map(of_job),
        chances: Chances {
            hit: playing(Job::Hit),
            relieve: playing(Job::Relieve),
            first_start: [0, 1]
                .map(|begun| (0..AHEAD.len()).map(|i| line(&|e| e.first_start[begun][i].clone())).collect()),
            next_start: (0..TURNS).map(|i| line(&|e| e.next_start[i].clone())).collect(),
        },
        backtest: serde_json::Value::Null,
    }
}
