//! Football's facts as the model reads them: the rows of the four `nfl` tables, and the same rows from the
//! files a fit reads (`data-platform/scripts/nfl_history.py`), one JSON object each.

use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use chrono_tz::US::Eastern;
use serde::Deserialize;

use crate::stats::{Line, Stored};

/// The game is over.
pub const FINAL: i16 = 3;

/// `nfl.players`.
#[derive(Clone, Debug, Deserialize)]
pub struct Player {
    pub id: i64,
    pub name: String,
    pub position: String,
    /// Today's team; none for a free agent.
    pub team: Option<String>,
    pub birth_date: Option<NaiveDate>,
    pub rookie_season: Option<i16>,
    pub draft_pick: Option<i16>,
    /// How he is today, in ESPN's word.
    pub injury_status: Option<String>,
}

/// `nfl.games`.
#[derive(Clone, Debug, Deserialize)]
pub struct Game {
    pub id: i64,
    pub season: i16,
    pub week: i16,
    pub kickoff_at: DateTime<Utc>,
    pub home_team: String,
    pub away_team: String,
    pub home_score: Option<i16>,
    pub away_score: Option<i16>,
    pub status: i16,
    /// Points the home team is favored by.
    pub spread: Option<f64>,
    pub total: Option<f64>,
    pub roof: Option<String>,
}

impl Game {
    /// Under a roof: no wind, no rain.
    pub fn indoors(&self) -> bool {
        matches!(self.roof.as_deref(), Some("dome" | "closed"))
    }
}

/// `nfl.player_weeks`: what he did. A row is there for everybody who took part.
#[derive(Clone, Debug, Deserialize)]
pub struct PlayerWeek {
    pub player_id: i64,
    pub season: i16,
    pub week: i16,
    pub team: String,
    pub opponent: String,
    pub position: String,
    pub line: Stored,
    pub snap_share: Option<f64>,
    #[serde(rename = "final")]
    pub is_final: bool,
}

impl PlayerWeek {
    /// Whether he had a part in it that a line can show: a man who only covered kicks did not.
    pub fn on_the_field(&self) -> bool {
        !self.line.is_empty() || self.snap_share.is_none_or(|share| share > 0.0)
    }
}

/// `nfl.week_reports`: what was known of him before the week's games.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct WeekReport {
    pub player_id: i64,
    pub season: i16,
    pub week: i16,
    pub team: String,
    pub position: String,
    pub roster_status: Option<String>,
    pub depth_rank: Option<i16>,
    pub report_status: Option<String>,
    pub practice: Option<String>,
    pub starter: Option<bool>,
    /// ESPN's projection. Empty: it expects nothing of him; none: it says nothing.
    pub espn_line: Option<Stored>,
}

impl WeekReport {
    /// What ESPN projects of him, where it expects something: an empty line says that he won't play, not what he does
    /// if he plays.
    pub fn projected(&self) -> Option<&Line> {
        self.espn_line.as_ref().filter(|line| !line.is_empty()).map(|line| &line.0)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub players: Vec<Player>,
    pub games: Vec<Game>,
    pub player_weeks: Vec<PlayerWeek>,
    pub week_reports: Vec<WeekReport>,
}

/// The Tuesday a week is filed under: the one its first game follows. ESPN turns a week at 3 AM Eastern.
pub fn tuesday(first_kickoff: DateTime<Utc>) -> NaiveDate {
    let day = (first_kickoff.with_timezone(&Eastern).naive_local() - Duration::hours(3)).date();
    day - Duration::days((day.weekday().num_days_from_monday() as i64 + 6) % 7)
}

pub mod files {
    //! The past seasons from files.

    use std::io::{BufRead, BufReader};
    use std::path::Path;

    use serde::de::DeserializeOwned;

    use super::Facts;

    fn rows<T: DeserializeOwned>(dir: &Path, table: &str) -> Result<Vec<T>, String> {
        let path = dir.join(format!("{table}.jsonl.gz"));
        let file = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        BufReader::new(flate2::read::GzDecoder::new(file))
            .lines()
            .map(|line| serde_json::from_str(&line.map_err(|e| e.to_string())?).map_err(|e| format!("{table}: {e}")))
            .collect()
    }

    pub fn read(dir: &Path) -> Result<Facts, String> {
        Ok(Facts {
            players: rows(dir, "players")?,
            games: rows(dir, "games")?,
            player_weeks: rows(dir, "player_weeks")?,
            week_reports: rows(dir, "week_reports")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_week_is_filed_under_the_tuesday_before_its_first_game() {
        let at = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
        let day = |s: &str| s.parse::<NaiveDate>().unwrap();
        // the 2026 opener, a Wednesday night; a Thursday night; a Sunday morning in London
        assert_eq!(tuesday(at("2026-09-10T00:20:00Z")), day("2026-09-08"));
        assert_eq!(tuesday(at("2027-01-01T01:15:00Z")), day("2026-12-29"));
        assert_eq!(tuesday(at("2026-10-11T13:30:00Z")), day("2026-10-06"));
        // a Tuesday night game is its own Tuesday's, and one that ends after midnight on Monday isn't
        assert_eq!(tuesday(at("2026-10-14T00:00:00Z")), day("2026-10-13"));
        assert_eq!(tuesday(at("2026-10-13T06:00:00Z")), day("2026-10-06"));
    }
}
