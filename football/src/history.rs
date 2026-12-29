//! What the weeks so far say of every player and team, kept as running sums that forget.
//!
//! The walk goes through the weeks in order. Before a week it is asked what was known (`History::seen`, `History::side`), and
//! after it takes in what happened (`History::take`). A fit and a live price ask the same questions of the
//! same sums, so what was fitted is what is served.
//!
//! A game counts for less the more he has played since, for less again once a season turns, and a role for
//! less once he changes teams. Three memories are kept of a player, because three things about him move at
//! three speeds: his role of the last few weeks (`fast`), his role in general (`slow`), and what he does with
//! a ball thrown to him (`rates`), which takes years to know.

use std::collections::{BTreeMap, HashMap};

use crate::facts::{Facts, Game, PlayerWeek, WeekReport, FINAL};
use crate::stats::{self, Line, Position, N};

/// What a game still counts after one more (`game`), after a season turns (`season`), and once he is on another
/// team (`team`).
#[derive(Clone, Copy, Debug)]
pub struct Memory {
    pub game: f64,
    pub season: f64,
    pub team: f64,
}

// Chosen by hand among neighbors that came out alike: on 2020 to 2026 none of them moved the typical miss by
// more than 0.2%.
const FAST: Memory = Memory { game: 0.80, season: 0.60, team: 0.35 };
const SLOW: Memory = Memory { game: 0.93, season: 0.80, team: 0.60 };
const RATES: Memory = Memory { game: 0.98, season: 0.85, team: 0.95 };
const OFFENSE: Memory = Memory { game: 0.90, season: 0.55, team: 1.0 };
const DEFENSE: Memory = Memory { game: 0.92, season: 0.80, team: 1.0 };
/// Games of last season's average that a team's sums start with.
const TEAM_PAD: f64 = 4.0;
/// As many for a defense, whose turnovers say little from one game to the next.
const DEFENSE_PAD: f64 = 6.0;

/// What a team's offense does in a game, or lets the other do.
pub const TEAM_ATT: usize = 0;
pub const TEAM_RUSH: usize = 1;
pub const TEAM_TARGETS: usize = 2;
pub const TEAM_PASS_YDS: usize = 3;
pub const TEAM_PASS_TD: usize = 4;
pub const TEAM_RUSH_YDS: usize = 5;
pub const TEAM_RUSH_TD: usize = 6;
pub const TEAM_POINTS: usize = 7;
pub const TEAM_FG: usize = 8;
pub const T: usize = 9;
pub type TeamLine = [f64; T];

/// Running sums over his games.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tally {
    pub games: f64,
    pub line: Line,
    /// His team's throws, carries and targets in those games.
    pub of: [f64; 3],
    pub snaps: f64,
}

impl Default for Tally {
    fn default() -> Self {
        Tally { games: 0.0, line: [0.0; N], of: [0.0; 3], snaps: 0.0 }
    }
}

impl Tally {
    fn fade(&mut self, by: f64) {
        self.games *= by;
        self.line.iter_mut().for_each(|v| *v *= by);
        self.of.iter_mut().for_each(|v| *v *= by);
        self.snaps *= by;
    }
}

#[derive(Clone, Debug, Default)]
struct PlayerPast {
    season: i16,
    /// The week of his last game, in `season`.
    week: i16,
    team: String,
    fast: Tally,
    slow: Tally,
    rates: Tally,
    snap: Option<f64>,
}

impl PlayerPast {
    /// The three memories as they stand for a week of `season` with `team`.
    fn at(&self, season: i16, team: &str) -> [Tally; 3] {
        let turned = (season - self.season).clamp(0, 3) as i32;
        let fade = |t: &Tally, m: Memory| {
            let mut t = *t;
            t.fade(m.season.powi(turned) * if self.team == team { 1.0 } else { m.team });
            t
        };
        [fade(&self.fast, FAST), fade(&self.slow, SLOW), fade(&self.rates, RATES)]
    }
}

#[derive(Clone, Copy, Debug)]
struct Average<const K: usize> {
    games: f64,
    sum: [f64; K],
}

impl<const K: usize> Default for Average<K> {
    fn default() -> Self {
        Average { games: 0.0, sum: [0.0; K] }
    }
}

impl<const K: usize> Average<K> {
    fn take(&mut self, m: Memory, seasons: i32, line: &[f64; K]) {
        let fade = m.game * m.season.powi(seasons);
        self.games = self.games * fade + 1.0;
        self.sum.iter_mut().zip(line).for_each(|(s, v)| *s = *s * fade + v);
    }

