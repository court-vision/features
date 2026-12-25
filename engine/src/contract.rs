//! The engine's contract: the four calls a caller can make, as types, and the answers computed from
//! one built state. The field names are settled here (step 1); the routes are served from step 2.
//!
//! | Call | Question |
//! |---|---|
//! | `POST /v1/lines` | What will these players do each night between two dates, and how likely is each to play |
//! | `GET /v1/players/{id}/explain` | Why is this number what it is: skill, role, games, and the note or verdict behind it |
//! | `GET /v1/state` | Which build is this, and how fresh is what it was built from |
//! | `GET /v1/changes?since={version}` | Whose estimates moved since a given state |
//! | `GET /v1/rows` | Every player's row as `nba.player_projections` stores it, from the state answering |
//! | `POST /v1/rerun` | Rebuild from what the tables hold now (gofer calls it on each event) |
//!
//! Rules every call keeps: NBA ids and calendar dates only (the caller translates fantasy weeks and
//! ESPN ids); the chance and the line come back separately as well as multiplied, so a caller can
//! put its own rule on top; a player the engine cannot estimate comes back `absent` with a reason,
//! never guessed; the same state gives the same answer, and the clock is an input. Scoring enters
//! only as `weights`, one number per stat, which to the engine is arithmetic over a line.

use std::collections::{BTreeMap, HashMap};

use chrono::{NaiveDate, NaiveDateTime};
use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::coefficients::Coefficients;
use crate::model::{
    vacancies, Availability, GameAhead, KnownPart, Line, NotePart, Positions, Projection, Vacancies, LINE_KEYS,
    USAGE_LINE,
};
use crate::opponent::Opponents as Against;
use crate::snapshot::{build_rows, projection_version, Build, Inputs, Row, Run, StatLine, StoredLine};

/// One game of the schedule: (day, home, away).
pub type Game = (NaiveDate, String, String);
/// Each team's opponent on each game day.
type Opponents = HashMap<(String, NaiveDate), String>;
/// Each team's game days, sorted.
type Nights = HashMap<String, Vec<NaiveDate>>;

/// One built state: every projection for a morning, immutable once built. A call reads one state
/// from start to finish; a rebuild makes a new one.
#[derive(Clone, Debug)]
pub struct State {
    pub version: u64,
    /// When it was built (the clock is an input, so a past morning can be replayed).
    pub built_at: NaiveDateTime,
    pub as_of: NaiveDate,
    pub season: String,
    /// The version its rows carry: the coefficients', and the status table's when one was read.
    pub coefficients: String,
    /// The newest box score it was built on.
    pub newest_box_score: Option<NaiveDate>,
    pub projections: IndexMap<i64, Projection>,
    /// What was known about each absence, notes laid over the feed.
    pub known: HashMap<i64, Availability>,
    /// Each team's opponent on each remaining game day.
    pub opponents: HashMap<(String, NaiveDate), String>,
    /// Each team's game days from the morning on, sorted: every game fantasy counts, so the Cup
    /// final too, which the projection's own games (`Projection::games_ahead`) leave out.
    pub nights: HashMap<String, Vec<NaiveDate>>,
    /// Each player's row as `nba.player_projections` stores it: what he does in a game like his others.
    /// `priced_on` prices his nights from it.
    pub rows: HashMap<i64, Row>,
    /// What each night does to a line for who it is against; `None` when the coefficients leave it out.
    pub against: Option<Against>,
    /// The data platform's stored snapshot this state was built beside (its `pipeline_run_id`), so
    /// a caller comparing with that snapshot knows it reads the same morning. Step 2's shadow.
    pub stored_run: Option<String>,
    /// A morning built beside a stored snapshot, or a rerun during the day.
    pub basis: Basis,
    /// The stored morning this state was built beside, and whether it matched: set once a stored
    /// morning is read, and carried by every rerun after it. Information only: the state is served
    /// whatever it says.
    pub morning: Option<MorningRef>,
    /// Each team's regulars' minutes expected to be missing from each of its games ahead (the
    /// morning's game days, `Projection::games_ahead` order), regular by regular: what a night's
    /// `owed` is shared out by.
    pub vacancies: Vacancies,
    /// How the role part weighed each regular's missing minutes, and so how they are shared out.
    pub positions: Positions,
}

