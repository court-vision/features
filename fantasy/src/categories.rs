//! A category matchup's totals, its record and the chance it is won ("Facts in Python, processing
//! in Rust", step 7b): the backend's `CategoryScoring.overlay` and `compare`
//! (`services/scoring/categories.py`) and the category half of `services/matchup_odds.py`, for the
//! what-if (`matchup`), which sums each counting player's games from the engine's lines.
//!
//! - `overlay`: a side's totals so far plus what is still to come. A counting category adds; a rate
//!   is made again from the makes and attempts so far plus those to come, when the read carries them
//!   (left as it stands otherwise, never guessed), to 4 decimals. With nothing to divide by it is 0
//!   where more is better, and there is no total where less is: a side that hasn't pitched has no ERA,
//!   not the best one.
//! - `compare`: who leads each category (a rate within 1e-6 is level, and so is a category one side has
//!   no total in), and the record.
//! - `chance`: each category is its own race. A counting total still to come spreads by so much per
//!   unit plus `PROJECTION_SD` of itself; a rate by what makes it stray, on the attempts still to come
//!   and diluted by those already taken (both are the sport's: `sport::spread`). Each race is won, lost
//!   or level (two whole-number totals can tie), and the week is won by winning more categories than are
//!   lost, a level week counting half. The races are counted as independent.
//! - A league may have a minimum (baseball's innings), and a side that ends short of it loses the categories
//!   it names (`Forfeits`): in the record when it is projected to, in the chance by how likely it is to.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::normal::phi;
use sport::Sport;

use crate::limits::Minimum;
use crate::valuation::Category;

/// A side's totals so far, as the matchup read holds them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SideTotals")]
pub struct Base {
    /// Each category's total so far (a rate as a fraction).
    pub totals: BTreeMap<String, f64>,
    /// The makes and attempts behind the rates, when the read carries them.
    #[serde(default)]
    pub raw: Option<BTreeMap<String, f64>>,
}

/// Categories won, lost and level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "CategoryRecord")]
pub struct Record {
    pub wins: i64,
    pub losses: i64,
    pub ties: i64,
}

const RATE_EPS: f64 = 1e-6;
const RATE_DECIMALS: usize = 4;

/// The totals at the matchup's end: `base` with `future` (stat key -> count still to come) laid over. A
/// rate whose makes and attempts so far `base` doesn't carry stands as it is.
pub fn overlay(categories: &[Category], base: &Base, future: &BTreeMap<String, f64>) -> BTreeMap<String, f64> {
    let mut totals = base.totals.clone();
    let get = |m: &BTreeMap<String, f64>, k: &str| m.get(k).copied().unwrap_or(0.0);
    // each make and attempt behind a rate is laid over once, however many rates share it
    let parts: BTreeSet<&str> =
        categories.iter().flat_map(Category::parts).flat_map(|p| [p.numerator, p.denominator]).collect();
    let raw: Option<BTreeMap<String, f64>> = base.raw.as_ref().map(|raw| {
        let mut raw = raw.clone();
        for k in parts {
            let v = get(&raw, k) + get(future, k);
            raw.insert(k.to_string(), v);
        }
        raw
    });
    let carried = |c: &Category| {
        let has = |k: &str| base.raw.as_ref().is_some_and(|raw| raw.contains_key(k));
        c.parts().all(|p| has(p.numerator) && has(p.denominator))
    };
    for c in categories {
        if !c.is_rate() {
            let v = get(&totals, &c.key) + get(future, &c.key);
            totals.insert(c.key.clone(), v);
        } else if let (Some(raw), true) = (&raw, carried(c)) {
            match c.rate_of(|k| get(raw, k)) {
                Some(rate) => totals.insert(c.key.clone(), crate::round(rate, RATE_DECIMALS)),
                None if c.higher_is_better => totals.insert(c.key.clone(), 0.0),
                None => totals.remove(&c.key),
            };
        }
    }
    totals
}

