//! The morning's reads from Postgres, the adopted status table, and the stored snapshot a state is
//! compared with.
//!
//! This is the only reading of a season: the data platform writes these tables and asks here what they
//! mean (which notes still hold, `Engine::standings`; who was a regular, `Engine::status_fit`). Numbers are cast to `float8` in SQL: a `numeric` comes back as the nearest double. Rows are read
//! in the order the database returns them where that order is part of the answer (where each player is
//! now, which sets the order waiting players are read in).

use std::collections::{HashMap, HashSet};

use chrono::{Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use chrono_tz::US::Eastern;
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use tokio_postgres::Client;

use crate::coefficients::{bundled_doc, Coefficients};
use crate::model::{Availability, BoxLine, Prior, Status, Word, LINE_KEYS};
use crate::notes::Note;
use crate::opponent::Night;
use crate::replay::saved::Saved;
use crate::snapshot::{Inputs, SOURCE};

/// The preseason projection, in order of preference.
const PRIOR_SOURCES: [&str; 2] = ["cv", "espn"];
/// A verdict older than this says nothing about today.
const VERDICT_FRESH_DAYS: i64 = 2;
/// How far back a team's last game is looked for in the feed: past the All-Star break.
pub(crate) const LAST_GAME_WITHIN_DAYS: i64 = 10;
/// The verdicts on a game that explain why he missed it, or nearly did.
const LISTED: [&str; 3] = ["out", "doubtful", "questionable"];
/// The box score's reason for a player his coach left off the active list: no injury report says so.
const COACH: &str = "INACTIVE_COACH";
/// ESPN fantasy's own status keeps a player OUT after his team's game until ESPN looks at him again.
const FLOOR: &str = "espn_fantasy";
/// A profile the latest player-profiles run touched: within this of the newest update.
const PROFILE_RUN_SLACK_HOURS: i64 = 6;
/// When a game with no start time on the schedule is taken to have tipped, ET.
const DEFAULT_TIP: (u32, u32) = (19, 0);
/// The games the projection counts: the regular season, as the data platform's `games_ahead` reads it.
const REGULAR_SEASON_PREFIX: &str = "002";
/// The NBA Cup final: fantasy counts it (the backend prices it), the projection's timeline does not.
const CUP_FINAL_PREFIX: &str = "006";
const SCOPE_PRESEASON: &str = "preseason";
const SCOPE_SEASON: &str = "season";
const SCOPE_ANALYST: &str = "analyst";
/// A regular, for the status table's two roles: `ROLE_GAMES` or more games in the `ROLE_DAYS` days
/// before, at `ROLE_MINUTES` or more a game.
const ROLE_DAYS: i64 = 60;
const ROLE_GAMES: usize = 3;
const ROLE_MINUTES: f64 = 15.0;
pub(crate) const REGULAR: &str = "regular";
pub(crate) const OTHER: &str = "other";
/// The hand-set chance of each status a player is read with where nothing fitted one (`status_fit`): cv-core's
/// `NEXT_GAME_CHANCE` less out.
pub(crate) const FIXED: [(&str, f64); 4] =
    [("doubtful", 0.05), ("questionable", 0.15), ("day_to_day", 0.5), ("probable", 0.9)];

/// A read that failed, or a row that can't be read.
pub type LoadError = String;

/// What Postgres itself said is the error's source: on its own the error only reads "db error".
pub(crate) fn db(e: tokio_postgres::Error) -> LoadError {
    match std::error::Error::source(&e) {
        Some(said) => format!("database: {e}: {said}"),
        None => format!("database: {e}"),
    }
}

/// The stat columns, none as 0.
fn stat_columns() -> String {
    LINE_KEYS.iter().map(|k| format!("COALESCE({k}, 0)::float8")).collect::<Vec<_>>().join(", ")
}

/// `2026-27` -> 2026.
pub(crate) fn season_start(season: &str) -> Result<i32, LoadError> {
    let start = season.get(..4).and_then(|y| y.parse().ok());
    start.filter(|start| season_label(*start) == season).ok_or_else(|| format!("not a season: {season}"))
}

/// 2025 -> `2025-26`.
pub(crate) fn season_label(start: i32) -> String {
    format!("{start}-{:02}", (start + 1) % 100)
}

/// A stored UTC timestamp as Eastern wall-clock time.
pub fn eastern(utc: NaiveDateTime) -> NaiveDateTime {
    Eastern.from_utc_datetime(&utc).naive_local()
}

/// The newest snapshot the data platform stored under `cv_live`: what the shadow builds beside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub season: String,
    pub as_of: NaiveDate,
    /// The pipeline run that wrote it; a rebuild (a note saved, the analyst's run) writes a new one.
    pub run_id: Option<String>,
    pub players: i64,
}

/// The newest `cv_live` snapshot, if there is one. A snapshot is stored in one transaction under
/// one run, so every row of it carries the same run id.
pub async fn newest_stored(client: &Client) -> Result<Option<Stored>, LoadError> {
    let rows = client
        .query(
            "SELECT season, as_of_date, pipeline_run_id::text, count(*) FROM nba.player_projections \
             WHERE source = $1 AND as_of_date = \
             (SELECT max(as_of_date) FROM nba.player_projections WHERE source = $1) \
             GROUP BY 1, 2, 3 ORDER BY 4 DESC",
            &[&SOURCE],
        )
        .await
        .map_err(db)?;
    Ok(rows.first().map(|r| Stored { season: r.get(0), as_of: r.get(1), run_id: r.get(2), players: r.get(3) }))
}

/// The stored snapshot's rows, as JSON shaped like the engine's own `Row` (less the run id), by
/// player. Only the rows of `stored.run_id`: a snapshot replaced since reads as fewer rows.
pub async fn stored_rows(client: &Client, stored: &Stored) -> Result<IndexMap<i64, Value>, LoadError> {
    let rows = client
        .query(
            &format!(
                "SELECT player_id::int8, season, source, as_of_date, projected_gp::int8, raw, \
                 min::float8, {} FROM nba.player_projections \
                 WHERE season = $1 AND source = $2 AND as_of_date = $3 \
                 AND pipeline_run_id::text IS NOT DISTINCT FROM $4",
                LINE_KEYS.iter().map(|k| format!("{k}::float8")).collect::<Vec<_>>().join(", ")
            ),
            &[&stored.season, &SOURCE, &stored.as_of, &stored.run_id],
        )
        .await
        .map_err(db)?;
    let mut out = IndexMap::new();
    for r in rows {
        let player: i64 = r.get(0);
        let mut row = Map::new();
        row.insert("player".into(), json!(player));
        row.insert("season".into(), json!(r.get::<_, String>(1)));
        row.insert("source".into(), json!(r.get::<_, String>(2)));
        row.insert("as_of_date".into(), json!(r.get::<_, NaiveDate>(3).to_string()));
        row.insert("projected_gp".into(), json!(r.get::<_, Option<i64>>(4)));
        row.insert("raw".into(), r.get::<_, Option<Value>>(5).unwrap_or(Value::Null));
        row.insert("min".into(), json!(r.get::<_, Option<f64>>(6)));
        for (i, k) in LINE_KEYS.iter().enumerate() {
            row.insert((*k).into(), json!(r.get::<_, Option<f64>>(7 + i)));
        }
        out.insert(player, Value::Object(row));
    }
    Ok(out)
}

