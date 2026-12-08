//! The engine as a service (step 2, in shadow): it watches the data platform's stored snapshot,
//! builds the same morning itself from the same tables each time a new one is stored, compares
//! every player's row with the stored one, and keeps the state it built for `lines`, `explain`,
//! `state` and `changes`.
//!
//! A snapshot is stored once a morning, and again when a note is saved or the analyst's run lands
//! (each under a new pipeline run). The engine polls for that every `poll` and rebuilds within one
//! poll of it, from what the tables hold then: a verdict written between the two reads can make a
//! player differ, which the comparison names. Between snapshots it rereads the schedule each poll,
//! so a game added after the build is served as the backend prices it. It writes nothing and calls
//! nothing but Postgres.

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::{NaiveDateTime, Utc};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;
use tokio_postgres::{Client, NoTls};

use crate::coefficients::Coefficients;
use crate::compare::{first_difference, same};
use crate::contract::State;
use crate::load::{eastern, load_inputs, newest_stored, schedule_from, stored_rows, LoadError, Stored};
use crate::snapshot::build;

/// States kept for `changes`, newest last.
const KEPT: usize = 8;
/// Differences named in a comparison, by player id.
const EXAMPLES: usize = 10;

/// How the service reads its inputs.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Postgres, read only.
    pub database_url: String,
    /// Whether the analyst's notes are read under the notes written by hand, as the data platform
    /// reads them once the analyst is live (`ANALYST_LIVE` there).
    pub analyst_live: bool,
    pub poll: Duration,
}

/// One comparison of the engine's morning with the stored one.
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
    /// Rows only the data platform stored, and only the engine built.
    pub only_python: usize,
    pub only_rust: usize,
    /// The stored rows' coefficients when they are not the ones this build carries: then the
    /// numbers were fitted differently and a difference says nothing about the port.
    pub coefficients_differ: Option<String>,
    /// The first differences, by player: `player: path: python <a> rust <b>`.
    pub examples: Vec<String>,
    pub load_ms: f64,
    pub build_ms: f64,
}

impl Shadow {
    pub fn clean(&self) -> bool {
        self.differ == 0 && self.only_python == 0 && self.only_rust == 0 && self.coefficients_differ.is_none()
    }
}

/// The engine's states and its last comparison, shared with the HTTP side.
pub struct Engine {
    pub coefficients: Coefficients,
    states: RwLock<Vec<Arc<State>>>,
    shadow: RwLock<Option<Shadow>>,
    /// Why there is no state yet, or what the last check failed on.
    problem: RwLock<Option<String>>,
}

