//! A sport's prices as the service keeps them: the newest state, built again when it is told to.
//!
//! For a sport whose model reads its own tables (football's, baseball's). Basketball's engine keeps its own.
//!
//! Nothing here watches a clock or a table. The pipelines that bring a sport's facts end by asking for this
//! (`POST /v1/rerun` with the sport), and each call reads the tables and builds everybody anew.

use std::future::Future;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use tokio_postgres::{Client, NoTls};

use crate::tables::LoadError;
use crate::Sport;

/// The wait before the first state is tried for again, doubled each time up to the last.
const RETRY: [Duration; 2] = [Duration::from_secs(15), Duration::from_secs(600)];

/// A sport's model, with the numbers it was fitted to.
pub trait Model: Send + Sync + Sized + 'static {
    /// What its tables hold.
    type Facts: Send + 'static;
    /// What they come to: everybody's games ahead.
    type Built: Built;

    const SPORT: Sport;
    /// Each build: how long it took, from reading the tables to the new state, and how it ended.
    const BUILDS: &'static metrics_client::Metric;

    /// The tables, read whole. Every query of it sees them as of one moment.
    fn read(client: &Client) -> impl Future<Output = Result<Self::Facts, LoadError>> + Send;

    /// None: the tables hold no season yet.
    fn build(&self, facts: Self::Facts, now: DateTime<Utc>) -> Option<Self::Built>;
}

/// What a build says of itself in the logs and in the answers priced from it.
pub trait Built: PartialEq + Send + Sync + 'static {
    /// The first lineup day it prices.
    fn as_of(&self) -> NaiveDate;
    fn players(&self) -> usize;
}

/// A build with its version: what a question is answered from.
pub struct State<M: Model> {
    pub version: u64,
    pub built_at: NaiveDateTime,
    pub built: M::Built,
    pub model: Arc<M>,
}

/// What a rebuild came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refreshed {
    /// Something moved: there are new prices to answer from.
    Published,
    /// Nothing moved: the state stays, with its version.
    Unchanged,
    /// The tables hold no season yet.
    NoSeason,
}

pub struct Pricing<M: Model> {
    model: Arc<M>,
    database_url: String,
    newest: RwLock<Option<Arc<State<M>>>>,
    /// Why there is no state, or what the last build failed on.
    problem: RwLock<Option<String>>,
    /// One rebuild at a time, through one connection.
    link: tokio::sync::Mutex<Option<Client>>,
}

impl<M: Model> Pricing<M> {
    pub fn new(model: M, database_url: String) -> Pricing<M> {
        Pricing {
            model: Arc::new(model),
            database_url,
            newest: RwLock::new(None),
            problem: RwLock::new(Some("starting: no state built yet".into())),
            link: tokio::sync::Mutex::new(None),
        }
    }

    pub fn current(&self) -> Option<Arc<State<M>>> {
        self.newest.read().unwrap().clone()
    }

    pub fn problem(&self) -> Option<String> {
        self.problem.read().unwrap().clone()
    }

    /// Build from what the tables hold now. A failure keeps the state there is.
    pub async fn refresh(&self) -> Result<Refreshed, String> {
        let mut link = self.link.lock().await;
        let started = Instant::now();
        let done = self.rebuild(&mut link).await;
        match &done {
            Ok(done) => {
                M::BUILDS.ok(metrics_client::more().took(started.elapsed()));
                let no_season = || "the tables hold no season yet".to_string();
                *self.problem.write().unwrap() = (*done == Refreshed::NoSeason).then(no_season);
            }
            Err(why) => {
                let took = metrics_client::more().took(started.elapsed());
                M::BUILDS.failed("the tables can't be read", took);
                tracing::warn!(event = "prices_unread", sport = M::SPORT.key(), error = %why);
                *self.problem.write().unwrap() = Some(why.clone());
            }
        }
        done
    }

    async fn rebuild(&self, link: &mut Option<Client>) -> Result<Refreshed, String> {
        // Taken out while it reads: a caller that hangs up halfway drops it, and its transaction with it.
        let client = match link.take().filter(|client| !client.is_closed()) {
            Some(client) => client,
            None => connect(&self.database_url, M::SPORT).await?,
        };
        let facts = read::<M>(&client).await.map_err(|e| e.to_string())?;
        *link = Some(client);
        let model = self.model.clone();
        let built = tokio::task::spawn_blocking(move || model.build(facts, Utc::now()))
            .await
            .map_err(|e| format!("the build broke off: {e}"))?;
        Ok(built.map_or(Refreshed::NoSeason, |built| self.put(built)))
    }

    /// Answer from `built` from now on, unless it is what is answered from already.
    pub fn put(&self, built: M::Built) -> Refreshed {
        let before = self.current();
        if before.as_ref().is_some_and(|state| state.built == built) {
            return Refreshed::Unchanged;
        }
        // the first from the clock, so that the numbers keep rising across a restart, as the engine's do
        let version = before.map_or_else(
            || Utc::now().timestamp_millis().max(1) as u64,
            |state| state.version + 1,
        );
        tracing::info!(
            event = "prices_built",
            sport = M::SPORT.key(),
            version,
            as_of = %built.as_of(),
            players = built.players(),
        );
        let model = self.model.clone();
        let state = State {
            version,
            built_at: Utc::now().naive_utc(),
            built,
            model,
        };
        *self.newest.write().unwrap() = Some(Arc::new(state));
        Refreshed::Published
    }
}

async fn read<M: Model>(client: &Client) -> Result<M::Facts, LoadError> {
    client
        .batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let facts = M::read(client).await;
    client.batch_execute("ROLLBACK").await?;
    facts
}

/// A connection that may read the facts and nothing else: Postgres refuses the rest (the backend's migration
/// 0102, which makes the role, and the ones that make each sport's schema).
async fn connect(database_url: &str, sport: Sport) -> Result<Client, String> {
    let mut config: tokio_postgres::Config = database_url
        .parse()
        .map_err(|e| format!("DATABASE_URL can't be read: {e}"))?;
    let connecting = config.options("-c role=features").connect(NoTls).await;
    let (client, connection) = connecting.map_err(|e| format!("database unreachable: {e}"))?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            tracing::warn!(event = "prices_connection_lost", sport = sport.key(), error = %e);
        }
    });
    Ok(client)
}

/// The first state of a process: tried until the tables are read, and left to the next rebuild it is told
/// to make once they are, whatever they hold.
pub async fn start<M: Model>(pricing: Arc<Pricing<M>>) {
    let [mut wait, longest] = RETRY;
    while pricing.refresh().await.is_err() {
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(longest);
    }
}
