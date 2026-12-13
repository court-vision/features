//! The Postgres reads against a database the data platform stored a morning in.
//!
//! Ignored by default: it needs `ENGINE_TEST_DATABASE_URL`, a database seeded and stored by the
//! data platform's `scripts/engine_db_check.py` (never production). Run with
//! `cargo test --release --test postgres -- --ignored`.

use std::collections::HashMap;
use std::time::Duration;

use chrono::NaiveDate;
use engine::coefficients::bundled;
use engine::contract::Basis;
use engine::load::newest_stored;
use engine::service::{check, refresh_with, Checked, Engine, Refreshed, Settings};
use engine::snapshot::Row;
use tokio_postgres::{Client, NoTls};

/// One test at a time on the database: the second writes a game the first would read.
static DB: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A connection, and settings that price from the stored morning's day (not the clock's).
async fn connect() -> (Client, Settings, NaiveDate) {
    let url = std::env::var("ENGINE_TEST_DATABASE_URL").expect("ENGINE_TEST_DATABASE_URL");
    let (client, connection) = tokio_postgres::connect(&url, NoTls).await.expect("connect");
    tokio::spawn(connection);
    let day = newest_stored(&client).await.expect("read").expect("a stored morning").as_of;
    let settings = Settings { database_url: url, analyst_live: true, retry: Duration::from_secs(5), today: Some(day) };
    (client, settings, day)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn the_engine_builds_what_the_data_platform_stored() {
    let _db = DB.lock().await;
    let (client, settings, _day) = connect().await;
    let engine = Engine::new(bundled().expect("bundled coefficients"));
    let mut seen = None;
    let checked = check(&engine, &client, &settings, &mut seen).await.expect("check");
    assert_eq!(checked, Checked::New { matched: true }, "no stored snapshot was checked, or it differed");
    let morning = engine.current().expect("a state");
    assert_eq!(morning.basis, Basis::Morning);
    assert!(morning.morning.as_ref().is_some_and(|m| m.matched && m.version == morning.version));
    // the seeded day is half played: its finished games are in, and those teams' games ahead start
    // after it while the others' start on it (the nights served keep the day either way)
    assert_eq!(morning.newest_box_score, Some(morning.as_of));
    let starts: Vec<bool> = morning
        .projections
        .values()
        .filter(|p| {
            p.team.as_ref().is_some_and(|t| morning.nights.get(t).is_some_and(|n| n.first() == Some(&morning.as_of)))
        })
        .filter_map(|p| p.games_ahead.first().map(|g| g.day == morning.as_of))
        .collect();
    assert!(starts.contains(&true) && starts.contains(&false), "the day is not half played");
    // nothing written since: a rerun publishes nothing
    let again = refresh_with(&engine, &client, &settings, &mut seen).await.expect("refresh");
    assert_eq!(again, Refreshed::Unchanged);
    assert_eq!(engine.current().expect("a state").version, morning.version);
    let shadow = engine.shadow().expect("a shadow result");
    println!(
        "{}: {} players, {} same, {} differ, {} only python, {} only rust, load {:.0} ms, build {:.0} ms",
        shadow.as_of,
        shadow.players,
        shadow.same,
        shadow.differ,
        shadow.only_python,
        shadow.only_rust,
        shadow.load_ms,
        shadow.build_ms
    );
    for example in &shadow.examples {
        println!("  {example}");
    }
    assert!(shadow.clean(), "the engine's rows differ from the stored ones");
    assert!(shadow.coefficients_differ.is_none());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_game_written_after_the_build_is_served_on_the_next_rerun() {
    let _db = DB.lock().await;
    let (client, settings, _day) = connect().await;
    let engine = Engine::new(bundled().expect("bundled coefficients"));
    let mut seen = None;
    assert!(matches!(check(&engine, &client, &settings, &mut seen).await.expect("check"), Checked::New { .. }));
    let morning = engine.current().expect("a state");

    // a night no team in the schedule plays yet, after the last served one
    let last = morning.nights.values().flatten().max().copied().expect("nights ahead");
    let day = last + chrono::Duration::days(3);
    let (home, away) = ("SAS", "NYK");
    let id = "0022699999";
    client
        .execute(
            "INSERT INTO nba.games (game_id, season, game_date, home_team_id, away_team_id, status, updated_at) \
             VALUES ($1, $2, $3, $4, $5, 'scheduled', now())",
            &[&id, &morning.season, &day, &home, &away],
        )
        .await
        .expect("insert the game");
    let refreshed = refresh_with(&engine, &client, &settings, &mut seen).await;
    client.execute("DELETE FROM nba.games WHERE game_id = $1", &[&id]).await.expect("remove the game");
    match refreshed.expect("refresh") {
        Refreshed::Rerun { teams, .. } => assert_eq!(teams, vec![away.to_string(), home.to_string()]),
        other => panic!("expected a rerun, got {other:?}"),
    }

    let later = engine.current().expect("a state");
    assert_eq!(later.version, morning.version + 1);
    assert_eq!(later.stored_run, morning.stored_run);
    assert!(later.nights[home].contains(&day) && later.nights[away].contains(&day));
    assert!(!morning.nights[home].contains(&day));
    // a rerun rebuilds from the tables: the new game is in the rows too (games ahead, timeline)
    assert_ne!(
        later.rows[&later.rows.values().find(|r| r.raw.team.as_deref() == Some(home)).unwrap().player],
        morning.rows[&later.rows.values().find(|r| r.raw.team.as_deref() == Some(home)).unwrap().player]
    );
    assert_eq!(later.basis, Basis::Rerun);
    assert_eq!(later.morning, morning.morning, "a rerun carries the morning it stands on");

    // the game gone again: one more state, back on the morning's nights
    refresh_with(&engine, &client, &settings, &mut seen).await.expect("refresh");
    let after = engine.current().expect("a state");
    assert_eq!(after.version, morning.version + 2);
    assert_eq!(after.nights, morning.nights);
    // the same tables as the morning's: the morning's rows exactly
    assert_eq!(after.rows, morning.rows);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_position_written_after_the_build_is_served_on_the_next_rerun() {
    let _db = DB.lock().await;
    let (client, settings, _day) = connect().await;
    let engine = Engine::new(bundled().expect("bundled coefficients"));
    let mut seen = None;
    assert!(matches!(check(&engine, &client, &settings, &mut seen).await.expect("check"), Checked::New { .. }));
    let morning = engine.current().expect("a state");

    // player 7 never plays (the seed's note-only player): no row moves, only his position does
    let before: Option<String> =
        client.query_one("SELECT position FROM nba.players WHERE id = 7", &[]).await.expect("read his position").get(0);
    let after = if before.as_deref() == Some("C") { "G" } else { "C" };
    client.execute("UPDATE nba.players SET position = $1 WHERE id = 7", &[&after]).await.expect("move him");
    let refreshed = refresh_with(&engine, &client, &settings, &mut seen).await;
    client.execute("UPDATE nba.players SET position = $1 WHERE id = 7", &[&before]).await.expect("put him back");
    match refreshed.expect("refresh") {
        Refreshed::Rerun { players, teams, .. } => assert_eq!((players, teams), (0, Vec::<String>::new())),
        other => panic!("expected a rerun, got {other:?}"),
    }
    let later = engine.current().expect("a state");
    assert_eq!(later.version, morning.version + 1);
    assert_eq!(later.positions.of.get(&7).map(String::as_str), Some(after));
    assert_eq!(later.rows, morning.rows);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_game_final_after_the_build_counts_as_played_on_the_next_rerun() {
    let _db = DB.lock().await;
    let (client, settings, day) = connect().await;
    let engine = Engine::new(bundled().expect("bundled coefficients"));
    let mut seen = None;
    assert!(matches!(check(&engine, &client, &settings, &mut seen).await.expect("check"), Checked::New { .. }));
    let morning = engine.current().expect("a state");

    // a game of the day not over at the build: its box score comes in (as the live-stats run writes
    // it at the final), one line a side
    let row = client
        .query_one(
            "SELECT g.game_id, g.home_team_id, g.away_team_id FROM nba.games g WHERE g.game_date = $1 \
             AND NOT EXISTS (SELECT 1 FROM nba.player_game_stats s WHERE s.game_id = g.game_id) \
             ORDER BY g.game_id LIMIT 1",
            &[&day],
        )
        .await
        .expect("a game of the day still to play");
    let (game, home, away): (String, String, String) = (row.get(0), row.get(1), row.get(2));
    let on = |team: &str| {
        morning
            .projections
            .values()
            .find(|p| p.team.as_deref() == Some(team) && !p.games_ahead.is_empty())
            .unwrap()
            .player_id
    };
    let (h, a) = (on(&home), on(&away));
    // one statement, so a failure leaves neither line behind
    client
        .execute(
            "INSERT INTO nba.player_game_stats (player_id, team_id, game_id, game_date, season, season_type, \
             fpts, min, pts, reb, ast, stl, blk, tov, fgm, fga, fg3m, fg3a, ftm, fta, created_at, updated_at) \
             SELECT p, t, $5, $6, $7, 'regular', 30, 30, 20, 8, 4, 1, 1, 2, 8, 16, 2, 5, 2, 3, now(), now() \
             FROM (VALUES ($1::int4, $2::text), ($3::int4, $4::text)) AS v(p, t)",
            &[&(h as i32), &home, &(a as i32), &away, &game, &day, &morning.season],
        )
        .await
        .expect("insert the lines");
    let refreshed = refresh_with(&engine, &client, &settings, &mut seen).await;
    client.execute("DELETE FROM nba.player_game_stats WHERE game_id = $1", &[&game]).await.expect("remove them");
    assert!(matches!(refreshed.expect("refresh"), Refreshed::Rerun { .. }));

    let later = engine.current().expect("a state");
    assert_eq!(later.as_of, day);
    for pid in [h, a] {
        assert_eq!(morning.projections[&pid].games_ahead.first().map(|g| g.day), Some(day));
        assert!(later.projections[&pid].games_ahead.iter().all(|g| g.day > day), "the game still counts ahead");
    }
    // the night itself is still served, priced as his next game
    assert_eq!(later.nights[&home].first(), Some(&day));

    // the lines gone again: back on the morning's rows
    refresh_with(&engine, &client, &settings, &mut seen).await.expect("refresh");
    assert_eq!(engine.current().expect("a state").rows, morning.rows);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn the_day_turning_moves_the_state_on() {
    let _db = DB.lock().await;
    let (client, mut settings, day) = connect().await;
    let engine = Engine::new(bundled().expect("bundled coefficients"));
    let mut seen = None;
    assert!(matches!(check(&engine, &client, &settings, &mut seen).await.expect("check"), Checked::New { .. }));
    let morning = engine.current().expect("a state");

    let next = day + chrono::Duration::days(1);
    settings.today = Some(next);
    match refresh_with(&engine, &client, &settings, &mut seen).await.expect("refresh") {
        Refreshed::Rerun { as_of, .. } => assert_eq!(as_of, next),
        other => panic!("expected a rerun, got {other:?}"),
    }
    let later = engine.current().expect("a state");
    assert_eq!((later.as_of, later.basis), (next, Basis::Rerun));
    assert_eq!(later.morning, morning.morning, "a rerun carries the morning it stands on");
    assert!(later.nights.values().flatten().all(|d| *d >= next));
    // and again on the same day: nothing moved
    assert_eq!(refresh_with(&engine, &client, &settings, &mut seen).await.expect("refresh"), Refreshed::Unchanged);

    // a morning stored for a day the clock has passed is built on the clock's day, not compared
    let behind = Engine::new(bundled().expect("bundled coefficients"));
    let mut seen = None;
    assert_eq!(check(&behind, &client, &settings, &mut seen).await.expect("check"), Checked::New { matched: false });
    let state = behind.current().expect("a state");
    assert_eq!(state.as_of, next);
    assert!(state.morning.as_ref().is_some_and(|m| m.as_of == day && !m.matched));
    assert!(behind.shadow().is_none(), "nothing was compared");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_status_table_adopted_after_the_build_is_served_on_the_next_rerun() {
    let _db = DB.lock().await;
    let (client, settings, day) = connect().await;
    let engine = Engine::new(bundled().expect("bundled coefficients"));
    let mut seen = None;
    assert!(matches!(check(&engine, &client, &settings, &mut seen).await.expect("check"), Checked::New { .. }));
    let morning = engine.current().expect("a state");
    assert!(morning.coefficients.contains("+status-"), "the seeded morning read an adopted table");

    // a newer table, adopted: every questionable player's game moves, and the rows say which table
    let id: i64 = client
        .query_one(
            "INSERT INTO nba.status_chances (fitted_on, read, chances, samples, adopted) VALUES \
             ($1, 'morning', '{\"regular\": {\"questionable\": 0.31}, \"other\": {\"questionable\": 0.31}}', '{}', true) \
             RETURNING id",
            &[&day],
        )
        .await
        .expect("adopt a table")
        .get(0);
    let refreshed = refresh_with(&engine, &client, &settings, &mut seen).await;
    client.execute("DELETE FROM nba.status_chances WHERE id = $1", &[&id]).await.expect("remove the table");
    match refreshed.expect("refresh") {
        Refreshed::Rerun { players, .. } => assert!(players > 0),
        other => panic!("expected a rerun, got {other:?}"),
    }
    let later = engine.current().expect("a state");
    assert!(later.coefficients.ends_with(&format!("+status-{id}")));
    assert!(later.rows.values().all(|r| r.raw.version == later.coefficients));
    // the prices moved, not only the version: questionable players' games now play at the
    // adopted table's chance (a run of the morning may average to it by chance)
    let at_table =
        |rows: &HashMap<i64, Row>| rows.values().filter(|r| r.raw.timeline.iter().any(|run| run.3 == 0.31)).count();
    assert!(
        at_table(&later.rows) > at_table(&morning.rows),
        "no more games play at the adopted table's chance: {} vs {}",
        at_table(&later.rows),
        at_table(&morning.rows)
    );

    // unadopted again: back on the morning's table and rows
    refresh_with(&engine, &client, &settings, &mut seen).await.expect("refresh");
    let after = engine.current().expect("a state");
    assert_eq!((after.coefficients.as_str(), &after.rows), (morning.coefficients.as_str(), &morning.rows));
}