/// How a state came to be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "StateBasis")]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// Built as the data platform's stored morning came in, beside it and compared with it.
    #[default]
    Morning,
    /// Rebuilt from what the tables hold then: a verdict, a note, the schedule, a player's team, a
    /// game's box score at its final, or the day turning.
    Rerun,
}

/// The stored morning a state stands on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MorningRef {
    /// The state built as it came in.
    pub version: u64,
    /// The stored morning's day (a state can be on a later one: the day turns before it is stored).
    pub as_of: NaiveDate,
    /// The stored snapshot it was built beside.
    pub stored_run: Option<String>,
    /// Every player's row the same as the stored one, built on the same day: the engine's build is
    /// the data platform's. A check on the port, not a gate.
    pub matched: bool,
}

impl State {
    /// A state from a morning's build. `games` is the schedule from the morning on: (day, home, away).
    pub fn new(
        version: u64,
        built_at: NaiveDateTime,
        inputs: &Inputs,
        built: Build,
        coefficients: &Coefficients,
        games: &[Game],
    ) -> Self {
        let rows = build_rows(inputs, &built, coefficients).into_iter().map(|r| (r.player, r)).collect();
        let (opponents, nights) = schedule_of(games, inputs.as_of);
        let vacancies = vacancies(&built.morning, coefficients, &built.noted.known, &inputs.statuses, &inputs.words);
        let positions = built.morning.positions.clone();
        State {
            version,
            built_at,
            as_of: inputs.as_of,
            season: inputs.season.clone(),
            coefficients: projection_version(coefficients, inputs.status_table),
            newest_box_score: inputs.lines.iter().map(|l| l.game_date).max(),
            projections: built.projections,
            known: built.noted.known,
            opponents,
            nights,
            rows,
            against: coefficients.opponent.as_ref().map(|o| Against::of(o, &inputs.lines, &inputs.games)),
            stored_run: None,
            basis: Basis::Morning,
            morning: None,
            vacancies,
            positions,
        }
    }

    /// What he does if he plays on `day`, and the chance he does: his row's line for the day, sized for
    /// who his team plays. What every call answers a night with. `None`: he has no row.
    pub fn priced_on(&self, player_id: i64, day: NaiveDate) -> Option<Priced> {
        let row = self.rows.get(&player_id)?;
        let usual = priced_on(row, day);
        let night = self.against.as_ref().zip(row.raw.team.as_deref()).and_then(|(of, team)| of.night(team, day));
        Some(night.map_or(usual, |night| night.priced(&usual)))
    }

    /// The teams whose nights or opponents differ on `games` from this state's, sorted; none when
    /// the schedule is the one it serves.
    pub fn schedule_changes(&self, games: &[Game]) -> Vec<String> {
        let (opponents, nights) = schedule_of(games, self.as_of);
        let mut teams: Vec<String> = nights
            .keys()
            .chain(self.nights.keys())
            .filter(|t| nights.get(*t) != self.nights.get(*t))
            .chain(
                opponents
                    .keys()
                    .chain(self.opponents.keys())
                    .filter(|k| opponents.get(*k) != self.opponents.get(*k))
                    .map(|(team, _)| team),
            )
            .cloned()
            .collect();
        teams.sort();
        teams.dedup();
        teams
    }

    pub fn reference(&self) -> StateRef {
        StateRef {
            version: self.version,
            as_of: self.as_of,
            built_at: self.built_at,
            stored_run: self.stored_run.clone(),
            basis: self.basis,
            morning: self.morning.clone(),
        }
    }

