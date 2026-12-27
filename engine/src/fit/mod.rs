//! The model's numbers fitted again on past seasons, and whether what comes out may go live.
//!
//! A refit changes no rule: the parts of the model stay, and every number that was fitted
//! (`numbers`) is asked again what it should be. Three steps:
//!
//! 1. **The misses.** Every third morning of the seasons is priced as it was known then
//!    (`replay::Season`), tonight's games and those one to eighteen weeks on, and each miss is put
//!    beside what a step of each number would have done to it (`misses`).
//! 2. **The numbers.** Least squares, the whole of a part at once: first whether he plays, then his
//!    minutes, then what he does in them (`squares`). A price is not quite straight in the numbers,
//!    so the misses are read again from where they land, a few times over.
//! 3. **The gate.** The numbers would look better than they are on the seasons they came from. So
//!    each season is priced on the numbers the *other* seasons ask for, on the whole scoreboard an
//!    idea is judged on (`replay::board`), against the numbers that are live. Those numbers come out
//!    of the last pass's sums with the season's own left out, which is a step short of fitting again
//!    without it. Done the long way for 2019-20 (Dec 24, 2026), the typical number came out within a
//!    hundredth of a step of it and the furthest within a third.
//!
//! What it says is a proposal (`Refit`). The data platform stores it in `nba.model_versions`, has it
//! tried on the nights that follow (`trial`), and adopts one that held: the engine then prices from it
//! (`service`).

pub mod misses;
pub mod numbers;
pub mod preseason;
pub mod squares;
pub mod trial;

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::coefficients::{is_record, Coefficients};
use crate::experiments::{GroupMark, Mark, Verdict, TOLERATED};
use crate::fit::misses::{kinds, Nudged};
use crate::fit::numbers::{numbers, place, Number, Part, PARTS};
use crate::fit::squares::{solve, Solved, Squares};
use crate::load::{StatusTable, Weights};
use crate::preseason::CoefficientsDoc;
use crate::replay::board::{Board, Replayed};
use crate::replay::report::{stretch, Reads};
use crate::replay::{in_parallel, replay, At, Nights, Season};

/// Every how many days a morning is priced for the fit: the one after it says much the same.
const EVERY: usize = 3;
/// Passes over the mornings a part gets at most.
const PASSES: usize = 4;
/// The furthest a number goes in one pass, in steps: how far what it does can be taken for straight.
const STRIDE: f64 = 1.0;
/// The digits a fitted number is written with.
const DIGITS: i32 = 4;

/// What a refit is asked with (`POST /v1/refit`): the facts of the seasons are in the tables.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RefitRequest {
    /// The seasons to fit on (`2023-24`), two or more.
    pub seasons: Vec<String>,
    /// What each stat is worth in points: the scoreboard's points are counted in them. The fit itself
    /// counts every stat alike.
    pub weights: BTreeMap<String, f64>,
    /// The preseason projection's own coefficients: a past season's is made again on them.
    pub preseason: CoefficientsDoc,
}

impl RefitRequest {
    pub fn check(&self) -> Result<(), String> {
        let seasons: BTreeSet<&String> = self.seasons.iter().collect();
        if seasons.len() < 2 || seasons.len() != self.seasons.len() {
            return Err("seasons: two or more, each once: every season is scored on what the others ask for".into());
        }
        for season in seasons {
            crate::load::season_start(season)?;
        }
        crate::contract::weight_line(&self.weights).map(|_| ()).map_err(|refused| refused.reason)
    }
}

/// One number of the model that a refit moved.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "MovedNumber")]
pub struct Moved {
    /// Where it sits in the coefficients: `minutes.half_life`.
    pub name: String,
    /// In the coefficients it was held to.
    pub was: f64,
    /// In the ones it comes to.
    pub now: f64,
    /// How far that is, in steps: 1 is as far as the number could reasonably have been off by.
    pub steps: f64,
}

/// The model's numbers fitted again, and how they did on seasons they had not seen.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Refit {
    /// The coefficients this build of the engine carries. The version is worth something only as long
    /// as the engine still carries these.
    pub base: String,
    /// The coefficients that were live, which it started from and was held to.
    pub held_to: String,
    /// The coefficients it comes to, whole: the engine's own document, to be stored as it is.
    #[schemars(with = "serde_json::Value")]
    pub weights: Value,
    /// Every number that moved, the furthest first.
    pub moved: Vec<Moved>,
    pub seasons: Vec<String>,
    /// The nights priced on their own morning, and the lines of players who played on them.
    pub nights: usize,
    pub lines: usize,
    pub verdict: Verdict,
    /// Whether it may go live: better at something, and worse at nothing and for no group of players by
    /// more than 0.2%.
    pub passes: bool,
    /// Each season on the numbers the other seasons ask for, held to the live ones.
    pub board: Vec<Mark>,
    pub groups: Vec<GroupMark>,
}

