//! Season notes: what the projection is told that a box score cannot say, by hand or from the
//! analyst: what each means on a morning, how they are laid over the availability feed, and the
//! analyst's under the ones written by hand. The data platform stores them and asks how they stand
//! (`morning::StandingRequest`).
//!
//! A note has two parts, each with its own end. The games part (a return date, or a season written
//! off) holds until he plays, and a return date also ends when it passes with him still out. The role
//! part (minutes, a share of the offense, or both) holds through its last date, or until the teammate it
//! depends on has played since it was written. All of it holds only until the note's review date.

use std::collections::HashMap;

use chrono::{NaiveDate, NaiveDateTime};

use crate::model::Availability;
use crate::pyfloat;

/// One live season note, as the model reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub id: i64,
    pub player_id: i64,
    pub kind: String,
    /// When it was saved, Eastern wall-clock time.
    pub written: NaiveDateTime,
    pub review_date: NaiveDate,
    /// A game, while the role part holds.
    pub minutes: Option<f64>,
    /// His share of the offense against his usual one.
    pub usage: Option<f64>,
    /// 0: the season is written off.
    pub games: Option<i64>,
    pub return_date: Option<NaiveDate>,
    pub until_date: Option<NaiveDate>,
    /// The teammate whose return ends the role part.
    pub depends_on: Option<i64>,
}

impl Note {
    pub fn out_for_season(&self) -> bool {
        self.games == Some(0)
    }

    pub fn has_games_part(&self) -> bool {
        self.return_date.is_some() || self.out_for_season()
    }

    pub fn has_role_part(&self) -> bool {
        self.minutes.is_some() || self.usage.is_some()
    }
}

/// Whether a note applies at all on a morning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    InForce,
    ReviewDue,
    Ended,
}

/// How a live note stands on a morning.
#[derive(Clone, Debug, PartialEq)]
pub struct Standing {
    pub state: State,
    /// Its return date or written-off season applies.
    pub games: bool,
    /// Its minutes and usage apply.
    pub role: bool,
    /// Why a part, or all of it, no longer does.
    pub reasons: Vec<String>,
}

impl Standing {
    pub fn in_force(&self) -> bool {
        self.state == State::InForce
    }
}

/// What of `note` still applies on the morning of `as_of`. `last_played` is each player's most
/// recent game before the morning, as the Eastern time it tipped.
pub fn standing(note: &Note, as_of: NaiveDate, last_played: &HashMap<i64, NaiveDateTime>) -> Standing {
    if as_of > note.review_date {
        return Standing {
            state: State::ReviewDue,
            games: false,
            role: false,
            reasons: vec![format!("due to be read again since {}", note.review_date)],
        };
    }
    let mut reasons = Vec::new();
    let mut games = note.has_games_part();
    let back = last_played.get(&note.player_id);
    if games && back.is_some_and(|b| *b > note.written) {
        games = false;
        reasons.push(format!("he played on {}", back.unwrap().date()));
    } else if games && !note.out_for_season() && note.return_date.is_some_and(|d| d < as_of) {
        games = false;
        reasons.push(format!("its return date, {}, passed with him still out", note.return_date.unwrap()));
    }

    let mut role = note.has_role_part();
    if role && note.until_date.is_some_and(|d| as_of > d) {
        role = false;
        reasons.push(format!("it ran through {}", note.until_date.unwrap()));
    }
    let teammate = note.depends_on.and_then(|d| last_played.get(&d));
    if role && teammate.is_some_and(|t| *t > note.written) {
        role = false;
        reasons.push(format!("the teammate it depended on played on {}", teammate.unwrap().date()));
    }
    let state = if games || role { State::InForce } else { State::Ended };
    Standing { state, games, role, reasons }
}

/// The role part of a note in force, as the model prices it.
#[derive(Clone, Debug, PartialEq)]
pub struct RoleNote {
    pub note_id: i64,
    pub kind: String,
    pub minutes: Option<f64>,
    pub usage: Option<f64>,
    pub until_date: Option<NaiveDate>,
    pub depends_on: Option<i64>,
}

pub fn role_note(note: &Note) -> RoleNote {
    RoleNote {
        note_id: note.id,
        kind: note.kind.clone(),
        minutes: note.minutes,
        usage: note.usage,
        until_date: note.until_date,
        depends_on: note.depends_on,
    }
}

/// How far the role part holds in each of his team's remaining games: 1.0 while it does, 0.0 once
/// it has ended. A note depending on a teammate holds in a game by the chance the teammate has
/// missed every game up to and including it.
pub fn holds(note: &RoleNote, days: &[NaiveDate], teammate_chances: Option<&[f64]>) -> Vec<f64> {
    let mut still_out = 1.0f64;
    days.iter()
        .enumerate()
        .map(|(i, day)| {
            if let Some(chances) = teammate_chances {
                if i < chances.len() {
                    still_out *= 1.0 - pyfloat::clamp(chances[i], 0.0, 1.0);
                }
            }
            let dated = if note.until_date.is_none_or(|u| *day <= u) { 1.0 } else { 0.0 };
            dated * if teammate_chances.is_some() { still_out } else { 1.0 }
        })
        .collect()
}