    /// Players whose stored-form row differs from `other`'s, or that only one of them has.
    pub fn rows_moved(&self, other: &State) -> usize {
        let changed = self.rows.iter().filter(|(pid, row)| other.rows.get(pid) != Some(row)).count();
        changed + other.rows.keys().filter(|pid| !self.rows.contains_key(pid)).count()
    }

    /// Every row, by player id.
    pub fn sorted_rows(&self) -> Vec<&Row> {
        let mut rows: Vec<&Row> = self.rows.values().collect();
        rows.sort_by_key(|r| r.player);
        rows
    }
}

/// The state an answer was priced against.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StateRef {
    pub version: u64,
    pub as_of: NaiveDate,
    pub built_at: NaiveDateTime,
    /// The stored snapshot it was built beside.
    pub stored_run: Option<String>,
    #[serde(default)]
    pub basis: Basis,
    /// The morning it stands on, and whether that matched the stored snapshot.
    #[serde(default)]
    pub morning: Option<MorningRef>,
}

/// Each team's opponent on each game day from `as_of` on, and each team's game days, sorted.
fn schedule_of(games: &[Game], as_of: NaiveDate) -> (Opponents, Nights) {
    let mut opponents = Opponents::new();
    let mut nights = Nights::new();
    for (day, home, away) in games.iter().filter(|(day, _, _)| *day >= as_of) {
        opponents.insert((home.clone(), *day), away.clone());
        opponents.insert((away.clone(), *day), home.clone());
        for team in [home, away] {
            if !team.is_empty() {
                nights.entry(team.clone()).or_default().push(*day);
            }
        }
    }
    for days in nights.values_mut() {
        days.sort();
        days.dedup();
    }
    (opponents, nights)
}

/// A call the engine will not answer, and why.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Refused {
    pub reason: String,
}

pub(crate) fn refuse<T>(reason: impl Into<String>) -> Result<T, Refused> {
    Err(Refused { reason: reason.into() })
}

// ---- POST /v1/lines -------------------------------------------------------------------------------

/// Which estimate a `lines` call reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "LinesView")]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// The model: skill, role and games.
    #[default]
    Projection,
    /// Recent form alone, as the stored averages have it. Refused until it is built.
    RecentForm,
}

/// Players to price over a run of nights.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LinesRequest {
    /// NBA player ids.
    pub players: Vec<i64>,
    /// The first and last night, both included.
    pub start: NaiveDate,
    pub end: NaiveDate,
    /// One number per stat of a line (`pts`, `reb`, ...); with them each night carries a value, without
    /// them the line itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weights: Option<BTreeMap<String, f64>>,
    #[serde(default)]
    pub view: View,
    /// Each night also names the minutes each absent teammate's expected absence adds to his
    /// (`owed` on the night) and his minutes with every regular available.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owed: bool,
}

/// What each player is expected to do on each night.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct LinesResponse {
    pub state: StateRef,
    /// In the order asked.
    pub players: Vec<PlayerLines>,
}

/// One player over the range.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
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

/// One of his team's games.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "ProjectedNight")]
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
    /// With `owed` on the request: the minutes each teammate's expected absence adds to his that
    /// night, largest first. They sum to `minutes` less `available_minutes`. A night the morning's
    /// projection does not hold (one added since) owes nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owed: Option<Vec<Owed>>,
    /// With `owed` on the request: his minutes that night were every regular of his team available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_minutes: Option<f64>,
}

/// One teammate's share of the minutes his absence leaves to a player.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "OwedMinutes")]
pub struct Owed {
    pub player_id: i64,
    pub minutes: f64,
}

/// A share smaller than this is left out of `owed` (and stays in `available_minutes`).
const OWED_FLOOR: f64 = 0.005;