/// The seasons a refit reads, and the mornings of them it fits on.
struct Past<'a> {
    seasons: &'a [Season],
    chances: &'a StatusTable,
    threads: usize,
    nights: Vec<Nights>,
    /// A stretch of one season's mornings at a time.
    work: Vec<(usize, Vec<(NaiveDate, At)>)>,
}

impl<'a> Past<'a> {
    fn of(seasons: &'a [Season], chances: &'a StatusTable, threads: usize) -> Past<'a> {
        let mut work = Vec::new();
        for (i, season) in seasons.iter().enumerate() {
            let (Some(first), Some(last)) = (season.first_day(), season.last_day()) else { continue };
            let days = first.iter_days().take_while(|day| *day <= last).step_by(EVERY);
            let mut stretches: Vec<(i64, Vec<(NaiveDate, At)>)> = Vec::new();
            for (n, day) in days.enumerate() {
                // by turns as the morning's build knew it and as the lineups locked
                let at = if n % 2 == 0 { At::Morning } else { At::Evening };
                match stretches.last_mut() {
                    Some((on, days)) if *on == stretch(day) => days.push((day, at)),
                    _ => stretches.push((stretch(day), vec![(day, at)])),
                }
            }
            work.extend(stretches.into_iter().map(|(_, days)| (i, days)));
        }
        Past { seasons, chances, threads, nights: seasons.iter().map(Nights::of).collect(), work }
    }

    /// Every stretch's misses on `doc`, and what each of `numbers` has to do with them, with its season.
    fn squares(&self, part: Part, numbers: &[Number], doc: &Value) -> Result<Vec<(usize, Squares)>, String> {
        let nudged = Nudged::of(part, numbers, doc)?;
        Ok(in_parallel(&self.work, self.threads, |(i, days)| {
            let mut sums = Squares::new(numbers.len(), kinds(part));
            for (day, at) in days {
                let inputs = self.seasons[*i].morning(*day, *at, self.chances);
                nudged.add(&self.seasons[*i], &self.nights[*i], &inputs, &mut sums);
            }
            (*i, sums)
        }))
    }

    /// One part's numbers fitted, each taken to be right where `live` has it until the games say
    /// otherwise. `doc` is left where the last pass priced it.
    fn part(&self, part: Part, live: &Value, doc: &mut Value) -> Result<FittedPart, String> {
        let numbers: Vec<Number> = numbers(live).into_iter().filter(|number| number.part == part).collect();
        // the steps each has come from `live`
        let mut gone = vec![0.0; numbers.len()];
        for pass in 1.. {
            let sums = self.squares(part, &numbers, doc)?;
            let room: Vec<(f64, f64)> = numbers.iter().map(|number| number.room(doc)).collect();
            let solved = |keep: &dyn Fn(usize) -> bool, room: &[(f64, f64)]| -> Result<Solved, String> {
                let kept: Vec<&Squares> = sums.iter().filter(|(i, _)| keep(*i)).map(|(_, sums)| sums).collect();
                solve(&kept, &gone, room).ok_or_else(|| format!("{part:?}: the seasons say nothing of its numbers"))
            };
            let ahead: Vec<(f64, f64)> = room.iter().map(|room| within(*room, 0.0)).collect();
            let all = solved(&|_| true, &ahead)?;
            // another pass would move every number by less than it could be off by anyway
            let settled = all.steps.iter().zip(&all.give).all(|(step, give)| step.abs() <= *give);
            if settled || pass == PASSES {
                // the passes before this one had the season left out in them too: without it a number may
                // go all the way back
                let back: Vec<(f64, f64)> = room.iter().zip(&gone).map(|(room, gone)| within(*room, *gone)).collect();
                let without = (0..self.seasons.len())
                    .map(|out| Ok(on(&gone, &solved(&|season| season != out, &back)?.steps)))
                    .collect::<Result<_, String>>()?;
                return Ok(FittedPart { steps: on(&gone, &all.steps), without, numbers });
            }
            gone = on(&gone, &all.steps);
            place(doc, live, &numbers, &gone);
        }
        unreachable!("the last pass returns")
    }

    /// Each season on the numbers `without` it, beside the same season on `live`: the two boards.
    fn held_out(
        &self,
        live: &Coefficients,
        without: &[Coefficients],
        weights: &BTreeMap<String, f64>,
    ) -> Result<(Board, Board, usize, usize), String> {
        let [morning, tipoff] = Replayed::settings(weights);
        let (mut base, mut fitted) = (Board::default(), Board::default());
        let (mut nights, mut lines) = (0, 0);
        for (season, others) in self.seasons.iter().zip(without) {
            let (season, coeffs) = (std::slice::from_ref(season), [live.clone(), others.clone()]);
            let mornings = replay(season, &coeffs, self.chances, &morning, self.threads)?;
            let tipoffs = replay(season, &coeffs, self.chances, &tipoff, self.threads)?;
            let own = mornings[0].nights.iter().filter(|night| night.days_ahead == 0);
            own.for_each(|night| (nights, lines) = (nights + 1, lines + night.played));
            let runs = mornings.into_iter().zip(tipoffs).map(|(morning, tipoff)| Replayed { morning, tipoff });
            for (board, run) in [&mut base, &mut fitted].into_iter().zip(runs) {
                board.extend(Board::of(&run));
            }
        }
        Ok((base, fitted, nights, lines))
    }
}