/// The availability feed with the games part of every note in force laid over it. A note's return
/// date is believed over the feed's, and it says he is out now; the feed still rules him out of his
/// team's next game on its own.
pub fn with_notes(
    known: &HashMap<i64, Availability>,
    notes: &HashMap<i64, Note>,
    standings: &HashMap<i64, Standing>,
) -> HashMap<i64, Availability> {
    let mut out = known.clone();
    for (pid, note) in notes {
        if !standings[pid].games {
            continue;
        }
        let out_next = out.get(pid).is_some_and(|have| have.out_next);
        out.insert(
            *pid,
            Availability {
                out_next,
                return_date: if note.out_for_season() { None } else { note.return_date },
                listed: false,
                out_for_season: note.out_for_season(),
                out_now: true,
            },
        );
    }
    out
}

/// What follows from the season's notes on a morning: how each stands, the availability with their
/// games parts laid over the feed, and the role part of those in force.
#[derive(Clone, Debug, Default)]
pub struct Noted {
    pub notes: HashMap<i64, Note>,
    pub standings: HashMap<i64, Standing>,
    pub known: HashMap<i64, Availability>,
    pub role_notes: HashMap<i64, RoleNote>,
}

pub fn noted_inputs(
    known: &HashMap<i64, Availability>,
    notes: HashMap<i64, Note>,
    as_of: NaiveDate,
    last_played: &HashMap<i64, NaiveDateTime>,
) -> Noted {
    let standings: HashMap<i64, Standing> =
        notes.iter().map(|(pid, note)| (*pid, standing(note, as_of, last_played))).collect();
    let known = with_notes(known, &notes, &standings);
    let role_notes =
        notes.iter().filter(|(pid, _)| standings[*pid].role).map(|(pid, note)| (*pid, role_note(note))).collect();
    Noted { notes, standings, known, role_notes }
}

