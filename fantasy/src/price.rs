//! Every player of a league request priced by his sport's model: each of his team's lineup days at
//! what he is worth under the league's scoring, and the chance he plays it.
//!
//! This is the one pricer the Team desk and the Week desk share. The model is a `sport::Source`
//! (basketball's is the pricing engine, through `basketball/`), so nothing here knows which sport it
//! prices. The days are the source's own schedule as it stands (`nba.games` for basketball), so a game
//! the league adds or moves counts as soon as the model reads it, where the season calendar's file
//! only knows what had been posted when it was built. Which of his team's days are his, and whether one
//! holds two games, is the source's word too: a starting pitcher has one in five.
//!
//! Where a sport has two kinds of player, a day is worth what he does in each kind of slot (`ByKind`),
//! and his slots are told apart by whose they are ([`Player::slots_for`]).
//!
//! A player the model has no projection of (no id, or none it carries) is priced off the
//! request's fallback: the backend's stored-stats value per game and a chance of 1, or 0 when ESPN
//! lists him OUT or he hasn't played this season. He is `projected: false`, as the desks show it.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};
pub use sport::{ByKind, Night, NightLine, Pricer, Projected, Scoring, Source};
use sport::{Sport, KINDS};

use crate::request::{LeagueRequest, PlayerIn, WeekSpan};
use crate::Refused;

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
    /// `slots` by the kind of player who scores in each; empty in a sport with one kind.
    pub by_kind: Vec<BTreeSet<String>>,
    /// The ESPN lineup slot he is in now.
    pub slot: Option<String>,
    /// Priced by the engine (false: off the backend's stored-stats fallback).
    pub projected: bool,
    /// He hasn't played this season (a fallback player), so he plays no games.
    pub unplayed: bool,
    /// His days from the request's first to the season's last: his team's, less those with no game of
    /// his (a starting pitcher's day off).
    pub nights: BTreeMap<NaiveDate, ByKind>,
    /// Points per game he plays, for display: his nights' values weighted by their chances.
    pub per_game: f64,
}

impl Player {
    /// His day in the kind of slot he is expected to add the most in.
    pub fn night(&self, day: NaiveDate) -> Option<Night> {
        self.nights.get(&day)?.night()
    }

    /// His day in the slot he is in now, whatever it is worth: what a lineup already locked holds.
    pub fn night_held(&self, day: NaiveDate) -> Option<Night> {
        let by_kind = self.nights.get(&day)?;
        let held = self.slot.as_ref().and_then(|slot| self.by_kind.iter().position(|slots| slots.contains(slot)));
        match held {
            Some(kind) => by_kind.in_kind(kind),
            None => by_kind.night(),
        }
    }

    /// The slots he scores in as a kind of player.
    pub fn slots_for(&self, kind: usize) -> &BTreeSet<String> {
        self.by_kind.get(kind).unwrap_or(&self.slots)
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

/// A sport's players under one league's scoring, beside the schedule they play on.
pub struct Prices<'a> {
    pub source: &'a dyn Source,
    pricer: Box<dyn Pricer + 'a>,
}

impl<'a> Prices<'a> {
    pub fn under(source: &'a dyn Source, scoring: &Scoring) -> Prices<'a> {
        Prices { source, pricer: source.pricer(scoring) }
    }

    /// None for one with no id, or whom the sport's model has no projection of.
    pub fn player(&self, player_id: Option<i64>) -> Option<Projected<'_>> {
        self.pricer.player(player_id?)
    }
}

/// The season's last day: the end of the last calendar week.
fn last_day(weeks: &[WeekSpan]) -> NaiveDate {
    weeks.iter().map(|w| w.start + Duration::days(w.days as i64 - 1)).max().expect("checked: weeks")
}

/// A player's slots by the kind of player who scores in each; empty in a sport with one kind.
fn slots_by_kind(sport: Sport, slots: &BTreeSet<String>) -> Vec<BTreeSet<String>> {
    let table = sport.slots();
    if !table.split() {
        return Vec::new();
    }
    let of = |kind| slots.iter().filter(move |s| table.starting(s).is_some_and(|id| table.player_kind(id) == kind));
    (0..KINDS).map(|kind| of(kind).cloned().collect()).collect()
}

fn player(p: &PlayerIn, sport: Sport, prices: &Prices, first: NaiveDate, last: NaiveDate) -> Player {
    let projected = prices.player(p.player_id);
    let (team, projected_flag, unplayed) = match &projected {
        Some(x) => (x.team.clone().or_else(|| p.team.clone()), true, false),
        None => (p.team.clone(), false, p.fallback.as_ref().is_some_and(|f| f.unplayed)),
    };
    let slots: BTreeSet<String> = p.slots.iter().cloned().collect();
    // whom one the model doesn't project is taken for
    let kind = sport.slots().usual_kind(slots.iter().filter_map(|s| sport.slots().starting(s)));
    let mut nights = BTreeMap::new();
    if let Some(team) = &team {
        for &day in prices.source.team_nights(team) {
            if day < first || day > last {
                continue;
            }
            let night = match &projected {
                Some(x) => (x.on)(day),
                None => ByKind::default().and(
                    kind,
                    match &p.fallback {
                        // one who hasn't played this season plays no games (the backend sends chance 0)
                        Some(f) => Night {
                            value: f.value.max(0.0),
                            chance: if f.unplayed { 0.0 } else { f.chance.clamp(0.0, 1.0) },
                        },
                        None => Night { value: 0.0, chance: 0.0 },
                    },
                ),
            };
            // a day of his team's with no game of his is not his
            if night != ByKind::default() {
                nights.insert(day, night);
            }
        }
    }
    let best = || nights.values().filter_map(ByKind::night);
    let chances: f64 = best().map(|n| n.chance).sum();
    let per_game = if chances > 0.0 {
        // around the first night's value, so a player worth the same every night is worth exactly
        // that (no summing noise to flip its rounding)
        let base = best().next().map_or(0.0, |n| n.value);
        base + best().map(|n| (n.value - base) * n.chance).sum::<f64>() / chances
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
        by_kind: slots_by_kind(sport, &slots),
        slots,
        slot: p.slot.clone(),
        projected: projected_flag,
        unplayed,
        nights,
        per_game,
    }
}

/// The league priced from `source` (see the module docstring).
pub fn price(req: &LeagueRequest, source: &dyn Source) -> Result<Priced, Refused> {
    crate::request::check(req, &source.stats())?;
    let scoring =
        Scoring { weights: req.weights.clone(), position_weights: req.position_weights.clone(), offsets: Vec::new() };
    let prices = Prices::under(source, &scoring);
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
            players: r.players.iter().map(|p| player(p, req.sport, &prices, first, last)).collect(),
        })
        .collect();
    let free_agents = req.free_agents.iter().map(|p| player(p, req.sport, &prices, first, last)).collect();
    Ok(Priced { weeks, known_from, rosters, free_agents })
}
