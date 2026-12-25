//! The ideas for the model and what became of them (`POST /v1/experiments`).
//!
//! Three files beside the code, so an idea, its numbers and the change that adopts it are reviewed
//! and kept together:
//!
//! - `experiments/ideas.json`: every idea (`Idea`). One that is `new` changes a number the engine
//!   has, or one it reads and the live coefficients leave out (`OPTIONAL`). A `live` one takes a
//!   part of the model away, to see what it is worth;
//! - `experiments/log.jsonl`: every run of one, the ones that lost too, a line each, oldest first
//!   (`Tried`). `replay try` writes them (`replay::trial`), and nothing edits them;
//! - `experiments/earlier.json`: what was measured before the scoreboard (`Earlier`).
//!
//! They hold no player and no price: a run is sums over seasons.

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::coefficients::{self, Coefficients};
use crate::replay::board::shown;
use crate::replay::report::{Compared, Reads, MATTERS};
use crate::steps::Step;

const IDEAS: &str = include_str!("../experiments/ideas.json");
const LOG: &str = include_str!("../experiments/log.jsonl");
const EARLIER: &str = include_str!("../experiments/earlier.json");

/// The numbers the engine reads when the coefficients have them, and does without when they do not.
/// An idea may set one that is not there; any other path must name a number that is.
pub const OPTIONAL: [&str; 8] = [
    "minutes.near_memory",
    "minutes.near_memory_half_life",
    "minutes.near_memory_regular",
    "near_rates.form_games",
    "near_rates.form_weight",
    "opponent.games",
    "opponent.home",
    "opponent.lopsided",
];

/// The most models one idea may be run as.
pub const MOST_VARIANTS: usize = 24;

/// Coefficients an idea sets, by their path in the document.
pub type Values = BTreeMap<String, f64>;

/// Whether an idea adds to the live model or takes a part of it away.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "IdeaKind")]
pub enum Kind {
    /// Something the live model does not do.
    New,
    /// Something it does, taken away.
    Live,
}

/// What an idea is meant to move. Its values are picked on this, and it is judged on the whole board.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "IdeaAim")]
pub enum Aim {
    #[default]
    Points,
    Minutes,
    Chance,
}

/// One idea, as `ideas.json` has it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Idea {
    pub id: String,
    pub name: String,
    /// The name again in a few words, for a `live` one: what it is called inside its step.
    #[serde(default)]
    pub short: Option<String>,
    pub why: String,
    pub kind: Kind,
    /// The step of a night's line a `live` one belongs to (`steps`).
    #[serde(default)]
    pub step: Option<Step>,
    /// The piece of the coefficients' version that changed when a `live` one was adopted: `near` for
    /// `near-2026-12-20`.
    #[serde(default)]
    pub part: Option<String>,
    /// The day the part went live, for a `live` one.
    #[serde(default)]
    pub since: Option<NaiveDate>,
    #[serde(default)]
    pub aim: Aim,
    /// The values to try for each coefficient: every combination is one variant.
    #[serde(default)]
    pub grid: BTreeMap<String, Vec<f64>>,
    /// Or the variants themselves.
    #[serde(default, rename = "try")]
    pub sets: Vec<Values>,
    /// What the engine has to learn before it can be tried.
    #[serde(default)]
    pub needs: Option<String>,
}

impl Idea {
    /// How many sets of values it is tried with, counted without writing them out.
    fn models(&self) -> usize {
        let each = self.grid.values().map(Vec::len);
        let combined = if self.grid.is_empty() { 0 } else { each.fold(1, usize::saturating_mul) };
        self.sets.len().saturating_add(combined)
    }

    /// Every set of values it is tried with.
    pub fn variants(&self) -> Vec<Values> {
        let mut found = self.sets.clone();
        if !self.grid.is_empty() {
            let mut combined = vec![Values::new()];
            for (path, values) in &self.grid {
                combined = combined
                    .into_iter()
                    .flat_map(|set| {
                        values.iter().map(move |value| {
                            let mut set = set.clone();
                            set.insert(path.clone(), *value);
                            set
                        })
                    })
                    .collect();
            }
            found.extend(combined);
        }
        found
    }
}

/// The coefficients with an idea's values in them.
pub fn with(doc: &Value, values: &Values) -> Result<Coefficients, String> {
    let mut doc = doc.clone();
    for (path, value) in values {
        set(&mut doc, path, *value)?;
    }
    Coefficients::from_json(&doc)
}

