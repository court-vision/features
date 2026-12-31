//! The fitted coefficients: the file this build carries, and the refits of it adopted since.
//!
//! A new part of the model comes with a new file, in the pull request that adds it. Moving the
//! numbers it already has takes none: a refit (`crate::fit`) is a row of `nba.model_versions`, and the
//! newest one adopted is what the engine prices from (`load::Weights`), as long as it was fitted from
//! the file this build carries. A build with another file starts from that file again, so a version
//! never hides a part the model gained after it.

use std::collections::{BTreeSet, HashMap};

use serde::Deserialize;
use serde_json::Value;

use crate::model::{
    AST, BLK, BUCKETS, FG3A, FGA, FTA, HORIZON, MAX_POSITION_LIFT, PRE_DEBUT, REB, STL, TOV, VOLUME_KEYS,
};
use crate::opponent::Opponent;
use crate::pyfloat;

/// The file this build carries.
pub const BUNDLED: &str = include_str!("../coefficients/live_projection_coefficients.json");

/// The bundled file, as a document.
pub fn bundled_doc() -> Result<Value, String> {
    serde_json::from_str(BUNDLED).map_err(|e| format!("coefficients: {e}"))
}

/// The bundled coefficients.
pub fn bundled() -> Result<Coefficients, String> {
    Coefficients::from_json(&bundled_doc()?)
}

/// Whether a part of the document only notes how a fit was made. No price reads it.
pub(crate) fn is_record(part: &str) -> bool {
    part.ends_with("_fit") || ["fitted_at", "fitted_on", "backtest"].contains(&part)
}

/// Where every value of the document sits that a price may read: `minutes.half_life`, `games.plays.0.3`.
fn places(doc: &Value) -> BTreeSet<String> {
    fn walk(at: String, value: &Value, out: &mut BTreeSet<String>) {
        match value {
            Value::Object(all) => all.iter().for_each(|(key, value)| walk(format!("{at}.{key}"), value, out)),
            Value::Array(all) => all.iter().enumerate().for_each(|(i, value)| walk(format!("{at}.{i}"), value, out)),
            // a value left empty is a part switched off, not the same value moved
            Value::Null => drop(out.insert(format!("{at} (empty)"))),
            _ => drop(out.insert(at)),
        }
    }
    let mut out = BTreeSet::new();
    let parts = doc.as_object().into_iter().flatten().filter(|(part, _)| !is_record(part));
    parts.for_each(|(part, value)| walk(part.clone(), value, &mut out));
    out
}

/// The three shooting percentages, in the model's order.
pub const FG2: usize = 0;
pub const FG3: usize = 1;
pub const FT: usize = 2;
const SHOOTING_KEYS: [&str; 3] = ["fg2", "fg3", "ft"];

/// Everything fitted, with the version it was fitted as.
#[derive(Clone, Debug)]
pub struct Coefficients {
    /// `[bucket][k]`: the share who play the k-th team game from now.
    pub plays: Vec<Vec<f64>>,
    /// `[bucket]`: the share of games played once back, the curve's level.
    pub played_once_back: Vec<f64>,
    pub lean_prior_share: f64,
    pub lean_attendance: f64,
    pub mean_prior_share: f64,
    pub mean_attendance: f64,
    /// The projection's weight on minutes, in games.
    pub minutes_prior_games: f64,
    /// Games after which a game's minutes count half (0: every game the same).
    pub minutes_half_life: f64,
    /// Minutes gained per vacated minute, at the bench end.
    pub situation_slope: f64,
    /// How long the pooled slope outweighs his own games.
    pub own_slope_ridge: f64,
    /// The situation slope for his team's next game (`None`: the season's for every game).
    pub near_slope: Option<f64>,
    /// Games ahead after which the near slope's extra over the season's counts half (0: none).
    pub near_half_life: f64,
    /// The projection's weight on minutes for his team's next game (`None`: the season's for every
    /// game).
    pub near_prior_games: Option<f64>,
    /// Games ahead after which half of the gap to the season's weight is closed (0: no near weight).
    pub near_prior_half_life: f64,
    /// `minutes_half_life` for his team's next game (`None`: the season's for every game).
    pub near_memory: Option<f64>,
    /// Games ahead after which the near memory counts half against the season's (0: none).
    pub near_memory_half_life: f64,
    /// Minutes he usually plays from which the near memory counts for nothing, its share falling evenly
    /// from none played (`None`: the same share for everyone).
    pub near_memory_regular: Option<f64>,
    /// What a player is short of in his first games back (`model::return_ramp`).
    pub returning: Returning,
    /// Share of the offense gained per vacated possession.
    pub usage_slope: f64,
    /// Extra weight of a vacated minute per unit of position overlap (`model::Positions`).
    pub position_lift: f64,
    /// Development bucket (`u22`, `u24`) -> per-minute growth during the season.
    pub development: HashMap<String, f64>,
    /// Development bucket -> the part of that growth already there tonight, in the near rates.
    pub near_development: HashMap<String, f64>,
    /// Minutes of league play at which the league's level so far counts half (`model::league_level`).
    pub near_level_minutes: f64,
    /// Days ahead after which the near rates count half (0: the league's level and the young's growth are
    /// the season's every day).
    pub near_rates_half_life: f64,
    /// Games after which a game counts half in a player's form, a part of the near rates
    /// (`model::rates_of`; 0: no form).
    pub form_games: f64,
    /// How much his rates weigh against those games, over what the projection weighs against his season.
    pub form_weight: f64,
    /// Recent minutes a game, rising, and at each a player's chances as a share of a regular's
    /// (`model::play_share`). None: everyone a regular.
    pub role_shares: Vec<(f64, f64)>,
    /// What the injury reports say of a next game no status puts in doubt (`model::word_chance`).
    pub words: Words,
    /// A player's chances on the second night of a back-to-back (`model::second_night_share`).
    pub second_nights: SecondNights,
    /// How far the day ESPN's list expects a player back is believed.
    pub listed_returns: ListedReturns,
    /// Prior weight of each per-minute volume, in minutes, indexed as the line.
    pub volume_weights: [f64; 12],
    /// Prior weight of each shooting percentage, in attempts (`FG2`, `FG3`, `FT`).
    pub shooting_weights: [f64; 3],
    /// What a game does to a line for who it is against (`None`: every game alike). It is in no row: whoever
    /// prices a night from one sizes it (`opponent::Night`).
    pub opponent: Option<Opponent>,
    pub version: String,
}

