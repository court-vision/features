//! A refit beside the numbers in force, on the nights since it was made.
//!
//! The gate (`fit::refit`) holds a refit to seasons it was not fitted on, but it was fitted and held on
//! the same tables, by the same code. Here both price nights that nobody had seen: each morning is
//! built from what was really read that day (`replay::saved`), once on the numbers in force and once on
//! the refit's, and both are scored on what happened.
//!
//! A week of nights can't tell a small gain from none, and is not asked to: the gate has. It looks for
//! harm. A refit that is no worse than the numbers in force, as far as a week can see, held.
//!
//! What that lets through and stops, on 1,100 weeks of the eight seasons stored (Dec 25, 2026): a refit
//! that is 0.12% closer on points and 0.31% on minutes held in 91% of them, one that is 0.3% further
//! off on points and 1% on minutes was stopped in 98%.

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::coefficients::Coefficients;
use crate::experiments::{Figure, Mark, When, TOLERATED};
use crate::replay::board::shown;
use crate::replay::load::SavedMorning;
use crate::replay::report::{hold, Shown, Tally, MATTERS, MAYBE};
use crate::replay::{replay_saved, At, Scored, Season, Settings};

/// The nights a trial takes.
pub const NIGHTS: usize = 7;
/// What the two are held to each other on: what the live lines are scored on every morning.
const FIGURES: [Figure; 3] = [Figure::Points, Figure::Minutes, Figure::Chance];

/// What a trial is asked with (`POST /v1/refit/trial`): the facts of the nights are in the tables.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrialRequest {
    /// The refit's number in `nba.model_versions`.
    pub version: i64,
    /// The season of the nights (`2026-27`).
    pub season: String,
    /// The nights since it was made that are over. One whose morning was not saved is passed over.
    pub nights: Vec<NaiveDate>,
    /// What each stat is worth in points: the points are counted in them.
    pub weights: BTreeMap<String, f64>,
}

impl TrialRequest {
    pub fn check(&self) -> Result<(), String> {
        if self.nights.is_empty() {
            return Err("nights: one or more".into());
        }
        crate::load::season_start(&self.season)?;
        crate::contract::weight_line(&self.weights).map(|_| ()).map_err(|refused| refused.reason)
    }
}

/// Where a trial stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "TrialOutcome")]
pub enum Outcome {
    /// Fewer nights than a trial takes, so far.
    Running,
    /// Worse at nothing, as far as the nights can tell: it may go live.
    Held,
    /// Worse at something, by more than 0.2% and by more than luck usually does.
    Harmed,
}

/// How a refit did beside the numbers in force.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Trial {
    /// The refit's coefficients, as the engine names them once they are in force.
    pub version: String,
    /// The coefficients in force, which it was held to.
    pub held_to: String,
    /// The nights both were scored on, and how many it takes.
    pub nights: Vec<NaiveDate>,
    pub takes: usize,
    /// The lines of players who played on them.
    pub lines: usize,
    /// Points, minutes and the chance to play, each priced that morning. Empty after one night, which
    /// says nothing of how far luck moves them.
    pub board: Vec<Mark>,
    pub outcome: Outcome,
}

/// The nights' squared misses, each night on its own.
fn tally(nights: &[Scored], figure: Figure) -> Tally {
    let mut out = Tally::default();
    for night in nights {
        let score = &night.score;
        let (n, squared) = match figure {
            Figure::Points => (score.points.n, score.points.squared),
            Figure::Minutes => (score.minutes.n, score.minutes.squared),
            _ => (score.chance.n, score.chance.squared),
        };
        out.add(&night.season, i64::from(night.game_date.num_days_from_ce()), n, squared);
    }
    out
}

/// Whether a figure got worse by more than the gate allows, and by more than luck usually moves it.
fn harmed(mark: &Mark) -> bool {
    // a share of Brier's score is two of a typical miss
    let allowed = TOLERATED * shown(mark.figure).matters() / MATTERS;
    let loss = -mark.held.gain;
    loss >= allowed && loss >= MAYBE * mark.held.noise
}

fn outcome(nights: usize, board: &[Mark]) -> Outcome {
    if nights < NIGHTS {
        Outcome::Running
    } else if board.iter().any(harmed) {
        Outcome::Harmed
    } else {
        Outcome::Held
    }
}

