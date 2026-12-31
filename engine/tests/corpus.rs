//! Every morning in `corpus/mornings.jsonl.gz`, priced again: the engine must answer each with the rows
//! the file has. The seasons are made up, on the NBA's real schedules.
//!
//! The first of them were priced by the Python model the engine was ported from, before that copy was
//! deleted, so they also say the port is right. They are on two older coefficient files (`live`,
//! `flat`); the mornings on `whole`, which has the opponent and a player's last few games in it, are
//! the engine's own.
//!
//! A row matches when every field is the same, numbers compared as numbers (Postgres reads `0` and
//! `0.0` alike). Beside the rows, each player's unrounded expected games, minutes and line must be
//! the same float to the last bit, and so must his next night on the mornings recorded with one.
//!
//! `cargo test --release --test corpus -- --nocapture` prints each morning's count and time. After a
//! change to the model that is meant to move prices, `cargo test --release --test corpus record --
//! --ignored --nocapture` writes the answers down again and says how many moved.
//!
//! The same mornings stand in for the database under a morning built to order (`engine::morning`,
//! step 6a): the builds it answers with are that build and the one on the notes by hand alone, and a
//! note tried on a player prices him as the morning would with the note saved.

mod common;

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use chrono::{NaiveDate, NaiveDateTime};
use indexmap::IndexMap;
use serde_json::{json, Value};

use engine::coefficients::Coefficients;
use engine::compare::first_difference;
use engine::contract::{Game, State};
use engine::model::{Availability, BoxLine, Line, Prior, Word};
use engine::morning::{morning, tried, Notes, Side, TriedNote};
use engine::notes::Note;
use engine::replay::load::SavedMorning;
use engine::replay::saved::Saved;
use engine::snapshot::{build, build_rows, noted, Inputs};

const MORNINGS: &str = "corpus/mornings.jsonl.gz";

fn day(v: &Value) -> NaiveDate {
    v.as_str().unwrap().parse().unwrap()
}

fn opt_day(v: &Value) -> Option<NaiveDate> {
    v.as_str().map(|s| s.parse().unwrap())
}

fn opt_f64(v: &Value) -> Option<f64> {
    v.as_f64()
}

fn line(values: &[Value]) -> Line {
    let mut out = [0.0; 12];
    for (k, v) in values.iter().enumerate() {
        out[k] = v.as_f64().unwrap();
    }
    out
}

struct Season {
    label: String,
    lines: Vec<BoxLine>,
    priors: HashMap<i64, Prior>,
    ages: HashMap<i64, f64>,
    positions: HashMap<i64, String>,
    games: Vec<(NaiveDate, String, String)>,
}

fn season(name: &str) -> Season {
    let doc: Value = serde_json::from_str(&common::read(&format!("corpus/season_{name}.json.gz"))).unwrap();
    let lines = doc["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            let l = l.as_array().unwrap();
            BoxLine {
                player_id: l[0].as_i64().unwrap(),
                team: l[1].as_str().unwrap().to_string(),
                game_id: l[2].as_str().unwrap().to_string(),
                game_date: day(&l[3]),
                minutes: l[4].as_f64().unwrap(),
                stats: line(&l[5..17]),
            }
        })
        .collect();
    let priors = doc["priors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let p = p.as_array().unwrap();
            let prior = Prior { minutes: p[1].as_f64().unwrap(), games: opt_f64(&p[2]), per_game: line(&p[3..15]) };
            (p[0].as_i64().unwrap(), prior)
        })
        .collect();
    let ages =
        doc["ages"].as_array().unwrap().iter().map(|a| (a[0].as_i64().unwrap(), a[1].as_f64().unwrap())).collect();
    // a season recorded before positions has none: every vacated minute then counts the same
    let positions = doc["positions"].as_array().map_or_else(HashMap::new, |rows| {
        rows.iter().map(|p| (p[0].as_i64().unwrap(), p[1].as_str().unwrap().to_string())).collect()
    });
    let games = doc["games"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| (day(&g[1]), g[2].as_str().unwrap().to_string(), g[3].as_str().unwrap().to_string()))
        .collect();
    Season { label: doc["season"].as_str().unwrap().to_string(), lines, priors, ages, positions, games }
}

