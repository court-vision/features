//! A baseball draft: the board, the mock seats and the recap, on seasons written by hand.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use fantasy::draft::{board, Card, DraftAnswer, DraftRequest, Live, PlayerOut};
use fantasy::mock::{simulate, MockRequest};
use fantasy::recap::{recap, RecapRequest};
use serde_json::{json, Value};
use sport::SeasonLine;

const HITTER: usize = 0;
const PITCHER: usize = 1;

/// One who plays `games` of his season and does `line` in each.
fn season(id: i64, kind: usize, position: &str, games: f64, line: &[(&'static str, f64)]) -> SeasonLine {
    let line = line.iter().copied().collect();
    SeasonLine { player_id: id, kind, position: position.into(), team: Some("SD".into()), line, games }
}

/// A hitter worth so many points a season, in runs.
fn bat(id: i64, position: &str, points: f64) -> SeasonLine {
    season(id, HITTER, position, 100.0, &[("r", points / 100.0)])
}

/// A pitcher worth so many, in strikeouts.
fn arm(id: i64, points: f64) -> SeasonLine {
    season(id, PITCHER, "SP", 20.0, &[("k", points / 20.0)])
}

fn live(seasons: Vec<SeasonLine>) -> Live {
    let as_of = NaiveDate::from_ymd_opt(2027, 3, 25).unwrap();
    Live { as_of, version: None, rows: Vec::new(), seasons }
}

/// A league of two teams that start a catcher, a first baseman, a UTIL and two pitchers, with a spot on the bench.
fn room(people: &[(i64, &str, &[&str])]) -> Value {
    let person = |(id, primary, slots): &(i64, &str, &[&str])| json!({"player_id": id, "primary": primary, "slots": slots, "current_team": "SD"});
    json!({
        "sport": "mlb", "season": "2027",
        "league": {
            "format": "points", "weights": [["r", 1.0], ["k", 1.0]], "default_weights": [["r", 1.0], ["k", 1.0]],
            "league_size": 2, "rounds": 6, "provider": "espn",
            "matchup_periods": {"period_count": 18, "playoff_team_count": 4},
            "roster_slots": [["C", 1], ["1B", 1], ["UTIL", 1], ["P", 2], ["BE", 1], ["IR", 1]]
        },
        "people": people.iter().map(person).collect::<Vec<_>>(),
        // San Diego plays every day of twenty weeks
        "calendar": (1..=20).map(|n| json!({
            "number": n, "start": "2027-03-29", "days": vec![vec!["SD"]; 7]
        })).collect::<Vec<_>>(),
        "room": {"rank_source": "cv"}
    })
}

const CATCHES: &[&str] = &["C", "UTIL", "BE", "IR"];
const FIRST: &[&str] = &["1B", "1B/3B", "IF", "UTIL", "BE", "IR"];
const THROWS: &[&str] = &["P", "SP", "BE", "IR"];

/// A player's id, his position and the slots he may fill.
type Person = (i64, &'static str, &'static [&'static str]);

fn people() -> Vec<Person> {
    let mut all: Vec<(i64, &str, &[&str])> = (1..=5).map(|id| (id, "C", CATCHES)).collect();
    all.extend((11..=18).map(|id| (id, "1B", FIRST)));
    all.extend((21..=28).map(|id| (id, "SP", THROWS)));
    all
}

/// Catchers of 300, 250, 200 ..., first basemen of 400, 380, 360 ... and pitchers of 350, 330 ...
fn pool() -> Vec<SeasonLine> {
    let mut all: Vec<SeasonLine> = (1..=5).map(|id| bat(id, "C", 350.0 - 50.0 * id as f64)).collect();
    all.extend((11..=18).map(|id| bat(id, "1B", 620.0 - 20.0 * id as f64)));
    all.extend((21..=28).map(|id| arm(id, 770.0 - 20.0 * id as f64)));
    all
}

fn asked(req: &Value, seasons: Vec<SeasonLine>) -> Result<DraftAnswer, fantasy::Refused> {
    let req: DraftRequest = serde_json::from_value(req.clone()).unwrap();
    board(&req, Some(&live(seasons)))
}

fn of(answer: &DraftAnswer, id: i64) -> &PlayerOut {
    answer.players.iter().find(|p| p.player_id == id).unwrap()
}

fn card(answer: &DraftAnswer, id: i64) -> &Card {
    answer.recommendations.iter().find(|c| c.player_id == id).unwrap()
}

#[test]
fn a_board_goes_by_what_he_is_worth_over_his_positions_last_starter() {
    let answer = asked(&room(&people()), pool()).unwrap();
    // two catchers start; two first basemen do, and two more at UTIL; four pitchers
    let over = |id| of(&answer, id).over.unwrap();
    assert_eq!([over(1), over(2), over(3)], [100.0, 50.0, 0.0]);
    assert_eq!([over(11), over(14), over(15), over(16)], [80.0, 20.0, 0.0, -20.0]);
    assert_eq!([over(21), over(24), over(25)], [80.0, 20.0, 0.0]);
    let order: Vec<i64> = answer.players.iter().take(5).map(|p| p.player_id).collect();
    // the best catcher goes before eight who do more in a season, and a tie goes to who does more
    assert_eq!(order, [1, 11, 21, 12, 22]);
    assert_eq!((of(&answer, 1).season_value, of(&answer, 11).season_value), (300.0, 400.0));
    let first = card(&answer, 1);
    assert_eq!((first.vorp, first.cv_rank), (100.0, 1));
    assert!(first.reason.starts_with("+100.0 over replacement at C"), "{}", first.reason);
    let second = card(&answer, 11);
    assert!(second.reason.starts_with("+80.0 over replacement;"), "{}", second.reason);
}

#[test]
fn a_position_gets_scarcer_as_it_is_drafted() {
    let mut req = room(&people());
    // the two catchers worth starting are gone, one of them mine, and I have two first basemen
    req["room"] = json!({"rank_source": "cv", "mine": [1, 11, 12], "picked": [1, 2, 11, 12]});
    let answer = asked(&req, pool()).unwrap();
    // the third is the best left: nobody is worse off for waiting
    let third = answer.players.iter().find(|p| p.player_id == 3).unwrap();
    assert_eq!(third.over, Some(0.0));
    assert!(third.room_score.unwrap() < 0.0, "he would sit behind mine: {third:?}");
    // the seat at C is taken, in the order baseball's slots are drawn
    let seats: Vec<(&str, Option<i64>)> =
        answer.lineup.seats.iter().map(|s| (s.slot.as_str(), s.holder.and_then(|h| h.player_id))).collect();
    assert_eq!(seats, [("C", Some(1)), ("1B", Some(11)), ("UTIL", Some(12)), ("P", None), ("P", None), ("BE", None)]);
    assert_eq!(answer.lineup.open.iter().map(|o| (o.slot.as_str(), o.count)).collect::<Vec<_>>(), [("P", 2)]);
}

#[test]
fn a_hitter_who_would_sit_costs_his_days_and_a_pitcher_takes_his_turn() {
    let mut req = room(&people());
    req["room"] = json!({"rank_source": "cv", "mine": [11, 12, 21, 22], "picked": [11, 12, 21, 22]});
    let answer = asked(&req, pool()).unwrap();
    let detail = |id: i64| {
        let c = card(&answer, id).components.iter().find(|c| c.key == "congestion").unwrap();
        (c.value, c.detail.clone())
    };
    // a third pitcher has two seats to share with them
    assert_eq!(detail(23), (0.0, "pitchers take turns in the lineup, so he benches nobody".to_string()));
    // 1B and UTIL are taken, and each of the three plays 100 days of 140: he sits when both others play
    let third = of(&answer, 13);
    let sits = third.over.unwrap() - third.room_score.unwrap();
    assert!((sits - 360.0 * 100.0 / 140.0).abs() < 1.0, "{third:?}");
    // and the catcher has a seat
    assert_eq!(detail(1).0, 0.0);
}

#[test]
fn one_who_hits_and_pitches_is_one_player_worth_both() {
    let mut seasons = pool();
    // he pitches as well as the best of them and hits like a bench bat
    seasons.extend([bat(99, "DH", 150.0), arm(99, 350.0)]);
    let mut who = people();
    who.push((99, "DH", &["DH", "UTIL", "P", "SP", "BE", "IR"]));
    let answer = asked(&room(&who), seasons).unwrap();
    assert_eq!(answer.players.iter().filter(|p| p.player_id == 99).count(), 1);
    let him = of(&answer, 99);
    assert_eq!((him.cv_rank, him.season_value), (1, 500.0));
    // against the pitchers, of whom he is one of the four who start: the fourth of the others is out
    assert_eq!(him.over, Some(500.0 - 290.0));
}

#[test]
fn one_who_hits_and_pitches_is_measured_where_he_is_further_over_the_last_starter() {
    // he is worth a little more on the mound than at bat, and there is a good pitcher left over and no good hitter
    let seasons = vec![bat(1, "1B", 10.0), arm(21, 99.0), bat(99, "DH", 90.0), arm(99, 100.0)];
    let who = [(1, "1B", FIRST), (21, "SP", THROWS), (99, "DH", &["DH", "UTIL", "P", "SP", "BE", "IR"][..])];
    let mut req = room(&who);
    req["league"]["league_size"] = json!(1);
    req["league"]["roster_slots"] = json!([["UTIL", 1], ["P", 1], ["BE", 1]]);
    let answer = asked(&req, seasons).unwrap();
    assert_eq!((of(&answer, 99).season_value, of(&answer, 99).over), (190.0, Some(180.0)));
    // and nobody is left over on the mound now
    assert_eq!(of(&answer, 21).over, Some(99.0));
}

#[test]
fn a_bench_by_another_name_is_a_bench() {
    let board = |bench: &str| {
        let mut req = room(&people());
        req["room"] = json!({"rank_source": "cv", "mine": [11, 12, 1], "picked": [11, 12, 1]});
        let slots = req["league"]["roster_slots"].as_array_mut().unwrap();
        slots.iter_mut().filter(|s| s[0] == "BE").for_each(|s| s[0] = json!(bench));
        let answer = asked(&req, pool()).unwrap();
        let score = |p: &PlayerOut| (p.player_id, p.over, p.room_score);
        answer.players.iter().map(score).collect::<Vec<_>>()
    };
    assert_eq!(board("BN"), board("BE"));
}

#[test]
fn a_league_that_pays_a_position_its_own_way_is_valued_so() {
    let mut req = room(&people());
    req["league"]["position_weights"] = json!({"C": {"r": 2.0}});
    let answer = asked(&req, pool()).unwrap();
    assert_eq!((of(&answer, 1).season_value, of(&answer, 11).season_value), (600.0, 400.0));
}

/// Thirty starters and thirty who save games, none better than another at the other's work, and hitters to bat.
fn two_staffs() -> (Vec<Person>, Vec<SeasonLine>) {
    let (mut who, mut seasons) = (people(), pool());
    seasons.retain(|s| s.kind == HITTER);
    for i in 0..30 {
        let less = i as f64 / 60.0;
        who.extend([(100 + i, "SP", THROWS), (200 + i, "RP", THROWS)]);
        seasons.push(season(100 + i, PITCHER, "SP", 30.0, &[("k", 7.0 - 4.0 * less), ("outs", 18.0), ("er", 2.0)]));
        let saves = [("k", 1.2), ("outs", 3.0), ("er", 0.3), ("sv", 0.6 - less)];
        seasons.push(season(200 + i, PITCHER, "RP", 60.0, &saves));
    }
    (who, seasons)
}

fn by_category(req: &mut Value) {
    req["league"]["format"] = json!("categories");
    req["league"]["categories"] = json!([
        {"key": "r", "label": "R"}, {"key": "k", "label": "K"}, {"key": "sv", "label": "SV"},
        {"key": "era", "label": "ERA", "higher_is_better": false, "numerator": "er", "denominator": "outs", "per": 27.0}
    ]);
}

#[test]
fn starters_and_closers_are_measured_against_a_staff_of_both() {
    let (who, seasons) = two_staffs();
    let mut req = room(&who);
    by_category(&mut req);
    req["league"]["league_size"] = json!(8);
    let answer = asked(&req, seasons).unwrap();
    // of the pitchers eight teams would hold, neither kind fills the list, and no category lifts them all
    let held: Vec<&PlayerOut> = answer.players.iter().filter(|p| p.player_id >= 100).take(20).collect();
    let closers = held.iter().filter(|p| p.player_id >= 200).count();
    assert!((5..=15).contains(&closers), "{closers} of 20 close");
    for key in ["k", "sv"] {
        let mean = held.iter().map(|p| p.category_z.as_ref().unwrap()[key]).sum::<f64>() / held.len() as f64;
        assert!(mean.abs() < 0.35, "{key}: {mean}");
    }
    // his season's strikeouts and his ERA; nothing of a hitter's
    let best = of(&answer, 100).categories.as_ref().unwrap();
    assert_eq!(best.keys().collect::<Vec<_>>(), ["era", "k", "sv"]);
    assert_eq!((best["k"], best["era"]), (Some(210.0), Some(3.0)));
    assert_eq!(of(&answer, 1).categories.as_ref().unwrap(), &BTreeMap::from([("r".to_string(), Some(300.0))]));
}

#[test]
fn a_team_short_of_pitchers_is_behind_in_what_they_bring() {
    let (who, seasons) = two_staffs();
    let mut req = room(&who);
    by_category(&mut req);
    req["league"]["league_size"] = json!(8);
    req["room"] = json!({"rank_source": "cv", "mine": [11, 12, 1], "picked": [11, 12, 1], "punts": ["sv"]});
    let answer = asked(&req, seasons).unwrap();
    let needs = answer.fit.as_ref().unwrap();
    let need = |key: &str| needs.needs.iter().find(|n| n.key == key).unwrap();
    // three hitters hold no strikeout: that is behind, not average
    assert!(need("r").need < 0.0 && need("k").need > 0.0, "{needs:?}");
    assert_eq!((need("k").mine, need("sv").punted), (0.0, true));
    // with saves given up, a closer is worth less here than on anybody's board
    let (closer, starter) = (of(&answer, 200), of(&answer, 100));
    assert!(closer.room_rank > starter.room_rank, "{closer:?}\n{starter:?}");
}

#[test]
fn who_brings_what_a_team_lacks_moves_up_even_when_he_is_below_average_in_it() {
    let (who, seasons) = two_staffs();
    let mut req = room(&who);
    by_category(&mut req);
    req["league"]["league_size"] = json!(8);
    req["room"] = json!({"rank_source": "cv", "mine": [11, 12, 1], "picked": [11, 12, 1]});
    let answer = asked(&req, seasons).unwrap();
    let lacks = answer.fit.as_ref().unwrap().needs.iter().find(|n| n.key == "k").unwrap().need;
    // a closer has fewer strikeouts than the average pitcher of the league, and more than a team without any
    let few = |p: &&PlayerOut| p.player_id >= 200 && p.category_z.as_ref().unwrap()["k"] < 0.0;
    let below: Vec<&PlayerOut> = answer.players.iter().filter(few).collect();
    assert!(lacks > 0.0 && below.len() == 30, "{lacks} {}", below.len());
    assert!(below.iter().all(|p| p.fit_value.unwrap() > p.value), "{below:?}");
    // and the list for this team is still one of hitters and pitchers, each over his own last starter
    let first: Vec<i64> = {
        let mut ranked: Vec<(usize, i64)> =
            answer.players.iter().filter_map(|p| Some((p.fit_rank?, p.player_id))).collect();
        ranked.sort();
        ranked.into_iter().take(20).map(|(_, id)| id).collect()
    };
    assert!(first.iter().any(|id| *id < 100) && first.iter().any(|id| *id >= 100), "{first:?}");
}

#[test]
fn a_day_of_two_games_is_two_of_his_games() {
    let worth = |days: Value| {
        let mut req = room(&people());
        req["calendar"] = json!([{"number": 1, "start": "2027-03-29", "days": days}]);
        let mut seasons = pool();
        seasons.iter_mut().find(|s| s.player_id == 11).unwrap().games = 4.0;
        of(&asked(&req, seasons).unwrap(), 11).season_value
    };
    let one = ["SD"];
    let (single, double) = (worth(json!([one, one, one])), worth(json!([one, one, ["SD", "SD"]])));
    assert!((double / single - 4.0 / 3.0).abs() < 1e-6, "{single} {double}");
}

#[test]
fn every_seat_of_a_mock_drafts_a_team_that_can_start() {
    let req = json!({
        "sport": "mlb", "session_id": 7,
        "turns": (0..12).map(|i| json!({"overall_pick": i + 1, "seat": 1 + (i + i / 2) % 2})).collect::<Vec<_>>(),
        "roster_slots": [["C", 1], ["1B", 1], ["UTIL", 1], ["P", 2], ["BE", 1], ["IR", 1]],
        "people": room(&people())["people"],
        // the crowd has every catcher last
        "candidates": people().iter().map(|(id, _, _)| json!({
            "player_id": id, "order_key": if *id < 10 { 100 + id } else { *id }
        })).collect::<Vec<_>>()
    });
    let played = |req: &Value| {
        let req: MockRequest = serde_json::from_value(req.clone()).unwrap();
        let answer = simulate(&req, None).unwrap();
        assert!(answer.stopped.is_none());
        let seat: BTreeMap<i64, i64> = req.turns.iter().map(|t| (t.overall_pick, t.seat.unwrap())).collect();
        let mut teams: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
        answer.picks.iter().for_each(|p| teams.entry(seat[&p.overall_pick]).or_default().push(p.player_id));
        teams
    };
    for (seat, team) in played(&req) {
        let of = |ids: std::ops::Range<i64>| team.iter().filter(|id| ids.contains(id)).count();
        assert!(of(1..10) >= 1 && of(11..20) >= 1 && of(21..30) >= 2, "seat {seat}: {team:?}");
    }
    // no lineup has so many slots
    let mut endless = req.clone();
    endless["roster_slots"] = json!(vec![json!(["P", 64]); 1000]);
    assert!(simulate(&serde_json::from_value(endless).unwrap(), None).is_err());
    // in basketball a seat goes by its place in the queue alone
    let mut basketball = req.clone();
    basketball["sport"] = json!("nba");
    assert!(played(&basketball).values().flatten().all(|id| *id > 10));
}

#[test]
fn a_recap_judges_a_pick_by_what_it_is_over_the_last_starter() {
    let pick = |n: i64, slot: i64, id: i64| json!({"overall_pick": n, "slot": slot, "player_id": id});
    let req = json!({"board": room(&people()), "picks": [pick(1, 1, 1), pick(2, 2, 11), pick(3, 2, 18)]});
    let req: RecapRequest = serde_json::from_value(req).unwrap();
    let answer = recap(&req, Some(&live(pool()))).unwrap();
    let values: Vec<_> = answer.picks.iter().map(|p| (p.value, p.value_over_slot)).collect();
    // the eighth first baseman went third, where a pitcher of 80 over the last one was left
    assert_eq!(values, [(Some(100.0), Some(0.0)), (Some(80.0), Some(0.0)), (Some(-60.0), Some(-140.0))]);
    assert_eq!(answer.seats[0].grade, Some("A"));
    assert_eq!(answer.standings[1].season_value, Some(660.0));
}

#[test]
fn a_board_that_makes_no_sense_is_refused() {
    let refused = |change: &dyn Fn(&mut Value), seasons: Vec<SeasonLine>| {
        let mut req = room(&people());
        change(&mut req);
        asked(&req, seasons).unwrap_err().message
    };
    let sent = json!([{"player_id": 1, "line": {"pts": 20.0}, "source": "projection"}]);
    assert!(refused(&|r| r["players"] = sent.clone(), pool()).contains("send none"));
    assert!(refused(&|_| (), Vec::new()).contains("nobody's 2027 season is projected"));
    // what baseball has, and basketball does not
    let basketball = |change: &dyn Fn(&mut Value)| {
        let mut req = room(&people());
        req["sport"] = json!("nba");
        req["players"] = sent.clone();
        req["league"]["weights"] = json!([["pts", 1.0]]);
        req["league"]["default_weights"] = json!([["pts", 1.0]]);
        req["league"]["roster_slots"] = json!([["UT", 5]]);
        change(&mut req);
        let req: DraftRequest = serde_json::from_value(req).unwrap();
        board(&req, None)
    };
    assert!(basketball(&|r| r["league"]["position_weights"] = json!({"C": {"reb": 2.0}})).is_err());
    let per = json!([{"key": "fg_pct", "numerator": "fgm", "denominator": "fga", "per": 2.0}]);
    let odd = basketball(&|r| {
        r["league"]["format"] = json!("categories");
        r["league"]["categories"] = per.clone();
    });
    assert!(odd.unwrap_err().message.contains("makes over attempts"));
    // and its board says nothing of a last starter
    let plain = serde_json::to_value(basketball(&|_| ()).unwrap()).unwrap();
    assert!(plain["players"][0].get("over").is_none(), "{plain}");
}
