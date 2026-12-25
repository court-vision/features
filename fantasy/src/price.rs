//! Every player of a league request priced from the engine's state: each of his team's nights at
//! the engine's line under the league's weights, and the engine's chance he plays it.
//!
//! This is the one pricer the Team desk and the Week desk share once prices read the engine
//! (pricing engine step 3): a night's value is the engine's line for it (`State::priced_on`: the run for
//! that day, its minutes and share of the offense over his per-minute rates, sized for who the game is
//! against) weighted by the league, floored at 0, and its chance is the run's. The nights are the engine's schedule (`nba.games`, as it stands),
//! so a game the NBA adds or moves counts as soon as the engine reads it, where the season
//! calendar's file only knows what the NBA had posted when it was built.
//!
//! A player the engine has no projection of (no NBA id, or none it carries) is priced off the
//! request's fallback: the backend's stored-stats value per game and a chance of 1, or 0 when ESPN
//! lists him OUT or he hasn't played this season. He is `projected: false`, as the desks show it.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};
use engine::contract::State;
use engine::model::{Line, LINE_KEYS};

use crate::request::{LeagueRequest, PlayerIn, WeekSpan, MINUTES};
use crate::Refused;

/// One of his team's game nights: what he scores if he plays it, and the chance he does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Night {
    pub value: f64,
    pub chance: f64,
}

/// A player as the league math sees him.
#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    pub name: String,
    pub espn_id: Option<i64>,
    pub player_id: Option<i64>,
    /// The NBA team whose games he plays; None plays none.
    pub team: Option<String>,
    /// The ESPN lineup slots he can start in.
    pub slots: BTreeSet<String>,
    /// The ESPN lineup slot he is in now.
    pub slot: Option<String>,
    /// Priced by the engine (false: off the backend's stored-stats fallback).
    pub projected: bool,
    /// He hasn't played this season (a fallback player), so he plays no games.
    pub unplayed: bool,
    /// His team's nights from the request's first day to the season's last.
    pub nights: BTreeMap<NaiveDate, Night>,
    /// Points per game he plays, for display: his nights' values weighted by their chances.
    pub per_game: f64,
}

impl Player {
    pub fn night(&self, day: NaiveDate) -> Option<&Night> {
        self.nights.get(&day)
    }

    /// The same player on the bench (where ESPN puts one just received).
    pub fn benched(&self) -> Player {
        Player { slot: Some("BE".to_string()), ..self.clone() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Roster {
    pub league_team_id: i64,
    pub team_name: String,
    pub players: Vec<Player>,
}

/// One calendar week: its number, first day, and per day the NBA teams that play. A day before the
/// engine's morning (`known_from`) is in the past for the schedule it read and carries no teams.
#[derive(Clone, Debug, PartialEq)]
pub struct Week {
    pub number: i64,
    pub start: NaiveDate,
    pub days: Vec<BTreeSet<String>>,
}

impl Week {
    pub fn dates(&self) -> impl Iterator<Item = NaiveDate> + '_ {
        (0..self.days.len()).map(move |i| self.start + Duration::days(i as i64))
    }

    pub fn end(&self) -> NaiveDate {
        self.start + Duration::days(self.days.len() as i64 - 1)
    }
}

/// The league priced: the season's weeks with who plays each day, every roster and free agent.
#[derive(Clone, Debug, PartialEq)]
pub struct Priced {
    pub weeks: Vec<Week>,
    /// The first day the schedule speaks for (the engine's morning); earlier days carry no teams.
    pub known_from: NaiveDate,
    pub rosters: Vec<Roster>,
    pub free_agents: Vec<Player>,
}

/// What the engine's state says about the league's players: their teams, nights and per-night
/// prices. Tests build one by hand; the service builds it from the engine (`from_state`).
pub trait Source {
    /// The first day its schedule covers.
    fn known_from(&self) -> NaiveDate;
    /// Each team's game days, sorted.
    fn team_nights(&self, team: &str) -> &[NaiveDate];
    /// Every team that plays on any day from `known_from`.
    fn teams(&self) -> Vec<&str>;
    /// His team and per-night (value, chance) under the weights, when it projects him; None when
    /// it doesn't. `per_game` is his value per game when he plays, for one with no chance left.
    fn projected(&self, player_id: i64, weights: &Weights) -> Option<Projected<'_>>;
    /// Every player it projects, at his line per game played: the pool a category league's value
    /// is z-scored over (`scoring::category_weights`). Empty: a category league prices nobody.
    fn pool(&self) -> Vec<Line> {
        Vec::new()
    }
    /// His line on a given day (one of his team's nights), what he is expected to record if he plays
    /// it, and the chance he does; None when it doesn't project him. A category matchup sums these.
    fn line_on(&self, _player_id: i64, _day: NaiveDate) -> Option<NightLine> {
        None
    }
}

/// One night's line, as `Source::line_on` reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NightLine {
    pub line: Line,
    pub chance: f64,
}

/// The engine's answer for one player.
pub struct Projected<'a> {
    pub team: Option<String>,
    /// His value and chance on a given day (one of his team's nights).
    pub on: Box<dyn Fn(NaiveDate) -> Night + Send + Sync + 'a>,
    pub per_game: f64,
}

