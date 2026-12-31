//! The Postgres reads against a database the data platform seeded and stored a morning in, asking an
//! engine for it as its own run does.
//!
//! Ignored by default: it needs `ENGINE_TEST_DATABASE_URL`, a database that `tests/on_the_real_tables.sh` made
//! and seeded (never production). That script runs these too.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::NaiveDate;
use engine::coefficients::Coefficients;
use engine::compare::{first_difference, same};
use engine::contract::{priced_on, Basis};
use engine::load::{newest_stored, stored_rows, Weights};
use engine::morning::{morning, tried, Notes, StandingRequest, TriedNote};
use engine::replay::load::morning_read;
use engine::replay::saved::Saved;
use engine::service::{check, refresh_with, Checked, Engine, Reads, Refreshed, Settings};
use engine::snapshot::Row;
use engine::status_fit::StatusFitRequest;
use tokio_postgres::{Client, NoTls};

/// One test at a time on the database: the second writes a game the first would read.
static DB: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The coefficients this build carries.
fn own() -> Weights {
    Weights::bundled().expect("bundled coefficients")
}

/// A connection, and settings that price from the stored morning's day (not the clock's).
#[expect(clippy::disallowed_methods, reason = "it seeds what the engine then reads, as the tables' owner")]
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
    let engine = Engine::new(own());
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
    assert!(!again.published());
    assert_eq!(engine.current().expect("a state").version, morning.version);
    let shadow = engine.shadow().expect("a shadow result");
    println!(
        "{}: {} players, {} same, {} differ, {} only stored, {} only built, load {:.0} ms, build {:.0} ms",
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
    let engine = Engine::new(own());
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
    let refreshed = refreshed.expect("refresh");
    assert!(refreshed.published());
    match refreshed {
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
    let engine = Engine::new(own());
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
    let engine = Engine::new(own());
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
    let engine = Engine::new(own());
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
    let behind = Engine::new(own());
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
    let engine = Engine::new(own());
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

/// Whoever ruled a player out, the day ESPN's newest list expects him back is priced, while he is out on it.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn the_day_on_espns_list_is_served_on_the_next_rerun() {
    let _db = DB.lock().await;
    let (client, settings, day) = connect().await;
    let engine = Engine::new(own());
    let mut seen = None;
    assert!(matches!(check(&engine, &client, &settings, &mut seen).await.expect("check"), Checked::New { .. }));
    let morning = engine.current().expect("a state");
    let undated = |p: &engine::model::Projection| {
        p.games > 5.0
            && p.parts.known.as_ref().is_some_and(|k| k.out_next && !k.out_for_season && k.return_date.is_none())
    };
    let pid = *morning.projections.iter().find(|(_, p)| undated(p)).expect("a player ruled out with no day").0;
    let back = day + chrono::Duration::days(60);

    // on the list twice since: its newest word counts
    let list = |status: &'static str, back: Option<NaiveDate>, after: i32| {
        let client = &client;
        async move {
            client
                .execute(
                    "INSERT INTO nba.availability_reports \
                     (player_id, game_date, source, status, expected_return, observed_at, confidence) \
                     VALUES ($1::int8, $2, 'espn_injuries', $3, $4, now() + make_interval(mins => $5), 80)",
                    &[&pid, &day, &status, &back, &after],
                )
                .await
                .expect("a word of the list")
        }
    };
    list("day_to_day", Some(day + chrono::Duration::days(1)), 1).await;
    list("out", Some(back), 2).await;
    let refreshed = refresh_with(&engine, &client, &settings, &mut seen).await;
    let dated = engine.current().expect("a state");
    // and off it again, he is back on the curve
    list("available", None, 3).await;
    let off = refresh_with(&engine, &client, &settings, &mut seen).await;
    client
        .execute(
            "DELETE FROM nba.availability_reports WHERE player_id = $1::int8 AND source = 'espn_injuries' \
             AND observed_at > now()",
            &[&pid],
        )
        .await
        .expect("remove them");
    assert!(matches!(refreshed.expect("refresh"), Refreshed::Rerun { players, .. } if players > 0));
    let (was, now) = (&morning.projections[&pid], &dated.projections[&pid]);
    assert_eq!(now.parts.known.as_ref().unwrap().return_date, Some(back));
    assert!(now.games < was.games, "{} games with the day, {} without", now.games, was.games);
    off.expect("refresh");
    assert_eq!(engine.current().expect("a state").rows, morning.rows);
}

