//! The engine as a service: it builds the data platform's stored morning itself from the same
//! tables, compares every player's row with the stored one, and keeps the state it built for
//! `lines`, `rows`, `explain`, `state` and `changes`. During the day it rebuilds when told to.
//!
//! Nothing here polls. cron-runner calls `POST /v1/rerun` with the events written to `ops.events`
//! (a verdict, a note, a schedule change, a player's team, a stored snapshot, last night's box
//! scores), and each call is one `Engine::refresh`: a newly stored morning is built beside the
//! stored snapshot and compared (`check`); anything else rebuilds the current morning from what the
//! tables hold now (`rerun`), and publishes a new state only when a row or a night moved. A rebuild
//! reads Postgres and takes a few hundred milliseconds for the league, so every event rebuilds the
//! whole state: the role part's league-wide drift ties every player to every absence anyway.
//!
//! The morning a state stands on says whether it matched the stored snapshot in full
//! (`MorningRef::matched`): the backend reads the engine's numbers only on such a day. A rerun
//! differs from the stored snapshot by design, and a restart rebuilds from what the tables hold at
//! the time, so a morning first built after a verdict has moved anything reads as not matched until
//! the next one. It writes nothing and calls nothing but Postgres.

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::{NaiveDateTime, Utc};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;
use tokio_postgres::{Client, NoTls};

use crate::coefficients::Coefficients;
use crate::compare::{first_difference, same};
use crate::contract::{Basis, MorningRef, State};
use crate::load::{eastern, load_inputs, newest_stored, stored_rows, LoadError, Stored};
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
    /// How long to wait before trying again while the first state cannot be built (no database,
    /// no stored snapshot yet). Once there is a state, nothing runs on a clock.
    pub retry: Duration,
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

/// What one refresh did.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Refreshed {
    /// A newly stored morning, built beside it and compared.
    Morning { matched: bool },
    /// Rebuilt from what the tables hold now: `players` rows moved, `teams` had nights or
    /// opponents change.
    Rerun { players: usize, teams: Vec<String> },
    /// Rebuilt, and nothing moved: no new state.
    Unchanged,
    /// The stored snapshot was being replaced while it was read: nothing built (ask again).
    Replaced,
    /// No snapshot stored yet, so nothing to build on.
    NoSnapshot,
}

/// The connection a refresh reads through, and the stored snapshot last built beside.
#[derive(Default)]
struct Link {
    client: Option<Client>,
    seen: Option<Stored>,
}

/// The engine's states and its last comparison, shared with the HTTP side.
pub struct Engine {
    pub coefficients: Coefficients,
    states: RwLock<Vec<Arc<State>>>,
    shadow: RwLock<Option<Shadow>>,
    /// Why there is no state yet, or what the last check failed on.
    problem: RwLock<Option<String>>,
    /// Where it reads, for `refresh`; none for an engine fed by hand (tests).
    settings: Option<Settings>,
    /// One refresh at a time.
    link: tokio::sync::Mutex<Link>,
}

impl Engine {
    pub fn new(coefficients: Coefficients) -> Self {
        Engine {
            coefficients,
            states: RwLock::new(Vec::new()),
            shadow: RwLock::new(None),
            problem: RwLock::new(Some("starting: no state built yet".to_string())),
            settings: None,
            link: tokio::sync::Mutex::new(Link::default()),
        }
    }

    /// An engine that reads Postgres on `refresh`.
    pub fn reading(coefficients: Coefficients, settings: Settings) -> Self {
        Engine { settings: Some(settings), ..Engine::new(coefficients) }
    }

    /// Bring the state up to what the tables hold now: one call per batch of events. Connects (or
    /// reconnects) first. One at a time; a failure keeps the state already built.
    pub async fn refresh(&self) -> Result<Refreshed, String> {
        let Some(settings) = &self.settings else {
            return Err("this engine reads no database".into());
        };
        let mut link = self.link.lock().await;
        if link.client.as_ref().is_none_or(Client::is_closed) {
            match tokio_postgres::connect(&settings.database_url, NoTls).await {
                Ok((client, connection)) => {
                    tokio::spawn(async move {
                        if let Err(e) = connection.await {
                            tracing::warn!(event = "engine_db_connection_lost", error = %e);
                        }
                    });
                    link.client = Some(client);
                }
                Err(e) => {
                    tracing::warn!(event = "engine_db_unreachable", error = %e);
                    let why = format!("database unreachable: {e}");
                    self.set_problem(Some(why.clone()));
                    return Err(why);
                }
            }
        }
        let Link { client, seen } = &mut *link;
        let client = client.as_ref().expect("connected above");
        match refresh_with(self, client, settings, seen).await {
            Ok(done) => Ok(done),
            Err(e) => {
                tracing::warn!(event = "engine_check_failed", error = %e);
                let why = format!("last check failed: {e}");
                self.set_problem(Some(why.clone()));
                Err(why)
            }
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

/// One look at the stored snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checked {
    /// New, built beside and compared: whether every row matched.
    New { matched: bool },
    /// The one already built beside.
    Same,
    /// Being replaced while it was read: nothing built.
    Replaced,
    /// None stored yet.
    Nothing,
}

/// One look at the stored snapshot: when it is new, build beside it and compare.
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
    let (inputs, games) = load_inputs(client, &stored.season, stored.as_of, settings.analyst_live).await?;
    let python = stored_rows(client, &stored).await?;
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
    if python.len() as i64 != stored.players {
        tracing::info!(event = "engine_snapshot_replaced", as_of = %stored.as_of, run_id = ?stored.run_id);
        return Ok(Checked::Replaced);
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
    let matched = shadow.clean();
    state.basis = Basis::Morning;
    state.morning =
        Some(MorningRef { version: state.version, as_of: state.as_of, stored_run: stored.run_id.clone(), matched });
    engine.publish(state);
    *engine.shadow.write().unwrap() = Some(shadow);
    engine.set_problem(None);
    *seen = Some(stored);
    Ok(Checked::New { matched })
}

/// Rebuild the current morning from what the tables hold now (a verdict, a note, the schedule, a
/// player's team or position since the build), beside the same stored snapshot. A new state is
/// published only when a row, a night or a position moved (a position can move `owed` shares and
/// leave every row as it was); it carries the morning it stands on.
pub async fn rerun(engine: &Engine, client: &Client, settings: &Settings) -> Result<Refreshed, LoadError> {
    let Some(current) = engine.current() else {
        return Ok(Refreshed::NoSnapshot);
    };
    let started = Instant::now();
    let (inputs, games) = load_inputs(client, &current.season, current.as_of, settings.analyst_live).await?;
    let built = build(&inputs, &engine.coefficients);
    let mut state = State::new(
        engine.next_version(),
        eastern(Utc::now().naive_utc()),
        &inputs,
        built,
        &engine.coefficients,
        &games,
    );
    state.stored_run = current.stored_run.clone();
    state.basis = Basis::Rerun;
    state.morning = current.morning.clone();
    let players = state.rows_moved(&current);
    let teams = current.schedule_changes(&games);
    let positions = state.positions.of != current.positions.of;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    engine.set_problem(None);
    if players == 0 && teams.is_empty() && !positions {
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
        positions,
        ms,
    );
    engine.publish(state);
    Ok(Refreshed::Rerun { players, teams })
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
