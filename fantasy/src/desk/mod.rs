//! The Week desk's own math over a team's week ("Move browser processing to the server", steps 2 to 4):
//! what the desk worked out in the browser from the week's grid on every click.
//!
//! `week` lays the week out for a set of what-ifs. These build on it: the lineups autoslot plans and
//! what a send will find on ESPN (`autoslot`), the free agents and what each adds (`market`), the stream
//! lanes (`lanes`), the matchup spot against spot (`duel`) and the race across the week (`race`).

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