    fn read(&self, m: Memory, seasons: i32, pad: f64, league: &[f64; K]) -> [f64; K] {
        let fade = m.season.powi(seasons);
        std::array::from_fn(|i| (self.sum[i] * fade + pad * league[i]) / (self.games * fade + pad))
    }
}

#[derive(Clone, Debug, Default)]
struct TeamPast {
    season: i16,
    /// The weeks it has played this season.
    weeks: Vec<i16>,
    /// What its offense does, and what it lets the other's do.
    offense: Average<T>,
    against: Average<T>,
    /// What its defense does, and what the other's does to its offense.
    defense: Average<N>,
    given: Average<N>,
}

/// The league's average game: of last season's once there is one, else of the season so far.
#[derive(Clone, Copy, Debug)]
struct League {
    games: f64,
    offense: TeamLine,
    defense: Line,
}

impl Default for League {
    fn default() -> Self {
        League { games: 0.0, offense: [0.0; T], defense: [0.0; N] }
    }
}

impl League {
    fn average(&self) -> (TeamLine, Line) {
        let n = self.games.max(1.0);
        (self.offense.map(|v| v / n), self.defense.map(|v| v / n))
    }
}

/// One player before a week's game.
#[derive(Clone, Debug)]
pub struct Seen {
    pub player_id: i64,
    pub position: Position,
    pub team: String,
    pub fast: Tally,
    pub slow: Tally,
    pub rates: Tally,
    /// His share of the snaps in his last game.
    pub snap: Option<f64>,
    /// His team's games this season since his last one.
    pub missed: usize,
    /// Whether he has played this season.
    pub played: bool,
}

/// One team before a week's game: what the two sides have been doing.
#[derive(Clone, Copy, Debug)]
pub struct Side {
    /// Its own offense, and what the opponent lets offenses do.
    pub offense: TeamLine,
    pub allowed: TeamLine,
    /// Its own defense, and what the opponent lets defenses do.
    pub defense: Line,
    pub given: Line,
    /// What the opponent's offense does, and what its own defense allows.
    pub faces: TeamLine,
    pub allows: TeamLine,
}

/// A week's facts together.
#[derive(Clone, Debug, Default)]
pub struct Week<'a> {
    pub games: Vec<&'a Game>,
    pub did: Vec<&'a PlayerWeek>,
    pub reports: Vec<&'a WeekReport>,
}

