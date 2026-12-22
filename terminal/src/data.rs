//! What a view reads: one player's season as the public API serves it
//! (`GET /v1/players/stats?player_id=…`, the `data` of its answer). Every field the view does not
//! need is left out, and every one it reads has a default, so an older or newer server still draws.

use serde::Deserialize;

/// What the web app or the command line hands a view: the player's stats, and what the stats
/// themselves don't carry (his position, from the player directory).
#[derive(Debug, Clone, Deserialize)]
pub struct ViewInput {
    pub stats: PlayerStats,
    #[serde(default)]
    pub pos: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PlayerStats {
    pub id: i64,
    pub name: String,
    pub team: String,
    pub games_played: u32,
    pub avg_stats: AvgStats,
    pub advanced_stats: Option<AdvancedStats>,
    pub game_logs: Vec<GameLog>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AvgStats {
    pub avg_fpts: f64,
    pub avg_points: f64,
    pub avg_rebounds: f64,
    pub avg_assists: f64,
    pub avg_steals: f64,
    pub avg_blocks: f64,
    pub avg_turnovers: f64,
    pub avg_minutes: f64,
    pub avg_fg_pct: f64,
    pub avg_fg3_pct: f64,
    pub avg_ft_pct: f64,
    pub avg_ts_pct: f64,
    pub avg_fg3m: f64,
    /// Makes and attempts a game (the shell's `stats` prints them as 9.1/17.4).
    pub avg_fgm: Option<f64>,
    pub avg_fga: Option<f64>,
    pub avg_ftm: Option<f64>,
    pub avg_fta: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AdvancedStats {
    pub usg_pct: Option<f64>,
    pub net_rating: Option<f64>,
}

/// One game he played. Scores are null until the game is final, the opponent when the stored
/// schedule doesn't name the fixture.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GameLog {
    /// `2026-12-20`
    pub date: String,
    pub opponent: Option<String>,
    pub home: Option<bool>,
    pub team_score: Option<i32>,
    pub opp_score: Option<i32>,
    pub fpts: f64,
    pub pts: f64,
    pub reb: f64,
    pub ast: f64,
    pub stl: f64,
    pub blk: f64,
    pub tov: f64,
    pub min: f64,
    pub fgm: f64,
    pub fga: f64,
    pub fg3m: f64,
    pub ftm: f64,
    pub fta: f64,
}

impl GameLog {
    /// `12/20`
    pub fn short_date(&self) -> String {
        let mut parts = self.date.split('-').skip(1);
        match (parts.next(), parts.next()) {
            (Some(m), Some(d)) => format!("{m}/{d}"),
            _ => self.date.clone(),
        }
    }

    /// `@NOP`, `vOKC`, or `—` when the fixture is unknown.
    pub fn matchup(&self) -> String {
        match (&self.opponent, self.home) {
            (Some(o), Some(false)) => format!("@{o}"),
            (Some(o), _) => format!("v{o}"),
            (None, _) => "—".into(),
        }
    }

    /// `W`, `L`, or a blank until the game is final.
    pub fn result(&self) -> &'static str {
        match (self.team_score, self.opp_score) {
            (Some(a), Some(b)) if a > b => "W",
            (Some(a), Some(b)) if a < b => "L",
            _ => " ",
        }
    }
}