/// How the near rates fade when a player's form is all there is to them: as they do in the live file.
const FORM_DAYS: f64 = 7.0;

/// Above this a fitted second night's share is a mistake, not a bench's night.
const MAX_SECOND_NIGHT_SHARE: f64 = 2.0;

/// A player's chances on the second night of a back-to-back, over another night's. Empty in a file from
/// before it: every night alike.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct SecondNights {
    /// Recent minutes a game, rising: where the shares are fitted.
    #[serde(default)]
    pub minutes: Vec<f64>,
    #[serde(default)]
    pub shares: Vec<f64>,
    /// How much lower for a regular ten years older.
    #[serde(default)]
    pub age: f64,
    /// How much lower for a regular who is not back yet.
    #[serde(default)]
    pub out: f64,
    /// The second nights of his own it takes to count as much as those.
    #[serde(default)]
    pub own: f64,
}

impl SecondNights {
    fn check(&self) -> Result<(), String> {
        if self.minutes.len() != self.shares.len() || !self.minutes.windows(2).all(|w| w[0] < w[1]) {
            return Err(format!(
                "coefficients: second_nights minutes {:?} do not rise with a share each",
                self.minutes
            ));
        }
        if !self.shares.iter().all(|v| *v > 0.0 && *v <= MAX_SECOND_NIGHT_SHARE) {
            return Err(format!("coefficients: second_nights shares {:?} are not shares", self.shares));
        }
        for (name, slope) in [("age", self.age), ("out", self.out)] {
            if !(slope > -1.0 && slope < 1.0) {
                return Err(format!("coefficients: second_nights {name} {slope} is not a part of a share"));
            }
        }
        if !(self.own.is_finite() && self.own > 0.0) {
            return Err(format!("coefficients: second_nights own {} is not above 0", self.own));
        }
        Ok(())
    }
}

/// The share of his minutes a player is short of when he comes back from an absence. Empty in a file
/// from before it: nothing is taken off.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Returning {
    /// Minutes a game he usually plays, rising: where the three below are fitted.
    #[serde(default)]
    pub minutes: Vec<f64>,
    /// In his first game back from one missed.
    #[serde(default)]
    pub one: Vec<f64>,
    /// In his first game back from a long absence.
    #[serde(default)]
    pub long: Vec<f64>,
    /// Games missed after which half of the way from one to the other is gone.
    #[serde(default)]
    pub half_life: f64,
    /// How much of it is left in each game he plays after that.
    #[serde(default)]
    pub fade: f64,
    /// In his first game of the season, once his team has played without him.
    #[serde(default)]
    pub debut: Vec<f64>,
    #[serde(default)]
    pub debut_fade: f64,
}

impl Returning {
    fn check(&self) -> Result<(), String> {
        if !self.minutes.windows(2).all(|w| w[0] < w[1]) {
            return Err(format!("coefficients: return minutes {:?} do not rise", self.minutes));
        }
        for (name, short) in [("one", &self.one), ("long", &self.long), ("debut", &self.debut)] {
            if short.len() != self.minutes.len() || !short.iter().all(|v| (0.0..1.0).contains(v)) {
                return Err(format!("coefficients: return {name} {short:?} is not a share at each of its minutes"));
            }
        }
        if !(self.half_life.is_finite() && self.half_life > 0.0) {
            return Err(format!("coefficients: return half_life {} is not above 0", self.half_life));
        }
        if ![self.fade, self.debut_fade].iter().all(|v| (0.0..1.0).contains(v)) {
            return Err(format!("coefficients: return fades {} and {} are not shares", self.fade, self.debut_fade));
        }
        Ok(())
    }
}