/// The facts by week, in order.
pub fn weeks(facts: &Facts) -> BTreeMap<(i16, i16), Week<'_>> {
    let mut out: BTreeMap<(i16, i16), Week<'_>> = BTreeMap::new();
    for g in &facts.games {
        out.entry((g.season, g.week)).or_default().games.push(g);
    }
    for d in facts.player_weeks.iter().filter(|d| d.is_final && d.on_the_field()) {
        out.entry((d.season, d.week)).or_default().did.push(d);
    }
    for r in &facts.week_reports {
        out.entry((r.season, r.week)).or_default().reports.push(r);
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct History {
    players: HashMap<i64, PlayerPast>,
    teams: HashMap<String, TeamPast>,
    season: i16,
    this: League,
    last: Option<League>,
}

impl History {
    /// What is known of a player for a week of `season`, on `team`.
    pub fn seen(&self, player_id: i64, position: Position, season: i16, team: &str) -> Seen {
        let past = self.players.get(&player_id);
        let [fast, slow, rates] = past.map_or_else(Default::default, |p| p.at(season, team));
        let played = past.is_some_and(|p| p.season == season);
        let since = past.filter(|_| played).map_or(0, |p| p.week);
        let missed = self
            .teams
            .get(team)
            .filter(|t| t.season == season)
            .map_or(0, |t| t.weeks.iter().filter(|w| **w > since).count());
        Seen {
            player_id,
            position,
            team: team.to_string(),
            fast,
            slow,
            rates,
            snap: past.and_then(|p| p.snap),
            missed,
            played,
        }
    }

    /// What a team and its opponent have been doing.
    pub fn side(&self, team: &str, opponent: &str, season: i16) -> Side {
        // the last whole season: the one read until now, when no week of `season` has been taken in
        let whole = if season > self.season && self.this.games > 0.0 { None } else { self.last.as_ref() };
        let (league_offense, league_defense) = whole.unwrap_or(&self.this).average();
        let none = TeamPast::default();
        let (us, them) = (self.teams.get(team).unwrap_or(&none), self.teams.get(opponent).unwrap_or(&none));
        let turned = |t: &TeamPast| (season - t.season).clamp(0, 3) as i32;
        let off = |a: &Average<T>, t: &TeamPast| a.read(OFFENSE, turned(t), TEAM_PAD, &league_offense);
        let def = |a: &Average<N>, t: &TeamPast| a.read(DEFENSE, turned(t), DEFENSE_PAD, &league_defense);
        Side {
            offense: off(&us.offense, us),
            allowed: off(&them.against, them),
            defense: def(&us.defense, us),
            given: def(&them.given, them),
            faces: off(&them.offense, them),
            allows: off(&us.against, us),
        }
    }

    /// Take in a week that was played.
    pub fn take(&mut self, season: i16, week: i16, facts: &Week) {
        if season != self.season {
            if self.this.games > 0.0 {
                self.last = Some(self.this);
            }
            self.season = season;
            self.this = League::default();
        }
        // a game that is over and whose stats aren't in yet says nothing: it is taken in by the build after them
        let mut teams = team_lines(facts);
        teams.retain(|_, line| line[TEAM_ATT] + line[TEAM_RUSH] > 0.0);
        for d in &facts.did {
            // a kicker's or a returner's game says nothing of a role on offense, but his own stats count
            let Some(of) = teams.get(d.team.as_str()) else { continue };
            let line = d.line.0;
            let past = self.players.entry(d.player_id).or_default();
            let turned = past.at(season, &d.team);
            for (tally, (memory, now)) in [&mut past.fast, &mut past.slow, &mut past.rates]
                .into_iter()
                .zip([FAST, SLOW, RATES].into_iter().zip(turned))
            {
                *tally = now;
                tally.fade(memory.game);
                tally.games += 1.0;
                tally.line.iter_mut().zip(&line).for_each(|(s, v)| *s += v);
                tally.of.iter_mut().zip(&of[TEAM_ATT..=TEAM_TARGETS]).for_each(|(s, v)| *s += v);
                tally.snaps += d.snap_share.unwrap_or(0.0);
            }
            (past.season, past.week, past.snap) = (season, week, d.snap_share);
            past.team = d.team.clone();
        }
        let defenses: HashMap<&str, Line> = facts
            .did
            .iter()
            .filter(|d| d.position == Position::Dst.name())
            .map(|d| (d.team.as_str(), d.line.0))
            .collect();
        for game in facts.games.iter().filter(|g| g.status == FINAL) {
            for (team, other) in [(&game.home_team, &game.away_team), (&game.away_team, &game.home_team)] {
                let (Some(ours), Some(theirs)) = (teams.get(team.as_str()), teams.get(other.as_str())) else {
                    continue;
                };
                let past = self.teams.entry(team.clone()).or_default();
                let turned = (season - past.season).clamp(0, 3) as i32;
                past.offense.take(OFFENSE, turned, ours);
                past.against.take(OFFENSE, turned, theirs);
                if let (Some(did), Some(got)) = (defenses.get(team.as_str()), defenses.get(other.as_str())) {
                    past.defense.take(DEFENSE, turned, did);
                    past.given.take(DEFENSE, turned, got);
                    self.this.defense.iter_mut().zip(did).for_each(|(s, v)| *s += v);
                }
                if past.season != season {
                    past.weeks.clear();
                    past.season = season;
                }
                past.weeks.push(week);
                self.this.games += 1.0;
                self.this.offense.iter_mut().zip(ours).for_each(|(s, v)| *s += v);
            }
        }
    }
}

/// What each team did in a week's games, added up from its players.
pub fn team_lines<'a>(facts: &Week<'a>) -> HashMap<&'a str, TeamLine> {
    let mut out: HashMap<&str, TeamLine> = HashMap::new();
    for g in facts.games.iter().filter(|g| g.status == FINAL) {
        for (team, score) in [(&g.home_team, g.home_score), (&g.away_team, g.away_score)] {
            out.entry(team).or_default()[TEAM_POINTS] = f64::from(score.unwrap_or(0));
        }
    }
    for d in facts.did.iter().filter(|d| d.position != Position::Dst.name()) {
        let Some(team) = out.get_mut(d.team.as_str()) else { continue };
        let line = d.line.0;
        for (at, stat) in [
            (TEAM_ATT, stats::PASS_ATT),
            (TEAM_RUSH, stats::RUSH_ATT),
            (TEAM_TARGETS, stats::TARGETS),
            (TEAM_PASS_YDS, stats::PASS_YDS),
            (TEAM_PASS_TD, stats::PASS_TD),
            (TEAM_RUSH_YDS, stats::RUSH_YDS),
            (TEAM_RUSH_TD, stats::RUSH_TD),
        ] {
            team[at] += line[stat];
        }
        team[TEAM_FG] += line[stats::FG_0_39] + line[stats::FG_40_49] + line[stats::FG_50] + line[stats::FG_MISS];
    }
    out
}
