//! The numbers a fit may move: every one of the coefficients that was fitted, where it sits in the
//! file, and how far it could reasonably move before the seasons say anything.
//!
//! The list is made from the file (`numbers`), so a part the file leaves out has no numbers, and a
//! table's numbers are as many as its rows. What a table is read at (the minutes a share is fitted
//! for, the games missed that make a bucket) stays as it is: only what it says there moves.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::model::{Told, BUCKETS, HORIZON, MAX_POSITION_LIFT, PRE_DEBUT};

/// What a number is fitted on. Each is fitted alone, in this order: the minutes read the chances of
/// the players around him, and what he does per minute reads neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    /// Whether he plays.
    Chances,
    /// The minutes of the games he plays.
    Minutes,
    /// What he does in those minutes.
    Rates,
}

pub const PARTS: [Part; 3] = [Part::Chances, Part::Minutes, Part::Rates];

/// Team games from now at which a return curve is moved: its games between two of them move by some
/// of each.
const CURVE_AT: [usize; 5] = [1, 3, 10, 30, HORIZON];

/// How a number moves: a step of 1 is what it could reasonably be off by.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Scale {
    /// By a share of itself: a weight, a half-life.
    Ratio,
    /// By an amount: a slope, a share, a chance.
    Amount(f64),
}

/// A step of 1 multiplies a `Ratio` by e to this, about 1.65.
const RATIO_STEP: f64 = 0.5;

/// Where a number sits in the file.
#[derive(Clone, Debug, PartialEq)]
enum Place {
    At(String),
    /// A stretch of a bucket's return curve around one of `CURVE_AT`.
    Curve {
        bucket: usize,
        at: usize,
    },
}

/// Whom a number is read for, so nobody else is priced again to see what it does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Whom {
    All,
    /// The players on one return curve. (The first one's next game is also in what a second night is set
    /// against, for everyone: too little to price them all again.)
    Bucket(usize),
    /// Those of whom the reports say this, on that curve.
    Told(Told, usize),
}

/// One of the numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct Number {
    pub part: Part,
    pub whom: Whom,
    place: Place,
    scale: Scale,
    low: f64,
    high: f64,
}

impl Number {
    /// Its name, as the file nests it: `games.words.cleared.1`.
    pub fn name(&self) -> String {
        match &self.place {
            Place::At(pointer) => pointer[1..].replace('/', "."),
            Place::Curve { bucket, at } => format!("games.plays.{bucket}.{}", CURVE_AT[*at]),
        }
    }

    /// Whether moving it changes how the season so far is read, and not only what is made of it.
    pub fn rereads(&self) -> bool {
        self.place == Place::At("/minutes/position_lift".into())
    }

    pub fn value(&self, doc: &Value) -> f64 {
        let pointer = match &self.place {
            Place::At(pointer) => pointer.clone(),
            Place::Curve { bucket, at } => format!("/games/plays/{bucket}/{}", CURVE_AT[*at]),
        };
        doc.pointer(&pointer).and_then(Value::as_f64).unwrap_or(0.0)
    }

    /// The steps that take the number from `from`'s value to `to`'s.
    pub fn steps(&self, from: &Value, to: &Value) -> f64 {
        self.between(self.value(from), self.value(to))
    }

    /// How far it may go from where `doc` has it, in steps down and up.
    pub fn room(&self, doc: &Value) -> (f64, f64) {
        let at = self.value(doc);
        (self.between(at, self.low).min(0.0), self.between(at, self.high).max(0.0))
    }

    fn between(&self, from: f64, to: f64) -> f64 {
        match self.scale {
            Scale::Ratio if to == from => 0.0,
            Scale::Ratio => (to / from).ln() / RATIO_STEP,
            Scale::Amount(step) => (to - from) / step,
        }
    }

    /// `was` moved by `steps`, as far as its bounds let it.
    fn to(&self, was: f64, steps: f64) -> f64 {
        let moved = match self.scale {
            Scale::Ratio => was * (RATIO_STEP * steps).exp(),
            Scale::Amount(step) => was + step * steps,
        };
        moved.clamp(self.low, self.high)
    }