fn note(v: &Value) -> Note {
    Note {
        id: v["id"].as_i64().unwrap(),
        player_id: v["player_id"].as_i64().unwrap(),
        kind: v["kind"].as_str().unwrap().to_string(),
        written: v["written"].as_str().unwrap().parse::<NaiveDateTime>().unwrap(),
        review_date: day(&v["review_date"]),
        minutes: opt_f64(&v["minutes"]),
        usage: opt_f64(&v["usage"]),
        games: v["games"].as_i64(),
        return_date: opt_day(&v["return_date"]),
        until_date: opt_day(&v["until_date"]),
        depends_on: v["depends_on"].as_i64(),
    }
}

fn inputs(case: &Value, s: &Season) -> Inputs {
    let as_of = day(&case["as_of"]);
    let mut ahead: HashMap<String, Vec<NaiveDate>> = HashMap::new();
    for (d, home, away) in &s.games {
        if *d >= as_of {
            ahead.entry(home.clone()).or_default().push(*d);
            ahead.entry(away.clone()).or_default().push(*d);
        }
    }
    let pairs = |key: &str| case[key].as_array().unwrap().iter().map(|p| (p[0].as_i64().unwrap(), &p[1]));
    // the day's games already final, on the cases priced mid-day
    let finished: HashSet<String> = case["finished"]
        .as_array()
        .map(|ids| ids.iter().map(|g| g.as_str().unwrap().to_string()).collect())
        .unwrap_or_default();
    Inputs {
        season: s.label.clone(),
        as_of,
        lines: s.lines.iter().filter(|l| l.game_date < as_of || finished.contains(&l.game_id)).cloned().collect(),
        finished,
        ahead,
        games: s.games.clone(),
        priors: s.priors.clone(),
        prior_source: case["prior_source"].as_str().map(str::to_string),
        teams: pairs("teams").map(|(pid, t)| (pid, t.as_str().unwrap().to_string())).collect::<IndexMap<_, _>>(),
        ages: s.ages.clone(),
        positions: s.positions.clone(),
        known: pairs("known")
            .map(|(pid, a)| {
                let a = Availability {
                    out_next: a["out_next"].as_bool().unwrap(),
                    return_date: opt_day(&a["return_date"]),
                    listed: false,
                    out_for_season: a["out_for_season"].as_bool().unwrap(),
                    out_now: a["out_now"].as_bool().unwrap(),
                };
                (pid, a)
            })
            .collect(),
        notes: case["notes"].as_array().unwrap().iter().map(note).map(|n| (n.player_id, n)).collect(),
        analyst_notes: case["analyst_live"]
            .as_bool()
            .unwrap()
            .then(|| case["analyst_notes"].as_array().unwrap().iter().map(note).collect()),
        last_played: pairs("last_played")
            .map(|(pid, t)| (pid, t.as_str().unwrap().parse::<NaiveDateTime>().unwrap()))
            .collect(),
        // a morning recorded before the status table (step 8b) has none
        statuses: case["statuses"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|p| {
                        let found = p[1].as_array().unwrap().iter().map(|v| (day(&v[0]), opt_f64(&v[1]))).collect();
                        (p[0].as_i64().unwrap(), found)
                    })
                    .collect()
            })
            .unwrap_or_default(),
        status_table: case["status_table"].as_i64(),
        words: case["words"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                let said = |i: usize| p[i].as_bool().unwrap();
                (p[0].as_i64().unwrap(), Word { was_out: said(1), filed: said(2), available: said(3) })
            })
            .collect(),
    }
}

/// The coefficients the mornings were priced with, by name.
fn coefficients() -> HashMap<String, Coefficients> {
    let docs: Value = serde_json::from_str(include_str!("corpus/coefficients.json")).unwrap();
    docs.as_object().unwrap().iter().map(|(name, doc)| (name.clone(), Coefficients::from_json(doc).unwrap())).collect()
}

/// Every recorded morning.
fn cases() -> Vec<Value> {
    common::read(MORNINGS).lines().map(|raw| serde_json::from_str(raw).unwrap()).collect()
}