pub use crate::contract::Game;

/// The season's games fantasy counts, played or not, the regular season's apart from the rest (the Cup
/// final): the projection reads the first as `games_ahead` does, a night is priced on both.
pub async fn season_games(client: &Client, season: &str) -> Result<(Vec<Game>, Vec<Game>), LoadError> {
    let rows = client
        .query(
            "SELECT game_date, home_team_id, away_team_id, game_id FROM nba.games \
             WHERE season = $1 AND (game_id ILIKE $2 OR game_id ILIKE $3)",
            &[&season, &format!("{REGULAR_SEASON_PREFIX}%"), &format!("{CUP_FINAL_PREFIX}%")],
        )
        .await
        .map_err(db)?;
    let (mut regular, mut other) = (Vec::new(), Vec::new());
    for r in &rows {
        let (home, away): (Option<String>, Option<String>) = (r.get(1), r.get(2));
        let game = (r.get(0), home.unwrap_or_default(), away.unwrap_or_default());
        let id: String = r.get(3);
        if id.starts_with(REGULAR_SEASON_PREFIX) {
            regular.push(game);
        } else {
            other.push(game);
        }
    }
    Ok((regular, other))
}

/// All of them in one list: what a night is priced on.
pub async fn every_game(client: &Client, season: &str) -> Result<Vec<Game>, LoadError> {
    let (mut games, cup_final) = season_games(client, season).await?;
    games.extend(cup_final);
    Ok(games)
}

/// Each team's game days from the morning on, sorted.
fn ahead_of(games: &[Game], as_of: NaiveDate) -> HashMap<String, Vec<NaiveDate>> {
    let mut out: HashMap<String, Vec<NaiveDate>> = HashMap::new();
    for (day, home, away) in games.iter().filter(|(day, _, _)| *day >= as_of) {
        for team in [home, away] {
            if !team.is_empty() {
                out.entry(team.clone()).or_default().push(*day);
            }
        }
    }
    for days in out.values_mut() {
        days.sort();
    }
    out
}

/// This season's regular-season lines before `before`.
pub(crate) async fn box_lines(client: &Client, season: &str, before: NaiveDate) -> Result<Vec<BoxLine>, LoadError> {
    let rows = client
        .query(
            &format!(
                "SELECT player_id::int8, team_id, game_id, game_date, COALESCE(min, 0)::float8, {} \
                 FROM nba.player_game_stats WHERE season = $1 AND season_type = 'regular' AND game_date < $2 \
                 AND game_id IS NOT NULL AND team_id IS NOT NULL",
                stat_columns()
            ),
            &[&season, &before],
        )
        .await
        .map_err(db)?;
    Ok(rows
        .iter()
        .map(|r| {
            let mut stats = [0.0; 12];
            for (k, v) in stats.iter_mut().enumerate() {
                *v = r.get(5 + k);
            }
            BoxLine {
                player_id: r.get(0),
                team: r.get(1),
                game_id: r.get(2),
                game_date: r.get(3),
                minutes: r.get(4),
                stats,
            }
        })
        .collect())
}

/// The newest preseason projection: its source and each player's (with minutes above 0).
pub(crate) async fn preseason_priors(
    client: &Client,
    season: &str,
) -> Result<(Option<String>, HashMap<i64, Prior>), LoadError> {
    for source in PRIOR_SOURCES {
        let latest = client
            .query_opt(
                "SELECT as_of_date FROM nba.player_projections WHERE season = $1 AND source = $2 \
                 ORDER BY as_of_date DESC LIMIT 1",
                &[&season, &source],
            )
            .await
            .map_err(db)?;
        let Some(latest) = latest else { continue };
        let day: NaiveDate = latest.get(0);
        let rows = client
            .query(
                &format!(
                    "SELECT player_id::int8, min::float8, projected_gp::float8, {} FROM nba.player_projections \
                     WHERE season = $1 AND source = $2 AND as_of_date = $3",
                    stat_columns()
                ),
                &[&season, &source, &day],
            )
            .await
            .map_err(db)?;
        let mut priors = HashMap::new();
        for r in &rows {
            let Some(minutes) = r.get::<_, Option<f64>>(1).filter(|m| *m > 0.0) else { continue };
            let mut per_game = [0.0; 12];
            for (k, v) in per_game.iter_mut().enumerate() {
                *v = r.get(3 + k);
            }
            // no games is not zero games: the model then leans neither way
            priors.insert(r.get(0), Prior { minutes, games: r.get(2), per_game });
        }
        if !priors.is_empty() {
            return Ok((Some(source.to_string()), priors));
        }
    }
    Ok((None, HashMap::new()))
}

/// Player -> team, from the profiles the latest player-profiles run touched, in the order read.
async fn current_teams(client: &Client) -> Result<IndexMap<i64, String>, LoadError> {
    let rows =
        client.query("SELECT player_id::int8, team_id, updated_at FROM nba.player_profiles", &[]).await.map_err(db)?;
    let profiles: Vec<(i64, Option<String>, Option<NaiveDateTime>)> =
        rows.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect();
    let Some(latest) = profiles.iter().filter_map(|p| p.2).max() else {
        return Ok(IndexMap::new());
    };
    let since = latest - Duration::hours(PROFILE_RUN_SLACK_HOURS);
    let mut out = IndexMap::new();
    for (pid, team, updated) in profiles {
        if let (Some(team), Some(updated)) = (team, updated) {
            if !team.is_empty() && updated >= since {
                out.insert(pid, team);
            }
        }
    }
    Ok(out)
}

/// Last season's age plus a year, the birthdate's age on Oct 20 where there is none.
pub(crate) async fn player_ages(client: &Client, season: &str) -> Result<HashMap<i64, f64>, LoadError> {
    let start = season_start(season)?;
    let rows = client
        .query(
            "SELECT player_id::int8, age::float8 FROM nba.player_history WHERE season = $1 AND age IS NOT NULL",
            &[&season_label(start - 1)],
        )
        .await
        .map_err(db)?;
    let mut ages: HashMap<i64, f64> = rows.iter().map(|r| (r.get(0), r.get::<_, f64>(1) + 1.0)).collect();
    let opening = NaiveDate::from_ymd_opt(start, 10, 20).ok_or("no opening day")?;
    let rows = client
        .query("SELECT player_id::int8, birthdate FROM nba.player_profiles WHERE birthdate IS NOT NULL", &[])
        .await
        .map_err(db)?;
    for r in &rows {
        let pid: i64 = r.get(0);
        let born: NaiveDate = r.get(1);
        ages.entry(pid).or_insert_with(|| (opening - born).num_days() as f64 / 365.25);
    }
    Ok(ages)
}

