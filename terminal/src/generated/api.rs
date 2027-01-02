// Generated from backend-api's contract by typestry (python -m gen types). Do not edit.
#![allow(clippy::all, dead_code)]

/// How an object is read: each field by its name, the default of one that isn't there, and past one that isn't known.
macro_rules! reads {
    (@word $field:ident) => { stringify!($field) };
    (@word $field:ident $word:literal) => { $word };
    ($name:ident { $($field:ident $(= $word:literal)?),* }) => {
        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
                struct Object;
                impl<'de> serde::de::Visitor<'de> for Object {
                    type Value = $name;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str(concat!("an object, ", stringify!($name)))
                    }
                    #[allow(unused_mut)]
                    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<$name, A::Error> {
                        let mut read = $name::default();
                        while let Some(name) = map.next_key::<String>()? {
                            match name.as_str() {
                                $(reads!(@word $field $($word)?) => read.$field = map.next_value()?,)*
                                _ => drop(map.next_value::<serde::de::IgnoredAny>()?),
                            }
                        }
                        Ok(read)
                    }
                }
                from.deserialize_map(Object)
            }
        }
    };
}

/// A code to show the person, the page where they approve it, and the terminal's own secret.
pub const START_LOGIN: (&str, &str) = ("POST", "/v1/cv/login");

/// How the login stands. Once approved it answers with the token, once, and the login is gone.
pub const CLAIM_LOGIN: (&str, &str) = ("POST", "/v1/cv/login/token");

/// Returns all NBA games scheduled for or played on a specific date.
pub const GET_GAMES_ON_DATE: (&str, &str) = ("GET", "/v1/games/{game_date}");

/// One game of a night: its score, the score by period, the score through the game, and every
/// player's line. A finished game comes back as it stood at the final buzzer: the lines are the
/// settled game log once the post-game run has written it, the live box score's last read before.
pub const GET_GAME: (&str, &str) = ("GET", "/v1/games/{game_date}/{game_id}");

/// Every play of one game, in order: shots, free throws, rebounds, turnovers, fouls and the rest,
/// each with the score after it. A game in play has them up to a few seconds ago. The league
/// corrects plays as it goes, so one can change, move or disappear between two reads.
pub const GET_GAME_PLAYS: (&str, &str) = ("GET", "/v1/games/{game_date}/{game_id}/plays");

pub const CREATE_CONVERSATION: (&str, &str) = ("POST", "/v1/internal/ai/conversations");

/// A `text/event-stream` of the turn as it happens: - `status`: what the agent is doing; - `text`:
/// the answer's prose, as it is written; - `block`: a table, chart, proposed move, place in the
/// app, ask saved for later or, in a check-in, logged call, which the server built from the agent's
/// lookups; - `error`: the turn failed; - `done`: always last. Text and blocks arrive in the order
/// the user should see them. Lines starting with `:` are keepalives. Errors before the stream
/// starts are ordinary JSON errors. The turn runs to the end and is written whether or not anyone
/// still reads the stream. Until it is written, the conversation (`GET /ai/conversations/{id}`)
/// shows it as `pending`, as the stream had it about a second ago: what a page that lost the stream
/// shows in its place.
pub const SEND_TURN: (&str, &str) = (
    "POST",
    "/v1/internal/ai/conversations/{conversation_id}/turns",
);

/// `cv whoami`: the account this terminal is signed in to.
pub const WHOAMI: (&str, &str) = ("GET", "/v1/internal/cv/me");

/// `cv logout`: sign this terminal out.
pub const LOG_OUT: (&str, &str) = ("DELETE", "/v1/internal/cv/me");

pub const GET_TEAMS: (&str, &str) = ("GET", "/v1/internal/teams/");

/// Every team of the account at a glance: each one's state (needs you, your call, set, autopilot,
/// can't read) with the day's actions behind it, tonight's lineup, the matchup and its week, the
/// season line, and what is scheduled next. One team that can't be read never fails the others.
/// Never writes.
pub const GET_TEAMS_OVERVIEW: (&str, &str) = ("GET", "/v1/internal/teams/overview");

/// The free agents by what each adds to the projected week, with the cheapest player to lose given
/// up when the roster is full. With `day`, only those who play it, by what each adds to it.
pub const GET_TERMINAL_FREE_AGENTS: (&str, &str) = ("GET", "/v1/internal/terminal/{team_id}/fa");

/// A night's games, each with who of the team's matchup plays in it when the night is one of the
/// week's. A night it can't read is a 400 NIGHT_INVALID.
pub const GET_TERMINAL_GAMES: (&str, &str) = ("GET", "/v1/internal/terminal/{team_id}/games");

/// The changes made to the roster and the lineups in the last two weeks, newest first: by you, by
/// an automation, by Dime, or on ESPN itself. `ok` is false for one ESPN refused or that never ran.
pub const GET_TERMINAL_LOG: (&str, &str) = ("GET", "/v1/internal/terminal/{team_id}/log");

/// Who one of the terminal's macros names on the team's week as ESPN holds it, each with a note:
/// the best free agents by what each adds to the week (`fa`, from `day` when a pickup can be
/// scheduled for it), the cheapest player who can be dropped now (`worst`), your players ruled out
/// (`out`), starters with no game (`idle`) and bench players with one (`bench`) on the day, and the
/// opponent's roster (`opp`). A macro that names nobody says why (`error`). Reads today's lineup
/// from ESPN again; `fa` reads the market's search, kept for five minutes. A day the week doesn't
/// have is a 400 WEEK_BAD_ASK, a time zone that isn't one a 400 TZ_INVALID.
pub const GET_TERMINAL_MACRO: (&str, &str) =
    ("GET", "/v1/internal/terminal/{team_id}/macros/{name}");

/// The score and the projected finish, a category league's categories and record, the chance to
/// win, and one day spot against spot (`day`; today without one).
pub const GET_TERMINAL_MATCHUP: (&str, &str) = ("GET", "/v1/internal/terminal/{team_id}/matchup");

/// One player's verdict and latest news items, or without one the latest on the roster.
pub const GET_TERMINAL_NEWS: (&str, &str) = ("GET", "/v1/internal/terminal/{team_id}/news");

/// The pickups scheduled for later days, what became of the last week's, and the adds left.
pub const GET_TERMINAL_PICKUPS: (&str, &str) = ("GET", "/v1/internal/terminal/{team_id}/pickups");

/// What one of the terminal's writes would do on the team's week as ESPN holds it, as the shell
/// prints it above `Send to ESPN? [y/N]`: `swap` two players' slots, `start` or `bench` one on the
/// day, `drop` one, `add` a free agent (for an open spot or in place of one of yours; on a later
/// day the prompt is in, a pickup scheduled for that day), `ir` an injured player to an IR spot,
/// `auto` the best lineup for the day or for every day left in the week, `cancel` a pickup still to
/// be made. Nothing is sent: the plan is kept for 15 minutes under its `id` for the send. Reads
/// today's lineup from ESPN again; `add` reads the market's search too. A write the week can't take
/// is a 400 TERMINAL_PLAN_REFUSED with the reason as the message; a day the week doesn't have a 400
/// WEEK_BAD_ASK, a time zone that isn't one a 400 TZ_INVALID.
pub const POST_TERMINAL_PLAN: (&str, &str) = ("POST", "/v1/internal/terminal/{team_id}/plans");

/// Let go of a plan that won't be sent. The same answer whether it was kept or not.
pub const DELETE_TERMINAL_PLAN: (&str, &str) =
    ("DELETE", "/v1/internal/terminal/{team_id}/plans/{plan_id}");

/// Send a plan to ESPN, once. Its write is planned again on the week read now and made only when it
/// comes out the same (a lineup that moved since sends nothing), through the Week desk's own write
/// paths. Whether it was made is `ok`, with the sentence the shell prints: a refusal, ESPN's or
/// ours, is `ok` false, never an error status. A plan that is gone (expired, sent, forgotten, or
/// not yours) is a 404 TERMINAL_PLAN_GONE.
pub const POST_TERMINAL_SEND: (&str, &str) = (
    "POST",
    "/v1/internal/terminal/{team_id}/plans/{plan_id}/send",
);

/// A side's players in lineup order: each day's game, what each is worth a game, his health and
/// what is up with him (protected, streamed, leaving for a scheduled pickup).
pub const GET_TERMINAL_ROSTER: (&str, &str) = ("GET", "/v1/internal/terminal/{team_id}/roster");

/// Today's moves, as the Week desk lists them (`GET /teams/{team_id}/actions`), each with the
/// terminal command that makes it.
pub const GET_TERMINAL_TODAY: (&str, &str) = ("GET", "/v1/internal/terminal/{team_id}/today");

/// The terminal's layout of the team's week as ESPN holds it (`TeamWeek`): its days, both sides'
/// totals and each player's cells, what `ls` prints in the pane and in `cv`. With `market`, the
/// free agents the market lists for the week are among its players (`marketReady`), for an `add` to
/// name; they are the market's search, kept for five minutes. A time zone that isn't one is a 400
/// TZ_INVALID.
pub const GET_TERMINAL_WEEK: (&str, &str) = ("GET", "/v1/internal/terminal/{team_id}/week");

/// Who in the team's league has a player: the team, or nobody (free to add, or on waivers). ESPN
/// leagues only.
pub const GET_TERMINAL_WHEREIS: (&str, &str) = ("GET", "/v1/internal/terminal/{team_id}/whereis");

/// Search the NBA player dimension rather than season statistics. Results include mapped rookies
/// and players without games, with NBA/ESPN identities and profile freshness timestamps.
pub const SEARCH_PLAYERS: (&str, &str) = ("GET", "/v1/players/search");

/// Retrieve detailed statistics for a player by ID or name/team combination. Use the `window`
/// parameter to get averages over a specific game window.
pub const GET_PLAYER_STATS_BY_QUERY: (&str, &str) = ("GET", "/v1/players/stats");

/// Returns the live, most recent, or next upcoming game for an NBA team.
pub const GET_TEAM_LIVE_GAME: (&str, &str) = ("GET", "/v1/teams/{team_abbrev}/live-game");

/// Returns the schedule for an NBA team including upcoming and past games.
pub const GET_TEAM_SCHEDULE: (&str, &str) = ("GET", "/v1/teams/{team_abbrev}/schedule");

/// A night's games, tips in the reader's zone. A night it can't read is a 400 NIGHT_INVALID.
pub const GET_TERMINAL_PUBLIC_GAMES: (&str, &str) = ("GET", "/v1/terminal/games");

/// One player's verdict and latest news items, or without one the league's latest.
pub const GET_TERMINAL_PUBLIC_NEWS: (&str, &str) = ("GET", "/v1/terminal/news");

/// What the stream sends. The contract has no name for this.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(tag = "event", content = "data")]
pub enum SendTurnEvent {
    #[serde(rename = "status")]
    Status(AiTurnStatus),
    #[serde(rename = "text")]
    Text(AiTurnText),
    #[serde(rename = "block")]
    Block(AiBlockPartBlock),
    #[serde(rename = "error")]
    Error(AiTurnError),
    #[serde(rename = "done")]
    Done(AiTurnDone),
    /// One that this build doesn't know, as it came.
    #[serde(untagged)]
    Unknown(serde_json::Value),
}