    /// `doc` with the number moved by `steps`.
    pub fn moved(&self, doc: &mut Value, steps: f64) {
        match &self.place {
            Place::At(pointer) => {
                if let Some(value) = doc.pointer_mut(pointer) {
                    *value = self.to(value.as_f64().unwrap_or(0.0), steps).into();
                }
            }
            Place::Curve { bucket, at } => {
                let Some(curve) = doc.pointer_mut(&format!("/games/plays/{bucket}")).and_then(Value::as_array_mut)
                else {
                    return;
                };
                for (game, value) in curve.iter_mut().enumerate().skip(1) {
                    let share = near(*at, game);
                    if share > 0.0 {
                        *value = self.to(value.as_f64().unwrap_or(0.0), steps * share).into();
                    }
                }
            }
        }
    }
}

/// `doc` with each of `numbers` where its `steps` take it from `live`, whatever `doc` had there. What the
/// points of a curve do to a game is added up before the bounds hold it, so a move that is taken back
/// leaves nothing behind.
pub fn place(doc: &mut Value, live: &Value, numbers: &[Number], steps: &[f64]) {
    let mut curves: BTreeMap<usize, Vec<(usize, f64, &Number)>> = BTreeMap::new();
    let set = |value: Option<&mut Value>, was: Option<&Value>, number: &Number, steps: f64| {
        if let (Some(value), Some(was)) = (value, was) {
            *value = if steps == 0.0 { was.clone() } else { number.to(was.as_f64().unwrap_or(0.0), steps).into() };
        }
    };
    for (number, &steps) in numbers.iter().zip(steps) {
        match &number.place {
            Place::At(pointer) => set(doc.pointer_mut(pointer), live.pointer(pointer), number, steps),
            Place::Curve { bucket, at } => curves.entry(*bucket).or_default().push((*at, steps, number)),
        }
    }
    for (bucket, points) in curves {
        let curve = format!("/games/plays/{bucket}");
        for game in 1..live.pointer(&curve).and_then(Value::as_array).map_or(0, Vec::len) {
            let pointer = format!("{curve}/{game}");
            let by = points.iter().map(|(at, steps, _)| steps * near(*at, game)).sum();
            set(doc.pointer_mut(&pointer), live.pointer(&pointer), points[0].2, by);
        }
    }
}

/// How much of a move at `CURVE_AT[at]` a game takes: all of it there, none at the points beside it,
/// evenly in between on a scale of doublings, as the curve bends.
fn near(at: usize, game: usize) -> f64 {
    let place = |game: usize| (game as f64).ln();
    let here = place(CURVE_AT[at]);
    let game = place(game);
    let beside = if game < here { at.checked_sub(1) } else { Some(at + 1).filter(|next| *next < CURVE_AT.len()) };
    match beside {
        // past the ends of the list the last point's move holds
        None => 1.0,
        Some(beside) => (1.0 - (game - here) / (place(CURVE_AT[beside]) - here)).max(0.0),
    }
}

