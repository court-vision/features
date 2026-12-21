//! The preseason projection, built to order for the data platform (step 6b of "Facts in Python,
//! processing in Rust"): a line per game and the games expected of every rostered player for the
//! season ahead. Until the step the data platform worked it out with its own Python model (kept
//! there since step 6c as `fits/projection_model.py`, outside the service, for the offline fits).
//! This is that model rule for rule, and its numbers to the last bit (`tests/preseason.rs`), so
//! nothing stored moves when the data platform asks here instead.
//!
//! It reads nothing. The data platform sends the facts it read (three seasons of history, ESPN's
//! line, the live adjustments already resolved to numbers, who is in the league now) with the
//! coefficients it fitted, and stores or shows what comes back: the preseason pipeline stores the
//! final lines under `cv`, and the projections editor shows the stages side by side and tries an
//! adjustment by asking again with it in place.
//!
//! **The statistical line** (Marcel-style, backtested on 14 seasons):
//!
//! 1. *Rates.* Per-minute rates from the last three seasons, recency weights 7/2/1 by default. Each
//!    season is first aged forward to the target season through the fitted curve, one year at a
//!    time, then the weighted rate is regressed toward the player's role cell (a 4x4 grid of
//!    bigness, offensive boards and blocks per minute, by playmaking, assists per minute) with
//!    `reg_minutes` of weight.
//! 2. *Minutes.* Games-weighted minutes per game, aged by the curve's minutes deltas, regressed
//!    with `reg_games` of weight toward the cell's mean.
//! 3. *The curve.* Year-over-year change by career stage: experience buckets for the first three
//!    seasons, age buckets after.
//! 4. *Games.* A linear model of next season's games fraction on the last three (a whole missed
//!    season counts as 0, not as missing) and age, then shrunk `gp_shrink` of the way to a typical
//!    season.
//!
//! **ESPN.** Where ESPN projects a player, minutes, per-minute rates and games are blended with
//! ESPN's at `espn_weight`. A player with no NBA minutes takes ESPN's line as it is, and his games
//! are blended with what lottery picks have played as rookies.
//!
//! **Adjustments** apply last, so "32 minutes" means 32 minutes in the final line: `minutes`
//! rescales the counting stats at constant per-minute production, `usage` scales the scoring and
//! playmaking stats together, `rates` scales single stats, `games` sets games, and
//! `games_available` (the games his team plays from his return date on) caps them.
//!
//! The fits stay in Python (`scripts/fit_cv_projection.py`): retuning a number is a new
//! coefficients file in the data platform, which travels in every request, never a change here.
//! A fit measures the Python copy of this model by running it, so a rule changed here is changed
//! in the copy with it, and the recorded leagues (`tests/preseason/gen.py`) are remade.

use std::collections::{BTreeSet, HashMap, HashSet};

use indexmap::IndexMap;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

use crate::morning::Refused;
use crate::pyfloat;

/// Every per-minute stat the model carries, in the data platform's order. A stored line holds the
/// first twelve; `oreb` and `dreb` feed the role cells.
pub const RATE_KEYS: [&str; RATES] =
    ["pts", "reb", "ast", "stl", "blk", "tov", "fgm", "fga", "fg3m", "fg3a", "ftm", "fta", "oreb", "dreb"];
const RATES: usize = 14;
/// How many of them a line holds once ESPN's is all there is.
pub const LINE_KEYS: usize = 12;
const AST: usize = 2;
const BLK: usize = 4;
const OREB: usize = 12;
/// Double-doubles and triple-doubles: a season's totals carry them beside the rates.
const DD2: &str = "dd2";
const TD3: &str = "td3";
/// The curve's minutes delta sits beside the rate factors under this name.
const MPG: &str = "MPG";
/// What a usage adjustment scales: scoring and playmaking, makes with attempts.
const USAGE_KEYS: [usize; 9] = [0, 6, 7, 8, 9, 10, 11, 2, 5];

pub const SEASON_GAMES: f64 = 82.0;
const MIN_MPG: f64 = 4.0;
const MAX_MPG: f64 = 38.0;
const MIN_GAMES_FRACTION: f64 = 0.05;
const MAX_GAMES_FRACTION: f64 = 0.98;
/// The age the curve and the games model take for a player whose age is not known.
const UNKNOWN_AGE: f64 = 27.0;

/// The largest figure a request may carry, either way. Past it sums stop being exact long before
/// they stop being finite, and nothing a season holds comes near.
pub const MAX_FIGURE: f64 = 1e9;
/// The seasons a request may be for, by the year they start in. A row of history may name any
/// year: one outside the three before the target is not read, as the data platform never read it.
const YEARS: std::ops::RangeInclusive<i32> = 1900..=2200;
/// More rows than any league sends, by a wide margin: three seasons of 600 players are 1,800.
pub const MAX_ROWS: usize = 50_000;
pub const MAX_PLAYERS: usize = 10_000;
const MAX_BUCKETS: usize = 256;
const MAX_KEY_LEN: usize = 32;
const MAX_COEFFICIENTS: usize = 64;

/// The games a season had: the two COVID seasons were short.
fn season_games(start: i32) -> f64 {
    match start {
        2019 => 71.0,
        2020 => 72.0,
        _ => SEASON_GAMES,
    }
}

// ---- the request --------------------------------------------------------------------------

/// One regular season's totals for a player (`nba.player_history`), as sent.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryRow {
    pub player_id: i64,
    /// The year the season starts in.
    pub season: i32,
    pub gp: u32,
    pub minutes: f64,
    /// `RATE_KEYS` plus `dd2` and `td3`; one left out is 0.
    pub totals: HashMap<String, f64>,
    #[serde(default)]
    pub age: Option<f64>,
    /// The year he entered the league.
    #[serde(default)]
    pub from_year: Option<i32>,
}

/// ESPN's projection for the target season, per game.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EspnLine {
    pub player_id: i64,
    /// The twelve stats of a stored line; one left out is 0.
    pub per_game: HashMap<String, f64>,
    #[serde(default)]
    pub minutes: Option<f64>,
    #[serde(default)]
    pub games: Option<f64>,
}

/// A curated change, already resolved to numbers by the caller.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adjustment {
    pub player_id: i64,
    /// The stored row's id; none for a change being tried.
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub minutes: Option<f64>,
    #[serde(default)]
    pub games: Option<f64>,
    /// The games his team plays on or after his return date, when one is set.
    #[serde(default)]
    pub games_available: Option<f64>,
    #[serde(default)]
    pub usage: Option<f64>,
    /// Multipliers on single stats of the line.
    #[serde(default)]
    pub rates: HashMap<String, f64>,
}

