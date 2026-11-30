//! Court Vision's optimizers, served to the backend over Railway's private network.
//!
//! Every endpoint is pure (no database, no ESPN, no clock) and gives the same answer for the same
//! input. The backend keeps every read and every response, and falls back to its own Python
//! functions whenever this service can't answer.

pub mod lineup;
pub mod milp;
pub mod server;
pub mod stream_plan;