/// One part's numbers fitted.
struct FittedPart {
    numbers: Vec<Number>,
    /// Where all the seasons put them, in steps from the live ones.
    steps: Vec<f64>,
    /// And where the others do, for each season left out.
    without: Vec<Vec<f64>>,
}

/// The steps come so far with a pass's own on top.
fn on(gone: &[f64], steps: &[f64]) -> Vec<f64> {
    gone.iter().zip(steps).map(|(gone, step)| gone + step).collect()
}

/// What a pass may use of the `room` a number has: a stride either way, and the whole way back from the
/// `gone` steps it has come.
fn within((down, up): (f64, f64), gone: f64) -> (f64, f64) {
    (down.max((-gone).min(0.0) - STRIDE), up.min((-gone).max(0.0) + STRIDE))
}

/// `value` as a refit writes it: `DIGITS` digits, the rest being luck.
fn short(value: f64) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return value;
    }
    let to = 10f64.powi(DIGITS - 1 - value.abs().log10().floor() as i32);
    (value * to).round() / to
}

/// Every number of `doc` that is no longer what `was` has, written `short`.
fn shorten(doc: &mut Value, was: &Value) {
    match doc {
        Value::Array(all) => {
            all.iter_mut().zip(was.as_array().into_iter().flatten()).for_each(|(v, was)| shorten(v, was))
        }
        Value::Object(all) => all.iter_mut().for_each(|(key, v)| shorten(v, &was[key])),
        Value::Number(number) if number.as_f64() != was.as_f64() => {
            *doc = number.as_f64().map(short).into();
        }
        _ => {}
    }
}

