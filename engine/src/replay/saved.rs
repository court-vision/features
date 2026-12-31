//! A morning's inputs as one document: everything `load::load_inputs` read, as it was read.
//!
//! The data platform stores it with the rows it was built into (`nba.morning_inputs`), because
//! most of it is overwritten as the season goes on: verdicts, profiles, the schedule, notes, and
//! for some days the box scores. Read back it is the same `Inputs` to the last bit, so the same
//! coefficients give the rows that were stored, and others what they would have been.
//!
//! The document is this crate's own, and nothing outside reads inside it. A list of tuples where
//! there are many of a kind, in a fixed order, so the same morning is always the same text. A
//! change to what a morning reads is a new optional field, or a new `format` with the old one
//! still read.

use std::collections::HashMap;
use std::hash::Hash;

use chrono::{NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};

use crate::coefficients::Coefficients;
use crate::contract::Game;
use crate::load::teams_now;
use crate::model::{Availability, BoxLine, Line, Prior, Status, Word};
use crate::notes::Note;
use crate::opponent::{Night, Opponent, Opponents};
use crate::snapshot::Inputs;

/// The one format there has been.
pub const FORMAT: u32 = 1;

/// player, team, game, date, minutes, and the line's twelve stats
type LineRow = (i64, String, String, NaiveDate, f64, Line);
/// player, minutes, games of a full season, and the line's twelve stats a game
type PriorRow = (i64, f64, Option<f64>, Line);
/// player, and whether the injury reports had him out of the last game, his team has filed for the next, and
/// they name him available for it
type WordRow = (i64, bool, bool, bool);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedAvailability {
    out_next: bool,
    return_date: Option<NaiveDate>,
    /// Left out where it is not so, and by a morning from before it: ESPN's day was taken at its word then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    listed: bool,
    out_for_season: bool,
    out_now: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedNote {
    id: i64,
    player_id: i64,
    kind: String,
    written: NaiveDateTime,
    review_date: NaiveDate,
    minutes: Option<f64>,
    usage: Option<f64>,
    games: Option<i64>,
    return_date: Option<NaiveDate>,
    until_date: Option<NaiveDate>,
    depends_on: Option<i64>,
}

/// `snapshot::Inputs`, to be stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    format: u32,
    season: String,
    as_of: NaiveDate,
    lines: Vec<LineRow>,
    finished: Vec<String>,
    ahead: Vec<(String, Vec<NaiveDate>)>,
    /// day, home, away: every game of the season. A morning saved before its nights were sized has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    games: Vec<Game>,
    /// What its nights were sized with, a coefficient the rows do not carry. `None`: they were not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opponent: Option<Opponent>,
    priors: Vec<PriorRow>,
    prior_source: Option<String>,
    /// In the order the profiles were read: the order players waiting for a first game are read in.
    teams: Vec<(i64, String)>,
    ages: Vec<(i64, f64)>,
    positions: Vec<(i64, String)>,
    known: Vec<(i64, SavedAvailability)>,
    notes: Vec<SavedNote>,
    analyst_notes: Option<Vec<SavedNote>>,
    last_played: Vec<(i64, NaiveDateTime)>,
    statuses: Vec<(i64, Status)>,
    status_table: Option<i64>,
    words: Vec<WordRow>,
}

