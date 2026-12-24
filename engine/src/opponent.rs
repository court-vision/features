//! Who a game is against: what that team gives up, stat by stat, and how lopsided the game looks.
//!
//! Something the replay can try and the model does not have: the live coefficients leave `Opponent`
//! out, and every reader of a stored row prices his games alike whoever they are against. It says
//! what a night does to a line that is already priced (`Night`), so the rows stay as they are and
//! adopting it is the readers' to do.
//!
//! - *What a team gives up*: the total of each stat the teams it has played made against it, over what
//!   a team makes in a game of the league's, with `games` league games mixed in. The shots go as twos,
//!   threes and free throws, made and tried, and the points are what they come to.
//! - *Home*: a little more goes in and is grabbed, passed for and blocked there, on the same shots.
//! - *Lopsided*: the favorite's regulars sit once a game is won and its bench plays, by the square of
//!   the points it is expected to win by (`game_chance`), over what his team's games have looked like
//!   so far: those are the games his minutes come from. The side that is expected to lose shows too
//!   little of it to use.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use serde::Deserialize;

use crate::contract::Game;
use crate::game_chance::{expected_margin, Record, Side};
use crate::model::{BoxLine, Line, AST, BLK, FG3A, FG3M, FGA, FGM, FTA, FTM, MAX_MINUTES, PTS, REB};
use crate::pyfloat::clamp;

/// Where the minutes of a lopsided game come from and go to: above it a favorite's player loses some, below
/// it he gains some.
const LEVEL_MINUTES: f64 = 19.0;
/// Games as lopsided as the league's that a team's own so far are set against.
const LOPSIDED_GAMES: f64 = 3.0;

/// The coefficients: each left out or 0 changes nothing.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opponent {
    /// Games like the league's mixed into what a team has given up (none: nobody's defense counts).
    #[serde(default)]
    pub games: Option<f64>,
    /// How much more goes in at home than away.
    #[serde(default)]
    pub home: f64,
    /// The minutes a favorite's player loses for each ten he plays above `LEVEL_MINUTES`, and one below it
    /// gains, for ten squared points of expected margin.
    #[serde(default)]
    pub lopsided: f64,
}

impl Opponent {
    pub(crate) fn check(&self) -> Result<(), String> {
        if self.games.is_some_and(|games| !(games.is_finite() && games > 0.0)) {
            return Err(format!("coefficients: opponent games {:?} is not above 0", self.games));
        }
        if !(self.home > -1.0 && self.home < 1.0) {
            return Err(format!("coefficients: opponent home {} is not a part of a line", self.home));
        }
        if !(self.lopsided.is_finite() && self.lopsided >= 0.0) {
            return Err(format!("coefficients: opponent lopsided {} is below 0 or not a number", self.lopsided));
        }
        Ok(())
    }
}

/// What a game does to a line of a player of one of its teams.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Night {
    /// Each stat a minute, over his usual. The shots are twos where the line has every shot (`rates`).
    gives: Line,
    /// Minutes lost for each ten above `LEVEL_MINUTES`.
    lopsided: f64,
}

impl Night {
    /// His minutes in it, when he would play `minutes` in a game like his others.
    pub fn minutes(&self, minutes: f64) -> f64 {
        if minutes <= 0.0 {
            return minutes;
        }
        clamp(minutes - self.lopsided * (minutes - LEVEL_MINUTES) / 10.0, 0.0, MAX_MINUTES)
    }

    /// His line a minute in it, from the one in a game like his others.
    pub fn rates(&self, usual: &Line) -> Line {
        let was = shots_of(usual);
        let mut now: Line = std::array::from_fn(|k| was[k] * self.gives[k]);
        for (made, tried) in [(FGM, FGA), (FG3M, FG3A), (FTM, FTA)] {
            now[made] = now[made].min(now[tried]);
        }
        let more = |k: usize| now[k] - was[k];
        let mut out = now;
        out[FGM] = usual[FGM] + more(FGM) + more(FG3M);
        out[FGA] = usual[FGA] + more(FGA) + more(FG3A);
        out[PTS] = usual[PTS] + 2.0 * more(FGM) + 3.0 * more(FG3M) + more(FTM);
        out
    }
}

