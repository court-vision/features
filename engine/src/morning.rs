//! A morning built to order, for the data platform, which has no model of its own:
//!
//! - `morning`: every player's row for a day it names, as `nba.player_projections` stores it. The
//!   morning pipeline stores them under `cv_live`. The analyst stores a pair, the same read built
//!   with its notes and on the notes written by hand alone, so one call can answer with both.
//! - `tried`: one player as he stands and as a note would leave him, for the projections editor's
//!   preview. Nothing is stored.
//! - `stands`: which parts of a note still hold on a morning, for the editor's page and the analyst.
//!
//! A morning can also answer with the season as the model reads it (`Reading`: what each player usually
//! plays, how many of his team's games he has missed in a row, each team's regulars, the games it has
//! left), which the data platform's analyst shows a read.
//!
//! Both are built from what the tables hold when asked, and neither touches the state the service
//! answers its other calls from: the data platform stores what it gets, and a stored snapshot
//! reaches that state the way it always has (`service::check`). The reads are `load::load_inputs`,
//! the build is `snapshot::build`: what the engine's own state is made of.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{Datelike, NaiveDate, NaiveDateTime};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::coefficients::Coefficients;
use crate::notes::{self, Note};
use crate::replay::saved::Saved;
use crate::snapshot::{
    build_reading, build_rows, build_trying, compress, projection_version, Build, Inputs, Row, Run, StatLine,
    StoredLine,
};
use crate::{
    model::{Morning, Projection},
    pyfloat,
};

/// The most minutes a note can give a player in a game, and the largest share of his usual offense:
/// the bounds the projections editor holds a note to.
const MAX_MINUTES: f64 = 48.0;
const MAX_USAGE: f64 = 2.0;

/// A request the engine can't build: the caller's mistake (400), not the database's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub String);

/// Whose notes a build reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "NotesRead")]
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
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MorningRequest {
    pub season: String,
    /// The day to price from: its games count as played once their lines are in the game log.
    pub as_of: NaiveDate,
    /// The builds to answer with, each at most once.
    #[serde(default = "hand_alone")]
    pub notes: Vec<Notes>,
    /// Whether to answer with the season as the model reads it.
    #[serde(default)]
    pub reading: bool,
    /// Whether to answer with everything the build read, to be stored beside its rows.
    #[serde(default)]
    pub inputs: bool,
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
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "MorningRead")]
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
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "MorningBuild")]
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

/// The games a player's recent minutes are read over.
pub const RECENT_GAMES: usize = 5;

/// One player as the model reads him on the morning.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct PlayerRead {
    pub player_id: i64,
    /// The team the model projects him under.
    pub team: Option<String>,
    /// His games this season.
    pub games_played: usize,
    /// His established minutes a game: this season's, with his preseason projection counted as
    /// five games more. What makes a regular, and what a teammate's absence is weighed by.
    pub usual_minutes: f64,
    /// The minutes of his last games this season, five at most, oldest first.
    pub last_minutes: Vec<f64>,
    /// His team's games he has missed in a row (0: he played its last one).
    pub missed_in_a_row: i64,
    /// Projected, and yet to play this season.
    pub not_yet_played: bool,
}

/// One of a team's regulars: a player established at twenty minutes a game or more. He is one of
/// the reading's `players`, read under this team, and says of him what that record says: the data
/// platform refuses a reading where the two differ.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "TeamRegular")]
pub struct Regular {
    pub player_id: i64,
    pub usual_minutes: f64,
    pub missed_in_a_row: i64,
    pub not_yet_played: bool,
}

/// The season as the model reads it on the morning, before any note: the same whichever builds
/// are asked for.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "MorningReading")]
pub struct Reading {
    /// Every player the model holds, in its order: first appearance in the box scores, then the
    /// projected players still waiting for a first game.
    pub players: Vec<PlayerRead>,
    /// Each team's regulars, the ones who played its last game first.
    pub regulars: BTreeMap<String, Vec<Regular>>,
    /// The games each team has left from the day on, the day's own included unless it is over.
    pub games_left: BTreeMap<String, usize>,
}

