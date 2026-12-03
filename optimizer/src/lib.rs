//! Court Vision's optimizers, served to the backend over Railway's private network.
//!
//! Every endpoint is pure (no database, no ESPN) and gives the same answer for the same input, with
//! one exception: a solve that reaches its time limit returns the best plan found by then, marked
//! not optimal, and where that limit falls can differ from run to run. The backend keeps every read
//! and every response, and falls back to its own Python functions whenever this service can't answer.

pub mod lineup;
pub mod milp;
pub mod server;
pub mod stream_line;
pub mod stream_plan;
pub mod trade_find;
