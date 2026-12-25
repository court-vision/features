//! Who a game is against: what that team gives up, stat by stat, and how lopsided the game looks.
//!
//! A player's row says what he does in a game like his others, and stays that way: the rest of a season
//! is against everybody. A night is one game against one team, so whoever prices a night from a row
//! sizes it with `Night`: the engine's own calls (`contract::State::priced_on`), the scorecard and the
//! replay. A stored row prices no night by itself; the morning's saved inputs say what its nights were
//! sized on (`replay::saved`).
//!
//! - *What a team gives up*: the total of each stat the teams it has played made against it, over what
//!   a team makes in a game of the league's, with `games` league games mixed in. The shots go as twos,
//!   threes and free throws, made and tried, and the points are what they come to.
//! - *Home*: a little more goes in and is grabbed, passed for and blocked there, on the same shots.
//! - *Lopsided*: the favorite's regulars sit once a game is won and its bench plays, by the square of
//!   the points it is expected to win by (`game_chance`), over what his team's games have looked like
//!   so far: those are the games his minutes come from. The side that is expected to lose shows too
//!   little of it to use. The live coefficients leave it out: beside the other two it reads the minutes
//!   closer and the line no better (`experiments/log.jsonl`).

use std::collections::HashMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::contract::{Game, Priced};
use crate::game_chance::{expected_margin, Side};
use crate::model::{BoxLine, Line, AST, BLK, FG3A, FG3M, FGA, FGM, FTA, FTM, MAX_MINUTES, PTS, REB};
use crate::pyfloat::clamp;

/// Where the minutes of a lopsided game come from and go to: above it a favorite's player loses some, below
/// it he gains some.
const LEVEL_MINUTES: f64 = 19.0;
/// Games as lopsided as the league's that a team's own so far are set against.
const LOPSIDED_GAMES: f64 = 3.0;

/// The coefficients: each left out or 0 changes nothing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opponent {
    /// Games like the league's mixed into what a team has given up (0: nobody's defense counts).
    #[serde(default)]
    pub games: f64,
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
        if !(self.games.is_finite() && self.games >= 0.0) {
            return Err(format!("coefficients: opponent games {} is below 0 or not a number", self.games));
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
        // as they are, a note's too: those can be more than the model ever gives
        if minutes <= 0.0 || self.lopsided == 0.0 {
            return minutes;
        }
        clamp(minutes - self.lopsided * (minutes - LEVEL_MINUTES) / 10.0, 0.0, MAX_MINUTES)
    }

    /// What he does in it, from what he would in a game like his others. The chance he plays is the same.
    pub fn priced(&self, usual: &Priced) -> Priced {
        let minutes = self.minutes(usual.minutes);
        let share = if usual.minutes > 0.0 { minutes / usual.minutes } else { 1.0 };
        Priced { chance: usual.chance, minutes, line: self.rates(&usual.line).map(|stat| stat * share) }
    }

    /// His line in it, a minute or a game, from the one in a game like his others.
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
#[derive(Clone, Debug, PartialEq)]
pub struct Opponents {
    coeffs: Opponent,
    /// Each team's place in the lists below.
    teams: HashMap<String, usize>,
    /// Each team's games: whom against, and whether at home.
    games: HashMap<(usize, NaiveDate), (usize, bool)>,
    /// What each team gives up over the league, its shots as `shots_of` has them. One that has not played
    /// gives up what the league does.
    gives: Vec<Line>,
    /// `None`: it has not played.
    strength: Vec<Option<Side>>,
    /// How lopsided each team's games so far look, from its side. `None`: it has not played.
    so_far: Vec<Option<f64>>,
}

/// How far a side expected to win by `margin` runs away with it. 0 for the other side.
fn lopsided(margin: f64) -> f64 {
    margin.max(0.0).powi(2) / 10.0
}