/// Player -> his position letters (`nba.players.position`), for those that have one.
pub(crate) async fn player_positions(client: &Client) -> Result<HashMap<i64, String>, LoadError> {
    let rows =
        client.query("SELECT id::int8, position FROM nba.players WHERE position IS NOT NULL", &[]).await.map_err(db)?;
    Ok(rows
        .iter()
        .map(|r| (r.get::<_, i64>(0), r.get::<_, String>(1)))
        .filter(|(_, position)| !position.trim().is_empty())
        .collect())
}

/// One stored note, as the model reads it.
#[derive(Debug)]
struct Adjustment {
    id: i64,
    player_id: i64,
    kind: String,
    created_at: NaiveDateTime,
    review_date: Option<NaiveDate>,
    minutes: Option<f64>,
    usage: Option<f64>,
    games: Option<i64>,
    return_date: Option<NaiveDate>,
    until_date: Option<NaiveDate>,
    depends_on: Option<i64>,
}

impl Adjustment {
    /// A season note as the model reads it. One with no review date can't be read.
    fn note(&self) -> Result<Note, LoadError> {
        Ok(Note {
            id: self.id,
            player_id: self.player_id,
            kind: self.kind.clone(),
            written: eastern(self.created_at),
            review_date: self.review_date.ok_or_else(|| format!("note {} has no review date", self.id))?,
            minutes: self.minutes,
            usage: self.usage,
            games: self.games,
            return_date: self.return_date,
            until_date: self.until_date,
            depends_on: self.depends_on,
        })
    }
}

/// `ProjectionAdjustment.active_for`: every player's live row this season in `scope`, as read.
async fn active_for(client: &Client, season: &str, scope: &str) -> Result<Vec<Adjustment>, LoadError> {
    let rows = client
        .query(
            "SELECT id::int8, player_id::int8, kind, created_at, review_date, minutes::float8, usage::float8, \
             games::int8, return_date, until_date, depends_on_player_id::int8 FROM nba.projection_adjustments \
             WHERE season = $1 AND scope = $2 AND superseded_by IS NULL AND retired_at IS NULL",
            &[&season, &scope],
        )
        .await
        .map_err(db)?;
    Ok(rows
        .iter()
        .map(|r| Adjustment {
            id: r.get(0),
            player_id: r.get(1),
            kind: r.get(2),
            created_at: r.get(3),
            review_date: r.get(4),
            minutes: r.get(5),
            usage: r.get(6),
            games: r.get(7),
            return_date: r.get(8),
            until_date: r.get(9),
            depends_on: r.get(10),
        })
        .collect())
}

/// One row of `nba.player_availability`: what the feed settled on for a player and a game date.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FeedVerdict {
    pub player_id: i64,
    pub day: NaiveDate,
    pub verdict: String,
    /// The box score has spoken.
    pub settled: bool,
    pub decided_by: Option<String>,
    pub reason: Option<String>,
}

/// Every verdict since the earliest last game a team can have had, by player and date.
async fn feed_verdicts(client: &Client, as_of: NaiveDate) -> Result<Vec<FeedVerdict>, LoadError> {
    let rows = client
        .query(
            "SELECT player_id::int8, game_date, verdict, final, decided_by, reason \
             FROM nba.player_availability WHERE game_date >= $1 ORDER BY player_id, game_date",
            &[&(as_of - Duration::days(LAST_GAME_WITHIN_DAYS))],
        )
        .await
        .map_err(db)?;
    Ok(rows
        .iter()
        .map(|r| FeedVerdict {
            player_id: r.get(0),
            day: r.get(1),
            verdict: r.get(2),
            settled: r.get(3),
            decided_by: r.get(4),
            reason: r.get(5),
        })
        .collect())
}

/// Every (game date, player) the NBA's injury reports name from the day on.
async fn filed_for(client: &Client, as_of: NaiveDate) -> Result<Vec<(NaiveDate, i64)>, LoadError> {
    let rows = client
        .query(
            "SELECT DISTINCT game_date, player_id::int8 FROM nba.availability_reports \
             WHERE game_date >= $1 AND source = 'nba_report'",
            &[&as_of],
        )
        .await
        .map_err(db)?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
}

/// The newest word of ESPN's injury list on a player: whether it has him out, and when it expects him back.
#[derive(Clone, Debug, PartialEq)]
pub struct OnList {
    pub player_id: i64,
    /// When it was read, Eastern time.
    pub read: NaiveDateTime,
    pub out: bool,
    pub back: Option<NaiveDate>,
}

/// ESPN's injury list as it was last read. The log starts the list again on every date, and holds an
/// `available` for a player it stopped naming.
async fn espn_list(client: &Client, as_of: NaiveDate) -> Result<Vec<OnList>, LoadError> {
    let rows = client
        .query(
            "SELECT DISTINCT ON (player_id) player_id::int8, observed_at AT TIME ZONE 'UTC', status = 'out', \
             expected_return FROM nba.availability_reports \
             WHERE game_date BETWEEN $1 AND $2 AND source = 'espn_injuries' \
             ORDER BY player_id, observed_at DESC, id DESC",
            &[&(as_of - Duration::days(VERDICT_FRESH_DAYS)), &as_of],
        )
        .await
        .map_err(db)?;
    Ok(rows
        .iter()
        .map(|r| OnList { player_id: r.get(0), read: eastern(r.get(1)), out: r.get(2), back: r.get(3) })
        .collect())
}

/// The day ESPN's list expects each player back who is out on it. The day beside any softer status is left
/// out (the curve does better than that one), and so is what the list said before his last game tipped.
pub fn listed_back(list: &[OnList], last_played: &HashMap<i64, NaiveDateTime>) -> HashMap<i64, NaiveDate> {
    list.iter()
        .filter(|on| on.out && last_played.get(&on.player_id).is_none_or(|tip| on.read > *tip))
        .filter_map(|on| Some((on.player_id, on.back?)))
        .collect()
}

/// The availability feed as a morning reads it (`read_feed`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Feed {
    /// Ruled out of his team's next game, and the day ESPN's list expects him back.
    pub out: HashMap<i64, Option<NaiveDate>>,
    pub statuses: HashMap<i64, Status>,
    pub words: HashMap<i64, Word>,
}

