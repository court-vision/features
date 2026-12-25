//! A night's projection as the steps that add up to it: his usual line, then what each part of the
//! model moves it by, down to the line his readers were told.
//!
//! The parts are the live ideas of `experiments/ideas.json`: each names the step it belongs to, so an
//! idea that goes live takes its place here by the same change that adopts it. A step is worked out by
//! pricing the morning with its parts and every later step's taken away, then with its own put back:
//! what that moves is what the step is worth to him that night. The order is fixed, and what two steps
//! do only together goes to the later one.
//!
//! Every line here is what he does if he plays. The parts that move only the chance that he does are
//! the ideas whose step is `chance`, and no line has them.

use std::collections::HashMap;

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::coefficients::Coefficients;
use crate::contract::priced_on;
use crate::experiments::{set, Idea};
use crate::model::Line;
use crate::opponent::Opponents;
use crate::snapshot::{build_reading, build_rows, build_unnoted, Inputs};

/// What a part of the model does to a night.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "LineStep")]
pub enum Step {
    /// His season so far, every game alike, and a few games of his preseason projection.
    Usual,
    /// His newest games count for more.
    Recent,
    /// Who of his teammates is out, held to who was in the games he has played.
    Teammates,
    /// The first games after an absence.
    Back,
    /// How the league scores against what was projected of it, and how the young get better.
    League,
    /// A note on his minutes or his share of the ball, by hand or the analyst's.
    Note,
    /// Who the game is against, and where.
    Opponent,
    /// Whether he plays: no step of his line.
    Chance,
}

/// The steps of a line, in the order they are put back.
pub const STEPS: [Step; 7] =
    [Step::Usual, Step::Recent, Step::Teammates, Step::Back, Step::League, Step::Note, Step::Opponent];

impl Step {
    /// The numbers that take away what no idea of the list stands for.
    fn off(self) -> &'static [(&'static str, f64)] {
        match self {
            Step::Recent => &[("minutes.half_life", 0.0)],
            Step::Teammates => &[("minutes.situation_slope", 0.0), ("usage_slope", 0.0)],
            _ => &[],
        }
    }
}

/// A player's line on a night after each of `STEPS`: his minutes, then the twelve stats.
pub type Climb = Vec<(f64, Line)>;

/// The coefficients `doc` with the parts of every step after `last` taken away.
fn up_to(doc: &Value, live: &[Idea], last: Step) -> Result<Coefficients, String> {
    let mut doc = doc.clone();
    for step in STEPS.into_iter().filter(|step| *step > last) {
        for (path, value) in step.off() {
            set(&mut doc, path, *value)?;
        }
        for idea in live.iter().filter(|idea| idea.step == Some(step)) {
            // a live part is taken away in one way
            for (path, value) in idea.variants().into_iter().next().unwrap_or_default() {
                set(&mut doc, &path, value)?;
            }
        }
    }
    Coefficients::from_json(&doc)
}

/// The steps of every player's line on `night`, as `inputs` had the morning, on the coefficients `doc`.
/// `ideas`: the list the live parts are read from.
pub fn climbs(
    inputs: &Inputs,
    doc: &Value,
    ideas: &[Idea],
    analyst: bool,
    night: NaiveDate,
) -> Result<HashMap<i64, Climb>, String> {
    let mut out: HashMap<i64, Climb> = HashMap::new();
    for step in STEPS {
        let coeffs = up_to(doc, ideas, step)?;
        let build = if step >= Step::Note { build_reading } else { build_unnoted };
        let opponents = coeffs.opponent.as_ref().map(|o| Opponents::of(o, &inputs.lines, &inputs.games));
        for row in build_rows(inputs, &build(inputs, &coeffs, analyst), &coeffs) {
            let usual = priced_on(&row, night);
            let team = row.raw.team.as_deref();
            let against = opponents.as_ref().zip(team).and_then(|(of, team)| of.night(team, night));
            let said = against.map_or(usual, |night| night.priced(&usual));
            out.entry(row.player).or_default().push((said.minutes, said.line));
        }
    }
    // the same players at every step: what a step changes is what a morning says of them
    out.retain(|_, climb| climb.len() == STEPS.len());
    Ok(out)
}