/// A refit of the model adopted after the build is what the next rerun prices on; dropped, the one before
/// it is, down to the build's own file. One that is no refit of that file never is.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_model_version_adopted_after_the_build_is_priced_on_until_it_is_dropped() {
    let _db = DB.lock().await;
    let (client, settings, day) = connect().await;
    let engine = Engine::new(own());
    let mut seen = None;
    assert!(matches!(check(&engine, &client, &settings, &mut seen).await.expect("check"), Checked::New { .. }));
    let morning = engine.current().expect("a state");
    let own = own();
    let base = own.read.version.clone();
    let adopt = |doc: serde_json::Value, base: String| {
        let client = &client;
        async move {
            let row = client
                .query_one(
                    "INSERT INTO nba.model_versions (base, held_to, weights, moved, seasons, nights, lines, board, \
                     groups, verdict, passes, adopted_at, adopted_by) \
                     VALUES ($1, $1, $2, '[]', '[]', 0, 0, '[]', '[]', 'better', true, now(), 'test') RETURNING id",
                    &[&base, &doc],
                )
                .await
                .expect("adopt a version");
            row.get::<_, i64>(0)
        }
    };
    let mut lighter = own.doc.clone();
    lighter["minutes"]["near_prior_games"] = 5.0.into();
    let mut short = lighter.clone();
    short["games"].as_object_mut().unwrap().remove("second_nights");

    let id = adopt(lighter.clone(), base.clone()).await;
    let refreshed = refresh_with(&engine, &client, &settings, &mut seen).await;
    let later = engine.current().expect("a state");
    let read = Engine::reading(own.clone(), settings.clone()).read("2026-27", day, false).await;
    // neither a version of another file nor one that lost a part takes its place
    let other = adopt(lighter, "live-of-another-file".into()).await;
    let lost = adopt(short.clone(), "live-of-another-file".into()).await;
    let still = refresh_with(&engine, &client, &settings, &mut seen).await;
    client.execute("UPDATE nba.model_versions SET base = $1 WHERE id = $2", &[&base, &lost]).await.expect("rename");
    let refused = refresh_with(&engine, &client, &settings, &mut seen).await;
    let without = engine.current().expect("a state");
    client.execute("UPDATE nba.model_versions SET dropped_at = now() WHERE id = $1", &[&lost]).await.expect("drop");
    let again = refresh_with(&engine, &client, &settings, &mut seen).await;
    let back = engine.current().expect("a state");
    client
        .execute("DELETE FROM nba.model_versions WHERE id = ANY($1)", &[&vec![id, other, lost]])
        .await
        .expect("clean");

    assert!(matches!(refreshed.expect("refresh"), Refreshed::Rerun { players, .. } if players > 0));
    let named = |version: &str| version.starts_with(&format!("{base}+fit-{id}"));
    assert!(named(&later.coefficients), "{}", later.coefficients);
    assert!(later.rows.values().all(|r| r.raw.version == later.coefficients));
    let moved = later.rows.iter().filter(|(pid, row)| row.line != morning.rows[*pid].line).count();
    assert!(moved > later.rows.len() / 2, "{moved} lines moved");
    assert!(named(&read.expect("the morning's reads").coefficients.version));
    assert_eq!(still.expect("refresh"), Refreshed::Unchanged);
    // a version it can't read leaves it on its own file
    assert!(matches!(refused.expect("refresh"), Refreshed::Rerun { .. }));
    assert_eq!((&without.coefficients, &without.rows), (&morning.coefficients, &morning.rows));
    assert!(matches!(again.expect("refresh"), Refreshed::Rerun { .. }));
    assert_eq!((&back.coefficients, &back.rows), (&later.coefficients, &later.rows));
}

