//! A morning built to order, for the data platform (step 6a of "Facts in Python, processing in
//! Rust"). Before the step the data platform builds each morning's projection with its own Python
//! model and the engine builds the same morning beside it. With its side of the step live it asks
//! here instead:
//!
//! - `morning`: every player's row for a day it names, as `nba.player_projections` stores it. The
//!   morning pipeline stores them under `cv_live`. The analyst stores a pair, the same read built
//!   with its notes and on the notes written by hand alone, so one call can answer with both.
//! - `tried`: one player as he stands and as a note would leave him, for the projections editor's
//!   preview. Nothing is stored.
//!
//! Both are built from what the tables hold when asked, and neither touches the state the service
//! answers its other calls from: the data platform stores what it gets, and a stored snapshot
//! reaches that state the way it always has (`service::check`). The reads are `load::load_inputs`,
//! the build is `snapshot::build`: what the engine's own state is made of.

use std::collections::HashSet;

use chrono::{Datelike, NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};

use crate::coefficients::Coefficients;
use crate::notes::{self, Note};
use crate::snapshot::{
    build_reading, build_rows, build_trying, compress, projection_version, Build, Inputs, Row, Run, StatLine,
    StoredLine,
};
use crate::{model::Projection, pyfloat};

/// The most minutes a note can give a player in a game, and the largest share of his usual offense:
/// the bounds the projections editor holds a note to.
const MAX_MINUTES: f64 = 48.0;
const MAX_USAGE: f64 = 2.0;

/// A request the engine can't build: the caller's mistake (400), not the database's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub String);

/// Whose notes a build reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Notes {
    /// The notes written by hand alone.
    Hand,
    /// The analyst's notes laid under the ones written by hand: a player whose note by hand is in
    /// force is read off that one alone.
    Analyst,
}

fn hand_alone() -> Vec<Notes> {
    vec![Notes::Hand]
}

/// `2026-27`: four digits, a dash, and the two digits of the year after. Answers with the year it
/// starts in.
fn check_season(season: &str) -> Result<i32, Refused> {
    let bytes = season.as_bytes();
    let digits = |part: &[u8]| part.iter().all(u8::is_ascii_digit);
    // digits and nothing else: a parse alone reads a sign too (`+026-27`)
    let start = if bytes.len() == 7 && digits(&bytes[..4]) && bytes[4] == b'-' && digits(&bytes[5..]) {
        season[..4].parse::<i32>().ok().filter(|start| season[5..] == format!("{:02}", (start + 1) % 100))
    } else {
        None
    };
    start.ok_or_else(|| Refused(format!("not a season: {season:?} (2026-27 is one)")))
}

/// The day is one of the season it is asked with: of the year it starts in or the year after. The
/// reads count days back and ahead from it, so a day no calendar holds is refused here rather than
/// met there.
fn check_day(season: &str, as_of: NaiveDate) -> Result<(), Refused> {
    let start = check_season(season)?;
    if (start..=start + 1).contains(&as_of.year()) {
        Ok(())
    } else {
        Err(Refused(format!("as_of, {as_of}, is not a day of {season}")))
    }
}

/// A morning to build.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MorningRequest {
    pub season: String,
    /// The day to price from: its games count as played once their lines are in the game log.
    pub as_of: NaiveDate,
    /// The builds to answer with, each at most once. Left out: the notes written by hand alone.
    #[serde(default = "hand_alone")]
    pub notes: Vec<Notes>,
}

impl MorningRequest {
    pub fn check(&self) -> Result<(), Refused> {
        check_day(&self.season, self.as_of)?;
        if self.notes.is_empty() {
            return Err(Refused("notes names no build: hand, analyst or both".into()));
        }
        let distinct: HashSet<Notes> = self.notes.iter().copied().collect();
        if distinct.len() != self.notes.len() {
            return Err(Refused("notes names a build twice".into()));
        }
        Ok(())
    }

    /// Whether the analyst's notes have to be read for it.
    pub fn reads_analyst(&self) -> bool {
        self.notes.contains(&Notes::Analyst)
    }
}

/// What the build read, whichever notes it was asked with.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Read {
    /// This season's box-score lines through the day, and the newest one's date.
    pub lines: usize,
    pub newest_line: Option<NaiveDate>,
    /// Players with a preseason projection, and the source it came from.
    pub projected: usize,
    pub prior: Option<String>,
    /// Players with a standing verdict that carries a chance, and the adopted status table the
    /// chances were read from (none: the hand-set ones).
    pub statuses: usize,
    pub status_table: Option<i64>,
    /// Teams with a game left from the day on.
    pub teams_ahead: usize,
}

