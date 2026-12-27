//! The preseason projection's numbers fitted again (`preseason`): once a year, by hand, when a season
//! has ended and its totals are in (`replay preseason`).
//!
//! What comes out is the data platform's `static/cv_projection_coefficients.json`, which it sends with
//! every request. Two parts of it are fitted here; the rest (how much each of the last three seasons
//! counts, the pulls toward a typical player, ESPN's share) were chosen, and are carried over from the
//! file in use.
//!
//! - **The curve** is what a year does to a player. For everyone with 300 minutes in two seasons in a
//!   row: how each of his per-minute rates changed, the league's own change that year taken off (without
//!   that, the three-point boom reads as every player of every age learning to shoot), averaged by the
//!   career stage of the later season. Ages are then smoothed with their neighbours; the first seasons
//!   of a career are not.
//! - **Games** are a least-squares fit of the share of a season he played on the three before it and his
//!   age. A season he missed whole, with one after it, counts as 0: that is the injured star the
//!   projection has to see, and dropping him would hide him.
//!
//! The scores in the file are of a second fit that stops four seasons short, on those four.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, SecondsFormat, Utc};
use indexmap::IndexMap;
use serde::Serialize;

use crate::contract::weight_line;
use crate::load::season_label;
use crate::preseason::{
    bucket, cell_means, read_coefficients, read_season, role_cells, season_games, statistical_line, CoefficientsDoc,
    HistoryRow, Season, Window, MPG, RATES, RATE_KEYS, SEASON_GAMES, UNKNOWN_AGE,
};
use crate::pyfloat;

/// The minutes of a season that says what a player's rates were.
const MIN_PAIR_MINUTES: f64 = 300.0;
/// The ages the curve is smoothed over: every one it tells apart (`preseason::bucket`).
const SMOOTHED: std::ops::RangeInclusive<i32> = 22..=37;
/// The first season whose games the games model is fitted on.
const FIRST_GAMES: i32 = 2015;
/// The seasons the scores are on, which their fit does not see.
const HELD_OUT: i32 = 4;
/// The seasons before those a fit needs.
const BEFORE: usize = 4;
/// The games of a season that say what a player does in one.
const MIN_GAMES: u32 = 20;
/// The players whose order is scored: the season's best.
const TOP: usize = 200;
/// What the games model reads of a player: a constant, a share and a flag for each of three seasons,
/// the years past 28 and the years short of 24.
const FEATURES: usize = 9;
/// Games as last season had them, for the line it is held to.
const LAST_GAMES: [f64; FEATURES] = [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];

