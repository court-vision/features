//! What a player is expected to do in a week's game, if he plays it.
//!
//! Three steps, each a straight line through a few numbers (`coefficients`):
//!
//! - **The team's day** (`Day`): how often it throws and runs and how far that gets it, from what it has been
//!   doing, what the opponent has been allowing, and the betting line, which knows most of it.
//! - **His share** of the throws, carries and targets: from his recent weeks and his longer record, his snaps, his
//!   place on the depth chart, and what the teammates who are missing leave behind.
//! - **What he makes of them**: his own rate for each stat, leaned hard on the position's (a season of
//!   touchdowns says little), sized by the day the team is expected to have.
//!
//! Then ESPN's own projection is taken for a part of each stat, where there is one. It knows things no
//! table here does, a coach's word on a workload above all, and the two together miss by less than either.
//!
//! A kicker and a defense are simpler: their own averages and the opponent's, and the betting line.
//!
//! What was tried and says nothing more: where on the field the throws and carries come (expected
//! touchdowns from play-by-play), and trees over the same numbers in place of straight lines.

use crate::coefficients::{Coefficients, Role, Yield, RANKS};
use crate::history::{
    Seen, Side, Tally, TEAM_ATT, TEAM_FG, TEAM_PASS_TD, TEAM_PASS_YDS, TEAM_POINTS, TEAM_RUSH, TEAM_RUSH_TD,
    TEAM_RUSH_YDS, TEAM_TARGETS,
};
use crate::stats::*;

/// What a player's chances are counted in: the team's throws, carries and targets.
pub const THROWS: usize = 0;
pub const CARRIES: usize = 1;
pub const THROWN_TO: usize = 2;
const CHANCE_STATS: [usize; 3] = [PASS_ATT, RUSH_ATT, TARGETS];
/// A usual game's worth of each: what a player's sums are weighed against.
const A_GAME: [f64; 3] = [34.0, 27.0, 34.0];

/// The points a team is expected to score when nothing says more.
const USUAL_POINTS: f64 = 22.0;

/// The game as the betting line and the schedule have it, from one team's side.
#[derive(Clone, Copy, Debug)]
pub struct Matchup {
    pub home: bool,
    /// Under a roof.
    pub indoors: bool,
    /// Points it is favored by, and points it and the opponent are expected to score.
    pub spread: f64,
    pub points: f64,
    pub opponent_points: f64,
}

impl Matchup {
    /// `spread` is the points this team is favored by. With no betting line, what the two teams' averages say.
    pub fn of(home: bool, indoors: bool, line: Option<(f64, f64)>, side: &Side, c: &Coefficients) -> Matchup {
        let (points, opponent_points) = match line {
            Some((spread, total)) => ((total + spread) / 2.0, (total - spread) / 2.0),
            None if c.implied.by.is_empty() => (USUAL_POINTS, USUAL_POINTS),
            None => {
                let of = |offense: f64, allowed: f64, home: bool| c.implied.of(&[offense, allowed, f64::from(home)]);
                (
                    of(side.offense[TEAM_POINTS], side.allowed[TEAM_POINTS], home),
                    of(side.faces[TEAM_POINTS], side.allows[TEAM_POINTS], !home),
                )
            }
        };
        Matchup { home, indoors, spread: points - opponent_points, points, opponent_points }
    }
}

/// What the team's day is worked out from, for one of its numbers.
pub fn team_facts(at: usize, side: &Side, game: &Matchup) -> Vec<f64> {
    vec![
        side.offense[at],
        side.allowed[at],
        game.points,
        game.spread,
        f64::from(game.home),
        side.offense[TEAM_ATT],
        side.offense[TEAM_RUSH],
    ]
}

/// The numbers of the team's day that a player's line reads.
pub const TEAM_DAY: [usize; 7] =
    [TEAM_ATT, TEAM_RUSH, TEAM_TARGETS, TEAM_PASS_YDS, TEAM_PASS_TD, TEAM_RUSH_YDS, TEAM_RUSH_TD];

/// The team's day: its throws, carries and targets, and how it is expected to do beside the league.
#[derive(Clone, Copy, Debug)]
pub struct Day {
    pub chances: [f64; 3],
    pub pass_yds: f64,
    pub pass_td: f64,
    pub rush_yds: f64,
    pub rush_td: f64,
}

