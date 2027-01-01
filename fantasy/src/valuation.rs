//! League valuation: one projected pool, valued the way a league scores (the backend's
//! `services/valuation/engine.py`, ported for step 3 of the "Facts in Python, processing in Rust"
//! plan, and the Draft lab's ladder at step 5).
//!
//! **The unit is the week.** In a category league a player's expected weekly total in category c is
//! his per-game line times his effective games per week. Against the draftable cohort (the top
//! `league size x roster size` players, found by ranking three times, so the players nobody drafts
//! don't set the average everybody is measured against):
//!
//! ```text
//! G_c = sign_c x (x_c g - mean_cohort) / sqrt(var_cohort + tau2_c)
//! ```
//!
//! where `tau2_c = PHI[c] x mean_cohort` is the cohort's week-to-week noise (Rosenof's G-score), and
//! shooting categories are valued as makes beyond a cohort-average shooter on the same attempts.
//! **Roto** compares season totals with no noise term; **points** is the league's weights times
//! effective games.
//!
//! **Effective games**: a player's expected games spread over his team's schedule count once in the
//! regular fantasy weeks, `playoff_weight` times in the playoff weeks, not at all after them; the
//! whole is scaled so the league-average team keeps its games. Roto counts every game once.
//!
//! **A missed game** (with `fill_missed`, set when the games come from the live projection, which
//! says which games he misses) is played by a replacement: the first player past the cohort per
//! game in points, the average line of the next `league_size` past it in categories. A player below
//! the replacement gains nothing by sitting; one with no game left that the league scores holds no
//! seat.
//!
//! **Two kinds of player** (baseball's hitters and pitchers) are two pools: each has its own categories, its own
//! share of a roster's spots and its own cohort. One who does both is measured among one kind, and what he does as the
//! other comes on top, whole: it takes no second spot.
//!
//! Every number is Python's to the rounding the boards show; sums that Python takes exactly
//! (`statistics.fmean`, `pvariance`) are taken exactly rounded here too.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

use basketball::spread::{DEFAULT_PHI_COUNTING, DEFAULT_PHI_RATE, PHI};
use engine::pyfloat;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::{PositionWeights, Sport};

use crate::scoring::{CATEGORY_VALUE_OFFSET, CATEGORY_VALUE_SCALE};
use crate::stats::category_value;
use crate::Refused;

const COHORT_ITERATIONS: usize = 3;
/// The same of a sport with more than one kind of player. A pitcher starts or he saves games: three rankings go back and
/// forth between the two, and the cohort is then everybody who was in it in any, as often as he was.
const MIXED_ITERATIONS: usize = 40;
pub const DEFAULT_LEAGUE_SIZE: i64 = 12;
pub const DEFAULT_ROSTER_SIZE: i64 = 13;
/// A healthy rotation season, when nothing projects one.
pub const DEFAULT_GAMES: f64 = 65.0;
/// ESPN's default head-to-head season, weeks 1-23.
const DEFAULT_COUNTED_WEEKS: f64 = 23.0;
pub const DEFAULT_PLAYOFF_WEIGHT: f64 = 2.0;
/// Fewer expected games than this in the scored season and he is not coming back.
const FILL_MIN_GAMES: f64 = 0.5;

const VALUE_DECIMALS: usize = 1;
const Z_DECIMALS: usize = 3;
const RATE_DECIMALS: usize = 4;
const CAT_VALUE_DECIMALS: usize = 2;

/// The stats a basketball line carries, in the backend's `StatLine` order.
pub const LINE_FIELDS: [&str; 19] = [
    "pts", "reb", "ast", "stl", "blk", "tov", "fgm", "fga", "fg3m", "fg3a", "ftm", "fta", "min", "oreb", "dreb", "pf",
    "dd", "td", "gp",
];

/// A basketball line's own name for a key; None for a key it doesn't carry.
fn field(key: &str) -> Option<&'static str> {
    LINE_FIELDS.iter().find(|k| **k == key).copied()
}

/// Whether a line of a sport can hold a stat.
fn holds(sport: Sport, key: &str) -> bool {
    match sport {
        Sport::Nba => field(key).is_some(),
        _ => sport.is_rate(key) == Some(false),
    }
}

/// A stat line: per game, or totals, by its sport's stat keys. Rate stats are never stored; a category's makes and
/// attempts make its rate.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatLine(pub sport::StatLine);

impl StatLine {
    /// A basketball line from canonical keys; a key it doesn't carry is left out (Python's `StatLine.from_dict`).
    pub fn from_map(map: &BTreeMap<String, f64>) -> StatLine {
        StatLine(map.iter().filter_map(|(k, x)| Some((field(k)?, *x))).collect())
    }

    /// A counting stat, or 0 for a key the line doesn't carry.
    pub fn get(&self, key: &str) -> f64 {
        self.0.get(key).copied().unwrap_or(0.0)
    }

    /// Of a basketball line.
    pub fn set(&mut self, key: &str, value: f64) {
        if let Some(k) = field(key) {
            self.0.insert(k, value);
        }
    }

    pub fn scaled(&self, factor: f64) -> StatLine {
        StatLine(self.0.iter().map(|(k, x)| (*k, x * factor)).collect())
    }

    pub fn plus(&self, other: &StatLine) -> StatLine {
        let mut sum = self.clone();
        for (k, y) in &other.0 {
            *sum.0.entry(k).or_insert(0.0) += y;
        }
        sum
    }
}