/// The minutes each absent teammate adds to `p` on his `index`-th game ahead, given that night's
/// `minutes`: the role part's gain over his minutes with every regular available, shared out in
/// proportion to each regular's expected missing minutes (the role part is linear in them before
/// its clamp, so the shares sum to the gain), and what a note that holds while one teammate is out
/// adds, all that teammate's. Returns the shares and his minutes without them.
fn owed_on(state: &State, p: &Projection, index: Option<usize>, minutes: f64) -> (Vec<Owed>, f64) {
    let Some(i) = index else {
        return (Vec::new(), minutes);
    };
    let (Some(game), Some(&available)) = (p.games_ahead.get(i), p.available_minutes.get(i)) else {
        return (Vec::new(), minutes);
    };
    let noted = p.noted_gain.as_ref().and_then(|(teammate, by)| by.get(i).map(|&m| (*teammate, m)));
    let role_gain = game.minutes - available - noted.map_or(0.0, |(_, m)| m);
    let around: Vec<(i64, f64)> = p
        .team
        .as_ref()
        .and_then(|t| state.vacancies.get(t))
        .and_then(|games| games.get(i))
        .map(|game| {
            // each one's minutes as they count for him: the role part weighed them by position
            let positions = &state.positions;
            game.iter()
                .filter(|(pid, _)| *pid != p.player_id)
                .map(|&(pid, v)| (pid, v * positions.weight(p.player_id, pid)))
                .collect()
        })
        .unwrap_or_default();
    let total: f64 = around.iter().map(|(_, v)| v).sum();
    let mut shares: Vec<Owed> = if role_gain != 0.0 && total > 0.0 {
        around.into_iter().map(|(player_id, v)| Owed { player_id, minutes: role_gain * v / total }).collect()
    } else {
        Vec::new()
    };
    if let Some((teammate, m)) = noted.filter(|(_, m)| *m != 0.0) {
        match shares.iter_mut().find(|o| o.player_id == teammate) {
            Some(share) => share.minutes += m,
            None => shares.push(Owed { player_id: teammate, minutes: m }),
        }
    }
    let mut owed: Vec<Owed> = shares.into_iter().filter(|o| o.minutes.abs() >= OWED_FLOOR).collect();
    owed.sort_by(|a, b| b.minutes.total_cmp(&a.minutes).then(a.player_id.cmp(&b.player_id)));
    let shared: f64 = owed.iter().map(|o| o.minutes).sum();
    (owed, minutes - shared)
}

/// The range's totals.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "ProjectedWindow")]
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

/// What each stat is worth, in the line's order. A stat it does not know is refused.
pub fn weight_line(weights: &BTreeMap<String, f64>) -> Result<Line, Refused> {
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

pub(crate) fn weigh(line: &Line, weights: &Line) -> f64 {
    line.iter().zip(weights).map(|(v, w)| v * w).sum()
}

/// The injury status standing on his `index`-th remaining game (none for a game the projection does
/// not count), from what is known. Only on a
/// night the model gives no chance: a return date counts in the model only for a player who is out
/// (one who is playing is not held to it), and the status says the same.
fn status_on(known: Option<&Availability>, index: Option<usize>, day: NaiveDate, chance: f64) -> Option<String> {
    let k = known?;
    let out = k.out_for_season || (index == Some(0) && k.out_next) || k.return_date.is_some_and(|back| day < back);
    (out && chance == 0.0).then(|| "out".to_string())
}

/// One night as the stored row prices it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Priced {
    pub chance: f64,
    pub minutes: f64,
    pub line: Line,
}

/// The run of a stored timeline a game on `day` falls in: the last that starts on or before it, the
/// first for a day before any (the backend's `live_projection.run_on`).
pub fn run_on(timeline: &[Run], day: NaiveDate) -> Option<&Run> {
    timeline.iter().take_while(|run| run.0 <= day).last().or_else(|| timeline.first())
}

/// His chance and line on `day` from his stored row, in a game like his others: the run's chance, and
/// his stored per-minute rates that day (`Row::rates_on`) over the run's minutes, the stats that follow
/// the ball scaled by its usage. Who the game is against is `State::priced_on`'s to say.
pub fn priced_on(row: &Row, day: NaiveDate) -> Priced {
    price_stored(&row.raw.timeline, &row.line, &row.rates_on(day), day)
}