/// `refit` beside `live` on the nights of `saved`, the mornings as they were stored.
pub fn trial(
    season: &Season,
    saved: &[SavedMorning],
    live: &Coefficients,
    refit: &Coefficients,
    weights: &BTreeMap<String, f64>,
    threads: usize,
) -> Result<Trial, String> {
    let settings = Settings { at: At::Morning, ahead: vec![0], rest: false, weights: weights.clone() };
    let runs = replay_saved(season, saved, &[live.clone(), refit.clone()], &settings, threads)?;
    let [was, is] = [&runs[0].nights, &runs[1].nights];
    let mut board = Vec::new();
    for figure in FIGURES {
        let shown: Shown = shown(figure);
        let held = hold(&tally(was, figure), &tally(is, figure), shown).filter(|held| held.noise.is_finite());
        board.extend(held.map(|held| Mark { when: When::Tonight, figure, held, reads: held.reads(shown) }));
    }
    // what could not be compared was not seen to do no harm
    if was.len() >= NIGHTS && board.len() < FIGURES.len() {
        return Err(format!("{} of {} figures could be compared on {} nights", board.len(), FIGURES.len(), was.len()));
    }
    Ok(Trial {
        version: refit.version.clone(),
        held_to: live.version.clone(),
        nights: was.iter().map(|night| night.game_date).collect(),
        takes: NIGHTS,
        lines: was.iter().map(|night| night.played).sum(),
        outcome: outcome(was.len(), &board),
        board,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coefficients::bundled;
    use crate::load::StatusTable;
    use crate::replay::report::{Compared, Reads};
    use crate::replay::tests::{day, season_of};
    use indexmap::IndexMap;

    fn saved(season: &Season, days: impl Iterator<Item = i64>) -> Vec<SavedMorning> {
        days.map(|n| SavedMorning {
            as_of: day(n),
            analyst: true,
            inputs: season.morning(day(n), At::Morning, &StatusTable::default()),
            stored: IndexMap::new(),
        })
        .collect()
    }

    fn mark(figure: Figure, gain: f64, noise: f64) -> Mark {
        let held = Compared { base: 1.0, idea: 1.0, gain, noise, better: 0, worse: 1, seasons: 1 };
        Mark { when: When::Tonight, figure, held, reads: Reads::Same }
    }

    #[test]
    fn harm_is_more_than_the_gate_allows_and_more_than_luck() {
        assert!(harmed(&mark(Figure::Points, -0.003, 0.001)));
        assert!(!harmed(&mark(Figure::Points, -0.0019, 0.0001)), "the gate allows that much");
        assert!(!harmed(&mark(Figure::Points, -0.003, 0.002)), "luck does that");
        assert!(!harmed(&mark(Figure::Points, 0.01, 0.001)));
        // the chance is scored in squares: the same change is twice the share
        assert!(!harmed(&mark(Figure::Chance, -0.003, 0.0001)));
        assert!(harmed(&mark(Figure::Chance, -0.0041, 0.0001)));
    }

    #[test]
    fn a_trial_takes_a_week_of_nights_and_one_that_does_harm_is_stopped() {
        let (fine, bad) = ([mark(Figure::Points, 0.001, 0.001)], [mark(Figure::Points, -0.05, 0.001)]);
        assert_eq!([outcome(6, &bad), outcome(6, &fine)], [Outcome::Running; 2]);
        assert_eq!((outcome(7, &bad), outcome(7, &fine)), (Outcome::Harmed, Outcome::Held));
    }

    #[test]
    fn a_refit_is_held_to_the_numbers_in_force_on_the_mornings_that_were_saved() {
        let season = season_of(40);
        let live = bundled().unwrap();
        // player 3 plays 21 minutes and was projected for 18: this one never learns it
        let mut stuck = Coefficients { version: "stuck".into(), ..live.clone() };
        stuck.near_prior_games = Some(5000.0);
        let weights = BTreeMap::from([("pts".to_string(), 1.0)]);
        // nine mornings, two of them with no games
        let held_on = |refit: &Coefficients, days: std::ops::Range<i64>, weights: &BTreeMap<String, f64>| {
            trial(&season, &saved(&season, days), &live, refit, weights, 3)
        };
        let run = |refit: &Coefficients, days: std::ops::Range<i64>| held_on(refit, days, &weights).unwrap();
        let found = run(&stuck, 20..36);
        assert_eq!((found.version.as_str(), &found.held_to), ("stuck", &live.version));
        assert_eq!(found.nights, (20..36).step_by(2).map(day).collect::<Vec<_>>());
        assert_eq!((found.takes, found.lines, found.board.len()), (7, 24, 3));
        assert_eq!(found.outcome, Outcome::Harmed);
        assert!(found.board.iter().any(|mark| mark.figure == Figure::Minutes && harmed(mark)));
        // the same numbers under another name do no harm
        let same = run(&Coefficients { version: "same".into(), ..live.clone() }, 20..36);
        assert!(same.board.iter().all(|mark| mark.held.gain == 0.0));
        assert_eq!(same.outcome, Outcome::Held);
        // one night says nothing of luck, and none is no trial yet
        let first = run(&stuck, 20..21);
        assert_eq!((first.nights.len(), first.board.len(), first.outcome), (1, 0, Outcome::Running));
        assert_eq!((run(&stuck, 21..22).nights.len(), run(&stuck, 21..22).outcome), (0, Outcome::Running));
        // points too large to square can't be held to each other, and that is not "no harm"
        let vast = BTreeMap::from([("pts".to_string(), 1e200)]);
        assert!(held_on(&stuck, 20..36, &vast).unwrap_err().contains("2 of 3 figures"));
    }

    #[test]
    fn a_question_needs_a_night_and_stats_it_knows() {
        let ask = |season: &str, nights: &[i64], stat: &str| TrialRequest {
            version: 3,
            season: season.into(),
            nights: nights.iter().map(|n| day(*n)).collect(),
            weights: BTreeMap::from([(stat.to_string(), 1.0)]),
        };
        assert!(ask("2025-26", &[1], "pts").check().is_ok());
        assert!(ask("2025-26", &[], "pts").check().unwrap_err().contains("nights"));
        assert!(ask("2025-26", &[1], "dunks").check().unwrap_err().contains("dunks"));
        for season in ["not-a-season", "2025", "2025-27", ""] {
            assert!(ask(season, &[1], "pts").check().unwrap_err().contains("not a season"), "{season}");
        }
    }
}
