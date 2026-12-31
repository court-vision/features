//! Football's model as the service keeps it (`sport::pricing`): built again whenever football's facts changed, in
//! under a second.

use chrono::{DateTime, NaiveDate, Utc};
use sport::pricing;
use sport::tables::LoadError;
use sport::Sport;
use tokio_postgres::Client;

use crate::coefficients::{self, Coefficients};
use crate::facts::Facts;
use crate::load::load;
use crate::state::{build, Built};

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
     restart. Look for prices_unread in its logs.",
)]);

pub struct Model {
    pub coefficients: Coefficients,
}

impl Model {
    /// With the numbers this build carries.
    pub fn bundled() -> Result<Model, String> {
        Ok(Model { coefficients: coefficients::bundled()? })
    }
}

pub type Pricing = pricing::Pricing<Model>;
pub type State = pricing::State<Model>;

impl pricing::Model for Model {
    type Facts = Facts;
    type Built = Built;
    const SPORT: Sport = Sport::Nfl;
    const BUILDS: &'static metrics_client::Metric = &BUILDS;

    async fn read(client: &Client) -> Result<Facts, LoadError> {
        load(client).await
    }

    fn build(&self, facts: Facts, now: DateTime<Utc>) -> Option<Built> {
        build(&facts, now, &self.coefficients)
    }
}

impl pricing::Built for Built {
    fn as_of(&self) -> NaiveDate {
        self.as_of
    }

    fn players(&self) -> usize {
        self.players.len()
    }
}
