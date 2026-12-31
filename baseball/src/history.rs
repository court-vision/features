//! What a player has been doing: how often his team has had him lately (`Form`), and what he does when he plays
//! (`Record`).

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::NaiveDate;

use crate::facts::{Facts, Game, PlayerGame, FINAL};
use crate::stats::{Kind, Line, GS, N, OUTS, PITCHES};

/// What a game is to a player: a hitter's, or one of a pitcher's two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Hit,
    Relieve,
    Start,
}

impl Job {
    pub const ALL: [Job; 3] = [Job::Hit, Job::Relieve, Job::Start];

    pub fn key(self) -> &'static str {
        ["hit", "relieve", "start"][self as usize]
    }

    pub fn kind(self) -> Kind {
        match self {
            Job::Hit => Kind::Hitter,
            Job::Relieve | Job::Start => Kind::Pitcher,
        }
    }

    /// What a game with this line was to him.
    pub fn of(kind: Kind, line: &[f32; N]) -> Job {
        match kind {
            Kind::Hitter => Job::Hit,
            Kind::Pitcher if line[GS] > 0.0 => Job::Start,
            Kind::Pitcher => Job::Relieve,
        }
    }

    /// Which of his kind's jobs it is.
    fn place(self) -> usize {
        usize::from(self == Job::Start)
    }
}

/// How fast the games behind him count for less, in games of his team: each half as much after so many.
const FADES: [f64; 3] = [3.0, 10.0, 30.0];

/// How his team has used him this season, game by game of the team's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Form {
    /// The team's games since his first of the season, that one included. 0: he hasn't played yet.
    pub games: usize,
    /// Those since he last played.
    pub missed: usize,
    pub last: Option<NaiveDate>,
    /// His last start: how many games ago of the next one, and its day.
    pub start: Option<(usize, NaiveDate)>,
    /// The same of the last time he came in from the bullpen.
    pub relief: Option<usize>,
    weight: [f64; 3],
    work: [[f64; 3]; 2],
    /// The pitches of the last days he pitched.
    pitches: [Option<(NaiveDate, f64)>; 3],
}

impl Form {
    /// One more game of his team's, and what he did in it.
    pub fn step(&mut self, day: NaiveDate, did: Option<(Job, &[f32; N])>) {
        if self.games == 0 && did.is_none() {
            return;
        }
        self.games += 1;
        for (i, fade) in FADES.iter().enumerate() {
            let keep = 0.5f64.powf(1.0 / fade);
            self.weight[i] = self.weight[i] * keep + 1.0;
            self.work.iter_mut().for_each(|w| w[i] *= keep);
        }
        self.missed += 1;
        self.start = self.start.map(|(ago, on)| (ago + 1, on));
        self.relief = self.relief.map(|ago| ago + 1);
        let Some((job, line)) = did else { return };
        self.work[job.place()].iter_mut().for_each(|w| *w += 1.0);
        (self.missed, self.last) = (0, Some(day));
        match job {
            Job::Hit => return,
            Job::Relieve => self.relief = Some(1),
            Job::Start => self.start = Some((1, day)),
        }
        self.pitches = [Some((day, f64::from(line[PITCHES]))), self.pitches[0], self.pitches[1]];
    }

    /// The share of his team's games he has had this job in, by each of `FADES`.
    pub fn shares(&self, job: Job) -> [f64; 3] {
        std::array::from_fn(|i| self.work[job.place()][i] / self.weight[i].max(1e-9))
    }

    /// Whether he has come in from the bullpen since he last started.
    pub fn relieved(&self) -> bool {
        match (self.relief, self.start) {
            (Some(relief), Some((start, _))) => relief < start,
            (relief, _) => relief.is_some(),
        }
    }

    /// The pitches he threw `n` days before `day`.
    pub fn pitches(&self, day: NaiveDate, n: i64) -> f64 {
        self.pitches.iter().flatten().filter(|(on, _)| (day - *on).num_days() == n).map(|(_, thrown)| thrown).sum()
    }
}

