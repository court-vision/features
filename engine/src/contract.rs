//! The engine's contract: the four calls a caller can make, as types, and the answers computed from
//! one built state. The field names are settled here (step 1); the routes are served from step 2.
//!
//! | Call | Question |
//! |---|---|
//! | `POST /v1/lines` | What will these players do each night between two dates, and how likely is each to play |
//! | `GET /v1/players/{id}/explain` | Why is this number what it is: skill, role, games, and the note or verdict behind it |
//! | `GET /v1/state` | Which build is this, and how fresh is what it was built from |
//! | `GET /v1/changes?since={version}` | Whose estimates moved since a given state |
//!
//! Rules every call keeps: NBA ids and calendar dates only (the caller translates fantasy weeks and
//! ESPN ids); the chance and the line come back separately as well as multiplied, so a caller can
//! put its own rule on top; a player the engine cannot estimate comes back `absent` with a reason,
//! never guessed; the same state gives the same answer, and the clock is an input. Scoring enters
//! only as `weights`, one number per stat, which to the engine is arithmetic over a line.

use std::collections::{BTreeMap, HashMap};

use chrono::{NaiveDate, NaiveDateTime};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::model::{Availability, GameAhead, KnownPart, Line, NotePart, Projection, LINE_KEYS};
use crate::snapshot::{Build, Inputs, StatLine};

/// One built state: every projection for a morning, immutable once built. A call reads one state
/// from start to finish; a rebuild makes a new one.
#[derive(Clone, Debug)]
pub struct State {
    pub version: u64,
    /// When it was built (the clock is an input, so a past morning can be replayed).
    pub built_at: NaiveDateTime,
    pub as_of: NaiveDate,
    pub season: String,
    pub coefficients: String,
    /// The newest box score it was built on.
    pub newest_box_score: Option<NaiveDate>,
    pub projections: IndexMap<i64, Projection>,
    /// What was known about each absence, notes laid over the feed.
    pub known: HashMap<i64, Availability>,
    /// Each team's opponent on each remaining game day.
    pub opponents: HashMap<(String, NaiveDate), String>,
}

impl State {
    /// A state from a morning's build. `games` is the schedule from the morning on: (day, home, away).
    pub fn new(
        version: u64,
        built_at: NaiveDateTime,
        inputs: &Inputs,
        built: Build,
        coefficients: &str,
        games: &[(NaiveDate, String, String)],
    ) -> Self {
        let mut opponents = HashMap::new();
        for (day, home, away) in games.iter().filter(|(day, _, _)| *day >= inputs.as_of) {
            opponents.insert((home.clone(), *day), away.clone());
            opponents.insert((away.clone(), *day), home.clone());
        }
        State {
            version,
            built_at,
            as_of: inputs.as_of,
            season: inputs.season.clone(),
            coefficients: coefficients.to_string(),
            newest_box_score: inputs.lines.iter().map(|l| l.game_date).max(),
            projections: built.projections,
            known: built.noted.known,
            opponents,
        }
    }

    fn reference(&self) -> StateRef {
        StateRef { version: self.version, as_of: self.as_of, built_at: self.built_at }
    }
}

/// The state an answer was priced against.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StateRef {
    pub version: u64,
    pub as_of: NaiveDate,
    pub built_at: NaiveDateTime,
}

/// A call the engine will not answer, and why.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Refused {
    pub reason: String,
}

fn refuse<T>(reason: impl Into<String>) -> Result<T, Refused> {
    Err(Refused { reason: reason.into() })
}

// ---- POST /v1/lines -------------------------------------------------------------------------------

