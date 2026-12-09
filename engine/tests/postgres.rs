//! The Postgres reads against a database the data platform stored a morning in.
//!
//! Ignored by default: it needs `ENGINE_TEST_DATABASE_URL`, a database seeded and stored by the
//! data platform's `scripts/engine_db_check.py` (never production). Run with
//! `cargo test --release --test postgres -- --ignored`.

use std::time::Duration;

use engine::coefficients::bundled;
use engine::service::{check, Engine, Settings};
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
    let settings = Settings { database_url: url, analyst_live: true, poll: Duration::from_secs(5) };
    let mut seen = None;
    let checked = check(&engine, &client, &settings, &mut seen).await.expect("check");
    assert!(checked, "no stored snapshot was checked");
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
async fn a_game_written_after_the_build_is_served_within_a_poll() {
    let _db = DB.lock().await;
    let url = std::env::var("ENGINE_TEST_DATABASE_URL").expect("ENGINE_TEST_DATABASE_URL");
    let (client, connection) = tokio_postgres::connect(&url, NoTls).await.expect("connect");
    tokio::spawn(connection);
    let engine = Engine::new(bundled().expect("bundled coefficients"));
    let settings = Settings { database_url: url, analyst_live: true, poll: Duration::from_secs(5) };
    let mut seen = None;
    assert!(check(&engine, &client, &settings, &mut seen).await.expect("check"));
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
    let checked = check(&engine, &client, &settings, &mut seen).await;
    client.execute("DELETE FROM nba.games WHERE game_id = $1", &[&id]).await.expect("remove the game");
    assert!(!checked.expect("check"), "the stored snapshot did not change");

    let later = engine.current().expect("a state");
    assert_eq!(later.version, morning.version + 1);
    assert_eq!(later.stored_run, morning.stored_run);
    assert!(later.nights[home].contains(&day) && later.nights[away].contains(&day));
    assert!(!morning.nights[home].contains(&day));
    assert_eq!(later.rows, morning.rows);

    // the game gone again: one more state, back on the morning's nights
    check(&engine, &client, &settings, &mut seen).await.expect("check");
    let after = engine.current().expect("a state");
    assert_eq!(after.version, morning.version + 2);
    assert_eq!(after.nights, morning.nights);
}