impl Opponents {
    /// `lines` are the season's so far, and `games` every one of it. The same whatever order they come in.
    pub fn of(coeffs: &Opponent, lines: &[BoxLine], games: &[Game]) -> Opponents {
        let mut games: Vec<&Game> = games.iter().collect();
        games.sort();
        let mut teams: HashMap<String, usize> = HashMap::new();
        for team in games.iter().flat_map(|(_, home, away)| [home, away]) {
            if !teams.contains_key(team) {
                teams.insert(team.clone(), teams.len());
            }
        }
        let fixtures: Vec<(NaiveDate, usize, usize)> =
            games.iter().map(|(day, home, away)| (*day, teams[home], teams[away])).collect();
        let mut made: HashMap<(NaiveDate, usize), Line> = HashMap::new();
        for l in lines {
            let Some(team) = teams.get(&l.team) else { continue };
            let total = made.entry((l.game_date, *team)).or_insert([0.0; 12]);
            total.iter_mut().zip(shots_of(&l.stats)).for_each(|(sum, stat)| *sum += stat);
        }
        // each game that has been played, from both sides
        let played: Vec<(NaiveDate, usize, &Line, &Line)> = fixtures
            .iter()
            .flat_map(|&(day, home, away)| [(day, home, away), (day, away, home)])
            .filter_map(|(day, team, other)| Some((day, team, made.get(&(day, team))?, made.get(&(day, other))?)))
            .collect();

        let mut league = [0.0; 12];
        let mut given = vec![(0.0, [0.0; 12]); teams.len()];
        let mut strength: Vec<Option<Side>> = vec![None; teams.len()];
        for (_, team, ours, theirs) in &played {
            let (games, total) = &mut given[*team];
            *games += 1.0;
            total.iter_mut().zip(*theirs).for_each(|(sum, stat)| *sum += stat);
            league.iter_mut().zip(*theirs).for_each(|(sum, stat)| *sum += stat);
            let season = &mut strength[*team].get_or_insert_with(Side::default).season;
            season.games += 1;
            season.margin += ours[PTS] - theirs[PTS];
        }
        let league = league.map(|sum| sum / played.len().max(1) as f64);
        let mixed = coeffs.games;
        let gives = given.iter().map(|(games, total)| {
            std::array::from_fn(|k| {
                if mixed > 0.0 && league[k] > 0.0 {
                    (total[k] + mixed * league[k]) / ((games + mixed) * league[k])
                } else {
                    1.0
                }
            })
        });

        let mut found = Opponents {
            coeffs: coeffs.clone(),
            games: fixtures
                .iter()
                .flat_map(|&(day, home, away)| [((home, day), (away, true)), ((away, day), (home, false))])
                .collect(),
            gives: gives.collect(),
            strength,
            so_far: Vec::new(),
            teams,
        };
        // his team's games so far as they look now, with a few of the league's
        let mut looks = vec![(0.0, 0.0); found.teams.len()];
        for (day, team, ..) in &played {
            let (games, sum) = &mut looks[*team];
            *games += 1.0;
            *sum += lopsided(found.margin(*team, *day).unwrap_or(0.0));
        }
        let usual = looks.iter().map(|(_, sum)| sum).sum::<f64>() / played.len().max(1) as f64;
        let mixed = |(games, sum): &(f64, f64)| (sum + LOPSIDED_GAMES * usual) / (games + LOPSIDED_GAMES);
        found.so_far = looks.iter().map(|look| (look.0 > 0.0).then(|| mixed(look))).collect();
        found
    }

    /// The points a team is expected to win its game of `day` by. `None`: it has none, or one of the two has not
    /// played yet.
    fn margin(&self, team: usize, day: NaiveDate) -> Option<f64> {
        let (other, home) = *self.games.get(&(team, day))?;
        let (ours, theirs) = (self.strength[team].as_ref()?, self.strength[other].as_ref()?);
        Some(if home { expected_margin(ours, theirs) } else { -expected_margin(theirs, ours) })
    }

    /// What the game `team` plays on `day` does to a line of one of its players. `None`: it has none.
    pub fn night(&self, team: &str, day: NaiveDate) -> Option<Night> {
        let team = *self.teams.get(team)?;
        let (other, home) = *self.games.get(&(team, day))?;
        let mut gives = self.gives[other];
        for k in [REB, AST, BLK, FGM, FG3M, FTM] {
            gives[k] *= 1.0 + self.coeffs.home * if home { 0.5 } else { -0.5 };
        }
        let over = match (self.margin(team, day), self.so_far[team]) {
            (Some(margin), Some(so_far)) => lopsided(margin) - so_far,
            _ => 0.0,
        };
        Some(Night { gives, lopsided: self.coeffs.lopsided * over })
    }

