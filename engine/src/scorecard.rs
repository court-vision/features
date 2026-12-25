//! What the engine said about a night, scored against what happened (`POST /v1/morning/score`).
//!
//! Every morning the data platform stores each player's row, and that row prices any day left
//! (`contract::priced_on`), sized for who the game is against (`opponent`). Once a night is over the data platform sends the rows of the morning
//! it wants judged with each player's box score, and gets back how far off they were. Asked with the
//! night's own morning it is tonight's price that is judged; asked with one a week or four weeks
//! before, how well the same row priced a game that far ahead.
//!
//! The answer is sums, never averages (`Miss`, `Odds`), so any stretch of nights is scored exactly by adding
//! them up, and the spread between nights says how much of a miss is noise. Three questions:
//!
//! - **the line**, over the players who played: points under the weights sent, minutes, points
//!   had his minutes been known (what is left of a miss once playing time is right), and each stat.
//!   Beside it the simplest line there is, his average so far this season, over the players with
//!   `SEASONED` games of one: a model that can't beat that is not worth its keep;
//! - **the chance he plays**, over every player whose team played: what was said against how often
//!   it happened, by how sure it was, with the squared gap (Brier's score);
//! - **who it misses on**: both again for each `Group` (minutes, age, games played, games missed).
//!
//! Every player's line and box score come back too, whole (`FIGURES`), and when the caller asks for them
//! the steps his line was built in (`steps`), summed for the night like the rest: how far off the lines
//! were after each step says what the step is worth.
//!
//! The engine keeps no fantasy scoring: points are whatever weights the request sends, as on
//! `contract::lines`. Nothing here reads a table or a state, so a morning replayed from a past
//! season can be scored by the same code. The rows do not say who a night is against, so the caller
//! hands over what it did to each line: the morning's saved inputs know (`replay::saved`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::contract::{a_minute_on, price_stored, refuse, weigh, weight_line, Refused, MAX_PLAYERS};
use crate::model::{Line, LINE_KEYS};
use crate::opponent::Night as Against;
use crate::pyfloat;
use crate::snapshot::{stored_rates_on, Run, StatLine, StoredLine, StoredNear};
use crate::steps::{Climb, Step, STEPS};

/// The games a season's average needs before the line is held against it.
pub const SEASONED: i64 = 5;
/// Where the bins of the chance to play start; the last one ends at certainty, included.
pub const CHANCE_FROM: [f64; 8] = [0.0, 0.1, 0.3, 0.5, 0.7, 0.8, 0.9, 0.97];

/// What a whole line holds as a list, in order: points under the weights sent, minutes, the twelve stats.
pub const FIGURES: [&str; 14] =
    ["points", "min", "pts", "reb", "ast", "stl", "blk", "tov", "fgm", "fga", "fg3m", "fg3a", "ftm", "fta"];
type Figures = [f64; FIGURES.len()];

fn figures(minutes: f64, line: &Line, weights: &Line) -> Figures {
    let mut out = [weigh(line, weights), minutes, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    out[2..].copy_from_slice(line);
    out
}

fn told(figures: &Figures) -> Vec<f64> {
    figures.iter().map(|v| pyfloat::round(*v, 3)).collect()
}

/// The parts of a row's `raw` that price a day, and what it says of the morning he was priced on.
/// A stored row holds more, and older ones less: only the first three are always there.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(rename = "ScoredRow")]
pub struct Stored {
    pub version: String,
    pub rates: StatLine,
    /// The games ahead, in runs of alike ones: first day, last day, games, chance, minutes, usage.
    pub timeline: Vec<Run>,
    #[serde(default)]
    pub near: Option<StoredNear>,
    #[serde(default)]
    pub parts: Stood,
}

/// How he stood that morning, from the row's `parts`.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[schemars(rename = "ScoredParts")]
pub struct Stood {
    /// His games this season.
    pub games_played: Option<i64>,
    /// His team's games he had missed in a row.
    pub streak: Option<i64>,
}

/// His average so far this season, as of that morning.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(rename = "SeasonAverage")]
#[serde(deny_unknown_fields)]
pub struct Average {
    pub games: i64,
    pub line: StoredLine,
}

/// One player whose team played that night: his stored row, and what he did.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(rename = "ScoredPlayer")]
#[serde(deny_unknown_fields)]
pub struct Said {
    pub player_id: i64,
    pub line: StoredLine,
    pub raw: Stored,
    #[serde(default)]
    pub age: Option<f64>,
    #[serde(default)]
    pub average: Option<Average>,
    /// His box score. Left out: he did not play.
    #[serde(default)]
    pub had: Option<StoredLine>,
}

/// A night to score, on the rows of one morning.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScoreRequest {
    /// The morning the rows were stored on.
    pub as_of: NaiveDate,
    /// The night to judge them on: that day or a later one.
    pub game_date: NaiveDate,
    /// What a stat is worth in points.
    pub weights: BTreeMap<String, f64>,
    pub players: Vec<Said>,
    /// Sent: the steps of every line are worked out too, which takes the morning's build seven times over.
    #[serde(default)]
    pub steps: Option<StepsOf>,
}