/// One build of the morning.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Built {
    /// Every projected player's row, in the order the model holds its players.
    pub rows: Vec<Row>,
    /// The season notes read, how many of them are in force, and how many are the analyst's.
    pub notes: usize,
    pub notes_in_force: usize,
    pub analyst_notes: usize,
    /// Players with something known about an absence, the notes' games parts laid over the feed.
    pub known_absences: usize,
}

/// The builds asked for.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Builds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hand: Option<Built>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analyst: Option<Built>,
}

/// A morning, built.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MorningAnswer {
    pub season: String,
    pub as_of: NaiveDate,
    /// What every row's `raw.version` says: the coefficients, and the status table read.
    pub version: String,
    pub coefficients: String,
    pub read: Read,
    pub builds: Builds,
}

fn built(inputs: &Inputs, coeffs: &Coefficients, analyst: bool) -> Built {
    let build: Build = build_reading(inputs, coeffs, analyst);
    Built {
        rows: build_rows(inputs, &build, coeffs),
        notes: build.noted.notes.len(),
        notes_in_force: build.noted.standings.values().filter(|s| s.in_force()).count(),
        analyst_notes: build.analyst_notes,
        known_absences: build.noted.known.len(),
    }
}

/// The builds `kinds` names, from one read. `inputs` carries the analyst's notes when one of them
/// reads them (`MorningRequest::reads_analyst`).
pub fn morning(inputs: &Inputs, coeffs: &Coefficients, kinds: &[Notes]) -> MorningAnswer {
    let mut builds = Builds::default();
    for kind in kinds {
        match kind {
            Notes::Hand => builds.hand = Some(built(inputs, coeffs, false)),
            Notes::Analyst => builds.analyst = Some(built(inputs, coeffs, true)),
        }
    }
    MorningAnswer {
        season: inputs.season.clone(),
        as_of: inputs.as_of,
        version: projection_version(coeffs, inputs.status_table),
        coefficients: coeffs.version.clone(),
        read: Read {
            lines: inputs.lines.len(),
            newest_line: inputs.lines.iter().map(|l| l.game_date).max(),
            projected: inputs.priors.len(),
            prior: inputs.prior_source.clone(),
            statuses: inputs.statuses.len(),
            status_table: inputs.status_table,
            teams_ahead: inputs.ahead.values().filter(|days| !days.is_empty()).count(),
        },
        builds,
    }
}

// ---- a note tried on a player ---------------------------------------------------------------------

/// A season note as the projections editor would save it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriedNote {
    /// When it would be saved, Eastern wall-clock time.
    pub written: NaiveDateTime,
    pub review_date: NaiveDate,
    /// Minutes a game while its role part holds.
    #[serde(default)]
    pub minutes: Option<f64>,
    /// His share of the offense against his usual one while it holds.
    #[serde(default)]
    pub usage: Option<f64>,
    /// The season is written off.
    #[serde(default)]
    pub out_for_season: bool,
    /// The likely first game back: out until then.
    #[serde(default)]
    pub return_date: Option<NaiveDate>,
    /// The minutes and usage hold through this day...
    #[serde(default)]
    pub until_date: Option<NaiveDate>,
    /// ... or until this teammate plays again, whichever comes first.
    #[serde(default)]
    pub depends_on: Option<i64>,
}

impl TriedNote {
    fn check(&self) -> Result<(), Refused> {
        if self.minutes.is_some_and(|m| !(0.0..=MAX_MINUTES).contains(&m)) {
            return Err(Refused(format!("note.minutes is not between 0 and {MAX_MINUTES}")));
        }
        if self.usage.is_some_and(|u| !(u > 0.0 && u <= MAX_USAGE)) {
            return Err(Refused(format!("note.usage is not above 0 and at most {MAX_USAGE}")));
        }
        Ok(())
    }

    /// The note as the model reads it: the data platform's `tried_note`.
    fn of(&self, player_id: i64) -> Note {
        Note {
            id: 0,
            player_id,
            kind: "other".into(),
            written: self.written,
            review_date: self.review_date,
            minutes: self.minutes,
            usage: self.usage,
            games: self.out_for_season.then_some(0),
            return_date: self.return_date,
            until_date: self.until_date,
            depends_on: self.depends_on,
        }
    }
}

/// One player, and the note to try on him.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TryRequest {
    pub season: String,
    pub as_of: NaiveDate,
    /// Whether "as he stands" reads the analyst's notes under the ones written by hand, as the
    /// projection everybody is shown does once the analyst is live.
    #[serde(default)]
    pub analyst_notes: bool,
    pub player_id: i64,
    /// Left out: he is priced with no note at all.
    #[serde(default)]
    pub note: Option<TriedNote>,
}

