//! What he does in a game if he plays it: his own record laid on ESPN's projection of him, stat by stat.
//!
//! The same line stands for every game ahead. Who he plays against and where isn't in it yet.

use std::collections::HashMap;

use crate::coefficients::{Blend, Coefficients};
use crate::facts::Projection;
use crate::history::{Faded, Job, LIVES};
use crate::stats::{at, Kind, Line, G, GS, N, P_G};

/// Fewer chances than this projected say nothing of how he does.
const SOME_CHANCES: f64 = 20.0;
/// Nor do fewer games of how long he stays in one.
const SOME_GAMES: f64 = 3.0;
/// A pitcher ESPN has starting this much of his games is a starter to it.
const A_STARTER: f64 = 0.8;

/// Plate appearances of a game of one who plays every day, as ESPN projects them (4.19 over those with 550 or more).
const A_GAME: f64 = 4.2;

/// ESPN's projection of one player, of one kind.
#[derive(Clone, Copy, Debug)]
pub struct Espn {
    /// Each stat per chance, as so many times what ESPN projects of the league; none where it projects too little.
    per_chance: Option<Line>,
    /// What it doesn't project of anybody.
    unsaid: [bool; N],
    /// Each stat per game, by `Job`, where all his games are of that job.
    per_game: [Option<Line>; 3],
    games: [f64; 3],
    /// All of it: what he does in the rest of the season.
    season: Line,
}

/// A projection with the games it comes to. Of one who pitches too ESPN gives all he does at bat, and no games of it.
fn with_games(kind: Kind, mut line: Line) -> Line {
    if kind == Kind::Hitter && line[G] <= 0.0 {
        line[G] = line[kind.chances()] / A_GAME;
    }
    line
}

impl Espn {
    /// Everybody's of a kind, and what it projects of the league per chance.
    pub fn all(projections: &[Projection], kind: Kind) -> (HashMap<i64, Espn>, Line) {
        let lines: Vec<(i64, Line)> = projections
            .iter()
            .filter_map(|p| Some((p.player_id, with_games(kind, p.line.of(kind)?.map(f64::from)))))
            .filter(|(_, line)| line.iter().any(|n| *n > 0.0))
            .collect();
        let chances = kind.chances();
        let mut league = [0.0; N];
        for (_, line) in lines.iter().filter(|(_, line)| line[chances] >= SOME_CHANCES) {
            league.iter_mut().zip(line).for_each(|(sum, n)| *sum += n);
        }
        let of = |line: &Line| {
            let over = |by: f64| line.map(|n| n / by);
            let per_chance = (line[chances] >= SOME_CHANCES).then(|| {
                let mut his = over(line[chances]);
                his.iter_mut().zip(&league).for_each(|(n, all)| *n /= (all / league[chances]).max(1e-12));
                his
            });
            let (all, starts) = match kind {
                Kind::Hitter => (line[G], 0.0),
                Kind::Pitcher => (line[P_G].max(line[GS]), line[GS]),
            };
            let games = match kind {
                Kind::Hitter => [all, 0.0, 0.0],
                Kind::Pitcher => [0.0, all - starts, starts],
            };
            let one_job = |job: Job| match job {
                Job::Hit | Job::Relieve => starts == 0.0,
                Job::Start => starts >= A_STARTER * all,
            };
            let per_game = Job::ALL.map(|job| {
                (job.kind() == kind && one_job(job) && games[job as usize] >= SOME_GAMES)
                    .then(|| over(games[job as usize]))
            });
            Espn { per_chance, unsaid: league.map(|all| all <= 0.0), per_game, games, season: *line }
        };
        let per_chance = league.map(|all| all / league[chances].max(1.0));
        (lines.iter().map(|(id, line)| (*id, of(line))).collect(), per_chance)
    }

    /// The games it expects of him, in a job.
    pub fn games(&self, job: Job) -> f64 {
        self.games[job as usize]
    }

