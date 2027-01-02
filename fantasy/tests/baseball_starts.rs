//! Who pitches when: a baseball league's week on the desk, where a starter has a game only on his turn, and the
//! league limits how many starts a side makes in it.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::NaiveDate;
use fantasy::desk::market::Strip;
use fantasy::desk::pool::{answer, PoolAnswer, PoolRequest};
use fantasy::desk::view::{view, DeskRequest, DeskView, TrayAdd};
use fantasy::price::{ByKind, Night, NightLine, Pricer, Projected, Scoring, Source};
use fantasy::stream::{season_prices, NightAs, SeasonRequest};
use fantasy::terminal::read::{answer as read, ReadAnswer, ReadRequest};
use fantasy::week::grid::{CellState, CellTag, GridCell};
use fantasy::week::source::PerSide;
use serde_json::{json, Value};

const HITTER: usize = 0;
const PITCHER: usize = 1;

const SS: i64 = 4;
const P: i64 = 13;
const BE: i64 = 16;

/// Yours: a shortstop, a closer, and three who start; the opponent's: a shortstop and one who starts.
const BAT: i64 = 1;
const CLOSER: i64 = 2;
const ACE: i64 = 3;
const SECOND: i64 = 4;
const THIRD: i64 = 5;
const THEIR_BAT: i64 = 11;
const THEIR_ACE: i64 = 12;
/// Who bats every day and pitches too; in a week only where a test adds him.
const BOTH: i64 = 6;
/// Who bats better than he does, in the same slot; in a week only where a test adds him.
const SLUGGER: i64 = 7;

/// Monday 7 June 2027, and today: Tuesday.
const TODAY: usize = 1;
const DAYS: usize = 7;

fn on(day: usize) -> NaiveDate {
    NaiveDate::from_ymd_opt(2027, 6, 7 + day as u32).unwrap()
}

/// What a start is worth, and the chance of one, by who and which day.
struct Turns(HashMap<(i64, usize), (f64, f64)>);

impl Turns {
    fn day(&self, id: i64, day: NaiveDate) -> ByKind {
        let night = |kind, value, chance| ByKind::default().and(kind, Night { value, chance });
        let turn = || (0..DAYS).find(|&d| on(d) == day).and_then(|d| self.0.get(&(id, d)));
        match id {
            BAT | THEIR_BAT => night(HITTER, 4.0, 0.5),
            SLUGGER => night(HITTER, 8.0, 1.0),
            CLOSER => night(PITCHER, 4.0, 0.5),
            BOTH => {
                let bats = night(HITTER, 6.0, 0.9);
                turn().map_or(bats, |&(value, chance)| bats.and(PITCHER, Night { value, chance }))
            }
            _ => turn().map_or_else(ByKind::default, |&(value, chance)| night(PITCHER, value, chance)),
        }
    }
}

impl Source for Turns {
    fn known_from(&self) -> NaiveDate {
        on(0)
    }
    fn team_nights(&self, _team: &str) -> &[NaiveDate] {
        static WEEK: LazyLock<Vec<NaiveDate>> = LazyLock::new(|| (0..DAYS).map(on).collect());
        &WEEK
    }
    fn teams(&self) -> Vec<&str> {
        Vec::new()
    }
    fn stats(&self) -> Vec<&'static str> {
        vec!["h", "k", "outs", "gs"]
    }
    fn pricer(&self, _scoring: &Scoring) -> Box<dyn Pricer + '_> {
        Box::new(Worth(self))
    }
    fn line_on(&self, id: i64, day: NaiveDate, kind: usize) -> Option<NightLine> {
        let night = self.day(id, day).in_kind(kind)?;
        let line = match id {
            BAT | THEIR_BAT | SLUGGER => [("h", 1.0), ("gs", 0.0)],
            CLOSER => [("outs", 3.0), ("gs", 0.0)],
            BOTH if kind == HITTER => [("h", 1.0), ("gs", 0.0)],
            _ => [("outs", 18.0), ("gs", 1.0)],
        };
        let line = line.into_iter().chain([("k", night.value)]).collect();
        Some(NightLine { line, chance: night.chance })
    }
    fn knows(&self, _id: i64, _day: NaiveDate) -> bool {
        true
    }
}

struct Worth<'a>(&'a Turns);

impl Pricer for Worth<'_> {
    fn player(&self, id: i64) -> Option<Projected<'_>> {
        Some(Projected { team: Some("LAD".into()), on: Box::new(move |day| self.0.day(id, day)), per_game: 0.0 })
    }
}

/// The ace goes today and on Sunday, the second on Thursday, the third on Saturday; on Friday the ace may be up early,
/// which nobody would count on. Theirs goes on Wednesday.
fn turns() -> Turns {
    Turns(HashMap::from([
        ((ACE, 1), (20.0, 1.0)),
        ((ACE, 4), (20.0, 0.02)),
        ((ACE, 6), (20.0, 0.9)),
        ((SECOND, 3), (10.0, 0.9)),
        ((THIRD, 5), (15.0, 0.8)),
        ((THEIR_ACE, 2), (18.0, 0.9)),
    ]))
}