/// Change a number of the document: `path` must name one that is there, or an `OPTIONAL` one.
pub fn set(doc: &mut Value, path: &str, value: f64) -> Result<(), String> {
    let mut keys: Vec<&str> = path.split('.').collect();
    let key = keys.pop().unwrap_or_default();
    if let (true, [block], Value::Object(map)) = (OPTIONAL.contains(&path), &keys[..], &mut *doc) {
        // the whole block may be one the live file leaves out
        map.entry(*block).or_insert_with(|| Value::Object(Default::default()));
    }
    let inside = keys.into_iter().try_fold(doc, |at, key| match at {
        Value::Object(map) => map.get_mut(key),
        Value::Array(list) => key.parse::<usize>().ok().and_then(|i| list.get_mut(i)),
        _ => None,
    });
    let at = match inside {
        Some(Value::Object(map)) => {
            if OPTIONAL.contains(&path) && !map.contains_key(key) {
                map.insert(key.to_string(), Value::from(value));
            }
            map.get_mut(key)
        }
        Some(Value::Array(list)) => key.parse::<usize>().ok().and_then(|i| list.get_mut(i)),
        _ => None,
    };
    match at {
        Some(number @ Value::Number(_)) => {
            *number = Value::from(value);
            Ok(())
        }
        Some(_) => Err(format!("{path}: not a number in the coefficients")),
        None => Err(format!("{path}: not in the coefficients")),
    }
}

/// When a night was priced, or what was, for a figure of the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "BoardWhen")]
pub enum When {
    /// That morning, on the injury report of the evening before.
    Tonight,
    /// The same nights as the lineups lock, on the day's own report: who is out is mostly known.
    Tipoff,
    /// Seven days ahead.
    Week,
    /// Twenty-eight days ahead.
    Month,
    /// All the games left.
    RestOfSeason,
}

/// What the board judges.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "BoardFigure")]
pub enum Figure {
    /// The typical miss of a line, in points.
    Points,
    Minutes,
    /// The typical miss in points had his minutes been known.
    PointsAtHisMinutes,
    /// Brier's score of the chance to play.
    Chance,
    /// The typical miss in games played.
    Games,
    /// The points a night's three best pickups came to, each. Higher is better.
    Pickups,
    /// The share of close start-or-sit calls it had right. Higher is better.
    CloseCalls,
}

/// One line of the board: an idea held to the model it was tried on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "BoardMark")]
pub struct Mark {
    pub when: When,
    pub figure: Figure,
    #[serde(flatten)]
    pub held: Compared,
    pub reads: Reads,
}

/// The morning's points again, for the players alike in one way (`scorecard::Group`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "GroupMark")]
pub struct GroupMark {
    pub by: String,
    pub key: String,
    #[serde(flatten)]
    pub held: Compared,
    pub reads: Reads,
}

/// What a run came to, over the whole board.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "IdeaVerdict")]
pub enum Verdict {
    /// Better at something, and worse at nothing by more than `TOLERATED`.
    Better,
    /// Better at one thing and worse at another, and neither is small beside the other.
    Mixed,
    /// Nothing that could be told from luck, or that mattered.
    Same,
    Worse,
}

/// How much worse one thing may get, in typical misses, beside a larger gain: what the gate for going
/// live allows (0.2%). A gain this small does not make up for a larger loss either.
pub const TOLERATED: f64 = 0.002;

impl Verdict {
    pub fn of(board: &[Mark]) -> Verdict {
        // the largest change of a kind, in typical misses
        let most = |reads: Reads| {
            let sizes = board.iter().filter(|mark| mark.reads == reads);
            sizes.map(|mark| mark.held.gain.abs() * MATTERS / shown(mark.figure).matters()).fold(0.0, f64::max)
        };
        match (most(Reads::Better), most(Reads::Worse)) {
            (0.0, 0.0) => Verdict::Same,
            (up, down) if down == 0.0 || down < TOLERATED && up >= TOLERATED => Verdict::Better,
            (up, down) if up == 0.0 || up < TOLERATED && down >= TOLERATED => Verdict::Worse,
            _ => Verdict::Mixed,
        }
    }
}

