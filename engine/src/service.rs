//! The engine as a service: it prices every player from what the tables hold now, and keeps the
//! state it built for `lines`, `rows`, `explain`, `state` and `changes`. It rebuilds when told to.
//!
//! Nothing here polls. gofer calls `POST /v1/rerun` with the events written to `ops.events`
//! (a verdict, a note, a schedule change, a player's team, a stored snapshot, a game's box score at
//! its final, last night's box scores) and as the day turns, and each call is one
//! `Engine::refresh`: a newly stored morning is built beside the stored snapshot and compared
//! (`check`); anything else rebuilds from what the tables hold now (`rerun`), and publishes a new
//! state only when a row or a night moved, or the day turned. A rebuild reads Postgres and takes a
//! few hundred milliseconds for the league, so every event rebuilds the whole state: the role
//! part's league-wide drift ties every player to every absence anyway.
//!
//! The day a state prices from is the fantasy day (`today`: it turns at 3 AM Eastern, as ESPN's
//! does), and a game of that day counts as played once its lines are in the game log, which the
//! live-stats run writes at the final. So nothing waits for the morning build: the stored snapshot
//! is the check, not the gate. Each new one is built beside and compared (`engine_shadow`, and
//! `MorningRef::matched` on the states that stand on it), and the state is published whatever the
//! comparison says. It writes nothing and calls nothing but Postgres.
//!
//! The data platform asks for a morning built to order (`Engine::read`, then `morning`): the same
//! reads for the day it names, answered with the rows, which it stores. That changes nothing here.
//! Once it stores those rows as the morning's snapshot, the comparison above is the engine beside
//! its own rows of a moment before, and a difference says the tables moved between the two reads or
//! the two were not asked alike (the analyst's notes).

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::{NaiveDate, NaiveDateTime, Utc};
use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;
use tokio_postgres::{Client, NoTls};

use crate::coefficients::Coefficients;
use crate::compare::{first_difference, same};
use crate::contract::{Basis, MorningRef, State};
use crate::experiments::bundled_ideas;
use crate::fit::trial::{trial, Trial, TrialRequest};
use crate::fit::{refit, Refit, RefitRequest};
use crate::load::{
    adopted_table, db, eastern, last_tips_of, load_inputs, minutes_before, newest_stored, nights_told, stored_rows,
    LoadError, Stored, Weights,
};
use crate::morning::{stands, StandingAnswer, StandingRequest};
use crate::opponent::Night;
use crate::replay;
use crate::snapshot::{build, projection_version, Inputs};
use crate::status_fit::{self, StatusFit, StatusFitRequest};
use crate::steps::{climbs, Climb};

/// Fifty to a hundred a day, and none failed in the week this was written. While there is no state yet
/// it is tried every `Settings::retry`, and after that each time gofer brings events.
pub static BUILDS: metrics_client::Metric = metrics_client::Metric::new(
    "engine.build",
    "The prices built again, from reading the tables to the new state. The label `basis` says on what: a new \
     `morning`, or a `rerun` of the one there is",
)
.unit("ms")
.alerts(&[metrics_client::InARow::new(
    3,
    metrics_client::Level::Warning,
    "The prices aren't built again",
    "The features server can't read the database, so the app shows the prices of its last build, or none after a \
     restart. Look for engine_check_failed and engine_db_unreachable in its logs.",
)]);

/// States kept for `changes`, newest last.
const KEPT: usize = 8;
/// Differences named in a comparison, by player id.
const EXAMPLES: usize = 10;
/// The hour (Eastern) a fantasy day turns, as ESPN's does: a game that ends after midnight counts
/// on the day it tipped.
pub const DAY_TURNS_HOUR_ET: i64 = 3;

/// The fantasy day at an Eastern wall-clock time.
pub fn fantasy_day(eastern: NaiveDateTime) -> NaiveDate {
    (eastern - chrono::Duration::hours(DAY_TURNS_HOUR_ET)).date()
}

/// How the service reads its inputs.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Postgres, read only.
    pub database_url: String,
    /// Whether the analyst's notes are read under the notes written by hand, as the data platform
    /// reads them once the analyst is live (`ANALYST_LIVE` there).
    pub analyst_live: bool,
    /// How long to wait before trying again while the first state cannot be built (no database,
    /// no stored snapshot yet). Once there is a state, nothing runs on a clock.
    pub retry: Duration,
    /// The day priced from: `None` follows the clock (`fantasy_day`); a test pins it.
    pub today: Option<NaiveDate>,
}