fn week(slots: &[(i64, i64)]) -> Value {
    let yours = [BAT, CLOSER, ACE, SECOND, THIRD];
    let theirs = [THEIR_BAT, THEIR_ACE];
    let hits = |id: i64| id == BAT || id == THEIR_BAT;
    let slot_of = |id: i64| {
        let set = slots.iter().find(|(p, _)| *p == id).map(|(_, slot)| *slot);
        set.unwrap_or(if hits(id) { SS } else { P })
    };
    let position = |id: i64| if hits(id) { "SS" } else { "SP" };
    let player = |id: i64| {
        json!({"player_id": id, "nba_player_id": id, "name": format!("Player {id}"), "team": "LAD",
               "position": position(id), "lineup_slot_id": slot_of(id)})
    };
    let with = |mut player: Value, more: Value| {
        player.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        player
    };
    let entry = |id: i64, day: usize| {
        let game = json!({"has_game": true, "opponent": "vs BOS", "game_time_et": "19:10"});
        with(player(id), if day == 0 { json!({"had_game": false}) } else { game })
    };
    let day = |i: usize| {
        let kind = ["past", "today", "future"][i.min(2)];
        let roster = |ids: &[i64]| json!({"roster": ids.iter().map(|&id| entry(id, i)).collect::<Vec<_>>(), "roster_source": "snapshot"});
        json!({"date": on(i).to_string(), "day_type": kind, "day_of_week": "Day", "day_index": i,
               "your_team": roster(&yours), "opponent_team": roster(&theirs)})
    };
    let board = |i: usize| {
        let eligible = |id: i64| if hits(id) { [SS, BE] } else { [P, BE] };
        let on_board = |id: i64| json!({"eligible_slot_ids": eligible(id), "has_game_today": i > 0, "avg_points": 9.0});
        let spots = [(SS, "SS", 1), (P, "P", 2), (BE, "BE", 4)];
        let spots = spots.map(|(id, name, count)| json!({"slot_id": id, "slot": name, "count": count}));
        json!({"sport": "mlb", "nba_date": on(i).to_string(), "scoring_period_id": 75 + i, "can_write": true,
               "slots": spots, "players": yours.map(|id| with(player(id), on_board(id)))})
    };
    let side = |ids: &[i64]| {
        let name = |id: i64| match slot_of(id) {
            SS => "SS",
            P => "P",
            _ => "BE",
        };
        let more = |id: i64| {
            json!({"lineup_slot": name(id), "avg_points": 9.0, "opponent": "vs BOS",
                                    "game_time_et": "19:10"})
        };
        let roster: Vec<Value> = ids.iter().map(|&id| with(player(id), more(id))).collect();
        json!({"team_name": "Team", "current_score": 0.0, "roster": roster})
    };
    json!({
        "week": {
            "week": {"sport": "mlb", "matchup_period": 9, "days": (0..DAYS).map(day).collect::<Vec<_>>()},
            "live": {"sport": "mlb", "your_team": side(&yours), "opponent_team": side(&theirs),
                     "scoring_format": "points"},
            "boards": (0..DAYS).map(board).collect::<Vec<_>>(),
            "today_day": TODAY
        },
        "look": {"matchup": true},
        "desk": {"weights": {"k": 1.0}}
    })
}

/// Your lineup as it stands: the ace and the second start, the closer and the third sit.
const AS_SET: [(i64, i64); 2] = [(CLOSER, BE), (THIRD, BE)];

fn limited(mut req: Value, most: f64, before: f64) -> Value {
    req["week"]["live"]["limit"] = json!({"stat": "gs", "label": "GS", "most": most,
                                          "you": {"before": before, "today": 0.0},
                                          "opponent": {"before": 0.0, "today": 0.0}});
    req
}

fn drawn(req: &Value) -> DeskView {
    drawn_with(req, &turns())
}

fn drawn_with(req: &Value, turns: &Turns) -> DeskView {
    let req: DeskRequest = serde_json::from_value(req.clone()).expect("a request");
    view(&req, Some(turns)).expect("a desk")
}

/// One more player on a side, all week, in `slot`: like `like`, and able to play in `eligible`.
fn joined(mut req: Value, side: &str, like: i64, id: i64, (slot, eligible): (i64, &[i64])) -> Value {
    let add = |roster: &mut Value| {
        let roster = roster.as_array_mut().unwrap();
        let mut one = roster.iter().find(|p| p["player_id"] == like).expect("one like him").clone();
        let called =
            json!({"player_id": id, "nba_player_id": id, "name": format!("Player {id}"), "lineup_slot_id": slot});
        one.as_object_mut().unwrap().extend(called.as_object().unwrap().clone());
        one.as_object_mut().unwrap().remove("lineup_slot");
        if one.get("eligible_slot_ids").is_some() {
            one["eligible_slot_ids"] = json!(eligible);
        }
        roster.push(one);
    };
    let week = &mut req["week"];
    week["week"]["days"].as_array_mut().unwrap().iter_mut().for_each(|day| add(&mut day[side]["roster"]));
    add(&mut week["live"][side]["roster"]);
    if side == "your_team" {
        week["boards"].as_array_mut().unwrap().iter_mut().for_each(|board| add(&mut board["players"]));
    }
    req
}

/// Autoslot pressed for the days after today.
fn autoslotted(mut req: Value) -> DeskView {
    req["act"] = json!({"do": "autoslot", "days": [2, 3, 4, 5, 6]});
    drawn(&req)
}

fn cell(desk: &DeskView, id: i64, day: usize) -> GridCell {
    let seat = desk.grid.lineups.seats[day].iter().flatten().find(|s| s.player_id == id).expect("his seat");
    seat.cell.clone()
}