/// Standard API response statuses.
#[derive(Debug, Clone, Default, PartialEq, Copy, Eq, Hash, serde::Deserialize)]
pub enum ApiStatus {
    #[serde(rename = "success")]
    Success,
    #[serde(rename = "error")]
    Error,
    #[serde(rename = "skipped")]
    Skipped,
    #[serde(rename = "bad_request")]
    BadRequest,
    #[serde(rename = "validation_error")]
    ValidationError,
    #[serde(rename = "authentication_error")]
    AuthenticationError,
    #[serde(rename = "authorization_error")]
    AuthorizationError,
    #[serde(rename = "not_found")]
    NotFound,
    #[serde(rename = "conflict")]
    Conflict,
    #[serde(rename = "rate_limited")]
    RateLimited,
    #[serde(rename = "server_error")]
    ServerError,
    /// What this build doesn't know, or nothing.
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CvLoginStartReq {
    /// What the terminal calls its computer. The approve page shows it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CvLoginStartResp {
    pub data: Option<CvLoginStarted>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { CvLoginStartResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CvLoginStarted {
    /// The code the person checks on the approve page, like WDJB-MJHT.
    pub code: String,
    /// The terminal's own secret, to trade for its token. Never shown.
    pub device_code: String,
    pub expires_in_seconds: i64,
    /// How long to wait between two asks for the token.
    pub poll_seconds: i64,
    /// The approve page, with the code in it.
    pub url: String,
}
reads! { CvLoginStarted { code, device_code, expires_in_seconds, poll_seconds, url } }

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CvLoginClaimReq {
    pub device_code: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CvLoginClaimResp {
    pub data: Option<CvLoginClaim>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { CvLoginClaimResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CvLoginClaim {
    pub state: String,
    /// cv's token, once, when the login was approved.
    pub token: Option<String>,
}
reads! { CvLoginClaim { state, token } }

/// Response for GET /v1/games/{date}.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GamesOnDateResp {
    pub data: Option<GamesOnDateData>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { GamesOnDateResp { data, error_code, message, status, timestamp } }

/// Response data for games on a specific date.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GamesOnDateData {
    /// Number of games on this date.
    pub count: i64,
    /// Date queried (YYYY-MM-DD).
    pub date: String,
    /// List of games on this date.
    pub games: Vec<GameInfo>,
    /// Today only: how old the live pipeline's newest score snapshot of these games was when this
    /// was answered, in milliseconds. Null on any other date and before the first snapshot.
    pub live_age_ms: Option<i64>,
}
reads! { GamesOnDateData { count, date, games, live_age_ms } }

/// Individual game information.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameInfo {
    /// Arena name.
    pub arena: Option<String>,
    /// Away team score (null if not started).
    pub away_score: Option<i64>,
    /// Away team abbreviation.
    pub away_team: String,
    /// Remaining time in period (ISO 8601 duration, null if not live).
    pub game_clock: Option<String>,
    /// Date of the game (YYYY-MM-DD).
    pub game_date: String,
    /// NBA game ID.
    pub game_id: Option<String>,
    /// Home team score (null if not started).
    pub home_score: Option<i64>,
    /// Home team abbreviation.
    pub home_team: String,
    /// Current period (null if not started).
    pub period: Option<i64>,
    /// Scheduled tip-off time in ET (HH:MM format).
    pub start_time_et: Option<String>,
    /// Game status: scheduled, in_progress, or final.
    pub status: String,
}
reads! { GameInfo {
    arena, away_score, away_team, game_clock, game_date, game_id, home_score, home_team, period,
    start_time_et, status
} }

/// Response for GET /v1/games/{date}/{game_id}.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameDetailResp {
    pub data: Option<GameDetailData>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { GameDetailResp { data, error_code, message, status, timestamp } }

/// One game as it stood at its last read: the final buzzer, for a game that is over.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameDetailData {
    /// Away points per period (Q1-Q4, then each OT).
    pub away_periods: Vec<i64>,
    pub game: GameInfo,
    /// Home points per period (Q1-Q4, then each OT); added up from its plays; empty while they
    /// don't add up to its score.
    pub home_periods: Vec<i64>,
    /// Every player who took the floor, by fantasy points.
    pub lines: Vec<GameLine>,
    /// settled: the game log the post-game run wrote; live: the live box score's last read, until
    /// the game log lands; null: no lines on record.
    pub lines_source: Option<String>,
    /// The score through the game, oldest first, from tip to final; empty when no snapshots were
    /// kept.
    pub score_history: Vec<GameScoreSnapshot>,
}
reads! { GameDetailData { away_periods, game, home_periods, lines, lines_source, score_history } }

/// One player's line in one game.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameLine {
    pub ast: i64,
    pub blk: i64,
    /// ESPN player ID, when mapped.
    pub espn_id: Option<i64>,
    pub fg3a: i64,
    pub fg3m: i64,
    pub fga: i64,
    pub fgm: i64,
    pub fpts: i64,
    pub fta: i64,
    pub ftm: i64,
    /// Whole minutes played (a cameo under a minute is 0).
    pub min: i64,
    /// NBA player ID.
    pub player_id: i64,
    pub player_name: String,
    /// Plus-minus; null on live lines and older settled rows.
    pub plus_minus: Option<i64>,
    pub pts: i64,
    pub reb: i64,
    pub stl: i64,
    /// Abbreviation of the team the player played for; null when it cannot be told.
    pub team: Option<String>,
    pub tov: i64,
}
reads! { GameLine {
    ast, blk, espn_id, fg3a, fg3m, fga, fgm, fpts, fta, ftm, min, player_id, player_name,
    plus_minus, pts, reb, stl, team, tov
} }

/// Score snapshot for an NBA game at a specific point in time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameScoreSnapshot {
    pub away_score: i64,
    pub captured_at: String,
    pub game_clock: Option<String>,
    pub game_status: i64,
    pub home_score: i64,
    /// The home side's chance to win at this snapshot, 0 to 1 (the features service's model); null
    /// where it couldn't be worked out.
    pub home_win_chance: Option<f64>,
    pub period: Option<i64>,
}
reads! { GameScoreSnapshot {
    away_score, captured_at, game_clock, game_status, home_score, home_win_chance, period
} }

/// Response for GET /v1/games/{date}/{game_id}/plays.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GamePlaysResp {
    pub data: Option<GamePlaysData>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { GamePlaysResp { data, error_code, message, status, timestamp } }

/// Every play of one game so far, in order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GamePlaysData {
    /// The game is over. The league can still correct a play that night.
    pub r#final: bool,
    pub game_id: String,
    /// Oldest first; empty when none are on record.
    pub plays: Vec<GamePlay>,
    /// Goes up by one each time the game's plays change, corrections included; 0 before the first
    /// play. The live wire's changes carry the rev they lead to.
    pub rev: i64,
}
reads! { GamePlaysData { r#final = "final", game_id, plays, rev } }

/// One play of a game, in the words Court Vision shows it with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GamePlay {
    /// Away score after it.
    pub away_score: i64,
    /// Time left in the period (ISO 8601 duration).
    pub clock: String,
    /// When it happened, by the league's clock: puts several games' plays in one order (RFC 3339).
    pub happened_at: Option<String>,
    /// Home score after it.
    pub home_score: i64,
    /// The league's word for it: 2pt, 3pt, heave, freethrow, rebound, steal, block, turnover, foul,
    /// violation, substitution, timeout, jumpball, period, game; others can appear.
    pub kind: String,
    /// Whether a shot or a free throw went in; null for any other play.
    pub made: Option<bool>,
    /// What goes beside it: the assist, his points so far.
    pub note: Option<String>,
    /// 1-4, then 5 and up for overtimes.
    pub period: i64,
    /// Names the play within its game; not its place in it.
    pub play_id: i64,
    /// His name, shortened (V. Wembanyama).
    pub player: Option<String>,
    /// NBA id of the player whose play it is; null for a team's play.
    pub player_id: Option<i64>,
    /// NBA ids of everyone in it: whose play it is, the assister, the fouled. For a feed of some
    /// players' plays.
    pub players: Vec<i64>,
    /// Points it scored.
    pub points: i64,
    /// Its place in the game: plays sorted by this are in order.
    pub position: i64,
    /// Whose play it is; null for the game's own, such as a period's end.
    pub team: Option<String>,
    /// What happened, without the player's name.
    pub words: String,
}
reads! { GamePlay {
    away_score, clock, happened_at, home_score, kind, made, note, period, play_id, player,
    player_id, players, points, position, team, words
} }

/// The one move an ask comes down to, which the user may let Dime send itself when the ask runs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiAskMove {
    /// The user lets Dime send it; until then it waits for them as a chip, unless `automatic`.
    pub approved: bool,
    /// Dime may send it unapproved as well: the automation it counts under is at AI on the team.
    pub automatic: bool,
    /// The day it is for (YYYY-MM-DD).
    pub date: String,
    /// The move in plain words, e.g. 'Add Kel'el Ware, drop Jalen Green, for Fri 1/1'.
    pub summary: String,
}
reads! { AiAskMove { approved, automatic, date, summary } }

/// One check-in: a turn Dime started itself, about one fantasy day.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiCheckinSummary {
    pub agree: i64,
    /// Of those, the ones that would change an automation's plan or the roster.
    pub changes: i64,
    pub checkin_id: i64,
    /// Its conversation; null when it never ran.
    pub conversation_id: Option<i64>,
    pub cost_usd: f64,
    /// The fantasy day it is about (YYYY-MM-DD).
    pub date: String,
    /// Calls it logged, holds included.
    pub decisions: i64,
    pub disagree: i64,
    /// (RFC 3339).
    pub due_at: String,
    /// What came in that it was told about: an event check-in's reason, or what a scheduled one
    /// picked up.
    pub events: Vec<AiCheckinEvent>,
    /// (RFC 3339).
    pub finished_at: Option<String>,
    /// morning, weekly (a matchup's first morning), pre_lock (before the first tip), night (the
    /// next morning's follow-up), event (news about a rostered player) or ask (the user's ask, run
    /// at its time).
    pub kind: String,
    /// Run from the AI desk rather than on the schedule.
    pub manual: bool,
    /// Why it failed, was missed or skipped (e.g. window_closed, budget, daily_cap, AI_TIMEOUT).
    pub reason: Option<String>,
    /// Moves it sent on its own (on automations at AI).
    pub sent: i64,
    /// (RFC 3339).
    pub started_at: String,
    pub state: String,
    pub team_id: i64,
    pub title: String,
}
reads! { AiCheckinSummary {
    agree, changes, checkin_id, conversation_id, cost_usd, date, decisions, disagree, due_at,
    events, finished_at, kind, manual, reason, sent, started_at, state, team_id, title
} }

/// Something that came in about a rostered player that this check-in was told about (the Dime
/// autopilot plan, step 6).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiCheckinEvent {
    /// news: the item's id.
    pub news_id: Option<i64>,
    /// NBA player id.
    pub player_id: i64,
    /// (RFC 3339).
    pub received_at: String,
    pub source: String,
    /// The server's line about it, as the brief gave it.
    pub summary: String,
    /// availability: the new verdict (out, doubtful, available).
    pub verdict: Option<String>,
}
reads! { AiCheckinEvent { news_id, player_id, received_at, source, summary, verdict } }

