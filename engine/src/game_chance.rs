//! An NBA game's win chance as it runs: the home side's chance to win from the score, the time left
//! and what was expected of it before the tip. The Scout game sheet reads it beside the margin chart,
//! one chance for every score snapshot the backend keeps.
//!
//! The model is Stern's (1994): the margin still to come is a random walk whose drift is what the
//! sides were expected to do and whose spread grows with the square root of the time left.
//!
//! - **Before the tip** the home side is expected to win by `HOME_EDGE + STRENGTH_WEIGHT x (its
//!   strength - the visitors')`, a team's strength being its average margin this season with
//!   `PRIOR_GAMES` games of last season's average at `LAST_SEASON_SHARE` of it mixed in, so a team three
//!   games in is still mostly what it was.
//! - **With a share `r` of regulation left** (seconds left / 2,880; an overtime's seconds left count the
//!   same way, as the last minutes of a game) the home side wins with chance
//!   `Phi((lead + PRIOR_WEIGHT x expected x r) / (SPREAD x sqrt(r)))`.
//!
//! Fitted 2026-12-16. The expected margin on the finals of 2025-26 and 2026-27 to date (1,612 games,
//! each rated on the games before it, last season's ratings carried in): residual spread 14.6 points.
//! `PRIOR_WEIGHT` and `SPREAD` on every in-play snapshot of 2026-27's 381 finished games to date
//! (56,702 distinct moments, each game weighted the same) by log loss: 0.462 against 0.465 with the
//! expected margin at face value. The spread is wider than the finals' because leads shrink: a home
//! side 10 up at the half with nothing expected won about three in four, not the four in five a
//! finals-sized spread would say. `PRIOR_WEIGHT` is the share that keeps the tip's chance where the
//! finals put it (`Phi(expected / 13.7)`; 12.75 fitted on the finals alone).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Points a home side is worth before anything else is known.
pub const HOME_EDGE: f64 = 1.7;
/// Points of expected margin a point of strength is worth.
pub const STRENGTH_WEIGHT: f64 = 1.1;
/// Games of last season mixed into a team's strength.
pub const PRIOR_GAMES: f64 = 15.0;
/// How much of last season's average margin a team carries into this one.
pub const LAST_SEASON_SHARE: f64 = 0.4;
/// The weight on the expected margin still to come.
pub const PRIOR_WEIGHT: f64 = 1.5;
/// The spread of a whole game's margin still to come, in points.
pub const SPREAD: f64 = 20.5;
/// The most a record may average a game, either way; a record past it is not a real one.
pub const MAX_GAME_MARGIN: f64 = 100.0;

/// Seconds in regulation, in a quarter and in an overtime.
const REGULATION: f64 = 2_880.0;
const QUARTER: f64 = 720.0;
const OVERTIME: f64 = 300.0;

/// Games played and the points scored minus allowed over them, summed.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema)]
#[schemars(rename = "GameRecord")]
pub struct Record {
    pub games: u32,
    pub margin: f64,
}

/// A side's record this season before the game, and last season's.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema)]
#[schemars(rename = "GameSide")]
pub struct Side {
    pub season: Record,
    #[serde(default)]
    pub last_season: Option<Record>,
}

/// One score snapshot: the period (1-4, then overtimes), the clock as the league's feed has it
/// (`PT05M12.00S`), the score, and the status (1 scheduled, 2 in play, 3 final).
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(rename = "ScoreMoment")]
pub struct Moment {
    pub period: Option<u32>,
    pub clock: Option<String>,
    pub home_score: u32,
    pub away_score: u32,
    pub status: u8,
}

/// One NBA game: both teams' records and the scores along the way.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct ChanceRequest {
    pub home: Side,
    pub away: Side,
    #[serde(default)]
    pub moments: Vec<Moment>,
}

/// The home side's chance of winning, before the tip and at each moment.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ChanceAnswer {
    /// The home side's expected margin before the tip.
    pub expected_margin: f64,
    /// The home side's chance before the tip.
    pub pregame: f64,
    /// The home side's chance at each moment, in the request's order; null where its clock can't be read.
    pub chances: Vec<Option<f64>>,
}

/// A team's strength: its average margin this season, pulled toward a share of last season's.
pub fn strength(side: &Side) -> f64 {
    let last = side.last_season.as_ref().filter(|r| r.games > 0).map(|r| r.margin / r.games as f64).unwrap_or(0.0);
    (side.season.margin + PRIOR_GAMES * LAST_SEASON_SHARE * last) / (side.season.games as f64 + PRIOR_GAMES)
}

/// The home side's expected margin before the tip.
pub fn expected_margin(home: &Side, away: &Side) -> f64 {
    HOME_EDGE + STRENGTH_WEIGHT * (strength(home) - strength(away))
}

/// Seconds left in the period on the league's clock (`PT05M12.00S`); None for anything else.
pub fn clock_seconds(clock: &str) -> Option<f64> {
    let rest = clock.strip_prefix("PT")?.strip_suffix('S')?;
    let (minutes, seconds) = rest.split_once('M')?;
    let minutes: u32 = minutes.parse().ok()?;
    let seconds: f64 = seconds.parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then_some(minutes as f64 * 60.0 + seconds)
}

