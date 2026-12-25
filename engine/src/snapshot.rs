//! The morning build: every player's projection for a morning, as the row `nba.player_projections`
//! stores under source `cv_live`. A port of what the data platform's `pipelines/live_projection.py`
//! does once its inputs are loaded (`build_rows`, `row_of`), with the notes laid on as
//! `services/live_projection_inputs.py` lays them.
//!
//! The reads themselves (box scores, schedule, projections, profiles, ages, positions, verdicts,
//! notes) come from Postgres in step 2; here `Inputs` is what they load.

use std::collections::{HashMap, HashSet};

use chrono::{NaiveDate, NaiveDateTime};
use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::coefficients::Coefficients;
use crate::contract::Game;
use crate::model::{
    blend_rates, build_morning, near_share, project, Availability, BoxLine, GameAhead, Line, Morning, Parts, Positions,
    Prior, Projection, Status, Word,
};
use crate::notes::{noted_inputs, with_analyst_notes, Note, Noted};
use crate::pyfloat;

/// The source the morning's rows are stored under.
pub const SOURCE: &str = "cv_live";
const RATE_DECIMALS: usize = 5;
const TIMELINE_CHANCE_STEP: f64 = 0.04;
const TIMELINE_MINUTES_STEP: f64 = 0.6;
const TIMELINE_USAGE_STEP: f64 = 0.01;

/// Everything one morning's build reads.
#[derive(Clone, Debug)]
pub struct Inputs {
    pub season: String,
    pub as_of: NaiveDate,
    /// This season's regular-season lines through `as_of`: a game of the day has lines only once
    /// it is over.
    pub lines: Vec<BoxLine>,
    /// The games of `as_of` already over: they count as played.
    pub finished: HashSet<String>,
    /// Each team's regular-season game days from the morning on.
    pub ahead: HashMap<String, Vec<NaiveDate>>,
    /// Every game of the season fantasy counts, played or not, the Cup final included: who each night is
    /// against, and what the teams have given up so far (`opponent`).
    pub games: Vec<Game>,
    /// The preseason projection, and which source it came from.
    pub priors: HashMap<i64, Prior>,
    pub prior_source: Option<String>,
    /// Where each player is now, in the order the profiles were read.
    pub teams: IndexMap<i64, String>,
    pub ages: HashMap<i64, f64>,
    /// Each player's position letters (`nba.players.position`), for those that have one.
    pub positions: HashMap<i64, String>,
    /// The availability feed and curated return dates, before the notes are laid over them.
    pub known: HashMap<i64, Availability>,
    /// Each player's live season note written by hand.
    pub notes: HashMap<i64, Note>,
    /// The analyst's live notes, when the analyst is live; `None` when it is not.
    pub analyst_notes: Option<Vec<Note>>,
    /// Each player's most recent game before the morning, as the Eastern time it tipped.
    pub last_played: HashMap<i64, NaiveDateTime>,
    /// Each player's standing verdicts with the chance behind each, and the adopted status table
    /// they were read with (its `nba.status_chances` id; `None`: the hand-set chances alone).
    pub statuses: HashMap<i64, Status>,
    pub status_table: Option<i64>,
    /// What the injury reports have and have not said of each player's next game.
    pub words: HashMap<i64, Word>,
}

/// What a row's `raw.version` says it was built with: the coefficients, and the status table read
/// (`+status-<its id>`, `+status-fixed` for the hand-set chances alone). Python: `projection_version`.
pub fn projection_version(coeffs: &Coefficients, status_table: Option<i64>) -> String {
    match status_table {
        Some(id) => format!("{}+status-{id}", coeffs.version),
        None => format!("{}+status-fixed", coeffs.version),
    }
}

/// One morning built: the notes as they stand, the season as the model reads it, and every
/// player's projection.
#[derive(Clone, Debug)]
pub struct Build {
    pub noted: Noted,
    pub analyst_notes: usize,
    pub morning: Morning,
    pub projections: IndexMap<i64, Projection>,
}

/// The season's notes as a morning reads them: the ones written by hand, and under them the
/// analyst's when the inputs carry them. With them, how many of the analyst's are read.
pub fn noted(inputs: &Inputs) -> (Noted, usize) {
    noted_reading(inputs, true)
}

/// `noted`, or with `analyst` false the notes written by hand alone, whatever the inputs carry.
pub fn noted_reading(inputs: &Inputs, analyst: bool) -> (Noted, usize) {
    let noted = noted_inputs(&inputs.known, inputs.notes.clone(), inputs.as_of, &inputs.last_played);
    match &inputs.analyst_notes {
        Some(theirs) if analyst => with_analyst_notes(&noted, theirs, &inputs.known, inputs.as_of, &inputs.last_played),
        _ => (noted, 0),
    }
}