/// Who is in a pitcher's slot, day by day from today.
fn pitching(desk: &DeskView) -> Vec<Vec<i64>> {
    let rows: Vec<usize> =
        (0..desk.grid.lineups.slots.len()).filter(|&r| desk.grid.lineups.slots[r].slot_id == P).collect();
    let day = |seats: &Vec<Option<fantasy::week::grid::Seat>>| {
        let mut ids: Vec<i64> = rows.iter().filter_map(|&r| seats[r].as_ref()).map(|s| s.player_id).collect();
        ids.sort();
        ids
    };
    desk.grid.lineups.seats[TODAY..].iter().map(day).collect()
}

#[test]
fn a_starter_has_a_game_only_on_his_turn() {
    let desk = drawn(&week(&AS_SET));
    let sunday = cell(&desk, ACE, 6);
    assert_eq!(
        (sunday.state, sunday.value, sunday.starts, sunday.counts),
        (CellState::Upcoming, Some(18.0), Some(0.9), true)
    );
    // a turn that is hardly likely to come isn't his
    for day in 2..6 {
        let rest = cell(&desk, ACE, day);
        assert_eq!(
            (rest.state, rest.value, rest.starts, rest.counts),
            (CellState::Rests, None, None, false),
            "day {day}"
        );
        assert_eq!(rest.opp.as_deref(), Some("vs BOS"));
    }
    // who relieves, and who hits, may play any day
    assert_eq!((cell(&desk, CLOSER, 3).state, cell(&desk, CLOSER, 3).starts), (CellState::Upcoming, None));
    let ahead = |day: usize| (desk.grid.you[day].projected.unwrap(), desk.grid.opp[day].projected.unwrap());
    // the bat's 2 a day, with today's ace, the second's 9 on Thursday and the ace's 18 on Sunday
    assert_eq!(
        [1, 2, 3, 4, 5, 6].map(ahead),
        [(22.0, 2.0), (2.0, 18.2), (11.0, 2.0), (2.0, 2.0), (2.0, 2.0), (20.0, 2.0)]
    );
    assert_eq!(desk.grid.limit, None);
}

#[test]
fn autoslot_starts_each_days_pitchers() {
    let desk = autoslotted(week(&AS_SET));
    // the closer whenever there is room, and whoever's turn it is; a spot nobody takes keeps whom it had
    let by_day = [
        vec![ACE, SECOND],
        vec![CLOSER, ACE],
        vec![CLOSER, SECOND],
        vec![CLOSER, SECOND],
        vec![CLOSER, THIRD],
        vec![CLOSER, ACE],
    ];
    assert_eq!(pitching(&desk), by_day);
    assert_eq!(cell(&desk, THIRD, 5).value, Some(12.0));
}

#[test]
fn a_start_after_the_limit_is_used_up_counts_for_nothing() {
    // two left: the ace's today and the second's on Thursday use them up
    let desk = drawn(&limited(week(&AS_SET), 5.0, 3.0));
    let sunday = cell(&desk, ACE, 6);
    assert_eq!((sunday.state, sunday.tag, sunday.counts), (CellState::Upcoming, Some(CellTag::Limit), false));
    assert_eq!((sunday.value, sunday.starts), (Some(18.0), Some(0.9)));
    assert_eq!(desk.grid.you[6].projected, Some(2.0));
    let limit = desk.grid.limit.as_ref().expect("the league's limit");
    assert_eq!(
        (limit.most, &limit.used, &limit.to_come),
        (5.0, &PerSide { you: 3.0, opp: 0.0 }, &PerSide { you: 2.8, opp: 0.9 })
    );
}

#[test]
fn autoslot_keeps_the_limit_for_the_best_starts() {
    let as_planned = |mut req: Value| {
        req["choices"] = json!({"mode": "best"});
        drawn(&req)
    };
    for desk in [autoslotted(limited(week(&AS_SET), 5.0, 3.0)), as_planned(limited(week(&AS_SET), 5.0, 3.0))] {
        let days = pitching(&desk);
        // today's ace and Sunday's: the second's and the third's are left out
        assert!(days[5].contains(&ACE), "{days:?}");
        assert!(!days[2].contains(&SECOND) && !days[4].contains(&THIRD), "{days:?}");
        assert_eq!(cell(&desk, ACE, 6).tag, None);
        assert!(!cell(&desk, SECOND, 3).counts);
    }
    // one more, and it goes to the better of the two
    let days = pitching(&autoslotted(limited(week(&AS_SET), 6.0, 3.0)));
    assert!(days[4].contains(&THIRD) && !days[2].contains(&SECOND), "{days:?}");
}

#[test]
fn a_start_of_today_comes_out_of_what_is_left() {
    // none left once today's is made, whoever else is lined up
    let days = pitching(&autoslotted(limited(week(&AS_SET), 4.0, 3.0)));
    assert_eq!(days[1..].iter().filter(|day| day.contains(&SECOND) && day.contains(&THIRD)).count(), 0);
    assert!(!days[2].contains(&SECOND) && !days[4].contains(&THIRD) && !days[5].contains(&ACE), "{days:?}");
}

