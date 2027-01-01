//! Court Vision's fantasy crate: every rule that needs a league, over the pricing engine.
//!
//! Step 2 of the "Facts in Python, processing in Rust" plan. The backend sends one league request
//! (`request`): what only it can read, the league from ESPN (scoring weights, lineup slots, rosters,
//! standings, the schedule of matchups, today's fantasy day and the games under way). This crate
//! prices every player from the engine's state in process (`price`): each of his team's nights, from
//! the schedule the engine reads from `nba.games`, at the engine's line under the league's weights
//! and its chance he plays. Then it seats every roster day by day (`seat`), projects the league and
//! plays the rest of the season (`projection`, `odds`), prices players over a window (`values`) and
//! tests a move (`moves`). The answers carry the same fields as the backend's Python functions they
//! replace (`services/league_projection.py`, `league_values.py`, `league_moves.move_test`).
//!
//! Step 5a adds the Draft lab's board (`draft`): a room's pool valued the way its league scores
//! (`valuation`, on the playoff weeks `playoffs` places), what each player is worth to one roster
//! (`fit`), what the roster would bench on its game nights (`congestion`), and the room score and
//! pick cards over them. In season it is priced from the engine's rows, which the route reads in
//! process.
//!
//! Step 5b adds the rest of the Draft lab's arithmetic over the same ladder: what a finished draft
//! was worth seat by seat (`recap`), and the picks a mock room's empty seats make (`mock`), drawn
//! exactly as the backend's Python drew them so a room replays pick for pick.
//!
//! Step 5c adds the category scores of a pool of stat lines (`stats`): the stats rankings'
//! z-scores, the category value they make, and that value leaned toward a matchup's close
//! categories. It reads no engine state at all: the backend sends the lines.
//!
//! "Move browser processing to the server" brings the Week desk's own rules here from the browser. Its
//! step 1 is the lineup's (`lineup_rules`: where a player can sit, what a swap moves, why a lineup
//! can't be sent), the roster's (`roster_rules`: why a drop or an add is refused), the adds left
//! (`adds`) and when an add counts (`pickup_timing`). They read one ESPN lineup (`week::board`) and no
//! engine state.
//!
//! The terminal's step 2b answers its macros here too (`terminal`): who `@fa:5`, `@worst`, `@out`,
//! `@idle`, `@bench` and `@opp` name, on the desk's week (`desk`) with nothing staged.
//!
//! A baseball league limits how many starts a matchup counts, or asks for so many innings (`limits`): the
//! what-if, the day's lineup and the pickup list keep to it.
//!
//! The wall: this crate depends on the engine, never the reverse, and the engine never sees a
//! league. Nothing here reads a database, ESPN or a clock: the engine's state and the request are
//! the inputs, and the same inputs give the same answer.

pub mod adds;
pub mod boards;
pub mod categories;
pub mod congestion;
pub mod day;
pub mod desk;
pub mod draft;
pub mod draft_lineup;
pub mod fit;
pub mod ledger;
pub mod limits;
pub mod lineup_rules;
pub mod matchup;
pub mod mock;
pub mod moves;
pub mod odds;
pub mod pickup_timing;
pub mod playoffs;
pub mod price;
pub mod projection;
pub mod recap;
pub mod request;
pub mod roster_rules;
pub mod scarcity;
pub mod scoring;
pub mod seat;
pub mod stats;
pub mod stream;
pub mod terminal;
pub mod tracks;
pub mod valuation;
pub mod values;
pub mod week;

/// A request this crate will not answer, with a code the backend can map and a sentence the desk
/// can show.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Refused {
    pub code: String,
    pub message: String,
}

impl Refused {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Refused { code: code.to_string(), message: message.into() }
    }
}

/// The numbers added up from 0.0, as Python and JavaScript add them. Rust's own `sum` starts from
/// `-0.0`, so a sum of no numbers would read "-0.0" on a desk.
pub fn sum(values: impl IntoIterator<Item = f64>) -> f64 {
    values.into_iter().fold(0.0, |total, v| total + v)
}

/// Python's `round(x, digits)` (`engine::pyfloat::round`).
pub fn round(x: f64, digits: usize) -> f64 {
    engine::pyfloat::round(x, digits)
}

/// Python's `round(x, 1)`: every fantasy number the desks show.
pub fn r1(x: f64) -> f64 {
    round(x, 1)
}
