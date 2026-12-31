//! The tables, read whole: a build needs every player's past few years and says of all of them at once.

use sport::tables::{rows, LoadError};
use tokio_postgres::Client;

use crate::facts::Facts;

/// Seasons before this one that still say something of a player: what is further back counts for under a tenth.
const SEASONS_BACK: i16 = 5;

/// Everything a build reads.
pub async fn load(client: &Client) -> Result<Facts, LoadError> {
    let this_season = "(SELECT max(season) FROM nfl.games)";
    let lately = format!("season >= {this_season} - {SEASONS_BACK}");
    Ok(Facts {
        players: rows(
            client,
            "SELECT id, name, position, team, birth_date, rookie_season, draft_pick, injury_status FROM nfl.players \
             WHERE team IS NOT NULL",
        )
        .await?,
        games: rows(
            client,
            &format!(
                "SELECT id, season, week, kickoff_at, home_team, away_team, home_score, away_score, status, spread, \
                 total, roof FROM nfl.games WHERE {lately}"
            ),
        )
        .await?,
        player_weeks: rows(
            client,
            &format!(
                "SELECT player_id, season, week, team, opponent, position, line, snap_share, final \
                 FROM nfl.player_weeks WHERE final AND {lately}"
            ),
        )
        .await?,
        week_reports: rows(
            client,
            &format!(
                "SELECT player_id, season, week, team, position, roster_status, depth_rank, report_status, practice, \
                 starter, espn_line FROM nfl.week_reports WHERE season = {this_season}"
            ),
        )
        .await?,
    })
}
