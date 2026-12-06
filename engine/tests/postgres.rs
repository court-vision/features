//! The Postgres reads against a database the data platform stored a morning in.
//!
//! Ignored by default: it needs `ENGINE_TEST_DATABASE_URL`, a database seeded and stored by the
//! data platform's `scripts/engine_db_check.py` (never production). Run with
//! `cargo test --release --test postgres -- --ignored`.

use std::time::Duration;

use engine::coefficients::bundled;
use engine::service::{check, Engine, Settings};
use tokio_postgres::NoTls;

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn the_engine_builds_what_the_data_platform_stored() {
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