/// A regular's chance to play his team's next game by how many games he has just missed (`[bucket]`,
/// pre-debut aside) and what the injury reports have said, and how far the games after it follow.
/// Each empty in a file from before them; `None` in a bucket it does not speak of.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Words {
    /// The report for the game names him available.
    #[serde(default)]
    pub available: Vec<Option<f64>>,
    /// His team filed without naming him.
    #[serde(default)]
    pub cleared: Vec<Option<f64>>,
    /// Out of the last game, his team not filed yet.
    #[serde(default)]
    pub carried: Vec<Option<f64>>,
    /// Missed the last game and was never on a report.
    #[serde(default)]
    pub quiet: Vec<Option<f64>>,
    /// Games after which the next game's chance moves the curve half as much (0: not at all).
    #[serde(default)]
    pub half_life: f64,
}

impl Words {
    fn check(&self) -> Result<(), String> {
        let named = [
            ("available", &self.available, true),
            ("cleared", &self.cleared, true),
            ("carried", &self.carried, false),
            ("quiet", &self.quiet, false),
        ];
        for (name, by, healthy) in named {
            if by.len() != PRE_DEBUT || by[1..].contains(&None) || (healthy && by[0].is_none()) {
                return Err(format!("coefficients: words {name} needs a chance for each of the {PRE_DEBUT} buckets"));
            }
            if by.iter().flatten().any(|v| !(0.0..=1.0).contains(v)) {
                return Err(format!("coefficients: words {name} {by:?} are not chances"));
            }
        }
        if !(self.half_life.is_finite() && self.half_life >= 0.0) {
            return Err(format!("coefficients: words half_life {} is below 0 or not a number", self.half_life));
        }
        Ok(())
    }
}

/// How much of his usual chances (those once he is back) a player has around the day ESPN's list expects him
/// on. Some come back before it, and more come back after: on the day itself he has `1 - short` of them, and
/// what he is short of halves every `short_days` days. Before it he has `before` of them the day before, half
/// as much for every `before_days` days it is still off.
///
/// Fitted on this season's lists (`listed_returns_fit` in the file), the only ones there are: a refit on past
/// seasons leaves it alone. The default, for a file from before it, takes the day at its word.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct ListedReturns {
    pub before: f64,
    pub before_days: f64,
    pub short: f64,
    pub short_days: f64,
}

impl Default for ListedReturns {
    fn default() -> Self {
        ListedReturns { before: 0.0, before_days: 1.0, short: 0.0, short_days: 1.0 }
    }
}

impl ListedReturns {
    /// The part of his usual chances he has `days` after the day he is expected (below 0: before it).
    pub fn share(&self, days: i64) -> f64 {
        if days < 0 {
            self.before * pyfloat::pow(0.5, -days as f64 / self.before_days)
        } else {
            1.0 - self.short * pyfloat::pow(0.5, days as f64 / self.short_days)
        }
    }

    fn check(&self) -> Result<(), String> {
        let part = |v: f64| (0.0..=1.0).contains(&v);
        let days = |v: f64| v.is_finite() && v > 0.0;
        // it only ever rises: nobody is likelier to play the day before he is expected than on it
        if !(part(self.before) && part(self.short) && self.before <= 1.0 - self.short) {
            return Err(format!("coefficients: listed_returns {self:?} does not rise from nothing to his usual"));
        }
        if !(days(self.before_days) && days(self.short_days)) {
            return Err(format!("coefficients: listed_returns {self:?} needs days above 0"));
        }
        Ok(())
    }
}

#[derive(Default, Deserialize)]
struct RoleDoc {
    #[serde(default)]
    minutes: Vec<f64>,
    #[serde(default)]
    shares: Vec<f64>,
}

#[derive(Deserialize)]
struct GamesDoc {
    plays: Vec<Vec<f64>>,
    played_once_back: Vec<f64>,
    lean_prior_share: f64,
    lean_attendance: f64,
    mean_prior_share: f64,
    mean_attendance: f64,
    #[serde(default)]
    role: Option<RoleDoc>,
    #[serde(default)]
    words: Option<Words>,
    #[serde(default)]
    second_nights: Option<SecondNights>,
    #[serde(default)]
    listed_returns: Option<ListedReturns>,
}