/// A morning built to order reads the tables as the engine's own state does: asked for
/// the stored morning's day with the analyst's notes, it answers with the rows the data platform
/// stored, and it leaves the engine's state alone.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_morning_built_to_order_is_the_one_the_data_platform_stored() {
    let _db = DB.lock().await;
    let (client, settings, day) = connect().await;
    let stored = newest_stored(&client).await.expect("read").expect("a stored morning");
    let rows = stored_rows(&client, &stored).await.expect("the stored rows");
    let engine = Engine::reading(own(), settings);

    let reads = engine.read(&stored.season, day, true).await.expect("the morning's reads");
    let Reads { inputs, coefficients } = reads;
    let answer = morning(&inputs, &coefficients, &[Notes::Analyst, Notes::Hand], true);
    let analyst = answer.builds.analyst.as_ref().expect("the build with the analyst's notes");
    let hand = answer.builds.hand.as_ref().expect("the build on the notes by hand");
    assert_eq!(analyst.rows.len(), rows.len(), "not as many players as were stored");
    for row in &analyst.rows {
        let ours = serde_json::to_value(row).expect("a row serializes");
        let theirs = rows.get(&row.player).unwrap_or_else(|| panic!("{}: only the engine has a row", row.player));
        assert!(same(theirs, &ours), "{}: {:?}", row.player, first_difference("row", theirs, &ours));
    }
    // the seed's analyst has notes that are read, so the build by hand is another morning
    assert!(analyst.analyst_notes > 0 && hand.analyst_notes == 0);
    assert_ne!(hand.rows, analyst.rows);
    assert_eq!((answer.read.newest_line, answer.read.status_table.is_some()), (Some(day), true));
    println!(
        "{day}: {} players, {} lines, {} notes ({} the analyst's), {} known absences",
        analyst.rows.len(),
        answer.read.lines,
        analyst.notes,
        analyst.analyst_notes,
        analyst.known_absences
    );

    // read without the analyst's notes, the same build by hand, and no other
    let by_hand = engine.read(&stored.season, day, false).await.expect("the morning's reads").inputs;
    assert!(by_hand.analyst_notes.is_none());
    let alone = morning(&by_hand, &coefficients, &[Notes::Hand], false);
    assert_eq!(alone.builds.hand.as_ref(), Some(hand));

    // the season as read, asked for with the builds: every stored player is in it as his row has him
    let read = answer.reading.as_ref().expect("the season as read");
    assert!(alone.reading.is_none());
    for row in &analyst.rows {
        let p = read.players.iter().find(|p| p.player_id == row.player).expect("read");
        assert_eq!((&p.team, p.games_played), (&row.raw.team, row.raw.parts.games_played), "{}", row.player);
        assert_eq!((p.missed_in_a_row, p.not_yet_played), (row.raw.parts.streak, row.raw.parts.not_yet_played));
        assert!(p.last_minutes.len() == p.games_played.min(5));
    }
    assert!(read.regulars.values().flatten().all(|m| m.usual_minutes >= 20.0));
    assert!(read.regulars.values().any(|members| !members.is_empty()) && !read.games_left.is_empty());

    // a note tried on a player the morning plays: as he stands is his stored row, and with his
    // season written off he plays no game
    let plays = analyst.rows.iter().find(|r| r.raw.games > 10.0 && !inputs.notes.contains_key(&r.player)).expect("one");
    let out: TriedNote = serde_json::from_value(serde_json::json!({
        "written": format!("{day}T09:00:00"),
        "review_date": (day + chrono::Duration::days(14)).to_string(),
        "out_for_season": true,
    }))
    .unwrap();
    let preview = tried(&inputs, &coefficients, plays.player, Some(&out));
    let before = preview.before.expect("as he stands");
    assert_eq!((&before.line, &before.timeline), (&plays.line, &plays.raw.timeline));
    assert_eq!(preview.after.expect("with the note").games, 0.0);
    assert_eq!(preview.standing.expect("how it stands").state, "in_force");

    // none of it is a state: the engine still has to be told to build one
    assert!(engine.current().is_none() && engine.shadow().is_none());
}