/// Which season's tables a morning is put together from when its inputs were not saved.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepsOf {
    pub season: String,
}

/// A measure summed over the lines it was read on: what was said, what happened, the size of each
/// miss and its square.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "Misses")]
pub struct Miss {
    pub n: usize,
    pub said: f64,
    pub had: f64,
    pub off: f64,
    pub squared: f64,
}

impl Miss {
    pub(crate) fn add(&mut self, said: f64, had: f64) {
        self.n += 1;
        self.said += said;
        self.had += had;
        self.off += (said - had).abs();
        self.squared += (said - had) * (said - had);
    }
}

/// The chance to play summed: what was said, how many played, and the squared gaps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "ChanceTotals")]
pub struct Odds {
    pub n: usize,
    pub said: f64,
    pub played: usize,
    pub squared: f64,
}

impl Odds {
    fn add(&mut self, said: f64, played: bool) {
        self.n += 1;
        self.said += said;
        self.played += usize::from(played);
        let gap = said - if played { 1.0 } else { 0.0 };
        self.squared += gap * gap;
    }
}

/// The chances said from `from` up to the next bin's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "ChanceBin")]
pub struct Bin {
    pub from: f64,
    #[serde(flatten)]
    pub odds: Odds,
}

/// The line and his season's average, over the same players.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "AgainstAverage")]
pub struct Beside {
    pub said: Miss,
    pub average: Miss,
}

/// The players alike in one way, and how the engine did on them.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "ScoreGroup")]
pub struct Group {
    /// `minutes` (said), `age`, `games` (played this season) or `missed` (in a row, that morning).
    pub by: &'static str,
    pub key: &'static str,
    pub points: Miss,
    pub minutes: Miss,
    pub chance: Odds,
}

/// A night's score.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "NightScore")]
pub struct Score {
    pub points: Miss,
    pub minutes: Miss,
    /// The line at the minutes he turned out to play: what it misses by per minute.
    pub points_at_his_minutes: Miss,
    pub stats: BTreeMap<&'static str, Miss>,
    pub against_average: BTreeMap<&'static str, Beside>,
    pub chance: Odds,
    pub chance_bins: Vec<Bin>,
    pub groups: Vec<Group>,
}

/// One player's night, for the list of what was said and what happened.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "ScoredNight")]
pub struct Night {
    pub player_id: i64,
    pub chance: f64,
    pub minutes: f64,
    pub points: f64,
    /// Null: he did not play.
    pub had_minutes: Option<f64>,
    pub had_points: Option<f64>,
    /// The whole line, and what he did, in the order of the answer's `figures`.
    pub line: Vec<f64>,
    pub had: Option<Vec<f64>>,
    /// The line after each of the answer's `steps`. Null: not asked for, or the morning has none for him.
    pub steps: Option<Vec<Vec<f64>>>,
}

/// The night's lines after each step, summed over the players who played, a list of `figures` a step.
/// Where the last step ends is today's model on that morning: what was said that day can differ.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "NightSteps")]
pub struct Steps {
    pub steps: Vec<Step>,
    pub said: Vec<Vec<f64>>,
    /// The squares of the misses left after it.
    pub squared: Vec<Vec<f64>>,
}