/// A morning answered as the file keeps it, player by player: his row as it is stored, and his games,
/// minutes and line unrounded. With `nights`, his team's next one too, priced as every call prices it.
fn answered(inputs: &Inputs, coeffs: &Coefficients, nights: bool) -> Vec<Value> {
    let built = build(inputs, coeffs);
    let rows = build_rows(inputs, &built, coeffs);
    let mut answers: Vec<Value> = rows
        .iter()
        .map(|row| {
            let p = &built.projections[&row.player];
            let exact = json!({ "games": p.games, "minutes": p.minutes, "per_game": p.per_game });
            json!({ "row": row, "exact": exact })
        })
        .collect();
    if nights {
        let games: Vec<Game> = inputs.games.iter().filter(|g| g.0 >= inputs.as_of).cloned().collect();
        let state = State::new(1, inputs.as_of.into(), inputs, built, coeffs, &games);
        for (row, answer) in rows.iter().zip(&mut answers) {
            let next = row.raw.team.as_ref().and_then(|team| state.nights.get(team)?.first().copied());
            answer["night"] = next.map_or(Value::Null, |day| {
                let priced = state.priced_on(row.player, day).unwrap();
                json!({ "day": day, "chance": priced.chance, "minutes": priced.minutes, "line": priced.line })
            });
        }
    }
    answers
}

/// Where a player's answer differs from the one recorded.
fn moved(ours: &Value, recorded: &Value) -> Option<String> {
    first_difference("row", &recorded["row"], &ours["row"]).or_else(|| {
        // to the bit, so a -0.0 against a 0.0 counts
        ["exact", "night"].into_iter().find_map(|part| common::first_difference(part, &ours[part], &recorded[part]))
    })
}

/// Every case with what the engine answers it with now.
fn answers() -> impl Iterator<Item = (Value, Vec<Value>)> {
    let coeffs = coefficients();
    let mut seasons: HashMap<String, Season> = HashMap::new();
    cases().into_iter().map(move |case| {
        let s = seasons.entry(case["season"].as_str().unwrap().to_string()).or_insert_with_key(|k| season(k));
        let coeffs = &coeffs[case["coefficients"].as_str().unwrap()];
        let inputs = inputs(&case, s);
        let started = Instant::now();
        let ours = answered(&inputs, coeffs, case["nights"] == true);
        let took = started.elapsed().as_secs_f64() * 1e3;
        println!("{}: {} players in {took:.1} ms", case["name"].as_str().unwrap(), ours.len());
        (case, ours)
    })
}

/// The players in the order they are answered.
fn order(answers: &[Value]) -> Vec<i64> {
    answers.iter().map(|a| a["row"]["player"].as_i64().unwrap()).collect()
}

#[test]
fn every_player_matches_on_every_morning() {
    let (mut mornings, mut players, mut nights) = (0, 0, 0);
    let mut differ: Vec<String> = Vec::new();
    for (case, ours) in answers() {
        let name = case["name"].as_str().unwrap();
        let recorded = case["expected"].as_array().unwrap();
        assert_eq!(order(recorded), order(&ours), "{name}: not the same players in the same order");
        for (ours, recorded) in ours.iter().zip(recorded) {
            differ.extend(moved(ours, recorded).map(|why| format!("{name} player {}: {why}", ours["row"]["player"])));
            nights += usize::from(recorded["night"].is_object());
        }
        mornings += 1;
        players += ours.len();
    }
    println!("{mornings} mornings, {players} player snapshots, {nights} nights, {} differ", differ.len());
    for line in differ.iter().take(20) {
        println!("  {line}");
    }
    assert!(mornings > 0 && nights > 0, "the corpus is empty");
    assert_eq!(differ.len(), 0, "of {players} player snapshots, not as recorded");
}

/// Not a check: writes the engine's answers of today in the place of the recorded ones, after a change
/// that is meant to move them. A morning whose answers all stand keeps the ones it has.
#[test]
#[ignore = "writes corpus/mornings.jsonl.gz"]
fn record() {
    let (mut text, mut all) = (String::new(), 0);
    for (mut case, ours) in answers() {
        let recorded = case["expected"].as_array().unwrap();
        let changed = if order(recorded) == order(&ours) {
            ours.iter().zip(recorded).filter(|(ours, recorded)| moved(ours, recorded).is_some()).count()
        } else {
            ours.len()
        };
        println!("  {changed} moved");
        if changed > 0 {
            case["expected"] = Value::Array(ours);
        }
        text += &format!("{case}\n");
        all += changed;
    }
    if all > 0 {
        common::write(MORNINGS, &text);
    }
}