impl Settings {
    /// The day a build prices from, never before the morning it stands on.
    pub fn day_from(&self, morning: NaiveDate) -> NaiveDate {
        let today = self.today.unwrap_or_else(|| fantasy_day(eastern(Utc::now().naive_utc())));
        today.max(morning)
    }
}

/// One comparison of the engine's build with the stored morning it was built beside.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Shadow {
    pub as_of: chrono::NaiveDate,
    /// The data platform's run whose rows were compared.
    pub run_id: Option<String>,
    /// The state the engine built beside it.
    pub version: u64,
    pub checked_at: NaiveDateTime,
    pub players: usize,
    pub same: usize,
    pub differ: usize,
    /// Rows only the data platform stored, and only the engine built (named when the first were Python's).
    pub only_python: usize,
    pub only_rust: usize,
    /// The stored rows' version when it is not the one this build carries (its coefficients, and
    /// the status table it read): then the numbers were fitted differently and a difference says
    /// nothing about the build.
    pub coefficients_differ: Option<String>,
    /// The first differences, by player: `player: path: stored <a> built <b>`.
    pub examples: Vec<String>,
    pub load_ms: f64,
    pub build_ms: f64,
}

impl Shadow {
    pub fn clean(&self) -> bool {
        self.differ == 0 && self.only_python == 0 && self.only_rust == 0 && self.coefficients_differ.is_none()
    }
}

/// What one refresh did.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Refreshed {
    /// A newly stored morning, built beside it and compared (`matched` false when the day had
    /// already turned past it: nothing to compare).
    Morning { matched: bool },
    /// Rebuilt from what the tables hold now: `players` rows moved, `teams` had nights or
    /// opponents change, or the day turned (`as_of`).
    Rerun { players: usize, teams: Vec<String>, as_of: NaiveDate },
    /// Rebuilt, and nothing moved: no new state.
    Unchanged,
    /// The stored snapshot was being replaced while it was read: nothing built (ask again).
    Replaced,
    /// No snapshot stored yet, so nothing to build on.
    NoSnapshot,
}

impl Refreshed {
    /// Whether it put a new state up, so there are new prices to answer from.
    pub fn published(&self) -> bool {
        matches!(self, Refreshed::Morning { .. } | Refreshed::Rerun { .. })
    }
}

/// The connection a refresh reads through, and the stored snapshot last built beside.
#[derive(Default)]
struct Link {
    client: Option<Client>,
    seen: Option<Stored>,
}

/// What a morning built to order is worked out from.
pub struct Reads {
    pub inputs: Inputs,
    /// The coefficients in force when it was read.
    pub coefficients: Coefficients,
}

/// The engine's states and its last comparison, shared with the HTTP side.
pub struct Engine {
    /// The coefficients this build carries. It prices on the newest refit of them adopted since,
    /// when there is one: `Weights::in_force`, asked anew by every build.
    own: Weights,
    states: RwLock<Vec<Arc<State>>>,
    shadow: RwLock<Option<Shadow>>,
    /// Why there is no state yet, or what the last check failed on.
    problem: RwLock<Option<String>>,
    /// Where it reads, for `refresh`; none for an engine fed by hand (tests).
    settings: Option<Settings>,
    /// One refresh at a time.
    link: tokio::sync::Mutex<Link>,
    /// One refit at a time.
    refitting: Arc<tokio::sync::Semaphore>,
}

/// Connect `link`, or reconnect it when its connection has closed.
async fn connect(link: &mut Link, settings: &Settings) -> Result<(), String> {
    if link.client.as_ref().is_some_and(|client| !client.is_closed()) {
        return Ok(());
    }
    link.client = Some(open(settings).await?);
    Ok(())
}