/// `priced_on` from the parts of a stored row it reads: the timeline, the line for a day the
/// timeline does not price, and his per-minute rates that day.
pub fn price_stored(timeline: &[Run], stored: &StoredLine, rates: &Line, day: NaiveDate) -> Priced {
    let Some(run) = run_on(timeline, day) else {
        return Priced { chance: 0.0, minutes: stored.min, line: stored.stats.to_line() };
    };
    let chance = run.3.clamp(0.0, 1.0);
    if run.4 < 0.0 {
        return Priced { chance, minutes: stored.min, line: stored.stats.to_line() };
    }
    let (minutes, usage) = (run.4, usage_of(run));
    let mut line = [0.0; 12];
    for (k, v) in line.iter_mut().enumerate() {
        *v = rates[k] * minutes * if USAGE_LINE[k] { usage } else { 1.0 };
    }
    Priced { chance, minutes, line }
}

/// His share of the offense in a run's games, against his usual one.
fn usage_of(run: &Run) -> f64 {
    if run.5 > 0.0 {
        run.5
    } else {
        1.0
    }
}

/// What `price_stored` gives him for a minute on `day`: his rates, the stats that follow the ball
/// scaled by the run's usage. It says something of a player given no minutes too.
pub fn a_minute_on(timeline: &[Run], rates: &Line, day: NaiveDate) -> Line {
    let usage = run_on(timeline, day).map_or(1.0, usage_of);
    std::array::from_fn(|k| rates[k] * if USAGE_LINE[k] { usage } else { 1.0 })
}

/// The most players one `lines` call may ask for: every rostered player in the league twice over,
/// so a call's work stays bounded (each player has at most a season of nights).
pub const MAX_PLAYERS: usize = 2_000;