/// The analyst's notes laid under the ones written by hand: a player whose note by hand is in force
/// is read off that one alone; where it has ended or is past review, the analyst's is read. Returns
/// the merged notes and how many of the analyst's are read.
pub fn with_analyst_notes(
    owners: &Noted,
    analyst: &[Note],
    known_before_notes: &HashMap<i64, Availability>,
    as_of: NaiveDate,
    last_played: &HashMap<i64, NaiveDateTime>,
) -> (Noted, usize) {
    let mut theirs: HashMap<i64, Note> = HashMap::new();
    for note in analyst {
        if owners.standings.get(&note.player_id).is_some_and(|s| s.in_force()) {
            continue;
        }
        theirs.insert(note.player_id, note.clone());
    }
    let count = theirs.len();
    let mut merged = owners.notes.clone();
    merged.extend(theirs);
    (noted_inputs(known_before_notes, merged, as_of, last_played), count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    const STAR: i64 = 1641705;
    const FILL_IN: i64 = 3;

    fn day(n: i64) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 16).unwrap() + Duration::days(n)
    }

    fn tip(n: i64) -> NaiveDateTime {
        day(n).and_hms_opt(19, 0, 0).unwrap()
    }

    /// Written on a Monday morning, due to be read again in two weeks, stating nothing yet.
    fn note(player_id: i64) -> Note {
        Note {
            id: 7,
            player_id,
            kind: "injury_current".into(),
            written: day(0).and_hms_opt(9, 0, 0).unwrap(),
            review_date: day(14),
            minutes: None,
            usage: None,
            games: None,
            return_date: None,
            until_date: None,
            depends_on: None,
        }
    }

    /// How it stands on day `n`, with the last game of whoever has one.
    fn on(note: &Note, n: i64, played: &[(i64, i64)]) -> Standing {
        standing(note, day(n), &played.iter().map(|(pid, n)| (*pid, tip(*n))).collect())
    }

    fn parts(s: &Standing) -> (State, bool, bool) {
        (s.state, s.games, s.role)
    }

    #[test]
    fn a_return_date_holds_until_he_plays() {
        let out = Note { return_date: Some(day(22)), ..note(STAR) };
        // the game the night before it was written is the one he was hurt in
        let found = on(&out, 1, &[(STAR, -1)]);
        assert_eq!((parts(&found), found.reasons.len()), ((State::InForce, true, false), 0));
        let back = on(&out, 4, &[(STAR, 3)]);
        assert_eq!(parts(&back), (State::Ended, false, false));
        assert_eq!(back.reasons, ["he played on 2026-11-19"]);
        // written the night he was hurt, that game does not spend it; written that morning, it does
        let late = Note { written: day(0).and_hms_opt(23, 30, 0).unwrap(), ..out.clone() };
        assert!(on(&late, 1, &[(STAR, 0)]).games && !on(&out, 1, &[(STAR, 0)]).games);
    }

    #[test]
    fn a_return_date_that_passes_with_him_still_out_is_no_longer_believed() {
        let out = Note { return_date: Some(day(5)), ..note(STAR) };
        assert!(on(&out, 5, &[]).games);
        let late = on(&out, 6, &[]);
        assert_eq!(parts(&late), (State::Ended, false, false));
        assert_eq!(late.reasons, ["its return date, 2026-11-21, passed with him still out"]);
        // a season written off has no date to pass
        assert!(on(&Note { games: Some(0), ..note(STAR) }, 13, &[]).games);
    }

    #[test]
    fn the_role_part_ends_at_its_date_or_when_the_teammate_plays() {
        let role = Note { minutes: Some(32.0), until_date: Some(day(10)), depends_on: Some(STAR), ..note(FILL_IN) };
        assert!(on(&role, 10, &[(STAR, -1)]).role);
        assert_eq!(on(&role, 11, &[]).reasons, ["it ran through 2026-11-26"]);
        let teammate = on(&role, 6, &[(STAR, 5)]);
        assert_eq!(parts(&teammate), (State::Ended, false, false));
        assert_eq!(teammate.reasons, ["the teammate it depended on played on 2026-11-21"]);
        // his own games do not end it: he is the one playing the role
        assert!(on(&role, 6, &[(FILL_IN, 5)]).role);
    }

    #[test]
    fn each_part_ends_on_its_own_and_all_of_it_at_the_review_date() {
        // back on a limit: his first game spends the return date, and the limit runs on
        let both = Note { return_date: Some(day(4)), minutes: Some(24.0), until_date: Some(day(13)), ..note(STAR) };
        let found = on(&both, 6, &[(STAR, 4)]);
        assert_eq!((parts(&found), found.reasons.len()), ((State::InForce, false, true), 1));

        let gone = Note { games: Some(0), minutes: Some(30.0), ..note(STAR) };
        assert!(on(&gone, 14, &[]).in_force());
        let due = on(&gone, 15, &[]);
        assert_eq!(parts(&due), (State::ReviewDue, false, false));
        assert_eq!(due.reasons, ["due to be read again since 2026-11-30"]);
        // a number of games that is not none is no part of it in season
        assert!(!Note { games: Some(40), ..note(STAR) }.has_games_part());
    }

    #[test]
    fn a_role_holds_through_its_date_and_by_the_chance_the_teammate_is_not_back() {
        let days: Vec<NaiveDate> = (0..6).map(|i| day(2 * i)).collect();
        let role = role_note(&Note { minutes: Some(30.0), ..note(FILL_IN) });
        let dated = RoleNote { until_date: Some(days[1]), ..role.clone() };
        assert_eq!(holds(&role, &days, None), [1.0; 6]);
        assert_eq!(holds(&dated, &days, None), [1.0, 1.0, 0.0, 0.0, 0.0, 0.0]);
        // out for three games for certain, then back four nights in five
        let found = holds(&role, &days, Some(&[0.0, 0.0, 0.0, 0.8, 0.8, 0.8]));
        let expected = [1.0, 1.0, 1.0, 0.2, 0.04, 0.008];
        assert!(found.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-12), "{found:?}");
        // whichever comes first
        assert_eq!(holds(&dated, &days, Some(&[0.0; 6])), [1.0, 1.0, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_notes_return_date_goes_over_the_feeds_and_an_ended_one_leaves_it() {
        let listed = Availability { out_next: true, return_date: Some(day(3)), listed: true, ..Default::default() };
        let feed = HashMap::from([(STAR, listed)]);
        let notes = HashMap::from([(STAR, Note { return_date: Some(day(9)), ..note(STAR) })]);
        let at = |n: i64| noted_inputs(&feed, notes.clone(), day(n), &HashMap::new()).known[&STAR].clone();
        let expected = Availability { out_next: true, return_date: Some(day(9)), out_now: true, ..Default::default() };
        assert_eq!(at(1), expected);
        assert_eq!(at(10), feed[&STAR]);
    }

    #[test]
    fn the_analysts_note_is_read_only_where_none_by_hand_is_in_force() {
        let by_hand = |n: i64| {
            let notes = HashMap::from([(STAR, Note { games: Some(0), ..note(STAR) })]);
            noted_inputs(&HashMap::new(), notes, day(n), &HashMap::new())
        };
        let theirs =
            [STAR, FILL_IN].map(|pid| Note { id: 90 + pid, minutes: Some(20.0), review_date: day(30), ..note(pid) });
        let read = |n: i64| with_analyst_notes(&by_hand(n), &theirs, &HashMap::new(), day(n), &HashMap::new());
        let (merged, count) = read(1);
        assert_eq!((merged.notes[&STAR].id, count, merged.role_notes.len()), (7, 1, 1));
        // past its review the one by hand gives way
        let (merged, count) = read(15);
        assert_eq!((merged.notes[&STAR].id, count, merged.role_notes.len()), (90 + STAR, 2, 2));
    }
}