/// How fast a game counts for less in his record, in days: half as much after so many. Each stat has the one that
/// foretells it best.
pub const LIVES: [f64; 6] = [15.0, 30.0, 60.0, 120.0, 240.0, 480.0];

/// What he has done, the newest counting most.
#[derive(Clone, Debug, Default)]
pub struct Record {
    until: Option<NaiveDate>,
    fading: [Faded; LIVES.len()],
}

/// The sums at one speed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Faded {
    /// How often he came to bat, or the batters he faced.
    pub chances: f64,
    /// Each stat, measured by what the league did as often (`Levels`).
    pub counts: Line,
    /// By job (`Job::place`): how many games, and what he did in them.
    games: [f64; 2],
    did: [Line; 2],
}

impl Faded {
    pub fn games(&self, job: Job) -> f64 {
        self.games[job.place()]
    }

    pub fn did(&self, job: Job) -> &Line {
        &self.did[job.place()]
    }
}

impl Record {
    /// Everything he had done before `day`, as it counts on it.
    pub fn on(&self, day: NaiveDate) -> [Faded; LIVES.len()] {
        let Some(until) = self.until else { return self.fading };
        let gone = (day - until).num_days().max(0) as f64;
        let mut out = self.fading;
        for (faded, life) in out.iter_mut().zip(LIVES) {
            let keep = 0.5f64.powf(gone / life);
            faded.chances *= keep;
            faded.counts.iter_mut().for_each(|c| *c *= keep);
            faded.games.iter_mut().for_each(|g| *g *= keep);
            faded.did.iter_mut().flatten().for_each(|d| *d *= keep);
        }
        out
    }

    /// One more game, no earlier than the last. `level` is what the league did per chance that season.
    pub fn take(&mut self, day: NaiveDate, kind: Kind, line: &[f32; N], level: &Line) {
        self.fading = self.on(day);
        self.until = Some(day);
        let (chances, job) = (f64::from(line[kind.chances()]), Job::of(kind, line));
        for faded in &mut self.fading {
            faded.chances += chances;
            faded.games[job.place()] += 1.0;
            for i in 0..N {
                let did = f64::from(line[i]);
                faded.did[job.place()][i] += did;
                if level[i] > 0.0 {
                    faded.counts[i] += did / level[i];
                }
            }
        }
    }
}

/// What the league does per chance, each season: a ball that flies one year and not the next changes every
/// hitter's homers, so his are counted as so many times the league's.
#[derive(Clone, Debug, Default)]
pub struct Levels(BTreeMap<(i16, usize), Line>);

/// A season under way starts at the level of the one before, held as firmly as this many chances: a week's.
const HOLD_LEVEL: f64 = 20_000.0;

impl Levels {
    fn of(counted: &BTreeMap<(i16, usize), Line>) -> Levels {
        let mut out: BTreeMap<(i16, usize), Line> = BTreeMap::new();
        for ((season, kind), sum) in counted {
            let chances = sum[Kind::ALL[*kind].chances()];
            let before = out.get(&(season - 1, *kind)).copied();
            let hold = before.map_or(0.0, |_| HOLD_LEVEL);
            let before = before.unwrap_or_default();
            let level = std::array::from_fn(|i| (sum[i] + hold * before[i]) / (chances + hold).max(1.0));
            out.insert((*season, *kind), level);
        }
        Levels(out)
    }

    /// The season's, or the last one's before it. None: no season has been read.
    pub fn on(&self, season: i16, kind: Kind) -> Option<Line> {
        let of_kind = |(&(_, its), level): (&(i16, usize), &Line)| (its == kind as usize).then_some(*level);
        self.0.range(..=(season, usize::MAX)).rev().find_map(of_kind)
    }
}

/// One game of a player's.
#[derive(Clone, Copy, Debug)]
pub struct Did<'a> {
    pub season: i16,
    pub team: &'a str,
    /// Which of the team's games of the season it was.
    pub at: usize,
    pub day: NaiveDate,
    pub line: &'a [f32; N],
}