/// The home side's chance to win with `lead` points and a share `left` of regulation to play.
pub fn chance(lead: f64, left: f64, expected: f64) -> f64 {
    if left <= 0.0 {
        if lead != 0.0 {
            return if lead > 0.0 { 1.0 } else { 0.0 };
        }
        // level at the buzzer: an overtime to come
        return chance(0.0, OVERTIME / REGULATION, expected);
    }
    let left = left.min(1.0);
    normal_cdf((lead + PRIOR_WEIGHT * expected * left) / (SPREAD * left.sqrt()))
}

/// The home side's chance at one moment; None when an in-play moment's clock can't be read.
pub fn chance_at(moment: &Moment, expected: f64) -> Option<f64> {
    let lead = moment.home_score as f64 - moment.away_score as f64;
    match moment.status {
        3 => Some(if lead > 0.0 {
            1.0
        } else if lead < 0.0 {
            0.0
        } else {
            0.5
        }),
        2 => {
            let period = moment.period.filter(|p| *p >= 1)?;
            let on_clock = clock_seconds(moment.clock.as_deref()?)?;
            let seconds = if period <= 4 {
                (4 - period) as f64 * QUARTER + on_clock.min(QUARTER)
            } else {
                on_clock.min(OVERTIME)
            };
            Some(chance(lead, seconds / REGULATION, expected))
        }
        _ => Some(chance(0.0, 1.0, expected)),
    }
}

/// Why a request can't be answered: a record whose margin no run of real games could add up to
/// (more than `MAX_GAME_MARGIN` a game, or any at all over no games). Scores can't go below zero (the
/// request's types refuse them), so every chance of a checked request is a number.
pub fn check(req: &ChanceRequest) -> Result<(), String> {
    let sides = [("home", &req.home), ("away", &req.away)];
    for (name, side) in sides {
        let records = [("season", Some(&side.season)), ("last_season", side.last_season.as_ref())];
        for (which, record) in records {
            let Some(r) = record else { continue };
            if !r.margin.is_finite() || r.margin.abs() > MAX_GAME_MARGIN * r.games as f64 {
                return Err(format!("{name}.{which}: a margin of {} over {} games", r.margin, r.games));
            }
        }
    }
    Ok(())
}

/// Every moment's chance, and the tip's.
pub fn answer(req: &ChanceRequest) -> ChanceAnswer {
    let expected = expected_margin(&req.home, &req.away);
    ChanceAnswer {
        expected_margin: round(expected, 2),
        pregame: round(chance(0.0, 1.0, expected), 3),
        chances: req.moments.iter().map(|m| chance_at(m, expected).map(|c| round(c, 3))).collect(),
    }
}

fn round(x: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (x * scale).round() / scale
}