/// One of a league's categories as the request names it: a counting stat, or a rate with the makes
/// and attempts it is made of.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Category {
    pub key: String,
    #[serde(default = "yes")]
    pub higher_is_better: bool,
    #[serde(default)]
    pub numerator: Option<String>,
    #[serde(default)]
    pub denominator: Option<String>,
    /// What a rate is counted per: 27 for an ERA, which is the earned runs of 27 outs. 1 when it isn't
    /// said.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub per: f64,
    /// A second rate that is added to it: slugging, where the first is on-base and the category OPS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plus: Option<Ratio>,
}

/// One stat over another, `per` times.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Ratio {
    pub numerator: String,
    pub denominator: String,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub per: f64,
}

/// One of the ratios a rate is the sum of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part<'a> {
    pub numerator: &'a str,
    pub denominator: &'a str,
    pub per: f64,
}

fn yes() -> bool {
    true
}

pub(crate) fn one() -> f64 {
    1.0
}

pub(crate) fn is_one(per: &f64) -> bool {
    *per == 1.0
}

impl Category {
    /// A counting category.
    pub fn count(key: &str, higher_is_better: bool) -> Category {
        Category { key: key.into(), higher_is_better, numerator: None, denominator: None, per: 1.0, plus: None }
    }

    /// A rate: `per` times one stat over another.
    pub fn rate(key: &str, higher_is_better: bool, numerator: &str, denominator: &str, per: f64) -> Category {
        let (numerator, denominator) = (Some(numerator.into()), Some(denominator.into()));
        Category { numerator, denominator, per, ..Category::count(key, higher_is_better) }
    }

    pub fn is_rate(&self) -> bool {
        self.numerator.is_some() && self.denominator.is_some()
    }

    /// The ratios a rate is the sum of: one for most, two for OPS. None for a counting category.
    pub fn parts(&self) -> impl Iterator<Item = Part<'_>> {
        let own = match (&self.numerator, &self.denominator) {
            (Some(numerator), Some(denominator)) => Some(Part { numerator, denominator, per: self.per }),
            _ => None,
        };
        let plus = self.plus.as_ref().filter(|_| own.is_some());
        let plus = plus.map(|r| Part { numerator: &r.numerator, denominator: &r.denominator, per: r.per });
        own.into_iter().chain(plus)
    }

    /// A rate off the counts `of` gives by key; None while one of its ratios has nothing to divide by.
    pub fn rate_of(&self, of: impl Fn(&str) -> f64) -> Option<f64> {
        let mut sum = None;
        for part in self.parts() {
            let den = of(part.denominator);
            if den == 0.0 {
                return None;
            }
            let ratio = part.per * of(part.numerator) / den;
            sum = Some(sum.map_or(ratio, |s: f64| s + ratio));
        }
        sum
    }

    /// The category's value on a line: the stat, or makes over attempts (0 with no attempts).
    pub fn on(&self, line: &StatLine) -> f64 {
        if self.is_rate() {
            self.rate_of(|key| line.get(key)).unwrap_or(0.0)
        } else {
            line.get(&self.key)
        }
    }

    /// How far a week strays from what is expected, as a variance for each one of a count, or for each try of a rate
    /// whose cohort makes `rate` of them.
    fn phi(&self, sport: Sport, rate: f64) -> f64 {
        match sport {
            Sport::Nba => {
                let default = if self.is_rate() { DEFAULT_PHI_RATE } else { DEFAULT_PHI_COUNTING };
                PHI.iter().find(|(k, _)| *k == self.key).map_or(default, |(_, v)| *v)
            }
            _ if self.is_rate() => sport.rate_spread(&self.key).of_one(rate),
            _ => sport.count_spread(&self.key),
        }
    }
}

/// Points weights in the league's order (the order Python adds them in).
pub type Weights = Vec<(String, f64)>;

/// Refuse weights on a stat a line can't carry.
pub fn check_weights(sport: Sport, weights: &Weights) -> Result<(), Refused> {
    for (key, _) in weights {
        if !holds(sport, key) {
            return Err(Refused::new("BOARD_BAD_REQUEST", format!("no stat line carries the weight {key:?}")));
        }
    }
    Ok(())
}

/// What is wrong with a category however a league scores: a rate needs both its makes and its attempts,
/// and what it is counted per is a number above 0.
pub(crate) fn malformed(c: &Category) -> Option<String> {
    if c.numerator.is_some() != c.denominator.is_some() || (c.plus.is_some() && !c.is_rate()) {
        return Some(format!("{:?} needs both makes and attempts", c.key));
    }
    let per = [Some(c.per), c.plus.as_ref().map(|r| r.per)];
    if per.into_iter().flatten().any(|per| !per.is_finite() || per <= 0.0) {
        return Some(format!("{:?} is counted per a number above 0", c.key));
    }
    None
}

/// Refuse a category a line can't make.
pub fn check_categories(sport: Sport, categories: &[Category]) -> Result<(), Refused> {
    for c in categories {
        if let Some(why) = malformed(c) {
            return Err(Refused::new("BOARD_BAD_REQUEST", why));
        }
        let parts: Vec<&str> =
            if c.is_rate() { c.parts().flat_map(|p| [p.numerator, p.denominator]).collect() } else { vec![&c.key] };
        if let Some(bad) = parts.iter().find(|k| !holds(sport, k)) {
            return Err(Refused::new("BOARD_BAD_REQUEST", format!("no stat line carries {bad:?} ({:?})", c.key)));
        }
    }
    Ok(())
}