    /// The night of each of `players` (his team with him) whose team plays on `day`.
    pub fn nights<'a>(&self, players: impl IntoIterator<Item = (i64, &'a str)>, day: NaiveDate) -> HashMap<i64, Night> {
        players.into_iter().filter_map(|(pid, team)| Some((pid, self.night(team, day)?))).collect()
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
        let coeffs = Opponent { games: 2.0, ..Default::default() };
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
        let margin = |team: &str, n: i64| found.margin(found.teams[team], day(n)).unwrap();
        let expected = margin("SAS", 4);
        // 60 points in two games with fifteen level ones, away
        assert!(close(expected, 1.1 * 2.0 * 60.0 / 17.0 - 1.7) && close(margin("UTA", 4), -expected));
        // SAS was a favorite at home twice, by more: this one looks less lopsided than those do now
        assert!(margin("SAS", 0) > expected);
        let night = found.night("SAS", day(4)).unwrap();
        assert!(night.minutes(34.0) > 34.0 && night.minutes(8.0) < 8.0);

        // a team whose games have all been level ones, against UTA
        let games = [&games[..], &[game(6, "OKC", "UTA")]].concat();
        let found = Opponents::of(&coeffs, &lines, &games);
        let (favorite, other) = (found.night("OKC", day(6)).unwrap(), found.night("UTA", day(6)).unwrap());
        assert!(favorite.minutes(34.0) < 34.0 && favorite.minutes(8.0) > 8.0 && close(favorite.minutes(19.0), 19.0));
        assert_eq!(favorite.minutes(0.0), 0.0, "one who is not to play still is not");
        assert!(close(other.minutes(34.0), 34.0 + 0.5 * found.so_far[found.teams["UTA"]].unwrap() * 1.5));
        assert_eq!(favorite.rates(&USUAL), USUAL);
    }

    #[test]
    fn coefficients_that_make_no_sense_are_refused() {
        let ok = Opponent { games: 10.0, home: 0.02, lopsided: 0.08 };
        assert!(ok.check().is_ok() && Opponent::default().check().is_ok());
        for (bad, why) in [
            (Opponent { games: -1.0, ..ok.clone() }, "games"),
            (Opponent { games: f64::INFINITY, ..ok.clone() }, "games"),
            (Opponent { home: 1.0, ..ok.clone() }, "home"),
            (Opponent { lopsided: -0.1, ..ok.clone() }, "lopsided"),
            (Opponent { lopsided: f64::NAN, ..ok }, "lopsided"),
        ] {
            assert!(bad.check().unwrap_err().contains(why));
        }
    }

    #[test]
    fn a_priced_game_is_sized_whole() {
        let mut gives = [1.0; 12];
        (gives[BLK], gives[FTM]) = (1.2, 0.5);
        // a note can give more minutes than the model ever does
        let usual = Priced { chance: 0.7, minutes: 44.0, line: USUAL };
        let told = Night { gives, lopsided: 0.0 }.priced(&usual);
        assert_eq!((told.chance, told.minutes), (0.7, 44.0));
        assert_eq!((told.line[BLK], told.line[FTM], told.line[PTS]), (6.0, 6.0, 94.0));
        // fewer minutes take the line with them
        let fewer = Night { gives, lopsided: 1.0 }.priced(&Priced { minutes: 39.0, ..usual });
        assert_eq!((fewer.minutes, fewer.line[REB]), (37.0, 40.0 * 37.0 / 39.0));
        // one who is to play none has no line to size
        let none = Priced { chance: 0.0, minutes: 0.0, line: [0.0; 12] };
        assert_eq!(Night { gives, lopsided: 1.0 }.priced(&none), none);
    }

    #[test]
    fn the_live_model_sizes_a_night_for_who_it_is_against() {
        let live = crate::coefficients::bundled().unwrap().opponent.expect("the live model has an opponent");
        assert!(live.games > 0.0 && live.home > 0.0);
        assert_eq!(live.lopsided, 0.0, "it says nothing more of a line");
    }
}
