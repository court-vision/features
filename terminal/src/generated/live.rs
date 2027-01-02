// Generated from data-platform's contract by typestry (python -m gen types). Do not edit.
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

/// The night as a live run left it, or the part of it that changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveSheet {
    /// the night, an Eastern date (YYYY-MM-DD).
    pub game_date: String,
    /// the newest stamp on the sheet: UTC, written without an offset.
    pub written_at: Option<String>,
    pub games: Vec<LiveSheetGame>,
    pub lines: Vec<LiveSheetLine>,
}
reads! { LiveSheet { game_date, written_at, games, lines } }

/// A game's newest score snapshot (nba.live_game_score_snapshots).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveSheetGame {
    pub game_id: NbaGameId,
    pub home_team: String,
    pub away_team: String,
    pub home_score: i64,
    pub away_score: i64,
    pub period: Option<i64>,
    /// time left in the period, an ISO 8601 duration as the NBA writes it (PT07M23.00S).
    pub game_clock: Option<String>,
    /// 1 scheduled, 2 in play, 3 final.
    pub game_status: i64,
    /// when the snapshot was taken: UTC, written without an offset.
    pub captured_at: Option<String>,
}
reads! { LiveSheetGame {
    game_id, home_team, away_team, home_score, away_score, period, game_clock, game_status,
    captured_at
} }

/// a game in the NBA's numbering (nba.games.game_id).
pub type NbaGameId = String;

/// One player's line in one game as the run left it: the fields of the backend's GET
/// /v1/live/players/today (LivePlayerItem), so a screen can lay it over the answer it holds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveSheetLine {
    pub player_id: NbaPlayerId,
    pub espn_id: Option<EspnPlayerId>,
    pub player_name: String,
    pub game_id: NbaGameId,
    /// the night, an Eastern date (YYYY-MM-DD).
    pub game_date: String,
    /// 1 scheduled, 2 in play, 3 final.
    pub game_status: i64,
    pub period: Option<i64>,
    /// time left in the period, an ISO 8601 duration as the NBA writes it (PT07M23.00S).
    pub game_clock: Option<String>,
    pub fpts: i64,
    pub pts: i64,
    pub reb: i64,
    pub ast: i64,
    pub stl: i64,
    pub blk: i64,
    pub tov: i64,
    pub min: i64,
    pub fgm: i64,
    pub fga: i64,
    pub fg3m: i64,
    pub fg3a: i64,
    pub ftm: i64,
    pub fta: i64,
    /// on the court when the box score was last read: never at a break, before the tip or once the
    /// game is over.
    pub on_court: Option<bool>,
    /// when the line was written, which every run does: UTC, written without an offset.
    pub last_updated: Option<String>,
}
reads! { LiveSheetLine {
    player_id, espn_id, player_name, game_id, game_date, game_status, period, game_clock, fpts,
    pts, reb, ast, stl, blk, tov, min, fgm, fga, fg3m, fg3a, ftm, fta, on_court, last_updated
} }

/// a player in the NBA's numbering (nba.players.id).
pub type NbaPlayerId = i64;

/// a player in ESPN's numbering, not the NBA's.
pub type EspnPlayerId = i64;

/// What changed in one game's plays, from the revision before `rev`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlaysChange {
    pub game_id: NbaGameId,
    /// the night, an Eastern date (YYYY-MM-DD).
    pub game_date: String,
    /// Each change adds one. A subscriber at `rev` - 1 lays this over what it has; one further back
    /// has missed a change and reads the game again. The first is 1, on no plays.
    pub rev: i64,
    /// the game is over.
    pub r#final: bool,
    /// new, or changed: each replaces the play with its `play_id`.
    pub plays: Vec<GamePlay>,
    /// taken back by the NBA.
    pub gone: Vec<GamePlayId>,
}
reads! { PlaysChange { game_id, game_date, rev, r#final = "final", plays, gone } }

/// One play, in Court Vision's words: the fields of the backend's GET
/// /v1/games/{date}/{game_id}/plays, so a screen can lay it over the answer it holds, and when it
/// happened.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GamePlay {
    pub play_id: GamePlayId,
    /// its place in the game: plays sorted by this are in order. A late entry gets the place it
    /// belongs in.
    pub position: i64,
    /// 1-4, then 5 and up for overtimes.
    pub period: i64,
    /// time left in the period, an ISO 8601 duration as the NBA writes it (PT07M23.00S).
    pub clock: String,
    /// the NBA's word: 2pt, 3pt, heave, freethrow, rebound, steal, block, turnover, foul,
    /// violation, substitution, timeout, jumpball, period, game; others can appear.
    pub kind: String,
    /// whose play it is; null for the game's own, such as a period's end.
    pub team: Option<String>,
    /// null for a team's play.
    pub player_id: Option<NbaPlayerId>,
    /// his name as the NBA shortens it (V. Wembanyama).
    pub player: Option<String>,
    /// what happened, without the player's name.
    pub words: String,
    /// what goes beside it: the assist, his points so far.
    pub note: Option<String>,
    /// whether a shot or a free throw went in; null for any other play.
    pub made: Option<bool>,
    /// points it scored.
    pub points: i64,
    /// after it.
    pub home_score: i64,
    pub away_score: i64,
    /// everyone in it: whose play it is, the assister, the fouled.
    pub players: Vec<NbaPlayerId>,
    /// (RFC 3339).
    pub happened_at: Option<String>,
}
reads! { GamePlay {
    play_id, position, period, clock, kind, team, player_id, player, words, note, made, points,
    home_score, away_score, players, happened_at
} }

/// a play within its game: the NBA's action number.
pub type GamePlayId = i64;