#[test]
fn what_the_asker_says_of_a_day_stands() {
    let mut req = week(&AS_SET);
    let held = json!([{"kind": PITCHER, "value": 30.0, "chance": 0.5, "starts": 0.5}]);
    req["week"]["week"]["days"][4]["your_team"]["roster"][2]["holds"] = held;
    let friday = cell(&drawn(&req), ACE, 4);
    assert_eq!((friday.state, friday.value, friday.starts), (CellState::Upcoming, Some(15.0), Some(0.5)));
}

#[test]
fn a_side_short_of_its_innings_loses_what_the_league_says() {
    let mut req = week(&AS_SET);
    let item = |key: &str| json!({"key": key, "label": key, "you": 0.0, "opp": 0.0, "higher_is_better": true, "is_rate": false});
    req["desk"] = json!({"categories": [{"key": "h"}, {"key": "k"}]});
    let live = &mut req["week"]["live"];
    live["scoring_format"] = json!("categories");
    live["category_comparison"] = json!({"items": [item("h"), item("k")]});
    for side in ["your_team", "opponent_team"] {
        live[side]["categories"] =
            json!({"totals": {"h": 0.0, "k": 0.0}, "raw": {}, "wins": 0, "losses": 0, "ties": 0});
    }
    let record = |req: &Value| {
        let desk = drawn(req);
        let record = desk.matchup.as_ref().unwrap().finish.as_ref().expect("the week's end").record;
        (record.wins, record.losses, record.ties)
    };
    // as many hits, more strikeouts
    assert_eq!(record(&req), (1, 0, 1));
    // your three starts to come are 50 outs, theirs 16
    let least = |least: f64| json!({"stat": "outs", "label": "IP", "least": least, "you": 0.0, "opponent": 0.0, "loses": ["h", "k"]});
    req["week"]["live"]["minimum"] = least(30.0);
    assert_eq!(record(&req), (2, 0, 0));
    let drawn = drawn(&req).grid.minimum.expect("the league's minimum");
    assert_eq!((drawn.least, drawn.so_far.you, drawn.to_come), (30.0, 0.0, PerSide { you: 50.4, opp: 16.2 }));
    req["week"]["live"]["minimum"] = least(60.0);
    assert_eq!(record(&req), (0, 0, 2));
}

#[test]
fn a_better_one_sits_while_the_desk_would_call_the_swap_nothing() {
    // The ace, the second and the third all start on Thursday, for two spots
    let pitch_on_thursday = |third: f64| {
        let turns = HashMap::from([(ACE, 20.0), (SECOND, 10.0), (THIRD, third)]);
        let turns = Turns(turns.into_iter().map(|(id, worth)| ((id, 3), (worth, 1.0))).collect());
        let mut req = week(&AS_SET);
        req["act"] = json!({"do": "autoslot", "days": [3]});
        let req: DeskRequest = serde_json::from_value(req).expect("a request");
        pitching(&view(&req, Some(&turns)).expect("a desk"))[3 - TODAY].clone()
    };
    assert_eq!(pitch_on_thursday(10.04), [ACE, SECOND]);
    assert_eq!(pitch_on_thursday(10.1), [ACE, THIRD]);
}

#[test]
fn the_opponents_starts_are_made_in_pitchers_slots_alone() {
    // Three of theirs start on Wednesday, for two spots, and a hitter's spot is no third: with four starts left and
    // one on Saturday, all that fit are made.
    let (second, third) = (13, 14);
    let turns = [(THEIR_ACE, 2, 18.0), (second, 2, 16.0), (third, 2, 14.0), (second, 5, 12.0)];
    let turns = Turns(turns.map(|(id, day, worth)| ((id, day), (worth, 1.0))).into());
    let mut req = limited(week(&AS_SET), 3.0, 0.0);
    req["choices"] = json!({"mode": "best"});
    for id in [second, third] {
        req = joined(req, "opponent_team", THEIR_ACE, id, (P, &[P, BE]));
    }
    let desk = drawn_with(&req, &turns);
    let ahead = |day: usize| desk.grid.opp[day].projected.unwrap();
    assert_eq!((ahead(2), ahead(5)), (36.0, 14.0));
}

#[test]
fn the_opponents_bats_on_the_day_his_start_is_kept() {
    // One start in the week, and Saturday's is the better one: on Wednesday he bats.
    let turns = Turns(HashMap::from([((BOTH, 2), (10.0, 0.9)), ((THEIR_ACE, 5), (18.0, 1.0))]));
    let ahead = |most: f64| {
        let req = joined(week(&AS_SET), "opponent_team", THEIR_BAT, BOTH, (BE, &[SS, P, BE]));
        let mut req = limited(req, most, 0.0);
        req["choices"] = json!({"mode": "best"});
        let desk = drawn_with(&req, &turns);
        [2, 5].map(|day| desk.grid.opp[day].projected.unwrap())
    };
    assert_eq!(ahead(1.0), [5.4, 18.0 + 5.4]);
    // With starts to spare he makes it, and the other one bats.
    assert_eq!(ahead(3.0), [9.0 + 2.0, 18.0 + 5.4]);
}