    /// A stat over the rest of the season.
    pub fn season(&self, i: usize) -> Option<f64> {
        (!self.unsaid[i]).then(|| self.season[i])
    }

    /// A stat per chance.
    pub fn chance(&self, i: usize) -> Option<f64> {
        self.per_chance.filter(|_| !self.unsaid[i]).map(|line| line[i])
    }

    /// A stat per game of a job.
    pub fn game(&self, job: Job, i: usize) -> Option<f64> {
        self.per_game[job as usize].filter(|_| !self.unsaid[i]).map(|line| line[i])
    }
}

/// A season is young until a team has played so many games.
pub const OPENING: usize = 15;

/// What he did a game of a job over the longest of the lives, where there are enough of them.
pub fn long(record: &[Faded; LIVES.len()], job: Job, i: usize) -> Option<f64> {
    let faded = &record[LIVES.len() - 1];
    (faded.games(job) >= SOME_GAMES).then(|| faded.did(job)[i] / faded.games(job))
}

/// `sum` of his own over `of` chances or games, laid on what is said of him before them: by ESPN, and by what he has long
/// been doing.
fn blended(b: &Blend, young: bool, said: Option<[f64; 2]>, sum: f64, of: f64) -> f64 {
    let (start, from) = match said {
        Some([espn, long]) => {
            let start = b.opening.as_ref().filter(|_| young).unwrap_or(&b.espn);
            (start, start.at + start.by * espn + start.own * long)
        }
        None => (&b.alone, b.alone.at),
    };
    ((start.hold * from + sum) / (start.hold + of).max(1e-9)).max(0.0)
}

/// The rest of his season, what he records in it and its games: halfway between ESPN's word and what the games he is
/// expected to play (`games`, by job in the order of `lines`) come to. He plays no more than the `left` games of his team:
/// ESPN has had 170 and more for a few hitters.
///
/// Held against 2019 and 2021 to 2023 from before opening day, for the 1,572 worth drafting: ESPN's points were 102
/// off, ours 97 and the middle of the two 93, and it was the closest for hitters, starters and relievers alike. ESPN has
/// everybody play too much, and we don't know who will close.
pub fn season(lines: &[(Job, Line)], games: [f64; 2], espn: Option<&Espn>, left: usize) -> (Line, f64) {
    let halfway = |ours: f64, espns: Option<f64>| espns.map_or(ours, |espns| (ours + espns) / 2.0);
    let line = std::array::from_fn(|i| {
        let ours = lines.iter().zip(games).map(|((_, line), n)| line[i] * n).sum();
        halfway(ours, espn.and_then(|e| e.season(i)))
    });
    (line, halfway(games.iter().sum(), espn.map(|e| e.games.iter().sum::<f64>().min(left as f64))))
}

/// His line for a game of a job. `level` is what the league does per chance now, and `young` whether the season is.
pub fn line(
    job: Job,
    young: bool,
    record: &[Faded; LIVES.len()],
    espn: Option<&Espn>,
    level: &Line,
    c: &Coefficients,
) -> Line {
    let kind = job.kind();
    let mut out = [0.0; N];
    match job {
        Job::Hit => out[G] = 1.0,
        Job::Relieve => out[P_G] = 1.0,
        Job::Start => (out[P_G], out[GS]) = (1.0, 1.0),
    }
    for (key, b) in c.per_game(job) {
        let (i, faded) = (at(kind, key), &record[b.life]);
        let said = espn.and_then(|e| e.game(job, i)).map(|e| [e, long(record, job, i).unwrap_or(e)]);
        out[i] = blended(b, young, said, faded.did(job)[i], faded.games(job));
    }
    let chances = out[kind.chances()];
    for (key, b) in &c.per_chance[kind as usize] {
        let (i, faded) = (at(kind, key), &record[b.life]);
        let said = espn.and_then(|e| e.chance(i)).map(|e| [e, 0.0]);
        let his = blended(b, young, said, faded.counts[i], faded.chances);
        out[i] = chances * level[i] * his;
    }
    out
}
