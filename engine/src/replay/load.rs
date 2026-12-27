//! A replay's facts from Postgres: a season's, and its stored mornings. The reads a live morning
//! shares (`load`) are the live ones; what only a replay reads is here.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use indexmap::IndexMap;
use serde_json::Value;
use tokio_postgres::Client;

use crate::coefficients::Coefficients;
use crate::compare::{first_difference, same};
use crate::load::{
    self, box_lines, db, every_game, player_ages, player_positions, preseason_priors, season_games, season_label,
    season_start, LoadError,
};
use crate::model::Prior;
use crate::preseason::{self, CoefficientsDoc, HistoryRow, PreseasonRequest, LINE_KEYS, RATE_KEYS};
use crate::replay::rows_of;
use crate::replay::saved::Saved;
use crate::replay::season::{At, Listed, Season};
use crate::snapshot::{Inputs, Row};

/// The seasons a preseason projection reads.
const HISTORY_SEASONS: i32 = 3;
/// What a row's `prior` says when the projection it leaned on was made again for the replay.
const REMADE: &str = "replay";
/// The day after any season's last, for a read of the whole of it.
const FAR: (i32, u32, u32) = (1, 12, 1);

/// Players' totals as the preseason projection reads them: of the seasons named, or of every one stored.
pub async fn history(client: &Client, seasons: Option<&[String]>) -> Result<Vec<HistoryRow>, LoadError> {
    let totals = RATE_KEYS.iter().chain(&["dd2", "td3"]);
    let columns: Vec<String> = totals.clone().map(|k| format!("COALESCE({k}, 0)::float8")).collect();
    let rows = client
        .query(
            &format!(
                "SELECT player_id::int8, season, gp::int4, COALESCE(min, 0)::float8, age::float8, from_year::int4, {} \
                 FROM nba.player_history WHERE $1::text[] IS NULL OR season = ANY($1) ORDER BY player_id, season",
                columns.join(", ")
            ),
            &[&seasons],
        )
        .await
        .map_err(db)?;
    rows.iter()
        .map(|r| {
            Ok(HistoryRow {
                player_id: r.get(0),
                season: season_start(r.get(1))?,
                gp: u32::try_from(r.get::<_, i32>(2)).unwrap_or(0),
                minutes: r.get(3),
                age: r.get(4),
                from_year: r.get(5),
                totals: totals.clone().enumerate().map(|(i, k)| ((*k).to_string(), r.get(6 + i))).collect(),
            })
        })
        .collect()
}

/// The preseason projection of a season already played, made again from the three before it:
/// history's half alone, ESPN's was never kept.
async fn remade_priors(
    client: &Client,
    season: &str,
    coefficients: &CoefficientsDoc,
) -> Result<HashMap<i64, Prior>, LoadError> {
    let target = season_start(season)?;
    let before: Vec<String> = (1..=HISTORY_SEASONS).map(|back| season_label(target - back)).collect();
    let history = history(client, Some(&before)).await?;
    let roster: Vec<i64> = history.iter().map(|r| r.player_id).collect::<HashSet<_>>().into_iter().collect();
    let request = PreseasonRequest {
        target,
        coefficients: coefficients.clone(),
        history,
        espn: Vec::new(),
        adjustments: Vec::new(),
        roster,
    };
    let answer = preseason::answer(&request).map_err(|refused| format!("{season}'s preseason: {}", refused.0))?;
    Ok(answer
        .players
        .iter()
        .map(|p| {
            let mut per_game = [0.0; LINE_KEYS];
            for (stat, key) in per_game.iter_mut().zip(RATE_KEYS) {
                *stat = p.published.per_game[key];
            }
            (p.player_id, Prior { minutes: p.published.minutes, games: Some(p.published.games), per_game })
        })
        .collect())
}

/// Every line of the season's injury reports for a player we know.
async fn listed(client: &Client, from: NaiveDate, to: NaiveDate) -> Result<Vec<Listed>, LoadError> {
    let rows = client
        .query(
            "SELECT report_day, player_id::int8, game_date, team, status FROM nba.injury_report_lines \
             WHERE report_day BETWEEN $1 AND $2 AND player_id IS NOT NULL",
            &[&from, &to],
        )
        .await
        .map_err(db)?;
    Ok(rows
        .iter()
        .map(|r| Listed {
            report_day: r.get(0),
            player_id: r.get(1),
            game_date: r.get(2),
            team: r.get(3),
            status: r.get(4),
        })
        .collect())
}