/// What the feed says of each player's games ahead, every verdict read for the game it is about.
///
/// A verdict on his team's last game, or on any the box score has settled, is spent: it says whether
/// he was listed for that game (`LISTED`; not one his coach left out) and nothing of the next. The
/// newest one after it, up to his team's next game and no older than two days, speaks for the next:
/// "out" rules him out of it; any other status sets its chance for his role (`StatusTable::chance`).
/// ESPN fantasy's OUT for a player who was already out of the last game is that game's, still standing,
/// and is not heard. A verdict on a later game sets that game's chance alone: 0 for "out".
///
/// Whoever ruled him out, the day he is expected back is ESPN's (`listed`, `listed_back`), while it is still
/// to come: the NBA's report and the box score, which decide most verdicts, give none. Where no verdict has
/// come for his team's next game yet, ESPN's day rules him out of it when it is a later one: of the 1,782 times
/// it was this season (Nov 4 to Dec 28), he played in 1 of 70.
///
/// Every player on a team the feed followed through its last game, or that has filed for its next
/// (`filed`), also gets a `Word`.
#[allow(clippy::too_many_arguments)]
pub fn read_feed(
    as_of: NaiveDate,
    verdicts: &[FeedVerdict],
    filed: &[(NaiveDate, i64)],
    listed: &HashMap<i64, NaiveDate>,
    lines: &[BoxLine],
    teams: &IndexMap<i64, String>,
    ahead: &HashMap<String, Vec<NaiveDate>>,
    table: &StatusTable,
) -> Feed {
    let on = teams_now(lines, teams);
    let mut last: HashMap<&str, NaiveDate> = HashMap::new();
    let mut minutes: HashMap<i64, Vec<(NaiveDate, f64)>> = HashMap::new();
    for l in lines {
        let day = last.entry(l.team.as_str()).or_insert(l.game_date);
        *day = (*day).max(l.game_date);
        minutes.entry(l.player_id).or_default().push((l.game_date, l.minutes));
    }
    let next: HashMap<&str, NaiveDate> = ahead
        .iter()
        .filter_map(|(team, days)| {
            let after = last.get(team.as_str());
            let day = days.iter().filter(|d| **d >= as_of && after.is_none_or(|last| *d > last)).min()?;
            Some((team.as_str(), *day))
        })
        .collect();
    let mut said: HashMap<i64, Vec<&FeedVerdict>> = HashMap::new();
    let mut followed: HashSet<&str> = HashSet::new();
    for v in verdicts {
        said.entry(v.player_id).or_default().push(v);
        if let Some(team) = on.get(&v.player_id) {
            if last.get(team) == Some(&v.day) {
                followed.insert(team);
            }
        }
    }
    let reported: HashSet<&str> =
        filed.iter().filter_map(|(day, pid)| on.get(pid).copied().filter(|team| next.get(team) == Some(day))).collect();

    let mut feed = Feed::default();
    for (&pid, &team) in &on {
        let Some(&next_day) = next.get(team) else { continue };
        let last_day = last.get(team).copied();
        let mut rows = said.remove(&pid).unwrap_or_default();
        rows.sort_by_key(|v| v.day);
        let (mut was_out, mut now, mut later) = (false, None, Vec::new());
        for v in rows {
            if last_day.is_some_and(|last| v.day < last) {
                continue;
            }
            if last_day == Some(v.day) || (v.settled && v.day < next_day) {
                was_out = LISTED.contains(&v.verdict.as_str()) && v.reason.as_deref() != Some(COACH);
            } else if v.day < as_of - Duration::days(VERDICT_FRESH_DAYS) {
                continue;
            } else if v.day <= next_day {
                now = Some(v);
            } else {
                later.push(v);
            }
        }
        let now = now.filter(|v| !(v.verdict == "out" && v.decided_by.as_deref() == Some(FLOOR) && was_out));
        // the day his verdicts and his role are read on: tomorrow, once his team's game of the day is over
        let day = if last_day == Some(as_of) { as_of + Duration::days(1) } else { as_of };
        let regular = is_regular(minutes.get(&pid).map_or(&[][..], Vec::as_slice), day);
        let back = listed.get(&pid).copied().filter(|back| *back >= day);
        let mut status: Status = Vec::new();
        match now {
            Some(v) if v.verdict == "out" => {
                feed.out.insert(pid, back);
            }
            Some(v) => status.push((v.day, table.chance(&v.verdict, regular))),
            None if back.is_some_and(|back| back > next_day) => {
                feed.out.insert(pid, back);
            }
            None => {}
        }
        status.extend(
            later
                .iter()
                .map(|v| (v.day, if v.verdict == "out" { Some(0.0) } else { table.chance(&v.verdict, regular) })),
        );
        if status.iter().any(|(_, chance)| chance.is_some()) {
            feed.statuses.insert(pid, status);
        }
        let team_filed = reported.contains(team);
        if followed.contains(team) || team_filed {
            let available = now.is_some_and(|v| v.verdict == "available");
            feed.words.insert(pid, Word { was_out, filed: team_filed, available });
        }
    }
    feed
}

/// What the availability feed and the curated preseason notes say of a player's absence beyond the
/// box scores: `out` is who the feed rules out of his team's next game, with the day ESPN's list expects
/// him back while that is still to come (`Feed::out`), and a preseason adjustment adds a return date the
/// feed does not give, or a season of no games.
async fn known_absences(
    client: &Client,
    season: &str,
    as_of: NaiveDate,
    played: &HashSet<i64>,
    out: &HashMap<i64, Option<NaiveDate>>,
) -> Result<HashMap<i64, Availability>, LoadError> {
    let mut known: HashMap<i64, Availability> = out
        .iter()
        .map(|(pid, back)| {
            let listed = back.is_some();
            (*pid, Availability { out_next: true, return_date: *back, listed, ..Default::default() })
        })
        .collect();
    for adj in active_for(client, season, SCOPE_PRESEASON).await? {
        let pid = adj.player_id;
        let gone = adj.games == Some(0) && !played.contains(&pid);
        let back = adj.return_date.filter(|b| *b >= as_of);
        if !gone && back.is_none() {
            continue;
        }
        let have = known.get(&pid).cloned();
        known.insert(
            pid,
            Availability {
                out_next: have.as_ref().is_some_and(|h| h.out_next),
                return_date: have.as_ref().and_then(|h| h.return_date).or(back),
                listed: have.as_ref().is_some_and(|h| h.listed),
                out_for_season: gone,
                out_now: false,
            },
        );
    }
    Ok(known)
}

/// An adopted status table: its id, and role ("regular", "other") -> status -> the chance he plays.
/// `id` `None`: none adopted, the hand-set chances alone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatusTable {
    pub id: Option<i64>,
    pub chances: HashMap<String, HashMap<String, f64>>,
}