/// What is wrong with a rate for a reader that knows only makes over attempts: basketball's boards and a
/// pool's z-scores, which leave what it is counted per, or a second ratio, out.
pub(crate) fn not_plain(c: &Category) -> Option<String> {
    let plain = c.plus.is_none() && is_one(&c.per);
    (!plain).then(|| format!("{:?} is more than makes over attempts, which is all this can value", c.key))
}

/// How one team's games fall across a league's fantasy calendar.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TeamWeeks {
    pub regular: i64,
    pub playoff: i64,
    pub after: i64,
}

impl TeamWeeks {
    pub fn total(&self) -> i64 {
        self.regular + self.playoff + self.after
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Points,
    Categories,
    Roto,
}

/// Everything about a league the valuation reads. A team missing from `team_weeks` is the league
/// average; an empty map degrades to plain expected games.
#[derive(Clone, Debug, PartialEq)]
pub struct LeagueModel {
    pub sport: Sport,
    pub format: Format,
    pub categories: Vec<Category>,
    pub point_weights: Weights,
    /// What a points league pays a position in place of `point_weights`' own.
    pub position_weights: PositionWeights,
    pub league_size: i64,
    pub roster_size: i64,
    /// How many of a roster's spots are each kind of player's, where the sport has more than one.
    pub spots: Vec<i64>,
    /// The scored season's length in 7-day weeks.
    pub counted_weeks: f64,
    /// In first-appearance order (it changes no sum here: those are taken exactly).
    pub team_weeks: BTreeMap<String, TeamWeeks>,
    pub playoff_weight: f64,
    pub fill_missed: bool,
}

impl LeagueModel {
    fn cohort_size(&self) -> usize {
        (self.league_size * self.roster_size).max(1) as usize
    }
}

/// One player as the valuation sees him.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectedPlayer {
    pub id: i64,
    /// Which kind of player he is here (`Slots::player_kind`): one who is both is two of these.
    pub kind: usize,
    /// The position he is paid at, where a league pays one its own.
    pub position: Option<String>,
    pub line: StatLine,
    /// Points per game under the house weights: the categories' tie-break.
    pub fpts_avg: f64,
    /// Expected games; None is `DEFAULT_GAMES`.
    pub games: Option<f64>,
    pub team: Option<String>,
    pub dd_rate: Option<f64>,
    pub td_rate: Option<f64>,
    /// His expected games before, inside and after the playoff weeks, when the projection placed
    /// them; None spreads `games` evenly over his team's schedule.
    pub phase_games: Option<(f64, f64, f64)>,
}

/// One valued player.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Valued {
    pub id: i64,
    /// Points per game, or the category index.
    pub value: f64,
    /// Per-category display values, per game (None: a rate with no attempts).
    pub cats: Option<BTreeMap<String, Option<f64>>>,
    pub z: Option<BTreeMap<String, f64>>,
    pub z_sum: Option<f64>,
    /// What the board is ordered by.
    pub season_value: f64,
    /// Effective games behind it.
    pub games: f64,
    pub expected_games: f64,
    pub share: f64,
    #[serde(skip)]
    pub fpts_avg: f64,
    /// The kind of player he is measured among.
    #[serde(skip)]
    pub kind: usize,
    /// What he brings a team in each category: `z` from nothing, where `z` is from the average of his kind. None with one
    /// kind, where every player is measured in all of them and the two tell the same.
    #[serde(skip)]
    pub brings: Option<BTreeMap<String, f64>>,
    /// The same player measured as the other kind he is, which may leave him further over its last starter.
    #[serde(skip)]
    pub otherwise: Option<Box<Valued>>,
}

impl Valued {
    /// What a team's sum in each category takes from him.
    pub fn for_a_team(&self) -> Option<&BTreeMap<String, f64>> {
        self.brings.as_ref().or(self.z.as_ref())
    }
}

// ---- exact means -------------------------------------------------------------------------------

/// `math.fsum`: the sum of the values, correctly rounded (Shewchuk's partials).
pub fn fsum<I: IntoIterator<Item = f64>>(values: I) -> f64 {
    let mut partials: Vec<f64> = Vec::new();
    for mut x in values {
        let mut i = 0;
        for j in 0..partials.len() {
            let mut y = partials[j];
            if x.abs() < y.abs() {
                std::mem::swap(&mut x, &mut y);
            }
            let hi = x + y;
            let lo = y - (hi - x);
            if lo != 0.0 {
                partials[i] = lo;
                i += 1;
            }
            x = hi;
        }
        partials.truncate(i);
        partials.push(x);
    }
    // the correctly rounded sum of the partials, as CPython's fsum finishes it
    let mut n = partials.len();
    if n == 0 {
        return 0.0;
    }
    n -= 1;
    let mut hi = partials[n];
    let mut lo = 0.0;
    while n > 0 {
        n -= 1;
        let x = hi;
        let y = partials[n];
        hi = x + y;
        let yr = hi - x;
        lo = y - yr;
        if lo != 0.0 {
            break;
        }
    }
    if n > 0 && ((lo < 0.0 && partials[n - 1] < 0.0) || (lo > 0.0 && partials[n - 1] > 0.0)) {
        let y = lo * 2.0;
        let x = hi + y;
        let yr = x - hi;
        if y == yr {
            hi = x;
        }
    }
    hi
}

/// `statistics.fmean`.
pub fn fmean(values: &[f64]) -> f64 {
    fsum(values.iter().copied()) / values.len() as f64
}

