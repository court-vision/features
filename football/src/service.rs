//! Football's prices as the service keeps them: the newest state, built again when it is told to.
//!
//! Nothing here watches a clock or a table. The pipelines that bring football's facts end by asking for this
//! (`POST /v1/rerun` with the sport), and each call reads the tables and builds everybody anew, in under a second.

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio_postgres::{Client, NoTls};

use crate::coefficients::{self, Coefficients};
use crate::load::load;
use crate::state::{build, Built, State};

/// About twenty-five a day in season.
pub static BUILDS: metrics_client::Metric = metrics_client::Metric::new(
    "football.build",
    "Football's prices built again, from reading the tables to the new state",
)
.unit("ms")
.alerts(&[metrics_client::InARow::new(
    3,
    metrics_client::Level::Warning,
    "Football's prices aren't built again",
    "The features server can't read football's tables, so the app shows the prices of its last build, or none after a \
     restart. Look for football_unread in its logs.",
)]);

/// The wait before the first state is tried for again, doubled each time up to the last.
const RETRY: [Duration; 2] = [Duration::from_secs(15), Duration::from_secs(600)];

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

pub struct Pricing {
    coefficients: Arc<Coefficients>,
    database_url: String,
    newest: RwLock<Option<Arc<State>>>,
    /// Why there is no state, or what the last build failed on.
    problem: RwLock<Option<String>>,
    /// One rebuild at a time, through one connection.
    link: tokio::sync::Mutex<Option<Client>>,
}

impl Pricing {
    pub fn new(database_url: String) -> Result<Pricing, String> {
        Ok(Pricing {
            coefficients: Arc::new(coefficients::bundled()?),
            database_url,
            newest: RwLock::new(None),
            problem: RwLock::new(Some("starting: no state built yet".into())),
            link: tokio::sync::Mutex::new(None),
        })
    }

    pub fn current(&self) -> Option<Arc<State>> {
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
                BUILDS.ok(metrics_client::more().took(started.elapsed()));
                let no_season = || "the tables hold no season yet".to_string();
                *self.problem.write().unwrap() = (*done == Refreshed::NoSeason).then(no_season);
            }
            Err(why) => {
                BUILDS.failed("the tables can't be read", metrics_client::more().took(started.elapsed()));
                tracing::warn!(event = "football_unread", error = %why);
                *self.problem.write().unwrap() = Some(why.clone());
            }
        }
        done
    }

    async fn rebuild(&self, link: &mut Option<Client>) -> Result<Refreshed, String> {
        // Taken out while it reads: a caller that hangs up halfway drops it, and its transaction with it.
        let client = match link.take().filter(|client| !client.is_closed()) {
            Some(client) => client,
            None => connect(&self.database_url).await?,
        };
        let facts = load(&client).await.map_err(|e| e.to_string())?;
        *link = Some(client);
        let coefficients = self.coefficients.clone();
        let built = tokio::task::spawn_blocking(move || build(&facts, Utc::now(), &coefficients))
            .await
            .map_err(|e| format!("the build broke off: {e}"))?;
        Ok(built.map_or(Refreshed::NoSeason, |built| self.put(built)))
    }

    /// Answer from `built` from now on, unless it is what is answered from already.
    pub fn put(&self, built: Built) -> Refreshed {
        let before = self.current();
        if before.as_ref().is_some_and(|state| state.built == built) {
            return Refreshed::Unchanged;
        }
        // the first from the clock, so that the numbers keep rising across a restart, as the engine's do
        let version = before.map_or_else(|| Utc::now().timestamp_millis().max(1) as u64, |state| state.version + 1);
        tracing::info!(
            event = "football_built",
            version,
            season = built.season,
            as_of = %built.as_of,
            players = built.players.len(),
        );
        let coefficients = self.coefficients.clone();
        let state = State { version, built_at: Utc::now().naive_utc(), built, coefficients };
        *self.newest.write().unwrap() = Some(Arc::new(state));
        Refreshed::Published
    }
}

/// A connection that may read the facts and nothing else: Postgres refuses the rest (the backend's migrations 0102, which
/// makes the role, and 0115).
async fn connect(database_url: &str) -> Result<Client, String> {
    let mut config: tokio_postgres::Config =
        database_url.parse().map_err(|e| format!("DATABASE_URL can't be read: {e}"))?;
    let connecting = config.options("-c role=features").connect(NoTls).await;
    let (client, connection) = connecting.map_err(|e| format!("database unreachable: {e}"))?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            tracing::warn!(event = "football_db_connection_lost", error = %e);
        }
    });
    Ok(client)
}

/// The first state of a process: tried until the tables are read, and left to the next rebuild it is told
/// to make once they are, whatever they hold.
pub async fn start(pricing: Arc<Pricing>) {
    let [mut wait, longest] = RETRY;
    while pricing.refresh().await.is_err() {
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(longest);
    }
}