impl Day {
    pub fn of(side: &Side, game: &Matchup, c: &Coefficients) -> Day {
        let get = |at: usize| {
            let line = c.team.get(at).and_then(Option::as_ref);
            line.map_or(side.offense[at], |l| l.of(&team_facts(at, side, game))).max(0.1)
        };
        // against a usual team's: yards per throw and carry, touchdowns a game
        Day {
            chances: [get(TEAM_ATT), get(TEAM_RUSH), get(TEAM_TARGETS)],
            pass_yds: get(TEAM_PASS_YDS) / get(TEAM_ATT) / 6.6,
            pass_td: get(TEAM_PASS_TD) / 1.45,
            rush_yds: get(TEAM_RUSH_YDS) / get(TEAM_RUSH) / 4.3,
            rush_td: get(TEAM_RUSH_TD) / 0.85,
        }
    }
}

/// What is said of him this week, beside what he has done.
#[derive(Clone, Copy, Debug, Default)]
pub struct Said {
    /// His place on the depth chart, 1 first; 6 for lower, or not on it.
    pub rank: usize,
    pub questionable: bool,
    /// He sat out practice.
    pub sat_out: bool,
    /// The one of his position who starts: a team has one quarterback, and one kicker.
    pub starter: bool,
    pub age: f64,
    /// The overall pick he was drafted with; past the last for nobody's.
    pub pick: f64,
    pub rookie: bool,
}

/// What the missing teammates leave, as shares of the team's targets and carries: by backs, receivers and tight
/// ends.
#[derive(Clone, Copy, Debug, Default)]
pub struct Vacated {
    pub targets: [f64; 3],
    pub carries: [f64; 3],
}

impl Vacated {
    pub fn plus(&self, other: &Vacated) -> Vacated {
        let add = |a: &[f64; 3], b: &[f64; 3]| std::array::from_fn(|i| a[i] + b[i]);
        Vacated { targets: add(&self.targets, &other.targets), carries: add(&self.carries, &other.carries) }
    }

    pub fn less(&self, other: &Vacated) -> Vacated {
        let take = |a: &[f64; 3], b: &[f64; 3]| std::array::from_fn(|i| (a[i] - b[i]).max(0.0));
        Vacated { targets: take(&self.targets, &other.targets), carries: take(&self.carries, &other.carries) }
    }
}

/// The share of the team's targets or carries that a missing player leaves behind. One gone for two months
/// leaves nothing: his team has long filled it.
pub fn leaves(seen: &Seen, chance_stat: usize) -> f64 {
    let lately = (1.0 - seen.missed as f64 / 8.0).clamp(0.0, 1.0);
    share_of(&seen.slow, chance_stat).unwrap_or(0.0) * lately
}

fn share_of(tally: &Tally, of: usize) -> Option<f64> {
    (tally.of[of] > 0.0).then(|| tally.line[CHANCE_STATS[of]] / tally.of[of])
}

/// The numbers his share of a chance stat is worked out from.
pub fn share_facts(seen: &Seen, said: &Said, gone: &Vacated, of: usize, usual: &[f64; RANKS]) -> Vec<f64> {
    let first = f64::from(said.rank == 1);
    let prior = usual[said.rank.clamp(1, RANKS) - 1];
    // his sums, leaned on what his place on the depth chart usually gets by a game or two
    let blend = |tally: &Tally, games: f64| {
        let pad = games * A_GAME[of];
        (tally.line[CHANCE_STATS[of]] + pad * prior) / (tally.of[of] + pad)
    };
    let (fast, slow, long) = (blend(&seen.fast, 1.0), blend(&seen.slow, 1.5), blend(&seen.rates, 2.0));
    let questionable = f64::from(said.questionable);
    if seen.position == Position::Qb {
        let starts = f64::from(said.starter);
        return vec![
            starts,
            starts * fast,
            starts * slow,
            starts * long,
            fast,
            long,
            (1.0 - starts) * first,
            (1.0 - starts) * f64::from(said.rank == 2),
            starts * seen.slow.games.min(8.0),
            starts * questionable,
            starts * f64::from(said.rookie),
            starts * said.pick.max(1.0).ln(),
        ];
    }
    let usually = if seen.fast.games > 0.0 { seen.fast.snaps / seen.fast.games } else { 2.0 * prior };
    let missed = seen.missed.min(8) as f64;
    let mut x = vec![
        questionable * fast,
        f64::from(said.sat_out) * fast,
        prior,
        fast,
        slow,
        seen.snap.unwrap_or(usually),
        usually,
        first,
        said.pick.max(1.0).ln() * (-seen.slow.games / 6.0).exp(),
        f64::from(said.rookie),
        missed,
        if missed >= 3.0 { fast } else { 0.0 },
        said.age,
    ];
    if of == THROWN_TO {
        x.extend(gone.targets);
    } else {
        x.push(gone.carries[0]);
    }
    x
}