/// `statistics.pvariance(values, mean)`: each squared deviation (rounded as Python rounds it)
/// summed exactly, over the count. With the mean given, Python applies no correction.
pub(crate) fn pvariance(values: &[f64], mean: f64) -> f64 {
    let ss = fsum(values.iter().map(|x| {
        let d = x - mean;
        d * d
    }));
    ss / values.len() as f64
}

// ---- effective games ---------------------------------------------------------------------------

fn games_of(p: &ProjectedPlayer) -> f64 {
    p.games.map_or(DEFAULT_GAMES, |g| g.max(0.0))
}

/// Scale that keeps the league-average team's games unchanged under the playoff weight.
fn norm(model: &LeagueModel) -> f64 {
    if model.team_weeks.is_empty() {
        return 1.0;
    }
    let counted: Vec<f64> = model.team_weeks.values().map(|t| (t.regular + t.playoff) as f64).collect();
    let weighted: Vec<f64> =
        model.team_weeks.values().map(|t| t.regular as f64 + model.playoff_weight * t.playoff as f64).collect();
    let (c, w) = (fmean(&counted), fmean(&weighted));
    if w > 0.0 {
        c / w
    } else {
        1.0
    }
}

fn average_split(model: &LeagueModel) -> Option<TeamWeeks> {
    if model.team_weeks.is_empty() {
        return None;
    }
    let mean = |f: fn(&TeamWeeks) -> i64| {
        let v: Vec<f64> = model.team_weeks.values().map(|t| f(t) as f64).collect();
        pyfloat::round_int(fmean(&v))
    };
    Some(TeamWeeks { regular: mean(|t| t.regular), playoff: mean(|t| t.playoff), after: mean(|t| t.after) })
}

/// His team's split; the league average for a team not on the calendar.
fn split_of(p: &ProjectedPlayer, model: &LeagueModel) -> Option<TeamWeeks> {
    p.team.as_ref().and_then(|t| model.team_weeks.get(t).copied()).or_else(|| average_split(model))
}

/// The fraction of his team's games he is expected to play, at most 1.
pub fn games_share(p: &ProjectedPlayer, model: &LeagueModel) -> f64 {
    let games = games_of(p);
    let total = match split_of(p, model) {
        Some(s) if s.total() > 0 => s.total() as f64,
        _ => model.sport.season_games(),
    };
    pyfloat::min(games / total, 1.0)
}

fn effective_games(p: &ProjectedPlayer, model: &LeagueModel, scale: f64) -> f64 {
    let games = games_of(p);
    let Some(split) = split_of(p, model).filter(|s| s.total() > 0) else {
        return games;
    };
    if let Some((regular, playoff, after)) = p.phase_games {
        let (regular, playoff, after) = (regular.max(0.0), playoff.max(0.0), after.max(0.0));
        if model.format == Format::Roto {
            return regular + playoff + after;
        }
        return (regular + model.playoff_weight * playoff) * scale;
    }
    let share = games_share(p, model);
    if model.format == Format::Roto {
        return share * split.total() as f64;
    }
    let weighted = split.regular as f64 + model.playoff_weight * split.playoff as f64;
    share * weighted * scale
}

/// The effective games of a player who misses none of his team's; None with no calendar.
fn full_games(p: &ProjectedPlayer, model: &LeagueModel, scale: f64) -> Option<f64> {
    let split = split_of(p, model).filter(|s| s.total() > 0)?;
    if model.format == Format::Roto {
        return Some(split.total() as f64);
    }
    Some((split.regular as f64 + model.playoff_weight * split.playoff as f64) * scale)
}

/// His expected games the league scores, unweighted.
fn scored_games(p: &ProjectedPlayer, model: &LeagueModel) -> f64 {
    let games = games_of(p);
    if let Some((regular, playoff, after)) = p.phase_games {
        let (regular, playoff, after) = (regular.max(0.0), playoff.max(0.0), after.max(0.0));
        return regular + playoff + if model.format == Format::Roto { after } else { 0.0 };
    }
    match split_of(p, model) {
        Some(split) if model.format != Format::Roto && split.total() > 0 => {
            games_share(p, model) * (split.regular + split.playoff) as f64
        }
        _ => games,
    }
}

/// Whether he is expected to play again in a game that counts.
fn plays(p: &ProjectedPlayer, model: &LeagueModel) -> bool {
    p.games.is_none() || scored_games(p, model) >= FILL_MIN_GAMES
}

fn missed(players: &[ProjectedPlayer], games: &[f64], model: &LeagueModel, scale: f64) -> Vec<f64> {
    if !model.fill_missed {
        return vec![0.0; players.len()];
    }
    players
        .iter()
        .zip(games)
        .map(|(p, eg)| {
            let full = if plays(p, model) { full_games(p, model, scale) } else { None };
            full.map_or(0.0, |f| pyfloat::max(f - eg, 0.0))
        })
        .collect()
}

// ---- points ------------------------------------------------------------------------------------

/// `a` against `b` for a sort: `partial_cmp`'s order for every number (so -0 and 0 still tie, and
/// a ranking of numbers is unchanged), with a no-number above every number and equal to another.
/// That keeps every sort a total order, which Rust's sorts need (they may panic on one that is
/// not). The sorts here are best first (`order(b, a)`), so a no-number comes FIRST: it lands in
/// the top of a board, its replacement level or its fills, and so in an output value, where it is
/// refused before an answer leaves (`boards::rank_both`). That is on purpose: a no-number sorted
/// last could fall off the end and leave a board that is silently short a player. A new caller
/// that sorts worst first, or keeps only part of a sort, must still let a no-number reach an
/// output value (or refuse it itself).
fn order(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b).unwrap_or_else(|| a.is_nan().cmp(&b.is_nan()))
}