/// Everything fitted or chosen, as the data platform's coefficients file names it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoefficientsDoc {
    pub version: String,
    /// Bucket (`exp1`..`exp3`, `age22`..`age37`) -> a factor per stat and the minutes delta under
    /// `MPG`. Anything else a step carries (the fit's sample size) is not read.
    pub curve: HashMap<String, HashMap<String, f64>>,
    pub gp_beta: Vec<f64>,
    pub weights: Vec<f64>,
    pub reg_minutes: f64,
    pub reg_games: f64,
    pub gp_mean: f64,
    pub gp_shrink: f64,
    pub espn_weight: f64,
    pub rookie_gp_mean: f64,
}

/// The whole question: the season ahead by the year it starts in, and every fact the model reads.
/// The order of `history` is kept: players as they first appear, each one's seasons as sent.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreseasonRequest {
    pub target: i32,
    pub coefficients: CoefficientsDoc,
    pub history: Vec<HistoryRow>,
    pub espn: Vec<EspnLine>,
    pub adjustments: Vec<Adjustment>,
    /// Who is in the league now. A retired player keeps his history and gets no projection.
    pub roster: Vec<i64>,
}

// ---- the request, checked -----------------------------------------------------------------

#[derive(Clone, Debug)]
struct Season {
    season: i32,
    gp: u32,
    minutes: f64,
    totals: [f64; RATES],
    dd2: f64,
    td3: f64,
    age: Option<f64>,
    from_year: Option<i32>,
}

impl Season {
    fn games_fraction(&self) -> f64 {
        pyfloat::min(f64::from(self.gp) / season_games(self.season), 1.0)
    }

    fn mpg(&self) -> f64 {
        if self.gp == 0 {
            0.0
        } else {
            self.minutes / f64::from(self.gp)
        }
    }
}

#[derive(Clone, Debug)]
struct Step {
    factors: [f64; RATES],
    mpg: f64,
}

#[derive(Clone, Debug)]
struct Coefficients {
    version: String,
    curve: HashMap<String, Step>,
    gp_beta: Vec<f64>,
    weights: [f64; 3],
    reg_minutes: f64,
    reg_games: f64,
    gp_mean: f64,
    gp_shrink: f64,
    espn_weight: f64,
    rookie_gp_mean: f64,
}

impl Coefficients {
    /// The weight of the season `lag` years before the target: the last three count.
    fn weight(&self, lag: i32) -> f64 {
        match lag {
            1..=3 => self.weights[(lag - 1) as usize],
            _ => 0.0,
        }
    }
}

#[derive(Clone, Debug)]
struct Espn {
    per_game: [f64; LINE_KEYS],
    minutes: Option<f64>,
    games: Option<f64>,
}

#[derive(Clone, Debug)]
struct Change {
    id: Option<i64>,
    minutes: Option<f64>,
    games: Option<f64>,
    games_available: Option<f64>,
    usage: Option<f64>,
    rates: Vec<(usize, f64)>,
}

/// A request that passed every check, in the model's own types.
#[derive(Clone, Debug)]
pub struct Inputs {
    target: i32,
    coefficients: Coefficients,
    /// Player -> his seasons, players in the order they first appear in the request.
    history: IndexMap<i64, Vec<Season>>,
    espn: HashMap<i64, Espn>,
    adjustments: HashMap<i64, Change>,
    roster: BTreeSet<i64>,
}

fn refused<T>(why: impl Into<String>) -> Result<T, Refused> {
    Err(Refused(why.into()))
}

/// A figure the model can add up: finite and no larger than `MAX_FIGURE` either way.
fn figure(value: f64, what: impl Fn() -> String) -> Result<f64, Refused> {
    if value.is_finite() && value.abs() <= MAX_FIGURE {
        Ok(value)
    } else {
        refused(format!("{}: {value:e} is not a figure this can add up", what()))
    }
}

fn opt_figure(value: Option<f64>, what: impl Fn() -> String) -> Result<Option<f64>, Refused> {
    value.map(|v| figure(v, what)).transpose()
}

fn year(value: i32, what: impl Fn() -> String) -> Result<i32, Refused> {
    if YEARS.contains(&value) {
        Ok(value)
    } else {
        refused(format!("{}: {value} is not a year a season starts in", what()))
    }
}

fn rate_index(key: &str) -> Option<usize> {
    RATE_KEYS.iter().position(|known| *known == key)
}

/// A stat's place in a stored line: one of the first twelve.
fn line_index(key: &str) -> Option<usize> {
    rate_index(key).filter(|&k| k < LINE_KEYS)
}

fn read_coefficients(doc: &CoefficientsDoc) -> Result<Coefficients, Refused> {
    if doc.version.len() > 4 * MAX_KEY_LEN {
        return refused("coefficients: the version is longer than any version");
    }
    if doc.curve.len() > MAX_BUCKETS {
        return refused(format!("coefficients: {} curve buckets, more than {MAX_BUCKETS}", doc.curve.len()));
    }
    let mut curve = HashMap::with_capacity(doc.curve.len());
    for (bucket, step) in &doc.curve {
        if bucket.len() > MAX_KEY_LEN || step.len() > MAX_COEFFICIENTS {
            return refused("coefficients: a curve bucket no fit would write");
        }
        let mut read = Step { factors: [1.0; RATES], mpg: 0.0 };
        for (key, &value) in step {
            // every value is checked, read or not: a step is one row of a fit
            let value = figure(value, || format!("coefficients: curve {bucket:?} {key:?}"))?;
            if key == MPG {
                read.mpg = value;
            } else if let Some(k) = rate_index(key) {
                read.factors[k] = value;
            }
        }
        curve.insert(bucket.clone(), read);
    }
    if doc.gp_beta.len() > MAX_COEFFICIENTS || doc.weights.len() > MAX_COEFFICIENTS {
        return refused("coefficients: more games coefficients or weights than any fit has");
    }
    let gp_beta =
        doc.gp_beta.iter().map(|&b| figure(b, || "coefficients: gp_beta".into())).collect::<Result<Vec<_>, _>>()?;
    let [w1, w2, w3, ..] = doc.weights[..] else {
        return refused(format!(
            "coefficients: {} weights, and the last three seasons each need one",
            doc.weights.len()
        ));
    };
    for &w in &doc.weights {
        figure(w, || "coefficients: weights".into())?;
    }
    let named = |value: f64, name: &str| figure(value, || format!("coefficients: {name}"));
    Ok(Coefficients {
        version: doc.version.clone(),
        curve,
        gp_beta,
        weights: [w1, w2, w3],
        reg_minutes: named(doc.reg_minutes, "reg_minutes")?,
        reg_games: named(doc.reg_games, "reg_games")?,
        gp_mean: named(doc.gp_mean, "gp_mean")?,
        gp_shrink: named(doc.gp_shrink, "gp_shrink")?,
        espn_weight: named(doc.espn_weight, "espn_weight")?,
        rookie_gp_mean: named(doc.rookie_gp_mean, "rookie_gp_mean")?,
    })
}

