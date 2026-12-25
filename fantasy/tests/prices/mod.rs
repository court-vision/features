//! The engine's side of a parity fixture, as the tests read it: each team's nights, and each
//! projected player's value per game and chance each night.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use fantasy::price::{Night, Projected, Source, Weights};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct FixturePlayer {
    pub team: String,
    pub value: f64,
    pub chance: BTreeMap<NaiveDate, f64>,
}

#[derive(Deserialize)]
pub struct FixtureSource {
    pub known_from: NaiveDate,
    pub nights: BTreeMap<String, Vec<NaiveDate>>,
    pub players: HashMap<i64, FixturePlayer>,
}

impl Source for FixtureSource {
    fn known_from(&self) -> NaiveDate {
        self.known_from
    }

    fn team_nights(&self, team: &str) -> &[NaiveDate] {
        self.nights.get(team).map_or(&[][..], Vec::as_slice)
    }

    fn teams(&self) -> Vec<&str> {
        self.nights.keys().map(String::as_str).collect()
    }

    fn projected(&self, player_id: i64, _weights: &Weights) -> Option<Projected<'_>> {
        let p = self.players.get(&player_id)?;
        let (value, chance) = (p.value, p.chance.clone());
        Some(Projected {
            team: Some(p.team.clone()),
            on: Box::new(move |day| Night { value, chance: chance.get(&day).copied().unwrap_or(0.0) }),
            per_game: value,
        })
    }
}
