//! Baseball as the league math reads it: what every MLB player will do on each day ahead, how likely he is to play,
//! and what that is worth under a league's scoring.
//!
//! The facts come from the `mlb` tables, which data-platform fills from ESPN (`load`). A build (`state`) reads what
//! everybody has been doing (`history`), lays it on ESPN's projection of the rest of the season (`model`) and says
//! how likely he is to be in each game to come (`chance`), with the numbers fitted on 2019 to 2023
//! (`coefficients`, `fit`, and `backtest` for how good they are). A question reads the newest state (`service`) as a
//! `sport::Source`, the same trait basketball and football answer.
//!
//! **A hitter and a pitcher are two kinds of player** (`sport::ByKind`), and one who does both has a day of each. **A day
//! can have two games**: its chance is then how many he is expected to play, up to 2.

pub mod backtest;
pub mod chance;
pub mod coefficients;
pub mod facts;
pub mod fit;
pub mod history;
pub mod load;
pub mod model;
pub mod service;
pub mod state;
pub mod stats;
pub mod worth;

use std::collections::HashMap;

use chrono::NaiveDate;
use sport::{ByKind, Night, NightLine, Pricer, Projected, Scoring, SeasonLine, Source, StatLine};

use service::State;
use state::{Player, Work};
use stats::{Kind, GS};
use worth::{stat_line, Weights};

/// A pitcher less likely than this to be in a game isn't in it for anybody: a starter two days after his last
/// start.
const NOT_HIS: f64 = 0.01;
/// Who a category's value is measured against: those expected in this share of their team's games, by kind. A
/// starting pitcher is in a fifth of them.
const PLAYS: [f64; 2] = [0.25, 0.1];

/// The newest state as a `Source`.
pub struct Baseball<'a> {
    pub state: &'a State,
}

struct Priced<'a> {
    state: &'a State,
    /// By position, then by kind.
    weights: HashMap<&'a str, [Weights; 2]>,
}

fn works(player: &Player) -> impl Iterator<Item = (Kind, &Work)> {
    Kind::ALL.into_iter().filter_map(|kind| Some((kind, player.work[kind as usize].as_ref()?)))
}

/// What a day holds of him in the slots of a kind: his line for a game, and the games he is expected to play. None
/// when no game of it is his.
fn on(kind: Kind, work: &Work, day: NaiveDate) -> Option<(stats::Line, f64)> {
    work.on(day).filter(|(_, chance)| kind == Kind::Hitter || work.out || *chance >= NOT_HIS)
}

impl Source for Baseball<'_> {
    fn known_from(&self) -> NaiveDate {
        self.state.built.as_of
    }

    fn team_nights(&self, team: &str) -> &[NaiveDate] {
        self.state.built.nights.get(team).map_or(&[][..], Vec::as_slice)
    }

    fn teams(&self) -> Vec<&str> {
        self.state.built.nights.keys().map(String::as_str).collect()
    }

    fn stats(&self) -> Vec<&'static str> {
        worth::stats()
    }

    fn pricer(&self, scoring: &Scoring) -> Box<dyn Pricer + '_> {
        let mut weights = HashMap::new();
        for player in self.state.built.players.values() {
            weights
                .entry(player.position.as_str())
                .or_insert_with(|| Kind::ALL.map(|kind| Weights::of(scoring, kind, &player.position)));
        }
        Box::new(Priced { state: self.state, weights })
    }

    fn pools(&self) -> Vec<Vec<StatLine>> {
        let built = &self.state.built;
        let pool = |kind: Kind| {
            let regular = |player: &&Player| {
                let games = built.games.get(&player.team).copied().unwrap_or(0);
                let work = player.work[kind as usize].as_ref();
                work.is_some_and(|work| games == 0 || work.share(games) >= PLAYS[kind as usize])
            };
            // in one order whatever the map's, so that the same build always gives the same value
            let mut its: Vec<(&i64, &Player)> = built.players.iter().filter(|(_, p)| regular(p)).collect();
            its.sort_unstable_by_key(|(id, _)| **id);
            let line = |(_, p): (&i64, &Player)| Some(stat_line(kind, &p.work[kind as usize].as_ref()?.typical()));
            its.into_iter().filter_map(line).collect()
        };
        Kind::ALL.map(pool).into()
    }

    fn line_on(&self, player_id: i64, day: NaiveDate, kind: usize) -> Option<NightLine> {
        let kind = *Kind::ALL.get(kind)?;
        let work = self.state.built.players.get(&player_id)?.work[kind as usize].as_ref()?;
        let (line, chance) = on(kind, work, day)?;
        Some(NightLine { line: stat_line(kind, &line), chance })
    }

    fn seasons(&self, season: &str) -> Vec<SeasonLine> {
        let built = &self.state.built;
        if season != built.season.to_string() {
            return Vec::new();
        }
        let mut all: Vec<(&i64, &Player)> = built.players.iter().chain(&built.unsigned).collect();
        // in one order whatever the maps', so that the same build always gives the same board
        all.sort_unstable_by_key(|(id, _)| **id);
        let games = |p: &Player| built.games.get(&p.team).or(built.games.values().max()).copied().unwrap_or(0);
        let of = |(id, p): (&i64, &Player)| {
            let starts = p.work[Kind::Pitcher as usize].as_ref().map_or(0.0, |work| work.season.0[GS]);
            let season = |(kind, work): (Kind, &Work)| {
                let (line, n) = &work.season;
                if *n <= 0.0 {
                    return None;
                }
                // he can hit or start for a lineup on a day, not both
                let free = match kind {
                    Kind::Hitter => 1.0 - (starts / games(p).max(1) as f64).min(1.0),
                    Kind::Pitcher => 1.0,
                };
                Some(SeasonLine {
                    player_id: *id,
                    kind: kind as usize,
                    position: p.position.clone(),
                    team: Some(p.team.clone()).filter(|team| !team.is_empty()),
                    line: stat_line(kind, &line.map(|sum| sum / n)),
                    games: n * free,
                })
            };
            works(p).filter_map(season).collect::<Vec<_>>()
        };
        all.into_iter().flat_map(of).collect()
    }

    fn knows(&self, player_id: i64, day: NaiveDate) -> bool {
        let player = self.state.built.players.get(&player_id);
        player.is_some_and(|p| works(p).any(|(_, work)| work.on(day).is_some()))
    }
}

impl Pricer for Priced<'_> {
    fn player(&self, player_id: i64) -> Option<Projected<'_>> {
        let player = self.state.built.players.get(&player_id)?;
        let weights = &self.weights[player.position.as_str()];
        let on = move |day| {
            works(player).fold(ByKind::default(), |all, (kind, work)| match on(kind, work, day) {
                Some((line, chance)) => {
                    all.and(kind as usize, Night { value: weights[kind as usize].value(&line), chance })
                }
                None => all,
            })
        };
        // what he does the more of
        let most = works(player).max_by(|(_, a), (_, b)| {
            let games = |work: &Work| work.usual.iter().sum::<f64>();
            games(a).total_cmp(&games(b))
        });
        let per_game = most.map_or(0.0, |(kind, work)| weights[kind as usize].value(&work.typical()));
        Some(Projected { team: Some(player.team.clone()), on: Box::new(on), per_game })
    }
}