fn read_season(row: &HistoryRow) -> Result<Season, Refused> {
    let who = || format!("history of player {} in {}", row.player_id, row.season);
    figure(f64::from(row.gp), || format!("{}: gp", who()))?;
    let mut totals = [0.0; RATES];
    let (mut dd2, mut td3) = (0.0, 0.0);
    if row.totals.len() > RATES + 2 {
        return refused(format!("{}: more totals than a season has", who()));
    }
    for (key, &value) in &row.totals {
        let value = figure(value, || format!("{}: {key:?}", who()))?;
        match (rate_index(key), key.as_str()) {
            (Some(k), _) => totals[k] = value,
            (None, DD2) => dd2 = value,
            (None, TD3) => td3 = value,
            // a total under a name the model does not know would count for nothing, silently
            (None, _) => return refused(format!("{}: no total is called {key:?}", who())),
        }
    }
    Ok(Season {
        season: row.season,
        gp: row.gp,
        minutes: figure(row.minutes, || format!("{}: minutes", who()))?,
        totals,
        dd2,
        td3,
        age: opt_figure(row.age, || format!("{}: age", who()))?,
        from_year: row.from_year,
    })
}

fn read_espn(line: &EspnLine) -> Result<Espn, Refused> {
    let who = || format!("ESPN's line for player {}", line.player_id);
    let mut per_game = [0.0; LINE_KEYS];
    if line.per_game.len() > LINE_KEYS {
        return refused(format!("{}: more stats than a line has", who()));
    }
    for (key, &value) in &line.per_game {
        let Some(k) = line_index(key) else {
            return refused(format!("{}: no stat of a line is called {key:?}", who()));
        };
        per_game[k] = figure(value, || format!("{}: {key:?}", who()))?;
    }
    Ok(Espn {
        per_game,
        minutes: opt_figure(line.minutes, || format!("{}: minutes", who()))?,
        games: opt_figure(line.games, || format!("{}: games", who()))?,
    })
}

fn read_change(adjustment: &Adjustment) -> Result<Change, Refused> {
    let who = || format!("the adjustment of player {}", adjustment.player_id);
    if adjustment.rates.len() > RATES {
        return refused(format!("{}: more rates than there are stats", who()));
    }
    let mut rates = Vec::with_capacity(adjustment.rates.len());
    for (key, &value) in &adjustment.rates {
        // any stat a line can hold: the two kinds of rebound are on a veteran's line alone, and
        // `adjust` scales a stat only on a line that holds it
        let Some(k) = rate_index(key) else {
            return refused(format!("{}: no stat is called {key:?}", who()));
        };
        rates.push((k, figure(value, || format!("{}: {key:?}", who()))?));
    }
    Ok(Change {
        id: adjustment.id,
        minutes: opt_figure(adjustment.minutes, || format!("{}: minutes", who()))?,
        games: opt_figure(adjustment.games, || format!("{}: games", who()))?,
        games_available: opt_figure(adjustment.games_available, || format!("{}: games_available", who()))?,
        usage: opt_figure(adjustment.usage, || format!("{}: usage", who()))?,
        rates,
    })
}

/// Check a request and read it into the model's types, or say why it is not one.
pub fn read(req: &PreseasonRequest) -> Result<Inputs, Refused> {
    year(req.target, || "target".into())?;
    if req.history.len() > MAX_ROWS {
        return refused(format!("{} history rows, more than {MAX_ROWS}", req.history.len()));
    }
    for (what, len) in
        [("ESPN lines", req.espn.len()), ("adjustments", req.adjustments.len()), ("players", req.roster.len())]
    {
        if len > MAX_PLAYERS {
            return refused(format!("{len} {what}, more than {MAX_PLAYERS}"));
        }
    }
    let coefficients = read_coefficients(&req.coefficients)?;

    let mut history: IndexMap<i64, Vec<Season>> = IndexMap::new();
    for row in &req.history {
        history.entry(row.player_id).or_default().push(read_season(row)?);
    }
    let mut espn = HashMap::with_capacity(req.espn.len());
    for line in &req.espn {
        if espn.insert(line.player_id, read_espn(line)?).is_some() {
            return refused(format!("two ESPN lines for player {}", line.player_id));
        }
    }
    let mut adjustments = HashMap::with_capacity(req.adjustments.len());
    for adjustment in &req.adjustments {
        if adjustments.insert(adjustment.player_id, read_change(adjustment)?).is_some() {
            return refused(format!("two adjustments for player {}", adjustment.player_id));
        }
    }
    Ok(Inputs {
        target: req.target,
        coefficients,
        history,
        espn,
        adjustments,
        roster: req.roster.iter().copied().collect(),
    })
}

// ---- the statistical line -----------------------------------------------------------------

/// One player's projection at a stage: minutes and line per game, games, and how often a game of
/// his is a double-double or a triple-double.
#[derive(Clone, Debug, PartialEq)]
pub struct Projection {
    pub minutes: f64,
    pub games: f64,
    per_game: [f64; RATES],
    /// How many of `RATE_KEYS` the line holds: all of them, or twelve when it is ESPN's alone.
    keys: usize,
    pub dd_rate: f64,
    pub td_rate: f64,
    /// His age in the target season, and the seasons the line was built from. None for a player
    /// with no NBA minutes in the window.
    pub age: Option<f64>,
    pub seasons: Option<Vec<i32>>,
    /// ESPN's share of the blend: 0 where ESPN projects nobody, 1 where there is no history.
    pub espn_weight: Option<f64>,
    /// The adjustment applied, when one was and it is a stored one.
    pub adjustment_id: Option<i64>,
}

impl Projection {
    /// A stat of the line per game, by its name; None when the line does not hold it.
    pub fn stat(&self, key: &str) -> Option<f64> {
        rate_index(key).filter(|&k| k < self.keys).map(|k| self.per_game[k])
    }

    fn finite(&self) -> bool {
        [self.minutes, self.games, self.dd_rate, self.td_rate].iter().all(|v| v.is_finite())
            && self.per_game[..self.keys].iter().all(|v| v.is_finite())
            && self.age.is_none_or(f64::is_finite)
    }
}

/// The curve bucket for the season a player is moving into: experience for the first three
/// seasons (`exp1` is the second season), age after.
fn bucket(exp: Option<i64>, age: Option<f64>) -> String {
    if let Some(exp) = exp.filter(|&exp| exp <= 3) {
        return format!("exp{}", exp.max(1));
    }
    let age = age.map_or(27, pyfloat::round_int);
    format!("age{}", age.clamp(22, 37))
}