// ---- a morning built to order (step 6a) -----------------------------------------------------------

/// One recorded morning's facts, and the coefficients it was priced with.
fn recorded(name: &str) -> (Inputs, Coefficients) {
    let case = cases().into_iter().find(|c| c["name"] == name).expect("a recorded morning of that name");
    let coeffs = coefficients().remove(case["coefficients"].as_str().unwrap()).unwrap();
    (inputs(&case, &season(case["season"].as_str().unwrap())), coeffs)
}

#[test]
fn a_morning_built_to_order_is_the_recorded_build_and_the_one_by_hand() {
    let coeffs = coefficients();
    let mut seasons: HashMap<String, Season> = HashMap::new();
    // mornings the analyst's notes moved a row on
    let (mut with_analyst, mut moved) = (0, 0);
    for case in cases() {
        let name = case["name"].as_str().unwrap();
        let s = seasons.entry(case["season"].as_str().unwrap().to_string()).or_insert_with_key(|k| season(k));
        let coeffs = &coeffs[case["coefficients"].as_str().unwrap()];
        let inputs = inputs(&case, s);

        let answer = morning(&inputs, coeffs, &[Notes::Analyst, Notes::Hand], false);
        let analyst = answer.builds.analyst.as_ref().expect("the build with the analyst's notes");
        let hand = answer.builds.hand.as_ref().expect("the build on the notes by hand");
        // with the analyst's notes: the rows recorded that morning (the test above)
        assert_eq!(analyst.rows, build_rows(&inputs, &build(&inputs, coeffs), coeffs), "{name}");
        // on the notes by hand alone: the morning as it reads with no analyst
        let by_hand = Inputs { analyst_notes: None, ..inputs.clone() };
        assert_eq!(hand.rows, build_rows(&by_hand, &build(&by_hand, coeffs), coeffs), "{name}");
        assert_eq!((hand.notes, hand.analyst_notes), (inputs.notes.len(), 0), "{name}");
        match &inputs.analyst_notes {
            None => assert_eq!(analyst, hand, "{name}: no analyst that morning, so one build"),
            Some(theirs) => {
                // every one of the analyst's notes is read, but for the players with a note by hand
                // in force; a note by hand that has ended gives way, so the count is between the two
                assert!(analyst.analyst_notes <= theirs.len(), "{name}");
                assert!(analyst.notes >= hand.notes && analyst.notes <= hand.notes + analyst.analyst_notes, "{name}");
                with_analyst += 1;
                moved += usize::from(analyst.rows != hand.rows);
            }
        }
        // what it says it read and built
        assert_eq!((answer.season.as_str(), answer.as_of), (inputs.season.as_str(), inputs.as_of), "{name}");
        assert_eq!(answer.read.lines, inputs.lines.len(), "{name}");
        assert_eq!(answer.read.newest_line, inputs.lines.iter().map(|l| l.game_date).max(), "{name}");
        assert_eq!(answer.read.projected, inputs.priors.len(), "{name}");
        assert_eq!(answer.read.status_table, inputs.status_table, "{name}");
        assert_eq!(answer.coefficients, coeffs.version, "{name}");
        assert!(analyst.rows.iter().chain(&hand.rows).all(|r| r.raw.version == answer.version), "{name}");

        // asked for one, it answers with one; and the season as read only when asked for
        let one = morning(&inputs, coeffs, &[Notes::Hand], false);
        assert!(one.builds.analyst.is_none(), "{name}");
        assert_eq!(one.builds.hand.as_ref(), Some(hand), "{name}");
        assert!(answer.reading.is_none() && one.reading.is_none(), "{name}");
    }
    assert!(with_analyst > 0 && moved > 0, "the analyst's notes moved no row on any of {with_analyst} mornings");
}