#[test]
fn a_day_you_set_yourself_stands_as_you_left_it() {
    // One start is left after today's. Sunday's ace would be the best of them, but you have sat him.
    let req = |sunday: Value| {
        let mut req = limited(week(&AS_SET), 5.0, 3.0);
        req["choices"] = json!({"staged": {"6": sunday}, "held": [6]});
        req["act"] = json!({"do": "autoslot", "days": [3, 5]});
        req
    };
    let as_it_was = json!({ACE.to_string(): P, SECOND.to_string(): P, CLOSER.to_string(): BE});
    let days = pitching(&drawn(&req(as_it_was)));
    assert!(days[5].contains(&ACE) && !days[2].contains(&SECOND) && !days[4].contains(&THIRD), "{days:?}");
    let sat = json!({ACE.to_string(): BE, CLOSER.to_string(): P, SECOND.to_string(): P});
    let days = pitching(&drawn(&req(sat)));
    assert!(!days[5].contains(&ACE) && !days[2].contains(&SECOND) && days[4].contains(&THIRD), "{days:?}");
}

/// A week with one more of yours, who bats and pitches, on the bench. He may start on Thursday.
fn with_both() -> (Value, Turns) {
    let mut turns = turns();
    turns.0.insert((BOTH, 3), (8.0, 0.9));
    (joined(week(&AS_SET), "your_team", BAT, BOTH, (BE, &[SS, P, BE])), turns)
}

#[test]
fn one_who_pitches_and_bats_bats_where_the_pitchers_are_better() {
    let (mut req, mut turns) = with_both();
    // His start is worth more than his bat, and two others start that day for more.
    for (id, worth) in [(SECOND, 10.0), (THIRD, 15.0)] {
        turns.0.insert((id, 3), (worth, 0.9));
    }
    req["act"] = json!({"do": "autoslot", "days": [3, 4]});
    let desk = drawn_with(&req, &turns);
    assert_eq!(pitching(&desk)[3 - TODAY], [SECOND, THIRD]);
    let seat = |day: usize| cell(&desk, BOTH, day);
    let bats: Vec<i64> = (3..5)
        .flat_map(|day| {
            let rows = desk.grid.lineups.slots.iter().zip(&desk.grid.lineups.seats[day]);
            rows.filter(|(slot, _)| slot.slot_id == SS).filter_map(|(_, seat)| Some(seat.as_ref()?.player_id))
        })
        .collect();
    assert_eq!(bats, [BOTH, BOTH]);
    assert_eq!((seat(3).value, seat(3).starts), (Some(5.4), None));
}

/// All of yours who only pitch on the bench, so a pitcher's slot is open on a day nobody of them pitches.
const NOBODY_PITCHES: [(i64, i64); 4] = [(CLOSER, BE), (ACE, BE), (SECOND, BE), (THIRD, BE)];

/// His start is on Wednesday, for `worth`, and a better hitter has the only slot he could bat in. He is in `slot`.
fn crowded_out(slot: i64, worth: f64) -> (Value, Turns) {
    let mut turns = turns();
    turns.0.insert((BOTH, 2), (worth, 0.9));
    let req = joined(week(&NOBODY_PITCHES), "your_team", BAT, SLUGGER, (BE, &[SS, BE]));
    (joined(req, "your_team", BAT, BOTH, (slot, &[SS, P, BE])), turns)
}

#[test]
fn a_bat_keeps_his_slot_when_an_open_one_is_filled() {
    // Nobody but the closer pitches on Friday, and your shortstop has no game. He may have a spot for the looks of it,
    // but not by sending the one who bats to a pitcher's.
    let (mut req, turns) = (joined(week(&NOBODY_PITCHES), "your_team", BAT, BOTH, (BE, &[SS, P, BE])), turns());
    req["week"]["week"]["days"][4]["your_team"]["roster"][0]["has_game"] = json!(false);
    req["act"] = json!({"do": "autoslot", "days": [4]});
    let desk = drawn_with(&req, &turns);
    assert_eq!(cell(&desk, BOTH, 4).value, Some(5.4));
    assert!(!pitching(&desk)[4 - TODAY].contains(&BOTH), "{:?}", pitching(&desk));
}

#[test]
fn a_start_worth_less_than_his_bat_takes_nobodys_place_under_the_limit() {
    let wednesday = |most: f64| {
        let (req, turns) = crowded_out(BE, 5.0);
        let mut req = limited(req, most, 3.0);
        req["act"] = json!({"do": "autoslot", "days": [2, 3, 4, 5, 6]});
        pitching(&drawn_with(&req, &turns))[2 - TODAY].clone()
    };
    // One start is left, which Sunday's ace needs. With starts to spare he pitches.
    assert!(!wednesday(4.0).contains(&BOTH));
    assert!(wednesday(12.0).contains(&BOTH));
}

#[test]
fn one_whose_start_is_kept_doesnt_stay_where_he_would_make_it() {
    let (req, turns) = crowded_out(P, 9.0);
    let mut req = limited(req, 4.0, 3.0);
    req["act"] = json!({"do": "autoslot", "days": [2, 3, 4, 5, 6]});
    let days = pitching(&drawn_with(&req, &turns));
    assert!(!days[2 - TODAY].contains(&BOTH) && days[6 - TODAY].contains(&ACE), "{days:?}");
}

