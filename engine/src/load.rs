//! The morning's reads from Postgres: a port of the data platform's
//! `services/live_projection_inputs.py` (`load_inputs`; the analyst's notes its Python copy of the
//! model reads with `with_analyst_notes`, `fits/live_projection_rows.py` there since step 6c), the
//! adopted status table (`services/status_table.py`), and the stored snapshot the
//! shadow compares with.
//!
//! Every query is the one the Python issues, with numbers cast to `float8` in SQL: a `numeric`
//! comes back as the nearest double either way, as Python's `float(Decimal)` makes it. Rows are read
//! in the order the database returns them where the Python keeps that order (where each player is
//! now, which sets the order waiting players are read in).

use std::collections::{HashMap, HashSet};

use chrono::{Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use chrono_tz::US::Eastern;
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use tokio_postgres::Client;

use crate::model::{Availability, BoxLine, Prior, Status, LINE_KEYS};
use crate::notes::Note;
use crate::snapshot::{Inputs, SOURCE};

/// The preseason projection, in order of preference.
const PRIOR_SOURCES: [&str; 2] = ["cv", "espn"];
/// A verdict older than this says nothing about today.
const VERDICT_FRESH_DAYS: i64 = 2;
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
/// before, at `ROLE_MINUTES` or more a game (`services/status_table.py`).
const ROLE_DAYS: i64 = 60;
const ROLE_GAMES: usize = 3;
const ROLE_MINUTES: f64 = 15.0;
const REGULAR: &str = "regular";
const OTHER: &str = "other";
/// The hand-set chance of each status a player is read with where nothing fitted one: cv-core's
/// `NEXT_GAME_CHANCE` less out (`services/status_table.py` `FIXED`).
const FIXED: [(&str, f64); 4] = [("doubtful", 0.05), ("questionable", 0.15), ("day_to_day", 0.5), ("probable", 0.9)];

/// A read that failed, or a row the Python could not have read either.
pub type LoadError = String;

pub(crate) fn db(e: tokio_postgres::Error) -> LoadError {
    format!("database: {e}")
}

/// The stat columns, cast as the Python reads them (`float(v or 0)`).
fn stat_columns() -> String {
    LINE_KEYS.iter().map(|k| format!("COALESCE({k}, 0)::float8")).collect::<Vec<_>>().join(", ")
}

/// `2026-27` -> 2026.
pub(crate) fn season_start(season: &str) -> Result<i32, LoadError> {
    season.get(..4).and_then(|y| y.parse().ok()).ok_or_else(|| format!("not a season: {season}"))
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

/// The season's games fantasy counts from `from` on, the regular season's apart from the rest (the
/// Cup final): the projection reads the first as `games_ahead` does, a night is priced on both.
pub async fn games_from(client: &Client, season: &str, from: NaiveDate) -> Result<(Vec<Game>, Vec<Game>), LoadError> {
    let rows = client
        .query(
            "SELECT game_date, home_team_id, away_team_id, game_id FROM nba.games \
             WHERE season = $1 AND game_date >= $2 AND (game_id ILIKE $3 OR game_id ILIKE $4)",
            &[&season, &from, &format!("{REGULAR_SEASON_PREFIX}%"), &format!("{CUP_FINAL_PREFIX}%")],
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

/// Every game fantasy counts from `from` on, the Cup final with the rest: the nights a state serves.
pub async fn schedule_from(client: &Client, season: &str, from: NaiveDate) -> Result<Vec<Game>, LoadError> {
    let (mut games, cup_final) = games_from(client, season, from).await?;
    games.extend(cup_final);
    Ok(games)
}

/// Each team's game days from the morning on, sorted.
fn ahead_of(games: &[Game]) -> HashMap<String, Vec<NaiveDate>> {
    let mut out: HashMap<String, Vec<NaiveDate>> = HashMap::new();
    for (day, home, away) in games {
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
    /// `note_of`: a season note as the model reads it. The Python cannot read one with no review
    /// date either.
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

/// The players whose newest verdict of the two days through `day` is "out", with its expected
/// return date when that is not before `day`.
async fn out_verdicts(client: &Client, day: NaiveDate) -> Result<HashMap<i64, Option<NaiveDate>>, LoadError> {
    let rows = client
        .query(
            "SELECT a.player_id::int8, a.expected_return FROM nba.player_availability a \
             JOIN (SELECT player_id, max(game_date) AS day FROM nba.player_availability \
                   WHERE game_date <= $1 AND game_date >= $2 GROUP BY player_id) n \
             ON a.player_id = n.player_id AND a.game_date = n.day WHERE a.verdict = 'out'",
            &[&day, &(day - Duration::days(VERDICT_FRESH_DAYS))],
        )
        .await
        .map_err(db)?;
    Ok(rows.iter().map(|r| (r.get::<_, i64>(0), r.get::<_, Option<NaiveDate>>(1).filter(|b| *b >= day))).collect())
}

/// What the availability feed and the curated preseason notes say beyond the box scores: the
/// newest verdict of the last two days per player ("out" rules him out of his team's next game,
/// with its return date while that is still to come), and a preseason adjustment's return date
/// or season of no games. A player in `turned` is one whose team's game of the day is over: his
/// verdicts are read as the next day will read them, so a verdict the NBA's report already wrote
/// for tomorrow's game counts.
async fn known_absences(
    client: &Client,
    season: &str,
    as_of: NaiveDate,
    played: &HashSet<i64>,
    turned: &HashSet<i64>,
) -> Result<HashMap<i64, Availability>, LoadError> {
    let today = out_verdicts(client, as_of).await?;
    let tomorrow =
        if turned.is_empty() { HashMap::new() } else { out_verdicts(client, as_of + Duration::days(1)).await? };
    let mut out = HashMap::new();
    for (pid, back) in today.into_iter().filter(|(pid, _)| !turned.contains(pid)) {
        out.insert(pid, Availability { out_next: true, return_date: back, ..Default::default() });
    }
    for (pid, back) in tomorrow.into_iter().filter(|(pid, _)| turned.contains(pid)) {
        out.insert(pid, Availability { out_next: true, return_date: back, ..Default::default() });
    }
    for adj in active_for(client, season, SCOPE_PRESEASON).await? {
        let pid = adj.player_id;
        let gone = adj.games == Some(0) && !played.contains(&pid);
        let back = adj.return_date.filter(|b| *b >= as_of);
        if !gone && back.is_none() {
            continue;
        }
        let have = out.get(&pid).cloned();
        out.insert(
            pid,
            Availability {
                out_next: have.as_ref().is_some_and(|h| h.out_next),
                return_date: have.as_ref().and_then(|h| h.return_date).or(back),
                out_for_season: gone,
                out_now: false,
            },
        );
    }
    Ok(out)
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
/// table yet: the backend's migration has not run). Python: `adopted_table`.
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

/// Every verdict that can still speak for a game, as the backend's caps read them: not older than
/// two days, and either not settled by a box score yet or on a game from today on. (player, date,
/// verdict), by player and date.
async fn standing_verdicts(client: &Client, as_of: NaiveDate) -> Result<Vec<(i64, NaiveDate, String)>, LoadError> {
    let rows = client
        .query(
            "SELECT player_id::int8, game_date, verdict FROM nba.player_availability \
             WHERE game_date >= $1 AND (final = false OR game_date >= $2) ORDER BY player_id, game_date",
            &[&(as_of - Duration::days(VERDICT_FRESH_DAYS)), &as_of],
        )
        .await
        .map_err(db)?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect())
}

/// Whether he is a regular on `day`: `ROLE_GAMES` or more games in the `ROLE_DAYS` days before it,
/// at `ROLE_MINUTES` or more a game. `minutes`: his games as (date, minutes).
fn is_regular(minutes: &[(NaiveDate, f64)], day: NaiveDate) -> bool {
    let recent: Vec<f64> =
        minutes.iter().filter(|(d, _)| day - Duration::days(ROLE_DAYS) <= *d && *d < day).map(|(_, m)| *m).collect();
    recent.len() >= ROLE_GAMES && crate::pyfloat::sum(recent.iter().copied()) / recent.len() as f64 >= ROLE_MINUTES
}

/// Each player's standing verdicts, oldest first, with the chance behind each status for his role
/// (fitted, else hand-set; `None` for out and available). Only players with a chance among them. A
/// player in `turned` keeps only the verdicts for a later day, and his role counts the day's game.
/// Python: `standing_statuses`.
pub fn standing_statuses(
    as_of: NaiveDate,
    verdicts: &[(i64, NaiveDate, String)],
    lines: &[BoxLine],
    turned: &HashSet<i64>,
    table: &StatusTable,
) -> HashMap<i64, Status> {
    let mut found: HashMap<i64, Vec<(NaiveDate, &str)>> = HashMap::new();
    for (pid, day, verdict) in verdicts {
        if turned.contains(pid) && *day <= as_of {
            continue;
        }
        found.entry(*pid).or_default().push((*day, verdict.as_str()));
    }
    let mut minutes: HashMap<i64, Vec<(NaiveDate, f64)>> = HashMap::new();
    for l in lines {
        minutes.entry(l.player_id).or_default().push((l.game_date, l.minutes));
    }
    found
        .into_iter()
        .filter_map(|(pid, mut said)| {
            said.sort();
            let day = if turned.contains(&pid) { as_of + Duration::days(1) } else { as_of };
            let regular = is_regular(minutes.get(&pid).map_or(&[][..], Vec::as_slice), day);
            let status: Status = said.into_iter().map(|(d, verdict)| (d, table.chance(verdict, regular))).collect();
            status.iter().any(|(_, chance)| chance.is_some()).then_some((pid, status))
        })
        .collect()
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

/// Everything one morning's build reads, as the data platform's `load_inputs` reads it, with the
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
    // the players whose team's game of the day is over read their verdicts as tomorrow will
    let done: HashSet<&str> = lines.iter().filter(|l| l.game_date == as_of).map(|l| l.team.as_str()).collect();
    let turned = turned_players(&lines, &teams, &done);
    let known = known_absences(client, season, as_of, &played, &turned).await?;
    let table = adopted_table(client).await?;
    let statuses = standing_statuses(as_of, &standing_verdicts(client, as_of).await?, &lines, &turned, &table);
    let (games, cup_final) = games_from(client, season, as_of).await?;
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
    let inputs = Inputs {
        season: season.to_string(),
        as_of,
        lines,
        finished,
        ahead: ahead_of(&games),
        priors,
        prior_source,
        teams,
        ages,
        positions,
        known,
        notes,
        analyst_notes,
        last_played,
        statuses,
        status_table: table.id,
    };
    let mut schedule = games;
    schedule.extend(cup_final);
    Ok((inputs, schedule))
}

/// The players whose team's game of the day is over: by his current profile's team, else his
/// latest line's (the team the model projects him under). Python: `turned_players`.
fn turned_players(lines: &[BoxLine], teams: &IndexMap<i64, String>, done: &HashSet<&str>) -> HashSet<i64> {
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
    teams
        .keys()
        .chain(latest.keys())
        .copied()
        .filter(|pid| {
            let team = teams.get(pid).map(String::as_str).or_else(|| latest.get(pid).map(|(_, team)| *team));
            team.is_some_and(|team| done.contains(team))
        })
        .collect()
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

    #[test]
    fn each_standing_verdict_takes_the_chance_for_his_role() {
        let as_of = ymd("2026-12-12");
        let lines: Vec<BoxLine> = ["2026-12-01", "2026-12-05", "2026-12-09"]
            .iter()
            .flat_map(|d| [line(1, d, 30.0), line(2, d, 6.0)])
            .collect();
        let verdicts = vec![
            (1, as_of, "questionable".to_string()),
            (1, ymd("2026-12-13"), "probable".to_string()),
            (2, as_of, "questionable".to_string()),
            (3, as_of, "out".to_string()),
            (4, ymd("2026-12-11"), "doubtful".to_string()),
            (5, as_of, "probable".to_string()),
        ];
        let found = standing_statuses(as_of, &verdicts, &lines, &HashSet::new(), &table());
        assert_eq!(found.len(), 4);
        assert_eq!(found[&1], vec![(as_of, Some(0.57)), (ymd("2026-12-13"), Some(0.86))]);
        assert_eq!(found[&2], vec![(as_of, Some(0.08))]);
        // nothing fitted for doubtful, nor probable for others: the hand-set chances
        assert_eq!(found[&4], vec![(ymd("2026-12-11"), Some(0.05))]);
        assert_eq!(found[&5], vec![(as_of, Some(0.9))]);
        // none adopted: the hand-set chances alone
        let fixed = standing_statuses(as_of, &verdicts, &lines, &HashSet::new(), &StatusTable::default());
        assert_eq!(fixed[&1], vec![(as_of, Some(0.15)), (ymd("2026-12-13"), Some(0.9))]);
        assert!(!fixed.contains_key(&3));
    }

    #[test]
    fn a_player_whose_game_of_the_day_is_over_keeps_later_verdicts_and_counts_it() {
        let as_of = ymd("2026-12-12");
        let lines = vec![line(1, "2026-12-05", 30.0), line(1, "2026-12-09", 30.0), line(1, "2026-12-12", 30.0)];
        let verdicts = vec![(1, as_of, "questionable".to_string()), (1, ymd("2026-12-13"), "questionable".to_string())];
        let turned = HashSet::from([1]);
        let found = standing_statuses(as_of, &verdicts, &lines, &turned, &table());
        assert_eq!(found[&1], vec![(ymd("2026-12-13"), Some(0.57))]);
        let found = standing_statuses(as_of, &verdicts, &lines, &HashSet::new(), &table());
        assert_eq!(found[&1], vec![(as_of, Some(0.08)), (ymd("2026-12-13"), Some(0.08))]);
    }

    #[test]
    fn a_player_without_a_profile_turns_with_his_latest_lines_team() {
        let d = |s: &str| s.parse::<NaiveDate>().unwrap();
        let line = |pid: i64, team: &str, day: &str| BoxLine {
            player_id: pid,
            team: team.to_string(),
            game_id: format!("{team}{day}"),
            game_date: d(day),
            minutes: 30.0,
            stats: Default::default(),
        };
        // 1 has a profile on SAS; 2 has none and last played for DAL (traded from SAS);
        // 3 has a profile on OKC though his lines are SAS's; 4 has none and played for OKC.
        let lines = vec![
            line(2, "SAS", "2026-12-01"),
            line(2, "DAL", "2026-12-05"),
            line(1, "SAS", "2026-12-11"),
            line(3, "SAS", "2026-12-04"),
            line(4, "OKC", "2026-12-04"),
        ];
        let teams: IndexMap<i64, String> = [(1, "SAS".to_string()), (3, "OKC".to_string())].into_iter().collect();
        let done: HashSet<&str> = ["SAS", "DAL"].into_iter().collect();
        let mut turned: Vec<i64> = turned_players(&lines, &teams, &done).into_iter().collect();
        turned.sort();
        assert_eq!(turned, [1, 2]);

        // two lines on one date: the later game's team, whatever the row order
        let mut same_day = vec![line(5, "DAL", "2026-12-11"), line(5, "SAS", "2026-12-11")];
        same_day[0].game_id = "0022600300".to_string();
        same_day[1].game_id = "0022600299".to_string();
        let none = IndexMap::new();
        let dal: HashSet<&str> = ["DAL"].into_iter().collect();
        assert_eq!(turned_players(&same_day, &none, &dal), HashSet::from([5]));
        same_day.reverse();
        assert_eq!(turned_players(&same_day, &none, &dal), HashSet::from([5]));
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
        ];
        let ahead = ahead_of(&games);
        assert_eq!(ahead["SAS"], [d("2026-12-06"), d("2026-12-08")]);
        assert_eq!(ahead["DAL"], [d("2026-12-07")]);
        assert!(!ahead.contains_key(""));
    }
}