/// A morning's inputs stored and read back (`replay::saved`) are the same morning: built again they
/// give every row that was recorded, on the notes those rows read.
#[test]
fn a_saved_morning_is_built_again_to_the_same_rows() {
    let coeffs = coefficients();
    let mut seasons: HashMap<String, Season> = HashMap::new();
    let mut players = 0;
    for case in cases() {
        let name = case["name"].as_str().unwrap();
        let s = seasons.entry(case["season"].as_str().unwrap().to_string()).or_insert_with_key(|k| season(k));
        let coeffs = &coeffs[case["coefficients"].as_str().unwrap()];
        let read = inputs(&case, s);

        // as it goes through the answer, the data platform and the table
        let text = serde_json::to_string(&Saved::of(&read, coeffs)).unwrap();
        let saved: Saved = serde_json::from_str(&text).unwrap();
        assert_eq!(saved, Saved::of(&read, coeffs), "{name}");
        let back = saved.inputs().unwrap();
        assert_eq!(text, serde_json::to_string(&Saved::of(&back, coeffs)).unwrap(), "{name}: the same text again");

        let rows = case["expected"].as_array().unwrap().iter().map(|e| &e["row"]);
        let stored: IndexMap<i64, Value> = rows.map(|row| (row["player"].as_i64().unwrap(), row.clone())).collect();
        players += stored.len();
        let morning = SavedMorning { as_of: back.as_of, analyst: true, inputs: back, stored };
        let found = morning.check(coeffs);
        assert!(found.whole(), "{name}: {found:?}");

        // one that is not the same says so, and where
        let mut other = morning.clone();
        let pid = other.stored.keys().next().copied().expect("a player");
        other.stored[&pid]["line"]["min"] = Value::from(99.5);
        let found = other.check(coeffs);
        assert_eq!((found.differ, found.same, found.whole()), (1, other.stored.len() - 1, false), "{name}");
        assert!(found.example.unwrap().starts_with(&format!("{pid}: ")), "{name}");
    }
    assert!(players > 0);
}