/// Points per game under `weights`, added in their order, and the ones of his position in place of theirs.
pub fn points_per_game(p: &ProjectedPlayer, weights: &Weights, position_weights: &PositionWeights) -> f64 {
    let own = p.position.as_ref().and_then(|position| position_weights.get(position));
    let mut total = 0.0;
    for (key, w) in weights {
        let w = own.and_then(|own| own.get(key)).unwrap_or(w);
        total += w * match key.as_str() {
            "dd" => p.dd_rate.unwrap_or(0.0),
            "td" => p.td_rate.unwrap_or(0.0),
            _ => p.line.get(key),
        };
    }
    // what only his position is paid for
    let only = own.into_iter().flatten().filter(|(key, _)| weights.iter().all(|(k, _)| k != *key));
    only.fold(total, |total, (key, w)| total + w * p.line.get(key))
}

/// The per-game value of the first player past a cohort of `size`, among those who play again.
fn replacement_level(per_game: &[f64], players: &[ProjectedPlayer], size: usize, model: &LeagueModel) -> f64 {
    let mut ranked: Vec<f64> = per_game.iter().zip(players).filter(|(_, p)| plays(p, model)).map(|(v, _)| *v).collect();
    ranked.sort_by(|a, b| order(*b, *a));
    ranked.get(size).copied().unwrap_or(0.0)
}

fn value_points(players: &[ProjectedPlayer], model: &LeagueModel) -> Vec<Valued> {
    let scale = norm(model);
    let games: Vec<f64> = players.iter().map(|p| effective_games(p, model, scale)).collect();
    let per_game: Vec<f64> =
        players.iter().map(|p| points_per_game(p, &model.point_weights, &model.position_weights)).collect();
    let gone = missed(players, &games, model, scale);
    let level = if model.fill_missed { replacement_level(&per_game, players, model.cohort_size(), model) } else { 0.0 };
    let mut out: Vec<Valued> = players
        .iter()
        .enumerate()
        .map(|(i, p)| Valued {
            id: p.id,
            value: pyfloat::round(per_game[i], VALUE_DECIMALS),
            cats: None,
            z: None,
            z_sum: None,
            season_value: pyfloat::round(
                per_game[i] * games[i] + pyfloat::min(per_game[i], level) * gone[i],
                VALUE_DECIMALS,
            ),
            games: pyfloat::round(games[i], 1),
            expected_games: p.games.unwrap_or(DEFAULT_GAMES),
            share: games_share(p, model),
            fpts_avg: p.fpts_avg,
            kind: p.kind,
            brings: None,
            otherwise: None,
        })
        .collect();
    out.sort_by(|a, b| order(b.season_value, a.season_value).then(order(b.value, a.value)).then(a.id.cmp(&b.id)));
    out
}

// ---- categories --------------------------------------------------------------------------------

/// One ratio of a rate as a total: his makes beyond a cohort-average player's on the same tries, `by` times.
#[derive(Clone, Copy, Debug)]
struct Impact<'a> {
    made: &'a str,
    tried: &'a str,
    by: f64,
    /// What the cohort makes of a try.
    pbar: f64,
}

impl Impact<'_> {
    fn of(&self, made: f64, tried: f64) -> f64 {
        self.by * (made - self.pbar * tried)
    }
}

/// One category's scale on the board: its sign, the cohort's mean, its denominator, and a rate's ratios.
#[derive(Clone, Debug)]
struct Scale<'a> {
    sign: f64,
    mean: f64,
    denom: f64,
    impacts: Vec<Impact<'a>>,
}

impl Scale<'_> {
    fn z(&self, total: f64) -> f64 {
        if self.denom > 1e-12 {
            self.sign * (total - self.mean) / self.denom
        } else {
            0.0
        }
    }
}

/// Who plays the rest of a seat's period: the games, and whose line.
type Fill = Option<(f64, StatLine)>;

struct Scores<'a> {
    zs: Vec<Vec<f64>>,
    sums: Vec<f64>,
    scale: Vec<Scale<'a>>,
}