/// One run of an idea.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "IdeaRun")]
pub struct Tried {
    pub idea: String,
    pub on: NaiveDate,
    /// The coefficients it was held to.
    pub model: String,
    pub seasons: Vec<String>,
    /// The nights priced on their own morning, and the lines of players who played on them.
    pub nights: usize,
    pub lines: usize,
    /// The sets of values it was tried with.
    pub variants: usize,
    /// The best of them over every season: what would go live.
    pub values: Values,
    /// The seasons whose values, picked on all the others, were those too.
    pub agreed: usize,
    pub verdict: Verdict,
    /// Each season on the values the other seasons picked.
    pub board: Vec<Mark>,
    pub groups: Vec<GroupMark>,
}

/// One idea as the route tells it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "ListedIdea")]
pub struct Listed {
    pub id: String,
    pub name: String,
    /// What a live part is called inside its step, the step, and the piece of the coefficients' version
    /// that changed when it was adopted (`near` for `near-2026-12-20`).
    pub short: Option<String>,
    pub why: String,
    pub kind: Kind,
    pub step: Option<Step>,
    pub part: Option<String>,
    pub since: Option<NaiveDate>,
    pub aim: Aim,
    pub needs: Option<String>,
    /// The sets of values a run tries.
    pub variants: usize,
    /// The newest first.
    pub runs: Vec<Tried>,
}

/// An idea measured before the scoreboard: a correction to the next game's line, sized on the
/// seasons before the one it was scored on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "EarlierIdea")]
pub struct Earlier {
    pub group: String,
    pub name: String,
    /// How much smaller the typical miss was with it, as a share, and the range luck leaves.
    pub gain: f64,
    pub low: f64,
    pub high: f64,
}

/// Nothing to say: the whole list is the answer.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
// a message of no fields says so: schemars leaves the key out, and the type registry asks for it
#[schemars(extend("properties" = {}))]
pub struct ExperimentsRequest {}

/// Every idea and every run.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct ExperimentsAnswer {
    /// The coefficients this build prices on.
    pub model: String,
    /// In the order of the file.
    pub ideas: Vec<Listed>,
    pub earlier: Vec<Earlier>,
}

/// The ideas of a file like `ideas.json`: no id twice, and each either to be tried or saying what it needs.
pub fn ideas(text: &str) -> Result<Vec<Idea>, String> {
    let ideas: Vec<Idea> = serde_json::from_str(text).map_err(|e| format!("ideas: {e}"))?;
    let mut seen = HashSet::new();
    for idea in &ideas {
        if idea.grid.values().any(Vec::is_empty) {
            return Err(format!("ideas: {} has a number with no values to try", idea.id));
        }
        let variants = idea.models();
        if !seen.insert(&idea.id) {
            return Err(format!("ideas: {} is there twice", idea.id));
        }
        if (variants == 0) != idea.needs.is_some() {
            return Err(format!("ideas: {} has values to try, or says what it needs first", idea.id));
        }
        if variants > MOST_VARIANTS {
            return Err(format!("ideas: {} is {variants} models, and {MOST_VARIANTS} is the most", idea.id));
        }
    }
    Ok(ideas)
}

/// This build's ideas.
pub fn bundled_ideas() -> Result<Vec<Idea>, String> {
    ideas(IDEAS)
}

fn listing(ideas_file: &str, log: &str, earlier: &str) -> Result<ExperimentsAnswer, String> {
    let mut runs: Vec<Tried> = log
        .lines()
        .map(|line| serde_json::from_str(line).map_err(|e| format!("log: {e}")))
        .collect::<Result<_, String>>()?;
    let mut listed = Vec::new();
    for idea in ideas(ideas_file)? {
        let (mut mine, others): (Vec<Tried>, Vec<Tried>) = runs.into_iter().partition(|run| run.idea == idea.id);
        runs = others;
        mine.reverse();
        listed.push(Listed {
            variants: idea.variants().len(),
            id: idea.id,
            name: idea.name,
            short: idea.short,
            why: idea.why,
            kind: idea.kind,
            step: idea.step,
            part: idea.part,
            since: idea.since,
            aim: idea.aim,
            needs: idea.needs,
            runs: mine,
        });
    }
    if let Some(run) = runs.first() {
        return Err(format!("log: no idea is called {}", run.idea));
    }
    Ok(ExperimentsAnswer {
        model: coefficients::bundled()?.version,
        ideas: listed,
        earlier: serde_json::from_str(earlier).map_err(|e| format!("earlier: {e}"))?,
    })
}