/// The season as the model reads it (step 6c), on every recorded morning: it is what the recorded rows
/// say of each player (his team, his games, the games he has missed in a row, his
/// team's games left, and his usual minutes as far as the rounded parts tell), his last games are
/// the box scores' own, and the regulars are the players it says play twenty minutes or more.
#[test]
fn the_season_as_read_agrees_with_every_row_and_the_box_scores() {
    let coeffs = coefficients();
    let mut seasons: HashMap<String, Season> = HashMap::new();
    let (mut mornings, mut players, mut regulars, mut sitting) = (0, 0, 0, 0);
    for case in cases() {
        let name = case["name"].as_str().unwrap();
        let s = seasons.entry(case["season"].as_str().unwrap().to_string()).or_insert_with_key(|k| season(k));
        let coeffs = &coeffs[case["coefficients"].as_str().unwrap()];
        let inputs = inputs(&case, s);

        let answer = morning(&inputs, coeffs, &[Notes::Hand], true);
        let read = answer.reading.as_ref().expect("the season as read");
        let hand = answer.builds.hand.as_ref().expect("the build on the notes by hand");
        // the same season whichever builds are asked for, and the builds are not moved by asking
        let both = morning(&inputs, coeffs, &[Notes::Analyst, Notes::Hand], true);
        assert_eq!(both.reading.as_ref(), Some(read), "{name}");
        assert_eq!(morning(&inputs, coeffs, &[Notes::Hand], false).builds.hand.as_ref(), Some(hand), "{name}");

        let by_id: HashMap<i64, &engine::morning::PlayerRead> = read.players.iter().map(|p| (p.player_id, p)).collect();
        assert_eq!(by_id.len(), read.players.len(), "{name}: a player read twice");
        // each player's minutes in the box scores, in the order the games were played
        let mut minutes: HashMap<i64, Vec<(NaiveDate, &str, f64)>> = HashMap::new();
        for l in &inputs.lines {
            minutes.entry(l.player_id).or_default().push((l.game_date, l.game_id.as_str(), l.minutes));
        }
        for row in &hand.rows {
            let pid = row.player;
            let p = by_id.get(&pid).unwrap_or_else(|| panic!("{name}: {pid} has a row and is not read"));
            let parts = &row.raw.parts;
            assert_eq!(p.team, row.raw.team, "{name}: {pid}");
            assert_eq!(p.games_played, parts.games_played, "{name}: {pid}");
            assert_eq!(p.missed_in_a_row, parts.streak, "{name}: {pid}");
            assert_eq!(p.not_yet_played, parts.not_yet_played, "{name}: {pid}");
            let left = p.team.as_ref().and_then(|t| read.games_left.get(t)).copied().unwrap_or(0);
            assert_eq!(left, parts.team_games_left, "{name}: {pid}");
            // nobody is expected to play for a team with no game left: the data platform
            // refuses a morning that says so
            assert!(row.raw.games <= 0.0 || left > 0, "{name}: {pid}: {} games, none left", row.raw.games);
            // his last games, five at most
            let mut played = minutes.remove(&pid).unwrap_or_default();
            played.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
            let last: Vec<f64> = played[played.len().saturating_sub(5)..].iter().map(|g| g.2).collect();
            assert_eq!(p.last_minutes, last, "{name}: {pid}");
            assert_eq!(p.games_played, played.len(), "{name}: {pid}");
            // his usual minutes from the row's own parts, each rounded to a tenth there
            let n = parts.games_played as f64;
            let total = parts.season_minutes.map_or(0.0, |per_game| per_game * n);
            let expected = match parts.prior_minutes {
                Some(prior) => (total + 5.0 * prior) / (n + 5.0),
                None if n > 0.0 => total / n,
                None => 0.0,
            };
            assert!((p.usual_minutes - expected).abs() < 0.0501, "{name}: {pid}: {} vs {expected}", p.usual_minutes);
            players += 1;
        }
        // a regular is one team's, once, and agrees with his own record: the data platform
        // refuses a reading where he does not
        let mut listed: HashSet<i64> = HashSet::new();
        for (team, members) in &read.regulars {
            for m in members {
                assert!(listed.insert(m.player_id), "{name}: {} is a regular twice", m.player_id);
                let p = by_id[&m.player_id];
                assert_eq!(p.team.as_ref(), Some(team), "{name}: {}", m.player_id);
                // the same level, to the last bit or the one before it: a regular yet to play is
                // filed at his projection's minutes, and as a player at five games of them over five
                assert!(
                    m.usual_minutes >= 20.0 && (m.usual_minutes - p.usual_minutes).abs() < 1e-9,
                    "{name}: {}: {} as a regular, {} as a player",
                    m.player_id,
                    m.usual_minutes,
                    p.usual_minutes
                );
                assert_eq!((m.missed_in_a_row, m.not_yet_played), (p.missed_in_a_row, p.not_yet_played), "{name}");
                regulars += 1;
                sitting += usize::from(m.missed_in_a_row > 0);
            }
        }
        // and nobody who plays twenty minutes for a team with games is left out of its regulars
        for p in &read.players {
            let Some(members) = p.team.as_ref().and_then(|t| read.regulars.get(t)) else { continue };
            if p.usual_minutes >= 20.0 {
                assert!(members.iter().any(|m| m.player_id == p.player_id), "{name}: {} is no regular", p.player_id);
            }
        }
        mornings += 1;
    }
    println!("{mornings} mornings: {players} players read, {regulars} regulars, {sitting} of them sitting");
    assert!(mornings > 0 && players > 0 && sitting > 0);
}

/// A note as the editor would save it on the morning of `as_of`, stating nothing yet.
fn saved(as_of: NaiveDate) -> TriedNote {
    serde_json::from_value(serde_json::json!({
        "written": format!("{as_of}T09:00:00"),
        "review_date": (as_of + chrono::Duration::days(14)).to_string(),
    }))
    .unwrap()
}

