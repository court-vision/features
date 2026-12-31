//! Football as the league math reads it: what every NFL player will do in each week ahead, how likely he is to
//! play it, and what that is worth under a league's scoring.
//!
//! The facts come from the `nfl` tables, which data-platform's two pipelines fill (`load`). A build (`state`) walks
//! the past weeks (`history`), then prices every game to come (`model`, `chance`) with the numbers fitted on
//! 2013 to today (`coefficients`, `fit`). A question reads the newest state (`service`) as a `sport::Source`, the
//! same trait basketball answers, so the league math knows no difference.
//!
//! **A week is one lineup day**, filed under the Tuesday it opens on. A player's id is ESPN's, a defense's
//! too (`-16000` less its team's).

pub mod before;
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
use sport::{ByKind, Night, NightLine, Pricer, Projected, Scoring, Source};

use service::State;
use state::Player;
use stats::Position;
use worth::{stat_line, Weights};

/// The newest state as a `Source`.
pub struct Football<'a> {
    pub state: &'a State,
}

struct Priced<'a> {
    state: &'a State,
    weights: HashMap<Position, Weights>,
}

impl Source for Football<'_> {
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
        let weights = Position::ALL.into_iter().map(|p| (p, Weights::of(scoring, p))).collect();
        Box::new(Priced { state: self.state, weights })
    }

    fn line_on(&self, player_id: i64, day: NaiveDate, _kind: usize) -> Option<NightLine> {
        let player = self.state.built.players.get(&player_id)?;
        let week = player.weeks.iter().find(|w| w.day == day)?;
        Some(NightLine {
            line: stat_line(player.position, &week.line, &self.state.model.coefficients),
            chance: week.chance,
        })
    }
}

impl Pricer for Priced<'_> {
    fn player(&self, player_id: i64) -> Option<Projected<'_>> {
        let Player { position, team, weeks, usual, .. } = self.state.built.players.get(&player_id)?;
        let value = |line| self.weights[position].value(line, &self.state.model.coefficients);
        let nights: Vec<(NaiveDate, Night)> =
            weeks.iter().map(|w| (w.day, Night { value: value(&w.line), chance: w.chance })).collect();
        let per_game = match nights.len() {
            0 => value(usual),
            n => nights.iter().map(|(_, night)| night.value).sum::<f64>() / n as f64,
        };
        let on = move |day| {
            let night = nights.iter().find(|(its, _)| *its == day);
            // a day that isn't one of his team's: he has no game on it
            night.map_or(ByKind::default(), |(_, night)| ByKind::only(*night))
        };
        Some(Projected { team: Some(team.clone()), on: Box::new(on), per_game })
    }
}