/// The two questions about what the data platform holds, asked of the real tables: how its notes stand is
/// how the morning reads them, and who of the samples was a regular is read from the box scores.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn stored_notes_stand_as_the_morning_reads_them_and_samples_are_told_apart_by_role() {
    let _db = DB.lock().await;
    let (client, settings, day) = connect().await;
    let season = newest_stored(&client).await.expect("read").expect("a stored morning").season;
    let engine = Engine::reading(own(), settings);

    let Reads { inputs, coefficients } = engine.read(&season, day, true).await.expect("the morning's reads");
    let notes: Vec<_> = inputs.notes.values().collect();
    let asked: StandingRequest = serde_json::from_value(serde_json::json!({
        "season": season,
        "as_of": day,
        "notes": notes.iter().map(|n| serde_json::json!({
            "player_id": n.player_id,
            "note": {
                "written": n.written, "review_date": n.review_date, "minutes": n.minutes, "usage": n.usage,
                "out_for_season": n.games == Some(0), "return_date": n.return_date, "until_date": n.until_date,
                "depends_on": n.depends_on,
            },
        })).collect::<Vec<_>>(),
    }))
    .unwrap();
    let told = engine.standings(&asked).await.expect("how they stand").standings;
    assert_eq!(told.len(), notes.len());
    for (asked, told) in asked.notes.iter().zip(&told) {
        // tried on the morning, which read the whole season's box scores
        let read = tried(&inputs, &coefficients, asked.player_id, Some(&asked.note)).standing;
        assert_eq!(read.as_ref(), Some(told), "{asked:?}");
    }
    let states: HashSet<&str> = told.iter().map(|s| s.state).collect();
    assert_eq!(states.len(), 3, "the seed has notes in every state: {states:?}");

    // everybody with a box score in the last week, as if he had been questionable that morning
    let since = day - chrono::Duration::days(7);
    let rows = client
        .query("SELECT player_id::int8, game_date FROM nba.player_game_stats WHERE game_date >= $1", &[&since])
        .await
        .expect("box scores");
    let samples: Vec<_> = rows
        .iter()
        .map(|r| {
            serde_json::json!({
                "player_id": r.get::<_, i64>(0), "game_date": r.get::<_, NaiveDate>(1), "status": "questionable",
                "played": true,
            })
        })
        .collect();
    let asked: StatusFitRequest = serde_json::from_value(serde_json::json!({ "samples": samples })).unwrap();
    let fit = engine.status_fit(&asked).await.expect("a fit");
    let regulars = fit.samples["regular"]["questionable"].players;
    let others = fit.samples["other"]["questionable"].players;
    assert_eq!(regulars + others, samples.len());
    assert!(regulars > 50 && others > 50, "{regulars} regulars and {others} others");
    println!("{} notes stand as the morning reads them; {regulars} regulars and {others} others", notes.len());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_saved_morning_tells_its_nights_again() {
    let _db = DB.lock().await;
    let (client, settings, day) = connect().await;
    let engine = Engine::reading(own(), settings);
    engine.refresh().await.expect("refresh");
    let state = engine.current().expect("a state");
    let Reads { inputs, coefficients } = engine.read(&state.season, day, true).await.expect("read");
    let later = day + chrono::Duration::days(7);

    // what the database holds of the morning is set aside, and put back before anything is asserted
    let keep = "CREATE TEMP TABLE kept (LIKE nba.morning_inputs)";
    client.batch_execute(keep).await.expect("a place for it");
    let take = "WITH gone AS (DELETE FROM nba.morning_inputs WHERE season = $1 AND as_of_date = $2 RETURNING *) \
                INSERT INTO kept SELECT * FROM gone";
    client.execute(take, &[&state.season, &day]).await.expect("set the saved morning aside");

    let unsaved = engine.nights_told(day, later).await;
    let save = async |saved: Saved| {
        let sql = "INSERT INTO nba.morning_inputs (season, as_of_date, notes, inputs) VALUES ($1, $2, 'analyst', $3) \
                   ON CONFLICT (season, as_of_date) DO UPDATE SET inputs = excluded.inputs";
        let saved = serde_json::to_value(saved).expect("saved");
        client.execute(sql, &[&state.season, &day, &saved]).await.expect("save the inputs");
    };
    let without = Coefficients { opponent: None, ..coefficients.clone() };
    save(Saved::of(&inputs, &without)).await;
    let unsized_nights = engine.nights_told(day, later).await;
    save(Saved::of(&inputs, &coefficients)).await;
    let told = engine.nights_told(day, later).await;
    let climbs = engine.climbs(&state.season, day, later).await;
    let clean = "DELETE FROM nba.morning_inputs WHERE season = $1 AND as_of_date = $2";
    client.execute(clean, &[&state.season, &day]).await.expect("clean up");
    client.batch_execute("INSERT INTO nba.morning_inputs SELECT * FROM kept").await.expect("put it back");

    // before it is saved, and on a morning whose nights were not sized, there is nothing to tell
    assert!(unsaved.expect("told").is_empty());
    assert!(unsized_nights.expect("told").is_empty());

    // a row and its night come to what the state answers, for every player whose team plays then
    let told = told.expect("told");
    let plays = |team: Option<&str>| team.is_some_and(|t| state.nights.get(t).is_some_and(|n| n.contains(&later)));
    let mut moved = 0;
    for row in state.rows.values().filter(|row| plays(row.raw.team.as_deref())) {
        let usual = priced_on(row, later);
        let priced = told[&row.player].priced(&usual);
        assert_eq!(Some(priced), state.priced_on(row.player, later), "player {}", row.player);
        moved += usize::from(priced != usual);
    }
    assert!(moved > 0 && told.len() >= moved, "{moved} of {}", told.len());

    // and the steps of his line end where he was told
    let climbs = climbs.expect("the steps");
    assert_eq!(climbs.len(), state.rows.len());
    for (player, climb) in &climbs {
        let priced = state.priced_on(*player, later).expect("a price");
        assert_eq!(climb.last(), Some(&(priced.minutes, priced.line)), "player {player}");
    }
}