/// A connection of its own, which may read the `nba` schema and nothing else: Postgres refuses the rest
/// (migration 0102 in the backend makes the role).
async fn open(settings: &Settings) -> Result<Client, String> {
    let mut config: tokio_postgres::Config =
        settings.database_url.parse().map_err(|e| format!("DATABASE_URL can't be read: {e}"))?;
    config.options("-c role=features");
    match config.connect(NoTls).await {
        Ok((client, connection)) => {
            tokio::spawn(async move {
                if let Err(e) = connection.await {
                    tracing::warn!(event = "engine_db_connection_lost", error = %e);
                }
            });
            Ok(client)
        }
        Err(e) => {
            // Postgres' own words too: a role that is refused is not a database that is down
            let why = format!("database unreachable: {}", db(e));
            tracing::warn!(event = "engine_db_unreachable", error = %why);
            Err(why)
        }
    }
}

/// Why a refit came to nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoRefit {
    /// Another is being worked out.
    Busy,
    /// The engine is off, or the seasons can't be read.
    Unread(String),
    /// The seasons can't be fitted on.
    Unfit(String),
}

impl Engine {
    pub fn new(own: Weights) -> Self {
        Engine {
            own,
            states: RwLock::new(Vec::new()),
            shadow: RwLock::new(None),
            problem: RwLock::new(Some("starting: no state built yet".to_string())),
            settings: None,
            link: tokio::sync::Mutex::new(Link::default()),
            refitting: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }

    /// An engine that reads Postgres on `refresh`.
    pub fn reading(own: Weights, settings: Settings) -> Self {
        Engine { settings: Some(settings), ..Engine::new(own) }
    }

    /// Bring the state up to what the tables hold now: one call per batch of events. Connects (or
    /// reconnects) first. One at a time; a failure keeps the state already built.
    pub async fn refresh(&self) -> Result<Refreshed, String> {
        let Some(settings) = &self.settings else {
            return Err("this engine reads no database".into());
        };
        let mut link = self.link.lock().await;
        let started = Instant::now();
        if let Err(why) = connect(&mut link, settings).await {
            BUILDS.failed("the database can't be reached", metrics_client::more().took(started.elapsed()));
            self.set_problem(Some(why.clone()));
            return Err(why);
        }
        let Link { client, seen } = &mut *link;
        let client = client.as_ref().expect("connected above");
        match refresh_with(self, client, settings, seen).await {
            Ok(done) => {
                let basis = match done {
                    Refreshed::Morning { .. } => Some("morning"),
                    Refreshed::Rerun { .. } | Refreshed::Unchanged => Some("rerun"),
                    Refreshed::Replaced | Refreshed::NoSnapshot => None, // nothing was built
                };
                if let Some(basis) = basis {
                    BUILDS.ok(metrics_client::more().label("basis", basis).took(started.elapsed()));
                }
                Ok(done)
            }
            Err(e) => {
                BUILDS.failed("the tables can't be read", metrics_client::more().took(started.elapsed()));
                tracing::warn!(event = "engine_check_failed", error = %e);
                let why = format!("last check failed: {e}");
                self.set_problem(Some(why.clone()));
                Err(why)
            }
        }
    }

    /// What a morning of `season` priced from `as_of` reads, from what the tables hold now, with
    /// the analyst's notes when `analyst` asks for them, and the coefficients in force: the reads
    /// behind a morning built to order (`morning`). It takes its turn with `refresh` on the one connection, and leaves the state
    /// answered from, and what is known about it, as they are.
    pub async fn read(&self, season: &str, as_of: NaiveDate, analyst: bool) -> Result<Reads, String> {
        let Some(settings) = &self.settings else {
            return Err("this engine reads no database".into());
        };
        let mut link = self.link.lock().await;
        connect(&mut link, settings).await?;
        let client = link.client.as_ref().expect("connected above");
        let reads = async {
            let coefficients = Weights::in_force(client, &self.own).await?.read;
            let (inputs, _games) = load_inputs(client, season, as_of, analyst).await?;
            Ok::<_, LoadError>(Reads { inputs, coefficients })
        };
        match reads.await {
            Ok(reads) => Ok(reads),
            Err(e) => {
                tracing::warn!(event = "engine_read_failed", season, as_of = %as_of, error = %e);
                Err(format!("the morning's reads failed: {e}"))
            }
        }
    }

    /// How the notes asked about stand on their morning, read from when their players last played.
    pub async fn standings(&self, req: &StandingRequest) -> Result<StandingAnswer, String> {
        let Some(settings) = &self.settings else {
            return Err("this engine reads no database".into());
        };
        let mut link = self.link.lock().await;
        connect(&mut link, settings).await?;
        let client = link.client.as_ref().expect("connected above");
        // through the day, as a morning reads the season (`load_inputs`)
        match last_tips_of(client, &req.players(), &req.season, req.as_of + chrono::Duration::days(1)).await {
            Ok(last_played) => Ok(stands(req, &last_played)),
            Err(e) => {
                tracing::warn!(event = "engine_standings_unread", as_of = %req.as_of, error = %e);
                Err(format!("when the notes' players last played could not be read: {e}"))
            }
        }
    }

    /// The chance behind each injury status, fitted on the samples sent: who of them was a regular is read here.
    pub async fn status_fit(&self, req: &StatusFitRequest) -> Result<StatusFit, String> {
        let Some(settings) = &self.settings else {
            return Err("this engine reads no database".into());
        };
        let Some(days) = req.days() else {
            return Ok(status_fit::fit(req, &HashMap::new()));
        };
        let mut link = self.link.lock().await;
        connect(&mut link, settings).await?;
        let client = link.client.as_ref().expect("connected above");
        match minutes_before(client, &req.players(), days).await {
            Ok(minutes) => Ok(status_fit::fit(req, &minutes)),
            Err(e) => {
                tracing::warn!(event = "engine_status_minutes_unread", error = %e);
                Err(format!("the games behind the samples could not be read: {e}"))
            }
        }
    }

    /// What `day` does to each player's line, as readers were told it on the morning of `as_of`: from
    /// the inputs stored with that morning's rows. Empty for a morning whose nights were not sized.
    pub async fn nights_told(&self, as_of: NaiveDate, day: NaiveDate) -> Result<HashMap<i64, Night>, String> {
        let Some(settings) = &self.settings else {
            return Err("this engine reads no database".into());
        };
        let mut link = self.link.lock().await;
        connect(&mut link, settings).await?;
        let client = link.client.as_ref().expect("connected above");
        nights_told(client, as_of, day).await.map_err(|e| {
            tracing::warn!(event = "engine_saved_morning_unread", as_of = %as_of, error = %e);
            format!("the morning's saved inputs failed: {e}")
        })
    }

    /// The steps behind every player's line on `night`, as the morning of `as_of` knew it, on the
    /// coefficients in force (`steps::climbs`). It reads through a connection of its own: a morning
    /// whose inputs were not saved takes a whole season's tables, and no price waits for that.
    pub async fn climbs(
        &self,
        season: &str,
        as_of: NaiveDate,
        night: NaiveDate,
    ) -> Result<HashMap<i64, Climb>, String> {
        let Some(settings) = &self.settings else {
            return Err("this engine reads no database".into());
        };
        let client = open(settings).await?;
        let reads = async {
            let live = Weights::in_force(&client, &self.own).await?;
            let (inputs, analyst) = replay::load::morning_read(&client, season, as_of).await?;
            Ok::<_, LoadError>((live, inputs, analyst))
        };
        let (live, inputs, analyst) = reads.await.map_err(|e| format!("the morning's reads failed: {e}"))?;
        drop(client);
        let work = tokio::task::spawn_blocking(move || climbs(&inputs, &live.doc, &bundled_ideas()?, analyst, night));
        work.await.map_err(|e| format!("the steps failed: {e}"))?
    }

    /// The model's numbers fitted again on past seasons, held to the ones in force (`fit::refit`):
    /// minutes of work on `threads` threads. It reads through a connection of its own, so no price
    /// waits for it, and one is worked out at a time.
    pub async fn refit(&self, req: RefitRequest, threads: usize) -> Result<Refit, NoRefit> {
        let Some(settings) = &self.settings else {
            return Err(NoRefit::Unread("this engine reads no database".into()));
        };
        let turn = self.refitting.clone().try_acquire_owned().map_err(|_| NoRefit::Busy)?;
        let client = open(settings).await.map_err(NoRefit::Unread)?;
        let reads = async {
            let live = Weights::in_force(&client, &self.own).await?;
            let chances = adopted_table(&client).await?;
            let mut seasons = Vec::new();
            for label in &req.seasons {
                seasons.push(replay::load::season(&client, label, Some(&req.preseason)).await?);
            }
            Ok::<_, LoadError>((live, chances, seasons))
        };
        let (live, chances, seasons) =
            reads.await.map_err(|e| NoRefit::Unread(format!("the seasons' reads failed: {e}")))?;
        drop(client);
        let own = self.own.read.version.clone();
        let work = tokio::task::spawn_blocking(move || {
            // held until the work ends, also when nobody waits for its answer any more
            let _turn = turn;
            refit(&seasons, &chances, &own, &live, &req.weights, threads)
        });
        work.await.map_err(|e| NoRefit::Unfit(format!("the refit failed: {e}")))?.map_err(NoRefit::Unfit)
    }

    /// A refit beside the numbers in force, on the nights since it was made (`fit::trial`): a few
    /// seconds, most of them the reads. It takes its turn with the refits, on a connection of its own.
    pub async fn trial(&self, req: TrialRequest, threads: usize) -> Result<Trial, NoRefit> {
        let Some(settings) = &self.settings else {
            return Err(NoRefit::Unread("this engine reads no database".into()));
        };
        let turn = self.refitting.clone().try_acquire_owned().map_err(|_| NoRefit::Busy)?;
        let client = open(settings).await.map_err(NoRefit::Unread)?;
        let reads = async {
            let live = Weights::in_force(&client, &self.own).await?;
            let season = replay::load::season(&client, &req.season, None).await?;
            let saved = replay::load::saved_mornings(&client, &req.season, Some(&req.nights)).await?;
            Ok::<_, LoadError>((live, season, saved))
        };
        let (live, season, saved) =
            reads.await.map_err(|e| NoRefit::Unread(format!("the nights' reads failed: {e}")))?;
        let refit = Weights::version(&client, &self.own, req.version).await;
        let refit = refit.map_err(|e| NoRefit::Unfit(e.to_string()))?;
        drop(client);
        if refit.read.version == live.read.version {
            return Err(NoRefit::Unfit(format!(
                "model version {} is in force: there is nothing to hold it to",
                req.version
            )));
        }
        let work = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            trial(&season, &saved, &live.read, &refit.read, &req.weights, threads)
        });
        work.await.map_err(|e| NoRefit::Unfit(format!("the trial failed: {e}")))?.map_err(NoRefit::Unfit)
    }

    /// The newest state, which every call is answered from.
    pub fn current(&self) -> Option<Arc<State>> {
        self.states.read().unwrap().last().cloned()
    }

    /// A state kept from before, by version.
    pub fn state(&self, version: u64) -> Option<Arc<State>> {
        self.states.read().unwrap().iter().find(|s| s.version == version).cloned()
    }

    pub fn shadow(&self) -> Option<Shadow> {
        self.shadow.read().unwrap().clone()
    }

    pub fn problem(&self) -> Option<String> {
        self.problem.read().unwrap().clone()
    }

    fn set_problem(&self, problem: Option<String>) {
        *self.problem.write().unwrap() = problem;
    }

    /// Make `state` the one answered from, keeping a few before it for `changes`.
    pub fn publish(&self, state: State) {
        let mut states = self.states.write().unwrap();
        states.push(Arc::new(state));
        let extra = states.len().saturating_sub(KEPT);
        states.drain(..extra);
    }

    /// One more than the state answering now. A process's first state is numbered from the clock
    /// in milliseconds, so the numbers keep rising across a restart: an earlier process would need
    /// more rebuilds than milliseconds it ran (a few a day, against a build that reads Postgres) to
    /// reach it. A `since` kept from before a restart names no state here and is answered 410,
    /// never with another process's changes. Below 2^53, so a JSON reader keeps it exact.
    fn next_version(&self) -> u64 {
        let first = || u64::try_from(Utc::now().timestamp_millis()).unwrap_or(1).max(1);
        self.current().map_or_else(first, |s| s.version + 1)
    }
}