/// Build the morning: what `LiveProjectionPipeline.execute` does after its reads.
pub fn build(inputs: &Inputs, coeffs: &Coefficients) -> Build {
    build_reading(inputs, coeffs, true)
}

/// `build`, or with `analyst` false the same morning on the notes written by hand alone: the two
/// projections the data platform's analyst stores side by side.
pub fn build_reading(inputs: &Inputs, coeffs: &Coefficients, analyst: bool) -> Build {
    let (noted, analyst_notes) = noted_reading(inputs, analyst);
    build_noted(inputs, coeffs, noted, analyst_notes)
}

/// The morning with one player's note replaced by `note`, or taken away (`None`): whichever note
/// he has, by hand or the analyst's, gives way to it, and every other player keeps his. What the
/// projections editor's preview prices (`LiveInputs.with_note` in the data platform).
pub fn build_trying(inputs: &Inputs, coeffs: &Coefficients, player_id: i64, note: Option<Note>) -> Build {
    let (standing, analyst_notes) = noted(inputs);
    let mut notes = standing.notes;
    notes.remove(&player_id);
    if let Some(note) = note {
        notes.insert(player_id, note);
    }
    let tried = noted_inputs(&inputs.known, notes, inputs.as_of, &inputs.last_played);
    build_noted(inputs, coeffs, tried, analyst_notes)
}

/// `build_reading` with nobody's minutes or usage taken from his note. What a note says of his games
/// stands: whoever is out is out for the teammates too.
pub fn build_unnoted(inputs: &Inputs, coeffs: &Coefficients, analyst: bool) -> Build {
    let (noted, analyst_notes) = noted_reading(inputs, analyst);
    build_noted(inputs, coeffs, Noted { role_notes: HashMap::new(), ..noted }, analyst_notes)
}

/// The morning under the notes as `noted` has them.
fn build_noted(inputs: &Inputs, coeffs: &Coefficients, noted: Noted, analyst_notes: usize) -> Build {
    let positions = Positions { of: inputs.positions.clone(), lift: coeffs.position_lift };
    let morning = build_morning(
        &inputs.lines,
        &inputs.priors,
        &inputs.ahead,
        inputs.as_of,
        &inputs.teams,
        &inputs.ages,
        &positions,
        &inputs.finished,
    );
    let mut projections = project(&morning, coeffs, &noted.known, &noted.role_notes, &inputs.statuses, &inputs.words);
    for (pid, note) in &noted.notes {
        // Which note an absence was read from, for the reasons shown later
        if noted.standings[pid].games {
            if let Some(known) = projections.get_mut(pid).and_then(|p| p.parts.known.as_mut()) {
                known.note = Some(note.id);
            }
        }
    }
    Build { noted, analyst_notes, morning, projections }
}

/// A line by stat name, as stored and as served.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StatLine {
    pub pts: f64,
    pub reb: f64,
    pub ast: f64,
    pub stl: f64,
    pub blk: f64,
    pub tov: f64,
    pub fgm: f64,
    pub fga: f64,
    pub fg3m: f64,
    pub fg3a: f64,
    pub ftm: f64,
    pub fta: f64,
}

impl StatLine {
    pub fn from_line(line: &Line) -> Self {
        let [pts, reb, ast, stl, blk, tov, fgm, fga, fg3m, fg3a, ftm, fta] = *line;
        StatLine { pts, reb, ast, stl, blk, tov, fgm, fga, fg3m, fg3a, ftm, fta }
    }

    pub fn to_line(&self) -> Line {
        [
            self.pts, self.reb, self.ast, self.stl, self.blk, self.tov, self.fgm, self.fga, self.fg3m, self.fg3a,
            self.ftm, self.fta,
        ]
    }

    /// Each stat rounded as Python's `round(x, digits)`.
    pub fn rounded(line: &Line, digits: usize) -> Self {
        Self::from_line(&line.map(|v| pyfloat::round(v, digits)))
    }
}

/// The stored line: per game when he plays, minutes included.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StoredLine {
    #[serde(flatten)]
    pub stats: StatLine,
    pub min: f64,
}

/// One run of alike games: first day, last day, games, chance, minutes, usage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(inline)]
pub struct Run(pub NaiveDate, pub NaiveDate, pub usize, pub f64, pub f64, pub f64);