/// The rate factors and the minutes delta that carry a season to the target, a year at a time.
fn chain(row: &Season, target: i32, curve: &HashMap<String, Step>) -> ([f64; RATES], f64) {
    let mut factors = [1.0; RATES];
    let mut delta = 0.0;
    for year in row.season + 1..=target {
        // any year at all may be on file as the one he entered the league in
        let exp = row.from_year.map(|from| i64::from(year) - i64::from(from));
        let age = row.age.map(|age| age + f64::from(year - row.season));
        if let Some(step) = curve.get(&bucket(exp, age)) {
            for k in 0..RATES {
                factors[k] *= step.factors[k];
            }
            delta += step.mpg;
        }
    }
    (factors, delta)
}

type Cell = (usize, usize);
type Window<'a> = IndexMap<i64, Vec<&'a Season>>;

/// Each player's (bigness, playmaking) quartile over his window's totals.
fn role_cells(window: &Window) -> HashMap<i64, Cell> {
    let mut bigs = Vec::with_capacity(window.len());
    let mut makers = Vec::with_capacity(window.len());
    for (&pid, rows) in window {
        let minutes = pyfloat::sum(rows.iter().map(|r| r.minutes));
        if minutes <= 0.0 {
            continue;
        }
        bigs.push((pyfloat::sum(rows.iter().map(|r| r.totals[OREB] + r.totals[BLK])) / minutes, pid));
        makers.push((pyfloat::sum(rows.iter().map(|r| r.totals[AST])) / minutes, pid));
    }
    fn quartiles(mut pairs: Vec<(f64, i64)>) -> HashMap<i64, usize> {
        pairs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
        let n = pairs.len();
        pairs.into_iter().enumerate().map(|(i, (_, pid))| (pid, ((i * 4) / n).min(3))).collect()
    }
    let (bigs, makers) = (quartiles(bigs), quartiles(makers));
    bigs.iter().filter_map(|(pid, big)| makers.get(pid).map(|maker| (*pid, (*big, *maker)))).collect()
}

/// Per-minute rates and minutes per game of a group of players.
#[derive(Clone, Debug)]
struct Mean {
    rates: [f64; RATES],
    mpg: f64,
}

#[derive(Clone, Debug, Default)]
struct Sums {
    totals: [f64; RATES],
    minutes: f64,
    gp: f64,
}

impl Sums {
    fn add(&mut self, row: &Season) {
        for k in 0..RATES {
            self.totals[k] += row.totals[k];
        }
        self.minutes += row.minutes;
        self.gp += f64::from(row.gp);
    }

    fn mean(&self) -> Mean {
        let minutes = if self.minutes == 0.0 { 1.0 } else { self.minutes };
        let gp = if self.gp == 0.0 { 1.0 } else { self.gp };
        Mean { rates: self.totals.map(|total| total / minutes), mpg: self.minutes / gp }
    }
}

/// The mean of each role cell, and of the league, in season `last`.
fn cell_means(window: &Window, cells: &HashMap<i64, Cell>, last: i32) -> (HashMap<Cell, Mean>, Mean) {
    let mut sums: HashMap<Cell, Sums> = HashMap::new();
    let mut total = Sums::default();
    for (pid, rows) in window {
        let cell = cells.get(pid);
        for row in rows {
            if row.season != last || row.minutes <= 0.0 {
                continue;
            }
            total.add(row);
            if let Some(cell) = cell {
                sums.entry(*cell).or_default().add(row);
            }
        }
    }
    let by_cell = sums.iter().filter(|(_, s)| s.minutes > 0.0).map(|(cell, s)| (*cell, s.mean())).collect();
    (by_cell, total.mean())
}

/// The share of the target season's games he is expected to play, shrunk toward a typical season.
fn games_fraction(rows: &[&Season], target: i32, age: Option<f64>, c: &Coefficients) -> f64 {
    let mut by_lag: HashMap<i32, f64> = HashMap::new();
    for row in rows {
        by_lag.insert(target - row.season, row.games_fraction());
    }
    let mut features = vec![1.0];
    for lag in 1..=3 {
        match by_lag.get(&lag) {
            // a season he did not play at all is 0 games and a flag, not a gap
            None => features.extend([0.0, 1.0]),
            Some(&fraction) => features.extend([fraction, 0.0]),
        }
    }
    let age = age.unwrap_or(UNKNOWN_AGE);
    features.extend([pyfloat::max(age - 28.0, 0.0), pyfloat::max(24.0 - age, 0.0)]);
    let linear = pyfloat::sum(features.iter().zip(&c.gp_beta).map(|(f, b)| f * b));
    let linear = pyfloat::clamp(linear, MIN_GAMES_FRACTION, MAX_GAMES_FRACTION);
    (1.0 - c.gp_shrink) * linear + c.gp_shrink * c.gp_mean
}

/// The history-only projection of one player from his seasons in the window. None when the
/// weights give his seasons no evidence at all, which takes a zero weight and no regression.
fn statistical_line(rows: &[&Season], target: i32, c: &Coefficients, cell: &Mean) -> Option<Projection> {
    let mut weighted_minutes = 0.0;
    let mut rate_sums = [0.0; RATES];
    let mut games_weight = 0.0;
    let mut mpg_sum = 0.0;
    for row in rows {
        let w = c.weight(target - row.season);
        if w <= 0.0 || row.minutes <= 0.0 || row.gp == 0 {
            continue;
        }
        let (factors, delta) = chain(row, target, &c.curve);
        for k in 0..RATES {
            rate_sums[k] += w * row.totals[k] * factors[k];
        }
        weighted_minutes += w * row.minutes;
        games_weight += w * f64::from(row.gp);
        mpg_sum += w * f64::from(row.gp) * (row.mpg() + delta);
    }
    if weighted_minutes + c.reg_minutes <= 0.0 || games_weight + c.reg_games <= 0.0 {
        return None;
    }
    let mut rates = [0.0; RATES];
    for k in 0..RATES {
        rates[k] = (rate_sums[k] + c.reg_minutes * cell.rates[k]) / (weighted_minutes + c.reg_minutes);
    }
    let mpg = (mpg_sum + c.reg_games * cell.mpg) / (games_weight + c.reg_games);
    let mpg = pyfloat::clamp(mpg, MIN_MPG, MAX_MPG);

    // the newest season he has, the first of them when two rows name the same one
    let mut latest = rows[0];
    for row in &rows[1..] {
        if row.season > latest.season {
            latest = row;
        }
    }
    let age = latest.age.map(|age| age + f64::from(target - latest.season));
    let fraction = games_fraction(rows, target, age, c);

    let weight = |row: &Season| c.weight(target - row.season);
    let total = pyfloat::sum(rows.iter().filter(|r| r.gp > 0).map(|r| weight(r) * f64::from(r.gp)));
    let dd = pyfloat::sum(rows.iter().map(|r| weight(r) * r.dd2));
    let td = pyfloat::sum(rows.iter().map(|r| weight(r) * r.td3));
    let mut seasons: Vec<i32> = rows.iter().map(|r| r.season).collect();
    seasons.sort_unstable();
    Some(Projection {
        minutes: mpg,
        games: fraction * SEASON_GAMES,
        per_game: rates.map(|rate| rate * mpg),
        keys: RATES,
        dd_rate: if total == 0.0 { 0.0 } else { dd / total },
        td_rate: if total == 0.0 { 0.0 } else { td / total },
        age,
        seasons: Some(seasons),
        espn_weight: None,
        adjustment_id: None,
    })
}