impl StatusTable {
    /// The fitted chance for his role, else the hand-set one; `None` for a status with neither.
    fn chance(&self, status: &str, regular: bool) -> Option<f64> {
        self.chances
            .get(if regular { REGULAR } else { OTHER })
            .and_then(|by| by.get(status))
            .copied()
            .or_else(|| FIXED.iter().find(|(s, _)| *s == status).map(|(_, c)| *c))
    }
}

/// The newest adopted status table; the hand-set chances alone when none is adopted (or there is no
/// table yet: the backend's migration has not run).
pub async fn adopted_table(client: &Client) -> Result<StatusTable, LoadError> {
    let exists: bool =
        client.query_one("SELECT to_regclass('nba.status_chances') IS NOT NULL", &[]).await.map_err(db)?.get(0);
    if !exists {
        return Ok(StatusTable::default());
    }
    let Some(row) = client
        .query_opt("SELECT id FROM nba.status_chances WHERE adopted ORDER BY id DESC LIMIT 1", &[])
        .await
        .map_err(db)?
    else {
        return Ok(StatusTable::default());
    };
    let id: i64 = row.get(0);
    let mut chances: HashMap<String, HashMap<String, f64>> = HashMap::new();
    for r in client
        .query(
            "SELECT r.key, s.key, s.value::float8 FROM nba.status_chances t, jsonb_each(t.chances) r, \
             jsonb_each(r.value) s WHERE t.id = $1",
            &[&id],
        )
        .await
        .map_err(db)?
    {
        chances.entry(r.get(0)).or_default().insert(r.get(1), r.get(2));
    }
    Ok(StatusTable { id: Some(id), chances })
}

/// Coefficients, and the document they were read from.
#[derive(Clone, Debug)]
pub struct Weights {
    pub read: Coefficients,
    pub doc: Value,
}

impl Weights {
    /// The file this build carries.
    pub fn bundled() -> Result<Weights, String> {
        Weights::of(bundled_doc()?)
    }

    /// The ones in `doc`, a file.
    pub fn of(doc: Value) -> Result<Weights, String> {
        Ok(Weights { read: Coefficients::from_json(&doc)?, doc })
    }

    /// The ones in force: the newest adopted refit of `own` in `nba.model_versions`, `own` being the
    /// file this build carries, else `own` itself: when none is adopted, or there is no table yet (the
    /// backend's migration has not run). One that is no refit of it (`Coefficients::refitted`) is left
    /// out, and said so in the log: a price on the build's own numbers beats none.
    pub async fn in_force(client: &Client, own: &Weights) -> Result<Weights, LoadError> {
        let exists: bool =
            client.query_one("SELECT to_regclass('nba.model_versions') IS NOT NULL", &[]).await.map_err(db)?.get(0);
        if !exists {
            return Ok(own.clone());
        }
        let Some(row) = client
            .query_opt(
                "SELECT id::int8, weights FROM nba.model_versions \
                 WHERE base = $1 AND adopted_at IS NOT NULL AND dropped_at IS NULL \
                 ORDER BY adopted_at DESC, id DESC LIMIT 1",
                &[&own.read.version],
            )
            .await
            .map_err(db)?
        else {
            return Ok(own.clone());
        };
        let (id, doc): (i64, Value) = (row.get(0), row.get(1));
        Ok(match Coefficients::refitted(&own.doc, &doc, id) {
            Ok(read) => Weights { read, doc },
            Err(why) => {
                tracing::error!(event = "engine_weights_refused", model_version = id, why);
                own.clone()
            }
        })
    }

    /// Version `id` of `nba.model_versions`, in force or not. An error when there is none, or it is no
    /// refit of `own`.
    pub async fn version(client: &Client, own: &Weights, id: i64) -> Result<Weights, LoadError> {
        let row = client.query_opt("SELECT weights FROM nba.model_versions WHERE id = $1", &[&id]).await.map_err(db)?;
        let doc: Value = row.ok_or_else(|| format!("there is no model version {id}"))?.get(0);
        Ok(Weights { read: Coefficients::refitted(&own.doc, &doc, id)?, doc })
    }
}

/// Whether he is a regular on `day`: `ROLE_GAMES` or more games in the `ROLE_DAYS` days before it,
/// at `ROLE_MINUTES` or more a game. `minutes`: his games as (date, minutes).
pub(crate) fn is_regular(minutes: &[(NaiveDate, f64)], day: NaiveDate) -> bool {
    let recent: Vec<f64> =
        minutes.iter().filter(|(d, _)| day - Duration::days(ROLE_DAYS) <= *d && *d < day).map(|(_, m)| *m).collect();
    recent.len() >= ROLE_GAMES && crate::pyfloat::sum(recent.iter().copied()) / recent.len() as f64 >= ROLE_MINUTES
}

/// These players' games since `ROLE_DAYS` before the first of `days`, up to the last, as (date, minutes):
/// what says who was a regular on each (`is_regular`). The games are the ones the projection reads.
pub(crate) async fn minutes_before(
    client: &Client,
    players: &[i64],
    (first, last): (NaiveDate, NaiveDate),
) -> Result<HashMap<i64, Vec<(NaiveDate, f64)>>, LoadError> {
    let rows = client
        .query(
            "SELECT player_id::int8, game_date, COALESCE(min, 0)::float8 FROM nba.player_game_stats \
             WHERE player_id = ANY($1::int8[]) AND game_date >= $2 AND game_date < $3 AND season_type = 'regular' \
             AND game_id IS NOT NULL AND team_id IS NOT NULL ORDER BY player_id, game_date",
            &[&players, &(first - Duration::days(ROLE_DAYS)), &last],
        )
        .await
        .map_err(db)?;
    let mut out: HashMap<i64, Vec<(NaiveDate, f64)>> = HashMap::new();
    for r in &rows {
        out.entry(r.get(0)).or_default().push((r.get(1), r.get(2)));
    }
    Ok(out)
}

/// `last_tips` for a few players, without the season's box scores: what says how a note stands.
pub(crate) async fn last_tips_of(
    client: &Client,
    players: &[i64],
    season: &str,
    before: NaiveDate,
) -> Result<HashMap<i64, NaiveDateTime>, LoadError> {
    let rows = client
        .query(
            "SELECT DISTINCT ON (player_id) player_id::int8, game_date, game_id FROM nba.player_game_stats \
             WHERE player_id = ANY($1::int8[]) AND season = $2 AND season_type = 'regular' AND game_date < $3 \
             AND game_id IS NOT NULL AND team_id IS NOT NULL ORDER BY player_id, game_date DESC",
            &[&players, &season, &before],
        )
        .await
        .map_err(db)?;
    tips(client, rows.iter().map(|r| (r.get(0), (r.get(1), r.get(2)))).collect(), season, before).await
}