/// Fit `live`, the coefficients in force, on `seasons` again. `base` is the version this build carries.
pub fn refit(
    seasons: &[Season],
    chances: &StatusTable,
    base: &str,
    live: &Weights,
    weights: &BTreeMap<String, f64>,
    threads: usize,
) -> Result<Refit, String> {
    let past = Past::of(seasons, chances, threads);
    let Weights { read, doc: live } = live;
    let mut doc = live.clone();
    if let Some(all) = doc.as_object_mut() {
        // what earlier fits noted of themselves is not of this one
        all.retain(|part, _| !is_record(part));
    }
    let mut parts = Vec::new();
    for part in PARTS {
        parts.push(past.part(part, live, &mut doc)?);
    }
    let mut without = vec![doc.clone(); seasons.len()];
    for FittedPart { numbers, steps, without: others } in &parts {
        without.iter_mut().zip(others).for_each(|(doc, steps)| place(doc, live, numbers, steps));
        place(&mut doc, live, numbers, steps);
    }
    shorten(&mut doc, live);
    Coefficients::from_json(&doc)?;

    let others: Vec<Coefficients> = without.iter().map(Coefficients::from_json).collect::<Result<_, _>>()?;
    let (was, is, nights, lines) = past.held_out(read, &others, weights)?;
    let (mut board, mut groups) = (was.marks(&is), was.groups(&is));
    // on one stretch alone nothing says how far luck moves a figure, and nothing can be made of it
    board.retain(|mark| mark.held.noise.is_finite());
    groups.retain(|mark| mark.held.noise.is_finite());
    let verdict = Verdict::of(&board);
    let spared = groups.iter().all(|group| group.reads != Reads::Worse || -group.held.gain < TOLERATED);

    let numbers = numbers(live).into_iter().filter(|number| number.value(live) != number.value(&doc));
    let mut moved: Vec<Moved> = numbers
        .map(|number| Moved {
            name: number.name(),
            was: number.value(live),
            now: number.value(&doc),
            steps: short(number.steps(live, &doc)),
        })
        .collect();
    moved.sort_by(|a, b| b.steps.abs().total_cmp(&a.steps.abs()));
    Ok(Refit {
        base: base.into(),
        held_to: read.version.clone(),
        weights: doc,
        moved,
        seasons: seasons.iter().map(|season| season.label.clone()).collect(),
        nights,
        lines,
        verdict,
        passes: verdict == Verdict::Better && spared,
        board,
        groups,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coefficients::bundled_doc;
    use crate::replay::tests::season_of;

    fn found(threads: usize) -> Refit {
        let mut seasons = [season_of(120), season_of(90)];
        seasons[1].label = "2024-25".into();
        let live = Weights::bundled().unwrap();
        let weights = BTreeMap::from([("pts".to_string(), 1.0), ("reb".to_string(), 1.2)]);
        refit(&seasons, &StatusTable::default(), &live.read.version, &live, &weights, threads).unwrap()
    }

    #[test]
    fn a_season_left_out_takes_back_all_it_did() {
        // three steps down by now: another pass goes one further, and a fit without the season that asked
        // for them may go back up to where the number was, and a step past it
        assert_eq!(within((-9.0, 9.0), 0.0), (-1.0, 1.0));
        assert_eq!(within((-9.0, 9.0), -3.0), (-1.0, 4.0));
        assert_eq!(within((-9.0, 9.0), 2.0), (-3.0, 1.0));
        // never past the number's own bounds
        assert_eq!(within((0.0, 3.5), -3.0), (0.0, 3.5));
    }

    #[test]
    fn a_refit_is_the_same_document_with_its_numbers_moved() {
        let (own, found) = (bundled_doc().unwrap(), found(3));
        assert_eq!((&found.base, &found.held_to), (&found.held_to, &own["version"].as_str().unwrap().to_string()));
        assert_eq!(found.seasons, ["2025-26", "2024-25"]);
        assert!(found.nights > 80 && found.lines == 3 * found.nights, "{} nights", found.nights);

        // what the engine reads as version 7 of the file it carries
        let read = Coefficients::refitted(&own, &found.weights, 7).unwrap();
        assert_eq!(read.version, format!("{}+fit-7", found.base));
        assert!(found.weights.get("backtest").is_none() && found.weights.get("chance_fit").is_none());

        // every number that moved is named, the furthest first, as the document has it
        assert!(!found.moved.is_empty());
        assert!(found.moved.windows(2).all(|two| two[0].steps.abs() >= two[1].steps.abs()));
        let numbers = numbers(&own);
        for number in &numbers {
            let moved = found.moved.iter().find(|moved| moved.name == number.name());
            let (was, is) = (number.value(&own), number.value(&found.weights));
            assert_eq!(moved.map_or((was, was), |moved| (moved.was, moved.now)), (was, is), "{}", number.name());
        }
        // three players who play every night of theirs: the board has them, and the gate has read it
        assert!(!found.board.is_empty());
        let better = found.verdict == Verdict::Better;
        assert!(better || !found.passes);

        // the order the work was done in changes nothing
        let again = serde_json::to_string(&super::tests::found(1)).unwrap();
        assert_eq!(serde_json::to_string(&found).unwrap(), again);
    }

    #[test]
    fn a_fitted_number_has_four_digits_and_the_others_are_as_they_were() {
        let was = serde_json::json!({"a": 0.123456, "b": [8, 20000.0, 0.0], "c": {"d": 1.5}});
        let mut doc = serde_json::json!({"a": 0.123456, "b": [8.123456, 96123.4, -0.0123456], "c": {"d": 1.5}});
        shorten(&mut doc, &was);
        assert_eq!(doc, serde_json::json!({"a": 0.123456, "b": [8.123, 96120.0, -0.01235], "c": {"d": 1.5}}));
    }

    #[test]
    fn a_refit_needs_two_seasons_and_stats_it_knows() {
        let preseason = serde_json::json!({
            "version": "test", "curve": {}, "gp_beta": [], "weights": [5.0], "reg_minutes": 500.0, "reg_games": 20.0,
            "gp_mean": 0.7, "gp_shrink": 0.5, "espn_weight": 0.5, "rookie_gp_mean": 0.6,
        });
        let ask = |seasons: &[&str], stat: &str| RefitRequest {
            seasons: seasons.iter().map(|season| season.to_string()).collect(),
            weights: BTreeMap::from([(stat.to_string(), 1.0)]),
            preseason: serde_json::from_value(preseason.clone()).unwrap(),
        };
        assert!(ask(&["2024-25", "2025-26"], "pts").check().is_ok());
        assert!(ask(&["2025-26"], "pts").check().unwrap_err().contains("two or more"));
        assert!(ask(&["2025-26", "2025-26"], "pts").check().is_err());
        assert!(ask(&["2024-25", "2025-26"], "dunks").check().unwrap_err().contains("dunks"));
    }
}