/// Which chances a position gets a share of.
pub fn gets(position: Position) -> &'static [usize] {
    match position {
        Position::Qb => &[THROWS, CARRIES],
        Position::Rb | Position::Wr | Position::Te => &[CARRIES, THROWN_TO],
        Position::K | Position::Dst => &[],
    }
}

/// How a stat comes: the chances it comes from, how many of them his own rate is held against, and which
/// part of the team's day sizes it.
#[derive(Clone, Copy, Debug)]
pub struct Comes {
    pub stat: usize,
    from: From,
    pad: f64,
    sized: fn(&Day) -> Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum From {
    Throws,
    Carries,
    Targets,
    /// Every time he has the ball: what fumbles and the like come of.
    Touches,
}

const fn comes(stat: usize, from: From, pad: f64, sized: fn(&Day) -> Option<f64>) -> Comes {
    Comes { stat, from, pad, sized }
}

const THROWING: [Comes; 5] = [
    comes(PASS_ATT, From::Throws, 0.0, |_| None),
    comes(PASS_CMP, From::Throws, 150.0, |_| None),
    comes(PASS_YDS, From::Throws, 200.0, |d| Some(d.pass_yds)),
    comes(PASS_TD, From::Throws, 300.0, |d| Some(d.pass_td)),
    comes(PASS_INT, From::Throws, 500.0, |_| None),
];
const SACKS: Comes = comes(SACKED, From::Throws, 200.0, |_| None);
const RUNNING: [Comes; 3] = [
    comes(RUSH_ATT, From::Carries, 0.0, |_| None),
    comes(RUSH_YDS, From::Carries, 100.0, |d| Some(d.rush_yds)),
    comes(RUSH_TD, From::Carries, 120.0, |d| Some(d.rush_td)),
];
const CATCHING: [Comes; 4] = [
    comes(TARGETS, From::Targets, 0.0, |_| None),
    comes(REC, From::Targets, 60.0, |_| None),
    comes(REC_YDS, From::Targets, 80.0, |d| Some(d.pass_yds)),
    comes(REC_TD, From::Targets, 150.0, |d| Some(d.pass_td)),
];
/// Rare enough that nobody has a rate of his own but for the fumbles.
const RARE: [Comes; 5] = [
    comes(FUM_LOST, From::Touches, 150.0, |_| None),
    comes(PASS_2PT, From::Touches, 5000.0, |_| None),
    comes(RUSH_2PT, From::Touches, 5000.0, |_| None),
    comes(REC_2PT, From::Touches, 5000.0, |_| None),
    comes(FUM_TD, From::Touches, 5000.0, |_| None),
];
/// Returns are a job of their own: his average a game, whatever his part in the offense.
pub const RETURNS: [usize; 2] = [RET_TD, RET_YDS];

/// The stats a position's line is made of, as they come.
pub fn made_of(position: Position) -> Vec<Comes> {
    let own: Vec<Comes> = match position {
        Position::Qb => THROWING.into_iter().chain([SACKS]).chain(RUNNING).collect(),
        Position::Rb | Position::Wr | Position::Te => RUNNING.into_iter().chain(CATCHING).collect(),
        Position::K | Position::Dst => return Vec::new(),
    };
    own.into_iter().chain(RARE).collect()
}

fn touches(throws: f64, carries: f64, targets: f64) -> f64 {
    carries + 0.65 * targets + 0.4 * throws
}

impl Comes {
    /// His chances of it in some sums.
    pub fn chances(&self, line: &Line) -> f64 {
        let (throws, carries, targets) = (line[PASS_ATT], line[RUSH_ATT], line[TARGETS]);
        match self.from {
            From::Throws => throws,
            From::Carries => carries,
            From::Targets => targets,
            From::Touches => touches(throws, carries, targets),
        }
    }

