//! The Week desk's own math over a team's week ("Move browser processing to the server", steps 2 to 4):
//! what the desk worked out in the browser from the week's grid on every click.
//!
//! `week` lays the week out for a set of what-ifs. These build on it: the lineups autoslot plans and
//! what a send will find on ESPN (`autoslot`), the free agents and what each adds (`market`), the stream
//! lanes (`lanes`), the matchup spot against spot (`duel`) and the race across the week (`race`).
//!
//! The browser holds only what the user chose (`choices`). `view` answers a press with the new choices
//! and everything the desk draws, and `pool` weighs the free agents for the market.

pub mod autoslot;
pub mod choices;
pub mod duel;
pub mod lanes;
pub mod market;
pub mod pool;
pub mod race;
pub mod state;
pub mod today;
pub mod view;

use crate::week::facts::Facts;
use crate::week::BAD_ASK;
use crate::Refused;

/// Refuses an ask that names a day the week doesn't have: choices kept from another week.
pub(crate) fn check_days(week: &Facts, named: impl IntoIterator<Item = usize>) -> Result<(), Refused> {
    let days = week.week.days.len();
    match named.into_iter().find(|&d| d >= days) {
        Some(d) => Err(Refused::new(BAD_ASK, format!("the week has no day {d}"))),
        None => Ok(()),
    }
}