impl Reading {
    pub fn of(morning: &Morning) -> Reading {
        let players = morning
            .players
            .values()
            .map(|state| PlayerRead {
                player_id: state.player_id,
                team: state.team.clone(),
                games_played: state.n(),
                usual_minutes: state.established(),
                last_minutes: state.minutes[state.n().saturating_sub(RECENT_GAMES)..].to_vec(),
                missed_in_a_row: state.streak,
                not_yet_played: state.pre,
            })
            .collect();
        let regulars = morning
            .rosters
            .iter()
            .map(|(team, members)| {
                let members = members
                    .iter()
                    .map(|m| Regular {
                        player_id: m.player_id,
                        usual_minutes: m.established,
                        missed_in_a_row: m.streak,
                        not_yet_played: m.pre,
                    })
                    .collect();
                (team.clone(), members)
            })
            .collect();
        let games_left = morning.ahead.iter().map(|(team, days)| (team.clone(), days.len())).collect();
        Reading { players, regulars, games_left }
    }
}

/// The builds asked for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "MorningBuilds")]
pub struct Builds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hand: Option<Built>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analyst: Option<Built>,
}

/// A morning, built.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MorningAnswer {
    pub season: String,
    pub as_of: NaiveDate,
    /// What every row's `raw.version` says: the coefficients, and the status table read.
    pub version: String,
    pub coefficients: String,
    pub read: Read,
    /// The season as the model reads it, when asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading: Option<Reading>,
    pub builds: Builds,
    /// Everything the builds read, when asked for: the engine's own document, to be stored whole
    /// and handed back to a replay (`replay::saved`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "serde_json::Value")]
    pub inputs: Option<Saved>,
}

/// One build, and the season it was built on.
fn built(inputs: &Inputs, coeffs: &Coefficients, analyst: bool) -> (Built, Morning) {
    let build: Build = build_reading(inputs, coeffs, analyst);
    let built = Built {
        rows: build_rows(inputs, &build, coeffs),
        notes: build.noted.notes.len(),
        notes_in_force: build.noted.standings.values().filter(|s| s.in_force()).count(),
        analyst_notes: build.analyst_notes,
        known_absences: build.noted.known.len(),
    };
    (built, build.morning)
}

/// The builds `kinds` names, from one read, and with `reading` the season as the model reads it.
/// `inputs` carries the analyst's notes when one of the builds reads them
/// (`MorningRequest::reads_analyst`).
pub fn morning(inputs: &Inputs, coeffs: &Coefficients, kinds: &[Notes], reading: bool) -> MorningAnswer {
    let mut builds = Builds::default();
    // the season is read before the notes are, so every build stands on the same one
    let mut season = None;
    for kind in kinds {
        let (built, on) = built(inputs, coeffs, *kind == Notes::Analyst);
        match kind {
            Notes::Hand => builds.hand = Some(built),
            Notes::Analyst => builds.analyst = Some(built),
        }
        season.get_or_insert(on);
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
        reading: season.as_ref().filter(|_| reading).map(Reading::of),
        builds,
        inputs: None,
    }
}

// ---- a note tried on a player ---------------------------------------------------------------------

/// A season note as the data platform stores it, or as the projections editor would save it.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TriedNote {
    /// When it was saved, or would be, Eastern wall-clock time.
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

    /// The note as the model reads it.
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
#[derive(Clone, Debug, Deserialize, JsonSchema)]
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
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "PreviewSide")]
pub struct Side {
    /// Per game over the rest of the season.
    pub line: StoredLine,
    /// The games he is expected to play.
    pub games: f64,
    /// The games ahead, in runs of alike ones: first day, last day, games, chance, minutes, usage.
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

/// A stored note to be told how it stands.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AskedNote {
    pub player_id: i64,
    pub note: TriedNote,
}

/// How some season notes stand on a morning. The data platform stores the notes and sends the ones it asks
/// about; when each player last played is read here.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StandingRequest {
    pub season: String,
    /// The morning they are read on: a game of that day counts as played once it is over.
    pub as_of: NaiveDate,
    pub notes: Vec<AskedNote>,
}

impl StandingRequest {
    pub fn check(&self) -> Result<(), Refused> {
        check_day(&self.season, self.as_of)
    }