/// How the morning's projections did on the night.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct ScoreAnswer {
    pub as_of: NaiveDate,
    pub game_date: NaiveDate,
    /// What the rows were built with (`raw.version`): one, unless a morning was stored in parts.
    pub versions: BTreeSet<String>,
    pub players: usize,
    pub played: usize,
    pub score: Score,
    /// What the lists of a line hold, in order.
    pub figures: Vec<&'static str>,
    /// Null when they were not asked for, or could not be worked out (`no_steps` says why).
    pub steps: Option<Steps>,
    pub no_steps: Option<String>,
    /// Every player sent, in the request's order.
    pub nights: Vec<Night>,
}

pub(crate) const MINUTES: [&str; 4] = ["30_up", "20_to_30", "10_to_20", "under_10"];
const AGES: [&str; 4] = ["22_under", "23_to_24", "25_to_29", "30_up"];
const GAMES: [&str; 3] = ["under_5", "5_to_19", "20_up"];
const MISSED: [&str; 3] = ["none", "1_to_4", "5_up"];

pub(crate) fn minutes_group(minutes: f64) -> &'static str {
    MINUTES[[30.0, 20.0, 10.0].iter().position(|from| minutes >= *from).unwrap_or(3)]
}

/// The first two are the model's own (`model::development_bucket`).
fn age_group(age: f64) -> &'static str {
    let at = if age <= 22.0 {
        0
    } else if age <= 24.0 {
        1
    } else if age < 30.0 {
        2
    } else {
        3
    };
    AGES[at]
}

fn games_group(games: i64) -> &'static str {
    GAMES[if games < 5 { 0 } else { usize::from(games >= 20) + 1 }]
}

fn missed_group(streak: i64) -> &'static str {
    MISSED[if streak <= 0 { 0 } else { usize::from(streak >= 5) + 1 }]
}

fn empty_groups() -> Vec<Group> {
    let keys = [("minutes", &MINUTES[..]), ("age", &AGES[..]), ("games", &GAMES[..]), ("missed", &MISSED[..])];
    keys.into_iter()
        .flat_map(|(by, keys)| {
            keys.iter().map(move |key| Group {
                by,
                key,
                points: Miss::default(),
                minutes: Miss::default(),
                chance: Odds::default(),
            })
        })
        .collect()
}

/// The groups a player belongs to; a part not known is one group fewer.
fn groups_of(p: &Said, minutes: f64) -> Vec<(&'static str, &'static str)> {
    let mut of = vec![("minutes", minutes_group(minutes))];
    of.extend(p.age.map(|age| ("age", age_group(age))));
    of.extend(p.raw.parts.games_played.map(|games| ("games", games_group(games))));
    of.extend(p.raw.parts.streak.map(|streak| ("missed", missed_group(streak))));
    of
}

fn bin_of(chance: f64) -> usize {
    CHANCE_FROM.iter().rposition(|from| chance >= *from).unwrap_or(0)
}

/// Whether a night can be scored as it was asked, and what each stat is worth in it. The route asks first,
/// so a question it refuses costs no read and no build.
pub fn check(req: &ScoreRequest) -> Result<Line, Refused> {
    if req.game_date < req.as_of {
        return refuse(format!("the night, {}, is before the morning, {}", req.game_date, req.as_of));
    }
    if req.players.len() > MAX_PLAYERS {
        return refuse(format!("at most {MAX_PLAYERS} players a call"));
    }
    let mut seen = HashSet::new();
    if let Some(twice) = req.players.iter().find(|p| !seen.insert(p.player_id)) {
        return refuse(format!("player {} is sent twice", twice.player_id));
    }
    weight_line(&req.weights)
}