/// Who leads a category: 1 you, -1 the opponent, 0 level (or a side without a total).
pub fn leader(c: &Category, you: Option<f64>, opp: Option<f64>) -> i8 {
    let (Some(y), Some(o)) = (you, opp) else { return 0 };
    let diff = y - o;
    if (c.is_rate() && diff.abs() < RATE_EPS) || diff == 0.0 {
        0
    } else if (diff > 0.0) == c.higher_is_better {
        1
    } else {
        -1
    }
}

/// What a side that ends the matchup short of the league's minimum loses. None: no minimum.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Forfeits<'a> {
    pub categories: &'a [String],
    /// How likely each side is to end short: you, the opponent.
    pub chance: [f64; 2],
}

impl<'a> Forfeits<'a> {
    /// By how much of the minimum's stat is still to come for each side. One that has reached it can't lose
    /// what it has.
    pub fn of(sport: Sport, minimum: &'a Minimum, to_come: [f64; 2]) -> Forfeits<'a> {
        let short = |side: usize| {
            let missing = minimum.least - minimum.so_far[side];
            if missing <= 0.0 {
                return 0.0;
            }
            outcome(missing - to_come[side], count_variance(sport, &minimum.stat, to_come[side]), true, true).0
        };
        Forfeits { categories: &minimum.loses, chance: [short(0), short(1)] }
    }

    fn holds(&self, key: &str) -> bool {
        self.categories.iter().any(|k| k == key)
    }
}

/// Who leads a category that a side short of the minimum loses, as `leader` says it; None when neither is.
fn forfeited(short: [bool; 2]) -> Option<i8> {
    match short {
        [false, false] => None,
        [true, false] => Some(-1),
        [false, true] => Some(1),
        [true, true] => Some(0),
    }
}

/// The record of `you` against `opp` over the categories. A side more likely than not to end short of the
/// league's minimum has lost what that costs.
pub fn compare(
    categories: &[Category],
    you: &BTreeMap<String, f64>,
    opp: &BTreeMap<String, f64>,
    forfeits: Forfeits,
) -> Record {
    let lost = forfeited(forfeits.chance.map(|p| p > 0.5));
    let mut r = Record::default();
    for c in categories {
        let lost = lost.filter(|_| forfeits.holds(&c.key));
        match lost.unwrap_or_else(|| leader(c, you.get(&c.key).copied(), opp.get(&c.key).copied())) {
            1 => r.wins += 1,
            -1 => r.losses += 1,
            _ => r.ties += 1,
        }
    }
    r
}

// ------------------------------------------------------------------ the chance

/// The projection's own error on what's left, as a share of it.
const PROJECTION_SD: f64 = 0.10;

/// One category of a matchup: where both sides stand and where they are projected to end.
#[derive(Clone, Debug, PartialEq)]
pub struct Race {
    pub key: String,
    pub higher_is_better: bool,
    pub is_rate: bool,
    /// (yours, theirs) so far.
    pub now: (f64, f64),
    /// Projected at the matchup's end.
    pub fin: (f64, f64),
    /// A rate's attempts so far, when the read carries them.
    pub attempts: (Option<f64>, Option<f64>),
}

/// The races of a matchup, as the backend's `category_races` reads them: a category without a total
/// so far on both sides is no race. A rate nobody has any of yet stands where it is projected to end, and
/// one that a side is projected to end without (no innings, so no ERA) is no race: nobody leads it.
pub fn races(categories: &[Category], base: &[Base; 2], fin: [&BTreeMap<String, f64>; 2]) -> Vec<Race> {
    let mut out = Vec::new();
    for c in categories {
        let now = |side: usize| {
            let projected = fin[side].get(&c.key).filter(|_| c.is_rate());
            base[side].totals.get(&c.key).or(projected).copied()
        };
        let (Some(now_y), Some(now_o)) = (now(0), now(1)) else { continue };
        let ends = |side: usize| fin[side].get(&c.key).copied();
        let fin = match (ends(0), ends(1)) {
            (Some(yours), Some(theirs)) => (yours, theirs),
            _ if c.is_rate() => continue,
            (yours, theirs) => (yours.unwrap_or(0.0), theirs.unwrap_or(0.0)),
        };
        let attempts = |side: usize| match (&c.denominator, &base[side].raw) {
            (Some(d), Some(raw)) if c.is_rate() => raw.get(d).copied(),
            _ => None,
        };
        out.push(Race {
            key: c.key.clone(),
            higher_is_better: c.higher_is_better,
            is_rate: c.is_rate(),
            now: (now_y, now_o),
            fin,
            attempts: (attempts(0), attempts(1)),
        });
    }
    out
}

/// One race's end: (the chance it is won, the chance it ends level).
type Outcome = (f64, f64);

fn outcome(diff: f64, var: f64, higher_is_better: bool, whole: bool) -> Outcome {
    let diff = if higher_is_better { diff } else { -diff };
    if var <= 0.0 {
        return if diff > 0.0 {
            (1.0, 0.0)
        } else if diff < 0.0 {
            (0.0, 0.0)
        } else {
            (0.0, 1.0)
        };
    }
    let sd = var.sqrt();
    if !whole {
        return (phi(diff / sd), 0.0);
    }
    let win = phi((diff - 0.5) / sd);
    (win, (phi((diff + 0.5) / sd) - win).max(0.0))
}

/// How much of a side's week is still to come: the middle of its counting categories' shares still
/// to score; half when no counting category says.
fn share_left(races: &[Race], side: usize) -> f64 {
    let pick = |r: &Race| if side == 0 { (r.now.0, r.fin.0) } else { (r.now.1, r.fin.1) };
    let mut shares: Vec<f64> = races
        .iter()
        .filter(|r| !r.is_rate && pick(r).1 > 0.0)
        .map(|r| {
            let (now, fin) = pick(r);
            ((fin - now) / fin).clamp(0.0, 1.0)
        })
        .collect();
    if shares.is_empty() {
        return 0.5;
    }
    shares.sort_by(f64::total_cmp);
    let mid = shares.len() / 2;
    if shares.len() % 2 == 1 {
        shares[mid]
    } else {
        (shares[mid - 1] + shares[mid]) / 2.0
    }
}

/// How far a count still to come may stray from what it is projected at.
fn count_variance(sport: Sport, stat: &str, to_come: f64) -> f64 {
    sport.count_spread(stat) * to_come + (PROJECTION_SD * to_come).powi(2)
}

fn race_outcome(sport: Sport, r: &Race, left: (f64, f64)) -> Outcome {
    if !r.is_rate {
        let mut finals = [0.0; 2];
        let mut var = 0.0;
        for (side, (now, fin)) in [(r.now.0, r.fin.0), (r.now.1, r.fin.1)].into_iter().enumerate() {
            let fin = fin.max(now);
            finals[side] = fin;
            var += count_variance(sport, &r.key, fin - now);
        }
        return outcome(finals[0] - finals[1], var, r.higher_is_better, true);
    }
    let spread = sport.rate_spread(&r.key);
    let var = spread.variance(r.fin.0, left.0, r.attempts.0) + spread.variance(r.fin.1, left.1, r.attempts.1);
    let diff = r.fin.0 - r.fin.1;
    if var <= 0.0 && diff.abs() < RATE_EPS {
        return (0.0, 1.0); // settled within the rate tie band: level, as `compare` names it
    }
    outcome(diff, var, r.higher_is_better, false)
}

/// The chance of winning more categories than are lost, a level week counting half.
fn week_chance(outcomes: &[Outcome]) -> Option<f64> {
    if outcomes.is_empty() {
        return None;
    }
    let n = outcomes.len();
    let mut lead = vec![0.0; 2 * n + 1];
    lead[n] = 1.0;
    for &(win, tie) in outcomes {
        let loss = (1.0 - win - tie).max(0.0);
        let mut next = vec![0.0; 2 * n + 1];
        for (i, &q) in lead.iter().enumerate() {
            if q != 0.0 {
                next[i] += q * tie;
                next[i + 1] += q * win;
                next[i - 1] += q * loss;
            }
        }
        lead = next;
    }
    let won: f64 = lead[n + 1..].iter().sum();
    Some((won + lead[n] / 2.0).clamp(0.0, 1.0))
}

/// A category matchup's chance from its races (`matchup_odds.categories_chance`); None without one. Where a
/// side may end short of the league's minimum, it is the chance of each case (you, the opponent, both or
/// neither) times the chance of winning in it.
pub fn chance(sport: Sport, races: &[Race], forfeits: Forfeits) -> Option<f64> {
    let left = (share_left(races, 0), share_left(races, 1));
    let raced = |r: &Race| race_outcome(sport, r, left);
    let [yours, theirs] = forfeits.chance;
    if forfeits.categories.is_empty() || (yours == 0.0 && theirs == 0.0) {
        return week_chance(&races.iter().map(raced).collect::<Vec<_>>());
    }
    let mut won = 0.0;
    for (short, p) in [
        ([false, false], (1.0 - yours) * (1.0 - theirs)),
        ([true, false], yours * (1.0 - theirs)),
        ([false, true], (1.0 - yours) * theirs),
        ([true, true], yours * theirs),
    ] {
        if p <= 0.0 {
            continue;
        }
        let outcomes: Vec<Outcome> = match forfeited(short) {
            None => races.iter().map(raced).collect(),
            Some(leads) => {
                let lost = (f64::from(u8::from(leads == 1)), f64::from(u8::from(leads == 0)));
                let others = races.iter().filter(|r| !forfeits.holds(&r.key)).map(raced);
                others.chain(forfeits.categories.iter().map(|_| lost)).collect()
            }
        };
        won += p * week_chance(&outcomes)?;
    }
    Some(won)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::valuation::Ratio;

    fn cat(key: &str) -> Category {
        Category::count(key, key != "tov")
    }

    fn fg() -> Category {
        Category::rate("fg_pct", true, "fgm", "fga", 1.0)
    }

    fn map(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    #[test]
    fn overlay_adds_counts_and_makes_rates_again() {
        let cats = [cat("pts"), fg()];
        let base =
            Base { totals: map(&[("pts", 300.0), ("fg_pct", 0.5)]), raw: Some(map(&[("fgm", 100.0), ("fga", 200.0)])) };
        let out = overlay(&cats, &base, &map(&[("pts", 50.0), ("fgm", 20.0), ("fga", 30.0)]));
        assert_eq!(out["pts"], 350.0);
        assert_eq!(out["fg_pct"], 0.5217); // 120 of 230
                                           // without the makes and attempts so far, a rate stands as it is
        let bare = Base { raw: None, ..base };
        assert_eq!(overlay(&cats, &bare, &map(&[("fgm", 20.0), ("fga", 30.0)]))["fg_pct"], 0.5);
        // nor with only one of the two
        let half = Base { raw: Some(map(&[("fgm", 100.0)])), ..bare };
        assert_eq!(overlay(&cats, &half, &map(&[("fgm", 20.0), ("fga", 30.0)]))["fg_pct"], 0.5);
    }

    #[test]
    fn compare_counts_a_record_and_turnovers_against() {
        let cats = [cat("pts"), cat("tov"), fg(), cat("blk")];
        let you = map(&[("pts", 300.0), ("tov", 20.0), ("fg_pct", 0.5000001), ("blk", 10.0)]);
        let opp = map(&[("pts", 280.0), ("tov", 25.0), ("fg_pct", 0.5), ("blk", 12.0)]);
        assert_eq!(compare(&cats, &you, &opp, Forfeits::default()), Record { wins: 2, losses: 1, ties: 1 });
    }

    #[test]
    fn a_settled_week_and_a_coin_flip() {
        let cats = [cat("pts"), cat("reb"), cat("ast")];
        let base = [
            Base { totals: map(&[("pts", 500.0), ("reb", 200.0), ("ast", 120.0)]), raw: None },
            Base { totals: map(&[("pts", 300.0), ("reb", 120.0), ("ast", 60.0)]), raw: None },
        ];
        // the week is over and you lead everything
        let done =
            chance(Sport::Nba, &races(&cats, &base, [&base[0].totals, &base[1].totals]), Forfeits::default()).unwrap();
        assert_eq!(done, 1.0);
        // level now with the same still to come: a coin flip
        let even = [base[0].clone(), base[0].clone()];
        let fin = map(&[("pts", 700.0), ("reb", 280.0), ("ast", 170.0)]);
        let c = chance(Sport::Nba, &races(&cats, &even, [&fin, &fin]), Forfeits::default()).unwrap();
        assert!((c - 0.5).abs() < 1e-9, "{c}");
        assert_eq!(chance(Sport::Nba, &[], Forfeits::default()), None);
    }

    #[test]
    fn a_settled_rate_within_the_tie_band_is_level() {
        // the week is over: points level, shooting a hair apart, as `compare` calls it two ties
        let cats = [cat("pts"), fg()];
        let base = [
            Base { totals: map(&[("pts", 300.0), ("fg_pct", 0.5000001)]), raw: None },
            Base { totals: map(&[("pts", 300.0), ("fg_pct", 0.5)]), raw: None },
        ];
        let c =
            chance(Sport::Nba, &races(&cats, &base, [&base[0].totals, &base[1].totals]), Forfeits::default()).unwrap();
        assert!((c - 0.5).abs() < 1e-9, "{c}");
    }

    fn era() -> Category {
        Category::rate("era", false, "er", "outs", 27.0)
    }

    fn ops() -> Category {
        let slg = Ratio { numerator: "tb".into(), denominator: "ab".into(), per: 1.0 };
        Category { plus: Some(slg), ..Category::rate("ops", true, "on_base", "on_base_pa", 1.0) }
    }

    #[test]
    fn a_rate_is_counted_per_what_it_says_and_may_be_two_added_up() {
        let raw =
            map(&[("er", 40.0), ("outs", 233.0), ("on_base", 8.0), ("on_base_pa", 25.0), ("tb", 9.0), ("ab", 20.0)]);
        let base = Base { totals: map(&[("era", 4.6352), ("ops", 0.77)]), raw: Some(raw) };
        let stands = overlay(&[era(), ops()], &base, &BTreeMap::new());
        assert_eq!((stands["era"], stands["ops"]), (4.6352, 0.77));
        // two earned runs in six innings more, and a homer
        let more = map(&[("er", 2.0), ("outs", 18.0), ("on_base", 1.0), ("on_base_pa", 1.0), ("tb", 4.0), ("ab", 1.0)]);
        let out = overlay(&[era(), ops()], &base, &more);
        assert_eq!(out["era"], crate::round(27.0 * 42.0 / 251.0, 4));
        assert_eq!(out["ops"], crate::round(9.0 / 26.0 + 13.0 / 21.0, 4));
    }

    #[test]
    fn a_side_that_has_not_pitched_has_no_era_and_not_the_best_one() {
        let cats = [era(), Category::rate("avg", true, "h", "ab", 1.0)];
        let nothing = map(&[("er", 0.0), ("outs", 0.0), ("h", 0.0), ("ab", 0.0)]);
        let none = Base { totals: map(&[("avg", 0.0)]), raw: Some(nothing) };
        let theirs = overlay(&cats, &none, &BTreeMap::new());
        assert_eq!(theirs, map(&[("avg", 0.0)]));
        let ours = map(&[("era", 5.0), ("avg", 0.25)]);
        assert_eq!(compare(&cats, &ours, &theirs, Forfeits::default()), Record { wins: 1, losses: 0, ties: 1 });
        // on a Monday nobody has one yet, and it is a race all the same: by where it is projected to end
        let fin = [map(&[("era", 3.5), ("avg", 0.25)]), map(&[("era", 4.5), ("avg", 0.25)])];
        let on = races(&cats, &[none.clone(), none], [&fin[0], &fin[1]]);
        assert_eq!((on.len(), on[0].now), (2, (3.5, 4.5)));
    }

    #[test]
    fn a_side_that_will_not_pitch_is_no_race_whatever_its_read_calls_its_era() {
        // no outs so far and none to come, but a stored ERA of 0: not a perfect one
        let cats = [cat("k"), era()];
        let side = |era: f64, er: f64, outs: f64| Base {
            totals: map(&[("k", 5.0), ("era", era)]),
            raw: Some(map(&[("er", er), ("outs", outs)])),
        };
        let base = [side(0.0, 0.0, 0.0), side(4.5, 3.0, 18.0)];
        let fin = [0, 1].map(|i| overlay(&cats, &base[i], &BTreeMap::new()));
        let on = races(&cats, &base, [&fin[0], &fin[1]]);
        assert_eq!(on.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), ["k"]);
        assert_eq!(chance(Sport::Mlb, &on, Forfeits::default()), Some(0.5)); // level, as `compare` has it
        assert_eq!(compare(&cats, &fin[0], &fin[1], Forfeits::default()), Record { wins: 0, losses: 0, ties: 2 });
    }

    #[test]
    fn an_era_a_run_better_wins_about_three_weeks_in_four() {
        let race = Race {
            key: "era".into(),
            higher_is_better: false,
            is_rate: true,
            now: (3.5, 4.5),
            fin: (3.5, 4.5),
            attempts: (None, None),
        };
        let left = |share: f64| race_outcome(Sport::Mlb, &race, (share, share)).0;
        assert!((0.72..0.80).contains(&left(1.0)), "{}", left(1.0));
        assert!(left(0.2) > left(1.0));
    }

    #[test]
    fn a_side_short_of_the_innings_loses_what_they_cost_it() {
        let cats = [cat("r"), cat("k"), era()];
        let (ours, theirs) =
            (map(&[("r", 30.0), ("k", 40.0), ("era", 1.5)]), map(&[("r", 25.0), ("k", 50.0), ("era", 4.5)]));
        let base = [ours.clone(), theirs.clone()].map(|totals| Base { totals, raw: None });
        let minimum = |so_far: [f64; 2]| Minimum {
            stat: "outs".into(),
            least: 30.0,
            so_far,
            loses: vec!["k".into(), "era".into()],
        };
        let week = |so_far: [f64; 2], to_come: [f64; 2]| {
            let minimum = minimum(so_far);
            let forfeits = Forfeits::of(Sport::Mlb, &minimum, to_come);
            let on = races(&cats, &base, [&ours, &theirs]);
            let record = compare(&cats, &ours, &theirs, forfeits);
            ((record.wins, record.losses, record.ties), chance(Sport::Mlb, &on, forfeits).unwrap())
        };
        // the week is over. With the innings we lead two of three
        assert_eq!(week([30.0, 90.0], [0.0; 2]), ((2, 1, 0), 1.0));
        // an out short, and only the runs are left
        assert_eq!(week([29.0, 90.0], [0.0; 2]), ((1, 2, 0), 0.0));
        assert_eq!(week([30.0, 29.0], [0.0; 2]), ((3, 0, 0), 1.0));
        assert_eq!(week([29.0, 29.0], [0.0; 2]), ((1, 0, 2), 1.0));
        // reached already: what is still to come can only add to it
        assert_eq!(week([30.0, 90.0], [3.0, 0.0]), ((2, 1, 0), 1.0));
        // 24 outs so far and a start to come: likely enough, not sure
        let (record, chance) = week([24.0, 90.0], [16.0, 0.0]);
        assert!(record == (2, 1, 0) && (0.8..0.95).contains(&chance), "{chance}");
    }
}