/// Compare the engine's rows with the stored ones. `stored` holds only the stored run's.
pub fn compare(state: &State, stored: &IndexMap<i64, Value>) -> (usize, usize, usize, usize, Vec<String>) {
    let (mut same_rows, mut differ, mut only_rust) = (0, 0, 0);
    let mut examples = Vec::new();
    let mut players: Vec<&i64> = state.rows.keys().collect();
    players.sort();
    for pid in players {
        let ours = serde_json::to_value(&state.rows[pid]).expect("a row serializes");
        match stored.get(pid) {
            None => {
                only_rust += 1;
                if examples.len() < EXAMPLES {
                    examples.push(format!("{pid}: only the engine has a row"));
                }
            }
            Some(theirs) if same(theirs, &ours) => same_rows += 1,
            Some(theirs) => {
                differ += 1;
                if examples.len() < EXAMPLES {
                    let why = first_difference("row", theirs, &ours).unwrap_or_else(|| "the rows differ".into());
                    examples.push(format!("{pid}: {why}"));
                }
            }
        }
    }
    let only_python = stored.keys().filter(|pid| !state.rows.contains_key(pid)).count();
    if only_python > 0 && examples.len() < EXAMPLES {
        let mut missing: Vec<&i64> = stored.keys().filter(|pid| !state.rows.contains_key(pid)).collect();
        missing.sort();
        for pid in missing.into_iter().take(EXAMPLES - examples.len()) {
            examples.push(format!("{pid}: only the data platform has a row"));
        }
    }
    (same_rows, differ, only_python, only_rust, examples)
}

