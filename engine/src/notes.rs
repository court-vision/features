//! Season notes: what the projection is told that a box score cannot say, by hand or from the
//! analyst. A port of the data platform's `services/live_notes.py` (what a note means on a morning)
//! and of the pure half of `services/live_projection_inputs.py` (how notes are laid over the
//! availability feed, and the analyst's under the ones written by hand).
//!
//! A note has two parts, each with its own end. The games part (a return date, or a season written
//! off) holds until he plays, and a return date also ends when it passes with him still out. The role part (minutes, a share of the offense, or both) holds through
//! its last date, or until the teammate it depends on has played since it was written. All of it
//! holds only until the note's review date.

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