/// Answer a `lines` call from one state.
pub fn lines(state: &State, request: &LinesRequest) -> Result<LinesResponse, Refused> {
    if request.end < request.start {
        return refuse("the range ends before it starts");
    }
    if request.players.len() > MAX_PLAYERS {
        return refuse(format!("at most {MAX_PLAYERS} players a call"));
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
        let team_nights = p.team.as_ref().and_then(|t| state.nights.get(t)).map_or(&[][..], Vec::as_slice);
        for &day in team_nights {
            if day < request.start || day > request.end {
                continue;
            }
            let priced = state.priced_on(pid, day).expect("every projection has a row");
            let line = priced.line;
            let expected = line.map(|v| v * priced.chance);
            games += priced.chance;
            let opponent = p.team.as_ref().and_then(|t| state.opponents.get(&(t.clone(), day))).cloned();
            // A night before his first game ahead (his team's game of the day, over) is priced as
            // that game, as the row's timeline prices it (`run_on`), so it owes and stands the same
            let index = p
                .games_ahead
                .iter()
                .position(|g| g.day == day)
                .or_else(|| p.games_ahead.first().filter(|g| day < g.day).map(|_| 0));
            let mut night = Night {
                date: day,
                opponent,
                status: status_on(known, index, day, priced.chance),
                chance: priced.chance,
                minutes: priced.minutes,
                line: None,
                value: None,
                expected_line: None,
                expected_value: None,
                owed: None,
                available_minutes: None,
            };
            if request.owed {
                let (owed, available) = owed_on(state, p, index, priced.minutes);
                night.owed = Some(owed);
                night.available_minutes = Some(available);
            }
            match &weights {
                Some(w) => {
                    let value = weigh(&line, w);
                    night.value = Some(value);
                    night.expected_value = Some(value * priced.chance);
                    sum_value += value * priced.chance;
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
    /// Per minute over the rest of the season, at his usual share of the offense.
    pub rates: StatLine,
    /// The same now: what a game today is priced on, closing to `rates` over the days after it.
    pub near_rates: Option<StatLine>,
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
    /// His minutes so far, the newer games counting for more, as the season to come reads them.
    pub recent_minutes: Option<f64>,
    /// And as his next game does, leaning on the last few.
    pub recent_next: Option<f64>,
    /// Minutes gained per vacated minute.
    pub slope: Option<f64>,
    /// Regulars' minutes missing from his games so far, and expected ahead, a game.
    pub missing_so_far: Option<f64>,
    pub missing_ahead: Option<f64>,
    /// The share of his next game's minutes he is short of, coming back from an absence.
    pub short_next: f64,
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
            near_rates: p.near.as_ref().map(|near| StatLine::from_line(&near.rates)),
            games_played: parts.games_played,
            season_minutes: parts.season_minutes,
            prior_minutes: parts.prior_minutes,
            prior_games: parts.prior_games,
        },
        role: RoleExplain {
            minutes: p.minutes,
            recent_minutes: parts.recent_minutes,
            recent_next: p.recent_next,
            slope: parts.slope,
            missing_so_far: parts.missing_so_far,
            missing_ahead: parts.missing_ahead,
            short_next: p.short_next,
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
    /// The version its rows carry: the coefficients', and the status table's when one was read.
    pub coefficients: String,
    pub newest_box_score: Option<NaiveDate>,
    pub players: usize,
    /// Players with something known about an absence.
    pub absences: usize,
    pub basis: Basis,
    pub morning: Option<MorningRef>,
    /// The stored snapshot it was built beside.
    pub stored_run: Option<String>,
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
        basis: state.basis,
        morning: state.morning.clone(),
        stored_run: state.stored_run.clone(),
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

/// His remaining nights from `day` on.
fn nights_from(p: &Projection, day: NaiveDate) -> impl Iterator<Item = &GameAhead> {
    p.games_ahead.iter().filter(move |g| g.day >= day)
}

/// The nights `lines` serves him from `day` on: his team's in `state` (`State::nights`, the Cup final
/// included, which `games_ahead` leaves out).
fn served_from<'a>(state: &'a State, p: &Projection, day: NaiveDate) -> impl Iterator<Item = &'a NaiveDate> {
    let nights = p.team.as_ref().and_then(|t| state.nights.get(t)).map_or(&[][..], Vec::as_slice);
    nights.iter().filter(move |d| **d >= day)
}

/// Whose estimates differ between two states: any change counts, and a caller sets its own bar.
/// Expected games are counted from the later state's morning, so a night that has passed between the
/// two is not a move.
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
                // The nights `lines` serves, as each state prices them: that covers a night served but
                // not projected (the Cup final), whose price follows whichever run it falls in, and that
                // run can change when an earlier night passes; and every night against a team that has
                // played since, which gives up a little more or less than it did.
                let served_then: Vec<&NaiveDate> = served_from(from, then, to.as_of).collect();
                let served_now: Vec<&NaiveDate> = served_from(to, now, to.as_of).collect();
                let priced_moved = served_then != served_now
                    || from.rows.contains_key(pid) != to.rows.contains_key(pid)
                    || served_now.iter().any(|d| from.priced_on(*pid, **d) != to.priced_on(*pid, **d));
                // and whom each of those nights is against: a game rewritten with another opponent
                // keeps its date, and `lines` serves the opponent
                let opponent = |s: &State, p: &Projection, day: &NaiveDate| {
                    p.team.as_ref().and_then(|t| s.opponents.get(&(t.clone(), *day))).cloned()
                };
                let faced_moved = served_now.iter().any(|d| opponent(from, then, d) != opponent(to, now, d));
                let moved = !nights_from(then, to.as_of).eq(nights_from(now, to.as_of))
                    || priced_moved
                    || faced_moved
                    || then.rates != now.rates
                    || then.near.map(|n| n.rates) != now.near.map(|n| n.rates)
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