// ---- ESPN and adjustments -----------------------------------------------------------------

/// Combine the statistical line with ESPN's. Either may be missing; with neither there is no
/// projection.
///
/// A player with no NBA minutes takes ESPN's line per game as it is, but not ESPN's games: every
/// veteran's games are pulled toward the model's estimate by the blend, and a rookie left at
/// ESPN's figure would be the most durable player on the board for having no history. His games
/// are blended, at the same weight, with `rookie_games`.
fn blend(stat: Option<Projection>, espn: Option<&Espn>, weight: f64, rookie_games: f64) -> Option<Projection> {
    // ESPN's line counts when it has minutes: none, or 0, is no line
    let espn = espn.and_then(|line| line.minutes.filter(|&m| m != 0.0).map(|minutes| (line, minutes)));
    let Some((espn, espn_minutes)) = espn else {
        return stat.map(|stat| Projection { espn_weight: Some(0.0), ..stat });
    };
    // games he is projected for: none, or 0, leaves the model's own
    let espn_games = espn.games.filter(|&g| g != 0.0);
    let Some(stat) = stat else {
        let mut per_game = [0.0; RATES];
        per_game[..LINE_KEYS].copy_from_slice(&espn.per_game);
        return Some(Projection {
            minutes: espn_minutes,
            games: espn_games.map_or(rookie_games, |games| weight * games + (1.0 - weight) * rookie_games),
            per_game,
            keys: LINE_KEYS,
            dd_rate: 0.0,
            td_rate: 0.0,
            age: None,
            seasons: None,
            espn_weight: Some(1.0),
            adjustment_id: None,
        });
    };
    let minutes = weight * espn_minutes + (1.0 - weight) * stat.minutes;
    let mut per_game = [0.0; RATES];
    for k in 0..RATES {
        let own = stat.per_game[k] / stat.minutes;
        let rate = if k < LINE_KEYS { weight * (espn.per_game[k] / espn_minutes) + (1.0 - weight) * own } else { own };
        per_game[k] = rate * minutes;
    }
    Some(Projection {
        minutes,
        games: espn_games.map_or(stat.games, |games| weight * games + (1.0 - weight) * stat.games),
        per_game,
        espn_weight: Some(weight),
        ..stat
    })
}

/// Apply one curated adjustment on top of the blended line.
fn adjust(p: &Projection, change: Option<&Change>) -> Projection {
    let Some(change) = change else {
        return p.clone();
    };
    let mut per_game = p.per_game;
    let mut minutes = p.minutes;
    if let Some(target) = change.minutes.filter(|_| minutes > 0.0) {
        let scale = target / minutes;
        for stat in &mut per_game[..p.keys] {
            *stat *= scale;
        }
        minutes = target;
    }
    if let Some(usage) = change.usage {
        for k in USAGE_KEYS {
            per_game[k] *= usage;
        }
    }
    for &(k, multiplier) in &change.rates {
        if k < p.keys {
            per_game[k] *= multiplier;
        }
    }
    let mut games = change.games.unwrap_or(p.games);
    if let Some(left) = change.games_available {
        // A return date caps games at the ones his team has left. With no games target he plays
        // his usual share of them; with one, it is the target, but never more games than remain.
        let cap = if change.games.is_some() { left } else { left * pyfloat::min(p.games / SEASON_GAMES, 1.0) };
        games = pyfloat::min(games, cap);
    }
    Projection { minutes, games: pyfloat::max(games, 0.0), per_game, adjustment_id: change.id, ..p.clone() }
}

/// One player's projection at each stage.
#[derive(Clone, Debug, PartialEq)]
pub struct Breakdown {
    pub player_id: i64,
    /// History alone; None for a player with no NBA minutes in the window.
    pub statistical: Option<Projection>,
    /// History and ESPN combined, before any adjustment.
    pub blended: Projection,
    /// With his adjustment applied: what is published.
    pub published: Projection,
}

/// Every rostered player's projection for the season starting `target`, by player id, and the
/// rostered players there is nothing to project from: no minutes in the window and no line of
/// ESPN's.
pub fn project(inputs: &Inputs) -> (Vec<Breakdown>, Vec<i64>) {
    let (target, c) = (inputs.target, &inputs.coefficients);
    let mut window: Window = IndexMap::with_capacity(inputs.history.len());
    for (&pid, rows) in &inputs.history {
        let rows: Vec<&Season> =
            rows.iter().filter(|r| (target - 3..=target - 1).contains(&r.season) && r.minutes > 0.0).collect();
        if !rows.is_empty() {
            window.insert(pid, rows);
        }
    }
    let cells = role_cells(&window);
    let (by_cell, league) = cell_means(&window, &cells, target - 1);

    let mut projected = Vec::with_capacity(inputs.roster.len());
    let mut skipped = Vec::new();
    for &pid in &inputs.roster {
        let statistical = window.get(&pid).and_then(|rows| {
            let cell = cells.get(&pid).and_then(|cell| by_cell.get(cell)).unwrap_or(&league);
            statistical_line(rows, target, c, cell)
        });
        let blended = blend(statistical.clone(), inputs.espn.get(&pid), c.espn_weight, c.rookie_gp_mean * SEASON_GAMES);
        let Some(blended) = blended else {
            skipped.push(pid);
            continue;
        };
        let published = adjust(&blended, inputs.adjustments.get(&pid));
        projected.push(Breakdown { player_id: pid, statistical, blended, published });
    }
    (projected, skipped)
}

// ---- the answer ---------------------------------------------------------------------------

/// A stage as it is answered: the figures unrounded, the line's stats under their names.
#[derive(Clone, Debug)]
pub struct Line(Projection);