fn category_scores<'a>(
    players: &[ProjectedPlayer],
    model: &'a LeagueModel,
    per_period: &[f64],
    cohort: &[usize],
    with_noise: bool,
    fill: Option<&[Fill]>,
) -> Scores<'a> {
    let totals_of = |key: &str| -> Vec<f64> {
        players
            .iter()
            .zip(per_period)
            .enumerate()
            .map(|(i, (p, n))| {
                let own = p.line.get(key) * n;
                match fill {
                    None => own,
                    Some(f) => own + f[i].as_ref().map_or(0.0, |(g, line)| line.get(key) * g),
                }
            })
            .collect()
    };
    let mut zs = vec![Vec::with_capacity(model.categories.len()); players.len()];
    let mut sums = vec![0.0; players.len()];
    let mut scale = Vec::with_capacity(model.categories.len());
    for cat in &model.categories {
        let sign = if cat.higher_is_better { 1.0 } else { -1.0 };
        let (mut impacts, mut totals, mut noise): (Vec<Impact>, Vec<f64>, Vec<f64>) = Default::default();
        let mut first = 0.0;
        for part in cat.parts() {
            let makes = totals_of(part.numerator);
            let attempts = totals_of(part.denominator);
            let c_makes = pyfloat::sum(cohort.iter().map(|&i| makes[i]));
            let c_att = pyfloat::sum(cohort.iter().map(|&i| attempts[i]));
            let pbar = if c_att > 0.0 { c_makes / c_att } else { 0.0 };
            let second = !impacts.is_empty();
            // a second ratio's makes count for as much more or less as its tries are fewer or more
            let by = if !second {
                part.per
            } else if c_att > 0.0 {
                part.per * first / c_att
            } else {
                0.0
            };
            let impact = Impact { made: part.numerator, tried: part.denominator, by, pbar };
            let own = makes.iter().zip(&attempts).map(|(m, a)| impact.of(*m, *a));
            if second {
                totals.iter_mut().zip(own).for_each(|(sum, more)| *sum += more);
            } else {
                (totals, noise, first) = (own.collect(), attempts, c_att);
            }
            impacts.push(impact);
        }
        if impacts.is_empty() {
            totals = totals_of(&cat.key);
            noise = totals.iter().map(|t| t.max(0.0)).collect();
        }
        // what the cohort's rate comes to
        let rate = cat.parts().zip(&impacts).map(|(part, i)| part.per * i.pbar).sum();
        let phi = cat.phi(model.sport, rate);
        noise.iter_mut().for_each(|n| *n *= phi);
        let c_vals: Vec<f64> = cohort.iter().map(|&i| totals[i]).collect();
        let mean = if c_vals.is_empty() { 0.0 } else { fmean(&c_vals) };
        let var = if c_vals.len() > 1 { pvariance(&c_vals, mean) } else { 0.0 };
        let tau2 = if with_noise && !cohort.is_empty() {
            fmean(&cohort.iter().map(|&i| noise[i]).collect::<Vec<_>>())
        } else {
            0.0
        };
        let on = Scale { sign, mean, denom: pyfloat::pow(var + tau2, 0.5), impacts };
        for (i, t) in totals.iter().enumerate() {
            let z = on.z(*t);
            zs[i].push(z);
            sums[i] += z;
        }
        scale.push(on);
    }
    Scores { zs, sums, scale }
}

/// What one game of `line` adds to a seat's score, every category summed.
fn worth(line: &StatLine, model: &LeagueModel, scale: &[Scale]) -> f64 {
    let mut total = 0.0;
    for (cat, s) in model.categories.iter().zip(scale) {
        if s.denom <= 1e-12 {
            continue;
        }
        let amount = match s.impacts.as_slice() {
            [] => line.get(&cat.key),
            [first, more @ ..] => {
                let of = |i: &Impact| i.of(line.get(i.made), line.get(i.tried));
                more.iter().fold(of(first), |sum, i| sum + of(i))
            }
        };
        total += s.sign * amount / s.denom;
    }
    total
}

fn mean_line(lines: &[&StatLine]) -> StatLine {
    let n = lines.len() as f64;
    let mut out = lines[0].scaled(1.0 / n);
    for line in &lines[1..] {
        out = out.plus(&line.scaled(1.0 / n));
    }
    out
}

/// Who plays the games each seat's player misses: the replacement, or his own line when he is no
/// better than one. None when the pool is no deeper than the cohort.
fn fills(players: &[ProjectedPlayer], model: &LeagueModel, missed: &[f64], scale: &[Scale]) -> Option<Vec<Fill>> {
    let worths: Vec<f64> = players.iter().map(|p| worth(&p.line, model, scale)).collect();
    let mut ranked: Vec<usize> = (0..players.len()).filter(|&i| plays(&players[i], model)).collect();
    ranked.sort_by(|&a, &b| order(worths[b], worths[a]));
    let cohort = model.cohort_size();
    let band: Vec<usize> = ranked.iter().skip(cohort).take(model.league_size.max(1) as usize).copied().collect();
    if band.is_empty() {
        return None;
    }
    let replacement = mean_line(&band.iter().map(|&i| &players[i].line).collect::<Vec<_>>());
    let level = worth(&replacement, model, scale);
    Some(
        players
            .iter()
            .zip(missed)
            .enumerate()
            .map(|(i, (p, &gone))| {
                if gone > 0.0 {
                    Some((gone, if worths[i] > level { replacement.clone() } else { p.line.clone() }))
                } else {
                    None
                }
            })
            .collect(),
    )
}

