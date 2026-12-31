//! The tables, read whole: a build needs every player's last seasons and says of all of them at once.

use sport::tables::{rows, LoadError};
use tokio_postgres::Client;

use crate::facts::Facts;

/// Seasons before this one that still say something of a player: one further back counts for a tenth or less.
const SEASONS_BACK: i16 = 2;

/// Everything a build reads.
pub async fn load(client: &Client) -> Result<Facts, LoadError> {
    let this_season = "(SELECT max(season) FROM mlb.games)";
    let lately = format!("season >= {this_season} - {SEASONS_BACK}");
    Ok(Facts {
        players: rows(client, "SELECT id, position, eligible_slots, team, injury_status FROM mlb.players").await?,
        games: rows(
            client,
            &format!("SELECT id, season, day, starts_at, home_team, away_team, status FROM mlb.games WHERE {lately}"),
        )
        .await?,
        player_games: rows(
            client,
            &format!(
                "SELECT player_id, game_id, team, line FROM mlb.player_games \
                 WHERE day >= make_date({this_season} - {SEASONS_BACK}, 1, 1)"
            ),
        )
        .await?,
        // the newest word on each, of a game still to be played
        starters: rows(
            client,
            &format!(
                "SELECT DISTINCT ON (game_id, player_id) game_id, player_id, s.status FROM mlb.starters s \
                 JOIN mlb.games g ON g.id = s.game_id WHERE g.season = {this_season} AND g.status IN (1, 2) \
                 ORDER BY game_id, player_id, said_at DESC"
            ),
        )
        .await?,
        projections: rows(
            client,
            &format!(
                "SELECT DISTINCT ON (player_id) player_id, line FROM mlb.projections \
                 WHERE day >= make_date({this_season}, 1, 1) ORDER BY player_id, day DESC"
            ),
        )
        .await?,
    })
}