#[derive(Deserialize)]
struct MinutesDoc {
    prior_games: f64,
    half_life: f64,
    situation_slope: f64,
    own_slope_ridge: f64,
    #[serde(default)]
    position_lift: f64,
    #[serde(default)]
    near_slope: Option<f64>,
    #[serde(default)]
    near_half_life: f64,
    #[serde(default)]
    near_prior_games: Option<f64>,
    #[serde(default)]
    near_prior_half_life: f64,
    #[serde(default)]
    near_memory: Option<f64>,
    #[serde(default)]
    near_memory_half_life: f64,
    #[serde(default)]
    near_memory_regular: Option<f64>,
    #[serde(default, rename = "return")]
    returning: Option<Returning>,
}

#[derive(Default, Deserialize)]
struct NearRatesDoc {
    #[serde(default)]
    development: Option<HashMap<String, f64>>,
    #[serde(default)]
    level_minutes: f64,
    #[serde(default)]
    half_life_days: f64,
    #[serde(default)]
    form_games: f64,
    #[serde(default)]
    form_weight: f64,
}

#[derive(Deserialize)]
struct Doc {
    games: GamesDoc,
    minutes: MinutesDoc,
    usage_slope: f64,
    #[serde(default)]
    development: Option<HashMap<String, f64>>,
    #[serde(default)]
    near_rates: Option<NearRatesDoc>,
    prior_weights: HashMap<String, f64>,
    #[serde(default)]
    opponent: Option<Opponent>,
    #[serde(default)]
    version: Option<String>,
}

impl Coefficients {
    /// Days ahead after which the near rates count half. 0: there are none, and every day reads the season's.
    pub fn near_days(&self) -> f64 {
        if self.near_rates_half_life == 0.0 && self.form_games != 0.0 {
            FORM_DAYS
        } else {
            self.near_rates_half_life
        }
    }

    /// Version `id` of `nba.model_versions`, a refit of the file `own`: the same document, its numbers
    /// moved. One that has a value `own` does not, or lacks one of its, is not that, and is refused:
    /// the model would lose a part without a word.
    pub fn refitted(own: &Value, doc: &Value, id: i64) -> Result<Self, String> {
        let (ours, theirs) = (places(own), places(doc));
        if let Some(place) = ours.symmetric_difference(&theirs).next() {
            return Err(format!("model version {id}: {place} is not in both it and this build's own coefficients"));
        }
        let read = Self::from_json(doc)?;
        if own["version"] != doc["version"] {
            return Err(format!("model version {id}: fitted from {}, not from this build's own", read.version));
        }
        Ok(Coefficients { version: format!("{}+fit-{id}", read.version), ..read })
    }

