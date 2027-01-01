//! How likely he is to play each of his team's games to come.
//!
//! **A hitter, and a reliever**: by how often his team has used him lately, how many games he has missed and what share
//! of its games ESPN expects of him, each number's weight fitted for a game so far ahead.
//!
//! **A starting pitcher** has a turn. The chance that he starts a game when he hasn't since his last start goes by how
//! many games and days ago that was, and is laid from one start to the next (`starts`), so a day off or two games in a
//! day move every turn after it. ESPN names who starts a few days ahead, and its word comes first.
//!
//! **One who is out** plays nothing until the games ESPN still expects of him are all that is left.

use chrono::NaiveDate;

use crate::coefficients::{Chances, Playing};
use crate::history::{Form, Job};

/// The games ahead the lines are fitted for; between two of them a chance lies between theirs.
pub const AHEAD: [usize; 9] = [0, 1, 2, 4, 8, 16, 32, 64, 128];

/// His team has had him for long enough after so many games.
const KNOWN: f64 = 30.0;

/// What says how often he plays: the shares of his team's games by `Form`'s three speeds, how often he started
/// lately, ESPN's share, how long he has been seen and what that does to two of them, and the pitches he threw
/// one, two and three days before.
pub fn facts(form: &Form, job: Job, espn: f64, day: NaiveDate) -> [f64; 11] {
    let [fast, some, slow] = form.shares(job);
    let started = if job == Job::Relieve { form.shares(Job::Start)[1] } else { 0.0 };
    let seen = (form.games as f64 / KNOWN).min(1.0);
    let threw = |n: i64| if job == Job::Relieve { form.pitches(day, n) / 10.0 } else { 0.0 };
    [fast, some, slow, started, espn, seen, seen * slow, seen * espn, threw(1), threw(2), threw(3)]
}

/// What says it of one who hasn't played this season: ESPN's share of the games in this job, its square, since the few
/// games of a man at the edge of a bullpen mostly go to another, and its share in a pitcher's other job.
pub fn fresh_facts(job: Job, espn: &[f64; 3]) -> [f64; 3] {
    let share = espn[job as usize];
    let other = match job {
        Job::Hit => 0.0,
        Job::Relieve => espn[Job::Start as usize],
        Job::Start => espn[Job::Relieve as usize],
    };
    [share, share * share, other]
}

/// The row of `Playing::seen` for one who has missed so many games.
pub const MISSED: usize = 4;
pub fn missed(games: usize) -> usize {
    games.min(MISSED - 1)
}

/// So many games missed by one who isn't said to be hurt, and what he did before them says little of when he plays
/// again: ESPN's share is all there is.
pub const LONG_GONE: usize = 6;
/// So many games ago he last came in from the bullpen, and he isn't a reliever any more.
pub const RELIEVED: usize = 20;

/// Of the lines by `AHEAD`, the chance `k` games ahead.
fn ahead(k: usize, of: impl Fn(usize) -> f64) -> f64 {
    let next = AHEAD.iter().position(|a| *a >= k);
    let at = |i: usize| of(i).clamp(0.0, 1.0);
    match next {
        None => at(AHEAD.len() - 1),
        Some(i) if AHEAD[i] == k => at(i),
        Some(i) => {
            let (from, to) = (AHEAD[i - 1], AHEAD[i]);
            let part = (k - from) as f64 / (to - from) as f64;
            at(i - 1) * (1.0 - part) + at(i) * part
        }
    }
}

/// How he is, by ESPN's word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Fit,
    DayToDay,
    Out,
}

impl Standing {
    pub fn of(status: Option<&str>) -> Standing {
        match status {
            Some("DAY_TO_DAY") => Standing::DayToDay,
            // every injured list is an OUT to ESPN
            Some("OUT" | "SUSPENSION") => Standing::Out,
            _ => Standing::Fit,
        }
    }
}

/// How much of his chance a day-to-day player keeps for his team's next game, and how much more for each after it.
/// Not fitted: ESPN keeps no old word on who was hurt.
const DAY_TO_DAY: [f64; 2] = [0.5, 0.1];
/// Nobody is back from an injured list sooner after his last game.
const LEAST_OUT: i64 = 10;
/// How much one who has been out plays when nothing before tells: a regular, a reliever, a starter in five.
const USUAL: [f64; 3] = [0.85, 0.35, 0.19];

/// What says when he plays.
pub struct His<'a> {
    pub form: &'a Form,
    /// The same when he last played, before the games he has missed.
    pub then: &'a Form,
    pub standing: Standing,
    /// Whether his team has played this season.
    pub begun: bool,
    /// The share of his team's games to come that ESPN expects of him, by `Job`.
    pub espn: [f64; 3],
}