/// One look at the stored snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checked {
    /// New, built beside and compared: whether every row matched. Published either way.
    New { matched: bool },
    /// The one already built beside.
    Same,
    /// Being replaced while it was read: nothing built.
    Replaced,
    /// None stored yet.
    Nothing,
}

/// One look at the stored snapshot: when it is new, build from what the tables hold now and publish,
/// compared with it when it is the day's (after the day has turned past it, nothing to compare).
pub async fn check(
    engine: &Engine,
    client: &Client,
    settings: &Settings,
    seen: &mut Option<Stored>,
) -> Result<Checked, LoadError> {
    let Some(stored) = newest_stored(client).await? else {
        if engine.current().is_none() {
            engine.set_problem(Some("no cv_live snapshot stored yet".into()));
        }
        return Ok(Checked::Nothing);
    };
    if seen.as_ref() == Some(&stored) {
        // read fine and nothing new: whatever failed before has recovered
        engine.set_problem(None);
        return Ok(Checked::Same);
    }
    let started = Instant::now();
    let as_of = settings.day_from(stored.as_of);
    let coefficients = Weights::in_force(client, &engine.own).await?.read;
    let (inputs, games) = load_inputs(client, &stored.season, as_of, settings.analyst_live).await?;
    let rows = stored_rows(client, &stored).await?;
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
    if rows.len() as i64 != stored.players {
        tracing::info!(event = "engine_snapshot_replaced", as_of = %stored.as_of, run_id = ?stored.run_id);
        return Ok(Checked::Replaced);
    }
    let started = Instant::now();
    let built = build(&inputs, &coefficients);
    // what this build's rows are named: the coefficients and the status table it read
    let built_version = projection_version(&coefficients, inputs.status_table);
    let mut state =
        State::new(engine.next_version(), eastern(Utc::now().naive_utc()), &inputs, built, &coefficients, &games);
    state.stored_run = stored.run_id.clone();
    state.basis = Basis::Morning;
    let build_ms = started.elapsed().as_secs_f64() * 1000.0;
    if as_of != stored.as_of {
        // the day turned before this morning was stored (a restart, a build that never came)
        tracing::info!(
            event = "engine_shadow",
            outcome = "behind",
            as_of = %stored.as_of,
            run_id = ?stored.run_id,
            day = %as_of,
            version = state.version,
            load_ms,
            build_ms,
        );
        state.morning = Some(MorningRef {
            version: state.version,
            as_of: stored.as_of,
            stored_run: stored.run_id.clone(),
            matched: false,
        });
        engine.publish(state);
        engine.set_problem(None);
        *seen = Some(stored);
        return Ok(Checked::New { matched: false });
    }
    let (same_rows, differ, only_python, only_rust, examples) = compare(&state, &rows);
    let stored_version = rows.values().find_map(|row| row["raw"]["version"].as_str().map(str::to_string));
    let shadow = Shadow {
        as_of: stored.as_of,
        run_id: stored.run_id.clone(),
        version: state.version,
        checked_at: state.built_at,
        players: state.rows.len(),
        same: same_rows,
        differ,
        only_python,
        only_rust,
        coefficients_differ: stored_version.filter(|v| *v != built_version),
        examples,
        load_ms,
        build_ms,
    };
    tracing::info!(
        event = "engine_shadow",
        outcome = if shadow.clean() { "same" } else { "mismatch" },
        as_of = %shadow.as_of,
        run_id = ?shadow.run_id,
        version = shadow.version,
        players = shadow.players,
        same = shadow.same,
        differ = shadow.differ,
        only_python = shadow.only_python,
        only_rust = shadow.only_rust,
        coefficients_differ = ?shadow.coefficients_differ,
        examples = ?shadow.examples,
        load_ms = shadow.load_ms,
        build_ms = shadow.build_ms,
    );
    let matched = shadow.clean();
    state.morning =
        Some(MorningRef { version: state.version, as_of: stored.as_of, stored_run: stored.run_id.clone(), matched });
    engine.publish(state);
    *engine.shadow.write().unwrap() = Some(shadow);
    engine.set_problem(None);
    *seen = Some(stored);
    Ok(Checked::New { matched })
}