/// The games behind us, by team and by player.
pub struct Past<'a> {
    /// The days of each team's games by season, in order.
    pub played: HashMap<&'a str, HashMap<i16, Vec<NaiveDate>>>,
    /// Each player's by kind, in order.
    pub did: HashMap<(i64, Kind), Vec<Did<'a>>>,
    pub levels: Levels,
}

/// A team's games in the order they are played.
pub fn in_order(games: &mut [&Game]) {
    games.sort_by_key(|g| (g.day, g.starts_at, g.id));
}

impl<'a> Past<'a> {
    pub fn of(facts: &'a Facts) -> Past<'a> {
        // four games of 2019 and 2020 that never began have lines all the same, with nobody put out
        let mut began: HashSet<i64> = HashSet::new();
        for row in &facts.player_games {
            if row.line.of(Kind::Pitcher).is_some_and(|line| line[OUTS] > 0.0) {
                began.insert(row.game_id);
            }
        }
        let mut games: Vec<&Game> = facts.games.iter().filter(|g| g.status == FINAL && began.contains(&g.id)).collect();
        in_order(&mut games);
        let mut played: HashMap<&str, HashMap<i16, Vec<NaiveDate>>> = HashMap::new();
        let mut places: HashMap<(i64, &str), (usize, &Game)> = HashMap::new();
        for game in games {
            for team in [&game.home_team, &game.away_team] {
                let days = played.entry(team).or_default().entry(game.season).or_default();
                places.insert((game.id, team), (days.len(), game));
                days.push(game.day);
            }
        }
        let kinds: HashMap<i64, Vec<Kind>> = facts.players.iter().map(|p| (p.id, p.kinds().collect())).collect();
        let mut did: HashMap<(i64, Kind), Vec<Did>> = HashMap::new();
        let mut counted: BTreeMap<(i16, usize), Line> = BTreeMap::new();
        for PlayerGame { player_id, game_id, team, line } in &facts.player_games {
            let (Some(kinds), Some(&(at, game))) = (kinds.get(player_id), places.get(&(*game_id, team.as_str())))
            else {
                continue;
            };
            for kind in kinds {
                let Some(line) = line.of(*kind) else { continue };
                let one = Did { season: game.season, team, at, day: game.day, line };
                did.entry((*player_id, *kind)).or_default().push(one);
                let sum = counted.entry((game.season, *kind as usize)).or_default();
                sum.iter_mut().zip(line).for_each(|(sum, n)| *sum += f64::from(*n));
            }
        }
        did.values_mut().for_each(|his| his.sort_by_key(|one| (one.season, one.day, one.at)));
        Past { played, did, levels: Levels::of(&counted) }
    }

    /// The games of his team he could have been in this season, in order, with what he did in each: from its first game
    /// for one who hasn't played. One who changed teams has the first's up to his last for it, then the second's from his
    /// first for it.
    pub fn season(&self, season: i16, his: &[Did<'a>], team: &str) -> Vec<(NaiveDate, Option<Did<'a>>)> {
        let his: Vec<&Did> = his.iter().filter(|one| one.season == season).collect();
        let days = |team: &str| -> &[NaiveDate] {
            let its = self.played.get(team).and_then(|seasons| seasons.get(&season));
            its.map_or(&[], Vec::as_slice)
        };
        let mut out = Vec::new();
        for (i, one) in his.iter().enumerate() {
            let from = match i.checked_sub(1).map(|before| his[before]) {
                None => 0,
                Some(before) if before.team == one.team => before.at + 1,
                Some(_) => one.at,
            };
            out.extend(days(one.team)[from.min(one.at)..one.at].iter().map(|day| (*day, None)));
            out.push((one.day, Some(**one)));
        }
        let its = days(team);
        let later = match his.last() {
            None => its,
            // by the game and not by its day, which may have had a second one
            Some(last) if last.team == team => &its[last.at + 1..],
            Some(last) => &its[its.partition_point(|day| *day <= last.day)..],
        };
        out.extend(later.iter().map(|day| (*day, None)));
        out
    }
}