impl Engine {
    pub fn new(coefficients: Coefficients) -> Self {
        Engine {
            coefficients,
            states: RwLock::new(Vec::new()),
            shadow: RwLock::new(None),
            problem: RwLock::new(Some("starting: no state built yet".to_string())),
        }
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

/// Compare the engine's rows with the stored ones. `python` holds only the stored run's rows.
pub fn compare(state: &State, python: &IndexMap<i64, Value>) -> (usize, usize, usize, usize, Vec<String>) {
    let (mut same_rows, mut differ, mut only_rust) = (0, 0, 0);
    let mut examples = Vec::new();
    let mut players: Vec<&i64> = state.rows.keys().collect();
    players.sort();
    for pid in players {
        let ours = serde_json::to_value(&state.rows[pid]).expect("a row serializes");
        match python.get(pid) {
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
    let only_python = python.keys().filter(|pid| !state.rows.contains_key(pid)).count();
    if only_python > 0 && examples.len() < EXAMPLES {
        let mut missing: Vec<&i64> = python.keys().filter(|pid| !state.rows.contains_key(pid)).collect();
        missing.sort();
        for pid in missing.into_iter().take(EXAMPLES - examples.len()) {
            examples.push(format!("{pid}: only the data platform has a row"));
        }
    }
    (same_rows, differ, only_python, only_rust, examples)
}

/// One look at the stored snapshot: when it is new, build beside it and compare. Returns whether
/// it was new and fully compared (a snapshot replaced while it was read is tried again next poll).
pub async fn check(
    engine: &Engine,
    client: &Client,
    settings: &Settings,
    seen: &mut Option<Stored>,
) -> Result<bool, LoadError> {
    let Some(stored) = newest_stored(client).await? else {
        if engine.current().is_none() {
            engine.set_problem(Some("no cv_live snapshot stored yet".into()));
        }
        return Ok(false);
    };
    if seen.as_ref() == Some(&stored) {
        follow_schedule(engine, client).await?;
        // read fine and nothing new: whatever failed before has recovered
        engine.set_problem(None);
        return Ok(false);
    }
    let started = Instant::now();
    let (inputs, games) = load_inputs(client, &stored.season, stored.as_of, settings.analyst_live).await?;
    let python = stored_rows(client, &stored).await?;
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
    if python.len() as i64 != stored.players {
        tracing::info!(event = "engine_snapshot_replaced", as_of = %stored.as_of, run_id = ?stored.run_id);
        return Ok(false);
    }
    let started = Instant::now();
    let built = build(&inputs, &engine.coefficients);
    let mut state = State::new(
        engine.next_version(),
        eastern(Utc::now().naive_utc()),
        &inputs,
        built,
        &engine.coefficients,
        &games,
    );
    state.stored_run = stored.run_id.clone();
    let build_ms = started.elapsed().as_secs_f64() * 1000.0;
    let (same_rows, differ, only_python, only_rust, examples) = compare(&state, &python);
    let stored_version = python.values().find_map(|row| row["raw"]["version"].as_str().map(str::to_string));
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
        coefficients_differ: stored_version.filter(|v| *v != engine.coefficients.version),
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
    engine.publish(state);
    *engine.shadow.write().unwrap() = Some(shadow);
    engine.set_problem(None);
    *seen = Some(stored);
    Ok(true)
}

/// Between snapshots, keep the nights served on the schedule as it stands: a game added, moved or
/// dropped after the morning's build (a Cup knockout game, a postponement) reaches the backend's
/// prices at once, so it reaches `lines` within a poll, as a new state with the morning's rows.
async fn follow_schedule(engine: &Engine, client: &Client) -> Result<(), LoadError> {
    let Some(current) = engine.current() else {
        return Ok(());
    };
    let games = schedule_from(client, &current.season, current.as_of).await?;
    let teams = current.schedule_changes(&games);
    if teams.is_empty() {
        return Ok(());
    }
    let state = current.with_schedule(engine.next_version(), eastern(Utc::now().naive_utc()), &games);
    tracing::info!(event = "engine_schedule", as_of = %state.as_of, version = state.version, teams = ?teams);
    engine.publish(state);
    Ok(())
}

/// Watch the stored snapshot for good: connect, check every `poll`, reconnect after a lost
/// connection. A failed check keeps the state already built.
pub async fn run(engine: Arc<Engine>, settings: Settings) {
    let mut seen: Option<Stored> = None;
    loop {
        match tokio_postgres::connect(&settings.database_url, NoTls).await {
            Err(e) => {
                tracing::warn!(event = "engine_db_unreachable", error = %e);
                engine.set_problem(Some(format!("database unreachable: {e}")));
            }
            Ok((client, connection)) => {
                tokio::spawn(async move {
                    if let Err(e) = connection.await {
                        tracing::warn!(event = "engine_db_connection_lost", error = %e);
                    }
                });
                while !client.is_closed() {
                    if let Err(e) = check(&engine, &client, &settings, &mut seen).await {
                        tracing::warn!(event = "engine_check_failed", error = %e);
                        engine.set_problem(Some(format!("last check failed: {e}")));
                    }
                    tokio::time::sleep(settings.poll).await;
                }
            }
        }
        tokio::time::sleep(settings.poll).await;
    }
}