    /// Whose last game says how they stand: the players the notes are about, and the teammates they wait on.
    pub fn players(&self) -> Vec<i64> {
        let named: BTreeSet<i64> =
            self.notes.iter().flat_map(|asked| [Some(asked.player_id), asked.note.depends_on]).flatten().collect();
        named.into_iter().collect()
    }
}

/// How the notes asked about stand, in the order they were asked about.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct StandingAnswer {
    pub as_of: NaiveDate,
    pub standings: Vec<Standing>,
}

/// `last_played`: when each player of `StandingRequest::players` last played.
pub fn stands(req: &StandingRequest, last_played: &HashMap<i64, NaiveDateTime>) -> StandingAnswer {
    let of =
        |asked: &AskedNote| Standing::of(&notes::standing(&asked.note.of(asked.player_id), req.as_of, last_played));
    StandingAnswer { as_of: req.as_of, standings: req.notes.iter().map(of).collect() }
}

/// How a note stands on a morning, as the editor shows it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "NoteStanding")]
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
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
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
    use std::collections::HashMap;

    use indexmap::IndexMap;
    use serde_json::json;

    use super::*;
    use crate::model::{Member, PlayerState, Positions, Prior};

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
    fn notes_are_told_how_they_stand_in_the_order_asked() {
        let note = |more: serde_json::Value| {
            let mut note = json!({"written": "2026-12-01T09:00:00", "review_date": "2026-12-20"});
            note.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            note
        };
        let req: StandingRequest =
            serde_json::from_value(json!({"season": "2026-27", "as_of": "2026-12-06", "notes": [
                {"player_id": 9, "note": note(json!({"minutes": 30.0, "depends_on": 4}))},
                {"player_id": 4, "note": note(json!({"return_date": "2026-12-15"}))},
                {"player_id": 7, "note": note(json!({"out_for_season": true, "review_date": "2026-12-05"}))},
            ]}))
            .unwrap();
        assert!(req.check().is_ok());
        assert_eq!(req.players(), [4, 7, 9]);
        // the teammate's game ends both his return date and the part he left open
        let tip = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap().and_hms_opt(19, 30, 0).unwrap();
        let found = stands(&req, &HashMap::from([(4, tip)]));
        let states: Vec<_> = found.standings.iter().map(|s| (s.state, s.games, s.role)).collect();
        assert_eq!(states, [("ended", false, false), ("ended", false, false), ("review_due", false, false)]);
        assert_eq!(found.standings[0].reasons, ["the teammate it depended on played on 2026-12-04"]);
        let before = stands(&req, &HashMap::new());
        assert_eq!((before.standings[0].role, before.standings[1].games), (true, true));
    }

    #[test]
    fn the_season_as_read_is_answered_only_when_asked_for() {
        let plain = asked(json!({"season": "2026-27", "as_of": "2026-12-06"})).unwrap();
        assert!(!plain.reading);
        let with = asked(json!({"season": "2026-27", "as_of": "2026-12-06", "reading": true})).unwrap();
        assert!(with.reading && with.check().is_ok() && !with.reads_analyst());
        // a yes or a no, nothing else
        assert!(asked(json!({"season": "2026-27", "as_of": "2026-12-06", "reading": "yes"})).is_err());
        assert!(asked(json!({"season": "2026-27", "as_of": "2026-12-06", "reading": null})).is_err());
    }

    fn state(player_id: i64, minutes: &[f64], prior: Option<f64>, streak: i64, pre: bool) -> PlayerState {
        PlayerState {
            player_id,
            team: Some("SAS".into()),
            minutes: minutes.to_vec(),
            vacated: vec![0.0; minutes.len()],
            vacated_usage: vec![0.0; minutes.len()],
            current: vec![true; minutes.len()],
            lines: vec![[0.0; 12]; minutes.len()],
            totals: [0.0; 12],
            total_minutes: minutes.iter().sum(),
            streak,
            pre,
            team_played: 6,
            prior: prior.map(|minutes| Prior { minutes, games: Some(70.0), per_game: [0.0; 12] }),
            age: None,
            gap: 0,
            back: 0,
            nights: (0, 0),
        }
    }

    #[test]
    fn the_season_as_read_is_each_player_s_minutes_streak_and_team() {
        const WEMBY: i64 = 1641705;
        let (bench, rookie) = (2, 3);
        let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let mut players = IndexMap::new();
        // six games on a projection of 32 minutes: (193 + 5 x 32) / (6 + 5)
        players.insert(WEMBY, state(WEMBY, &[30.0, 34.0, 32.0, 36.0, 28.0, 33.0], Some(32.0), 0, false));
        // two games and no projection: what he has played, and he sat the last two
        players.insert(bench, state(bench, &[10.0, 14.0], None, 2, false));
        // projected at 22 and yet to play: the projection, and every game of his team missed
        players.insert(rookie, state(rookie, &[], Some(22.0), 6, true));
        let mut rosters = IndexMap::new();
        rosters.insert(
            "SAS".to_string(),
            vec![
                Member { player_id: WEMBY, established: 353.0 / 11.0, usage: 30.0, streak: 0, pre: false },
                Member { player_id: rookie, established: 22.0, usage: 15.0, streak: 6, pre: true },
            ],
        );
        rosters.insert("DAL".to_string(), Vec::new());
        let ahead = HashMap::from([("SAS".to_string(), vec![day(6), day(8), day(9)]), ("DAL".to_string(), vec![])]);
        let last = HashMap::from([("SAS".to_string(), day(5))]);
        let morning = Morning { as_of: day(6), players, rosters, ahead, last, positions: Positions::default() };

        let read = Reading::of(&morning);
        let of = |pid: i64| read.players.iter().find(|p| p.player_id == pid).unwrap();
        assert_eq!(read.players.iter().map(|p| p.player_id).collect::<Vec<_>>(), vec![WEMBY, bench, rookie]);
        assert_eq!(of(WEMBY).usual_minutes, 353.0 / 11.0);
        assert_eq!(of(WEMBY).last_minutes, vec![34.0, 32.0, 36.0, 28.0, 33.0]);
        assert_eq!((of(WEMBY).games_played, of(WEMBY).missed_in_a_row, of(WEMBY).not_yet_played), (6, 0, false));
        assert_eq!(of(WEMBY).team.as_deref(), Some("SAS"));
        assert_eq!((of(bench).usual_minutes, of(bench).last_minutes.clone()), (12.0, vec![10.0, 14.0]));
        assert_eq!((of(bench).games_played, of(bench).missed_in_a_row), (2, 2));
        assert_eq!((of(rookie).usual_minutes, of(rookie).last_minutes.is_empty()), (22.0, true));
        assert_eq!((of(rookie).games_played, of(rookie).missed_in_a_row, of(rookie).not_yet_played), (0, 6, true));
        // a team's regulars as the model holds them, and a team with none is still a team
        let regulars: Vec<_> = read.regulars["SAS"].iter().map(|r| (r.player_id, r.missed_in_a_row)).collect();
        assert_eq!(regulars, vec![(WEMBY, 0), (rookie, 6)]);
        assert_eq!(read.regulars["SAS"][0].usual_minutes, of(WEMBY).usual_minutes);
        assert!(read.regulars["SAS"][1].not_yet_played && read.regulars["DAL"].is_empty());
        assert_eq!(read.games_left, BTreeMap::from([("DAL".to_string(), 0), ("SAS".to_string(), 3)]));
        // as the wire carries it
        let sent = serde_json::to_value(&read).unwrap();
        assert_eq!(
            sent["players"][0],
            json!({
                "player_id": WEMBY, "team": "SAS", "games_played": 6, "usual_minutes": 353.0 / 11.0,
                "last_minutes": [34.0, 32.0, 36.0, 28.0, 33.0], "missed_in_a_row": 0, "not_yet_played": false,
            })
        );
        assert_eq!(sent["regulars"]["SAS"][1]["player_id"], json!(rookie));
        assert_eq!(sent["games_left"], json!({"DAL": 0, "SAS": 3}));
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
            MorningRequest { season: season.into(), as_of, notes: hand_alone(), reading: false, inputs: false }.check()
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
