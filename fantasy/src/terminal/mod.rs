//! The terminal's answers over a team's week, worked out here so the shell (the web pane and the `cv`
//! command line alike) only prints them. The terminal's step 2 moves them out of the browser: the
//! week's layout (2a, `week::terminal`), the macros (2b, `macros`), and the writes' plans (2c, `plans`).
//!
//! What it takes to manage a team day to day is read here too (`read`): the matchup spot against spot,
//! the free agents and what each adds, the roster, the night's games and the scheduled pickups.
//!
//! The terminal sends what it changes straight to ESPN, never to the Week desk's tray, so it works on
//! the desk's week (`desk::state::Desk`) with nothing staged: the week as ESPN holds it.

pub mod free_agents;
pub mod games;
pub mod macros;
pub mod matchup;
pub mod pickups;
pub mod plans;
pub mod read;
pub mod roster;