/// The league's weights as the engine's line takes them, the weight on minutes, the weights on a
/// double-double and a triple-double (priced as the line's chance of one, `scoring::tens`), and a
/// constant (a category league's value, `scoring::category_weights`; 0 in a points league).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Weights {
    pub line: Line,
    pub minutes: f64,
    pub dd: f64,
    pub td: f64,
    pub offset: f64,
}

impl Weights {
    /// A points league's weights: the engine's stat keys, `min`, `dd` and `td`.
    pub fn of(weights: &BTreeMap<String, f64>) -> Weights {
        let mut line = [0.0; 12];
        for (k, stat) in LINE_KEYS.iter().enumerate() {
            line[k] = weights.get(*stat).copied().unwrap_or(0.0);
        }
        let get = |k: &str| weights.get(k).copied().unwrap_or(0.0);
        Weights { line, minutes: get(MINUTES), dd: get("dd"), td: get("td"), offset: 0.0 }
    }

    /// A line's value: the weighted stats plus the weighted minutes (and the weighted chances of a
    /// double-double and a triple-double, and the constant, where the league has them), floored at 0
    /// (a player is never worth less than leaving him out).
    pub fn value(&self, line: &Line, minutes: f64) -> f64 {
        let mut v: f64 = line.iter().zip(self.line.iter()).map(|(s, w)| s * w).sum::<f64>() + minutes * self.minutes;
        if self.dd != 0.0 || self.td != 0.0 {
            let (dd, td) = crate::scoring::tens(line);
            v += self.dd * dd + self.td * td;
        }
        if self.offset != 0.0 {
            v += self.offset;
        }
        v.max(0.0)
    }
}

/// The engine's state as a `Source`.
pub struct EngineSource<'a> {
    pub state: &'a State,
}

impl Source for EngineSource<'_> {
    fn known_from(&self) -> NaiveDate {
        self.state.as_of
    }

    fn team_nights(&self, team: &str) -> &[NaiveDate] {
        self.state.nights.get(team).map_or(&[][..], Vec::as_slice)
    }

    fn teams(&self) -> Vec<&str> {
        self.state.nights.keys().map(String::as_str).collect()
    }

    fn projected(&self, player_id: i64, weights: &Weights) -> Option<Projected<'_>> {
        let p = self.state.projections.get(&player_id)?;
        self.state.rows.get(&player_id)?;
        let w = *weights;
        let per_game = w.value(&p.per_game, p.minutes);
        Some(Projected {
            team: p.team.clone(),
            on: Box::new(move |day| {
                let priced = self.state.priced_on(player_id, day).expect("his row is there");
                Night { value: w.value(&priced.line, priced.minutes), chance: priced.chance }
            }),
            per_game,
        })
    }

    fn pool(&self) -> Vec<Line> {
        // one who plays no minutes when he plays is no one's measure
        self.state.projections.values().filter(|p| p.minutes > 0.0).map(|p| p.per_game).collect()
    }

    fn line_on(&self, player_id: i64, day: NaiveDate) -> Option<NightLine> {
        self.state.projections.get(&player_id)?;
        let priced = self.state.priced_on(player_id, day)?;
        Some(NightLine { line: priced.line, chance: priced.chance })
    }
}