/// Which estimate a `lines` call reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// The model: skill, role and games.
    #[default]
    Projection,
    /// Recent form, which replaces the stored averages (step 7).
    RecentForm,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinesRequest {
    /// NBA player ids.
    pub players: Vec<i64>,
    /// The first and last night, both included.
    pub start: NaiveDate,
    pub end: NaiveDate,
    /// One number per stat (`pts`, `reb`, ... as `LINE_KEYS`); with them each night carries a value,
    /// without them the line itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weights: Option<BTreeMap<String, f64>>,
    #[serde(default)]
    pub view: View,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LinesResponse {
    pub state: StateRef,
    /// In the order asked.
    pub players: Vec<PlayerLines>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlayerLines {
    pub player_id: i64,
    /// Why he could not be estimated; when set, nothing else is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub absent: Option<String>,
    pub team: Option<String>,
    /// Each of his team's game nights in the range.
    pub nights: Vec<Night>,
    pub window: Option<Window>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Night {
    pub date: NaiveDate,
    pub opponent: Option<String>,
    /// The injury status standing on the night, as a source states it; none when he carries no tag.
    /// From the availability feed and the notes today (`out`); the other statuses arrive with the
    /// verdict reads.
    pub status: Option<String>,
    /// The chance he plays.
    pub chance: f64,
    /// His minutes if he plays.
    pub minutes: f64,
    /// His line if he plays (no weights on the request).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<StatLine>,
    /// The line weighted (weights on the request).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    /// `chance` times `line`, or times `value`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_line: Option<StatLine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_value: Option<f64>,
}

/// The range's totals.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Window {
    /// His team's games in the range.
    pub team_games: usize,
    /// The games he is expected to play in it.
    pub games: f64,
    /// The expected line summed, or the expected value summed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<StatLine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
}

fn weight_line(weights: &BTreeMap<String, f64>) -> Result<Line, Refused> {
    let mut out = [0.0; 12];
    for (stat, w) in weights {
        let Some(k) = LINE_KEYS.iter().position(|s| s == stat) else {
            return refuse(format!("no stat named {stat}; weights take {}", LINE_KEYS.join(", ")));
        };
        if !w.is_finite() {
            return refuse(format!("the weight on {stat} is not a number"));
        }
        out[k] = *w;
    }
    Ok(out)
}

fn weigh(line: &Line, weights: &Line) -> f64 {
    line.iter().zip(weights).map(|(v, w)| v * w).sum()
}

/// The injury status standing on his `index`-th remaining game, from what is known. Only on a
/// night the model gives no chance: a return date counts in the model only for a player who is out
/// (one who is playing is not held to it), and the status says the same.
fn status_on(known: Option<&Availability>, index: usize, day: NaiveDate, chance: f64) -> Option<String> {
    let k = known?;
    let out = k.out_for_season || (index == 0 && k.out_next) || k.return_date.is_some_and(|back| day < back);
    (out && chance == 0.0).then(|| "out".to_string())
}

/// Answer a `lines` call from one state.
pub fn lines(state: &State, request: &LinesRequest) -> Result<LinesResponse, Refused> {
    if request.end < request.start {
        return refuse("the range ends before it starts");
    }
    if request.view == View::RecentForm {
        return refuse("the recent_form view is not built yet");
    }
    let weights = request.weights.as_ref().map(weight_line).transpose()?;
    let mut players = Vec::with_capacity(request.players.len());
    for &pid in &request.players {
        let Some(p) = state.projections.get(&pid) else {
            players.push(PlayerLines {
                player_id: pid,
                absent: Some("no projection: not on a team's roster and no preseason projection".to_string()),
                team: None,
                nights: Vec::new(),
                window: None,
            });
            continue;
        };
        let known = state.known.get(&pid);
        let mut nights = Vec::new();
        let (mut games, mut sum_line, mut sum_value) = (0.0, [0.0; 12], 0.0);
        for (i, game) in p.games_ahead.iter().enumerate() {
            if game.day < request.start || game.day > request.end {
                continue;
            }
            let line = p.game_line(game);
            let expected = line.map(|v| v * game.chance);
            games += game.chance;
            let opponent = p.team.as_ref().and_then(|t| state.opponents.get(&(t.clone(), game.day))).cloned();
            let mut night = Night {
                date: game.day,
                opponent,
                status: status_on(known, i, game.day, game.chance),
                chance: game.chance,
                minutes: game.minutes,
                line: None,
                value: None,
                expected_line: None,
                expected_value: None,
            };
            match &weights {
                Some(w) => {
                    let value = weigh(&line, w);
                    night.value = Some(value);
                    night.expected_value = Some(value * game.chance);
                    sum_value += value * game.chance;
                }
                None => {
                    night.line = Some(StatLine::from_line(&line));
                    night.expected_line = Some(StatLine::from_line(&expected));
                    for k in 0..12 {
                        sum_line[k] += expected[k];
                    }
                }
            }
            nights.push(night);
        }
        let window = Window {
            team_games: nights.len(),
            games,
            line: weights.is_none().then(|| StatLine::from_line(&sum_line)),
            value: weights.is_some().then_some(sum_value),
        };
        players.push(PlayerLines { player_id: pid, absent: None, team: p.team.clone(), nights, window: Some(window) });
    }
    Ok(LinesResponse { state: state.reference(), players })
}

// ---- GET /v1/players/{id}/explain ------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Explain {
    pub player_id: i64,
    pub team: Option<String>,
    pub state: StateRef,
    pub skill: Skill,
    pub role: RoleExplain,
    pub games: GamesExplain,
    /// The season note whose minutes or share of the offense were priced, if one was.
    pub note: Option<NotePart>,
}

/// What he does per minute, and what it was read from.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Skill {
    /// Per minute, at his usual share of the offense.
    pub rates: StatLine,
    pub games_played: usize,
    pub season_minutes: Option<f64>,
    pub prior_minutes: Option<f64>,
    pub prior_games: Option<f64>,
}

