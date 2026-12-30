//! The tables, read whole: a build needs every player's past few years and says of all of them at once.

use serde::de::DeserializeOwned;
use tokio_postgres::Client;

use crate::facts::Facts;

/// Seasons before this one that still say something of a player: what is further back counts for under a tenth.
const SEASONS_BACK: i16 = 5;

#[derive(Debug)]
pub enum LoadError {
    Database(tokio_postgres::Error),
    /// A row that isn't what the tables' schema says.
    Row(String),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            // "db error" alone says nothing: what Postgres answered is its source
            LoadError::Database(e) => match e.as_db_error() {
                Some(said) => write!(f, "{}", said.message()),
                None => write!(f, "{e}"),
            },
            LoadError::Row(why) => write!(f, "{why}"),
        }
    }
}

impl From<tokio_postgres::Error> for LoadError {
    fn from(e: tokio_postgres::Error) -> Self {
        LoadError::Database(e)
    }
}

/// Each row as JSON, the form the files of past seasons have too, so one set of structs reads both.
async fn rows<T: DeserializeOwned>(client: &Client, what: &str) -> Result<Vec<T>, LoadError> {
    let sql = format!("SELECT row_to_json(t)::text FROM ({what}) t");
    let read = |row: tokio_postgres::Row| {
        let text: &str = row.get(0);
        serde_json::from_str(text).map_err(|e| LoadError::Row(format!("{e} in a row of: {what}")))
    };
    client.query(&sql, &[]).await?.into_iter().map(read).collect()
}

/// Everything a build reads, as of one moment.
pub async fn load(client: &Client) -> Result<Facts, LoadError> {
    client.batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
    let facts = read(client).await;
    client.batch_execute("ROLLBACK").await?;
    facts
}

async fn read(client: &Client) -> Result<Facts, LoadError> {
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