impl TryRequest {
    pub fn check(&self) -> Result<(), Refused> {
        check_day(&self.season, self.as_of)?;
        self.note.as_ref().map_or(Ok(()), TriedNote::check)
    }
}

/// One side of a preview: the line in a game he plays, the games he is expected to play from the
/// day on (unrounded), and the runs of alike games the two are averaged over.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Side {
    pub line: StoredLine,
    pub games: f64,
    pub timeline: Vec<Run>,
}

impl Side {
    fn of(p: &Projection) -> Self {
        Side {
            line: StoredLine { stats: StatLine::rounded(&p.per_game, 2), min: pyfloat::round(p.minutes, 2) },
            games: p.games,
            timeline: compress(&p.games_ahead),
        }
    }
}

/// How a note stands on the morning, as the editor shows it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Standing {
    /// `in_force`, `review_due` or `ended`.
    pub state: &'static str,
    /// Its return date, or written-off season, still applies.
    pub games: bool,
    /// Its minutes and usage still apply.
    pub role: bool,
    /// Why a part, or all of it, no longer does.
    pub reasons: Vec<String>,
}

impl Standing {
    fn of(found: &notes::Standing) -> Self {
        let state = match found.state {
            notes::State::InForce => "in_force",
            notes::State::ReviewDue => "review_due",
            notes::State::Ended => "ended",
        };
        Standing { state, games: found.games, role: found.role, reasons: found.reasons.clone() }
    }
}

/// One player before and after a note.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TryAnswer {
    pub player_id: i64,
    pub as_of: NaiveDate,
    /// As he stands this morning. None: the model does not project him (no game this season and no
    /// preseason projection).
    pub before: Option<Side>,
    /// With the note in the request, or with none at all.
    pub after: Option<Side>,
    /// How the tried note stands this morning. None: no note was tried.
    pub standing: Option<Standing>,
}