#[test]
fn one_who_has_batted_isnt_pitching_for_that() {
    // He is in a pitcher's slot today, and it is hardly likely that he pitches.
    let (mut req, mut turns) = with_both();
    turns.0.insert((BOTH, TODAY), (20.0, 0.02));
    let week = &mut req["week"];
    for roster in ["/week/days/1/your_team/roster", "/live/your_team/roster", "/boards/1/players"] {
        for p in week.pointer_mut(roster).unwrap().as_array_mut().unwrap() {
            if p["player_id"] == BOTH {
                p["lineup_slot_id"] = json!(P);
                p["lineup_slot"] = json!("P");
            } else if p["player_id"] == SECOND {
                p["lineup_slot_id"] = json!(BE);
                p["lineup_slot"] = json!("BE");
            }
        }
    }
    let mut projected = |line: Value| {
        let roster = req["week"]["live"]["your_team"]["roster"].as_array_mut().unwrap();
        let him = roster.iter_mut().find(|p| p["player_id"] == BOTH).unwrap();
        him["live"] = json!({"game_status": 2, "period": 1, "live_fpts": 0.0, "stats": line});
        drawn_with(&req, &turns).grid.you[TODAY].projected
    };
    // the ace's start and the bat; then, once he faces a batter, what is left of his own too
    assert_eq!(projected(json!({"pa": 1.0, "ab": 1.0})), Some(22.0));
    assert_eq!(projected(json!({"tbf": 3.0, "outs": 3.0, "p_g": 1.0})), Some(40.9));
}

#[test]
fn one_who_is_out_saves_nobody_a_start() {
    // One start is left after today's, and Sunday's ace would be the best of them. He is out, and nothing says he
    // is back by then.
    let mut req = limited(week(&AS_SET), 5.0, 3.0);
    for day in 2..DAYS {
        req["week"]["boards"][day]["players"][2]["injury_status"] = json!("OUT");
    }
    let days = pitching(&autoslotted(req));
    assert!(days[4].contains(&THIRD) && !days[2].contains(&SECOND) && !days[5].contains(&ACE), "{days:?}");
}

#[test]
fn one_back_from_the_injured_list_takes_his_part_of_the_limit() {
    // The ace is on the injured list as ESPN has the days ahead, and is taken off it tomorrow: the one start that is
    // left after today's is still best kept for him.
    let il = 17;
    let mut req = limited(week(&AS_SET), 5.0, 3.0);
    for day in 2..DAYS {
        let board = &mut req["week"]["boards"][day];
        board["players"][2]["lineup_slot_id"] = json!(il);
        board["slots"].as_array_mut().unwrap().push(json!({"slot_id": il, "slot": "IL", "count": 1}));
    }
    req["choices"] = json!({"staged": {"2": {ACE.to_string(): BE}}});
    req["act"] = json!({"do": "autoslot", "days": [3, 4, 5, 6]});
    let days = pitching(&drawn(&req));
    assert!(days[5].contains(&ACE) && !days[2].contains(&SECOND) && !days[4].contains(&THIRD), "{days:?}");
}

/// The opponent, or you, with the whole limit used up before today.
fn used_up(mut req: Value) -> Value {
    for side in ["you", "opponent"] {
        req["week"]["live"]["limit"][side]["before"] = json!(5.0);
    }
    req
}

#[test]
fn the_duel_leaves_out_the_opponents_starts_past_the_limit() {
    let counts = |req: &Value| {
        let desk = drawn(req);
        let rows = &desk.matchup.as_ref().unwrap().days[2].rows;
        let theirs = rows.iter().filter_map(|row| row.opp.as_ref());
        theirs.map(|f| (f.id, f.counts)).collect::<HashMap<_, _>>()
    };
    let req = limited(week(&AS_SET), 5.0, 0.0);
    assert_eq!(counts(&req), HashMap::from([(THEIR_BAT, true), (THEIR_ACE, true)]));
    assert_eq!(counts(&used_up(req)), HashMap::from([(THEIR_BAT, true), (THEIR_ACE, false)]));
}

#[test]
fn a_start_past_the_limit_adds_nothing_once_it_is_under_way() {
    // Your ace has pitched three of nine innings: a start worth 20 has two thirds of it to come, or nothing.
    let projected = |mut req: Value| {
        req["week"]["live"]["your_team"]["roster"][2]["live"] = json!({
            "game_status": 2, "period": 4, "live_fpts": 0.0, "stats": {"tbf": 12.0, "outs": 9.0, "p_g": 1.0, "gs": 1.0}});
        drawn(&req).grid.you[TODAY].projected.unwrap()
    };
    let req = limited(week(&AS_SET), 5.0, 0.0);
    let whole = projected(req.clone());
    assert!(whole > 10.0, "{whole}");
    assert_eq!(projected(used_up(req)), 2.0);
}

/// A free agent whose team plays every day from tomorrow.
fn free_agent(id: i64, position: &str) -> Value {
    json!({"player_id": id, "nba_player_id": id, "name": format!("Player {id}"), "team": "LAD",
           "valid_positions": [position], "avg_points_season": 9.0, "game_days": [2, 3, 4, 5, 6]})
}

/// The market's answer on a week, for some free agents.
fn market(mut req: Value, pool: &[Value], ask: Value, turns: &Turns) -> PoolAnswer {
    (req["pool"], req["ask"]) = (json!(pool), ask);
    let req: PoolRequest = serde_json::from_value(req).expect("an ask");
    answer(&req, Some(turns)).expect("the market")
}

/// Who starts on Thursday and, less likely, on Sunday.
const ARM: i64 = 21;