#[test]
fn a_note_tried_on_a_player_prices_him_as_the_morning_would_with_it_saved() {
    let (inputs, coeffs) = recorded("a/2026-12-06/live");
    let standing = build(&inputs, &coeffs);
    let (read, _) = noted(&inputs);
    let side = |pid: i64| standing.projections.get(&pid).map(|p| morning_side(&inputs, &coeffs, pid, p.games));

    // a healthy regular with no note of either kind and nothing known about an absence
    let free = standing
        .projections
        .values()
        .filter(|p| !read.notes.contains_key(&p.player_id) && !inputs.known.contains_key(&p.player_id))
        .filter(|p| p.games_ahead.len() > 20 && p.minutes > 25.0)
        .map(|p| p.player_id)
        .min()
        .expect("a healthy regular with no note");

    // no note tried on him: he stands as he stood
    let none = tried(&inputs, &coeffs, free, None);
    assert_eq!((none.player_id, none.as_of), (free, inputs.as_of));
    assert_eq!(none.before, side(free));
    assert_eq!(none.after, none.before);
    assert!(none.standing.is_none());

    // his season written off: every game left is one he does not play
    let out = TriedNote { out_for_season: true, ..saved(inputs.as_of) };
    let answer = tried(&inputs, &coeffs, free, Some(&out));
    assert_eq!(answer.before, none.before, "trying a note does not move how he stands");
    let after = answer.after.as_ref().expect("he is still projected");
    assert_eq!(after.games, 0.0);
    assert!(after.timeline.iter().all(|run| run.3 == 0.0), "a game he may still play: {:?}", after.timeline);
    let found = answer.standing.as_ref().expect("how the note stands");
    assert_eq!((found.state, found.games, found.role), ("in_force", true, false));
    assert!(found.reasons.is_empty());

    // twelve minutes a game through the next ten days: his games hold, his minutes in them drop
    // to the note's and come back after it
    let until = inputs.as_of + chrono::Duration::days(10);
    let bench = TriedNote { minutes: Some(12.0), until_date: Some(until), ..saved(inputs.as_of) };
    let answer = tried(&inputs, &coeffs, free, Some(&bench));
    let (before, after) = (answer.before.as_ref().unwrap(), answer.after.as_ref().unwrap());
    let found = answer.standing.as_ref().expect("how the note stands");
    assert_eq!((found.state, found.games, found.role), ("in_force", false, true));
    assert_eq!(after.games, before.games);
    for run in &after.timeline {
        if run.1 <= until {
            assert_eq!(run.4, 12.0, "a game the note holds in: {run:?}");
        } else if run.0 > until {
            assert!(run.4 > 20.0, "a game after the note: {run:?}");
        }
    }
    assert!(after.timeline.iter().any(|run| run.1 <= until) && after.timeline.iter().any(|run| run.0 > until));
    assert!(after.line.min < before.line.min);

    // a note already past its review date says nothing: he stands as he stood
    let stale = TriedNote { review_date: inputs.as_of - chrono::Duration::days(1), ..out.clone() };
    let answer = tried(&inputs, &coeffs, free, Some(&stale));
    assert_eq!(answer.after, answer.before);
    assert_eq!(answer.standing.as_ref().map(|s| (s.state, s.games, s.role)), Some(("review_due", false, false)));

    // a player the analyst's note is read for: with no note at all he is priced as the morning
    // would with that note retired, and a note tried takes its place
    let theirs = inputs.analyst_notes.as_ref().expect("the analyst was live that morning");
    let noted_by_analyst = theirs
        .iter()
        .map(|n| n.player_id)
        .filter(|pid| !inputs.notes.contains_key(pid) && standing.projections.contains_key(pid))
        .find(|pid| read.standings[pid].in_force())
        .expect("a player read off the analyst's note");
    let without = Inputs {
        analyst_notes: Some(theirs.iter().filter(|n| n.player_id != noted_by_analyst).cloned().collect()),
        ..inputs.clone()
    };
    let retired = build(&without, &coeffs);
    let answer = tried(&inputs, &coeffs, noted_by_analyst, None);
    assert_eq!(answer.before, side(noted_by_analyst));
    assert_eq!(
        answer.after,
        retired.projections.get(&noted_by_analyst).map(|p| morning_side(&without, &coeffs, noted_by_analyst, p.games))
    );
    assert_ne!(answer.after, answer.before, "the analyst's note said nothing about him");
    let answer = tried(&inputs, &coeffs, noted_by_analyst, Some(&out));
    assert_eq!(answer.after.as_ref().map(|s| s.games), Some(0.0));

    // a player the model does not project has no side to show
    let nobody = tried(&inputs, &coeffs, -1, None);
    assert!(nobody.before.is_none() && nobody.after.is_none() && nobody.standing.is_none());
}

/// One player's side of a preview, read off the morning's own row: the stored line and timeline,
/// with the games unrounded.
fn morning_side(inputs: &Inputs, coeffs: &Coefficients, player_id: i64, games: f64) -> Side {
    let rows = build_rows(inputs, &build(inputs, coeffs), coeffs);
    let row = rows.into_iter().find(|r| r.player == player_id).expect("his row");
    Side { line: row.line, games, timeline: row.raw.timeline }
}