/// Score a night. The rows are read as stored, and sized by `against` as they were that morning: what is
/// judged is what every reader was told. A player it leaves out was told his line in a game like his others.
/// `climbs`: the steps of each player's line (`steps::climbs`), when they were asked for. One it leaves out
/// counts in the night's sums with the line he was told, at every step.
pub fn score(
    req: &ScoreRequest,
    against: &HashMap<i64, Against>,
    climbs: Option<&HashMap<i64, Climb>>,
) -> Result<ScoreAnswer, Refused> {
    let weights = check(req)?;
    let mut out = Score {
        points: Miss::default(),
        minutes: Miss::default(),
        points_at_his_minutes: Miss::default(),
        stats: LINE_KEYS.iter().map(|k| (*k, Miss::default())).collect(),
        against_average: BTreeMap::from([("minutes", Beside::default()), ("points", Beside::default())]),
        chance: Odds::default(),
        chance_bins: CHANCE_FROM.iter().map(|from| Bin { from: *from, odds: Odds::default() }).collect(),
        groups: empty_groups(),
    };
    let mut nights = Vec::with_capacity(req.players.len());
    let mut after = [[0.0; FIGURES.len()]; STEPS.len()];
    let mut squared = after;
    for p in &req.players {
        let rates = stored_rates_on(&p.raw.rates, p.raw.near.as_ref(), req.as_of, req.game_date);
        let against = against.get(&p.player_id);
        let usual = price_stored(&p.raw.timeline, &p.line, &rates, req.game_date);
        let said = against.map_or(usual, |night| night.priced(&usual));
        let points = weigh(&said.line, &weights);
        let had = p.had.as_ref().map(|h| (h.min, h.stats.to_line()));

        out.chance.add(said.chance, had.is_some());
        out.chance_bins[bin_of(said.chance)].odds.add(said.chance, had.is_some());
        let of = groups_of(p, said.minutes);
        for group in out.groups.iter_mut().filter(|g| of.contains(&(g.by, g.key))) {
            group.chance.add(said.chance, had.is_some());
            if let Some((minutes, line)) = &had {
                group.points.add(points, weigh(line, &weights));
                group.minutes.add(said.minutes, *minutes);
            }
        }
        if let Some((minutes, line)) = &had {
            let had_points = weigh(line, &weights);
            out.points.add(points, had_points);
            out.minutes.add(said.minutes, *minutes);
            // one said to play none still has a rate for the minutes he got
            let a_minute = if said.minutes > 0.0 {
                points / said.minutes
            } else {
                let usual = a_minute_on(&p.raw.timeline, &rates, req.game_date);
                weigh(&against.map_or(usual, |night| night.rates(&usual)), &weights)
            };
            out.points_at_his_minutes.add(a_minute * minutes, had_points);
            for (k, key) in LINE_KEYS.iter().enumerate() {
                out.stats.get_mut(key).expect("every stat has a sum").add(said.line[k], line[k]);
            }
            if let Some(average) = p.average.as_ref().filter(|a| a.games >= SEASONED) {
                let pairs = [
                    ("points", points, weigh(&average.line.stats.to_line(), &weights), had_points),
                    ("minutes", said.minutes, average.line.min, *minutes),
                ];
                for (measure, line, average, had) in pairs {
                    let beside = out.against_average.get_mut(measure).expect("both measures have one");
                    beside.said.add(line, had);
                    beside.average.add(average, had);
                }
            }
        }
        let whole = figures(said.minutes, &said.line, &weights);
        let did = had.as_ref().map(|(minutes, line)| figures(*minutes, line, &weights));
        let climb: Option<Vec<Figures>> = climbs
            .and_then(|of| of.get(&p.player_id))
            .map(|climb| climb.iter().map(|(minutes, line)| figures(*minutes, line, &weights)).collect());
        if let Some(did) = did.as_ref().filter(|_| climbs.is_some()) {
            for step in 0..STEPS.len() {
                let line = climb.as_ref().map_or(&whole, |climb| &climb[step]);
                for k in 0..FIGURES.len() {
                    after[step][k] += line[k];
                    squared[step][k] += (line[k] - did[k]) * (line[k] - did[k]);
                }
            }
        }
        nights.push(Night {
            player_id: p.player_id,
            chance: said.chance,
            minutes: said.minutes,
            points: pyfloat::round(points, 2),
            had_minutes: had.as_ref().map(|(minutes, _)| *minutes),
            had_points: had.as_ref().map(|(_, line)| pyfloat::round(weigh(line, &weights), 2)),
            line: told(&whole),
            had: did.as_ref().map(told),
            steps: climb.map(|climb| climb.iter().map(told).collect()),
        });
    }
    Ok(ScoreAnswer {
        as_of: req.as_of,
        game_date: req.game_date,
        versions: req.players.iter().map(|p| p.raw.version.clone()).collect(),
        players: nights.len(),
        played: out.points.n,
        score: out,
        figures: FIGURES.to_vec(),
        steps: climbs.map(|_| Steps {
            steps: STEPS.to_vec(),
            said: after.map(Vec::from).to_vec(),
            squared: squared.map(Vec::from).to_vec(),
        }),
        no_steps: None,
        nights,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::model::BoxLine;
    use crate::opponent::{Opponent, Opponents};

    const WEMBY: i64 = 1641705;

    /// A stored row: thirty minutes a game and sure to play for a week, then a little less sure and
    /// a little more used, but for what `over` changes.
    fn row(player_id: i64, over: Value) -> Value {
        let rates = json!({"pts": 0.8, "reb": 0.4, "ast": 0.1, "stl": 0.0, "blk": 0.1, "tov": 0.1, "fgm": 0.3,
            "fga": 0.6, "fg3m": 0.1, "fg3a": 0.2, "ftm": 0.1, "fta": 0.1});
        let mut line = rates.clone();
        for v in line.as_object_mut().unwrap().values_mut() {
            *v = json!(v.as_f64().unwrap() * 30.0);
        }
        line["min"] = json!(30.0);
        let mut p = json!({
            "player_id": player_id, "line": line,
            "raw": {
                "version": "v1", "games": 50.0, "team": "SAS", "rates": rates, "prior": "cv",
                "timeline": [["2026-12-06", "2026-12-10", 3, 1.0, 30.0, 1.0], ["2026-12-12", "2027-04-11", 50, 0.8, 32.0, 1.1]],
                "parts": {"games_played": 20, "streak": 0, "slope": 0.04},
            },
            "age": 22.9,
        });
        for (k, v) in over.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    }

    fn box_score(min: f64, pts: f64, reb: f64) -> Value {
        json!({"min": min, "pts": pts, "reb": reb, "ast": 0, "stl": 0, "blk": 0, "tov": 0, "fgm": 0, "fga": 0,
            "fg3m": 0, "fg3a": 0, "ftm": 0, "fta": 0})
    }

    fn ask(game_date: &str, players: Vec<Value>) -> Result<ScoreAnswer, String> {
        ask_against(game_date, players, HashMap::new())
    }

    fn ask_against(
        game_date: &str,
        players: Vec<Value>,
        against: HashMap<i64, Against>,
    ) -> Result<ScoreAnswer, String> {
        let req: ScoreRequest = serde_json::from_value(json!({
            "as_of": "2026-12-06", "game_date": game_date, "weights": {"pts": 1.0, "reb": 2.0}, "players": players,
        }))
        .map_err(|e| e.to_string())?;
        score(&req, &against, None).map_err(|r| r.reason)
    }

    #[test]
    fn a_night_is_judged_as_it_was_told_for_who_it_was_against() {
        // UTA has given up half as many rebounds again as the league makes, and nobody else has played it
        let day = |d: &str| d.parse::<NaiveDate>().unwrap();
        let made = |team: &str, on: &str, reb: f64| BoxLine {
            player_id: 9,
            team: team.into(),
            game_id: format!("{team}{on}"),
            game_date: day(on),
            minutes: 240.0,
            stats: [100.0, reb, 25.0, 8.0, 5.0, 14.0, 38.0, 88.0, 12.0, 36.0, 12.0, 16.0],
        };
        let game = |on: &str, home: &str, away: &str| (day(on), home.to_string(), away.to_string());
        let lines = [made("OKC", "2026-12-01", 60.0), made("UTA", "2026-12-01", 20.0)];
        let games = [game("2026-12-01", "OKC", "UTA"), game("2026-12-06", "SAS", "UTA")];
        let coeffs = Opponent { games: 1.0, ..Default::default() };
        let nights = Opponents::of(&coeffs, &lines, &games).nights([(WEMBY, "SAS")], day("2026-12-06"));

        let rows = || {
            // one said to play none is judged on what a minute of his against UTA is worth
            let mut none = row(2, json!({"had": box_score(10.0, 8.0, 5.0)}));
            none["raw"]["timeline"][0][4] = json!(0.0);
            vec![row(WEMBY, json!({"had": box_score(30.0, 24.0, 15.0)})), none]
        };
        let plain = ask("2026-12-06", rows()).unwrap();
        let told = ask_against("2026-12-06", rows(), nights.clone()).unwrap();
        // 12 rebounds in a game like his others, 15 against UTA, at two points each
        assert_eq!((plain.nights[0].points, told.nights[0].points), (48.0, 54.0));
        assert_eq!((plain.score.stats["reb"].said, told.score.stats["reb"].said), (12.0, 15.0));
        assert_eq!((plain.nights[1].points, told.nights[1].points), (0.0, 0.0), "one it leaves out is as his row says");
        assert_eq!(plain.score.minutes, told.score.minutes);

        let none = HashMap::from([(2, nights[&WEMBY])]);
        let told = ask_against("2026-12-06", rows(), none).unwrap();
        let at_his_minutes = |answer: &ScoreAnswer| answer.score.points_at_his_minutes.said;
        // ten minutes at 0.4 rebounds, then at 0.5
        assert!((at_his_minutes(&told) - at_his_minutes(&plain) - 2.0).abs() < 1e-9);
    }

    fn group<'a>(answer: &'a ScoreAnswer, by: &str, key: &str) -> &'a Group {
        answer.score.groups.iter().find(|g| g.by == by && g.key == key).unwrap()
    }

    #[test]
    fn one_said_to_play_no_minutes_is_still_judged_on_the_ones_he_got() {
        let mut sat = row(WEMBY, json!({"had": box_score(10.0, 8.0, 5.0)}));
        sat["raw"]["timeline"] = json!([["2026-12-06", "2026-12-10", 3, 0.9, 0.0, 1.0]]);
        let s = ask("2026-12-06", vec![sat]).unwrap().score;
        assert_eq!((s.minutes.said, s.points.said), (0.0, 0.0));
        // 0.8 points and 0.4 boards a minute, over the ten he played
        assert!((s.points_at_his_minutes.said - 16.0).abs() < 1e-9 && s.points_at_his_minutes.had == 18.0);
        // with half again his share of the offense, the points go up and the boards do not
        let mut more = row(WEMBY, json!({"had": box_score(10.0, 8.0, 5.0)}));
        more["raw"]["timeline"] = json!([["2026-12-06", "2026-12-10", 3, 0.9, 0.0, 1.5]]);
        let s = ask("2026-12-06", vec![more]).unwrap().score;
        assert!((s.points_at_his_minutes.said - 20.0).abs() < 1e-9, "{:?}", s.points_at_his_minutes);
    }

    #[test]
    fn the_steps_of_a_line_are_summed_over_those_who_played() {
        let req: ScoreRequest = serde_json::from_value(json!({
            "as_of": "2026-12-06", "game_date": "2026-12-06", "weights": {"pts": 1.0, "reb": 2.0},
            "players": [
                row(WEMBY, json!({"had": box_score(25.0, 20.0, 10.0)})),
                row(2, json!({"had": box_score(30.0, 24.0, 12.0)})),
                row(3, json!({})),
            ],
        }))
        .unwrap();
        let none = HashMap::new();
        let asked = score(&req, &none, None).unwrap();
        assert_eq!((asked.steps, asked.nights[0].steps.clone()), (None, None));
        assert_eq!(asked.figures[..4], ["points", "min", "pts", "reb"]);
        // said thirty minutes, 24 points and 12 rebounds: 48 under these weights
        assert_eq!(asked.nights[0].line[..4], [48.0, 30.0, 24.0, 12.0]);
        assert_eq!(asked.nights[0].had.as_ref().unwrap()[..4], [40.0, 25.0, 20.0, 10.0]);
        assert_eq!(asked.nights[2].had, None);

        // after the first step he was at 20 minutes and 10 points, then at 28 and 22
        let at = |minutes: f64, pts: f64| {
            let mut line = [0.0; 12];
            line[0] = pts;
            (minutes, line)
        };
        let mut climb = vec![at(20.0, 10.0)];
        climb.resize(STEPS.len(), at(28.0, 22.0));
        let climbs = HashMap::from([(WEMBY, climb.clone()), (3, climb)]);
        let told = score(&req, &none, Some(&climbs)).unwrap();
        let steps = told.steps.unwrap();
        assert_eq!((steps.steps.len(), steps.said.len(), steps.squared.len()), (STEPS.len(), STEPS.len(), STEPS.len()));
        // the second has no steps, and counts with his line; the third sat, and does not
        assert_eq!(steps.said[0][..3], [10.0 + 48.0, 20.0 + 30.0, 10.0 + 24.0]);
        assert_eq!(steps.said[6][..3], [22.0 + 48.0, 28.0 + 30.0, 22.0 + 24.0]);
        assert_eq!(steps.squared[0][1], 25.0);
        assert_eq!(steps.squared[6][2], 4.0);
        let his = |i: usize| told.nights[i].steps.as_ref();
        assert_eq!(his(0).unwrap()[0][..3], [10.0, 20.0, 10.0]);
        assert!(his(1).is_none() && his(2).is_some());
    }

    #[test]
    fn a_night_is_the_line_said_against_the_box_score() {
        // said 24 points and 12 boards in 30 minutes; he had 20 and 10 in 25
        let had = ask("2026-12-06", vec![row(WEMBY, json!({"had": box_score(25.0, 20.0, 10.0)}))]).unwrap();
        assert_eq!((had.players, had.played), (1, 1));
        let s = &had.score;
        assert!((s.points.said - 48.0).abs() < 1e-9 && s.points.had == 40.0 && (s.points.off - 8.0).abs() < 1e-9);
        assert_eq!((s.minutes.said, s.minutes.had, s.minutes.off, s.minutes.squared), (30.0, 25.0, 5.0, 25.0));
        // in the 25 minutes he played, the same rates come to exactly what he had
        assert!((s.points_at_his_minutes.said - 40.0).abs() < 1e-9 && s.points_at_his_minutes.off < 1e-9);
        assert!((s.stats["pts"].said - 24.0).abs() < 1e-9 && s.stats["pts"].had == 20.0);
        assert_eq!(s.stats.len(), 12);
        assert_eq!((s.chance.said, s.chance.played, s.chance.squared), (1.0, 1, 0.0));
        let night = &had.nights[0];
        assert_eq!((night.points, night.had_points, night.had_minutes), (48.0, Some(40.0), Some(25.0)));
        assert_eq!(had.versions, BTreeSet::from(["v1".to_string()]));
    }

    #[test]
    fn a_player_who_sat_counts_only_against_the_chance() {
        let s = ask("2026-12-06", vec![row(WEMBY, json!({}))]).unwrap();
        assert_eq!((s.played, s.score.points, s.score.minutes), (0, Miss::default(), Miss::default()));
        assert_eq!((s.score.chance.n, s.score.chance.played, s.score.chance.squared), (1, 0, 1.0));
        assert_eq!((s.nights[0].had_minutes, s.nights[0].had_points), (None, None));
        let last = s.score.chance_bins.last().unwrap();
        assert_eq!((last.from, last.odds.n), (0.97, 1));
        assert_eq!(s.score.chance_bins.iter().map(|b| b.odds.n).sum::<usize>(), 1);
    }

    #[test]
    fn a_later_night_is_priced_by_the_run_it_falls_in() {
        // the second run: 80% to play, 32 minutes, a tenth more of the ball (points, not boards)
        let s = ask("2027-01-03", vec![row(WEMBY, json!({"had": box_score(32.0, 30.0, 12.0)}))]).unwrap();
        assert!((s.score.stats["pts"].said - 0.8 * 32.0 * 1.1).abs() < 1e-9);
        assert!((s.score.stats["reb"].said - 0.4 * 32.0).abs() < 1e-9);
        assert_eq!(s.score.chance.said, 0.8);
        assert_eq!(s.score.chance_bins.iter().find(|b| b.odds.n == 1).unwrap().from, 0.8);
    }

    #[test]
    fn near_rates_count_by_the_days_since_the_morning() {
        let mut near = row(WEMBY, json!({"had": box_score(30.0, 0.0, 0.0)}));
        near["raw"]["near"] = json!({"rates": near["raw"]["rates"], "half_life_days": 7.0});
        near["raw"]["near"]["rates"]["pts"] = json!(0.6);
        let said = |day: &str| ask(day, vec![near.clone()]).unwrap().score.stats["pts"].said;
        assert!((said("2026-12-06") - 0.6 * 30.0).abs() < 1e-9);
        // a week on, halfway to the season's
        assert!((said("2026-12-13") - 0.7 * 32.0 * 1.1).abs() < 1e-9);
    }

    #[test]
    fn the_average_is_scored_over_the_same_players_once_it_has_games() {
        let average = |games: i64| json!({"games": games, "line": box_score(28.0, 22.0, 9.0)});
        let had = box_score(30.0, 24.0, 12.0);
        let players = vec![
            row(1, json!({"had": had, "average": average(5)})),
            row(2, json!({"had": had, "average": average(4)})),
            row(3, json!({"average": average(20)})),
        ];
        let s = ask("2026-12-06", players).unwrap().score;
        assert_eq!(s.points.n, 2);
        let points = s.against_average["points"];
        assert_eq!((points.said.n, points.average.n), (1, 1));
        assert!(points.said.off < 1e-9 && points.average.off == 8.0);
        assert_eq!(s.against_average["minutes"].average.off, 2.0);
    }

    #[test]
    fn a_player_is_counted_once_in_each_way_he_can_be_grouped() {
        let young = row(1, json!({"had": box_score(30.0, 24.0, 12.0)}));
        let mut back = row(2, json!({"age": 33.0}));
        back["raw"]["parts"] = json!({"games_played": 4, "streak": 5});
        let mut plain = row(3, json!({"age": null, "had": box_score(10.0, 2.0, 1.0)}));
        plain["raw"]["parts"] = json!({});
        plain["raw"]["timeline"] = json!([["2026-12-06", "2027-04-11", 60, 0.05, 9.9, 1.0]]);
        let s = ask("2026-12-06", vec![young, back, plain]).unwrap();
        let n = |by: &str, key: &str| {
            let g = group(&s, by, key);
            (g.chance.n, g.points.n)
        };
        assert_eq!((n("minutes", "30_up"), n("minutes", "under_10")), ((2, 1), (1, 1)));
        assert_eq!((n("age", "23_to_24"), n("age", "30_up")), ((1, 1), (1, 0)));
        assert_eq!((n("games", "20_up"), n("games", "under_5")), ((1, 1), (1, 0)));
        assert_eq!((n("missed", "none"), n("missed", "5_up"), n("missed", "1_to_4")), ((1, 1), (1, 0), (0, 0)));
    }

    #[test]
    fn the_groups_meet_at_their_edges() {
        let minutes = [(30.0, "30_up"), (29.9, "20_to_30"), (20.0, "20_to_30"), (10.0, "10_to_20"), (9.9, "under_10")];
        assert!(minutes.iter().all(|(m, key)| minutes_group(*m) == *key));
        let ages = [(22.0, "22_under"), (22.1, "23_to_24"), (24.0, "23_to_24"), (24.1, "25_to_29"), (30.0, "30_up")];
        assert!(ages.iter().all(|(a, key)| age_group(*a) == *key));
        let games = [(0, "under_5"), (4, "under_5"), (5, "5_to_19"), (19, "5_to_19"), (20, "20_up")];
        assert!(games.iter().all(|(g, key)| games_group(*g) == *key));
        let missed = [(0, "none"), (1, "1_to_4"), (4, "1_to_4"), (5, "5_up")];
        assert!(missed.iter().all(|(m, key)| missed_group(*m) == *key));
        assert_eq!([0.0, 0.0999, 0.1, 0.969, 0.97, 1.0].map(bin_of), [0, 0, 1, 6, 7, 7]);
    }

    #[test]
    fn a_night_that_cannot_be_scored_is_refused() {
        assert!(ask("2026-12-05", vec![]).unwrap_err().contains("before the morning"));
        assert!(ask("2026-12-06", vec![row(1, json!({})), row(1, json!({}))]).unwrap_err().contains("sent twice"));
        let many = (0..=MAX_PLAYERS as i64).map(|id| row(id, json!({}))).collect();
        assert!(ask("2026-12-06", many).unwrap_err().contains("players a call"));
        let odd = json!({"as_of": "2026-12-06", "game_date": "2026-12-06", "weights": {"dunks": 1.0}, "players": []});
        assert!(score(&serde_json::from_value(odd).unwrap(), &HashMap::new(), None)
            .unwrap_err()
            .reason
            .contains("no stat named dunks"));
        // a row without what prices a day is not guessed at
        let mut bare = row(1, json!({}));
        bare["raw"].as_object_mut().unwrap().remove("rates");
        assert!(ask("2026-12-06", vec![bare]).unwrap_err().contains("rates"));
        // no players is a night with nothing to say
        assert_eq!(ask("2026-12-06", vec![]).unwrap().players, 0);
    }
}
