//! The decisions a night's prices are asked for, made on them and held to what happened.
//!
//! A smaller miss is only worth something when it changes what somebody does. Two choices are
//! made of every replayed night, each out of players the facts alone name, so that two models are
//! asked the same question:
//!
//! - **who to pick up for the night**: of the players outside the best `TAKEN`, the `PICKS` with
//!   the most points expected (the chance he plays times his points if he does). What counts is
//!   the points they came to, nothing for one who did not play;
//! - **which of two to start**: of two players who both played, and whose season says little
//!   between them, the one with more points.

use std::collections::HashMap;

use serde::Serialize;

use crate::contract::weigh;
use crate::model::Line;
use crate::scorecard::{Average, Night, SEASONED};

/// The players no one can pick up: a league of twelve with a bench holds about these.
pub const TAKEN: usize = 150;
/// The pickups made of a night.
pub const PICKS: usize = 3;
/// The places by season average that a start-or-sit choice is made among, first and last.
pub const CHOICES: (usize, usize) = (51, 250);
/// The most places apart two players may be to be a close call.
pub const CLOSE: usize = 10;

/// What a night's prices picked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Decided {
    /// Pickups made, and the points they came to.
    pub picks: usize,
    pub picked: f64,
    /// Close calls, and how many it had right: half of one it could not tell apart.
    pub calls: usize,
    pub right: f64,
}

/// Every player's place by points a game so far, 1 the best, once he has `SEASONED` games.
pub fn places(averages: &HashMap<i64, Average>, weights: &Line) -> HashMap<i64, usize> {
    let mut order: Vec<(f64, i64)> = averages
        .iter()
        .filter(|(_, average)| average.games >= SEASONED)
        .map(|(player, average)| (weigh(&average.line.stats.to_line(), weights), *player))
        .collect();
    order.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    order.into_iter().enumerate().map(|(at, (_, player))| (player, at + 1)).collect()
}

/// A night's choices, from what was said of each player (`scorecard::score`).
pub fn decided(night: &[Night], places: &HashMap<i64, usize>) -> Decided {
    let mut out = Decided::default();
    let mut placed: Vec<(usize, &Night)> = night.iter().filter_map(|p| Some((*places.get(&p.player_id)?, p))).collect();
    placed.sort_by_key(|(place, _)| *place);

    let mut free: Vec<&Night> = placed.iter().filter(|(place, _)| *place > TAKEN).map(|(_, p)| *p).collect();
    free.sort_by(|a, b| (b.chance * b.points).total_cmp(&(a.chance * a.points)).then(a.player_id.cmp(&b.player_id)));
    if free.len() > PICKS {
        out.picks = PICKS;
        out.picked = free[..PICKS].iter().filter_map(|p| p.had_points).sum();
    }

    let (first, last) = CHOICES;
    let mut choices = placed
        .iter()
        .filter(|(place, _)| (first..=last).contains(place))
        .filter_map(|(place, p)| Some((*place, p.points, p.had_points?)))
        .peekable();
    while let Some((place, said, had)) = choices.next() {
        // each player is in one call at most: with the next one down who played
        let Some((_, other_said, other_had)) = choices.next_if(|(next, ..)| next - place <= CLOSE) else { continue };
        if had == other_had {
            continue;
        }
        out.calls += 1;
        out.right += match said.total_cmp(&other_said) {
            std::cmp::Ordering::Equal => 0.5,
            way => f64::from(u8::from(way == had.total_cmp(&other_had))),
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{StatLine, StoredLine};

    fn night(player_id: i64, chance: f64, points: f64, had_points: Option<f64>) -> Night {
        Night {
            player_id,
            chance,
            minutes: 20.0,
            points,
            had_minutes: had_points.map(|_| 20.0),
            had_points,
            line: Vec::new(),
            had: None,
            steps: None,
        }
    }

    #[test]
    fn a_place_takes_five_games() {
        let average = |games: i64, pts: f64| {
            let mut stats = [0.0; 12];
            stats[0] = pts;
            Average { games, line: StoredLine { min: 30.0, stats: StatLine::from_line(&stats) } }
        };
        let averages = HashMap::from([
            (1, average(5, 10.0)),
            (2, average(20, 30.0)),
            (3, average(4, 50.0)),
            (4, average(9, 10.0)),
        ]);
        let mut weights = [0.0; 12];
        weights[0] = 1.0;
        assert_eq!(places(&averages, &weights), HashMap::from([(2, 1), (1, 2), (4, 3)]));
    }

    #[test]
    fn the_night_is_picked_from_the_players_nobody_has() {
        let places = HashMap::from([(1, 150), (2, 151), (3, 200), (4, 300), (5, 301)]);
        // the best is taken; the next is unlikely to play; the last has no place yet
        let mut players = vec![
            night(1, 1.0, 40.0, Some(50.0)),
            night(2, 0.1, 30.0, Some(35.0)),
            night(3, 0.9, 20.0, None),
            night(4, 1.0, 15.0, Some(22.0)),
            night(5, 1.0, 14.0, Some(8.0)),
            night(6, 1.0, 60.0, Some(60.0)),
        ];
        let found = decided(&players, &places);
        assert_eq!((found.picks, found.picked), (3, 30.0), "one of them did not play");
        // with three to pick from there is nothing to decide
        players.remove(1);
        assert_eq!(decided(&players, &places).picks, 0);
    }

    #[test]
    fn a_close_call_is_between_neighbours_who_both_played() {
        let places =
            HashMap::from([(1, 50), (2, 51), (3, 55), (4, 58), (5, 60), (6, 90), (7, 101), (8, 103), (9, 104)]);
        let players = [
            night(1, 1.0, 30.0, Some(10.0)), // too good to sit
            night(2, 1.0, 25.0, Some(30.0)), // with 4, as 3 did not play: right
            night(3, 1.0, 24.0, None),
            night(4, 1.0, 20.0, Some(12.0)),
            night(5, 1.0, 21.0, Some(12.0)), // the next is thirty places down
            night(6, 1.0, 18.0, Some(12.0)), // and this one's is eleven
            night(7, 1.0, 17.0, Some(12.0)), // with 8: wrong
            night(8, 1.0, 16.0, Some(13.0)),
            night(9, 1.0, 16.0, Some(13.0)), // nobody left
        ];
        let found = decided(&players, &places);
        assert_eq!((found.calls, found.right), (2, 1.0));
        // the same points said of both is no answer, and the same points had no question
        let even = [night(7, 1.0, 16.0, Some(12.0)), night(8, 1.0, 16.0, Some(13.0))];
        assert_eq!((decided(&even, &places).calls, decided(&even, &places).right), (1, 0.5));
        let same = [night(7, 1.0, 17.0, Some(13.0)), night(8, 1.0, 16.0, Some(13.0))];
        assert_eq!(decided(&same, &places).calls, 0);
    }
}