/// Body for POST /v1/internal/ai/conversations.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AiConversationCreateReq {
    /// One of the caller's teams: what 'my team' means in this conversation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_id: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiConversationResp {
    pub data: Option<AiConversationDetail>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { AiConversationResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiConversationDetail {
    /// The check-in that started it, for a check-in's conversation: its first turn's message is the
    /// server's brief, not the user's.
    pub checkin: Option<AiCheckinSummary>,
    /// (RFC 3339).
    pub created_at: String,
    /// True when the conversation takes no more turns: start a new one.
    pub full: bool,
    /// Every turn, oldest first, failed ones included.
    pub history: Vec<AiTurnView>,
    pub id: i64,
    /// chat (the user's), a check-in's conversation, one of Dime's notes in a draft room, or a
    /// draft room's Dime chat (room).
    pub kind: String,
    /// The user's turn running now, until it is written: read this again every few seconds while it
    /// is set.
    pub pending: Option<AiPendingTurn>,
    pub team_id: Option<i64>,
    /// The first message, shortened; null until one is sent.
    pub title: Option<String>,
    pub turns: i64,
    /// (RFC 3339).
    pub updated_at: String,
}
reads! { AiConversationDetail {
    checkin, created_at, full, history, id, kind, pending, team_id, title, turns, updated_at
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiTurnView {
    /// The user's own note on this answer.
    pub comment: Option<String>,
    pub cost_usd: f64,
    /// (RFC 3339).
    pub created_at: String,
    pub feedback: Option<String>,
    pub id: i64,
    pub message: String,
    /// 'ok', or the error code the turn ended with.
    pub outcome: String,
    /// The answer as the user saw it: text and blocks, in order.
    pub parts: Vec<AiTurnViewParts>,
}
reads! { AiTurnView { comment, cost_usd, created_at, feedback, id, message, outcome, parts } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiBlockPart {
    pub block: AiBlockPartBlock,
}
reads! { AiBlockPart { block } }

/// Something the user asked Dime to do at a time, saved (or cancelled) in this chat: shown with its
/// time, a Cancel while it waits, and its check-in's conversation once it ran. Shown as it stands
/// now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiAskBlock {
    pub ask_id: i64,
    /// The check-in that ran it.
    pub checkin_id: Option<i64>,
    /// That check-in's conversation, to open it.
    pub conversation_id: Option<i64>,
    /// (RFC 3339).
    pub due_at: String,
    /// Unique within its turn, e.g. 'a1'.
    pub id: String,
    /// The move it comes down to, when the user named one.
    pub r#move: Option<AiAskMove>,
    /// Why it closed without running: user (cancelled), late (missed), budget, not_allowed or off
    /// (skipped; off: Dime was switched off on the server at its time), start_failed.
    pub reason: Option<String>,
    pub state: String,
    pub team_id: i64,
    /// What to do, in the words Dime saved.
    pub what: String,
}
reads! { AiAskBlock {
    ask_id, checkin_id, conversation_id, due_at, id, r#move = "move", reason, state, team_id,
    what
} }

/// A bar or line chart the server built from the agent's tool results; the model never types its
/// values.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiChart {
    /// The x values, in drawing order.
    pub categories: Vec<String>,
    /// Unique within its turn, e.g. 'c1'.
    pub id: String,
    pub kind: String,
    /// The tool results the values were copied from.
    pub result_ids: Vec<String>,
    pub series: Vec<AiChartSeries>,
    pub title: String,
    /// The lookups behind those results.
    pub tools: Vec<String>,
    /// X values before the chart's limit.
    pub total_rows: i64,
    /// The column along the x axis.
    pub x: AiChartAxis,
}
reads! { AiChart { categories, id, kind, result_ids, series, title, tools, total_rows, x } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiChartSeries {
    pub key: String,
    pub label: String,
    /// One value per category, in order; null is a gap.
    pub values: Vec<Option<f64>>,
}
reads! { AiChartSeries { key, label, values } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiChartAxis {
    pub key: String,
    pub label: String,
}
reads! { AiChartAxis { key, label } }

/// One call a check-in made (usr.ai_decisions), holds included: shown in its conversation for the
/// user to agree or disagree with. A change to the lineup or the roster names the shadow proposal
/// behind it, the chip shown just above it in the same turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiDecisionBlock {
    /// What Dime did about it on its own, where its row is at AI; null where the change is a
    /// review.
    pub action: Option<AiDecisionAction>,
    pub area: String,
    /// Whose plan it reviewed; none for a move no automation makes.
    pub automation: String,
    /// hold: keep the plan (or do nothing) · change: do something else.
    pub call: String,
    pub decision_id: i64,
    /// Unique within its turn, e.g. 'd1'.
    pub id: String,
    /// The shadow proposal behind a change.
    pub proposal_id: Option<i64>,
    pub reason: String,
    /// What Dime would do, one line.
    pub summary: String,
    /// The user's call on it; null until they make one.
    pub verdict: Option<String>,
}
reads! { AiDecisionBlock {
    action, area, automation, call, decision_id, id, proposal_id, reason, summary, verdict
} }

/// What Dime did about a change on its own, on automations at AI (the Dime autopilot plan, step 5;
/// usr.autopilot_actions). A blocked or refused move is left as a chip.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiDecisionAction {
    /// (RFC 3339).
    pub at: Option<String>,
    /// What happened, in a sentence.
    pub message: String,
    /// sent (it went out) · blocked (a rule of the policy stopped it before anything was sent) ·
    /// refused (the route or ESPN said no) · failed (ESPN unreachable, credentials, an error).
    pub outcome: String,
    /// The rule that blocked it (cap_day, league_limit, user_protected (the user protected him),
    /// paused, writes_off, ...; reserve, protected and churn only on moves held back before they
    /// were removed) or the error code.
    pub rule: Option<String>,
}
reads! { AiDecisionAction { at, message, outcome, rule } }

/// A place in the app, from the app map: the server builds its steps and link, the model never
/// types them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiPlace {
    /// The desk's name, e.g. 'Week'.
    pub desk: String,
    /// href opens the screen itself; otherwise the steps lead there from href.
    pub direct: bool,
    /// A path in the app: the screen's own link, or its desk's when it has none.
    pub href: String,
    /// Unique within its turn, e.g. 'pl1' (a proposal's are p1, p2, ...).
    pub id: String,
    /// The map is of the build the user has open.
    pub matches_build: bool,
    /// The app map's id of the screen.
    pub screen_id: String,
    /// The clicks from the desk's front, e.g. 'Week › Market P › ONE DAY'.
    pub steps: String,
}
reads! { AiPlace { desk, direct, href, id, matches_build, screen_id, steps } }

/// The chip as a block in a turn's parts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiProposal {
    pub add: Option<AiProposalPlayer>,
    /// Projected change for the matchup (points, or category wins); for a lineup chip the day's
    /// change in points, if a points league.
    pub change: Option<f64>,
    /// The NBA date the move is for (YYYY-MM-DD).
    pub date: String,
    /// Matchup day index, 0 = the matchup's first day.
    pub day: i64,
    /// Mon, Tue, ...
    pub dow: String,
    pub drop: Option<AiProposalPlayer>,
    /// When the chip stops being stageable (the day's first tip, or its rollover) (RFC 3339).
    pub expires_at: String,
    /// Unique within its turn, e.g. 'p1'.
    pub id: String,
    pub kind: String,
    pub lane: Option<AiLaneAction>,
    /// A lineup chip's slot moves; empty otherwise.
    pub moves: Vec<AiProposalMove>,
    pub pickup: Option<AiCancelPickupAction>,
    pub proposal_id: i64,
    /// The agent's reason, as it wrote it.
    pub reason: String,
    /// The league's scoring format the change is in.
    pub scoring: Option<String>,
    /// ESPN's day for the move (the scheduled pickup's day; a lineup chip's board,
    /// `ApplyLineupMovesReq.expected_scoring_period_id`).
    pub scoring_period_id: i64,
    /// (RFC 3339).
    pub sent_at: Option<String>,
    /// A scheduled pickup's, when his day's lineup is full and he can start over a starter with no
    /// game; none: nothing to choose, or it couldn't be worked out.
    pub start: Option<AiPickupStart>,
    /// proposed (can be staged), sent, dismissed, expired, or shadow (a check-in's: what Dime would
    /// have done, never staged or sent).
    pub state: String,
    pub steer: Option<AiSteerAction>,
    /// One sentence: the move, its day, and what sending does.
    pub summary: String,
    pub team_id: i64,
}
reads! { AiProposal {
    add, change, date, day, dow, drop, expires_at, id, kind, lane, moves, pickup, proposal_id,
    reason, scoring, scoring_period_id, sent_at, start, state, steer, summary, team_id
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiProposalPlayer {
    /// ESPN player id: what the roster transaction / scheduled pickup takes.
    pub espn_id: i64,
    pub name: String,
    /// nba.players.id when known (Scout, headshot).
    pub nba_player_id: Option<i64>,
    /// NBA tricode.
    pub team: Option<String>,
}
reads! { AiProposalPlayer { espn_id, name, nba_player_id, team } }

/// A lane chip: `op` start (`POST /teams/{team_id}/stream-lanes` with `holder.espn_id` as
/// player_id), pause or resume (`PATCH .../stream-lanes/{lane_id}`), stop (`DELETE
/// .../stream-lanes/{lane_id}`), each with its proposal_id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiLaneAction {
    pub adds: Option<i64>,
    pub adds_left: Option<i64>,
    /// start: who would hold the spot each day.
    pub days: Vec<AiLaneDay>,
    /// (YYYY-MM-DD).
    pub end_date: String,
    /// (RFC 3339).
    pub first_decision_at: Option<String>,
    /// start: the projected gain over holding.
    pub gain: Option<f64>,
    pub hold_value: Option<f64>,
    /// Who holds the spot (a start: whose spot it streams).
    pub holder: AiProposalPlayer,
    /// The lane; none for a start.
    pub lane_id: Option<i64>,
    pub op: String,
    /// pause, resume, stop: the lane's status when proposed.
    pub status: Option<String>,
    pub value: Option<f64>,
}
reads! { AiLaneAction {
    adds, adds_left, days, end_date, first_decision_at, gain, hold_value, holder, lane_id, op,
    status, value
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiLaneDay {
    /// (YYYY-MM-DD).
    pub date: String,
    pub player: AiProposalPlayer,
    pub switch: bool,
    pub value: f64,
}
reads! { AiLaneDay { date, player, switch, value } }

/// One slot move of a lineup chip, as the lineup write takes it (`LineupMoveReq`: espn_id,
/// from_slot_id, to_slot_id) and the tray shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiProposalMove {
    /// ESPN player id: `LineupMoveReq.player_id`.
    pub espn_id: i64,
    /// Its name (PG, UT, BE, IR, ...).
    pub from_slot: String,
    /// The slot he is in on the chip's board.
    pub from_slot_id: i64,
    pub name: String,
    /// nba.players.id when known (Scout, headshot).
    pub nba_player_id: Option<i64>,
    /// The planner's note: his game, 'no game today', 'OUT'.
    pub note: Option<String>,
    /// start (bench to active), bench (to the bench), shift (the rest).
    pub role: MoveRole,
    /// NBA tricode.
    pub team: Option<String>,
    pub to_slot: String,
    pub to_slot_id: i64,
}
reads! { AiProposalMove {
    espn_id, from_slot, from_slot_id, name, nba_player_id, note, role, team, to_slot,
    to_slot_id
} }

/// What a lineup move does.
#[derive(Debug, Clone, Default, PartialEq, Copy, Eq, Hash, serde::Deserialize)]
pub enum MoveRole {
    /// a bench player enters an active slot.
    #[serde(rename = "start")]
    Start,
    /// an active player leaves for the bench.
    #[serde(rename = "bench")]
    Bench,
    /// an active player moves between active slots to make a chain work.
    #[serde(rename = "shift")]
    Shift,
    /// What this build doesn't know, or nothing.
    #[default]
    #[serde(other)]
    Unknown,
}

/// A cancel_pickup chip: applied with `DELETE /teams/{team_id}/pickups/{pickup_id}` and its
/// proposal_id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiCancelPickupAction {
    pub add: AiProposalPlayer,
    /// (YYYY-MM-DD).
    pub date: String,
    pub drop: Option<AiProposalPlayer>,
    /// The stream lane that scheduled it, if one did.
    pub lane_id: Option<i64>,
    pub pickup_id: i64,
}
reads! { AiCancelPickupAction { add, date, drop, lane_id, pickup_id } }

/// A pickup for a later day whose lineup is full, where he can start all the same: the tray's box.
/// What it says is sent as `SchedulePickupReq.start_over_idle`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiPickupStart {
    /// Dime proposed that he joins the bench instead.
    pub bench: bool,
    /// The starter with no game who would sit; none: others only shift to make room.
    pub over: Option<AiProposalPlayer>,
}
reads! { AiPickupStart { bench, over } }

/// A steer chip: applied with `POST /teams/{team_id}/holds` and its proposal_id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiSteerAction {
    pub clear: Vec<AiHoldCleared>,
    pub holds: Vec<AiHoldChange>,
}
reads! { AiSteerAction { clear, holds } }