/// Python's `round(x, digits) or 0.0`: a figure never reads as negative zero.
pub(crate) fn clean(x: f64, decimals: usize) -> f64 {
    let r = pyfloat::round(x, decimals);
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn display(line: &StatLine, cat: &Category) -> Option<f64> {
    match &cat.denominator {
        Some(d) if cat.is_rate() => {
            if line.get(d) > 0.0 {
                Some(pyfloat::round(cat.on(line), RATE_DECIMALS))
            } else {
                None
            }
        }
        _ => Some(pyfloat::round(cat.on(line), CAT_VALUE_DECIMALS)),
    }
}

/// Indices best first by `key`, ties in pool order, the top `n`.
fn top(n: usize, key: &[f64]) -> Vec<usize> {
    let mut best: Vec<usize> = (0..key.len()).collect();
    best.sort_by(|&a, &b| order(key[b], key[a]));
    best.truncate(n);
    best
}

/// A z-sum as the number a category board shows. Basketball's never goes below zero, as the backend's never did; where
/// positions differ in what their last starter is worth (`scarcity`), what is below it has to be told apart too.
pub fn category_index(sport: Sport, z_sum: f64) -> f64 {
    match sport {
        Sport::Nba => category_value(z_sum),
        _ => clean(CATEGORY_VALUE_OFFSET + CATEGORY_VALUE_SCALE * z_sum, VALUE_DECIMALS),
    }
}

/// The pool valued by the league's categories, best first, and what a player with an empty line would score in each.
fn value_categories(players: &[ProjectedPlayer], model: &LeagueModel) -> (Vec<Valued>, BTreeMap<String, f64>) {
    if players.is_empty() {
        return Default::default();
    }
    let roto = model.format == Format::Roto;
    let scale = norm(model);
    let games: Vec<f64> = players.iter().map(|p| effective_games(p, model, scale)).collect();
    let weeks = if model.counted_weeks > 0.0 { model.counted_weeks } else { DEFAULT_COUNTED_WEEKS };
    let per_period: Vec<f64> = if roto { games.clone() } else { games.iter().map(|g| g / weeks).collect() };
    let mut gone = missed(players, &games, model, scale);
    if !roto {
        gone = gone.iter().map(|m| m / weeks).collect();
    }
    let filling = model.fill_missed && gone.iter().any(|m| *m > 0.0);

    // seed the cohort on volume under the house weights (a category league's `point_weights` are ESPN's
    // defaults, as Python seeds on), then let the category score choose its own. Of two kinds of player the seed is
    // everybody: among starters alone a save would be worth nothing, and no closer would ever get in
    let n = model.cohort_size().min(players.len());
    let mixed = model.sport.slots().split();
    let mut cohort = if mixed {
        (0..players.len()).collect()
    } else {
        let volume = |(p, g): (&ProjectedPlayer, &f64)| points_per_game(p, &model.point_weights, &BTreeMap::new()) * g;
        top(n, &players.iter().zip(&games).map(volume).collect::<Vec<_>>())
    };
    let mut fill: Option<Vec<Fill>> = None;
    let mut scores = None;
    let passes = if mixed { MIXED_ITERATIONS } else { COHORT_ITERATIONS } + usize::from(filling);
    for pass in 0..passes {
        let s = category_scores(players, model, &per_period, &cohort, !roto, fill.as_deref());
        if !mixed || pass == 0 {
            cohort.clear();
        }
        cohort.extend(top(n, &s.sums));
        if filling {
            fill = fills(players, model, &gone, &s.scale);
        }
        scores = Some(s);
    }
    let scores = scores.expect("at least one pass");

    let mut out: Vec<Valued> = players
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let z: BTreeMap<String, f64> = model
                .categories
                .iter()
                .zip(&scores.zs[i])
                .map(|(c, v)| (c.key.clone(), clean(*v, Z_DECIMALS)))
                .collect();
            let z_sum = clean(scores.sums[i], Z_DECIMALS);
            let index = category_index(model.sport, z_sum);
            // a season of baseball is told as its totals, and a rate is the same either way
            let shown = if model.sport == Sport::Mlb { p.line.scaled(p.games.unwrap_or(1.0)) } else { p.line.clone() };
            Valued {
                id: p.id,
                value: index,
                cats: Some(model.categories.iter().map(|c| (c.key.clone(), display(&shown, c))).collect()),
                z: Some(z),
                z_sum: Some(z_sum),
                // the z-sum already carries volume: the season number is the index at a fixed length
                season_value: pyfloat::round(index * DEFAULT_GAMES, VALUE_DECIMALS),
                games: pyfloat::round(games[i], 1),
                expected_games: p.games.unwrap_or(DEFAULT_GAMES),
                share: games_share(p, model),
                fpts_avg: p.fpts_avg,
                kind: p.kind,
                brings: None,
                otherwise: None,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        order(b.z_sum.unwrap_or(0.0), a.z_sum.unwrap_or(0.0)).then(order(b.fpts_avg, a.fpts_avg)).then(a.id.cmp(&b.id))
    });
    let nothing = |(c, on): (&Category, &Scale)| (c.key.clone(), on.z(0.0));
    let empty = model.categories.iter().zip(&scores.scale).map(nothing).collect();
    (out, empty)
}

/// The pool valued for `model`, best first.
pub fn value_pool(players: &[ProjectedPlayer], model: &LeagueModel) -> Vec<Valued> {
    if model.sport.slots().split() {
        value_kinds(players, model)
    } else {
        value_kind(players, model).0
    }
}

fn value_kind(players: &[ProjectedPlayer], model: &LeagueModel) -> (Vec<Valued>, BTreeMap<String, f64>) {
    if model.format != Format::Points && !model.categories.is_empty() {
        value_categories(players, model)
    } else {
        (value_points(players, model), BTreeMap::new())
    }
}