fn sorted<K: Ord + Clone + Hash, V, S>(of: &HashMap<K, V>, save: impl Fn(&V) -> S) -> Vec<(K, S)> {
    let mut rows: Vec<(K, S)> = of.iter().map(|(k, v)| (k.clone(), save(v))).collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

fn save_note(n: &Note) -> SavedNote {
    SavedNote {
        id: n.id,
        player_id: n.player_id,
        kind: n.kind.clone(),
        written: n.written,
        review_date: n.review_date,
        minutes: n.minutes,
        usage: n.usage,
        games: n.games,
        return_date: n.return_date,
        until_date: n.until_date,
        depends_on: n.depends_on,
    }
}

fn read_note(n: SavedNote) -> Note {
    Note {
        id: n.id,
        player_id: n.player_id,
        kind: n.kind,
        written: n.written,
        review_date: n.review_date,
        minutes: n.minutes,
        usage: n.usage,
        games: n.games,
        return_date: n.return_date,
        until_date: n.until_date,
        depends_on: n.depends_on,
    }
}

impl Saved {
    /// A morning's inputs, with the coefficients whose rows are stored beside them.
    pub fn of(i: &Inputs, coeffs: &Coefficients) -> Saved {
        // the model reads its lines sorted by date, game and player whatever order they come in
        let mut lines: Vec<&BoxLine> = i.lines.iter().collect();
        lines.sort_by(|a, b| (a.game_date, &a.game_id, a.player_id).cmp(&(b.game_date, &b.game_id, b.player_id)));
        let mut finished: Vec<String> = i.finished.iter().cloned().collect();
        finished.sort();
        let mut notes: Vec<SavedNote> = i.notes.values().map(save_note).collect();
        notes.sort_by_key(|n| n.player_id);
        let mut games = i.games.clone();
        games.sort();
        Saved {
            format: FORMAT,
            season: i.season.clone(),
            as_of: i.as_of,
            lines: lines
                .into_iter()
                .map(|l| (l.player_id, l.team.clone(), l.game_id.clone(), l.game_date, l.minutes, l.stats))
                .collect(),
            finished,
            ahead: sorted(&i.ahead, Vec::clone),
            games,
            opponent: coeffs.opponent.clone(),
            priors: sorted(&i.priors, |p| (p.minutes, p.games, p.per_game))
                .into_iter()
                .map(|(pid, (minutes, games, per_game))| (pid, minutes, games, per_game))
                .collect(),
            prior_source: i.prior_source.clone(),
            teams: i.teams.iter().map(|(pid, team)| (*pid, team.clone())).collect(),
            ages: sorted(&i.ages, |age| *age),
            positions: sorted(&i.positions, String::clone),
            known: sorted(&i.known, |a| SavedAvailability {
                out_next: a.out_next,
                return_date: a.return_date,
                listed: a.listed,
                out_for_season: a.out_for_season,
                out_now: a.out_now,
            }),
            notes,
            analyst_notes: i.analyst_notes.as_ref().map(|theirs| theirs.iter().map(save_note).collect()),
            last_played: sorted(&i.last_played, |at| *at),
            statuses: sorted(&i.statuses, Status::clone),
            status_table: i.status_table,
            words: sorted(&i.words, |w| *w)
                .into_iter()
                .map(|(pid, w)| (pid, w.was_out, w.filed, w.available))
                .collect(),
        }
    }

    /// What `day` does to the line of each player whose team plays then, as every reader was told it on
    /// this morning. Empty when its nights were not sized.
    pub fn nights(self, day: NaiveDate) -> Result<HashMap<i64, Night>, String> {
        let Some(opponent) = self.opponent.clone() else { return Ok(HashMap::new()) };
        let read = self.inputs()?;
        Ok(Opponents::of(&opponent, &read.lines, &read.games).nights(teams_now(&read.lines, &read.teams), day))
    }

    /// The inputs it was made of. A format this build does not know is refused.
    pub fn inputs(self) -> Result<Inputs, String> {
        if self.format != FORMAT {
            return Err(format!("saved inputs of format {}, and this build reads {FORMAT}", self.format));
        }
        Ok(Inputs {
            season: self.season,
            as_of: self.as_of,
            lines: self
                .lines
                .into_iter()
                .map(|(player_id, team, game_id, game_date, minutes, stats)| BoxLine {
                    player_id,
                    team,
                    game_id,
                    game_date,
                    minutes,
                    stats,
                })
                .collect(),
            finished: self.finished.into_iter().collect(),
            ahead: self.ahead.into_iter().collect(),
            games: self.games,
            priors: self
                .priors
                .into_iter()
                .map(|(pid, minutes, games, per_game)| (pid, Prior { minutes, games, per_game }))
                .collect(),
            prior_source: self.prior_source,
            teams: self.teams.into_iter().collect(),
            ages: self.ages.into_iter().collect(),
            positions: self.positions.into_iter().collect(),
            known: self
                .known
                .into_iter()
                .map(|(pid, a)| {
                    let a = Availability {
                        out_next: a.out_next,
                        return_date: a.return_date,
                        listed: a.listed,
                        out_for_season: a.out_for_season,
                        out_now: a.out_now,
                    };
                    (pid, a)
                })
                .collect(),
            notes: self.notes.into_iter().map(|n| (n.player_id, read_note(n))).collect(),
            analyst_notes: self.analyst_notes.map(|theirs| theirs.into_iter().map(read_note).collect()),
            last_played: self.last_played.into_iter().collect(),
            statuses: self.statuses.into_iter().collect(),
            status_table: self.status_table,
            words: self
                .words
                .into_iter()
                .map(|(pid, was_out, filed, available)| (pid, Word { was_out, filed, available }))
                .collect(),
        })
    }
}