/// A live hold a steer chip clears.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiHoldCleared {
    /// What it does, in a line.
    pub effect: String,
    /// (YYYY-MM-DD).
    pub ends_on: String,
    pub hold_id: i64,
    pub kind: String,
    pub player: AiProposalPlayer,
    /// Why it was set.
    pub reason: String,
    /// override only: the share of his usual value (0 = he misses).
    pub share: Option<f64>,
    /// (YYYY-MM-DD).
    pub starts_on: String,
}
reads! { AiHoldCleared { effect, ends_on, hold_id, kind, player, reason, share, starts_on } }

/// One hold a steer chip sets (usr.team_holds once applied).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiHoldChange {
    /// What it does, in a line.
    pub effect: String,
    /// (YYYY-MM-DD).
    pub ends_on: String,
    pub kind: String,
    pub player: AiProposalPlayer,
    /// override only: the share of his usual value (0 = he misses).
    pub share: Option<f64>,
    /// (YYYY-MM-DD).
    pub starts_on: String,
}
reads! { AiHoldChange { effect, ends_on, kind, player, share, starts_on } }

/// A table the server built from the agent's tool results; the model never types its values.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiTable {
    pub columns: Vec<AiTableColumn>,
    /// Unique within its turn, e.g. 't1'.
    pub id: String,
    /// The tool results the rows were copied from.
    pub result_ids: Vec<String>,
    /// One list of cells per row, in column order.
    pub rows: Vec<Vec<serde_json::Value>>,
    pub title: String,
    /// The lookups behind those results.
    pub tools: Vec<String>,
    /// Rows before the table's limit.
    pub total_rows: i64,
}
reads! { AiTable { columns, id, result_ids, rows, title, tools, total_rows } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiTableColumn {
    pub key: String,
    pub label: String,
}
reads! { AiTableColumn { key, label } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiTextPart {
    pub text: String,
}
reads! { AiTextPart { text } }

/// The user's turn running now, as its stream had shown it about a second ago: what a page that
/// lost the stream (left the desk, reloaded, dropped the connection) shows until the turn is
/// written and joins `history`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiPendingTurn {
    /// The user's message.
    pub message: String,
    /// The answer so far: text and blocks, in order.
    pub parts: Vec<AiTurnViewParts>,
    /// (RFC 3339).
    pub started_at: String,
    /// What the agent is doing, as the stream's last `status` said; null while it writes the
    /// answer.
    pub status: Option<String>,
}
reads! { AiPendingTurn { message, parts, started_at, status } }

/// Base response model that all API responses should extend. Provides consistent structure across
/// all endpoints.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BaseResponse {
    pub data: Option<serde_json::Value>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { BaseResponse { data, error_code, message, status, timestamp } }

/// Body for POST /v1/internal/ai/conversations/{conversation_id}/turns.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AiTurnReq {
    /// The frontend build the user has open, its commit's full SHA: CV AI reads that build's app
    /// map, or the newest when it has none yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    pub message: String,
    /// Where in the app the user asked from, in the client's words (the terminal pane says its
    /// desk, team, day and view): the turn's header carries it, so 'this page' and 'here' mean that
    /// place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
}

/// What the agent is doing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiTurnStatus {
    /// tool (a lookup) · note (the agent's own progress note) · step (each step after the first
    /// starts, when whatever the last status said is done).
    pub kind: String,
    pub text: String,
    /// Which lookup, for a tool.
    pub tool: Option<String>,
}
reads! { AiTurnStatus { kind, text, tool } }

/// More of the answer's prose, as it is written.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiTurnText {
    pub delta: String,
}
reads! { AiTurnText { delta } }

/// The turn failed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiTurnError {
    /// AI_DECLINED, AI_TIMEOUT, AI_INCOMPLETE, AI_BUSY, ...
    pub code: String,
    pub message: String,
}
reads! { AiTurnError { code, message } }

/// The turn is over: always the last event.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiTurnDone {
    pub cost_usd: f64,
    pub duration_ms: i64,
    pub model_calls: i64,
    /// ok, or the code of the error that ended it.
    pub outcome: String,
    /// Null when it couldn't be read.
    pub spend: Option<AiTurnSpend>,
    /// Its row; null when it couldn't be written.
    pub turn_id: Option<i64>,
}
reads! { AiTurnDone { cost_usd, duration_ms, model_calls, outcome, spend, turn_id } }

/// The caller's month so far, this turn included.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiTurnSpend {
    pub cap_usd: f64,
    pub month_usd: f64,
}
reads! { AiTurnSpend { cap_usd, month_usd } }