/// A season's facts. The preseason projection is the stored one when there is one (this season's),
/// else it is made again on `preseason`, the data platform's fitted file.
pub async fn season(client: &Client, label: &str, preseason: Option<&CoefficientsDoc>) -> Result<Season, LoadError> {
    let start = season_start(label)?;
    let day = |(years, month, day)| NaiveDate::from_ymd_opt(start + years, month, day).ok_or("no such day");
    let (from, to) = (day((0, 9, 1))?, day(FAR)?);
    let lines = box_lines(client, label, to).await?;
    let (games, _cup_final) = season_games(client, label).await?;
    let (mut source, mut priors) = preseason_priors(client, label).await?;
    if priors.is_empty() {
        let coefficients = preseason.ok_or_else(|| {
            format!("{label} has no stored preseason projection, and no coefficients were given to make it again on")
        })?;
        priors = remade_priors(client, label, coefficients).await?;
        source = Some(REMADE.to_string());
    }
    let ages = player_ages(client, label).await?;
    let positions = player_positions(client).await?;
    let listed = listed(client, from, to).await?;
    Ok(Season::new(label.to_string(), lines, games, priors, source, ages, positions, listed))
}

/// What one morning read, and whether its rows read the analyst's notes: the inputs saved with it, or
/// what a replay knows of it when none were (`Season::morning`).
pub async fn morning_read(client: &Client, label: &str, as_of: NaiveDate) -> Result<(Inputs, bool), LoadError> {
    let saved = client
        .query_opt(
            "SELECT inputs, notes = 'analyst' FROM nba.morning_inputs WHERE season = $1 AND as_of_date = $2",
            &[&label, &as_of],
        )
        .await
        .map_err(db)?;
    let Some(row) = saved else {
        let season = season(client, label, None).await?;
        let mut inputs = season.morning(as_of, At::Morning, &load::adopted_table(client).await?);
        inputs.games = every_game(client, label).await?;
        return Ok((inputs, false));
    };
    let saved: Saved = serde_json::from_value(row.get(0)).map_err(|e| format!("{as_of}'s saved inputs: {e}"))?;
    let mut inputs = saved.inputs().map_err(|e| format!("{as_of}: {e}"))?;
    if inputs.games.is_empty() {
        // saved before the schedule was a part of it
        inputs.games = every_game(client, label).await?;
    }
    Ok((inputs, row.get(1)))
}

/// A morning as it was stored: what it was built from, and the rows that were.
#[derive(Clone, Debug)]
pub struct SavedMorning {
    pub as_of: NaiveDate,
    /// Whether the stored rows read the analyst's notes.
    pub analyst: bool,
    pub inputs: Inputs,
    pub stored: IndexMap<i64, Value>,
}

impl SavedMorning {
    pub fn rows(&self, coeffs: &Coefficients) -> Vec<Row> {
        rows_of(&self.inputs, coeffs, self.analyst)
    }

    /// The morning built again on `coeffs`, against the rows that were stored.
    pub fn check(&self, coeffs: &Coefficients) -> Rebuilt {
        let rows = self.rows(coeffs);
        let mut out = Rebuilt { stored: self.stored.len(), ..Rebuilt::default() };
        for row in &rows {
            let ours = serde_json::to_value(row).expect("a row serializes");
            match self.stored.get(&row.player) {
                Some(theirs) if same(theirs, &ours) => out.same += 1,
                Some(theirs) => out.differ(row.player, first_difference("row", theirs, &ours)),
                None => out.differ(row.player, Some("was not stored".into())),
            }
        }
        out.missing = self.stored.keys().filter(|pid| !rows.iter().any(|row| row.player == **pid)).count();
        out
    }
}

/// How a morning built again compares with the one stored.
#[derive(Clone, Debug, Default)]
pub struct Rebuilt {
    pub stored: usize,
    /// Rows alike in every field.
    pub same: usize,
    pub differ: usize,
    /// Stored, and not built again.
    pub missing: usize,
    /// The first row that differs, and where.
    pub example: Option<String>,
}

impl Rebuilt {
    pub fn whole(&self) -> bool {
        self.differ == 0 && self.missing == 0 && self.same == self.stored
    }

    fn differ(&mut self, player: i64, why: Option<String>) {
        self.differ += 1;
        self.example.get_or_insert_with(|| format!("{player}: {}", why.unwrap_or_else(|| "the rows differ".into())));
    }
}

/// The season's saved mornings, or those of `days`, oldest first, each with the rows its run stored.
pub async fn saved_mornings(
    client: &Client,
    season: &str,
    days: Option<&[NaiveDate]>,
) -> Result<Vec<SavedMorning>, LoadError> {
    let rows = client
        .query(
            "SELECT as_of_date, notes = 'analyst', inputs, pipeline_run_id::text FROM nba.morning_inputs \
             WHERE season = $1 AND ($2::date[] IS NULL OR as_of_date = ANY($2)) ORDER BY as_of_date",
            &[&season, &days],
        )
        .await
        .map_err(db)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let as_of: NaiveDate = r.get(0);
        let saved: Saved = serde_json::from_value(r.get(2)).map_err(|e| format!("{as_of}'s saved inputs: {e}"))?;
        let stored = load::Stored { season: season.to_string(), as_of, run_id: r.get(3), players: 0 };
        out.push(SavedMorning {
            as_of,
            analyst: r.get(1),
            inputs: saved.inputs().map_err(|e| format!("{as_of}: {e}"))?,
            stored: load::stored_rows(client, &stored).await?,
        });
    }
    Ok(out)
}
