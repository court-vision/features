//! Which sport's model prices a question.
//!
//! A question names its league's sport (basketball's when it names none) and is priced on that sport's
//! newest state from start to end. This is the one place that knows which model belongs to which
//! sport: the routes hand the league math a `sport::Source` and never look at what is behind it.

use std::sync::Arc;

use basketball::Basketball;
use engine::contract;
use fantasy::day::DayRequest;
use fantasy::matchup::MatchupRequest;
use fantasy::request::LeagueRequest;
use fantasy::stream::{SeasonRequest, StreamRequest};
use football::Football;
use sport::{Source, Sport};

use crate::answer::EngineState;
use crate::server::Config;

/// One sport's model as it stands, held for a whole answer.
#[derive(Clone)]
pub enum Model {
    Nba(Arc<contract::State>),
    Nfl(Arc<football::state::State>),
}

impl Model {
    /// The sport's newest state; what is wrong when there is none.
    pub fn newest(config: &Config, sport: Sport) -> Result<Model, String> {
        match sport {
            Sport::Nba => {
                let engine = config.engine.as_ref().ok_or("the engine is off: no DATABASE_URL on this service")?;
                engine.current().map(Model::Nba).ok_or_else(|| {
                    let why = engine.problem().unwrap_or_else(|| "no state built yet".into());
                    format!("the engine has no state: {why}")
                })
            }
            Sport::Nfl => {
                let football = config.football.as_ref().ok_or("football is off: no DATABASE_URL on this service")?;
                football.current().map(Model::Nfl).ok_or_else(|| {
                    let why = football.problem().unwrap_or_else(|| "no state built yet".into());
                    format!("football has no prices: {why}")
                })
            }
            Sport::Mlb => Err("baseball has no prices yet".into()),
        }
    }

    pub fn source(&self) -> Box<dyn Source + '_> {
        match self {
            Model::Nba(state) => Box::new(Basketball { state }),
            Model::Nfl(state) => Box::new(Football { state }),
        }
    }

    /// What the answer says it was priced from.
    pub fn state(&self) -> EngineState {
        match self {
            Model::Nba(state) => EngineState::from(&**state),
            Model::Nfl(state) => EngineState {
                version: state.version,
                as_of: state.built.as_of,
                built_at: state.built_at,
                stored_run: None,
            },
        }
    }
}

/// A question about one league.
pub trait Asked {
    fn sport(&self) -> Sport;
}

macro_rules! asked {
    ($($request:ty),+) => {
        $(impl Asked for $request {
            fn sport(&self) -> Sport {
                self.sport
            }
        })+
    };
}

asked!(LeagueRequest, StreamRequest, SeasonRequest, DayRequest, MatchupRequest);