/// Supported fantasy providers.
#[derive(Debug, Clone, Default, PartialEq, Copy, Eq, Hash, serde::Deserialize)]
pub enum FantasyProvider {
    #[serde(rename = "espn")]
    Espn,
    #[serde(rename = "yahoo")]
    Yahoo,
    /// What this build doesn't know, or nothing.
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CvMeResp {
    pub data: Option<CvMe>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { CvMeResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CvMe {
    pub email: String,
    /// What this terminal is called in the account's list.
    pub name: String,
    /// (RFC 3339).
    pub signed_in_at: String,
}
reads! { CvMe { email, name, signed_in_at } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CategoryDefResp {
    pub higher_is_better: bool,
    pub is_rate: bool,
    pub key: String,
    pub label: String,
}
reads! { CategoryDefResp { higher_is_better, is_rate, key, label } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DailyActionPlayer {
    pub avg_points: Option<f64>,
    pub injury_status: Option<String>,
    pub lineup_slot: Option<String>,
    pub lineup_slot_id: Option<i64>,
    pub name: String,
    pub nba_player_id: Option<i64>,
    pub player_id: i64,
    pub team: String,
}
reads! { DailyActionPlayer {
    avg_points, injury_status, lineup_slot, lineup_slot_id, name, nba_player_id, player_id,
    team
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LineupMoveResult {
    pub from_slot: String,
    pub from_slot_id: i64,
    pub name: String,
    pub note: Option<String>,
    pub player_id: i64,
    pub role: MoveRole,
    pub to_slot: String,
    pub to_slot_id: i64,
}
reads! { LineupMoveResult {
    from_slot, from_slot_id, name, note, player_id, role, to_slot, to_slot_id
} }

/// Get user teams response.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TeamGetResp {
    pub data: Option<Vec<TeamResponse>>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TeamGetResp { data, error_code, message, status, timestamp } }

/// Team data response model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TeamResponse {
    pub capabilities: ProviderCapabilitiesResp,
    pub league: Option<LeagueSummary>,
    pub league_info: LeagueInfoPublic,
    pub team_id: i64,
}
reads! { TeamResponse { capabilities, league, league_info, team_id } }

/// What this team's provider can do for it. The client reads these instead of branching on the
/// provider name: a feature is offered when its capability is true and renders the empty state with
/// `write_blocked_reason` otherwise.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProviderCapabilitiesResp {
    pub account_teams: bool,
    pub daily_lineups: bool,
    pub draft_import: bool,
    pub draft_sync: bool,
    pub lineup_read: bool,
    pub lineup_write: bool,
    pub live_totals: bool,
    pub position_limits: bool,
    pub transactions: bool,
    pub waiver_claims: bool,
    pub write_scope: bool,
}
reads! { ProviderCapabilitiesResp {
    account_teams, daily_lineups, draft_import, draft_sync, lineup_read, lineup_write,
    live_totals, position_limits, transactions, waiver_claims, write_scope
} }

/// Provider-detected league settings (scoring format), embedded in team responses.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeagueSummary {
    pub categories: Vec<CategoryDefResp>,
    pub category_win_mode: Option<String>,
    pub id: i64,
    pub name: Option<String>,
    pub point_weights: std::collections::BTreeMap<String, f64>,
    pub position_weights:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, f64>>,
    pub provider: FantasyProvider,
    pub provider_league_id: String,
    pub scoring_preview: Option<String>,
    pub scoring_type: String,
    pub season: i64,
    pub settings_synced: bool,
    pub settings_synced_at: Option<String>,
    pub sport: String,
}
reads! { LeagueSummary {
    categories, category_win_mode, id, name, point_weights, position_weights, provider,
    provider_league_id, scoring_preview, scoring_type, season, settings_synced,
    settings_synced_at, sport
} }

/// What a client is allowed to see about a stored team. Deliberately a separate model rather than
/// `LeagueInfo` with fields excluded: a model that cannot *represent* a credential cannot leak one,
/// however it is constructed. `LeagueInfo` stays the internal working object that carries secrets
/// to the provider services. `yahoo_team_key` is here because it identifies a team, not because it
/// grants anything — it is useless without a token.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeagueInfoPublic {
    pub espn_team_id: Option<i64>,
    pub has_espn_credentials: bool,
    pub has_yahoo_credentials: bool,
    pub league_id: i64,
    pub league_name: Option<String>,
    pub provider: FantasyProvider,
    pub scoring_preview: Option<String>,
    pub sport: String,
    pub team_name: String,
    pub yahoo_team_key: Option<String>,
    pub year: i64,
}
reads! { LeagueInfoPublic {
    espn_team_id, has_espn_credentials, has_yahoo_credentials, league_id, league_name, provider,
    scoring_preview, sport, team_name, yahoo_team_key, year
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TeamsOverviewResp {
    pub data: Option<TeamsOverviewData>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TeamsOverviewResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TeamsOverviewData {
    /// (RFC 3339).
    pub as_of: String,
    pub counts: std::collections::BTreeMap<String, i64>,
    /// (RFC 3339).
    pub next_deadline_at: Option<String>,
    pub teams: Vec<TeamOverview>,
}
reads! { TeamsOverviewData { as_of, counts, next_deadline_at, teams } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TeamOverview {
    pub automation: Option<OverviewAutomation>,
    pub can_write: bool,
    pub error: Option<OverviewError>,
    pub items: Vec<OverviewItem>,
    pub league_name: Option<String>,
    pub matchup: Option<OverviewMatchup>,
    pub missing: Vec<String>,
    pub nba_date: Option<String>,
    pub next: Option<OverviewNext>,
    pub provider: FantasyProvider,
    pub roster_version: Option<String>,
    pub scoring_format: Option<String>,
    pub scoring_period_id: Option<i64>,
    pub season: Option<OverviewSeason>,
    pub season_state: String,
    pub sport: String,
    pub state: String,
    pub team_id: i64,
    pub team_name: String,
    pub tonight: Option<OverviewTonight>,
    pub week: Option<Vec<OverviewDay>>,
    pub write_blocked_reason: Option<String>,
}
reads! { TeamOverview {
    automation, can_write, error, items, league_name, matchup, missing, nba_date, next,
    provider, roster_version, scoring_format, scoring_period_id, season, season_state, sport,
    state, team_id, team_name, tonight, week, write_blocked_reason
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverviewAutomation {
    pub autopilot: bool,
    pub daily_actions: String,
    pub dime: bool,
    pub lanes: String,
    pub late_scratch: String,
    pub lineup: String,
}
reads! { OverviewAutomation { autopilot, daily_actions, dime, lanes, late_scratch, lineup } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverviewError {
    pub code: String,
    pub message: String,
}
reads! { OverviewError { code, message } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverviewItem {
    pub action: DailyAction,
    pub covered_by: Option<String>,
    /// (RFC 3339).
    pub deadline_at: Option<String>,
    pub deadline_et: Option<String>,
    pub standing: String,
}
reads! { OverviewItem { action, covered_by, deadline_at, deadline_et, standing } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DailyAction {
    pub blocked_reason: Option<String>,
    pub counterpart: Option<DailyActionPlayer>,
    pub detail: Option<String>,
    pub game_date: Option<String>,
    pub game_time_et: Option<String>,
    pub id: String,
    pub kind: String,
    pub moves: Vec<LineupMoveResult>,
    pub player: DailyActionPlayer,
    pub title: String,
    pub transaction: Option<DailyActionTransaction>,
}
reads! { DailyAction {
    blocked_reason, counterpart, detail, game_date, game_time_et, id, kind, moves, player,
    title, transaction
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DailyActionTransaction {
    pub drop_player_id: Option<i64>,
    pub pickup: StreamerPlayerResp,
}
reads! { DailyActionTransaction { drop_player_id, pickup } }

/// A streaming candidate player.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamerPlayerResp {
    pub acquisition_status: Option<String>,
    pub avg_points_last_n: Option<f64>,
    pub avg_points_season: f64,
    pub avg_source: Option<String>,
    pub b2b_game_count: i64,
    pub default_position_id: Option<i64>,
    pub game_days: Vec<i64>,
    pub games_remaining: i64,
    pub has_b2b: bool,
    pub injured: bool,
    pub injury_status: Option<String>,
    pub live_day: Option<f64>,
    pub live_values: Option<Vec<f64>>,
    pub live_week: Option<f64>,
    pub name: String,
    pub nba_player_id: Option<i64>,
    pub player_id: i64,
    pub streamer_score: f64,
    pub team: String,
    pub valid_positions: Vec<String>,
    /// (YYYY-MM-DD).
    pub waivers_until: Option<String>,
}
reads! { StreamerPlayerResp {
    acquisition_status, avg_points_last_n, avg_points_season, avg_source, b2b_game_count,
    default_position_id, game_days, games_remaining, has_b2b, injured, injury_status, live_day,
    live_values, live_week, name, nba_player_id, player_id, streamer_score, team,
    valid_positions, waivers_until
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverviewMatchup {
    pub categories: Option<OverviewCategories>,
    pub end: String,
    pub matchup_period: i64,
    pub opponent_name: String,
    pub opponent_projected: Option<f64>,
    pub opponent_score: f64,
    pub scoring_format: String,
    pub start: String,
    pub win_chance: Option<f64>,
    pub your_projected: Option<f64>,
    pub your_score: f64,
}
reads! { OverviewMatchup {
    categories, end, matchup_period, opponent_name, opponent_projected, opponent_score,
    scoring_format, start, win_chance, your_projected, your_score
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverviewCategories {
    pub losses: i64,
    pub ties: i64,
    pub wins: i64,
}
reads! { OverviewCategories { losses, ties, wins } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverviewNext {
    /// (RFC 3339).
    pub at: String,
    pub kind: String,
    pub label: String,
}
reads! { OverviewNext { at, kind, label } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverviewSeason {
    /// (RFC 3339).
    pub as_of: String,
    pub losses: i64,
    pub playoff_odds: Option<f64>,
    pub playoff_teams: i64,
    pub standing: Option<i64>,
    pub teams: i64,
    pub ties: i64,
    pub wins: i64,
}
reads! { OverviewSeason {
    as_of, losses, playoff_odds, playoff_teams, standing, teams, ties, wins
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverviewTonight {
    pub bench: Vec<OverviewSeat>,
    pub counts: std::collections::BTreeMap<String, i64>,
    pub first_tip_et: Option<String>,
    pub ir: Vec<OverviewSeat>,
    /// (RFC 3339).
    pub next_lock_at: Option<String>,
    pub next_lock_et: Option<String>,
    pub points: Option<f64>,
    pub seats: Vec<OverviewSeat>,
}
reads! { OverviewTonight {
    bench, counts, first_tip_et, ir, next_lock_at, next_lock_et, points, seats
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverviewSeat {
    pub game_date: Option<String>,
    pub game_time_et: Option<String>,
    pub injury_status: Option<String>,
    pub mark: String,
    pub name: Option<String>,
    pub nba_player_id: Option<i64>,
    pub opponent: Option<String>,
    pub player_id: Option<i64>,
    pub points: Option<f64>,
    pub slot: String,
    pub slot_id: i64,
    pub team: Option<String>,
}
reads! { OverviewSeat {
    game_date, game_time_et, injury_status, mark, name, nba_player_id, opponent, player_id,
    points, slot, slot_id, team
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverviewDay {
    pub date: String,
    pub estimated: bool,
    pub kind: String,
    pub opponent_games: i64,
    pub opponent_points: Option<f64>,
    pub your_games: i64,
    pub your_points: Option<f64>,
}
reads! { OverviewDay {
    date, estimated, kind, opponent_games, opponent_points, your_games, your_points
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalFreeAgentsResp {
    pub data: Option<features::TerminalReadFreeAgents>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalFreeAgentsResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalGamesResp {
    pub data: Option<features::TerminalReadGames>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalGamesResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalLogResp {
    pub data: Option<TerminalLog>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalLogResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalLog {
    /// Newest first.
    pub entries: Vec<TerminalLogEntry>,
    /// false: ESPN's own list couldn't be read, so a move made in its app may be missing.
    pub espn_read: bool,
    /// There are older ones since then.
    pub more: bool,
    /// How far back it goes: 12/9.
    pub since: String,
}
reads! { TerminalLog { entries, espn_read, more, since } }

/// One change made to the roster or a lineup, or tried.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalLogEntry {
    /// When, on the reader's clock: Tue 5:12P.
    pub at: Option<String>,
    /// you, auto-lineup, late scratch, daily actions, scheduled pickup, stream lane, Dime or ESPN
    /// (its own app).
    pub by: String,
    /// The day it is for, when it wasn't made that day: Thu 12/24.
    pub day: Option<String>,
    /// The same on every read: w812, p44, or ESPN's own for a move made there.
    pub id: String,
    pub moves: Vec<TerminalLogMove>,
    /// It was made: ESPN took it; false: it was refused, failed or never ran.
    pub ok: bool,
    /// Why it wasn't made, or what fell short: ESPN hadn't shown it yet, nobody was dropped, he was
    /// left on the bench.
    pub why: Option<String>,
}
reads! { TerminalLogEntry { at, by, day, id, moves, ok, why } }

/// One player of a change: who starts or sits, or who came and went.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalLogMove {
    pub action: String,
    /// A lineup move's: BE, UT, IR.
    pub from_slot: Option<String>,
    pub name: String,
    pub nba_id: Option<i64>,
    pub to_slot: Option<String>,
    /// The planner's reason: no game today.
    pub why: Option<String>,
}
reads! { TerminalLogMove { action, from_slot, name, nba_id, to_slot, why } }

/// `data`: who the macro names, or why it names nobody (`error`: no day to work on, a lineup that
/// can't be read, nobody who can be dropped).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalMacroResp {
    pub data: Option<features::MacroAnswer>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalMacroResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalMatchupResp {
    pub data: Option<TerminalMatchup>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalMatchupResp { data, error_code, message, status, timestamp } }

/// The matchup, and what the service isn't told of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalMatchup {
    // features/TerminalReadMatchup's.
    pub what: String,
    pub week: features::WeekTag,
    /// "points" or "categories".
    pub format: String,
    pub you: features::SideScore,
    pub opp: features::SideScore,
    /// A category league: the categories each side leads now.
    pub record: Option<features::MatchupRecord>,
    pub categories: Vec<features::StatBar>,
    pub day: Option<features::MatchDay>,
    // Its own.
    /// How many seconds ago its scores were read.
    pub age: i64,
    /// The chance you win the week, 0 to 1; none when it can't be told.
    pub chance: Option<f64>,
}
reads! { TerminalMatchup { what, week, format, you, opp, record, categories, day, age, chance } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalNewsResp {
    pub data: Option<TerminalNews>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalNewsResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalNews {
    pub items: Vec<TerminalNewsItem>,
    /// Whose news; none for a roster's or the league's.
    pub player: Option<TerminalNewsPlayer>,
    pub verdict: Option<TerminalVerdict>,
}
reads! { TerminalNews { items, player, verdict } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalNewsItem {
    /// When it was published, on the reader's clock.
    pub at: Option<String>,
    /// One player's news only.
    pub body: Option<String>,
    pub headline: String,
    pub kind: String,
    pub players: Vec<TerminalNewsPlayer>,
    pub source: String,
    pub url: Option<String>,
}
reads! { TerminalNewsItem { at, body, headline, kind, players, source, url } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalNewsPlayer {
    pub name: String,
    pub nba_id: Option<i64>,
}
reads! { TerminalNewsPlayer { name, nba_id } }

/// Whether a player plays his next game.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalVerdict {
    /// When he is expected back: 12/28.
    pub back: Option<String>,
    /// The game it is about: Wed 12/23.
    pub day: Option<String>,
    /// When it last changed, on the reader's clock.
    pub since: Option<String>,
    /// Who decided it: the NBA injury report.
    pub source: Option<String>,
    pub why: Option<String>,
    /// out, doubtful, questionable, day to day, probable or available.
    pub word: String,
}
reads! { TerminalVerdict { back, day, since, source, why, word } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalPickupsResp {
    pub data: Option<features::TerminalReadPickups>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalPickupsResp { data, error_code, message, status, timestamp } }

/// A write the shell asks to plan.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TerminalPlanReq {
    /// The day the prompt is in, by index in the week; default today. A chip is planned on its own
    /// day.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub day: Option<i64>,
    pub op: TerminalPlanReqOp,
    /// IANA time zone for tip times (America/Chicago); default ET.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tz: Option<String>,
}

/// Pick up a free agent, into an open spot or in place of one of your players.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct OpAdd {
    /// Scheduled for a day with a full lineup: he joins the bench. False: he starts over a starter
    /// with no game, which the plan then says. A `cv` too old to show who sits leaves it out. Left
    /// out, it reads as true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bench: Option<bool>,
    /// Claim him off waivers: a pickup for the day they end, whose plan says what a won claim
    /// costs. False: not, and the answer says where he could be claimed. A `cv` too old to ask for
    /// it leaves it out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim: Option<bool>,
    /// Who leaves for him; null: an open spot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drop: Option<i64>,
    /// The free agent's ESPN player id.
    pub fa: i64,
}

/// The best lineup, as the Week desk's autoslot plans it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct OpAuto {
    /// Every day left in the week; false: the day alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub week: Option<bool>,
}

/// Start one of your players, bench him, drop him or put him on IR.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct OpOne {
    /// ESPN player id.
    pub p: i64,
}

/// Call off a pickup scheduled for a later day.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct OpCancel {
    /// The scheduled pickup's id.
    pub pickup: i64,
}

/// Send a move Dime proposed: an AI desk chip that moves players on ESPN (an add / drop, a pickup
/// for a later day, a day's lineup), planned on the chip's own day as the terminal's other writes
/// are.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct OpChip {
    /// As an add's: a pickup for a day with a full lineup joins the bench. False: as Dime proposed
    /// it, and the plan says who sits. A `cv` too old to show who sits leaves it out. Left out, it
    /// reads as true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bench: Option<bool>,
    /// The chip's proposal_id.
    pub proposal: i64,
}

/// Put one of your players in the open spot named, where `start` takes the first he can play.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct OpMove {
    /// ESPN player id.
    pub p: i64,
    /// The spot, as the roster shows it.
    pub slot: String,
}

/// The roster lock on one of your players: nothing drops him until it is lifted. ESPN has no part
/// in it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct OpProtect {
    /// ESPN player id.
    pub p: i64,
}

/// Swap two of your players' slots.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct OpSwap {
    /// ESPN player id.
    pub a: i64,
    /// ESPN player id.
    pub b: i64,
}

/// `data`: the plan, kept for its send for 15 minutes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalPlanResp {
    pub data: Option<TerminalPlanData>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalPlanResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalPlanData {
    pub plan: serde_json::Value,
}
reads! { TerminalPlanData { plan } }

/// What a write does, as the shell prints it, kept for its send.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeptWritePlan {
    // features/WritePlan's.
    /// `lineup`, `add`, `drop` or `cancel`.
    pub kind: String,
    pub team: String,
    /// "Tue 12/22": the lineup's day, or the day a pickup is scheduled for.
    pub day: Option<String>,
    pub moves: Vec<features::WritePlanMove>,
    /// The lineups of a plan for several days, soonest first; `day` and `moves` are a single day's.
    pub days: Option<Vec<features::WritePlanDay>>,
    /// The days after it that ESPN carries the lineup into ("Wed–Sun").
    pub carries: Option<String>,
    pub add: Option<features::WritePlanPlayer>,
    /// The free agent's games from the day he counts (`lands`).
    pub games: Option<i64>,
    /// The day he counts from ("Wed"); "then" for a day the week doesn't name.
    pub lands: Option<String>,
    pub drop: Option<features::WritePlanPlayer>,
    /// "Made now, counts today".
    pub timing: Option<String>,
    /// The day a drop made after today's first tip leaves the roster.
    pub leaves: Option<String>,
    /// Scheduled for a later day, not made now.
    pub scheduled: bool,
    /// The lineup is full on a scheduled pickup's day, and he can start all the same; `benched`
    /// says whether he does.
    pub choice: bool,
    /// The starter with no game who sits if he starts; none when others only shift to make room.
    pub over: Option<features::WritePlanPlayer>,
    /// He joins the bench on his day, and nobody sits for him.
    pub benched: bool,
    /// He is on waivers, and a scheduled pickup can claim him.
    pub claim: Option<features::WritePlanClaim>,
    /// What it does to the week, as projected.
    pub gain: Option<f64>,
    /// Adds left this matchup before this one.
    pub adds_left: Option<i64>,
    // Its own.
    /// Names it to the send.
    pub id: i64,
}
reads! { KeptWritePlan {
    kind, team, day, moves, days, carries, add, games, lands, drop, timing, leaves, scheduled,
    choice, over, benched, claim, gain, adds_left = "addsLeft", id
} }

/// A roster lock's plan, kept for its send.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeptLockPlan {
    /// Whom it is about.
    pub add: LockedPlayer,
    /// What protecting him calls off, a line each: the pickup of A Free Agent on Thu 12/24.
    pub cancels: Vec<String>,
    /// Names it to the send.
    pub id: i64,
    pub kind: String,
    /// The fantasy team's name.
    pub team: String,
}
reads! { KeptLockPlan { add, cancels, id, kind, team } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LockedPlayer {
    pub team: Option<String>,
    pub who: features::TerminalPlayer,
}
reads! { LockedPlayer { team, who } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalSentResp {
    pub data: Option<TerminalSent>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalSentResp { data, error_code, message, status, timestamp } }

/// How a send went: made (`ok`), or not made and why.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalSent {
    pub message: String,
    /// How long the send took, in milliseconds.
    pub ms: i64,
    pub ok: bool,
}
reads! { TerminalSent { message, ms, ok } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalRosterResp {
    pub data: Option<features::TerminalReadRoster>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalRosterResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalTodayResp {
    pub data: Option<TerminalToday>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalTodayResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalToday {
    /// Why no pickup is offered, when it is the league's adds.
    pub adds_blocked: Option<String>,
    /// Wed 12/23.
    pub day: Option<String>,
    /// Bench players with a game today and no spot to play it in.
    pub idle: Vec<String>,
    pub moves: Vec<TerminalMove>,
    /// The free agents couldn't be read, so no pickup was looked for.
    pub no_pool: bool,
}
reads! { TerminalToday { adds_blocked, day, idle, moves, no_pool } }

/// One of today's moves, as the app words it, and the write that makes it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalMove {
    /// Why, its times on the reader's clock.
    pub detail: Option<String>,
    pub kind: String,
    /// Who he trades spots with (`swap`), or who is dropped for him (`add`).
    pub other: Option<TerminalMovePlayer>,
    pub player: TerminalMovePlayer,
    /// Start Victor Wembanyama.
    pub title: String,
    /// The terminal's command for it (`auto`: with today's other lineup moves); none when nothing
    /// can make it yet.
    pub write: Option<String>,
}
reads! { TerminalMove { detail, kind, other, player, title, write } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalMovePlayer {
    pub espn_id: i64,
    pub name: String,
    pub nba_id: Option<i64>,
}
reads! { TerminalMovePlayer { espn_id, name, nba_id } }

/// `data`: the terminal's layout of the week (its days, both sides' totals, each player's cells),
/// what `ls` prints.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalWeekResp {
    pub data: Option<features::TeamWeek>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalWeekResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalWhereResp {
    pub data: Option<TerminalWhere>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TerminalWhereResp { data, error_code, message, status, timestamp } }

/// Who in the league has a player.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalWhere {
    /// The fantasy team that has him.
    pub holder: Option<String>,
    pub nba_team: Option<String>,
    pub place: String,
    pub player: TerminalMovePlayer,
    /// On waivers: the day the claims are settled, Thu 12/24.
    pub until: Option<String>,
}
reads! { TerminalWhere { holder, nba_team, place, player, until } }

/// Response for GET /v1/players/search.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerSearchResp {
    pub data: Option<PlayerSearchData>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { PlayerSearchResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerSearchData {
    pub limit: i64,
    pub offset: i64,
    pub players: Vec<PlayerSearchItem>,
    pub query: String,
    pub total: i64,
}
reads! { PlayerSearchData { limit, offset, players, query, total } }

/// Minimal dimension-backed player identity for search results.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerSearchItem {
    /// ESPN player ID, when mapped.
    pub espn_id: Option<i64>,
    /// NBA player ID.
    pub id: i64,
    pub name: String,
    /// UTC timestamp of the player identity row (RFC 3339).
    pub player_updated_at: String,
    pub position: Option<String>,
    /// UTC timestamp of the joined profile snapshot, or null when no profile is stored (RFC 3339).
    pub profile_updated_at: Option<String>,
    /// Team abbreviation from the player-profile snapshot; not a current-roster guarantee.
    pub team: Option<String>,
}
reads! { PlayerSearchItem {
    espn_id, id, name, player_updated_at, position, profile_updated_at, team
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerStatsResp {
    pub data: Option<PlayerStats>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { PlayerStatsResp { data, error_code, message, status, timestamp } }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerStats {
    pub advanced_stats: Option<AdvancedStatsData>,
    pub avg_stats: AvgStats,
    pub game_logs: Vec<GameLog>,
    pub games_played: i64,
    pub id: i64,
    pub name: String,
    pub point_weights: std::collections::BTreeMap<String, f64>,
    pub team: String,
    pub window: String,
    pub window_games: i64,
}
reads! { PlayerStats {
    advanced_stats, avg_stats, game_logs, games_played, id, name, point_weights, team, window,
    window_games
} }

/// Advanced stats from pipeline - always season-level.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AdvancedStatsData {
    pub ast_pct: Option<f64>,
    pub ast_to_tov: Option<f64>,
    pub def_rating: Option<f64>,
    pub dreb_pct: Option<f64>,
    pub net_rating: Option<f64>,
    pub off_rating: Option<f64>,
    pub oreb_pct: Option<f64>,
    pub pace: Option<f64>,
    pub pie: Option<f64>,
    pub plus_minus: Option<f64>,
    pub reb_pct: Option<f64>,
    pub tov_pct: Option<f64>,
    pub usg_pct: Option<f64>,
}
reads! { AdvancedStatsData {
    ast_pct, ast_to_tov, def_rating, dreb_pct, net_rating, off_rating, oreb_pct, pace, pie,
    plus_minus, reb_pct, tov_pct, usg_pct
} }

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AvgStats {
    pub avg_assists: f64,
    pub avg_blocks: f64,
    pub avg_efg_pct: f64,
    pub avg_fg3_pct: f64,
    pub avg_fg3a: f64,
    pub avg_fg3m: f64,
    pub avg_fg_pct: f64,
    pub avg_fga: f64,
    pub avg_fgm: f64,
    pub avg_fpts: f64,
    pub avg_ft_pct: f64,
    pub avg_ft_rate: f64,
    pub avg_fta: f64,
    pub avg_ftm: f64,
    pub avg_minutes: f64,
    pub avg_points: f64,
    pub avg_rebounds: f64,
    pub avg_steals: f64,
    pub avg_three_rate: f64,
    pub avg_ts_pct: f64,
    pub avg_turnovers: f64,
}
reads! { AvgStats {
    avg_assists, avg_blocks, avg_efg_pct, avg_fg3_pct, avg_fg3a, avg_fg3m, avg_fg_pct, avg_fga,
    avg_fgm, avg_fpts, avg_ft_pct, avg_ft_rate, avg_fta, avg_ftm, avg_minutes, avg_points,
    avg_rebounds, avg_steals, avg_three_rate, avg_ts_pct, avg_turnovers
} }

/// Individual game in a player's game log.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameLog {
    /// Assists.
    pub ast: i64,
    /// Blocks.
    pub blk: i64,
    /// Game date (YYYY-MM-DD).
    pub date: String,
    /// Three-pointers attempted.
    pub fg3a: i64,
    /// Three-pointers made.
    pub fg3m: i64,
    /// Field goals attempted.
    pub fga: i64,
    /// Field goals made.
    pub fgm: i64,
    /// Fantasy points scored.
    pub fpts: i64,
    /// Free throws attempted.
    pub fta: i64,
    /// Free throws made.
    pub ftm: i64,
    /// NBA game ID when the stored schedule identifies a unique matchup.
    pub game_id: Option<String>,
    /// Whether this was a home game.
    pub home: Option<bool>,
    /// Minutes played.
    pub min: i64,
    /// The opponent's final score; null until the game is final or when the game is unknown.
    pub opp_score: Option<i64>,
    /// Opponent team abbreviation.
    pub opponent: Option<String>,
    /// Points.
    pub pts: i64,
    /// Rebounds.
    pub reb: i64,
    /// Steals.
    pub stl: i64,
    /// His team's final score; null until the game is final or when the game is unknown.
    pub team_score: Option<i64>,
    /// Turnovers.
    pub tov: i64,
}
reads! { GameLog {
    ast, blk, date, fg3a, fg3m, fga, fgm, fpts, fta, ftm, game_id, home, min, opp_score,
    opponent, pts, reb, stl, team_score, tov
} }

/// Response for GET /v1/teams/{abbrev}/live-game.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NBATeamLiveGameResp {
    pub data: Option<NBATeamLiveGameData>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { NBATeamLiveGameResp { data, error_code, message, status, timestamp } }

/// Current, most recent, or upcoming game for an NBA team.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NBATeamLiveGameData {
    pub arena: Option<String>,
    pub away_periods: Vec<i64>,
    pub away_score: Option<i64>,
    pub away_team: String,
    pub away_top_performers: Vec<TopPerformer>,
    pub game_clock: Option<String>,
    pub game_date: String,
    pub game_id: Option<String>,
    pub home_periods: Vec<i64>,
    pub home_score: Option<i64>,
    pub home_team: String,
    pub home_top_performers: Vec<TopPerformer>,
    pub injured_players: Vec<InjuredPlayer>,
    pub is_today: bool,
    pub is_upcoming: bool,
    pub period: Option<i64>,
    pub score_history: Vec<GameScoreSnapshot>,
    pub start_time_et: Option<String>,
    pub status: String,
}
reads! { NBATeamLiveGameData {
    arena, away_periods, away_score, away_team, away_top_performers, game_clock, game_date,
    game_id, home_periods, home_score, home_team, home_top_performers, injured_players,
    is_today, is_upcoming, period, score_history, start_time_et, status
} }

/// Top performer in a game.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TopPerformer {
    pub ast: i64,
    pub blk: i64,
    pub fg3m: i64,
    pub fga: i64,
    pub fgm: i64,
    pub min: i64,
    pub name: String,
    pub player_id: i64,
    pub pts: i64,
    pub reb: i64,
    pub stl: i64,
}
reads! { TopPerformer { ast, blk, fg3m, fga, fgm, min, name, player_id, pts, reb, stl } }

/// Player with an injury status.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InjuredPlayer {
    pub expected_return: Option<String>,
    pub injury_type: Option<String>,
    pub name: String,
    pub player_id: i64,
    pub status: String,
}
reads! { InjuredPlayer { expected_return, injury_type, name, player_id, status } }

/// Response for GET /v1/teams/{abbrev}/schedule.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TeamScheduleResp {
    pub data: Option<TeamScheduleData>,
    pub error_code: Option<String>,
    pub message: String,
    pub status: ApiStatus,
    pub timestamp: Option<String>,
}
reads! { TeamScheduleResp { data, error_code, message, status, timestamp } }

/// Response data for a team's schedule.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TeamScheduleData {
    /// Number of remaining scheduled games.
    pub remaining_games: i64,
    /// List of games.
    pub schedule: Vec<ScheduleGame>,
    /// Team abbreviation.
    pub team: String,
    /// Full team name.
    pub team_name: String,
    /// Total games in response.
    pub total_games: i64,
}
reads! { TeamScheduleData { remaining_games, schedule, team, team_name, total_games } }

/// Individual game in a team's schedule.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScheduleGame {
    /// Whether this game is a back-to-back.
    pub back_to_back: bool,
    /// The NBA Cup final, which is in no team's record.
    pub cup_final: bool,
    /// Game date (YYYY-MM-DD).
    pub date: String,
    /// Whether this is a home game.
    pub home: bool,
    /// Opponent team abbreviation.
    pub opponent: String,
    /// Opponent's defensive rating (points allowed per 100 possessions).
    pub opponent_def_rating: Option<f64>,
    /// Opponent's score (if game completed).
    pub opponent_score: Option<i64>,
    /// Game status: scheduled, in_progress, or final.
    pub status: String,
    /// Team's score (if game completed).
    pub team_score: Option<i64>,
}
reads! { ScheduleGame {
    back_to_back, cup_final, date, home, opponent, opponent_def_rating, opponent_score, status,
    team_score
} }

/// The contract has no name for this.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(tag = "kind")]
pub enum AiTurnViewParts {
    #[serde(rename = "block")]
    Block(AiBlockPart),
    #[serde(rename = "text")]
    Text(AiTextPart),
    /// What this build doesn't know, or nothing.
    #[default]
    #[serde(other)]
    Unknown,
}

/// The contract has no name for this.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(tag = "type")]
pub enum AiBlockPartBlock {
    #[serde(rename = "ask")]
    Ask(AiAskBlock),
    #[serde(rename = "chart")]
    Chart(AiChart),
    #[serde(rename = "decision")]
    Decision(AiDecisionBlock),
    #[serde(rename = "place")]
    Place(AiPlace),
    #[serde(rename = "proposal")]
    Proposal(AiProposal),
    #[serde(rename = "table")]
    Table(AiTable),
    /// What this build doesn't know, or nothing.
    #[default]
    #[serde(other)]
    Unknown,
}

/// The contract has no name for this.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "kind")]
pub enum TerminalPlanReqOp {
    #[serde(rename = "add")]
    Add(OpAdd),
    #[serde(rename = "auto")]
    Auto(OpAuto),
    #[serde(rename = "bench")]
    Bench(OpOne),
    #[serde(rename = "cancel")]
    Cancel(OpCancel),
    #[serde(rename = "chip")]
    Chip(OpChip),
    #[serde(rename = "drop")]
    Drop(OpOne),
    #[serde(rename = "ir")]
    Ir(OpOne),
    #[serde(rename = "move")]
    Move(OpMove),
    #[serde(rename = "protect")]
    Protect(OpProtect),
    #[serde(rename = "start")]
    Start(OpOne),
    #[serde(rename = "swap")]
    Swap(OpSwap),
    #[serde(rename = "unprotect")]
    Unprotect(OpProtect),
}

/// Messages of the features service, which the Court Vision API hands on.
pub mod features {
    /// Whether a day is over, today, or still to come.
    #[derive(Debug, Clone, Default, PartialEq, Copy, Eq, Hash, serde::Deserialize)]
    pub enum DayKind {
        #[serde(rename = "past")]
        Past,
        #[serde(rename = "today")]
        Today,
        #[serde(rename = "future")]
        Future,
        /// What this build doesn't know, or nothing.
        #[default]
        #[serde(other)]
        Unknown,
    }

    /// One game's box score (final or so far). The columns are basketball's: in any other sport they
    /// are 0 and the score is in `stats`.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct BoxScore {
        pub min: Option<f64>,
        pub pts: f64,
        pub reb: f64,
        pub ast: f64,
        pub stl: f64,
        pub blk: f64,
        pub tov: f64,
        pub fgm: f64,
        pub fga: f64,
        pub ftm: f64,
        pub fta: f64,
        pub fg3m: f64,
        /// By the sport's stat keys: "pass_yds", "rush_td". Basketball's has only what a category
        /// league scores that has no column: the threes tried ("fg3a") behind its 3P%.
        pub stats: Option<std::collections::BTreeMap<String, f64>>,
    }
    reads! { BoxScore { min, pts, reb, ast, stl, blk, tov, fgm, fga, ftm, fta, fg3m, stats } }

    /// How a player's day stands.
    #[derive(Debug, Clone, Default, PartialEq, Copy, Eq, Hash, serde::Deserialize)]
    pub enum CellState {
        #[serde(rename = "none")]
        None,
        #[serde(rename = "final")]
        Final,
        #[serde(rename = "live")]
        Live,
        #[serde(rename = "upcoming")]
        Upcoming,
        #[serde(rename = "out")]
        Out,
        #[serde(rename = "dnp")]
        Dnp,
        /// His team plays and he isn't expected to: a starting pitcher between two turns. Said only of
        /// a sport whose players take turns.
        #[serde(rename = "rests")]
        Rests,
        /// What this build doesn't know, or nothing.
        #[default]
        #[serde(other)]
        Unknown,
    }

    /// Which part of the lineup a spot is in.
    #[derive(Debug, Clone, Default, PartialEq, Copy, Eq, Hash, serde::Deserialize)]
    pub enum SeatGroup {
        #[serde(rename = "active")]
        Active,
        #[serde(rename = "bench")]
        Bench,
        #[serde(rename = "ir")]
        Ir,
        #[serde(rename = "drop")]
        Drop,
        /// What this build doesn't know, or nothing.
        #[default]
        #[serde(other)]
        Unknown,
    }

    /// The week laid out for the terminal.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TeamWeek {
        pub team_id: i64,
        pub failed: Option<String>,
        pub label: String,
        pub period: i64,
        pub range: Option<String>,
        pub you: TerminalSide,
        pub opp: TerminalSide,
        pub projected: TerminalPair,
        pub days: Vec<TerminalDay>,
        pub players: Vec<ShellPlayer>,
        /// The free agents are named once the market is read (the terminal's macros read it).
        pub market_ready: bool,
        pub tonight: Vec<TerminalTonight>,
        pub dime: Option<String>,
    }
    reads! { TeamWeek {
        team_id = "teamId", failed, label, period, range, you, opp, projected, days, players,
        market_ready = "marketReady", tonight, dime
    } }

    /// A side's name and its score now.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TerminalSide {
        pub name: String,
        pub now: Option<f64>,
    }
    reads! { TerminalSide { name, now } }

    /// Both sides' projected finals.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TerminalPair {
        pub you: Option<f64>,
        pub opp: Option<f64>,
    }
    reads! { TerminalPair { you, opp } }

    /// One day: both sides' points and your lineup.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TerminalDay {
        pub key: String,
        pub label: String,
        pub index: usize,
        pub today: bool,
        pub date: String,
        pub kind: DayKind,
        pub starts: u32,
        pub you: TerminalPoints,
        pub opp: TerminalPoints,
        pub lineup: Vec<TerminalSeat>,
        pub dime: Option<String>,
    }
    reads! { TerminalDay { key, label, index, today, date, kind, starts, you, opp, lineup, dime } }

    /// One side's points on a day.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TerminalPoints {
        pub actual: Option<f64>,
        pub projected: Option<f64>,
    }
    reads! { TerminalPoints { actual, projected } }

    /// One lineup spot on a day.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TerminalSeat {
        pub slot: String,
        pub active: bool,
        pub player: Option<TerminalPlayer>,
        pub game: Option<TerminalGame>,
        pub value: Option<f64>,
        pub played: bool,
        pub notes: Vec<String>,
    }
    reads! { TerminalSeat { slot, active, player, game, value, played, notes } }

    /// A player, by name and id.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TerminalPlayer {
        pub name: String,
        pub nba_id: Option<i64>,
        pub espn_id: Option<i64>,
    }
    reads! { TerminalPlayer { name, nba_id = "nbaId", espn_id = "espnId" } }

    /// A player's game, in words.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TerminalGame {
        /// none, out, dnp, live, final or pre.
        pub state: String,
        pub text: String,
    }
    reads! { TerminalGame { state, text } }

    /// A player the terminal can look up by name.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct ShellPlayer {
        pub name: String,
        pub team: Option<String>,
        /// "PG/SG".
        pub pos: Option<String>,
        pub nba_id: Option<i64>,
        pub espn_id: Option<i64>,
        /// roster, opp or fa.
        pub r#where: String,
    }
    reads! { ShellPlayer { name, team, pos, nba_id = "nbaId", espn_id = "espnId", r#where = "where" } }

    /// A player's game tonight, on either side.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TerminalTonight {
        pub espn_id: i64,
        pub line: Option<BoxScore>,
        pub fpts: Option<f64>,
        pub label: String,
    }
    reads! { TerminalTonight { espn_id = "espnId", line, fpts, label } }

    /// The matchup's adds: what is used, waiting and staged, and what that leaves.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct MatchupAdds {
        /// ESPN's count of the team's adds this matchup.
        pub used: i64,
        pub kind: AddsLimitKind,
        /// The matchup's total, when `kind` is `total`.
        pub total: Option<i64>,
        pub per_game_day: Option<i64>,
        pub game_days: Option<i64>,
        /// (YYYY-MM-DD).
        pub start: Option<String>,
        /// (YYYY-MM-DD).
        pub end: Option<String>,
        /// Pickups waiting on this matchup's days; none when its dates are unknown.
        pub scheduled: Option<i64>,
        /// Adds staged on the desk that count this matchup.
        pub staged: i64,
        /// The total less what is used, scheduled and staged.
        pub left: Option<i64>,
        /// What a season cap leaves after every pickup waiting and every add staged, a later matchup's
        /// too.
        pub season_left: Option<i64>,
        pub season_used: i64,
        pub season_limit: Option<i64>,
        /// What can still be added this matchup: the tighter of the matchup's room and the season's.
        /// None when neither caps it, and while the matchup's total isn't counted (the season's room
        /// alone could promise more than the matchup allows).
        pub room: Option<i64>,
    }
    reads! { MatchupAdds {
        used, kind, total, per_game_day = "perGameDay", game_days = "gameDays", start, end,
        scheduled, staged, left, season_left = "seasonLeft", season_used = "seasonUsed",
        season_limit = "seasonLimit", room
    } }

    /// How the league sets the matchup's adds: a known total, one whose days aren't counted yet, or no
    /// limit.
    #[derive(Debug, Clone, Default, PartialEq, Copy, Eq, Hash, serde::Deserialize)]
    pub enum AddsLimitKind {
        #[serde(rename = "total")]
        Total,
        #[serde(rename = "uncounted")]
        Uncounted,
        #[serde(rename = "none")]
        None,
        /// What this build doesn't know, or nothing.
        #[default]
        #[serde(other)]
        Unknown,
    }

    /// Who is ahead.
    #[derive(Debug, Clone, Default, PartialEq, Copy, Eq, Hash, serde::Deserialize)]
    pub enum Leader {
        #[serde(rename = "you")]
        You,
        #[serde(rename = "opp")]
        Opp,
        #[serde(rename = "tie")]
        Tie,
        /// What this build doesn't know, or nothing.
        #[default]
        #[serde(other)]
        Unknown,
    }

    /// One thing for each side of the matchup: yours and your opponent's.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct FlagPerSide {
        pub you: bool,
        pub opp: bool,
    }
    reads! { FlagPerSide { you, opp } }

    /// One stat, side against side.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct StatBar {
        pub key: String,
        pub label: String,
        pub you: f64,
        pub opp: f64,
        pub lower_is_better: bool,
        pub is_rate: bool,
        pub leader: Option<Leader>,
        /// The headline: fantasy points.
        pub headline: bool,
        /// A projection, not a result.
        pub projected: bool,
        /// The sides with no number in it, which is sent as a 0: an ERA before the first out. Nobody
        /// leads it. Left out where both have one.
        pub without: Option<FlagPerSide>,
    }
    reads! { StatBar {
        key, label, you, opp, lower_is_better = "lowerIsBetter", is_rate = "isRate", leader,
        headline, projected, without
    } }

    /// Who a macro names, or why it names nobody: `picks` with `about`, or `error` alone.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct MacroAnswer {
        /// The players it names, the best answer first. There may be none of them: nobody is out
        /// tonight.
        pub picks: Option<Vec<MacroPick>>,
        /// What the list is ("your players ruled out for Tue 12/22").
        pub about: Option<String>,
        /// Why it can't name anyone here, for the person who typed it.
        pub error: Option<String>,
    }
    reads! { MacroAnswer { picks, about, error } }

    /// A player a macro names, with why.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct MacroPick {
        /// The player, as the terminal names him.
        pub player: ShellPlayer,
        /// Why he is named ("BE · LAL 6:30P").
        pub note: String,
    }
    reads! { MacroPick { player, note } }

    /// The week a team's answer is about.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct WeekTag {
        pub period: i64,
        /// "Dec 14 – 20".
        pub range: Option<String>,
    }
    reads! { WeekTag { period, range } }

    /// One side of the matchup.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct SideScore {
        pub name: String,
        /// Points so far and the projected finish; none in a category league, which `record` scores.
        pub now: Option<f64>,
        pub projected: Option<f64>,
        /// Starts still to play this week.
        pub left: u32,
    }
    reads! { SideScore { name, now, projected, left } }

    /// A category league's score.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct MatchupRecord {
        pub won: usize,
        pub lost: usize,
        pub tied: usize,
    }
    reads! { MatchupRecord { won, lost, tied } }