/// `player_id` as he stands and as `note` would leave him (None: with no note at all). The note
/// takes the place of whichever one he has, by hand or the analyst's, as a saved one would; every
/// other player keeps his. `inputs` carries the analyst's notes when "as he stands" reads them.
pub fn tried(inputs: &Inputs, coeffs: &Coefficients, player_id: i64, note: Option<&TriedNote>) -> TryAnswer {
    let standing = build_reading(inputs, coeffs, true);
    let after = build_trying(inputs, coeffs, player_id, note.map(|n| n.of(player_id)));
    TryAnswer {
        player_id,
        as_of: inputs.as_of,
        before: standing.projections.get(&player_id).map(Side::of),
        after: after.projections.get(&player_id).map(Side::of),
        standing: note.and_then(|_| after.noted.standings.get(&player_id)).map(Standing::of),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn asked(body: serde_json::Value) -> Result<MorningRequest, String> {
        serde_json::from_value::<MorningRequest>(body).map_err(|e| e.to_string())
    }

    fn refused<T>(checked: Result<T, Refused>) -> String {
        checked.err().expect("refused").0
    }

    #[test]
    fn a_morning_is_asked_for_by_hand_unless_it_says() {
        let req = asked(json!({"season": "2026-27", "as_of": "2026-12-06"})).unwrap();
        assert_eq!(req.notes, vec![Notes::Hand]);
        assert!(req.check().is_ok() && !req.reads_analyst());

        let req = asked(json!({"season": "2026-27", "as_of": "2026-12-06", "notes": ["analyst", "hand"]})).unwrap();
        assert_eq!(req.notes, vec![Notes::Analyst, Notes::Hand]);
        assert!(req.check().is_ok() && req.reads_analyst());
    }

    #[test]
    fn a_morning_it_cannot_build_is_refused() {
        let ask = |season: &str, notes: serde_json::Value| {
            asked(json!({"season": season, "as_of": "2026-12-06", "notes": notes})).unwrap().check()
        };
        assert!(refused(ask("2026-27", json!([]))).contains("names no build"));
        assert!(refused(ask("2026-27", json!(["hand", "hand"]))).contains("twice"));
        // a season is a year and the two digits of the next: the turn of a century too
        assert!(asked(json!({"season": "2099-00", "as_of": "2099-12-06"})).unwrap().check().is_ok());
        // digits and nothing else: no sign, no space, no other script's digits
        let not_seasons = [
            "2026",
            "2026-28",
            "26-27",
            "2026-027",
            "二〇二六-27",
            "",
            "+026-27",
            "-026-27",
            " 026-27",
            "2026+27",
            "2026-+7",
        ];
        for season in not_seasons {
            assert!(refused(ask(season, json!(["hand"]))).contains("not a season"), "{season:?}");
        }
        // a key or a build it does not know is not read past
        assert!(asked(json!({"season": "2026-27", "as_of": "2026-12-06", "source": "cv_live"})).is_err());
        assert!(asked(json!({"season": "2026-27", "as_of": "2026-12-06", "notes": ["flat"]})).is_err());
        assert!(asked(json!({"season": "2026-27", "as_of": "Dec 6"})).is_err());
    }

    #[test]
    fn a_day_outside_the_season_it_names_is_refused() {
        let morning = |season: &str, as_of: NaiveDate| {
            MorningRequest { season: season.into(), as_of, notes: hand_alone() }.check()
        };
        let tried = |season: &str, as_of: NaiveDate| {
            TryRequest { season: season.into(), as_of, analyst_notes: false, player_id: 1, note: None }.check()
        };
        let day = |text: &str| text.parse::<NaiveDate>().unwrap();
        // the two years a season runs over, the summer after it included
        for inside in ["2026-01-01", "2026-12-06", "2027-06-20", "2027-12-31"] {
            assert!(morning("2026-27", day(inside)).is_ok() && tried("2026-27", day(inside)).is_ok(), "{inside}");
        }
        assert!(morning("2099-00", day("2100-02-01")).is_ok());
        // another season's day, and the first and last days there are: the reads count days from it
        for outside in [day("2025-12-31"), day("2028-01-01"), NaiveDate::MIN, NaiveDate::MAX] {
            assert!(refused(morning("2026-27", outside)).contains("is not a day of 2026-27"), "{outside}");
            assert!(refused(tried("2026-27", outside)).contains("is not a day of 2026-27"), "{outside}");
        }
        // the season is read first
        assert!(refused(morning("+026-27", day("2026-12-06"))).contains("not a season"));
        assert!(refused(tried("2026", NaiveDate::MAX)).contains("not a season"));
    }

    fn try_of(note: serde_json::Value) -> Result<TryRequest, String> {
        serde_json::from_value::<TryRequest>(
            json!({"season": "2026-27", "as_of": "2026-12-06", "player_id": 1, "note": note}),
        )
        .map_err(|e| e.to_string())
    }

    #[test]
    fn a_tried_note_reads_as_a_saved_one_would() {
        let req = try_of(json!({
            "written": "2026-12-06T09:30:00", "review_date": "2026-12-20", "minutes": 28.5, "usage": 1.1,
            "until_date": "2026-12-14", "depends_on": 2,
        }))
        .unwrap();
        assert!(req.check().is_ok() && !req.analyst_notes);
        let note = req.note.as_ref().unwrap().of(req.player_id);
        assert_eq!((note.id, note.player_id, note.kind.as_str()), (0, 1, "other"));
        assert_eq!((note.minutes, note.usage, note.games), (Some(28.5), Some(1.1), None));
        assert_eq!(note.until_date, Some("2026-12-14".parse().unwrap()));
        assert_eq!((note.depends_on, note.return_date), (Some(2), None));
        assert!(note.has_role_part() && !note.has_games_part());

        // a season written off is the note's games at zero, as the editor saves it
        let out =
            try_of(json!({"written": "2026-12-06T09:30:00", "review_date": "2026-12-20", "out_for_season": true}))
                .unwrap();
        assert!(out.note.as_ref().unwrap().of(1).out_for_season());

        // no note at all is a request too: he is priced with none
        let none = serde_json::from_value::<TryRequest>(
            json!({"season": "2026-27", "as_of": "2026-12-06", "player_id": 1, "analyst_notes": true}),
        )
        .unwrap();
        assert!(none.check().is_ok() && none.note.is_none() && none.analyst_notes);
    }

    #[test]
    fn a_tried_note_out_of_the_editor_s_bounds_is_refused() {
        let with = |part: serde_json::Value| {
            let mut note = json!({"written": "2026-12-06T09:30:00", "review_date": "2026-12-20"});
            note.as_object_mut().unwrap().extend(part.as_object().unwrap().clone());
            try_of(note).unwrap().check()
        };
        assert!(with(json!({"minutes": 0.0})).is_ok() && with(json!({"minutes": 48.0})).is_ok());
        assert!(with(json!({"usage": 2.0})).is_ok());
        assert!(refused(with(json!({"minutes": 48.5}))).contains("note.minutes"));
        assert!(refused(with(json!({"minutes": -1.0}))).contains("note.minutes"));
        assert!(refused(with(json!({"usage": 0.0}))).contains("note.usage"));
        assert!(refused(with(json!({"usage": 2.5}))).contains("note.usage"));
        // a part the model does not read (a games target, a per-stat rate) is not read past
        assert!(try_of(json!({"written": "2026-12-06T09:30:00", "review_date": "2026-12-20", "games": 40})).is_err());
        // and a note has to say when it was written
        assert!(try_of(json!({"review_date": "2026-12-20", "minutes": 20.0})).is_err());
    }
}
