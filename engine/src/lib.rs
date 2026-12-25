//! Court Vision's pricing engine: one place that estimates what an NBA player will do.
//!
//! The engine knows basketball and never fantasy. It holds the live projection (skill per minute,
//! role by who is missing, the chance he plays each game left), reads notes as data, and answers
//! in NBA ids and calendar dates. A league's scoring reaches it only as weights on a request; rosters,
//! seats, replacement level and every rule about what a decision costs stay with the caller. The
//! optimizer crate may depend on this one, never the reverse.
//!
//! Step 1 of the "Pricing engine service" plan ported the data platform's morning projection to
//! Rust and checked it offline against mornings priced by the Python (`tests/corpus.rs`), with the
//! contract's types settled (`contract`). Step 2 runs it in shadow: it reads its inputs from
//! Postgres (`load`), builds beside every snapshot the data platform stores and compares the rows
//! (`service`), and the features server answers the contract from the state it built. Step 6a of
//! "Facts in Python, processing in Rust" adds a morning built to order (`morning`): once the data
//! platform stores what that answers, the snapshot of each morning is the engine's own build. Step 6b
//! adds the preseason projection (`preseason`), built from a request alone: the data platform sends
//! the seasons, ESPN's line and the adjustments it read, and stores the answer.
//!
//! What a morning said is checked against what happened by `scorecard`, a night at a time, and
//! `replay` prices past mornings again, on these weights or others, to be scored the same way.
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
pub mod steps;
