//! Court Vision's optimizers, served to the backend over Railway's private network.
//!
//! Every optimizer endpoint is pure (no database, no ESPN) and gives the same answer for the same
//! input, with one exception: a solve that reaches its time limit returns the best plan found by
//! then, marked not optimal, and where that limit falls can differ from run to run. Since a streaming
//! line's answer hangs on its input alone, the same one asked twice is solved once (`shared_lines`).
//! The backend keeps every read and every response. It has no Python of its own for these answers (steps 7 and 5d
//! deleted it): a question this service can't answer is an error there.
//!
//! The pricing engine (`../engine`, served by `engine_routes`) is the one part that reads: Postgres,
//! when `DATABASE_URL` is set. The optimizers may depend on it; it never depends on them. The league
//! math (`../fantasy`, served by `league_routes`) prices a league from the engine's newest state in
//! process; the standard boards (`board_routes`) value the data platform's pool from its request alone,
//! the move ledger's scoring (`ledger_routes`) scores its moves from the box scores it sends, and the
//! day's lineup (`day_routes`) plans a board's fill, IR and late-scratch reaction on the engine's
//! prices; the streamer list (`stream_routes`) prices and orders a matchup's free agents, picks
//! the day's swap and prices a board's players over the rest of the season; and the matchup's
//! what-if (`matchup_routes`) projects both sides with Dime's moves and the chance the week is won.
//! An NBA game's win chance at each of its score snapshots (`game_routes`) is a formula of the
//! engine's (`engine::game_chance`), from the records and snapshots the backend sends.
//! The Draft lab's board (`draft_routes`) values a room's pool the way its league scores and scores
//! every pick for one roster; in season it is priced from the engine's state in process.
//! The same module grades a finished draft seat by seat (the recap) and makes the picks of a mock
//! room's empty seats, each on the board's own ladder.
//! The stats rankings' category scores (`stats_routes`) z-score the pool of stat lines the backend
//! sends, from the request alone.
//! The preseason projection (`preseason_routes`) is the engine's too (`engine::preseason`), worked
//! out from the seasons, ESPN's line and the adjustments the data platform sends.
//! A team's matchup week (`week_routes`) is the Week desk's week math (`fantasy::week`): every
//! day's lineup, cells and totals from the facts the backend read and the desk's what-ifs.
//! The Week desk (`desk_routes`) is the whole desk on top of it (`fantasy::desk`): what a press leaves
//! staged, what every move left would do, the tray, and the market's free agents.
//! The terminal's macros (`terminal_routes`) name players on the same week as ESPN holds it
//! (`fantasy::terminal`): the best free agents, the cheapest drop, who is out, idle or benched. Its
//! writes are planned there too: what a swap, start, bench, drop or add would do, and the write.
//!
//! What the routes take and answer is a contract (`contract`), read off the handlers' own types.

pub mod answer;
pub mod board_routes;
pub mod contract;
pub mod day_routes;
pub mod desk_routes;
pub mod draft_routes;
pub mod engine_routes;
pub mod game_routes;
pub mod heap;
pub mod league_line;
pub mod league_routes;
pub mod league_trades;
pub mod ledger_routes;
pub mod lineup;
pub mod matchup_routes;
pub mod milp;
pub mod preseason_routes;
pub mod server;
pub mod shared_lines;
pub mod sources;
pub mod stats_routes;
pub mod stream_limit;
pub mod stream_line;
pub mod stream_plan;
pub mod stream_routes;
mod stream_solver;
pub mod terminal_routes;
pub mod trade_find;
pub mod week_routes;