    /// The numbers the stat is worked out from: his chances this week at the position's rate and at his own, and
    /// both again sized by the team's day.
    pub fn yields(&self, chances: &[f64; 3], rates: &Tally, day: &Day, usual: f64) -> Vec<f64> {
        let n = match self.from {
            From::Throws => chances[THROWS],
            From::Carries => chances[CARRIES],
            From::Targets => chances[THROWN_TO],
            From::Touches => touches(chances[THROWS], chances[CARRIES], chances[THROWN_TO]),
        };
        if self.pad == 0.0 {
            return vec![n];
        }
        let own = (rates.line[self.stat] + self.pad * usual) / (self.chances(&rates.line) + self.pad);
        let (usual, own) = (n * usual, n * own);
        match (self.sized)(day) {
            Some(size) => vec![usual, own, usual * size, own * size],
            None => vec![usual, own],
        }
    }
}

/// The chances he gets: his share of the team's.
pub fn chances(seen: &Seen, said: &Said, gone: &Vacated, day: &Day, role: &Role) -> [f64; 3] {
    let mut out = [0.0; 3];
    for &of in gets(seen.position) {
        if let Some(line) = &role.shares[of] {
            let share = line.of(&share_facts(seen, said, gone, of, &role.usual[of])).clamp(0.0, 1.0);
            out[of] = share * day.chances[of];
        }
    }
    out
}

/// The line of a player on offense if he plays, before ESPN's word.
pub fn offense(seen: &Seen, said: &Said, gone: &Vacated, day: &Day, role: &Role) -> Line {
    let chances = chances(seen, said, gone, day, role);
    let mut line = [0.0; N];
    for comes in made_of(seen.position) {
        if let Some(Yield { rate, line: fitted, .. }) = role.yields.get(KEYS[comes.stat]) {
            line[comes.stat] = fitted.of(&comes.yields(&chances, &seen.rates, day, *rate)).max(0.0);
        }
    }
    for stat in RETURNS {
        line[stat] = seen.slow.line[stat] / (seen.slow.games + 4.0);
    }
    line
}

/// The line with ESPN's projection taken for its part.
pub fn with_espn(mut line: Line, espn: &Line, role: &Role) -> Line {
    for (stat, key) in KEYS.iter().enumerate() {
        if let Some(y) = role.yields.get(*key) {
            line[stat] += y.espn * (espn[stat] - line[stat]);
        }
    }
    line
}

pub const KICKS: [usize; 6] = [FG_0_39, FG_40_49, FG_50, FG_MISS, PAT, PAT_MISS];
/// Games of the usual kicker's that his own are leaned on.
const KICKER_PAD: f64 = 12.0;

pub fn kicker_facts(stat: usize, seen: &Seen, side: &Side, game: &Matchup, usual: f64) -> Vec<f64> {
    vec![
        game.points,
        game.spread,
        side.offense[TEAM_FG],
        side.allowed[TEAM_FG],
        side.offense[TEAM_PASS_TD] + side.offense[TEAM_RUSH_TD],
        (seen.rates.line[stat] + KICKER_PAD * usual) / (seen.rates.games + KICKER_PAD),
        f64::from(game.home),
        f64::from(game.indoors),
    ]
}

pub fn kicker(seen: &Seen, side: &Side, game: &Matchup, c: &Coefficients) -> Line {
    let mut line = [0.0; N];
    for stat in KICKS {
        let usual = c.kicking.usual.get(KEYS[stat]).copied().unwrap_or(0.0);
        if let Some(fitted) = c.kicking.lines.get(KEYS[stat]) {
            line[stat] = fitted.of(&kicker_facts(stat, seen, side, game, usual)).max(0.0);
        }
    }
    line
}

pub const DEFENDS: [usize; 9] =
    [DEF_SACK, DEF_INT, DEF_FUM_REC, DEF_FF, DEF_BLOCK, DEF_SAFETY, DEF_TD, PTS_ALLOWED, YDS_ALLOWED];

pub fn defense_facts(stat: usize, side: &Side, game: &Matchup) -> Vec<f64> {
    vec![side.defense[stat], side.given[stat], game.opponent_points, game.spread, f64::from(game.home)]
}

pub fn defense(side: &Side, game: &Matchup, c: &Coefficients) -> Line {
    let mut line = [0.0; N];
    for stat in DEFENDS {
        if let Some(fitted) = c.defending.lines.get(KEYS[stat]) {
            line[stat] = fitted.of(&defense_facts(stat, side, game)).max(0.0);
        }
    }
    line
}