impl Serialize for Line {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct PerGame<'a>(&'a Projection);
        impl Serialize for PerGame<'_> {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_map(RATE_KEYS.iter().zip(&self.0.per_game).take(self.0.keys))
            }
        }
        let mut map = serializer.serialize_map(Some(5))?;
        map.serialize_entry("minutes", &self.0.minutes)?;
        map.serialize_entry("games", &self.0.games)?;
        map.serialize_entry("per_game", &PerGame(&self.0))?;
        map.serialize_entry("dd_rate", &self.0.dd_rate)?;
        map.serialize_entry("td_rate", &self.0.td_rate)?;
        map.end()
    }
}

/// One player of the answer: his three stages, and what the published one was built from.
#[derive(Clone, Debug, Serialize)]
pub struct Player {
    pub player_id: i64,
    pub statistical: Option<Line>,
    pub blended: Line,
    #[serde(rename = "final")]
    pub published: Line,
    pub age: Option<f64>,
    pub seasons: Option<Vec<i32>>,
    pub espn_weight: Option<f64>,
    pub adjustment_id: Option<i64>,
}

/// The whole answer. `players` and `skipped` are, between them, the roster asked about, each player
/// once: a caller can tell a whole answer from a part of one without the model.
#[derive(Clone, Debug, Serialize)]
pub struct PreseasonAnswer {
    pub target: i32,
    /// The coefficients' version: every stored row carries it.
    pub version: String,
    pub players: Vec<Player>,
    pub skipped: Vec<i64>,
}

