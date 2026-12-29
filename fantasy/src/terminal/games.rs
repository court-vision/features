//! `games`: a night's games, and in a team, who of the matchup plays in each.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::read::{health, who, DayTag, Read};
use crate::desk::duel::{duel_days, Fighter};
use crate::week::source::live_clock;
use crate::week::terminal::{date_label, tip_on, Who};

/// One NBA game as the backend reads it (`GameInfo`).
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(default)]
pub struct NbaGame {
    pub game_id: Option<String>,
    pub home_team: String,
    pub away_team: String,
    pub home_score: Option<i64>,
    pub away_score: Option<i64>,
    /// "scheduled", "in_progress" or "final".
    pub status: String,
    pub period: Option<i64>,
    /// "PT04M12.00S"
    pub game_clock: Option<String>,
    /// "19:30"
    pub start_time_et: Option<String>,
    /// YYYY-MM-DD: the date it is on, where the asked one stands for a week of games.
    pub game_date: Option<String>,
}

/// A night's games.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "GamesRead")]
#[serde(rename_all = "camelCase")]
pub struct Night {
    /// YYYY-MM-DD, and "Tue 12/22".
    pub date: String,
    pub label: String,
    /// The night's day of the team's week; none outside a team, and on a night of another week.
    pub day: Option<DayTag>,
    pub games: Vec<Game>,
}

/// One of them, and who of the matchup plays in it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "NightGame")]
#[serde(rename_all = "camelCase")]
pub struct Game {
    pub id: Option<String>,
    pub away: String,
    pub home: String,
    pub away_score: Option<i64>,
    pub home_score: Option<i64>,
    pub state: State,
    /// "7:30P", "Q3 4:12", "final".
    pub when: String,
    /// Who of the matchup plays in it, those in the lineup first.
    pub you: Vec<Man>,
    pub opp: Vec<Man>,
}

/// Where a game stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[schemars(rename = "NightGameState")]
#[serde(rename_all = "lowercase")]
pub enum State {
    Pre,
    Live,
    Final,
}

/// A player of the matchup who plays in it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "NightGamePlayer")]
#[serde(rename_all = "camelCase")]
pub struct Man {
    pub player: Who,
    /// Scored so far; none before the tip.
    pub points: Option<f64>,
    /// In the lineup, so his points count.
    pub counts: bool,
    pub health: Option<&'static str>,
}

pub(super) fn night(read: &Read, date: &str, games: &[NbaGame]) -> Night {
    let source = read.source();
    let day = source.days.iter().find(|d| d.covers(date, source.sport)).map(|d| d.index);
    let rows = day
        .and_then(|d| duel_days(source, &read.desk.unstaged(), &[]).into_iter().nth(d))
        .map(|d| d.rows)
        .unwrap_or_default();
    let of = |game: &NbaGame, side: &dyn Fn(usize) -> Option<Fighter>| {
        let mut men: Vec<Man> = (0..rows.len())
            .filter_map(side)
            .filter(|f| f.game.is_some() && (f.team == game.home_team || f.team == game.away_team))
            .map(|f| Man {
                points: f.fpts.filter(|_| !f.projected),
                counts: f.counts,
                health: health(f.injury.as_deref()),
                player: who(&f.name, f.nba_id, f.id),
            })
            .collect();
        men.sort_by_key(|m| !m.counts);
        men
    };
    let game = |g: &NbaGame| {
        let (state, when) = match g.status.as_str() {
            "final" => (State::Final, "final".to_string()),
            "in_progress" => (State::Live, live_clock(source.sport, g.period, g.game_clock.as_deref()).0),
            _ => (State::Pre, tip_on(g.start_time_et.as_deref(), g.game_date.as_deref(), date, read.tz)),
        };
        let score = |s: Option<i64>| s.filter(|_| state != State::Pre);
        Game {
            id: g.game_id.clone(),
            away: g.away_team.clone(),
            home: g.home_team.clone(),
            away_score: score(g.away_score),
            home_score: score(g.home_score),
            state,
            when,
            you: of(g, &|i| rows[i].you.clone()),
            opp: of(g, &|i| rows[i].opp.clone()),
        }
    };
    Night {
        date: date.to_string(),
        label: date_label(date),
        day: day.and_then(|d| read.day(d)),
        games: games.iter().map(game).collect(),
    }
}