    /// Read the coefficients document, refusing one the model cannot run on.
    pub fn from_json(doc: &Value) -> Result<Self, String> {
        let doc: Doc = serde_json::from_value(doc.clone()).map_err(|e| format!("coefficients: {e}"))?;
        let g = doc.games;
        let lift = doc.minutes.position_lift;
        if !(0.0..=MAX_POSITION_LIFT).contains(&lift) {
            return Err(format!("coefficients: position_lift {lift} is outside 0 to {MAX_POSITION_LIFT:.3}"));
        }
        if let Some(near) = doc.minutes.near_slope {
            if near.is_nan() || near < 0.0 {
                return Err(format!("coefficients: near_slope {near} is below 0"));
            }
        }
        let half = doc.minutes.near_half_life;
        if half.is_nan() || half < 0.0 {
            return Err(format!("coefficients: near_half_life {half} is below 0"));
        }
        if let Some(near) = doc.minutes.near_prior_games {
            if near.is_nan() || near < 0.0 {
                return Err(format!("coefficients: near_prior_games {near} is below 0"));
            }
        }
        let half = doc.minutes.near_prior_half_life;
        if half.is_nan() || half < 0.0 {
            return Err(format!("coefficients: near_prior_half_life {half} is below 0"));
        }
        if let Some(near) = doc.minutes.near_memory {
            if !(near.is_finite() && near > 0.0) {
                return Err(format!("coefficients: near_memory {near} is not above 0"));
            }
        }
        let half = doc.minutes.near_memory_half_life;
        if !(half.is_finite() && half >= 0.0) {
            return Err(format!("coefficients: near_memory_half_life {half} is below 0 or not a number"));
        }
        if let Some(from) = doc.minutes.near_memory_regular {
            if !(from.is_finite() && from > 0.0) {
                return Err(format!("coefficients: near_memory_regular {from} is not above 0"));
            }
        }
        let near_rates = doc.near_rates.unwrap_or_default();
        let near_development = near_rates.development.unwrap_or_default();
        if near_development.values().any(|v| !(v.is_finite() && *v > -1.0)) {
            return Err(format!("coefficients: near_rates development {near_development:?} is not a growth"));
        }
        let level = near_rates.level_minutes;
        if !(level.is_finite() && level >= 0.0) {
            return Err(format!("coefficients: near_rates level_minutes {level} is below 0 or not a number"));
        }
        let half = near_rates.half_life_days;
        if !(half.is_finite() && half >= 0.0) {
            return Err(format!("coefficients: near_rates half_life_days {half} is below 0 or not a number"));
        }
        let (form_games, form_weight) = (near_rates.form_games, near_rates.form_weight);
        if !(form_games.is_finite() && form_games >= 0.0) {
            return Err(format!("coefficients: near_rates form_games {form_games} is below 0 or not a number"));
        }
        if !(form_weight.is_finite() && (form_weight > 0.0 || form_games == 0.0 && form_weight == 0.0)) {
            return Err(format!("coefficients: near_rates form_weight {form_weight} is not above 0"));
        }
        let role = g.role.unwrap_or_default();
        if role.minutes.len() != role.shares.len() || !role.minutes.windows(2).all(|w| w[0] < w[1]) {
            return Err(format!("coefficients: role minutes {:?} do not rise with a share each", role.minutes));
        }
        if !role.shares.iter().all(|v| *v > 0.0 && *v <= 1.0) {
            return Err(format!("coefficients: role shares {:?} are not shares", role.shares));
        }
        if let Some(words) = &g.words {
            words.check()?;
        }
        if let Some(second) = &g.second_nights {
            second.check()?;
        }
        if let Some(listed) = &g.listed_returns {
            listed.check()?;
        }
        if let Some(returning) = &doc.minutes.returning {
            returning.check()?;
        }
        if let Some(opponent) = &doc.opponent {
            opponent.check()?;
        }
        if g.plays.len() != BUCKETS || g.played_once_back.len() != BUCKETS {
            return Err(format!("coefficients: {BUCKETS} return curves expected, got {}", g.plays.len()));
        }
        if g.plays.iter().any(|row| row.len() <= HORIZON) {
            return Err(format!("coefficients: each return curve needs {} games", HORIZON + 1));
        }
        // a weight of 0 would divide 0 by 0 for a player with no minutes or no attempts yet (the
        // Python raises there), so it is refused when the coefficients load
        let weight = |key: &str| match doc.prior_weights.get(key).copied() {
            None => Err(format!("coefficients: no prior weight for {key}")),
            Some(w) if !(w.is_finite() && w > 0.0) => Err(format!("coefficients: prior weight for {key} is {w}")),
            Some(w) => Ok(w),
        };
        let names = [
            (REB, "reb"),
            (AST, "ast"),
            (STL, "stl"),
            (BLK, "blk"),
            (TOV, "tov"),
            (FGA, "fga"),
            (FG3A, "fg3a"),
            (FTA, "fta"),
        ];
        debug_assert_eq!(names.map(|(k, _)| k), VOLUME_KEYS);
        let mut volume_weights = [0.0; 12];
        for (k, name) in names {
            volume_weights[k] = weight(name)?;
        }
        let mut shooting_weights = [0.0; 3];
        for (i, name) in SHOOTING_KEYS.iter().enumerate() {
            shooting_weights[i] = weight(name)?;
        }
        Ok(Coefficients {
            plays: g.plays,
            played_once_back: g.played_once_back,
            lean_prior_share: g.lean_prior_share,
            lean_attendance: g.lean_attendance,
            mean_prior_share: g.mean_prior_share,
            mean_attendance: g.mean_attendance,
            minutes_prior_games: doc.minutes.prior_games,
            minutes_half_life: doc.minutes.half_life,
            situation_slope: doc.minutes.situation_slope,
            own_slope_ridge: doc.minutes.own_slope_ridge,
            near_slope: doc.minutes.near_slope,
            near_half_life: doc.minutes.near_half_life,
            near_prior_games: doc.minutes.near_prior_games,
            near_prior_half_life: doc.minutes.near_prior_half_life,
            near_memory: doc.minutes.near_memory,
            near_memory_half_life: doc.minutes.near_memory_half_life,
            near_memory_regular: doc.minutes.near_memory_regular,
            returning: doc.minutes.returning.unwrap_or_default(),
            usage_slope: doc.usage_slope,
            position_lift: lift,
            development: doc.development.unwrap_or_default(),
            near_development,
            near_level_minutes: level,
            near_rates_half_life: half,
            form_games,
            form_weight,
            role_shares: role.minutes.into_iter().zip(role.shares).collect(),
            words: g.words.unwrap_or_default(),
            second_nights: g.second_nights.unwrap_or_default(),
            listed_returns: g.listed_returns.unwrap_or_default(),
            volume_weights,
            shooting_weights,
            opponent: doc.opponent,
            version: doc.version.unwrap_or_else(|| "unversioned".to_string()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{game_prior_games, game_slope};

    fn doc() -> serde_json::Value {
        serde_json::from_str(BUNDLED).unwrap()
    }

    #[test]
    fn a_refit_is_the_same_document_with_its_numbers_moved_or_it_is_refused() {
        let own = doc();
        let mut refit = own.clone();
        refit["minutes"]["half_life"] = 5.0.into();
        refit.as_object_mut().unwrap().retain(|part, _| !is_record(part));
        let read = Coefficients::refitted(&own, &refit, 7).unwrap();
        assert_eq!(read.minutes_half_life, 5.0);
        assert_eq!(read.version, format!("{}+fit-7", own["version"].as_str().unwrap()));

        let refused = |change: &dyn Fn(&mut Value)| {
            let mut other = refit.clone();
            change(&mut other);
            Coefficients::refitted(&own, &other, 7).unwrap_err()
        };
        // a part this build does not know, one it would lose, and a curve of another length
        assert!(refused(&|doc| doc["opponent"]["lopsided"] = 0.1.into()).contains("opponent.lopsided"));
        let lost = refused(&|doc| drop(doc["games"].as_object_mut().unwrap().remove("second_nights")));
        assert!(lost.contains("games.second_nights"), "{lost}");
        assert!(refused(&|doc| doc["minutes"]["near_memory"] = Value::Null).contains("minutes.near_memory"));
        assert!(refused(&|doc| doc["games"]["plays"][0].as_array_mut().unwrap().push(0.9.into())).contains("plays.0"));
        // fitted from another file, or not a number where one belongs
        assert!(refused(&|doc| doc["version"] = "live-2025-26".into()).contains("live-2025-26"));
        assert!(!refused(&|doc| doc["minutes"]["half_life"] = "six".into()).is_empty());
    }

    #[test]
    fn the_near_slope_is_read_and_fades_to_the_seasons() {
        let mut d = doc();
        d["minutes"]["situation_slope"] = 0.04.into();
        d["minutes"]["near_slope"] = 0.10.into();
        d["minutes"]["near_half_life"] = 2.0.into();
        let c = Coefficients::from_json(&d).unwrap();
        assert_eq!(game_slope(&c, None), 0.04);
        assert!((game_slope(&c, Some(0)) - 0.10).abs() < 1e-12);
        assert!((game_slope(&c, Some(2)) - 0.07).abs() < 1e-12);
        assert!((game_slope(&c, Some(40)) - 0.04).abs() < 1e-6);
    }

    #[test]
    fn without_a_near_slope_every_game_reads_the_seasons() {
        let mut d = doc();
        d["minutes"].as_object_mut().unwrap().remove("near_slope");
        d["minutes"].as_object_mut().unwrap().remove("near_half_life");
        let c = Coefficients::from_json(&d).unwrap();
        assert_eq!(c.near_slope, None);
        assert_eq!(game_slope(&c, Some(0)), c.situation_slope);
    }

    #[test]
    fn a_negative_near_slope_is_refused() {
        let mut d = doc();
        d["minutes"]["near_slope"] = (-0.1).into();
        assert!(Coefficients::from_json(&d).unwrap_err().contains("near_slope"));
        let mut d = doc();
        d["minutes"]["near_half_life"] = (-1.0).into();
        assert!(Coefficients::from_json(&d).unwrap_err().contains("near_half_life"));
    }

    #[test]
    fn the_projections_near_weight_is_read_and_grows_back_to_the_seasons() {
        let mut d = doc();
        d["minutes"]["prior_games"] = 3.0.into();
        d["minutes"]["near_prior_games"] = 0.25.into();
        d["minutes"]["near_prior_half_life"] = 5.0.into();
        let c = Coefficients::from_json(&d).unwrap();
        assert_eq!(game_prior_games(&c, None), 3.0);
        assert_eq!(game_prior_games(&c, Some(0)), 0.25);
        assert!((game_prior_games(&c, Some(5)) - 1.625).abs() < 1e-12);
        assert!((game_prior_games(&c, Some(10)) - 2.3125).abs() < 1e-12);
        assert!((game_prior_games(&c, Some(60)) - 3.0).abs() < 1e-3);
        // no weight at all for the next game is a weight
        d["minutes"]["near_prior_games"] = 0.0.into();
        assert_eq!(game_prior_games(&Coefficients::from_json(&d).unwrap(), Some(0)), 0.0);
        // no half-life: the season's for every game
        d["minutes"]["near_prior_half_life"] = 0.0.into();
        assert_eq!(game_prior_games(&Coefficients::from_json(&d).unwrap(), Some(0)), 3.0);
    }

    #[test]
    fn without_a_near_weight_every_game_reads_the_seasons() {
        let mut d = doc();
        d["minutes"].as_object_mut().unwrap().remove("near_prior_games");
        d["minutes"].as_object_mut().unwrap().remove("near_prior_half_life");
        let c = Coefficients::from_json(&d).unwrap();
        assert_eq!(c.near_prior_games, None);
        assert_eq!(game_prior_games(&c, Some(0)), c.minutes_prior_games);
    }

    #[test]
    fn a_negative_near_weight_is_refused() {
        let mut d = doc();
        d["minutes"]["near_prior_games"] = (-0.25).into();
        assert!(Coefficients::from_json(&d).unwrap_err().contains("near_prior_games"));
        let mut d = doc();
        d["minutes"]["near_prior_half_life"] = (-1.0).into();
        assert!(Coefficients::from_json(&d).unwrap_err().contains("near_prior_half_life"));
    }

    #[test]
    fn the_near_memory_is_read_and_a_file_without_one_has_none() {
        let mut d = doc();
        // the live file leans the next games on the newest ones, and a regular's by less
        let live = Coefficients::from_json(&d).unwrap();
        assert!(live.near_memory.unwrap() < live.minutes_half_life && live.near_memory_half_life > 0.0);
        assert!(live.near_memory_regular.unwrap() > 36.0);
        for part in ["near_memory", "near_memory_half_life", "near_memory_regular"] {
            d["minutes"].as_object_mut().unwrap().remove(part);
        }
        assert_eq!(Coefficients::from_json(&d).unwrap().near_memory, None);
        d["minutes"]["near_memory"] = 2.5.into();
        d["minutes"]["near_memory_half_life"] = 5.0.into();
        let c = Coefficients::from_json(&d).unwrap();
        assert_eq!((c.near_memory, c.near_memory_half_life, c.near_memory_regular), (Some(2.5), 5.0, None));
        d["minutes"]["near_memory_regular"] = 36.0.into();
        assert_eq!(Coefficients::from_json(&d).unwrap().near_memory_regular, Some(36.0));
        d["minutes"]["near_memory_regular"] = 0.0.into();
        assert!(Coefficients::from_json(&d).unwrap_err().contains("near_memory_regular 0"));
        d["minutes"].as_object_mut().unwrap().remove("near_memory_regular");
        // a memory of no games is none to have, and one that lengthens backwards is a mistake
        d["minutes"]["near_memory"] = 0.0.into();
        assert!(Coefficients::from_json(&d).unwrap_err().contains("near_memory 0"));
        d["minutes"]["near_memory"] = 2.5.into();
        d["minutes"]["near_memory_half_life"] = (-1.0).into();
        assert!(Coefficients::from_json(&d).unwrap_err().contains("near_memory_half_life"));
    }

    #[test]
    fn the_near_rates_are_read() {
        let mut d = doc();
        let live = Coefficients::from_json(&d).unwrap();
        assert!(live.form_games > 1.0 && live.form_weight > 0.0, "the live file reads a player's form");
        d["near_rates"] =
            serde_json::json!({"development": {"u22": 0.01}, "level_minutes": 5000.0, "half_life_days": 7.0});
        let c = Coefficients::from_json(&d).unwrap();
        assert_eq!(c.near_development, HashMap::from([("u22".to_string(), 0.01)]));
        assert_eq!((c.near_level_minutes, c.near_rates_half_life), (5000.0, 7.0));
        assert_eq!((c.form_games, c.form_weight), (0.0, 0.0), "and no form");
        d["near_rates"]["form_games"] = 7.0.into();
        assert!(Coefficients::from_json(&d).unwrap_err().contains("form_weight 0"), "nothing to set it against");
        d["near_rates"]["form_weight"] = 1.5.into();
        let c = Coefficients::from_json(&d).unwrap();
        assert_eq!((c.form_games, c.form_weight), (7.0, 1.5));
        // a file from before them has none
        d.as_object_mut().unwrap().remove("near_rates");
        let c = Coefficients::from_json(&d).unwrap();
        assert!(c.near_development.is_empty());
        assert_eq!((c.near_level_minutes, c.near_rates_half_life), (0.0, 0.0));
    }

    #[test]
    fn the_bench_and_the_reports_word_are_read() {
        let c = Coefficients::from_json(&doc()).unwrap();
        assert!(c.role_shares.len() > 2 && c.role_shares.last() == Some(&(20.0, 1.0)));
        assert_eq!((c.words.cleared.len(), c.words.carried[0]), (PRE_DEBUT, None));
        // a file from before them reads everyone as a regular nothing was said of
        let mut d = doc();
        d["games"].as_object_mut().unwrap().remove("role");
        d["games"].as_object_mut().unwrap().remove("words");
        let c = Coefficients::from_json(&d).unwrap();
        assert!(c.role_shares.is_empty() && c.words.cleared.is_empty());
    }

    #[test]
    fn a_second_nights_share_is_read_and_one_that_cannot_be_is_refused() {
        let c = Coefficients::from_json(&doc()).unwrap();
        let second = &c.second_nights;
        assert_eq!(second.minutes.len(), second.shares.len());
        assert!(second.shares[0] > 1.0 && *second.shares.last().unwrap() < 1.0 && second.own > 0.0);
        for (key, bad) in [
            ("minutes", serde_json::json!([5.0, 20.0])),
            ("shares", serde_json::json!([1.1, 1.0, 1.0, 1.0, 1.0, 0.0])),
            ("shares", serde_json::json!([2.1, 1.0, 1.0, 1.0, 1.0, 0.9])),
            ("age", 1.0.into()),
            ("out", (-1.0).into()),
            ("own", 0.0.into()),
        ] {
            let mut d = doc();
            d["games"]["second_nights"][key] = bad;
            assert!(Coefficients::from_json(&d).unwrap_err().contains("second_nights"), "{key}");
        }
        // a file from before it reads every night alike
        let mut d = doc();
        d["games"].as_object_mut().unwrap().remove("second_nights");
        assert!(Coefficients::from_json(&d).unwrap().second_nights.minutes.is_empty());
    }

    #[test]
    fn a_listed_return_rises_to_his_usual_chances_and_one_that_does_not_is_refused() {
        let listed = Coefficients::from_json(&doc()).unwrap().listed_returns;
        let shares: Vec<f64> = [-90, -30, -7, -1, 0, 7, 30, 90].map(|days| listed.share(days)).to_vec();
        assert!(shares.windows(2).all(|w| w[0] < w[1]), "{shares:?}");
        assert!(shares[0] < 0.01 && shares[4] < 0.5 && *shares.last().unwrap() > 0.99, "{shares:?}");
        for (key, bad) in
            [("before", 0.9), ("before", -0.1), ("short", 1.1), ("before_days", 0.0), ("short_days", -1.0)]
        {
            let mut d = doc();
            d["games"]["listed_returns"][key] = bad.into();
            assert!(Coefficients::from_json(&d).unwrap_err().contains("listed_returns"), "{key} {bad}");
        }
        // a file from before it takes the day at its word
        let mut d = doc();
        d["games"].as_object_mut().unwrap().remove("listed_returns");
        let word = Coefficients::from_json(&d).unwrap().listed_returns;
        assert_eq!([-30, -1, 0, 30].map(|days| word.share(days)), [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn a_bench_or_a_word_that_cannot_be_is_refused() {
        for (part, key, bad) in [
            ("role", "minutes", serde_json::json!([20.0, 4.0, 8.0, 10.0, 12.0, 16.0])),
            ("role", "shares", serde_json::json!([0.5, 1.0])),
            ("role", "shares", serde_json::json!([0.5, 0.6, 0.7, 0.8, 0.9, 1.1])),
            ("words", "cleared", serde_json::json!([null, 0.9, 0.8, 0.7, 0.7, 0.6, 0.6, 0.5])),
            ("words", "carried", serde_json::json!([null, 0.5, null, 0.2, 0.1, 0.1, 0.1, 0.0])),
            ("words", "quiet", serde_json::json!([null, 0.5])),
            ("words", "available", serde_json::json!([1.2, 0.9, 0.8, 0.7, 0.7, 0.6, 0.6, 0.5])),
            ("words", "half_life", serde_json::json!(-1.0)),
        ] {
            let mut d = doc();
            d["games"][part][key] = bad;
            assert!(Coefficients::from_json(&d).unwrap_err().contains(part), "{part} {key}");
        }
    }

    #[test]
    fn the_first_games_back_are_read() {
        let c = Coefficients::from_json(&doc()).unwrap();
        assert!(c.returning.minutes.len() > 1 && c.returning.long.len() == c.returning.minutes.len());
        // a file from before them takes nothing off
        let mut d = doc();
        d["minutes"].as_object_mut().unwrap().remove("return");
        assert!(Coefficients::from_json(&d).unwrap().returning.minutes.is_empty());
    }

    #[test]
    fn first_games_back_that_cannot_be_are_refused() {
        for (key, bad) in [
            ("minutes", serde_json::json!([20.0, 12.0, 28.0])),
            ("one", serde_json::json!([0.1, 0.1])),
            ("long", serde_json::json!([0.2, 0.3, 1.0])),
            ("debut", serde_json::json!([0.4, -0.1, 0.3])),
            ("half_life", serde_json::json!(0.0)),
            ("fade", serde_json::json!(1.0)),
            ("debut_fade", serde_json::json!(-0.1)),
        ] {
            let mut d = doc();
            d["minutes"]["return"][key] = bad;
            assert!(Coefficients::from_json(&d).unwrap_err().contains("return"), "{key}");
        }
    }

    #[test]
    fn near_rates_that_cannot_be_are_refused() {
        for (part, bad) in [
            ("development", serde_json::json!({"u22": -1.0})),
            ("level_minutes", serde_json::json!(-1.0)),
            ("half_life_days", serde_json::json!(-7.0)),
            ("form_games", serde_json::json!(-7.0)),
            ("form_weight", serde_json::json!(-1.0)),
        ] {
            let mut d = doc();
            d["near_rates"] = serde_json::json!({"level_minutes": 5000.0, "half_life_days": 7.0});
            assert!(Coefficients::from_json(&d).is_ok());
            d["near_rates"][part] = bad;
            assert!(Coefficients::from_json(&d).unwrap_err().contains(part));
        }
    }
}