/// The standard normal's distribution function, through the error function (Abramowitz and Stegun
/// 7.1.26, within 1.5e-7: chances are shown to whole percents).
pub fn normal_cdf(z: f64) -> f64 {
    let x = z / std::f64::consts::SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let poly =
        t * (0.254_829_592 + t * (-0.284_496_736 + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let erf = 1.0 - poly * (-x * x).exp();
    0.5 * (1.0 + if x >= 0.0 { erf } else { -erf })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side(games: u32, margin: f64) -> Side {
        Side { season: Record { games, margin }, last_season: None }
    }

    fn moment(period: u32, clock: &str, home: u32, away: u32) -> Moment {
        Moment { period: Some(period), clock: Some(clock.into()), home_score: home, away_score: away, status: 2 }
    }

    #[test]
    fn the_league_clock_reads_as_seconds() {
        assert_eq!(clock_seconds("PT05M12.00S"), Some(312.0));
        assert_eq!(clock_seconds("PT00M00.00S"), Some(0.0));
        assert_eq!(clock_seconds("PT00M04.30S"), Some(4.3));
        assert_eq!(clock_seconds("5:12"), None);
        assert_eq!(clock_seconds(""), None);
    }

    #[test]
    fn a_record_no_games_could_make_is_refused() {
        let req = |home: Side| ChanceRequest { home, away: side(10, -20.0), moments: vec![] };
        assert!(check(&req(side(10, 50.0))).is_ok());
        assert!(check(&req(side(0, 0.0))).is_ok());
        assert!(check(&req(side(0, 5.0))).is_err());
        assert!(check(&req(side(10, 1e308))).is_err());
        let last =
            Side { season: Record { games: 0, margin: 0.0 }, last_season: Some(Record { games: 82, margin: -1e9 }) };
        assert!(check(&req(last)).is_err());
    }

    #[test]
    fn the_widest_scores_give_a_number() {
        let last = Moment { status: 3, ..moment(4, "PT00M00.00S", u32::MAX, 0) };
        assert_eq!(chance_at(&last, 0.0), Some(1.0));
        let c = chance_at(&moment(2, "PT06M00.00S", 0, u32::MAX), 5.0).unwrap();
        assert!(c.is_finite() && c < 1e-6, "{c}");
    }

    #[test]
    fn a_team_early_on_is_mostly_last_season() {
        let carried =
            Side { season: Record { games: 0, margin: 0.0 }, last_season: Some(Record { games: 82, margin: 820.0 }) };
        assert!((strength(&carried) - 4.0).abs() < 1e-9);
        // 30 games at +10 a game, last season even: 300 / 45
        assert!((strength(&side(30, 300.0)) - 300.0 / 45.0).abs() < 1e-9);
    }

    #[test]
    fn evenly_matched_the_home_side_is_a_little_ahead() {
        let a = expected_margin(&side(20, 0.0), &side(20, 0.0));
        assert!((a - HOME_EDGE).abs() < 1e-9);
        let tip = chance(0.0, 1.0, a);
        assert!(tip > 0.5 && tip < 0.6, "{tip}");
    }

    #[test]
    fn the_tip_is_the_pregame_chance() {
        let expected = 6.0;
        let at_tip = chance_at(&moment(1, "PT12M00.00S", 0, 0), expected).unwrap();
        assert!((at_tip - chance(0.0, 1.0, expected)).abs() < 1e-12);
        let scheduled = Moment { period: None, clock: None, home_score: 0, away_score: 0, status: 1 };
        assert_eq!(chance_at(&scheduled, expected), Some(at_tip));
    }

    #[test]
    fn a_lead_counts_for_more_as_the_clock_runs() {
        let half = chance_at(&moment(2, "PT00M00.00S", 60, 50), 0.0).unwrap();
        let late = chance_at(&moment(4, "PT02M00.00S", 100, 90), 0.0).unwrap();
        assert!(half > 0.7 && half < 0.8, "{half}");
        assert!(late > 0.99, "{late}");
        // the same lead for the visitors mirrors it
        let away = chance_at(&moment(2, "PT00M00.00S", 50, 60), 0.0).unwrap();
        assert!((half + away - 1.0).abs() < 1e-9);
    }

    #[test]
    fn the_buzzer_settles_it_unless_level() {
        assert_eq!(chance_at(&moment(4, "PT00M00.00S", 101, 100), 3.0), Some(1.0));
        assert_eq!(chance_at(&moment(4, "PT00M00.00S", 100, 101), -3.0), Some(0.0));
        let level = chance_at(&moment(4, "PT00M00.00S", 100, 100), 0.0).unwrap();
        assert!((level - 0.5).abs() < 1e-9);
        let favoured = chance_at(&moment(4, "PT00M00.00S", 100, 100), 8.0).unwrap();
        assert!(favoured > 0.5 && favoured < 0.6, "{favoured}");
    }

    #[test]
    fn overtime_counts_its_own_clock() {
        let ot = chance_at(&moment(5, "PT02M30.00S", 110, 108), 0.0).unwrap();
        let q4 = chance_at(&moment(4, "PT02M30.00S", 110, 108), 0.0).unwrap();
        assert!((ot - q4).abs() < 1e-12);
    }

    #[test]
    fn a_final_is_won_or_lost() {
        let final_ = |h, a| Moment { period: Some(4), clock: None, home_score: h, away_score: a, status: 3 };
        assert_eq!(chance_at(&final_(99, 98), -10.0), Some(1.0));
        assert_eq!(chance_at(&final_(98, 99), 10.0), Some(0.0));
    }

    #[test]
    fn a_clock_that_cannot_be_read_has_no_chance() {
        let unread = Moment { period: Some(3), clock: None, home_score: 70, away_score: 60, status: 2 };
        assert_eq!(chance_at(&unread, 0.0), None);
        let no_period =
            Moment { period: None, clock: Some("PT05M00.00S".into()), home_score: 70, away_score: 60, status: 2 };
        assert_eq!(chance_at(&no_period, 0.0), None);
    }

    #[test]
    fn the_answer_keeps_the_moments_order() {
        let req = ChanceRequest {
            home: side(10, 50.0),
            away: side(10, -50.0),
            moments: vec![
                moment(1, "PT12M00.00S", 0, 0),
                moment(3, "PT06M00.00S", 60, 75),
                moment(4, "PT00M30.00S", 98, 100),
            ],
        };
        let a = answer(&req);
        assert_eq!(a.chances.len(), 3);
        assert_eq!(a.chances[0], Some(a.pregame));
        assert!(a.pregame > 0.6, "{}", a.pregame);
        assert!(a.chances[1].unwrap() < 0.5);
        assert!(a.chances[2].unwrap() < 0.2);
    }

    #[test]
    fn the_normal_is_close_enough() {
        assert!((normal_cdf(0.0) - 0.5).abs() < 1e-9);
        assert!((normal_cdf(1.96) - 0.975).abs() < 1e-4);
        assert!((normal_cdf(-1.0) - 0.158_655).abs() < 1e-5);
    }
}