/// His minutes, given who is missing.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RoleExplain {
    /// A game, when he plays, over the games he is expected to play.
    pub minutes: f64,
    pub recent_minutes: Option<f64>,
    /// Minutes gained per vacated minute.
    pub slope: Option<f64>,
    /// Regulars' minutes missing from his games so far, and expected ahead, a game.
    pub missing_so_far: Option<f64>,
    pub missing_ahead: Option<f64>,
}

/// The games he is expected to play.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GamesExplain {
    pub expected: f64,
    pub team_games_left: usize,
    /// His team's games he has just missed in a row.
    pub streak: i64,
    pub not_yet_played: bool,
    /// The verdict or note his absence was read from.
    pub known: Option<KnownPart>,
}

/// Why one player's numbers are what they are; `None` for a player the state has no projection of.
pub fn explain(state: &State, player_id: i64) -> Option<Explain> {
    let p = state.projections.get(&player_id)?;
    let parts = &p.parts;
    Some(Explain {
        player_id,
        team: p.team.clone(),
        state: state.reference(),
        skill: Skill {
            rates: StatLine::from_line(&p.rates),
            games_played: parts.games_played,
            season_minutes: parts.season_minutes,
            prior_minutes: parts.prior_minutes,
            prior_games: parts.prior_games,
        },
        role: RoleExplain {
            minutes: p.minutes,
            recent_minutes: parts.recent_minutes,
            slope: parts.slope,
            missing_so_far: parts.missing_so_far,
            missing_ahead: parts.missing_ahead,
        },
        games: GamesExplain {
            expected: p.games,
            team_games_left: parts.team_games_left,
            streak: parts.streak,
            not_yet_played: parts.not_yet_played,
            known: parts.known.clone(),
        },
        note: parts.note.clone(),
    })
}

// ---- GET /v1/state -----------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StateInfo {
    pub version: u64,
    pub built_at: NaiveDateTime,
    pub as_of: NaiveDate,
    pub season: String,
    /// The coefficients' version.
    pub coefficients: String,
    pub newest_box_score: Option<NaiveDate>,
    pub players: usize,
    /// Players with something known about an absence.
    pub absences: usize,
}

pub fn state_info(state: &State) -> StateInfo {
    StateInfo {
        version: state.version,
        built_at: state.built_at,
        as_of: state.as_of,
        season: state.season.clone(),
        coefficients: state.coefficients.clone(),
        newest_box_score: state.newest_box_score,
        players: state.projections.len(),
        absences: state.known.len(),
    }
}

// ---- GET /v1/changes ------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// Estimated now, not before.
    Added,
    /// Estimated before, not now.
    Removed,
    /// A remaining night (its date, chance, minutes or usage), his rates or his team moved.
    Moved,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Change {
    pub player_id: i64,
    pub kind: ChangeKind,
    /// Expected games from the later state's morning on, before and after.
    pub games: [Option<f64>; 2],
    /// Minutes a game when he plays, before and after.
    pub minutes: [Option<f64>; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Changes {
    pub from: StateRef,
    pub to: StateRef,
    pub players: Vec<Change>,
}

/// Whose estimates differ between two states: any change counts, and a caller sets its own bar.
/// Expected games are counted from the later state's morning, so a night that has passed between the
/// two is not a move.
/// His remaining nights from `day` on.
fn nights_from(p: &Projection, day: NaiveDate) -> impl Iterator<Item = &GameAhead> {
    p.games_ahead.iter().filter(move |g| g.day >= day)
}

pub fn changes(from: &State, to: &State) -> Changes {
    let left = |p: &Projection| p.games_ahead.iter().filter(|g| g.day >= to.as_of).map(|g| g.chance).sum::<f64>();
    let mut players = Vec::new();
    for (pid, now) in &to.projections {
        match from.projections.get(pid) {
            None => players.push(Change {
                player_id: *pid,
                kind: ChangeKind::Added,
                games: [None, Some(left(now))],
                minutes: [None, Some(now.minutes)],
            }),
            Some(then) => {
                // Night by night, so a game moved to another date, or chance and minutes passed
                // between nights, counts even when the totals come out the same. Not his average
                // minutes or line: those run over each state's own nights, so a night that has
                // since been played would move them with nothing ahead changed.
                let moved = !nights_from(then, to.as_of).eq(nights_from(now, to.as_of))
                    || then.rates != now.rates
                    || then.team != now.team;
                if moved {
                    players.push(Change {
                        player_id: *pid,
                        kind: ChangeKind::Moved,
                        games: [Some(left(then)), Some(left(now))],
                        minutes: [Some(then.minutes), Some(now.minutes)],
                    });
                }
            }
        }
    }
    for (pid, then) in &from.projections {
        if !to.projections.contains_key(pid) {
            players.push(Change {
                player_id: *pid,
                kind: ChangeKind::Removed,
                games: [Some(left(then)), None],
                minutes: [Some(then.minutes), None],
            });
        }
    }
    Changes { from: from.reference(), to: to.reference(), players }
}