fn with_arm() -> Turns {
    let mut turns = turns();
    turns.0.extend([((ARM, 3), (30.0, 0.8)), ((ARM, 4), (30.0, 0.01)), ((ARM, 6), (20.0, 0.4))]);
    turns
}

#[test]
fn a_free_agent_is_counted_in_starts_and_not_in_his_teams_games() {
    let pool = [free_agent(ARM, "SP"), free_agent(SLUGGER, "SS")];
    let list = |ask: Value| market(week(&AS_SET), &pool, ask, &with_arm());
    let all = list(json!({"ask": "week"}));
    let row = |all: &PoolAnswer, id: i64| all.rows.iter().find(|r| r.player == id).cloned();
    let (arm, bat) = (row(&all, ARM).unwrap(), row(&all, SLUGGER).unwrap());

    let his = arm.turns.expect("his turns");
    assert!((his.games - 1.2).abs() < 1e-9 && (his.starts - 1.2).abs() < 1e-9, "{his:?}");
    assert_eq!(his.days, [0.0, 0.0, 0.0, 0.8, 0.0, 0.0, 0.4]);
    // (30 x 0.8 + 20 x 0.4) / 1.2: what a start of his is worth
    assert!((arm.worth.value - 32.0 / 1.2).abs() < 1e-9 && arm.worth.live, "{:?}", arm.worth);
    // the second has Thursday, and Sunday is the ace's with a spot beside him
    use Strip::{Busy, None as Rests, Open};
    assert_eq!(arm.strip, [Rests, Rests, Rests, Open, Rests, Rests, Open]);

    let his = bat.turns.expect("his games");
    assert_eq!((his.games, his.starts), (5.0, 0.0));
    assert_eq!(bat.worth.value, 8.0);
    // the shortstop plays every day, and an open spot for a pitcher is none for him
    assert_eq!(bat.strip, [Rests, Rests, Busy, Busy, Busy, Busy, Busy]);
    assert_eq!(all.open_by_kind[2..], [[0, 2], [0, 1], [0, 2], [0, 2], [0, 1]]);
    assert_eq!(all.open[2..], [2, 1, 2, 2, 1]);

    // a day's list has who plays that day
    let on = |day: usize| list(json!({"ask": "day", "day": day}));
    assert_eq!(row(&on(3), ARM).map(|r| r.worth.value), Some(30.0));
    assert!(row(&on(5), ARM).is_none() && row(&on(5), SLUGGER).is_some());
}

#[test]
fn what_the_asker_says_of_a_free_agents_days_stands() {
    let mut arm = free_agent(ARM, "SP");
    let days = arm["game_days"].as_array().unwrap().len();
    let start = |chance: f64| json!([{"kind": PITCHER, "value": 24.0, "chance": chance, "starts": chance}]);
    arm["holds"] = (0..days).map(|i| start(if i == 1 { 0.5 } else { 0.0 })).collect();
    let day = arm["game_days"][1].as_u64().unwrap() as usize;
    let row = market(week(&AS_SET), &[arm], json!({"ask": "week"}), &with_arm()).rows.remove(0);
    let his = row.turns.expect("his turns");
    assert_eq!((his.games, his.starts, his.days[day]), (0.5, 0.5, 0.5));
    assert_eq!(row.worth.value, 24.0);
}

#[test]
fn the_terminals_list_goes_by_his_starts_too() {
    let mut arm = free_agent(ARM, "SP");
    let start = json!([{"kind": PITCHER, "value": 24.0, "chance": 0.5, "starts": 0.5}]);
    arm["holds"] = json!([[], start, [], [], []]);
    let list = |ask: Value| {
        let mut req = week(&AS_SET);
        (req["pool"], req["ask"]) = (json!([arm]), ask);
        let req: ReadRequest = serde_json::from_value(req).expect("an ask");
        let ReadAnswer::FreeAgents(found) = read(&req).expect("the list") else { panic!("free agents") };
        found.rows.iter().map(|r| (r.worth, r.plays.clone())).collect::<Vec<_>>()
    };
    assert_eq!(list(json!({"what": "free_agents"})), [(24.0, vec![3])]);
    assert_eq!(list(json!({"what": "free_agents", "day": 3})), [(24.0, vec![3])]);
    assert!(list(json!({"what": "free_agents", "day": 5})).is_empty());
}

#[test]
fn a_day_nobody_knows_isnt_one_he_rests() {
    // The asker knows his first two days, and there is no model to ask for the rest.
    let mut arm = free_agent(ARM, "SP");
    arm["live_values"] = json!([12.0, 0.0, 7.0, 7.0, 7.0]);
    arm["holds"] = json!([[{"kind": PITCHER, "value": 24.0, "chance": 0.5, "starts": 0.5}], []]);
    let list = |arm: &Value, ask: Value| {
        let mut req = week(&AS_SET);
        (req["pool"], req["ask"]) = (json!([arm]), ask);
        let req: PoolRequest = serde_json::from_value(req).expect("an ask");
        answer(&req, None).expect("the market").rows
    };
    let on = |arm: &Value, day: usize| list(arm, json!({"ask": "day", "day": day}));
    let his = on(&arm, 5).remove(0);
    assert_eq!((his.worth.value, his.turns.map(|t| t.days)), (7.0, Some(vec![0.0, 0.0, 0.5, 0.0, 1.0, 1.0, 1.0])));
    // once all of them are spoken for, an empty one is a day he rests
    arm["holds"] = json!([arm["holds"][0], [], [], [], []]);
    assert!(on(&arm, 5).is_empty());
    assert_eq!(list(&arm, json!({"ask": "week"})).first().and_then(|r| r.turns.clone()).map(|t| t.games), Some(0.5));
}

