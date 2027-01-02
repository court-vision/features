//! Who pitches when: a baseball league's week on the desk, where a starter has a game only on his turn, and the
//! league limits how many starts a side makes in it.

use std::collections::HashMap;

use chrono::NaiveDate;
use fantasy::desk::view::{view, DeskRequest, DeskView};
use fantasy::price::{ByKind, Night, NightLine, Pricer, Projected, Scoring, Source};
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
            CLOSER => night(PITCHER, 4.0, 0.5),
            _ => turn().map_or_else(ByKind::default, |&(value, chance)| night(PITCHER, value, chance)),
        }
    }
}

impl Source for Turns {
    fn known_from(&self) -> NaiveDate {
        on(0)
    }
    fn team_nights(&self, _team: &str) -> &[NaiveDate] {
        &[]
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
            BAT | THEIR_BAT => [("h", 1.0), ("gs", 0.0)],
            CLOSER => [("outs", 3.0), ("gs", 0.0)],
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
        Some(Projected { team: None, on: Box::new(move |day| self.0.day(id, day)), per_game: 0.0 })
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
    let req: DeskRequest = serde_json::from_value(req.clone()).expect("a request");
    view(&req, Some(&turns())).expect("a desk")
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