/// How a projection did on seasons that are over.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Scores {
    /// The typical miss in points a game, of the players with 20 games that season.
    pub fpts_pg_mae: f64,
    /// The typical miss in the share of the season's games, a season missed whole counting as 0.
    pub games_mae: f64,
    /// How alike the season's 200 best are ordered by the points they were given and those they made.
    pub points_rho_top200: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct FittedOn {
    /// The first and the last.
    pub seasons: [String; 2],
    pub rows: usize,
    pub source: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct Backtest {
    pub held_out: Vec<String>,
    pub model: Scores,
    /// Last season's line and games as they were, for the same players.
    pub last_season_line: Scores,
}

/// The file, field for field in the order it is written.
#[derive(Clone, Debug, Serialize)]
pub struct Fitted {
    pub version: String,
    pub fitted_at: String,
    pub fitted_on: FittedOn,
    pub weights: Vec<f64>,
    pub reg_minutes: f64,
    pub reg_games: f64,
    pub gp_mean: f64,
    pub gp_shrink: f64,
    pub espn_weight: f64,
    pub rookie_gp_mean: f64,
    pub gp_beta: Vec<f64>,
    pub backtest: Backtest,
    /// Beside the factors and the minutes, `n`: the pairs of seasons a step was read off.
    pub curve: BTreeMap<String, BTreeMap<String, f64>>,
}

/// One career stage: the factor on each rate, the minutes a game added, and the pairs behind them.
#[derive(Clone, Debug)]
struct Stage {
    factors: [f64; RATES],
    mpg: f64,
    n: f64,
}

type Curve = BTreeMap<String, Stage>;
/// Every player's seasons, by the year they start in.
type Players = IndexMap<i64, IndexMap<i32, Season>>;

fn by_player(rows: &[HistoryRow]) -> Result<Players, String> {
    let mut players = Players::new();
    for row in rows {
        let season = read_season(row).map_err(|refused| refused.0)?;
        if players.entry(row.player_id).or_default().insert(row.season, season).is_some() {
            return Err(format!("two rows for player {} in {}", row.player_id, season_label(row.season)));
        }
    }
    Ok(players)
}

/// The league's rate of a stat a minute in a season over the one before it, as a logarithm.
fn league_drift(players: &Players) -> HashMap<i32, [f64; RATES]> {
    let mut sums: BTreeMap<i32, ([f64; RATES], f64)> = BTreeMap::new();
    for season in players.values().flat_map(IndexMap::values) {
        let (totals, minutes) = sums.entry(season.season).or_default();
        for (sum, total) in totals.iter_mut().zip(season.totals) {
            *sum += total;
        }
        *minutes += season.minutes;
    }
    let rates: BTreeMap<i32, [f64; RATES]> = sums
        .into_iter()
        .filter(|(_, (_, minutes))| *minutes > 0.0)
        .map(|(year, (totals, minutes))| (year, totals.map(|total| total / minutes)))
        .collect();
    rates
        .iter()
        .filter_map(|(year, now)| {
            let before = rates.get(&(year - 1))?;
            Some((*year, std::array::from_fn(|k| ((now[k] + 1e-9) / (before[k] + 1e-9)).ln())))
        })
        .collect()
}

/// What a year does by career stage, from the pairs of seasons whose later one is no later than `through`.
fn fit_curve(players: &Players, through: i32) -> Curve {
    #[derive(Default)]
    struct Sums {
        weight: f64,
        n: f64,
        mpg: f64,
        rates: [f64; RATES],
    }
    let drift = league_drift(players);
    let mut sums: BTreeMap<String, Sums> = BTreeMap::new();
    for seasons in players.values() {
        for (year, now) in seasons {
            let Some(before) = seasons.get(&(year - 1)).filter(|_| *year <= through) else { continue };
            if now.minutes < MIN_PAIR_MINUTES || before.minutes < MIN_PAIR_MINUTES {
                continue;
            }
            let weight = 2.0 / (1.0 / before.minutes + 1.0 / now.minutes);
            let stage = bucket(now.from_year.map(|from| i64::from(*year) - i64::from(from)), now.age);
            let league = drift.get(year).copied().unwrap_or_default();
            let sum = sums.entry(stage).or_default();
            sum.weight += weight;
            sum.n += 1.0;
            sum.mpg += weight * (now.mpg() - before.mpg());
            for (k, change) in sum.rates.iter_mut().enumerate() {
                let (was, is) = (before.totals[k] / before.minutes, now.totals[k] / now.minutes);
                *change += weight * (((is + 1e-4) / (was + 1e-4)).ln() - league[k]);
            }
        }
    }
    let curve = sums.into_iter().map(|(stage, sum)| {
        let factors = sum.rates.map(|rate| (rate / sum.weight).exp());
        (stage, Stage { factors, mpg: sum.mpg / sum.weight, n: sum.n })
    });
    smoothed(&curve.collect())
}

/// Each age averaged with the ones on either side of it, by the pairs behind them.
fn smoothed(curve: &Curve) -> Curve {
    let mut out = curve.clone();
    let ages: Vec<&Stage> = SMOOTHED.filter_map(|age| curve.get(&format!("age{age}"))).collect();
    let named = SMOOTHED.map(|age| format!("age{age}")).filter(|name| curve.contains_key(name));
    for (i, name) in named.enumerate() {
        let near = &ages[i.saturating_sub(1)..(i + 2).min(ages.len())];
        let n = pyfloat::sum(near.iter().map(|stage| stage.n));
        let mean = |of: &dyn Fn(&Stage) -> f64| pyfloat::sum(near.iter().map(|stage| stage.n * of(stage))) / n;
        let factors = std::array::from_fn(|k| mean(&|stage| stage.factors[k].ln()).exp());
        let mpg = mean(&|stage| stage.mpg);
        out.insert(name, Stage { factors, mpg, n: ages[i].n });
    }
    out
}

/// The share of a season's games on the three seasons before it and his age: least squares, on the
/// seasons from `first` to `through`.
fn fit_games(players: &Players, through: i32, first: i32) -> Vec<f64> {
    let mut asked: Vec<([f64; FEATURES], f64)> = Vec::new();
    for seasons in players.values() {
        let last_seen = seasons.keys().max().copied().unwrap_or(first);
        for target in first..=through {
            let Some(before) = seasons.get(&(target - 1)).filter(|s| s.minutes >= MIN_PAIR_MINUTES) else { continue };
            let played = match seasons.get(&target) {
                Some(season) => season.games_fraction(),
                // missed it whole, and came back
                None if last_seen > target => 0.0,
                // left the league
                None => continue,
            };
            let mut features = [0.0; FEATURES];
            features[0] = 1.0;
            for lag in 1..=3 {
                match seasons.get(&(target - lag)) {
                    Some(season) => features[2 * lag as usize - 1] = season.games_fraction(),
                    None => features[2 * lag as usize] = 1.0,
                }
            }
            let age = before.age.map_or(UNKNOWN_AGE, |age| age + 1.0);
            features[7] = pyfloat::max(age - 28.0, 0.0);
            features[8] = pyfloat::max(24.0 - age, 0.0);
            asked.push((features, played));
        }
    }
    least_squares(&asked)
}

/// The normal equations, solved by elimination. One of the features is 0 for everyone (no player is
/// asked about without the season before), so each is held to 0 by next to nothing.
fn least_squares(asked: &[([f64; FEATURES], f64)]) -> Vec<f64> {
    let mut a: Vec<Vec<f64>> = (0..FEATURES)
        .map(|i| {
            let row = |j: usize| pyfloat::sum(asked.iter().map(|(x, _)| x[i] * x[j])) + if i == j { 1e-9 } else { 0.0 };
            (0..FEATURES).map(row).collect()
        })
        .collect();
    let mut b: Vec<f64> = (0..FEATURES).map(|i| pyfloat::sum(asked.iter().map(|(x, y)| x[i] * y))).collect();
    for col in 0..FEATURES {
        let mut pivot = col;
        for row in col + 1..FEATURES {
            if a[row][col].abs() > a[pivot][col].abs() {
                pivot = row;
            }
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        let (lead, by) = (a[col].clone(), b[col]);
        for row in (0..FEATURES).filter(|row| *row != col) {
            let factor = a[row][col] / lead[col];
            for (to, from) in a[row][col..].iter_mut().zip(&lead[col..]) {
                *to -= factor * from;
            }
            b[row] -= factor * by;
        }
    }
    (0..FEATURES).map(|i| b[i] / a[i][i]).collect()
}

/// Each of `targets` projected from the three seasons before it on `doc`, and held to what was played.
fn backtest(players: &Players, targets: &[i32], doc: &CoefficientsDoc, points: &[f64]) -> Result<Scores, String> {
    let coefficients = read_coefficients(doc).map_err(|refused| refused.0)?;
    let worth = |line: &dyn Fn(usize) -> f64| pyfloat::sum(points.iter().enumerate().map(|(k, w)| w * line(k)));
    let (mut a_game, mut games, mut alike) = (Vec::new(), Vec::new(), Vec::new());
    for &target in targets {
        let mut window = Window::new();
        for (&player, seasons) in players {
            let before = [target - 1, target - 2, target - 3];
            let rows: Vec<&Season> =
                before.iter().filter_map(|year| seasons.get(year)).filter(|s| s.minutes > 0.0).collect();
            if !rows.is_empty() {
                window.insert(player, rows);
            }
        }
        let cells = role_cells(&window);
        let (by_cell, league) = cell_means(&window, &cells, target - 1);
        // the season's points, as projected and as made
        let mut season: Vec<(f64, f64)> = Vec::new();
        for (player, rows) in &window {
            let seasons = &players[player];
            let played = seasons.get(&target);
            if played.is_none() && seasons.keys().all(|year| *year <= target) {
                continue; // left the league
            }
            let cell = cells.get(player).and_then(|cell| by_cell.get(cell)).unwrap_or(&league);
            let Some(said) = statistical_line(rows, target, &coefficients, cell) else { continue };
            let share = said.games / SEASON_GAMES;
            games.push((share - played.map_or(0.0, Season::games_fraction)).abs());
            let said_a_game = worth(&|k| said.stat(RATE_KEYS[k]).unwrap_or(0.0));
            if let Some(played) = played.filter(|played| played.gp >= MIN_GAMES) {
                let made = worth(&|k| played.totals[k] / f64::from(played.gp));
                a_game.push((said_a_game - made).abs());
            }
            let made = played.map_or(0.0, |played| worth(&|k| played.totals[k]));
            season.push((said_a_game * share * season_games(target), made));
        }
        // the sort keeps players who made the same in the order they came
        season.sort_by(|a, b| b.1.total_cmp(&a.1));
        season.truncate(TOP);
        alike.push(same_order(&season));
    }
    let mean = |of: &[f64]| pyfloat::sum(of.iter().copied()) / of.len().max(1) as f64;
    Ok(Scores {
        fpts_pg_mae: pyfloat::round(mean(&a_game), 3),
        games_mae: pyfloat::round(mean(&games), 4),
        points_rho_top200: pyfloat::round(mean(&alike), 4),
    })
}

/// Spearman's correlation: how alike the two figures of each pair rank, 1 for the same order.
fn same_order(pairs: &[(f64, f64)]) -> f64 {
    fn ranks(values: Vec<f64>) -> Vec<f64> {
        let mut order: Vec<usize> = (0..values.len()).collect();
        order.sort_by(|a, b| values[*a].total_cmp(&values[*b]));
        let mut ranks = vec![0.0; values.len()];
        let mut first = 0;
        // values alike share the middle of the places they take up
        for alike in order.chunk_by(|a, b| values[*a] == values[*b]) {
            for i in alike {
                ranks[*i] = first as f64 + (alike.len() - 1) as f64 / 2.0;
            }
            first += alike.len();
        }
        ranks
    }
    let (a, b) = (ranks(pairs.iter().map(|p| p.0).collect()), ranks(pairs.iter().map(|p| p.1).collect()));
    let mean = (pairs.len().max(1) - 1) as f64 / 2.0;
    let off = |of: &[f64]| pyfloat::sum(of.iter().map(|rank| (rank - mean).powi(2))).sqrt();
    let spread = off(&a) * off(&b);
    if spread == 0.0 {
        return 0.0;
    }
    pyfloat::sum(a.iter().zip(&b).map(|(x, y)| (x - mean) * (y - mean))) / spread
}

/// The curve as the file has it, each figure to `digits`.
fn written(curve: &Curve, round: impl Fn(f64) -> f64) -> BTreeMap<String, BTreeMap<String, f64>> {
    let stage = |stage: &Stage| {
        let factors = RATE_KEYS.iter().zip(stage.factors).map(|(key, factor)| ((*key).to_string(), round(factor)));
        factors.chain([(MPG.to_string(), round(stage.mpg)), ("n".to_string(), stage.n)]).collect()
    };
    curve.iter().map(|(name, found)| (name.clone(), stage(found))).collect()
}

/// The numbers fitted on every season of `rows`, with what a fit that stops four seasons short does on
/// those four. What was chosen and not fitted is `held`'s, the file in use. `points` is what a stat is
/// worth, for the scores alone.
pub fn fit(
    rows: &[HistoryRow],
    held: &CoefficientsDoc,
    points: &BTreeMap<String, f64>,
    now: DateTime<Utc>,
) -> Result<Fitted, String> {
    let points = weight_line(points).map_err(|refused| refused.reason)?;
    let players = by_player(rows)?;
    let years: HashSet<i32> = rows.iter().map(|row| row.season).collect();
    let (Some(first), Some(last)) = (years.iter().min().copied(), years.iter().max().copied()) else {
        return Err("no season's totals are stored".into());
    };
    if years.len() < BEFORE + HELD_OUT as usize {
        return Err(format!(
            "{} seasons' totals, and a fit with its scores takes {BEFORE} and {HELD_OUT}",
            years.len()
        ));
    }

    let held_out: Vec<i32> = (last - HELD_OUT + 1..=last).collect();
    let short = CoefficientsDoc {
        curve: written(&fit_curve(&players, held_out[0] - 1), |x| x)
            .into_iter()
            .map(|(name, stage)| (name, stage.into_iter().collect()))
            .collect(),
        gp_beta: fit_games(&players, held_out[0] - 1, FIRST_GAMES),
        ..held.clone()
    };
    let last_season = CoefficientsDoc {
        curve: HashMap::new(),
        gp_beta: LAST_GAMES.to_vec(),
        weights: vec![1.0, 0.0, 0.0],
        reg_minutes: 0.0,
        reg_games: 0.0,
        gp_shrink: 0.0,
        ..held.clone()
    };
    let backtest = Backtest {
        held_out: held_out.iter().map(|year| season_label(*year)).collect(),
        model: backtest(&players, &held_out, &short, &points)?,
        last_season_line: backtest(&players, &held_out, &last_season, &points)?,
    };
    let digits = |x: f64| pyfloat::round(x, 6);
    Ok(Fitted {
        version: format!("cv-{}-{}", season_label(last + 1), now.date_naive()),
        fitted_at: now.to_rfc3339_opts(SecondsFormat::Secs, false),
        fitted_on: FittedOn {
            seasons: [season_label(first), season_label(last)],
            rows: rows.len(),
            source: "nba.player_history",
        },
        weights: held.weights.clone(),
        reg_minutes: held.reg_minutes,
        reg_games: held.reg_games,
        gp_mean: held.gp_mean,
        gp_shrink: held.gp_shrink,
        espn_weight: held.espn_weight,
        rookie_gp_mean: held.rookie_gp_mean,
        gp_beta: fit_games(&players, last, FIRST_GAMES).into_iter().map(digits).collect(),
        backtest,
        curve: written(&fit_curve(&players, last), digits),
    })
}

/// The file's own text: a space of indent, as the data platform keeps it, so a new fit reads as a diff
/// of its numbers.
pub fn text(fitted: &Fitted) -> Result<String, String> {
    let mut out = Vec::new();
    let style = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut writer = serde_json::Serializer::with_formatter(&mut out, style);
    fitted.serialize(&mut writer).map_err(|e| e.to_string())?;
    out.push(b'\n');
    String::from_utf8(out).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEMBY: i64 = 1641705;

    fn season(player_id: i64, season: i32, gp: u32, minutes: f64, a_minute: f64) -> HistoryRow {
        serde_json::from_value(serde_json::json!({
            "player_id": player_id, "season": season, "gp": gp, "minutes": minutes, "age": 24.0 + f64::from(season - 2019),
            "from_year": 2014, "totals": RATE_KEYS.iter().map(|key| (*key, a_minute * minutes)).collect::<HashMap<_, _>>(),
        }))
        .unwrap()
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn a_year_the_whole_league_moves_by_is_no_players_growth() {
        // everyone does a tenth more than the year before, and he twice that
        let mut rows = Vec::new();
        for player in 0..60 {
            rows.push(season(player, 2019, 82, 2400.0, 0.5));
            rows.push(season(player, 2020, 72, 2400.0, 0.55));
        }
        let league = fit_curve(&by_player(&rows).unwrap(), 2020);
        assert!(league["age25"].factors.iter().all(|factor| (factor - 1.0).abs() < 1e-4), "{league:?}");
        assert_eq!(league["age25"].n, 60.0);
        assert!(near(league["age25"].mpg, 2400.0 / 72.0 - 2400.0 / 82.0), "{league:?}");

        // his second year, a stage of its own that no age is averaged with
        rows.push(HistoryRow { from_year: Some(2019), ..season(WEMBY, 2019, 70, 2000.0, 0.5) });
        rows.push(HistoryRow { from_year: Some(2019), ..season(WEMBY, 2020, 70, 2000.0, 0.6) });
        let his = &fit_curve(&by_player(&rows).unwrap(), 2020)["exp1"];
        assert!(his.factors.iter().all(|factor| (1.08..1.10).contains(factor)), "{his:?}");
    }

    #[test]
    fn a_pair_of_seasons_counts_only_with_the_minutes_to_say_something() {
        let pair = |minutes| vec![season(WEMBY, 2019, 40, 1200.0, 0.5), season(WEMBY, 2020, 20, minutes, 0.5)];
        assert!(fit_curve(&by_player(&pair(299.0)).unwrap(), 2020).is_empty());
        assert_eq!(fit_curve(&by_player(&pair(300.0)).unwrap(), 2020).len(), 1);
        // and only when the later one is no later than the fit reads
        assert!(fit_curve(&by_player(&pair(300.0)).unwrap(), 2019).is_empty());
    }

    #[test]
    fn a_season_missed_whole_counts_as_none_of_its_games() {
        // every one of them plays the whole of 2020, or none of it and comes back after
        let league = |out: usize| {
            let mut rows = Vec::new();
            for player in 0..40 {
                rows.push(season(player as i64, 2019, 71, 2000.0, 0.5));
                if player >= out {
                    rows.push(season(player as i64, 2020, 72, 2000.0, 0.5));
                }
                rows.push(season(player as i64, 2021, 82, 2000.0, 0.5));
            }
            by_player(&rows).unwrap()
        };
        // the share of 2020 a player who was there in 2019 is given, on that season alone
        let given = |players: &Players| {
            let beta = fit_games(players, 2020, 2020);
            beta[0] + beta[1] + beta[4] + beta[6]
        };
        assert!((given(&league(0)) - 1.0).abs() < 1e-6);
        assert!((given(&league(10)) - 0.75).abs() < 1e-6);

        // one who never came back left the league, and says nothing of the games of those in it
        let mut left = league(0);
        left.get_mut(&3).unwrap().retain(|year, _| *year == 2019);
        assert!((given(&left) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn orders_are_alike_by_rank_and_a_tie_shares_its_places() {
        assert!(near(same_order(&[(1.0, 10.0), (2.0, 20.0), (3.0, 1000.0)]), 1.0));
        assert!(near(same_order(&[(3.0, 10.0), (2.0, 20.0), (1.0, 1000.0)]), -1.0));
        // ranks 0.5, 0.5, 2 against 0, 1, 2
        assert!(near(same_order(&[(1.0, 1.0), (1.0, 2.0), (5.0, 3.0)]), 1.5 / (1.5f64 * 2.0).sqrt()));
        assert_eq!(same_order(&[(1.0, 1.0), (1.0, 2.0)]), 0.0);
        assert_eq!(same_order(&[]), 0.0);
    }
}