/// Every number of `doc` a fit may move. A half-life or a weight of 0 is a part switched off, and no share
/// of it is a way out of that: it is left as it is.
pub fn numbers(doc: &Value) -> Vec<Number> {
    use Part::*;
    use Scale::*;
    let mut out = Vec::new();
    let mut add = |part, whom, place, scale, low, high| {
        let number = Number { part, whom, place, scale, low, high };
        if scale != Ratio || number.value(doc) > 0.0 {
            out.push(number);
        }
    };
    let at = |pointer: &str| Place::At(pointer.to_string());
    let has = |pointer: &str| doc.pointer(pointer).is_some_and(Value::is_number);
    let rows = |pointer: &str| doc.pointer(pointer).and_then(Value::as_array).map_or(0, Vec::len);

    for bucket in 0..BUCKETS {
        for i in 0..CURVE_AT.len() {
            add(Chances, Whom::Bucket(bucket), Place::Curve { bucket, at: i }, Amount(0.1), 0.0, 1.0);
        }
        add(Chances, Whom::Bucket(bucket), at(&format!("/games/played_once_back/{bucket}")), Amount(0.1), 0.05, 1.0);
    }
    for lean in ["lean_prior_share", "lean_attendance"] {
        add(Chances, Whom::All, at(&format!("/games/{lean}")), Amount(0.2), 0.0, 2.0);
    }
    // the last share is a regular's, 1 by what it is a share of
    for row in 0..rows("/games/role/shares").saturating_sub(1) {
        add(Chances, Whom::All, at(&format!("/games/role/shares/{row}")), Amount(0.1), 0.01, 1.0);
    }
    for (word, told) in
        [("available", Told::Available), ("cleared", Told::Cleared), ("carried", Told::Carried), ("quiet", Told::Quiet)]
    {
        for bucket in 0..PRE_DEBUT {
            let pointer = format!("/games/words/{word}/{bucket}");
            if has(&pointer) {
                add(Chances, Whom::Told(told, bucket), at(&pointer), Amount(0.1), 0.0, 1.0);
            }
        }
    }
    for row in 0..rows("/games/second_nights/shares") {
        add(Chances, Whom::All, at(&format!("/games/second_nights/shares/{row}")), Amount(0.1), 0.2, 1.5);
    }
    let (over_0, no_end) = (1e-3, 1e9);
    for (part, pointer, scale, low, high) in [
        (Chances, "/games/words/half_life", Ratio, 0.25, 50.0),
        (Chances, "/games/second_nights/age", Amount(0.05), -0.5, 0.5),
        (Chances, "/games/second_nights/out", Amount(0.05), -0.5, 0.5),
        (Chances, "/games/second_nights/own", Ratio, 1.0, 200.0),
        (Minutes, "/minutes/prior_games", Ratio, 0.1, 50.0),
        (Minutes, "/minutes/half_life", Ratio, 1.0, 200.0),
        (Minutes, "/minutes/situation_slope", Amount(0.03), 0.0, 0.5),
        (Minutes, "/minutes/own_slope_ridge", Ratio, 100.0, 1e6),
        (Minutes, "/minutes/position_lift", Amount(0.5), 0.0, MAX_POSITION_LIFT),
        (Minutes, "/minutes/near_slope", Amount(0.03), 0.0, 0.5),
        (Minutes, "/minutes/near_half_life", Ratio, 0.25, 100.0),
        (Minutes, "/minutes/near_prior_games", Ratio, 0.05, 50.0),
        (Minutes, "/minutes/near_prior_half_life", Ratio, 0.5, 200.0),
        (Minutes, "/minutes/near_memory", Ratio, 0.25, 50.0),
        (Minutes, "/minutes/near_memory_half_life", Ratio, 0.5, 200.0),
        (Minutes, "/minutes/near_memory_regular", Ratio, 25.0, 500.0),
        (Minutes, "/minutes/return/half_life", Ratio, 0.5, 100.0),
        (Minutes, "/minutes/return/fade", Amount(0.2), 0.0, 0.95),
        (Minutes, "/minutes/return/debut_fade", Amount(0.2), 0.0, 0.95),
        (Rates, "/usage_slope", Amount(0.002), 0.0, 0.05),
        (Rates, "/development/u22", Amount(0.03), -0.2, 0.5),
        (Rates, "/development/u24", Amount(0.03), -0.2, 0.5),
        (Rates, "/near_rates/development/u22", Amount(0.03), -0.2, 0.5),
        (Rates, "/near_rates/development/u24", Amount(0.03), -0.2, 0.5),
        (Rates, "/near_rates/level_minutes", Ratio, over_0, no_end),
        (Rates, "/near_rates/half_life_days", Ratio, 0.5, 200.0),
        (Rates, "/near_rates/form_games", Ratio, 1.0, 200.0),
        (Rates, "/near_rates/form_weight", Ratio, 0.1, 100.0),
    ] {
        if has(pointer) {
            add(part, Whom::All, at(pointer), scale, low, high);
        }
    }
    for short in ["one", "long", "debut"] {
        for row in 0..rows(&format!("/minutes/return/{short}")) {
            add(Minutes, Whom::All, at(&format!("/minutes/return/{short}/{row}")), Amount(0.1), 0.0, 0.95);
        }
    }
    for weight in doc.pointer("/prior_weights").and_then(Value::as_object).into_iter().flat_map(|w| w.keys()) {
        add(Rates, Whom::All, at(&format!("/prior_weights/{weight}")), Ratio, 1.0, 1e5);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coefficients::{bundled_doc, Coefficients};

    fn doc() -> Value {
        bundled_doc().unwrap()
    }

    fn number(name: &str) -> Number {
        numbers(&doc()).into_iter().find(|n| n.name() == name).unwrap_or_else(|| panic!("no {name}"))
    }

    #[test]
    fn every_number_moves_by_the_steps_asked_and_back() {
        let doc = doc();
        let all = numbers(&doc);
        assert!(all.len() > 100);
        for number in &all {
            let mut moved = doc.clone();
            // down, but for the few that are at their floor
            let by = if number.room(&doc).0 < -0.05 { -0.05 } else { 0.05 };
            number.moved(&mut moved, by);
            assert!((number.steps(&doc, &moved) - by).abs() < 1e-9, "{}", number.name());
            assert!(Coefficients::from_json(&moved).is_ok(), "{}", number.name());
            number.moved(&mut moved, -by);
            assert!(number.steps(&doc, &moved).abs() < 1e-9, "{}", number.name());
        }
    }

    #[test]
    fn a_number_stops_at_its_bounds() {
        let mut moved = doc();
        number("minutes.position_lift").moved(&mut moved, 1000.0);
        number("games.words.cleared.0").moved(&mut moved, 1000.0);
        number("minutes.return.fade").moved(&mut moved, -1000.0);
        let read = Coefficients::from_json(&moved).unwrap();
        assert_eq!(
            (read.position_lift, read.words.cleared[0], read.returning.fade),
            (MAX_POSITION_LIFT, Some(1.0), 0.0)
        );
    }

    #[test]
    fn a_curve_moves_around_one_point_and_not_past_the_next() {
        let (doc, mut moved) = (doc(), doc());
        number("games.plays.2.10").moved(&mut moved, -1.0);
        let at = |doc: &Value, game: usize| doc["games"]["plays"][2][game].as_f64().unwrap();
        let by = |game| at(&moved, game) - at(&doc, game);
        assert!((by(10) + 0.1).abs() < 1e-9);
        assert_eq!((by(3), by(30), by(60)), (0.0, 0.0, 0.0));
        assert!(by(10) < by(6) && by(6) < by(4) && by(10) < by(20) && by(20) < 0.0);
        // the shares of one game add up to 1: all the points moved alike move the whole curve
        for game in 1..=HORIZON {
            let all: f64 = (0..CURVE_AT.len()).map(|at| near(at, game)).sum();
            assert!((all - 1.0).abs() < 1e-9, "{game}");
        }
        assert_eq!(moved["games"]["plays"][3], doc["games"]["plays"][3]);
    }

    #[test]
    fn a_move_taken_back_leaves_nothing_behind() {
        let mut live = doc();
        for (game, value) in live["games"]["plays"][2].as_array_mut().unwrap().iter_mut().enumerate() {
            *value = if game == 1 { 0.8 } else { 0.99 }.into();
        }
        let numbers = [number("games.plays.2.1"), number("games.plays.2.3"), number("minutes.half_life")];
        let mut there = live.clone();
        place(&mut there, &live, &numbers, &[1.0, 0.0, 0.5]);
        // the second game was as high as it goes, and what the first point asked of it past that is not kept
        assert!((numbers[0].value(&there) - 0.9).abs() < 1e-9);
        assert_eq!(there["games"]["plays"][2][2], 1.0);
        assert!((numbers[2].steps(&live, &there) - 0.5).abs() < 1e-9);
        let mut back = there.clone();
        place(&mut back, &live, &numbers, &[0.0; 3]);
        assert_eq!(back, live);
        // two points that pull a game either way are added up before it is held
        place(&mut there, &live, &numbers, &[1.0, -1.0, 0.0]);
        let share = near(0, 2);
        let second = there["games"]["plays"][2][2].as_f64().unwrap();
        assert!((second - (0.99 + 0.1 * (share - near(1, 2)))).abs() < 1e-9, "{second}");
    }

    #[test]
    fn a_part_switched_off_stays_off() {
        let mut doc = doc();
        doc["games"]["words"]["half_life"] = 0.0.into();
        doc["minutes"]["near_memory_half_life"] = 0.into();
        let names: Vec<String> = numbers(&doc).iter().map(Number::name).collect();
        assert!(!names.contains(&"games.words.half_life".to_string()));
        assert!(!names.contains(&"minutes.near_memory_half_life".to_string()));
        assert!(names.contains(&"minutes.near_memory".to_string()));
        // a slope of 0 is one that may turn out not to be
        doc["usage_slope"] = 0.0.into();
        assert!(numbers(&doc).iter().any(|number| number.name() == "usage_slope"));
    }

    #[test]
    fn a_file_without_a_part_has_no_numbers_for_it() {
        let mut doc = doc();
        doc.as_object_mut().unwrap().remove("near_rates");
        doc["games"].as_object_mut().unwrap().remove("words");
        let names: Vec<String> = numbers(&doc).iter().map(Number::name).collect();
        assert!(!names.iter().any(|name| name.contains("near_rates") || name.contains("words")));
        assert!(names.contains(&"prior_weights.reb".to_string()));
    }
}