#[tokio::test]
#[ignore]
async fn the_cup_final_is_a_game_of_a_morning_read_again() {
    let _db = DB.lock().await;
    let (client, settings, day) = connect().await;
    let engine = Engine::reading(own(), settings);
    engine.refresh().await.expect("refresh");
    let season = engine.current().expect("a state").season.clone();
    let final_day = day + chrono::Duration::days(3);
    let game = (final_day, "CPA".to_string(), "CPB".to_string());
    let keep = "CREATE TEMP TABLE kept (LIKE nba.morning_inputs)";
    client.batch_execute(keep).await.expect("a place for the saved morning");
    let take = "WITH gone AS (DELETE FROM nba.morning_inputs WHERE season = $1 AND as_of_date = $2 RETURNING *) \
                INSERT INTO kept SELECT * FROM gone";
    client.execute(take, &[&season, &day]).await.expect("set the saved morning aside");
    for team in [&game.1, &game.2] {
        let add = "INSERT INTO nba.teams (id, name, conference, division, created_at, updated_at) \
                   VALUES ($1, $1, 'East', 'Cup', now(), now())";
        client.execute(add, &[team]).await.expect("a team");
    }
    let add = "INSERT INTO nba.games (game_id, game_date, season, home_team_id, away_team_id, status, updated_at) \
               VALUES ('0062600001', $1, $2, $3, $4, 'scheduled', now())";
    client.execute(add, &[&final_day, &season, &game.1, &game.2]).await.expect("the final");

    // with nothing saved, and with inputs saved before they held the schedule
    let unsaved = morning_read(&client, &season, day).await;
    let Reads { mut inputs, coefficients } = engine.read(&season, day, true).await.expect("read");
    inputs.games.clear();
    let saved = serde_json::to_value(Saved::of(&inputs, &coefficients)).expect("saved");
    let save = "INSERT INTO nba.morning_inputs (season, as_of_date, notes, inputs) VALUES ($1, $2, 'analyst', $3)";
    client.execute(save, &[&season, &day, &saved]).await.expect("save the inputs");
    let older = morning_read(&client, &season, day).await;

    let clean = "DELETE FROM nba.morning_inputs WHERE season = $1 AND as_of_date = $2";
    client.execute(clean, &[&season, &day]).await.expect("clean up");
    client.batch_execute("INSERT INTO nba.morning_inputs SELECT * FROM kept").await.expect("put it back");
    let clean = "DELETE FROM nba.games WHERE game_id = '0062600001'; DELETE FROM nba.teams WHERE id IN ('CPA', 'CPB')";
    client.batch_execute(clean).await.expect("clean up");

    for read in [unsaved, older] {
        let (inputs, _) = read.expect("a morning");
        assert!(inputs.games.contains(&game), "a night is priced on it");
        assert!(!inputs.ahead.contains_key(&game.1), "and no games ahead count it");
    }
}
