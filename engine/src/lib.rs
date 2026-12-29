//! Court Vision's pricing engine: one place that estimates what an NBA player will do.
//!
//! The engine knows basketball and never fantasy. It holds the live projection (skill per minute,
//! role by who is missing, the chance he plays each game left), reads notes as data, and answers
//! in NBA ids and calendar dates. A league's scoring reaches it only as weights on a request; rosters,
//! seats, replacement level and every rule about what a decision costs stay with the caller. The
//! optimizer crate may depend on this one, never the reverse.
//!
//! It reads its inputs from Postgres (`load`), builds a state beside every snapshot the data platform
//! stores and compares the rows (`service`), and the features server answers the contract (`contract`)
//! from that state. A morning is also built to order (`morning`): the snapshot the data platform stores
//! is what that answered. The preseason projection (`preseason`) is built from a request alone: the
//! data platform sends the seasons, ESPN's line and the adjustments it read, and stores the answer.
//! This is the only copy of either model. Both were Python in the data platform once, and the first
//! answers the tests hold them to (`tests/corpus.rs`, `tests/preseason.rs`) are that Python's.
//!
//! What a morning said is checked against what happened by `scorecard`, a night at a time, and
//! `replay` prices past mornings again, on these weights or others, to be scored the same way. `fit`
//! asks past seasons what the weights should be, and `status_fit` the last weeks what an injury status means.
//!
//! One estimate is about games rather than players: `game_chance`, an NBA game's win chance from
//! its score and clock, which the Scout game sheet shows beside its margin chart.

pub mod coefficients;
pub mod compare;
pub mod contract;
pub mod experiments;
pub mod fit;
pub mod game_chance;
pub mod load;
pub mod model;
pub mod morning;
pub mod notes;
pub mod opponent;
pub mod preseason;
pub mod pyfloat;
pub mod replay;
pub mod scorecard;
pub mod service;
pub mod snapshot;
pub mod status_fit;
pub mod steps;