/// A line with its twos where it had every shot from the field.
fn shots_of(line: &Line) -> Line {
    let mut out = *line;
    out[FGM] -= line[FG3M];
    out[FGA] -= line[FG3A];
    out
}

/// What each team has given up and how good each is, going into a morning, and the games they play.
#[derive(Clone, Debug)]
pub struct Opponents<'a> {
    coeffs: &'a Opponent,
    /// Each team's games: whom against, and whether at home.
    games: HashMap<(&'a str, NaiveDate), (&'a str, bool)>,
    /// What each team gives up over the league, its shots as `shots_of` has them.
    gives: HashMap<&'a str, Line>,
    strength: HashMap<&'a str, Side>,
    /// How lopsided each team's games so far look, from its side.
    so_far: HashMap<&'a str, f64>,
}

/// How far a side expected to win by `margin` runs away with it. 0 for the other side.
fn lopsided(margin: f64) -> f64 {
    margin.max(0.0).powi(2) / 10.0
}

impl<'a> Opponents<'a> {
    /// `lines` are the season's so far, and `games` every one of it.
    pub fn of(coeffs: &'a Opponent, lines: &'a [BoxLine], games: &'a [Game]) -> Opponents<'a> {
        let mut made: BTreeMap<(NaiveDate, &str), Line> = BTreeMap::new();
        for l in lines {
            let total = made.entry((l.game_date, l.team.as_str())).or_insert([0.0; 12]);
            total.iter_mut().zip(shots_of(&l.stats)).for_each(|(sum, stat)| *sum += stat);
        }
        let played: Vec<(NaiveDate, &str, &str, &Line)> = games
            .iter()
            .flat_map(|(day, home, away)| [(*day, home.as_str(), away.as_str()), (*day, away.as_str(), home.as_str())])
            .filter(|(day, team, _)| made.contains_key(&(*day, *team)))
            .filter_map(|(day, team, other)| Some((day, team, other, made.get(&(day, other))?)))
            .collect();

        let mut league = [0.0; 12];
        let mut given: BTreeMap<&str, (f64, Line)> = BTreeMap::new();
        let mut strength: HashMap<&str, Side> = HashMap::new();
        for (day, team, _, theirs) in &played {
            let (games, total) = given.entry(team).or_insert((0.0, [0.0; 12]));
            *games += 1.0;
            total.iter_mut().zip(*theirs).for_each(|(sum, stat)| *sum += stat);
            league.iter_mut().zip(*theirs).for_each(|(sum, stat)| *sum += stat);
            let record =
                strength.entry(team).or_insert(Side { season: Record { games: 0, margin: 0.0 }, last_season: None });
            record.season.games += 1;
            record.season.margin += made[&(*day, *team)][PTS] - theirs[PTS];
        }
        let league = league.map(|sum| sum / played.len().max(1) as f64);
        let gives = given.iter().map(|(team, (games, total))| {
            let over = |k: usize| match coeffs.games {
                Some(mixed) if league[k] > 0.0 => (total[k] + mixed * league[k]) / ((games + mixed) * league[k]),
                _ => 1.0,
            };
            (*team, std::array::from_fn(over))
        });

        let mut found = Opponents {
            coeffs,
            games: games
                .iter()
                .flat_map(|(day, home, away)| {
                    [((home.as_str(), *day), (away.as_str(), true)), ((away.as_str(), *day), (home.as_str(), false))]
                })
                .collect(),
            gives: gives.collect(),
            strength,
            so_far: HashMap::new(),
        };
        // his team's games so far as they look now, with a few of the league's
        let mut looks: BTreeMap<&str, (f64, f64)> = BTreeMap::new();
        for (day, team, ..) in &played {
            let (games, sum) = looks.entry(team).or_default();
            *games += 1.0;
            *sum += lopsided(found.margin(team, *day).unwrap_or(0.0));
        }
        let usual = looks.values().map(|(_, sum)| sum).sum::<f64>() / played.len().max(1) as f64;
        let mixed = |(games, sum): &(f64, f64)| (sum + LOPSIDED_GAMES * usual) / (games + LOPSIDED_GAMES);
        found.so_far = looks.iter().map(|(team, look)| (*team, mixed(look))).collect();
        found
    }

    /// The points `team` is expected to win its game of `day` by. `None`: it has none, or one of the two has not
    /// played yet.
    fn margin(&self, team: &str, day: NaiveDate) -> Option<f64> {
        let (other, home) = self.games.get(&(team, day))?;
        let (ours, theirs) = (self.strength.get(team)?, self.strength.get(other)?);
        Some(if *home { expected_margin(ours, theirs) } else { -expected_margin(theirs, ours) })
    }

    /// What the game `team` plays on `day` does to a line of one of its players. `None`: it has none.
    pub fn night(&self, team: &str, day: NaiveDate) -> Option<Night> {
        let (other, home) = self.games.get(&(team, day))?;
        let mut gives = self.gives.get(other).copied().unwrap_or([1.0; 12]);
        for k in [REB, AST, BLK, FGM, FG3M, FTM] {
            gives[k] *= 1.0 + self.coeffs.home * if *home { 0.5 } else { -0.5 };
        }
        let over = match (self.margin(team, day), self.so_far.get(team)) {
            (Some(margin), Some(so_far)) => lopsided(margin) - so_far,
            _ => 0.0,
        };
        Some(Night { gives, lopsided: self.coeffs.lopsided * over })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FG3A, TOV};

    fn day(n: i64) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 1).unwrap() + chrono::Duration::days(n)
    }

    /// pts, reb, ast, stl, blk, tov, fgm, fga, fg3m, fg3a, ftm, fta
    const USUAL: Line = [100.0, 40.0, 25.0, 8.0, 5.0, 14.0, 38.0, 88.0, 12.0, 36.0, 12.0, 16.0];

    /// A team's whole game as one player's line.
    fn made(team: &str, n: i64, stats: Line) -> BoxLine {
        BoxLine {
            player_id: 1,
            team: team.into(),
            game_id: format!("{team}{n}"),
            game_date: day(n),
            minutes: 240.0,
            stats,
        }
    }

    fn game(n: i64, home: &str, away: &str) -> Game {
        (day(n), home.into(), away.into())
    }

    /// Two nights: SAS blocks out UTA by 30 with twice the blocks, OKC and LAL draw. The third has SAS at UTA,
    /// and a team that has not played yet.
    fn season() -> (Vec<BoxLine>, Vec<Game>) {
        let mut big = USUAL;
        (big[PTS], big[BLK], big[FTM]) = (130.0, 10.0, 42.0);
        let mut lines = Vec::new();
        for n in [0, 2] {
            lines.extend([made("SAS", n, big), made("UTA", n, USUAL), made("OKC", n, USUAL), made("LAL", n, USUAL)]);
        }
        let nights = |n| [game(n, "SAS", "UTA"), game(n, "OKC", "LAL")];
        let games = [&nights(0)[..], &nights(2), &[game(4, "UTA", "SAS"), game(4, "OKC", "DEN")]].concat();
        (lines, games)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn a_stat_grows_by_what_the_opponent_gives_up_over_the_league() {
        let (lines, games) = season();
        let coeffs = Opponent { games: Some(2.0), ..Default::default() };
        let found = Opponents::of(&coeffs, &lines, &games);
        let rates = USUAL.map(|stat| stat / 240.0);
        // the league makes 6.25 blocks a game and UTA gives up 10, over two games with two of the league's
        let against_uta = found.night("SAS", day(4)).unwrap().rates(&rates);
        assert!(close(against_uta[BLK] / rates[BLK], (20.0 + 12.5) / 25.0));
        assert!(close(against_uta[AST], rates[AST]), "everyone gives up as many assists");
        // SAS has given up what it always faced, under the league's
        let against_sas = found.night("UTA", day(4)).unwrap().rates(&rates);
        assert!(close(against_sas[BLK] / rates[BLK], (10.0 + 12.5) / 25.0));
        assert_eq!(found.night("SAS", day(3)), None, "no game that day");
        assert_eq!(found.night("OKC", day(4)).unwrap().rates(&rates), rates, "nobody has played the other yet");
    }

    #[test]
    fn the_points_are_what_the_shots_come_to() {
        let mut gives = [1.0; 12];
        (gives[FG3M], gives[FG3A], gives[FTM], gives[TOV]) = (1.5, 1.1, 2.0, 0.5);
        let line = Night { gives, lopsided: 0.0 }.rates(&USUAL);
        // 26 twos as ever, 18 threes and the 16 free throws there were to make
        assert_eq!((line[FGM], line[FG3M], line[FTM], line[PTS]), (44.0, 18.0, 16.0, 122.0));
        assert!(close(line[FGA], 52.0 + 1.1 * 36.0) && close(line[FG3A], 1.1 * 36.0));
        assert_eq!((line[TOV], line[REB]), (7.0, 40.0));
    }

    #[test]
    fn home_is_worth_something_on_the_same_shots() {
        let (lines, games) = season();
        let coeffs = Opponent { home: 0.02, ..Default::default() };
        let found = Opponents::of(&coeffs, &lines, &games);
        let (home, away) = (found.night("UTA", day(4)).unwrap(), found.night("SAS", day(4)).unwrap());
        let (home, away) = (home.rates(&USUAL), away.rates(&USUAL));
        for k in [REB, AST, BLK, FG3M, FGM, FTM, PTS] {
            assert!(close(home[k] / USUAL[k], 1.01) && close(away[k] / USUAL[k], 0.99), "{k}");
        }
        for k in [FGA, FG3A, FTA, TOV] {
            assert_eq!((home[k], away[k]), (USUAL[k], USUAL[k]));
        }
    }

    #[test]
    fn a_favorites_regulars_lose_minutes_to_its_bench() {
        let (lines, games) = season();
        let coeffs = Opponent { lopsided: 0.5, ..Default::default() };
        let found = Opponents::of(&coeffs, &lines, &games);
        let expected = found.margin("SAS", day(4)).unwrap();
        // 60 points in two games with fifteen level ones, away
        assert!(
            close(expected, 1.1 * 2.0 * 60.0 / 17.0 - 1.7) && close(found.margin("UTA", day(4)).unwrap(), -expected)
        );
        // SAS was a favorite at home twice, by more: this one looks less lopsided than those do now
        let at_home = found.margin("SAS", day(0)).unwrap();
        assert!(at_home > expected);
        let night = found.night("SAS", day(4)).unwrap();
        assert!(night.minutes(34.0) > 34.0 && night.minutes(8.0) < 8.0);

        // a team whose games have all been level ones, against UTA
        let games = [&games[..], &[game(6, "OKC", "UTA")]].concat();
        let found = Opponents::of(&coeffs, &lines, &games);
        let (favorite, other) = (found.night("OKC", day(6)).unwrap(), found.night("UTA", day(6)).unwrap());
        assert!(favorite.minutes(34.0) < 34.0 && favorite.minutes(8.0) > 8.0 && close(favorite.minutes(19.0), 19.0));
        assert_eq!(favorite.minutes(0.0), 0.0, "one who is not to play still is not");
        assert!(close(other.minutes(34.0), 34.0 + 0.5 * found.so_far["UTA"] * 1.5));
        assert_eq!(favorite.rates(&USUAL), USUAL);
    }

    #[test]
    fn coefficients_that_make_no_sense_are_refused() {
        let ok = Opponent { games: Some(10.0), home: 0.02, lopsided: 0.08 };
        assert!(ok.check().is_ok() && Opponent::default().check().is_ok());
        for (bad, why) in [
            (Opponent { games: Some(0.0), ..ok.clone() }, "games"),
            (Opponent { home: 1.0, ..ok.clone() }, "home"),
            (Opponent { lopsided: -0.1, ..ok.clone() }, "lopsided"),
            (Opponent { lopsided: f64::NAN, ..ok }, "lopsided"),
        ] {
            assert!(bad.check().unwrap_err().contains(why));
        }
    }

    #[test]
    fn the_live_model_prices_every_game_alike() {
        // the readers of a stored row know nothing of an opponent: with one here they would miss it
        assert_eq!(crate::coefficients::bundled().unwrap().opponent, None);
    }
}