/// Each kind of player among his own, and one who is both as the one that makes him worth more, with what he does as the
/// other on top.
fn value_kinds(players: &[ProjectedPlayer], model: &LeagueModel) -> Vec<Valued> {
    let by_category = model.format != Format::Points;
    let mut all: HashMap<i64, Vec<Valued>> = HashMap::new();
    for (kind, &spots) in model.spots.iter().enumerate() {
        let its: Vec<ProjectedPlayer> = players.iter().filter(|p| p.kind == kind).cloned().collect();
        let line_holds = |key: &str| its.iter().any(|p| p.line.0.contains_key(key));
        let about = |c: &&Category| match c.is_rate() {
            true => c.parts().all(|part| line_holds(part.numerator) && line_holds(part.denominator)),
            false => line_holds(&c.key),
        };
        let categories: Vec<Category> = model.categories.iter().filter(about).cloned().collect();
        if by_category && categories.is_empty() {
            continue;
        }
        let (valued, empty) = value_kind(&its, &LeagueModel { categories, roster_size: spots, ..model.clone() });
        for mut v in valued {
            let from_nothing = |(key, z): (&String, &f64)| (key.clone(), clean(z - empty[key], Z_DECIMALS));
            v.brings = v.z.as_ref().map(|z| z.iter().map(from_nothing).collect());
            all.entry(v.id).or_default().push(v);
        }
    }
    let mut out: Vec<Valued> = all.into_values().map(|his| both(his, model)).collect();
    out.sort_by(|a, b| order(b.season_value, a.season_value).then(order(b.value, a.value)).then(a.id.cmp(&b.id)));
    out
}

/// One player out of what he is among each kind.
fn both(mut his: Vec<Valued>, model: &LeagueModel) -> Valued {
    // whatever he is measured as, what he brings as the other comes on top whole, so what tells is how far that leaves
    // him from average
    let among = |v: &Valued| v.z_sum.map_or(v.season_value, |z_sum| z_sum - brought(v));
    his.sort_by(|a, b| order(among(b), among(a)).then(a.kind.cmp(&b.kind)));
    let mut main = with(his[0].clone(), &his[1..], model);
    main.otherwise = (his.len() > 1).then(|| Box::new(with(his[1].clone(), &[his[0].clone()], model)));
    main
}

/// What he brings in all his categories.
fn brought(v: &Valued) -> f64 {
    pyfloat::sum(v.brings.iter().flat_map(BTreeMap::values).copied())
}

/// A player measured as one kind, with what he brings as the others on top.
fn with(mut main: Valued, others: &[Valued], model: &LeagueModel) -> Valued {
    for other in others {
        let Some(z_sum) = main.z_sum else {
            main.season_value = pyfloat::round(main.season_value + other.season_value, VALUE_DECIMALS);
            continue;
        };
        let z_sum = clean(z_sum + brought(other), Z_DECIMALS);
        (main.z_sum, main.value) = (Some(z_sum), category_index(model.sport, z_sum));
        main.season_value = pyfloat::round(main.value * DEFAULT_GAMES, VALUE_DECIMALS);
        let add = |to: &mut Option<BTreeMap<String, f64>>| {
            to.iter_mut().for_each(|to| to.extend(other.brings.iter().flatten().map(|(key, z)| (key.clone(), *z))))
        };
        add(&mut main.z);
        add(&mut main.brings);
        main.cats.iter_mut().for_each(|cats| cats.extend(other.cats.clone().into_iter().flatten()));
    }
    main
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fsum_is_exactly_rounded() {
        assert_eq!(fsum([0.1; 10]), 1.0);
        assert_eq!(fsum([1e100, 1.0, -1e100, 1.0]), 2.0);
        assert_eq!(fsum([1e16, 1.0, 1e-16]), 10000000000000002.0);
        assert_eq!(fsum(Vec::<f64>::new()), 0.0);
    }

    #[test]
    fn variance_is_pythons() {
        // fmean rounds 0.3 / 3 up, and Python's variance about that mean is not quite 0
        let v = [0.1, 0.1, 0.1];
        assert_eq!(fmean(&v), 0.10000000000000002);
        assert_eq!(pvariance(&v, fmean(&v)), 1.925929944387236e-34);
        let v = [1.0, 2.0, 3.0, 4.0];
        assert_eq!(pvariance(&v, fmean(&v)), 1.25);
    }

    fn player(id: i64, pts: f64, games: Option<f64>) -> ProjectedPlayer {
        let mut line = StatLine::default();
        line.set("pts", pts);
        ProjectedPlayer {
            id,
            kind: 0,
            position: None,
            line,
            fpts_avg: pts,
            games,
            team: None,
            dd_rate: None,
            td_rate: None,
            phase_games: None,
        }
    }

    /// A points league of one team, whose roster's spots of each kind are `spots`.
    fn league(sport: Sport, weights: &[(&str, f64)], spots: &[i64]) -> LeagueModel {
        LeagueModel {
            sport,
            format: Format::Points,
            categories: vec![],
            point_weights: weights.iter().map(|(key, w)| (key.to_string(), *w)).collect(),
            position_weights: PositionWeights::new(),
            league_size: 1,
            roster_size: 1,
            spots: spots.to_vec(),
            counted_weeks: 0.0,
            team_weeks: BTreeMap::new(),
            playoff_weight: 2.0,
            fill_missed: false,
        }
    }

    #[test]
    fn points_rank_by_season_then_per_game_then_id() {
        let model = league(Sport::Nba, &[("pts", 1.0)], &[1]);
        let out =
            value_pool(&[player(3, 20.0, Some(50.0)), player(1, 10.0, Some(100.0)), player(2, 25.0, None)], &model);
        let ids: Vec<i64> = out.iter().map(|v| v.id).collect();
        // 25 x 65 = 1625, then 20 x 50 = 1000 = 10 x 100, the higher per game first
        assert_eq!(ids, vec![2, 3, 1]);
        assert_eq!(out[0].season_value, 1625.0);
        assert_eq!(out[0].expected_games, DEFAULT_GAMES);
    }
}