    /// One day, spot against spot.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct MatchDay {
        pub index: usize,
        /// Its folder: "tue", or "tue-12-15" when a week has two Tuesdays.
        pub key: String,
        /// "Tue 12/15".
        pub label: String,
        pub kind: DayKind,
        pub you: MatchDaySide,
        pub opp: MatchDaySide,
        pub rows: Vec<MatchDayRow>,
        /// The spots are today's, not the day's own: how the opponent stands on a day ahead, and either
        /// side on a finished day nobody recorded.
        pub as_today: FlagPerSide,
    }
    reads! { MatchDay { index, key, label, kind, you, opp, rows, as_today = "asToday" } }

    /// One side's day: its points, and how many of its players are live, done and still to play.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct MatchDaySide {
        pub actual: Option<f64>,
        pub projected: Option<f64>,
        pub live: usize,
        pub done: usize,
        pub to_play: usize,
    }
    reads! { MatchDaySide { actual, projected, live, done, to_play = "toPlay" } }

    /// One lineup spot, and who is in it on each side.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct MatchDayRow {
        pub slot: String,
        pub group: SeatGroup,
        pub you: Option<MatchDayPlayer>,
        pub opp: Option<MatchDayPlayer>,
        /// Who leads the spot, by the points that count.
        pub edge: Option<Leader>,
    }
    reads! { MatchDayRow { slot, group, you, opp, edge } }

    /// A player in a spot, with his night.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct MatchDayPlayer {
        pub player: TerminalPlayer,
        pub game: Option<TerminalGame>,
        /// Scored, or expected (`projected`).
        pub points: Option<f64>,
        pub projected: bool,
        pub counts: bool,
        pub health: Option<String>,
    }
    reads! { MatchDayPlayer { player, game, points, projected, counts, health } }

    /// The free agents, by what each adds.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TerminalReadFreeAgents {
        pub what: String,
        pub week: WeekTag,
        /// The day they play, when the ask is a day's.
        pub day: Option<DayTag>,
        /// The first day an add made now counts, once that is no longer today.
        pub adds_from: Option<DayTag>,
        /// The gains are a pickup's made for `day`, not now.
        pub scheduled: bool,
        /// The active spots of `day` no game fills: a game there benches nobody.
        pub open: Option<usize>,
        /// Open roster spots: an add needs no drop.
        pub room: i64,
        /// The player every row gives up, when they all give up the same one.
        pub drop: Option<TerminalPlayer>,
        pub adds: Option<MatchupAdds>,
        /// How many fit the ask; `rows` are the best of them.
        pub found: usize,
        pub rows: Vec<FreeAgentRow>,
    }
    reads! { TerminalReadFreeAgents {
        what, week, day, adds_from = "addsFrom", scheduled, open, room, drop, adds, found, rows
    } }

    /// A day of the week as the shell names it.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct DayTag {
        pub index: usize,
        /// Its folder: "tue", or "tue-12-15" when a week has two Tuesdays.
        pub key: String,
        /// "Tue 12/15".
        pub label: String,
        pub kind: DayKind,
    }
    reads! { DayTag { index, key, label, kind } }

    /// A free agent, and what he adds.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct FreeAgentRow {
        pub player: ShellPlayer,
        /// Who he plays on `day`: "@LAL".
        pub opp: Option<String>,
        /// What he adds to `day`, and to the week.
        pub day: Option<f64>,
        pub week: f64,
        /// Points a game: over `day` or the games left where the engine prices him, else his recent
        /// average.
        pub worth: f64,
        pub season: f64,
        /// The days left he plays, by index.
        pub plays: Vec<usize>,
        pub health: Option<String>,
        pub waivers: bool,
        /// Who is given up for him, when the rows don't all give up the same player.
        pub drop: Option<TerminalPlayer>,
    }
    reads! { FreeAgentRow { player, opp, day, week, worth, season, plays, health, waivers, drop } }

    /// A side's players, in lineup order.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TerminalReadRoster {
        pub what: String,
        pub week: WeekTag,
        pub team: String,
        /// The opponent's.
        pub them: bool,
        pub days: Vec<DayTag>,
        /// The day the spots are from.
        pub spots: Option<DayTag>,
        pub rows: Vec<RosterRow>,
    }
    reads! { TerminalReadRoster { what, week, team, them, days, spots, rows } }

    /// A roster spot, and who is in it.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct RosterRow {
        pub slot: String,
        pub group: SeatGroup,
        /// None: an open spot.
        pub player: Option<ShellPlayer>,
        /// Each day's game, none on a day without one.
        pub days: Vec<Option<RosterCell>>,
        /// His games still to finish, those he is ruled out of left out.
        pub left: usize,
        /// Expected points a game this week, and over the rest of the season.
        pub worth: Option<f64>,
        pub season: Option<f64>,
        pub health: Option<String>,
        /// Why he is out, or may be.
        pub reason: Option<String>,
        pub notes: Vec<String>,
    }
    reads! { RosterRow { slot, group, player, days, left, worth, season, health, reason, notes } }

    /// A player's game on a day.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct RosterCell {
        pub state: CellState,
        pub opp: Option<String>,
        /// Scored, or expected.
        pub points: Option<f64>,
        pub counts: bool,
    }
    reads! { RosterCell { state, opp, points, counts } }

    /// A night's games.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TerminalReadGames {
        pub what: String,
        /// YYYY-MM-DD, and "Tue 12/22".
        pub date: String,
        pub label: String,
        /// The night's day of the team's week; none outside a team, and on a night of another week.
        pub day: Option<DayTag>,
        pub games: Vec<NightGame>,
    }
    reads! { TerminalReadGames { what, date, label, day, games } }

    /// One of them, and who of the matchup plays in it.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct NightGame {
        pub id: Option<String>,
        pub away: String,
        pub home: String,
        pub away_score: Option<i64>,
        pub home_score: Option<i64>,
        pub state: NightGameState,
        /// "7:30P", "Q3 4:12", "final".
        pub when: String,
        /// Who of the matchup plays in it, those in the lineup first.
        pub you: Vec<NightGamePlayer>,
        pub opp: Vec<NightGamePlayer>,
    }
    reads! { NightGame {
        id, away, home, away_score = "awayScore", home_score = "homeScore", state, when, you, opp
    } }

    /// Where a game stands.
    #[derive(Debug, Clone, Default, PartialEq, Copy, Eq, Hash, serde::Deserialize)]
    pub enum NightGameState {
        #[serde(rename = "pre")]
        Pre,
        #[serde(rename = "live")]
        Live,
        #[serde(rename = "final")]
        Final,
        /// What this build doesn't know, or nothing.
        #[default]
        #[serde(other)]
        Unknown,
    }

    /// A player of the matchup who plays in it.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct NightGamePlayer {
        pub player: TerminalPlayer,
        /// Scored so far; none before the tip.
        pub points: Option<f64>,
        /// In the lineup, so his points count.
        pub counts: bool,
        pub health: Option<String>,
    }
    reads! { NightGamePlayer { player, points, counts, health } }

    /// The pickups scheduled, what became of the last week's, and the adds left.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct TerminalReadPickups {
        pub what: String,
        pub week: WeekTag,
        pub adds: Option<MatchupAdds>,
        /// Still to be made, soonest first.
        pub waiting: Vec<PickupRow>,
        /// The last week's, newest first.
        pub done: Vec<PickupRow>,
    }
    reads! { TerminalReadPickups { what, week, adds, waiting, done } }

    /// A pickup, as the shell prints it.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct PickupRow {
        pub id: i64,
        /// The day it is for: "Thu 12/24".
        pub day: String,
        pub add: TerminalPlayer,
        pub team: Option<String>,
        pub drop: Option<TerminalPlayer>,
        pub status: String,
        /// When it is tried, or was made, on the reader's clock: "Wed 12/23 7:05P". None once it is
        /// due.
        pub at: Option<String>,
        /// Why it waits, where he went, or why it didn't go through.
        pub note: Option<String>,
        /// A stream lane's: the lane made it and cancels it.
        pub lane: bool,
    }
    reads! { PickupRow { id, day, add, team, drop, status, at, note, lane } }

    /// One move of a lineup plan.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct WritePlanMove {
        pub who: TerminalPlayer,
        /// "start", "bench" or "move".
        pub role: String,
        pub from: String,
        pub to: String,
        /// "@LAL 7:30P".
        pub game: Option<String>,
        /// "out", "day to day".
        pub status: Option<String>,
        pub proj: Option<f64>,
        pub has_game: bool,
    }
    reads! { WritePlanMove { who, role, from, to, game, status, proj, has_game = "hasGame" } }

    /// One day's lineup in a plan for several.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct WritePlanDay {
        /// "Tue 12/22".
        pub day: String,
        pub moves: Vec<WritePlanMove>,
    }
    reads! { WritePlanDay { day, moves } }

    /// A player in a plan.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct WritePlanPlayer {
        pub who: TerminalPlayer,
        /// "SAS", "PF/C · SAS".
        pub team: Option<String>,
        /// His rest-of-season value a game (none: his average stands in).
        pub ros: Option<f64>,
        pub avg: Option<f64>,
    }
    reads! { WritePlanPlayer { who, team, ros, avg } }

    /// The waiver claim a scheduled pickup can put in.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct WritePlanClaim {
        /// The day his waivers end, "Thu 12/24". ESPN runs the claims early that day.
        pub until: String,
        /// The pickup claims him. If not, it waits for him to clear, and a team that claims him gets
        /// him first.
        pub on: bool,
    }
    reads! { WritePlanClaim { until, on } }
}
