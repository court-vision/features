//! Court Vision's pricing engine: one place that estimates what an NBA player will do.
//!
//! The engine knows basketball and never fantasy. It holds the live projection (skill per minute,
//! role by who is missing, the chance he plays each game left), reads notes as data, and answers
//! in NBA ids and calendar dates. A league's scoring reaches it only as weights on a request; rosters,
//! seats, replacement level and every rule about what a decision costs stay with the caller. The
//! optimizer crate may depend on this one, never the reverse.
//!
//! Step 1 of the "Pricing engine service" plan: the data platform's morning projection ported to
//! Rust and checked offline against mornings priced by the Python (`tests/corpus.rs`), with the
//! contract's types settled (`contract`). Nothing is served yet.

pub mod coefficients;
pub mod contract;
pub mod model;
pub mod notes;
pub mod pyfloat;
pub mod snapshot;
