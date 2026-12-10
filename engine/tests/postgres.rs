//! The Postgres reads against a database the data platform stored a morning in.
//!
//! Ignored by default: it needs `ENGINE_TEST_DATABASE_URL`, a database seeded and stored by the
//! data platform's `scripts/engine_db_check.py` (never production). Run with
//! `cargo test --release --test postgres -- --ignored`.

use std::time::Duration;

use engine::coefficients::bundled;
use engine::contract::Basis;
use engine::service::{check, refresh_with, Checked, Engine, Refreshed, Settings};
use tokio_postgres::NoTls;

/// One test at a time on the database: the second writes a game the first would read.
static DB: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn the_engine_builds_what_the_data_platform_stored() {
    let _db = DB.lock().await;
    let url = std::env::var("ENGINE_TEST_DATABASE_URL").expect("ENGINE_TEST_DATABASE_URL");
    let (client, connection) = tokio_postgres::connect(&url, NoTls).await.expect("connect");
    tokio::spawn(connection);
    let engine = Engine::new(bundled().expect("bundled coefficients"));
    let settings = Settings { database_url: url, analyst_live: true, retry: Duration::from_secs(5) };
    let mut seen = None;
    let checked = check(&engine, &client, &settings, &mut seen).await.expect("check");
    assert_eq!(checked, Checked::New { matched: true }, "no stored snapshot was checked, or it differed");
    let morning = engine.current().expect("a state");
    assert_eq!(morning.basis, Basis::Morning);
    assert!(morning.morning.as_ref().is_some_and(|m| m.matched && m.version == morning.version));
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
    let url = std::env::var("ENGINE_TEST_DATABASE_URL").expect("ENGINE_TEST_DATABASE_URL");
    let (client, connection) = tokio_postgres::connect(&url, NoTls).await.expect("connect");
    tokio::spawn(connection);
    let engine = Engine::new(bundled().expect("bundled coefficients"));
    let settings = Settings { database_url: url, analyst_live: true, retry: Duration::from_secs(5) };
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
    let url = std::env::var("ENGINE_TEST_DATABASE_URL").expect("ENGINE_TEST_DATABASE_URL");
    let (client, connection) = tokio_postgres::connect(&url, NoTls).await.expect("connect");
    tokio::spawn(connection);
    let engine = Engine::new(bundled().expect("bundled coefficients"));
    let settings = Settings { database_url: url, analyst_live: true, retry: Duration::from_secs(5) };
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
        Refreshed::Rerun { players, teams } => assert_eq!((players, teams), (0, Vec::<String>::new())),
        other => panic!("expected a rerun, got {other:?}"),
    }
    let later = engine.current().expect("a state");
    assert_eq!(later.version, morning.version + 1);
    assert_eq!(later.positions.of.get(&7).map(String::as_str), Some(after));
    assert_eq!(later.rows, morning.rows);
}