/// What he does per minute on the row's own day, counting half as much every `half_life_days` after
/// it, where the season's rates take over.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StoredNear {
    pub rates: StatLine,
    pub half_life_days: f64,
}

/// What the row keeps in `raw`.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "ProjectionRaw")]
pub struct Raw {
    pub version: String,
    pub games: f64,
    pub team: Option<String>,
    /// Per minute over the rest of the season.
    pub rates: StatLine,
    /// Per minute now, when the coefficients have it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub near: Option<StoredNear>,
    /// The games ahead, in runs of alike ones: first day, last day, games, chance, minutes, usage.
    pub timeline: Vec<Run>,
    pub parts: Parts,
    pub prior: Option<String>,
}

/// One player's projection as his `nba.player_projections` row (less `pipeline_run_id`).
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "ProjectionRow")]
pub struct Row {
    pub player: i64,
    pub season: String,
    pub source: String,
    pub as_of_date: NaiveDate,
    #[serde(flatten)]
    pub line: StoredLine,
    pub projected_gp: i64,
    pub raw: Raw,
}

impl Row {
    /// Per minute in a game on `day`, as `Projection::rates_on` has it, from the stored rates.
    pub fn rates_on(&self, day: NaiveDate) -> Line {
        stored_rates_on(&self.raw.rates, self.raw.near.as_ref(), self.as_of_date, day)
    }
}

/// What a row stored on `as_of` says a player does per minute in a game on `day`.
pub fn stored_rates_on(season: &StatLine, near: Option<&StoredNear>, as_of: NaiveDate, day: NaiveDate) -> Line {
    let season = season.to_line();
    match near {
        None => season,
        Some(near) => blend_rates(&season, &near.rates.to_line(), near_share(as_of, day, near.half_life_days)),
    }
}

/// `games_ahead` as runs of alike games. A regular's second nights are runs of one game, their chance being
/// lower; the rest of a healthy player's games on a healthy team are alike.
pub fn compress(games: &[GameAhead]) -> Vec<Run> {
    let mut runs: Vec<Vec<&GameAhead>> = Vec::new();
    for game in games {
        let fits = runs.last().is_some_and(|run| {
            let head = run[0];
            (game.chance - head.chance).abs() <= TIMELINE_CHANCE_STEP
                && (game.minutes - head.minutes).abs() <= TIMELINE_MINUTES_STEP
                && (game.usage - head.usage).abs() <= TIMELINE_USAGE_STEP
        });
        if fits {
            runs.last_mut().unwrap().push(game);
        } else {
            runs.push(vec![game]);
        }
    }
    runs.iter()
        .map(|run| {
            let n = run.len() as f64;
            Run(
                run[0].day,
                run[run.len() - 1].day,
                run.len(),
                pyfloat::round(pyfloat::sum(run.iter().map(|g| g.chance)) / n, 3),
                pyfloat::round(pyfloat::sum(run.iter().map(|g| g.minutes)) / n, 1),
                pyfloat::round(pyfloat::sum(run.iter().map(|g| g.usage)) / n, 3),
            )
        })
        .collect()
}

/// One player's projection as his row.
pub fn row_of(p: &Projection, season: &str, as_of: NaiveDate, prior_source: Option<&str>, version: &str) -> Row {
    Row {
        player: p.player_id,
        season: season.to_string(),
        source: SOURCE.to_string(),
        as_of_date: as_of,
        line: StoredLine { stats: StatLine::rounded(&p.per_game, 2), min: pyfloat::round(p.minutes, 2) },
        projected_gp: pyfloat::round_int(p.games),
        raw: Raw {
            version: version.to_string(),
            games: pyfloat::round(p.games, 2),
            team: p.team.clone(),
            rates: StatLine::rounded(&p.rates, RATE_DECIMALS),
            near: p.near.as_ref().map(|near| StoredNear {
                rates: StatLine::rounded(&near.rates, RATE_DECIMALS),
                half_life_days: near.half_life,
            }),
            timeline: compress(&p.games_ahead),
            parts: p.parts.clone(),
            prior: prior_source.map(str::to_string),
        },
    }
}

/// The morning's rows, in the order the model holds its players.
pub fn build_rows(inputs: &Inputs, built: &Build, coeffs: &Coefficients) -> Vec<Row> {
    let version = projection_version(coeffs, inputs.status_table);
    built
        .projections
        .values()
        .map(|p| row_of(p, &inputs.season, inputs.as_of, inputs.prior_source.as_deref(), &version))
        .collect()
}