/// Each player's most recent game before the morning, as the Eastern time it tipped.
async fn last_tips(
    client: &Client,
    lines: &[BoxLine],
    season: &str,
    before: NaiveDate,
) -> Result<HashMap<i64, NaiveDateTime>, LoadError> {
    let mut latest: HashMap<i64, (NaiveDate, &str)> = HashMap::new();
    for l in lines {
        if latest.get(&l.player_id).is_none_or(|have| l.game_date > have.0) {
            latest.insert(l.player_id, (l.game_date, &l.game_id));
        }
    }
    tips(client, latest, season, before).await
}

/// When each player's `latest` game tipped, Eastern time.
async fn tips(
    client: &Client,
    latest: HashMap<i64, (NaiveDate, &str)>,
    season: &str,
    before: NaiveDate,
) -> Result<HashMap<i64, NaiveDateTime>, LoadError> {
    let mut wanted: Vec<String> = latest.values().map(|(_, g)| g.to_string()).collect();
    wanted.sort();
    wanted.dedup();
    let mut starts: HashMap<String, Option<NaiveTime>> = HashMap::new();
    if !wanted.is_empty() {
        let rows = client
            .query(
                "SELECT game_id, start_time_et FROM nba.games WHERE game_id = ANY($1) AND season = $2 AND game_date < $3",
                &[&wanted, &season, &before],
            )
            .await
            .map_err(db)?;
        starts = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
    }
    let tip = NaiveTime::from_hms_opt(DEFAULT_TIP.0, DEFAULT_TIP.1, 0).unwrap();
    Ok(latest
        .into_iter()
        .map(|(pid, (day, game))| (pid, day.and_time(starts.get(game).copied().flatten().unwrap_or(tip))))
        .collect())
}

/// Everything one morning's build reads, with the
/// analyst's live notes when the analyst is live. Also the schedule from the morning on, the Cup
/// final included, which the state keeps for the nights it prices and their opponents.
pub async fn load_inputs(
    client: &Client,
    season: &str,
    as_of: NaiveDate,
    analyst_live: bool,
) -> Result<(Inputs, Vec<Game>), LoadError> {
    // through the day: a game of the day has lines only once it is over (the live-stats run writes
    // them at the final), and those count as played
    let through = as_of + Duration::days(1);
    let lines = box_lines(client, season, through).await?;
    let finished: HashSet<String> = lines.iter().filter(|l| l.game_date == as_of).map(|l| l.game_id.clone()).collect();
    let (prior_source, priors) = preseason_priors(client, season).await?;
    let last_played = last_tips(client, &lines, season, through).await?;
    let played: HashSet<i64> = lines.iter().map(|l| l.player_id).collect();
    let teams = current_teams(client).await?;
    let table = adopted_table(client).await?;
    let (mut games, cup_final) = season_games(client, season).await?;
    let ahead = ahead_of(&games, as_of);
    let (verdicts, filed) = (feed_verdicts(client, as_of).await?, filed_for(client, as_of).await?);
    let listed = listed_back(&espn_list(client, as_of).await?, &last_played);
    let feed = read_feed(as_of, &verdicts, &filed, &listed, &lines, &teams, &ahead, &table);
    let known = known_absences(client, season, as_of, &played, &feed.out).await?;
    let ages = player_ages(client, season).await?;
    let positions = player_positions(client).await?;
    let mut notes = HashMap::new();
    for adj in active_for(client, season, SCOPE_SEASON).await? {
        notes.insert(adj.player_id, adj.note()?);
    }
    let analyst_notes = if analyst_live {
        let mut out = Vec::new();
        for adj in active_for(client, season, SCOPE_ANALYST).await? {
            out.push(adj.note()?);
        }
        Some(out)
    } else {
        None
    };
    games.extend(cup_final);
    let schedule = games.iter().filter(|(day, _, _)| *day >= as_of).cloned().collect();
    let inputs = Inputs {
        season: season.to_string(),
        as_of,
        lines,
        finished,
        ahead,
        games,
        priors,
        prior_source,
        teams,
        ages,
        positions,
        known,
        notes,
        analyst_notes,
        last_played,
        statuses: feed.statuses,
        status_table: table.id,
        words: feed.words,
    };
    Ok((inputs, schedule))
}

/// What `day` does to each player's line, as it was told on the morning of `as_of`: from the inputs saved
/// with the rows stored that morning (`replay::saved`). Empty when they say nothing of it.
pub async fn nights_told(client: &Client, as_of: NaiveDate, day: NaiveDate) -> Result<HashMap<i64, Night>, LoadError> {
    let row = client
        .query_opt("SELECT inputs FROM nba.morning_inputs WHERE as_of_date = $1 AND inputs ? 'opponent'", &[&as_of])
        .await
        .map_err(db)?;
    let Some(row) = row else { return Ok(HashMap::new()) };
    let saved: Saved = serde_json::from_value(row.get(0)).map_err(|e| format!("{as_of}'s saved inputs: {e}"))?;
    saved.nights(day)
}