/// The season's last day: the end of the last calendar week.
fn last_day(weeks: &[WeekSpan]) -> NaiveDate {
    weeks.iter().map(|w| w.start + Duration::days(w.days as i64 - 1)).max().expect("checked: weeks")
}

fn player(p: &PlayerIn, source: &dyn Source, weights: &Weights, first: NaiveDate, last: NaiveDate) -> Player {
    let projected = p.player_id.and_then(|id| source.projected(id, weights));
    let (team, projected_flag, unplayed) = match &projected {
        Some(x) => (x.team.clone().or_else(|| p.team.clone()), true, false),
        None => (p.team.clone(), false, p.fallback.as_ref().is_some_and(|f| f.unplayed)),
    };
    let mut nights = BTreeMap::new();
    if let Some(team) = &team {
        for &day in source.team_nights(team) {
            if day < first || day > last {
                continue;
            }
            let night = match &projected {
                Some(x) => (x.on)(day),
                None => match &p.fallback {
                    // one who hasn't played this season plays no games (the backend sends chance 0)
                    Some(f) => Night {
                        value: f.value.max(0.0),
                        chance: if f.unplayed { 0.0 } else { f.chance.clamp(0.0, 1.0) },
                    },
                    None => Night { value: 0.0, chance: 0.0 },
                },
            };
            nights.insert(day, night);
        }
    }
    let chances: f64 = nights.values().map(|n| n.chance).sum();
    let per_game = if chances > 0.0 {
        // around the first night's value, so a player worth the same every night is worth exactly
        // that (no summing noise to flip its rounding)
        let base = nights.values().next().map_or(0.0, |n| n.value);
        base + nights.values().map(|n| (n.value - base) * n.chance).sum::<f64>() / chances
    } else {
        match (&projected, &p.fallback) {
            (Some(x), _) => x.per_game,
            (None, Some(f)) => f.value.max(0.0),
            (None, None) => 0.0,
        }
    };
    Player {
        name: p.name.clone(),
        espn_id: p.espn_id,
        player_id: p.player_id,
        team,
        slots: p.slots.iter().cloned().collect(),
        slot: p.slot.clone(),
        projected: projected_flag,
        unplayed,
        nights,
        per_game,
    }
}

/// The league priced from `source` (see the module docstring).
pub fn price(req: &LeagueRequest, source: &dyn Source) -> Result<Priced, Refused> {
    crate::request::check(req)?;
    let weights = Weights::of(&req.weights);
    let first = req.today;
    let last = last_day(&req.weeks);
    let known_from = source.known_from();
    let mut by_day: BTreeMap<NaiveDate, BTreeSet<String>> = BTreeMap::new();
    for team in source.teams() {
        for &day in source.team_nights(team) {
            if day >= known_from {
                by_day.entry(day).or_default().insert(team.to_string());
            }
        }
    }
    let mut spans = req.weeks.clone();
    spans.sort_by_key(|w| w.start);
    let weeks = spans
        .iter()
        .map(|w| {
            let start = w.start;
            let days = (0..w.days)
                .map(|i| by_day.get(&(start + Duration::days(i as i64))).cloned().unwrap_or_default())
                .collect();
            Week { number: w.number, start, days }
        })
        .collect();
    let rosters = req
        .rosters
        .iter()
        .map(|r| Roster {
            league_team_id: r.league_team_id,
            team_name: r.team_name.clone(),
            players: r.players.iter().map(|p| player(p, source, &weights, first, last)).collect(),
        })
        .collect();
    let free_agents = req.free_agents.iter().map(|p| player(p, source, &weights, first, last)).collect();
    Ok(Priced { weeks, known_from, rosters, free_agents })
}