/// Answer a request, or say why it is not one this can answer.
pub fn answer(req: &PreseasonRequest) -> Result<PreseasonAnswer, Refused> {
    let inputs = read(req)?;
    let (projected, skipped) = project(&inputs);
    // Every figure sent is one this can add up, yet a line can still come out as no number: ESPN
    // minutes so small that a rate overflows, or coefficients that divide by nothing.
    if let Some(broken) = projected.iter().find(|b| {
        !(b.blended.finite() && b.published.finite() && b.statistical.as_ref().is_none_or(Projection::finite))
    }) {
        return refused(format!("the figures sent for player {} do not come to a projection", broken.player_id));
    }
    let known: HashSet<i64> = projected.iter().map(|b| b.player_id).chain(skipped.iter().copied()).collect();
    debug_assert_eq!(known.len(), inputs.roster.len());
    Ok(PreseasonAnswer {
        target: inputs.target,
        version: inputs.coefficients.version.clone(),
        players: projected
            .into_iter()
            .map(|b| Player {
                player_id: b.player_id,
                statistical: b.statistical.map(Line),
                age: b.published.age,
                seasons: b.published.seasons.clone(),
                espn_weight: b.published.espn_weight,
                adjustment_id: b.published.adjustment_id,
                blended: Line(b.blended),
                published: Line(b.published),
            })
            .collect(),
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// Coefficients that leave a line as its history has it: last season alone, no regression, no
    /// curve, and games read straight off last season's share (`0.1 + 0.8 x share`, no shrink).
    fn plain() -> Value {
        json!({
            "version": "plain", "curve": {}, "gp_beta": [0.1, 0.8], "weights": [1.0, 0.0, 0.0],
            "reg_minutes": 0.0, "reg_games": 0.0, "gp_mean": 0.72, "gp_shrink": 0.0,
            "espn_weight": 0.5, "rookie_gp_mean": 0.77,
        })
    }

    /// Wembanyama's last season, in round numbers: 50 games, 1,000 minutes, 500 points.
    fn wemby() -> Value {
        json!({
            "player_id": 1641705, "season": 2025, "gp": 50, "minutes": 1000.0,
            "totals": {"pts": 500.0, "reb": 250.0, "ast": 100.0, "blk": 75.0, "oreb": 50.0, "fgm": 200.0, "dd2": 20.0, "td3": 1.0},
            "age": 22.0, "from_year": 2023,
        })
    }

    fn request(
        coefficients: Value,
        history: Value,
        espn: Value,
        adjustments: Value,
        roster: Value,
    ) -> PreseasonRequest {
        serde_json::from_value(json!({
            "target": 2026, "coefficients": coefficients, "history": history, "espn": espn,
            "adjustments": adjustments, "roster": roster,
        }))
        .expect("a request")
    }

    fn only(req: &PreseasonRequest) -> Breakdown {
        let (mut projected, _) = project(&read(req).expect("a request the model reads"));
        assert_eq!(projected.len(), 1);
        projected.remove(0)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn why(req: &PreseasonRequest) -> String {
        answer(req).expect_err("refused").0
    }

    #[test]
    fn a_career_stage_is_experience_for_three_seasons_and_age_after() {
        assert_eq!(bucket(Some(1), Some(20.0)), "exp1");
        assert_eq!(bucket(Some(3), Some(22.0)), "exp3");
        assert_eq!(bucket(Some(4), Some(23.0)), "age23");
        // a first season, or a year before it, moves as the second does
        assert_eq!(bucket(Some(0), None), "exp1");
        assert_eq!(bucket(Some(-2), None), "exp1");
        // an age on the half rounds to the even year, as Python rounds
        assert_eq!(bucket(Some(9), Some(24.5)), "age24");
        assert_eq!(bucket(Some(9), Some(25.5)), "age26");
        assert_eq!(bucket(None, Some(19.0)), "age22");
        assert_eq!(bucket(None, Some(44.0)), "age37");
        assert_eq!(bucket(None, None), "age27");
        assert_eq!(bucket(Some(9), None), "age27");
    }

    #[test]
    fn a_line_from_history_alone_is_his_rates_at_his_minutes() {
        let line = only(&request(plain(), json!([wemby()]), json!([]), json!([]), json!([1641705])));
        let stat = line.statistical.clone().expect("he has a season in the window");
        assert!(close(stat.minutes, 20.0));
        assert!(close(stat.stat("pts").unwrap(), 10.0));
        assert!(close(stat.stat("reb").unwrap(), 5.0));
        assert!(close(stat.stat("oreb").unwrap(), 1.0));
        assert_eq!(stat.stat("stl"), Some(0.0));
        // 0.1 + 0.8 x 50/82 of a season
        assert!(close(stat.games, 8.2 + 40.0));
        assert!(close(stat.dd_rate, 0.4) && close(stat.td_rate, 0.02));
        assert_eq!((stat.age, stat.seasons.clone()), (Some(23.0), Some(vec![2025])));
        // ESPN projects nobody and nothing is adjusted: all three stages are that line
        assert_eq!(line.blended, Projection { espn_weight: Some(0.0), ..stat });
        assert_eq!(line.published, line.blended);
    }

    #[test]
    fn the_curve_ages_a_season_a_year_at_a_time() {
        let mut coefficients = plain();
        // his season was his third (exp 2): the step into his fourth is `exp3`
        coefficients["curve"] = json!({"exp3": {"pts": 1.1, "MPG": 2.0, "n": 40.0}, "exp2": {"pts": 9.0}});
        let stat = only(&request(coefficients, json!([wemby()]), json!([]), json!([]), json!([1641705])));
        let stat = stat.statistical.unwrap();
        assert!(close(stat.minutes, 22.0));
        assert!(close(stat.stat("pts").unwrap(), 0.55 * 22.0));
        assert!(close(stat.stat("reb").unwrap(), 0.25 * 22.0));
    }

    #[test]
    fn a_year_no_season_starts_in_is_read_as_the_python_read_it() {
        let espn = json!([{"player_id": 1641705, "per_game": {"pts": 24.0}, "minutes": 30.0, "games": 60.0}]);
        // a season outside the three before the target is no part of his window, whatever it says
        for season in [3000, 2022, 2026, 0, i32::MIN, i32::MAX] {
            let mut row = wemby();
            row["season"] = json!(season);
            let line = only(&request(plain(), json!([row]), espn.clone(), json!([]), json!([1641705])));
            assert!(line.statistical.is_none(), "{season}");
            assert_eq!(line.published.espn_weight, Some(1.0));
        }
        // and the year he entered the league only picks his step of the curve
        let mut coefficients = plain();
        coefficients["curve"] = json!({"exp1": {"MPG": 5.0}, "age23": {"MPG": -5.0}});
        for (from_year, minutes) in [(2026, 25.0), (i32::MAX, 25.0), (2000, 15.0), (0, 15.0), (i32::MIN, 15.0)] {
            let mut row = wemby();
            row["from_year"] = json!(from_year);
            let line = only(&request(coefficients.clone(), json!([row]), json!([]), json!([]), json!([1641705])));
            assert!(close(line.published.minutes, minutes), "{from_year}");
        }
    }

    #[test]
    fn a_rookie_takes_espn_s_line_and_a_lottery_pick_s_games() {
        let espn = json!([{"player_id": 7, "per_game": {"pts": 14.0, "reb": 6.0}, "minutes": 28.0, "games": 70.0}]);
        let line = only(&request(plain(), json!([]), espn, json!([]), json!([7])));
        assert!(line.statistical.is_none());
        let p = line.published;
        assert_eq!((p.minutes, p.stat("pts"), p.stat("reb"), p.stat("ast")), (28.0, Some(14.0), Some(6.0), Some(0.0)));
        // ESPN's line holds no offensive boards: the stat is not there, rather than 0
        assert_eq!(p.stat("oreb"), None);
        assert!(close(p.games, 0.5 * 70.0 + 0.5 * 0.77 * 82.0));
        assert_eq!((p.espn_weight, p.age, p.seasons), (Some(1.0), None, None));
    }

    #[test]
    fn espn_and_history_meet_at_the_weight() {
        let espn = json!([{"player_id": 1641705, "per_game": {"pts": 24.0}, "minutes": 30.0, "games": 60.0}]);
        let line = only(&request(plain(), json!([wemby()]), espn, json!([]), json!([1641705])));
        let p = line.blended;
        assert!(close(p.minutes, 25.0));
        // 0.8 points a minute by ESPN, 0.5 by his history
        assert!(close(p.stat("pts").unwrap(), 0.65 * 25.0));
        // ESPN says nothing of offensive boards: his own rate, at the blended minutes
        assert!(close(p.stat("oreb").unwrap(), 0.05 * 25.0));
        assert!(close(p.games, 0.5 * 60.0 + 0.5 * 48.2));
        assert_eq!(p.espn_weight, Some(0.5));
        assert!(close(line.statistical.unwrap().minutes, 20.0));
    }

    #[test]
    fn an_espn_line_with_no_minutes_is_no_line() {
        for minutes in [json!(0.0), json!(null)] {
            let espn = json!([{"player_id": 1641705, "per_game": {"pts": 24.0}, "minutes": minutes, "games": 60.0}]);
            let line = only(&request(plain(), json!([wemby()]), espn.clone(), json!([]), json!([1641705])));
            assert_eq!(line.blended.espn_weight, Some(0.0));
            assert!(close(line.blended.minutes, 20.0));
            // and with no history either there is nothing to project him from
            let (projected, skipped) =
                project(&read(&request(plain(), json!([]), espn, json!([]), json!([1641705]))).unwrap());
            assert!(projected.is_empty());
            assert_eq!(skipped, vec![1641705]);
        }
    }

    #[test]
    fn an_adjustment_is_applied_to_the_blended_line() {
        let adjusted = |adjustment: Value| {
            let line = only(&request(plain(), json!([wemby()]), json!([]), json!([adjustment]), json!([1641705])));
            assert!(close(line.blended.minutes, 20.0), "the blend is as it was");
            line.published
        };
        // 30 minutes at the same production a minute
        let p = adjusted(json!({"player_id": 1641705, "id": 41, "minutes": 30.0}));
        assert!(close(p.minutes, 30.0) && close(p.stat("pts").unwrap(), 15.0) && close(p.stat("oreb").unwrap(), 1.5));
        assert_eq!(p.adjustment_id, Some(41));
        // usage moves scoring and playmaking, not rebounds; a rate moves its one stat
        let p = adjusted(json!({"player_id": 1641705, "usage": 1.1, "rates": {"blk": 2.0}}));
        assert!(close(p.stat("pts").unwrap(), 11.0) && close(p.stat("ast").unwrap(), 2.2));
        assert!(close(p.stat("reb").unwrap(), 5.0) && close(p.stat("blk").unwrap(), 3.0));
        assert_eq!(p.adjustment_id, None);
        // offensive boards are a stat of a veteran's line; a line ESPN alone gives holds none, so
        // the same rate moves nothing there
        let p = adjusted(json!({"player_id": 1641705, "rates": {"oreb": 3.0}}));
        assert!(close(p.stat("oreb").unwrap(), 3.0) && close(p.stat("reb").unwrap(), 5.0));
        let espn = json!([{"player_id": 7, "per_game": {"pts": 14.0}, "minutes": 28.0}]);
        let rates = json!([{"player_id": 7, "rates": {"oreb": 3.0, "pts": 0.5}}]);
        let rookie = only(&request(plain(), json!([]), espn, rates, json!([7]))).published;
        assert!(close(rookie.stat("pts").unwrap(), 7.0) && rookie.stat("oreb").is_none());
        // a games target is the games
        assert!(close(adjusted(json!({"player_id": 1641705, "games": 70.0})).games, 70.0));
        // back with 41 games left: his usual share of them
        let p = adjusted(json!({"player_id": 1641705, "games_available": 41.0}));
        assert!(close(p.games, 41.0 * 48.2 / 82.0));
        // a target and a return date: the target, but never more games than remain
        let both = |games: f64| json!({"player_id": 1641705, "games": games, "games_available": 41.0});
        assert!(close(adjusted(both(30.0)).games, 30.0));
        assert!(close(adjusted(both(60.0)).games, 41.0));
    }

    #[test]
    fn the_answer_names_everyone_on_the_roster_once() {
        let history = json!([wemby(), {"player_id": 2, "season": 2025, "gp": 10, "minutes": 100.0, "totals": {}}]);
        let espn = json!([{"player_id": 7, "per_game": {"pts": 14.0}, "minutes": 28.0}]);
        // 2 is retired (history, on no roster); 99 is rostered with nothing known of him
        let ours = answer(&request(plain(), history, espn, json!([]), json!([99, 1641705, 7, 7]))).unwrap();
        assert_eq!(ours.players.iter().map(|p| p.player_id).collect::<Vec<_>>(), vec![7, 1641705]);
        assert_eq!(ours.skipped, vec![99]);
        assert_eq!((ours.target, ours.version.as_str()), (2026, "plain"));
        let sent = serde_json::to_value(&ours).unwrap();
        let (rookie, veteran) = (&sent["players"][0], &sent["players"][1]);
        assert_eq!(rookie["statistical"], Value::Null);
        assert_eq!(rookie["final"]["per_game"].as_object().unwrap().len(), LINE_KEYS);
        assert_eq!(veteran["final"]["per_game"].as_object().unwrap().len(), RATE_KEYS.len());
        assert_eq!(veteran["final"]["per_game"]["pts"], json!(10.0));
        assert_eq!(veteran["seasons"], json!([2025]));
        assert_eq!(rookie["seasons"], Value::Null);
        let mut keys: Vec<&str> = veteran.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["adjustment_id", "age", "blended", "espn_weight", "final", "player_id", "seasons", "statistical"]
        );
    }

    #[test]
    fn a_request_the_data_platform_never_sends_is_refused() {
        let with = |history: Value, espn: Value, adjustments: Value| {
            request(plain(), history, espn, adjustments, json!([1641705]))
        };
        let mut row = wemby();
        row["totals"]["points"] = json!(1.0);
        assert!(why(&with(json!([row]), json!([]), json!([]))).contains("no total is called \"points\""));
        // a line holds twelve stats: offensive boards are not one
        let espn = |stats: Value| json!({"player_id": 1641705, "per_game": stats, "minutes": 30.0});
        assert!(why(&with(json!([]), json!([espn(json!({"oreb": 1.0}))]), json!([]))).contains("no stat of a line"));
        let rate = json!([{"player_id": 1641705, "rates": {"min": 1.1}}]);
        assert!(why(&with(json!([wemby()]), json!([]), rate)).contains("no stat is called \"min\""));
        let twice = json!([espn(json!({})), espn(json!({}))]);
        assert_eq!(why(&with(json!([]), twice, json!([]))), "two ESPN lines for player 1641705");
        let twice = json!([{"player_id": 1641705, "games": 1.0}, {"player_id": 1641705, "games": 2.0}]);
        assert_eq!(why(&with(json!([wemby()]), json!([]), twice)), "two adjustments for player 1641705");

        for (field, value) in [
            ("minutes", json!(1e10)),
            ("minutes", json!(-1e10)),
            ("age", json!(1e300)),
            ("gp", json!(2_000_000_000u32)),
        ] {
            let mut row = wemby();
            row[field] = value;
            assert!(why(&with(json!([row]), json!([]), json!([]))).contains("not a figure"), "{field}");
        }
        // and said in a few characters, whatever its size
        let mut row = wemby();
        row["totals"]["pts"] = json!(1e300);
        let said = why(&with(json!([row]), json!([]), json!([])));
        assert_eq!(said, "history of player 1641705 in 2025: \"pts\": 1e300 is not a figure this can add up");
        for target in [i32::MAX, i32::MIN, 0, 2201] {
            let mut asked = with(json!([wemby()]), json!([]), json!([]));
            asked.target = target;
            assert!(why(&asked).contains("not a year"), "{target}");
        }

        let mut coefficients = plain();
        coefficients["weights"] = json!([1.0, 0.5]);
        let short = request(coefficients, json!([wemby()]), json!([]), json!([]), json!([1641705]));
        assert!(why(&short).contains("2 weights"));
        let mut coefficients = plain();
        coefficients["curve"] = json!({"exp3": {"n": 1e12}});
        let wild = request(coefficients, json!([wemby()]), json!([]), json!([]), json!([1641705]));
        assert!(why(&wild).contains("not a figure"));

        let rows: Vec<Value> = (0..=MAX_ROWS)
            .map(|_| json!({"player_id": 1, "season": 2025, "gp": 1, "minutes": 1.0, "totals": {}}))
            .collect();
        assert!(why(&with(json!(rows), json!([]), json!([]))).contains("history rows"));
        let roster: Vec<i64> = (0..=MAX_PLAYERS as i64).collect();
        assert!(why(&request(plain(), json!([]), json!([]), json!([]), json!(roster))).contains("players"));
    }

    #[test]
    fn a_field_nobody_named_is_no_request() {
        let read = |body: Value| serde_json::from_value::<PreseasonRequest>(body).is_ok();
        let body = json!({"target": 2026, "coefficients": plain(), "history": [], "espn": [], "adjustments": [], "roster": []});
        assert!(read(body.clone()));
        for (field, value) in [("season", json!("2026-27")), ("as_of", json!("2026-10-01"))] {
            let mut body = body.clone();
            body[field] = value;
            assert!(!read(body), "{field}");
        }
        for field in ["target", "coefficients", "history", "espn", "adjustments", "roster"] {
            let mut body = body.clone();
            body.as_object_mut().unwrap().remove(field);
            assert!(!read(body), "without {field}");
        }
        let mut body = body.clone();
        body["history"] = json!([{"player_id": 1, "season": 2025, "gp": 1.5, "minutes": 1.0, "totals": {}}]);
        assert!(!read(body), "half a game");
    }

    #[test]
    fn figures_that_come_to_no_number_are_refused_rather_than_answered() {
        // every figure is one a season could hold a row of, yet points a minute overflow
        let espn = json!([{"player_id": 7, "per_game": {"pts": 1e9}, "minutes": 1e-320, "games": 70.0}]);
        let asked = request(
            plain(),
            json!([{"player_id": 7, "season": 2025, "gp": 1, "minutes": 1.0, "totals": {}}]),
            espn,
            json!([]),
            json!([7]),
        );
        assert_eq!(why(&asked), "the figures sent for player 7 do not come to a projection");
    }
}