impl His<'_> {
    /// The first of the games on `days` he may be back for, by what ESPN still expects of him: none before then.
    fn back(&self, job: Job, days: &[NaiveDate]) -> usize {
        if self.standing != Standing::Out {
            return 0;
        }
        let out = 1.0 - self.espn[job as usize] / self.usual(job);
        let by_espn = (out.max(0.0) * days.len() as f64).ceil() as usize;
        let sooner = |day: &&NaiveDate| self.form.last.is_some_and(|last| (**day - last).num_days() < LEAST_OUT);
        // he misses the next one whatever ESPN expects
        by_espn.max(days.iter().take_while(sooner).count()).max(1)
    }

    /// How much he plays when nothing is wrong with him.
    fn usual(&self, job: Job) -> f64 {
        let known = self.then.games as f64 >= KNOWN / 2.0;
        let before = if known { self.then.shares(job)[2] } else { 0.0 };
        before.max(USUAL[job as usize]).max(self.espn[job as usize])
    }

    fn hurt(&self, k: usize) -> f64 {
        match self.standing {
            Standing::DayToDay => (DAY_TO_DAY[0] + DAY_TO_DAY[1] * k as f64).min(1.0),
            _ => 1.0,
        }
    }

    /// His chance to hit in, or relieve in, each of his team's games on `days`.
    pub fn plays(&self, job: Job, days: &[NaiveDate], c: &Playing) -> Vec<f64> {
        let espn = self.espn[job as usize];
        let back = self.back(job, days);
        let form = if self.standing == Standing::Out { self.then } else { self.form };
        // one who has only started lately doesn't come in from the bullpen
        let gone = job == Job::Relieve && form.relief.is_none_or(|ago| ago > RELIEVED);
        let one = |(k, day): (usize, &NaiveDate)| {
            if k < back {
                return 0.0;
            }
            let chance = if form.games == 0 {
                match self.standing {
                    Standing::Out => self.usual(job),
                    _ => ahead(k, |i| c.fresh[usize::from(self.begun)][i].of(&fresh_facts(job, &self.espn))),
                }
            } else if gone || form.missed >= LONG_GONE {
                espn
            } else {
                let facts = facts(form, job, espn, *day);
                ahead(k, |i| c.seen[i][missed(form.missed)].of(&facts))
            };
            chance * self.hurt(k)
        };
        days.iter().enumerate().map(one).collect()
    }

    /// His chance to start each of his team's games on `days`, of which ESPN has `said` who starts.
    pub fn starts(&self, days: &[NaiveDate], said: &[Said], c: &Chances) -> Vec<f64> {
        let espn = self.espn[Job::Start as usize];
        let back = self.back(Job::Start, days);
        let share = self.form.shares(Job::Start)[2];
        let relieved = f64::from(self.form.relieved());
        // How likely he is to start game `k` when his last start is that long ago.
        let again = |ago: usize, since: i64, relieved: f64| {
            let turn = turn(ago, since);
            let chance = c.next_start[turn].of(&[relieved, share, espn]).clamp(0.0, 1.0);
            // his turn is long past, and nobody says that he is hurt or has moved to the bullpen
            if turn > LAST_TURN && relieved == 0.0 {
                chance.max(espn)
            } else {
                chance
            }
        };
        let first = |k: usize| match (self.standing, self.form.games) {
            (Standing::Out, _) => self.usual(Job::Start),
            (_, 0) => ahead(k, |i| c.first_start[usize::from(self.begun)][i].of(&fresh_facts(Job::Start, &self.espn))),
            // he has only relieved so far
            _ => c.next_start[TURNS - 1].of(&[1.0, share, espn]).clamp(0.0, 1.0),
        };
        let mut out = vec![0.0; days.len()];
        // the chance that his last start is behind him, and that it is each of the games ahead
        let mut before = 1.0;
        let mut last: Vec<(usize, f64)> = Vec::new();
        for (k, day) in days.iter().enumerate() {
            // Its word on the game goes over its word on how he is: whoever comes off an injured list to start a game is
            // named for it while he is still on the list.
            let word = |chance: f64| match said[k] {
                Said::Nothing => chance,
                Said::Him => NAMED,
                Said::NotHim => 0.0,
                Said::Another => chance * (1.0 - NAMED),
            };
            let chance = match self.form.start {
                _ if k < back => 0.0,
                Some((ago, on)) if self.standing != Standing::Out => again(ago + k, (*day - on).num_days(), relieved),
                _ => first(k),
            };
            let mut starts = before * word(chance * self.hurt(k));
            before -= starts;
            for (m, alive) in last.iter_mut() {
                let his = *alive * word(again(k - *m, (*day - days[*m]).num_days(), 0.0));
                *alive -= his;
                starts += his;
            }
            last.retain(|(_, alive)| *alive > 1e-4);
            last.push((k, starts));
            out[k] = starts;
        }
        out
    }
}

/// ESPN's word on whether he starts a game of his team's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said {
    Nothing,
    Him,
    /// It had said that he does.
    NotHim,
    /// Somebody else does, or he starts another one too soon after it.
    Another,
}

/// How often the one named starts: 4,825 of the 5,003 ESPN named in 2026.
pub const NAMED: f64 = 0.96;

/// The rows of `Chances::next_start`.
pub const TURNS: usize = 20;
/// The last one in which a turn comes up: after it he has missed one.
const LAST_TURN: usize = 12;

/// Which of them he is in `games` games and `days` days after his last start. The fifth game, five or six days after it,
/// is a starter's turn.
pub fn turn(games: usize, days: i64) -> usize {
    match (games, days) {
        (0..=2, _) => 0,
        (3, ..=4) => 1,
        (3, _) => 2,
        (4, ..=4) => 3,
        (4, 5) => 4,
        (4, _) => 5,
        (5, ..=4) => 6,
        (5, 5) => 7,
        (5, 6) => 8,
        (5, _) => 9,
        (6, ..=6) => 10,
        (6, 7) => 11,
        (6, _) => 12,
        (7, ..=8) => 13,
        (7, _) => 14,
        (8, _) => 15,
        (9..=10, _) => 16,
        (11..=15, _) => 17,
        (16..=30, _) => 18,
        _ => 19,
    }
}

/// What `Chances::next_start` is over: whether he has relieved since, the share of his team's games he has started and
/// ESPN's.
pub fn turn_facts(form: &Form, espn: f64) -> [f64; 3] {
    [f64::from(form.relieved()), form.shares(Job::Start)[2], espn]
}