/// Rebuild from what the tables hold now (a verdict, a note, the schedule, a player's team or
/// position, a game's box score since the build), on the day as it stands (`Settings::day_from`).
/// A new state is published only when a row, a night, what a team gives up or a position moved (a
/// position can move `owed` shares and leave every row as it was), or the day turned; it carries the
/// morning it stands on.
pub async fn rerun(engine: &Engine, client: &Client, settings: &Settings) -> Result<Refreshed, LoadError> {
    let Some(current) = engine.current() else {
        return Ok(Refreshed::NoSnapshot);
    };
    let started = Instant::now();
    let as_of = settings.day_from(current.as_of);
    let coefficients = Weights::in_force(client, &engine.own).await?.read;
    let (inputs, games) = load_inputs(client, &current.season, as_of, settings.analyst_live).await?;
    let built = build(&inputs, &coefficients);
    let mut state =
        State::new(engine.next_version(), eastern(Utc::now().naive_utc()), &inputs, built, &coefficients, &games);
    state.stored_run = current.stored_run.clone();
    state.basis = Basis::Rerun;
    state.morning = current.morning.clone();
    let players = state.rows_moved(&current);
    let teams = current.schedule_changes(&games);
    let against = state.against != current.against;
    let positions = state.positions.of != current.positions.of;
    let turned = as_of != current.as_of;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    engine.set_problem(None);
    if players == 0 && teams.is_empty() && !against && !positions && !turned {
        tracing::info!(event = "engine_rerun", outcome = "unchanged", as_of = %current.as_of, ms);
        return Ok(Refreshed::Unchanged);
    }
    tracing::info!(
        event = "engine_rerun",
        outcome = "published",
        as_of = %state.as_of,
        version = state.version,
        players,
        teams = ?teams,
        against,
        positions,
        turned,
        ms,
    );
    engine.publish(state);
    Ok(Refreshed::Rerun { players, teams, as_of })
}

/// A newly stored morning is built and compared; otherwise the current one is rerun.
pub async fn refresh_with(
    engine: &Engine,
    client: &Client,
    settings: &Settings,
    seen: &mut Option<Stored>,
) -> Result<Refreshed, LoadError> {
    match check(engine, client, settings, seen).await? {
        Checked::New { matched } => Ok(Refreshed::Morning { matched }),
        Checked::Replaced => Ok(Refreshed::Replaced),
        Checked::Nothing => Ok(Refreshed::NoSnapshot),
        Checked::Same => rerun(engine, client, settings).await,
    }
}

/// Build the first state: refresh until there is one, waiting `retry` between tries (no database
/// yet, no stored snapshot yet). After that the engine waits to be told (`Engine::refresh`).
pub async fn run(engine: Arc<Engine>) {
    let retry = engine.settings.as_ref().map_or(Duration::from_secs(30), |s| s.retry);
    loop {
        match engine.refresh().await {
            Ok(done) if engine.current().is_some() => {
                tracing::info!(event = "engine_started", refreshed = ?done);
                return;
            }
            Ok(done) => tracing::info!(event = "engine_waiting", refreshed = ?done),
            Err(_) => {} // logged by refresh
        }
        tokio::time::sleep(retry).await;
    }
}