/// This build's ideas and runs.
pub fn bundled() -> &'static ExperimentsAnswer {
    static FOUND: OnceLock<ExperimentsAnswer> = OnceLock::new();
    FOUND.get_or_init(|| listing(IDEAS, LOG, EARLIER).expect("the files are read by a test of this build"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opponent::Opponent;
    use serde_json::json;

    #[test]
    fn this_builds_ideas_all_run() {
        let found = bundled();
        assert!(found.earlier.len() > 50 && found.ideas.iter().any(|idea| idea.kind == Kind::Live));
        let doc: Value = serde_json::from_str(coefficients::BUNDLED).unwrap();
        for (idea, listed) in bundled_ideas().unwrap().iter().zip(&found.ideas) {
            let variants = idea.variants();
            for values in &variants {
                with(&doc, values).unwrap_or_else(|why| panic!("{}: {why}", idea.id));
            }
            // an idea that becomes another one gets another id, or its old runs would speak for the new one
            for run in &listed.runs {
                assert!(variants.contains(&run.values), "{}: a run on values it is not tried with", idea.id);
            }
        }
        assert!(found.earlier.iter().all(|e| e.low <= e.gain && e.gain <= e.high));
    }

    #[test]
    fn a_live_part_says_where_it_shows() {
        let found = bundled();
        let named = |part: &str| found.model.split('+').any(|piece| piece.starts_with(&format!("{part}-")));
        for idea in &found.ideas {
            let shows = idea.step.is_some() && idea.short.is_some() && idea.part.as_deref().is_some_and(named);
            assert_eq!(shows, idea.kind == Kind::Live, "{}: its step, its short name and its part", idea.id);
            assert!(idea.kind == Kind::Live || (idea.step, &idea.short, &idea.part) == (None, &None, &None));
        }
    }

    #[test]
    fn a_grid_is_every_combination() {
        let idea = json!([{"id": "a", "name": "A", "why": "", "kind": "new", "grid": {"x.y": [1, 2], "z": [3, 4, 5]},
            "try": [{"w": 9}]}]);
        let idea = ideas(&idea.to_string()).unwrap().remove(0);
        let found = idea.variants();
        assert_eq!(found.len(), 7);
        assert_eq!(found[0], Values::from([("w".into(), 9.0)]));
        assert_eq!(found[6], Values::from([("x.y".into(), 2.0), ("z".into(), 5.0)]));
    }

    #[test]
    fn a_list_that_cannot_be_run_is_refused() {
        let idea = |over: Value| {
            let mut idea = json!({"id": "a", "name": "A", "why": "", "kind": "new", "grid": {"z": [3]}});
            idea.as_object_mut().unwrap().extend(over.as_object().unwrap().clone());
            idea
        };
        let refused = |list: Value| ideas(&list.to_string()).unwrap_err();
        assert!(refused(json!([idea(json!({})), idea(json!({}))])).contains("twice"));
        assert!(refused(json!([idea(json!({"grid": {}}))])).contains("needs first"));
        assert!(refused(json!([idea(json!({"needs": "a table"}))])).contains("needs first"));
        let many: Vec<usize> = (0..=MOST_VARIANTS).collect();
        assert!(refused(json!([idea(json!({"grid": {"z": many}}))])).contains("the most"));
        // ten values in each of twelve places are counted, not built
        let vast: std::collections::HashMap<String, Vec<usize>> =
            (0..12).map(|i| (format!("z{i}"), (0..10).collect())).collect();
        assert!(refused(json!([idea(json!({"grid": vast}))])).contains("1000000000000 models"));
        assert!(
            refused(json!([idea(json!({"grid": {"y": [1, 2], "z": []}, "try": [{"w": 9}]}))])).contains("no values")
        );
        assert!(refused(json!([idea(json!({"values": [1]}))])).contains("unknown field"));
    }

    #[test]
    fn a_value_goes_where_the_engine_reads_one() {
        let mut doc: Value = serde_json::from_str(coefficients::BUNDLED).unwrap();
        doc["minutes"].as_object_mut().unwrap().remove("near_memory");
        set(&mut doc, "minutes.half_life", 2.0).unwrap();
        set(&mut doc, "usage_slope", 0.001).unwrap();
        set(&mut doc, "games.role.shares.0", 0.25).unwrap();
        set(&mut doc, "minutes.near_memory", 3.0).unwrap();
        // into a block that is not there at all
        doc.as_object_mut().unwrap().remove("opponent");
        set(&mut doc, "opponent.games", 10.0).unwrap();
        set(&mut doc, "opponent.home", 0.02).unwrap();
        let c = Coefficients::from_json(&doc).unwrap();
        assert_eq!(
            (c.minutes_half_life, c.usage_slope, c.role_shares[0].1, c.near_memory),
            (2.0, 0.001, 0.25, Some(3.0))
        );
        assert_eq!(c.opponent.unwrap(), Opponent { games: 10.0, home: 0.02, lopsided: 0.0 });
        for (path, why) in [
            ("minutes.near_memry", "not in the coefficients"),
            ("games.role.shares.99", "not in the coefficients"),
            ("minutes", "not a number"),
            ("nothing.at.all", "not in the coefficients"),
            ("opponent.gmes", "not in the coefficients"),
        ] {
            assert!(set(&mut doc, path, 1.0).unwrap_err().contains(why), "{path}");
        }
    }

    #[test]
    fn the_log_is_told_with_its_ideas_newest_first() {
        let run = |idea: &str, on: &str| {
            json!({"idea": idea, "on": on, "model": "m", "seasons": ["2025-26"], "nights": 1, "lines": 2, "variants": 1,
                "values": {"z": 3.0}, "agreed": 1, "verdict": "same", "board": [], "groups": []})
        };
        let ideas = json!([{"id": "a", "name": "A", "why": "", "kind": "new", "grid": {"z": [3]}},
            {"id": "b", "name": "B", "why": "", "kind": "new", "needs": "a table"}])
        .to_string();
        let log = format!("{}\n{}\n", run("a", "2026-12-23"), run("a", "2026-12-24"));
        let found = listing(&ideas, &log, "[]").unwrap();
        assert_eq!(
            found.ideas[0].runs.iter().map(|r| r.on.to_string()).collect::<Vec<_>>(),
            ["2026-12-24", "2026-12-23"]
        );
        assert!(found.ideas[1].runs.is_empty() && found.ideas[1].variants == 0);
        assert!(listing(&ideas, &run("c", "2026-12-23").to_string(), "[]")
            .unwrap_err()
            .contains("no idea is called c"));
    }

    #[test]
    fn a_verdict_is_the_whole_boards() {
        let mark = |figure: Figure, gain: f64, reads: Reads| {
            let held = Compared { base: 1.0, idea: 1.0, gain, noise: 0.0, better: 0, worse: 0, seasons: 1 };
            Mark { when: When::Tonight, figure, held, reads }
        };
        let of = |marks: &[(f64, Reads)]| {
            Verdict::of(&marks.iter().map(|(gain, reads)| mark(Figure::Points, *gain, *reads)).collect::<Vec<_>>())
        };
        assert_eq!(of(&[(0.001, Reads::Better), (0.0, Reads::Same), (-0.01, Reads::MaybeWorse)]), Verdict::Better);
        assert_eq!(of(&[(0.004, Reads::Better), (-0.003, Reads::Worse)]), Verdict::Mixed);
        assert_eq!(of(&[(0.01, Reads::MaybeBetter), (0.0, Reads::Same)]), Verdict::Same);
        assert_eq!(of(&[(-0.001, Reads::Worse), (0.01, Reads::MaybeBetter)]), Verdict::Worse);
        // a small loss beside a larger gain is what the gate allows, and the other way round is no gain
        assert_eq!(of(&[(0.004, Reads::Better), (-0.0015, Reads::Worse)]), Verdict::Better);
        assert_eq!(of(&[(0.0015, Reads::Better), (-0.004, Reads::Worse)]), Verdict::Worse);
        assert_eq!(of(&[(0.0015, Reads::Better), (-0.001, Reads::Worse)]), Verdict::Mixed, "both are small");
        // a chance's score is a squared miss: 0.3% of it is 0.15% of a typical one
        let chance = mark(Figure::Chance, -0.003, Reads::Worse);
        assert_eq!(Verdict::of(&[mark(Figure::Minutes, 0.004, Reads::Better), chance]), Verdict::Better);
    }
}