/// Each player's team as the model projects him: his current profile's, else his latest line's.
pub(crate) fn teams_now<'a>(lines: &'a [BoxLine], teams: &'a IndexMap<i64, String>) -> HashMap<i64, &'a str> {
    // his latest line by (game_date, game_id), the order the model reads them in, whatever order
    // the rows came in
    let mut latest: HashMap<i64, ((NaiveDate, &str), &str)> = HashMap::new();
    for l in lines {
        let at = (l.game_date, l.game_id.as_str());
        let seen = latest.entry(l.player_id).or_insert((at, l.team.as_str()));
        if at > seen.0 {
            *seen = (at, l.team.as_str());
        }
    }
    let mut on: HashMap<i64, &str> = latest.into_iter().map(|(pid, (_, team))| (pid, team)).collect();
    on.extend(teams.iter().map(|(pid, team)| (*pid, team.as_str())));
    on
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ymd(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn line(pid: i64, day: &str, minutes: f64) -> BoxLine {
        BoxLine {
            player_id: pid,
            team: "AAA".into(),
            game_id: format!("g{day}"),
            game_date: ymd(day),
            minutes,
            stats: [0.0; 12],
        }
    }

    fn table() -> StatusTable {
        let role = |pairs: &[(&str, f64)]| pairs.iter().map(|(s, c)| (s.to_string(), *c)).collect();
        StatusTable {
            id: Some(7),
            chances: HashMap::from([
                ("regular".to_string(), role(&[("questionable", 0.57), ("probable", 0.86)])),
                ("other".to_string(), role(&[("questionable", 0.08)])),
            ]),
        }
    }

    /// A verdict by the league's report, as it stands before the game.
    fn verdict(pid: i64, day: &str, verdict: &str) -> FeedVerdict {
        FeedVerdict {
            player_id: pid,
            day: ymd(day),
            verdict: verdict.to_string(),
            decided_by: Some("nba_report".to_string()),
            ..Default::default()
        }
    }

    /// The same as the box score settled it.
    fn settled(pid: i64, day: &str, said: &str, reason: &str) -> FeedVerdict {
        FeedVerdict {
            settled: true,
            decided_by: Some("nba_boxscore".to_string()),
            reason: Some(reason.to_string()),
            ..verdict(pid, day, said)
        }
    }

    /// AAA last played on Dec 10 and plays on the 12th and 13th; players 1 (30 minutes) and 2 (6) played
    /// its last three games, 3 to 9 are on it by profile alone.
    #[allow(clippy::type_complexity)]
    fn morning(as_of: &str) -> (Vec<BoxLine>, IndexMap<i64, String>, HashMap<String, Vec<NaiveDate>>) {
        let mut lines: Vec<BoxLine> = ["2026-12-05", "2026-12-08", "2026-12-10"]
            .iter()
            .flat_map(|d| [line(1, d, 30.0), line(2, d, 6.0)])
            .collect();
        if as_of > "2026-12-12" {
            lines.extend([line(1, "2026-12-12", 30.0), line(2, "2026-12-12", 6.0)]);
        }
        let teams = (3..10).map(|pid| (pid, "AAA".to_string())).collect();
        let days = ["2026-12-12", "2026-12-13", "2026-12-16"].map(ymd);
        (lines, teams, HashMap::from([("AAA".to_string(), days.to_vec())]))
    }

    fn read(as_of: &str, verdicts: &[FeedVerdict], filed: &[(NaiveDate, i64)], table: &StatusTable) -> Feed {
        let (lines, teams, ahead) = morning(as_of);
        read_feed(ymd(as_of), verdicts, filed, &HashMap::new(), &lines, &teams, &ahead, table)
    }

    #[test]
    fn each_verdict_on_the_next_game_takes_the_chance_for_his_role() {
        let verdicts = [
            verdict(1, "2026-12-12", "questionable"),
            verdict(1, "2026-12-13", "probable"),
            verdict(2, "2026-12-12", "questionable"),
            verdict(3, "2026-12-12", "available"),
            verdict(4, "2026-12-12", "doubtful"),
            verdict(5, "2026-12-12", "probable"),
        ];
        let found = read("2026-12-12", &verdicts, &[], &table()).statuses;
        assert_eq!(found.len(), 4);
        assert_eq!(found[&1], vec![(ymd("2026-12-12"), Some(0.57)), (ymd("2026-12-13"), Some(0.86))]);
        assert_eq!(found[&2], vec![(ymd("2026-12-12"), Some(0.08))]);
        // nothing fitted for doubtful, nor probable for others: the hand-set chances
        assert_eq!(found[&4], vec![(ymd("2026-12-12"), Some(0.05))]);
        assert_eq!(found[&5], vec![(ymd("2026-12-12"), Some(0.9))]);
        // none adopted: the hand-set chances alone
        let fixed = read("2026-12-12", &verdicts, &[], &StatusTable::default()).statuses;
        assert_eq!(fixed[&1], vec![(ymd("2026-12-12"), Some(0.15)), (ymd("2026-12-13"), Some(0.9))]);
        assert!(!fixed.contains_key(&3));
    }

    #[test]
    fn an_out_counts_for_the_game_it_is_about_alone() {
        let verdicts = [
            // out of the last game, by the box score or still by the report: nothing of the next
            settled(3, "2026-12-10", "out", "INACTIVE_INJURY"),
            verdict(4, "2026-12-10", "out"),
            // out of tonight's
            verdict(5, "2026-12-12", "out"),
            // out of tomorrow's: that game's chance and no other's
            verdict(7, "2026-12-13", "out"),
        ];
        let feed = read("2026-12-12", &verdicts, &[], &table());
        assert_eq!(feed.out, HashMap::from([(5, None)]));
        assert_eq!(feed.statuses, HashMap::from([(7, vec![(ymd("2026-12-13"), Some(0.0))])]));
        assert!(feed.words[&3].was_out && feed.words[&4].was_out && !feed.words[&5].was_out);
        // a verdict written the day before, on a day with no game, is tonight's; one three days old no one's
        let old = [verdict(3, "2026-12-11", "out"), verdict(4, "2026-12-09", "out")];
        assert_eq!(read("2026-12-12", &old, &[], &table()).out, HashMap::from([(3, None)]));
    }

    #[test]
    fn espns_day_goes_with_an_out_whoever_said_it_and_rules_out_the_games_nobody_spoke_of() {
        let (lines, teams, ahead) = morning("2026-12-12");
        let verdicts = [
            // the league's report, which gives no day: ESPN's is still to come for one and has passed for the other
            verdict(3, "2026-12-12", "out"),
            verdict(4, "2026-12-12", "out"),
            // named for tonight, whatever ESPN's list still says
            verdict(5, "2026-12-12", "questionable"),
            verdict(6, "2026-12-12", "available"),
            // the last game's, and nothing yet of tonight's
            settled(7, "2026-12-10", "out", "INACTIVE_INJURY"),
            settled(8, "2026-12-10", "out", "INACTIVE_INJURY"),
        ];
        let days = [
            (3, "2027-03-02"),
            (4, "2026-12-11"),
            (5, "2026-12-20"),
            (6, "2026-12-20"),
            (7, "2026-12-13"),
            (8, "2026-12-12"),
        ];
        let listed = days.map(|(pid, day)| (pid, ymd(day))).into();
        let feed = read_feed(ymd("2026-12-12"), &verdicts, &[], &listed, &lines, &teams, &ahead, &table());
        let back = |day: &str| Some(ymd(day));
        // 8 is expected back tonight, which leaves tonight open
        assert_eq!(feed.out, HashMap::from([(3, back("2027-03-02")), (4, None), (7, back("2026-12-13"))]));
        assert_eq!(feed.statuses.keys().collect::<Vec<_>>(), [&5]);
    }

    #[test]
    fn espns_day_counts_for_a_player_it_has_out_and_only_since_he_last_played() {
        let at = |day: &str, hour| ymd(day).and_hms_opt(hour, 0, 0).unwrap();
        let on = |player_id, read, out| OnList { player_id, read, out, back: Some(ymd("2027-01-09")) };
        let list = [
            on(1, at("2026-12-11", 6), true),
            on(2, at("2026-12-10", 15), true), // and then he played
            on(3, at("2026-12-11", 6), false), // day to day, or off the list
            on(4, at("2026-12-11", 6), true),  // no game yet this season
            OnList { back: None, ..on(5, at("2026-12-11", 6), true) },
        ];
        let tips = HashMap::from([(1, at("2026-12-10", 19)), (2, at("2026-12-10", 19)), (3, at("2026-12-10", 19))]);
        let day = ymd("2027-01-09");
        assert_eq!(listed_back(&list, &tips), HashMap::from([(1, day), (4, day)]));
    }

    #[test]
    fn espn_fantasys_out_is_not_heard_from_a_player_already_out_of_the_last_game() {
        let floor = |pid| FeedVerdict { decided_by: Some("espn_fantasy".into()), ..verdict(pid, "2026-12-12", "out") };
        let verdicts = [
            settled(3, "2026-12-10", "out", "INACTIVE_INJURY"),
            floor(3),
            // he played the last game, so ESPN has news of him
            settled(1, "2026-12-10", "available", ""),
            floor(1),
            // his coach left him out of it, and no report
            settled(4, "2026-12-10", "out", "INACTIVE_COACH"),
            floor(4),
        ];
        let feed = read("2026-12-12", &verdicts, &[], &table());
        assert_eq!(feed.out, HashMap::from([(1, None), (4, None)]));
        assert_eq!(feed.words[&3], Word { was_out: true, filed: false, available: false });
        assert!(!feed.words[&4].was_out);
    }

    #[test]
    fn a_team_the_feed_followed_or_that_has_filed_has_a_word_for_everyone() {
        // nothing in the feed: no word for anyone
        assert!(read("2026-12-12", &[], &[], &table()).words.is_empty());
        let verdicts = [
            settled(3, "2026-12-10", "questionable", ""),
            settled(3, "2026-12-11", "available", ""), // a game the season does not count, settled since
            verdict(4, "2026-12-12", "available"),
            settled(5, "2026-12-10", "out", "INACTIVE_GLEAGUE_TWOWAY"),
        ];
        let words = read("2026-12-12", &verdicts, &[], &table()).words;
        assert_eq!(words.len(), 9);
        assert_eq!(words[&1], Word::default());
        assert!(!words[&3].was_out && words[&4].available && words[&5].was_out);
        // a report that names one of its players for tonight is its report; one for tomorrow is not
        let filed = |day: &str| read("2026-12-12", &verdicts, &[(ymd(day), 4)], &table()).words[&1].filed;
        assert!(filed("2026-12-12") && !filed("2026-12-13"));
        assert_eq!(read("2026-12-12", &[], &[(ymd("2026-12-12"), 4)], &table()).words.len(), 9);
    }

    #[test]
    fn once_the_game_of_the_day_is_over_its_verdicts_are_spent() {
        let (mut lines, teams, ahead) = morning("2026-12-12");
        let today = [
            verdict(3, "2026-12-12", "out"),
            verdict(4, "2026-12-12", "out"),
            verdict(4, "2026-12-13", "out"),
            verdict(5, "2026-12-13", "questionable"),
        ];
        let listed = HashMap::new();
        let read =
            |lines: &[BoxLine]| read_feed(ymd("2026-12-12"), &today, &[], &listed, lines, &teams, &ahead, &table());
        let before = read(&lines);
        assert_eq!(before.out, HashMap::from([(3, None), (4, None)]));
        assert_eq!(before.statuses[&4], vec![(ymd("2026-12-13"), Some(0.0))]);
        // player 5 joins the rotation tonight: two games of his before it, so tonight's makes him a regular
        lines.extend([line(5, "2026-12-08", 30.0), line(5, "2026-12-10", 30.0)]);
        assert_eq!(read(&lines).statuses[&5], vec![(ymd("2026-12-13"), Some(0.08))]);
        lines.push(line(5, "2026-12-12", 30.0));
        let after = read(&lines);
        assert_eq!(after.out, HashMap::from([(4, None)]));
        assert_eq!(after.statuses, HashMap::from([(5, vec![(ymd("2026-12-13"), Some(0.57))])]));
        assert!(after.words[&3].was_out && after.words[&4].was_out);
    }

    #[test]
    fn a_player_is_on_his_profiles_team_else_his_latest_lines() {
        let line = |pid: i64, team: &str, day: &str| BoxLine { team: team.to_string(), ..line(pid, day, 30.0) };
        // 1 has a profile on SAS; 2 has none and last played for DAL (traded from SAS);
        // 3 has a profile on OKC though his lines are SAS's; 4 has none and played for OKC.
        let lines = vec![
            line(2, "DAL", "2026-12-05"),
            line(2, "SAS", "2026-12-01"),
            line(1, "SAS", "2026-12-11"),
            line(3, "SAS", "2026-12-04"),
            line(4, "OKC", "2026-12-04"),
        ];
        let teams: IndexMap<i64, String> = [(1, "SAS".to_string()), (3, "OKC".to_string())].into_iter().collect();
        assert_eq!(teams_now(&lines, &teams), HashMap::from([(1, "SAS"), (2, "DAL"), (3, "OKC"), (4, "OKC")]));

        // two lines on one date: the later game's team, whatever the row order
        let mut same_day = vec![line(5, "DAL", "2026-12-11"), line(5, "SAS", "2026-12-11")];
        same_day[0].game_id = "0022600300".to_string();
        same_day[1].game_id = "0022600299".to_string();
        let none = IndexMap::new();
        assert_eq!(teams_now(&same_day, &none), HashMap::from([(5, "DAL")]));
        same_day.reverse();
        assert_eq!(teams_now(&same_day, &none), HashMap::from([(5, "DAL")]));
    }

    #[test]
    fn seasons_and_eastern_time() {
        assert_eq!(season_start("2026-27"), Ok(2026));
        assert_eq!(season_label(2025), "2025-26");
        assert_eq!(season_label(2099), "2099-00");
        let utc = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap().and_hms_opt(3, 30, 0).unwrap();
        assert_eq!(eastern(utc), NaiveDate::from_ymd_opt(2026, 12, 5).unwrap().and_hms_opt(22, 30, 0).unwrap());
        let summer = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap().and_hms_opt(3, 30, 0).unwrap();
        assert_eq!(eastern(summer), NaiveDate::from_ymd_opt(2026, 6, 30).unwrap().and_hms_opt(23, 30, 0).unwrap());
    }

    #[test]
    fn game_days_by_team_sorted() {
        let d = |s: &str| s.parse::<NaiveDate>().unwrap();
        let games = vec![
            (d("2026-12-08"), "SAS".to_string(), "OKC".to_string()),
            (d("2026-12-06"), "OKC".to_string(), "SAS".to_string()),
            (d("2026-12-07"), "".to_string(), "DAL".to_string()),
            (d("2026-12-05"), "DAL".to_string(), "SAS".to_string()),
        ];
        let ahead = ahead_of(&games, d("2026-12-06"));
        assert_eq!(ahead["SAS"], [d("2026-12-06"), d("2026-12-08")]);
        assert_eq!(ahead["DAL"], [d("2026-12-07")]);
        assert!(!ahead.contains_key(""));
    }
}