/// The tray's line for a pickup in the third's place, made for a day or now.
fn in_the_tray(slots: &[(i64, i64)], from: Option<usize>, turns: &Turns) -> TrayAdd {
    let mut req = week(slots);
    req["desk"]["free_agents"] = json!([free_agent(ARM, "SP")]);
    req["choices"] = json!({"add": {"player": ARM, "drop": THIRD, "from": from}});
    drawn_with(&req, turns).tray.into_iter().find_map(|t| t.add).expect("the pickup")
}

#[test]
fn a_pickup_can_be_scheduled_for_the_days_he_pitches() {
    let tray = in_the_tray(&AS_SET, None, &with_arm());
    assert_eq!(tray.timings.iter().map(|t| t.day).collect::<Vec<_>>(), [None, Some(3), Some(6)]);
    assert_eq!(tray.games, 2);
    assert_eq!(tray.turns.map(|t| (t.starts * 10.0).round()), Some(12.0));
    let sunday = in_the_tray(&AS_SET, Some(6), &with_arm());
    assert_eq!((sunday.games, sunday.turns.map(|t| t.games)), (1, Some(0.4)));
}

#[test]
fn a_scheduled_starter_starts_over_a_pitcher_who_rests() {
    // Both pitchers' slots are taken on Thursday: by the second, who starts, and the ace, who doesn't.
    let tray = in_the_tray(&AS_SET, Some(3), &with_arm());
    assert!(tray.choice && !tray.benched, "{tray:?}");
    assert_eq!(tray.over.map(|p| p.id), Some(ACE));
    // on a day that isn't his he joins the bench, and nobody sits for him
    let tray = in_the_tray(&AS_SET, Some(5), &with_arm());
    assert!(!tray.choice && tray.benched && tray.over.is_none(), "{tray:?}");
}

#[test]
fn a_pickup_is_worth_the_same_on_the_desk_in_the_tray_and_in_the_market() {
    // A free agent who is priced at 9 a game and starts on Saturday alone, for more.
    let arm = 21;
    let mut turns = turns();
    turns.0.insert((arm, 5), (30.0, 0.9));
    let mut req = week(&AS_SET);
    let him = json!({"player_id": arm, "nba_player_id": arm, "name": "Player 21", "team": "LAD", "valid_positions": ["SP"],
                     "avg_points_season": 9.0, "game_days": [2, 3, 4, 5, 6]});
    req["desk"]["free_agents"] = json!([him]);
    req["choices"] = json!({"add": {"player": arm, "drop": THIRD}});
    let desk = drawn_with(&req, &turns);
    let tray = desk.tray.iter().find_map(|t| t.add.as_ref()).expect("the pickup").gain;
    assert_eq!(Some(tray), desk.gains.preview);

    let mut ask = req.clone();
    ask["pool"] = json!([him]);
    ask["choices"] = json!({});
    ask["ask"] = json!({"ask": "drops", "player": arm});
    let ask: PoolRequest = serde_json::from_value(ask).expect("an ask");
    let market = |turns: Option<&Turns>| {
        let drops = answer(&ask, turns.map(|t| t as &dyn Source)).expect("the market").drops;
        drops.into_iter().find(|g| g.drop == Some(THIRD)).expect("the third's place")
    };
    let his = market(Some(&turns));
    assert_eq!((his.week, his.by_day[5]), (tray, 27.0));
    assert!(his.by_day[2] <= 0.0, "{:?}", his.by_day);
    // without the model he would pitch every day he could be seated on
    assert_ne!(market(None).by_day, his.by_day);
}

#[test]
fn a_players_nights_say_what_he_is_on_each() {
    let mut turns = turns();
    turns.0.insert((BOTH, 5), (20.0, 0.9));
    let days: Vec<String> = [0, 1, 3, 5].iter().map(|&d| on(d).to_string()).collect();
    let req: SeasonRequest = serde_json::from_value(json!({
        "sport": "mlb", "today": on(TODAY).to_string(), "weights": {"k": 1.0},
        "players": [BAT, CLOSER, SECOND, BOTH], "days": days,
    }))
    .unwrap();
    let found = season_prices(&req, Some(&turns)).unwrap().players;
    let of = |i: usize| (found[i].nights.clone().unwrap(), found[i].nights_as.clone().unwrap());
    let said = |kind: usize, starts: f64| Some(NightAs { kind: kind as i64, starts });
    let (bats, relieves) = (said(HITTER, 0.0), said(PITCHER, 0.0));
    // yesterday isn't asked of him, nor is a day he rests on
    assert_eq!(of(0), (vec![None, Some(2.0), Some(2.0), Some(2.0)], vec![None, bats, bats, bats]));
    assert_eq!(of(1), (vec![None, Some(2.0), Some(2.0), Some(2.0)], vec![None, relieves, relieves, relieves]));
    assert_eq!(of(2), (vec![None, None, Some(9.0), None], vec![None, None, said(PITCHER, 0.9), None]));
    // who does both is a pitcher on the day he is worth more as one
    assert_eq!(of(3).1, [None, bats, bats, said(PITCHER, 0.9)]);
}
