//! My drafted players in the league's lineup, worked by hand.

use std::collections::BTreeMap;

use fantasy::draft_lineup::{lineup, Drafted, Lineup, Who};
use sport::Sport;

fn league(slots: &[(&str, i64)]) -> Vec<(String, i64)> {
    slots.iter().map(|(s, n)| (s.to_string(), *n)).collect()
}

fn names(slots: &[&str]) -> Vec<String> {
    slots.iter().map(|s| s.to_string()).collect()
}

fn player<'a>(id: i64, value: f64, slots: &'a [String], primary: Option<&'a str>) -> Drafted<'a> {
    let slots = (!slots.is_empty()).then_some(slots);
    Drafted { who: Who { player_id: Some(id), pick: None }, value, slots, primary }
}

/// "PG 1" for a filled slot, "PG -" for an open one.
fn shown(l: &Lineup) -> Vec<String> {
    let id = |w: Who| w.player_id.unwrap_or(-w.pick.unwrap_or(0)).to_string();
    l.seats.iter().map(|s| format!("{} {}", s.slot, s.holder.map_or("-".into(), id))).collect()
}

fn open(l: &Lineup) -> Vec<(&str, usize)> {
    l.open.iter().map(|o| (o.slot.as_str(), o.count)).collect()
}

fn seated(slots: &[(&str, i64)], players: &[Drafted]) -> Lineup {
    lineup(Sport::Nba, &league(slots), &BTreeMap::new(), players)
}

#[test]
fn each_sits_at_his_most_specific_slot_and_the_rest_fall_to_the_bench() {
    let center = names(&["C", "PF/C", "UT"]);
    let big = names(&["PF", "C", "F", "PF/C", "UT"]);
    let guard = names(&["PG", "G", "UT"]);
    let players = [
        player(1, 50.0, &center, None),
        player(2, 40.0, &big, None),
        player(3, 30.0, &guard, None),
        player(4, 20.0, &center, None),
        player(5, 10.0, &center, None),
    ];
    let l = seated(&[("UT", 1), ("BE", 2), ("C", 1), ("PF", 1), ("PG", 1), ("IR", 1)], &players);
    assert_eq!(shown(&l), ["PG 3", "PF 2", "C 1", "UT 4", "BE 5", "BE -"]);
    assert!(l.overflow.is_empty() && l.open.is_empty());
}

#[test]
fn players_move_over_when_that_seats_one_more() {
    // first come first seated would put the second at SF and leave the third out, with PF open
    let wing = names(&["SG", "SF"]);
    let forward = names(&["SF", "PF"]);
    let players = [player(1, 50.0, &wing, None), player(2, 40.0, &forward, None), player(3, 30.0, &wing, None)];
    let l = seated(&[("SG", 1), ("SF", 1), ("PF", 1), ("BE", 1)], &players);
    assert_eq!(shown(&l)[2..], ["PF 2", "BE -"]);
    assert!(l.open.is_empty());
}

#[test]
fn the_best_start_and_whoever_no_slot_is_left_for_is_named() {
    let center = names(&["C"]);
    let players: Vec<Drafted> = (1..=4).map(|i| player(i, i as f64, &center, None)).collect();
    let l = seated(&[("C", 1), ("PG", 2), ("BE", 1)], &players);
    assert_eq!(shown(&l), ["PG -", "PG -", "C 4", "BE 3"]);
    assert_eq!(l.overflow.iter().map(|w| w.player_id).collect::<Vec<_>>(), [Some(2), Some(1)]);
    // the bench says nothing about need
    assert_eq!(open(&l), [("PG", 2)]);
}

#[test]
fn a_slot_goes_by_any_providers_name_for_it() {
    let anyone = names(&["UTIL"]);
    let l = seated(&[("UTIL", 1), ("UT", 1), ("BN", 1), ("IL+", 2)], &[player(1, 9.0, &anyone, None)]);
    assert_eq!(shown(&l), ["UT 1", "UT -", "BE -"]);
}

#[test]
fn without_his_slots_his_position_decides_and_without_either_only_ut() {
    let slots = [("PG", 1), ("G", 1), ("UT", 1), ("BE", 1)];
    let l = seated(&slots, &[player(1, 9.0, &[], Some("PG")), player(2, 8.0, &[], None)]);
    assert_eq!(shown(&l), ["PG 1", "G -", "UT 2", "BE -"]);
    // my 14th pick, a player the database doesn't know yet, fills a slot all the same
    let unknown = Drafted { who: Who { player_id: None, pick: Some(14) }, value: 0.0, slots: None, primary: None };
    assert_eq!(shown(&seated(&slots, &[unknown])), ["PG -", "G -", "UT -14", "BE -"]);
}

#[test]
fn a_cap_counts_primary_positions_in_position_order() {
    let limits = BTreeMap::from([("C".to_string(), 4), ("PG".to_string(), 3)]);
    let both = names(&["PF", "C"]);
    let players = [player(1, 9.0, &both, Some("PF")), player(2, 8.0, &both, Some("C"))];
    let l = lineup(Sport::Nba, &league(&[("C", 2)]), &limits, &players);
    let caps: Vec<_> = l.caps.iter().map(|c| (c.position.as_str(), c.count, c.limit)).collect();
    assert_eq!(caps, [("PG", 0, 3), ("C", 1, 4)]);
}

#[test]
fn a_league_whose_lineup_is_unknown_has_no_seats() {
    let l = seated(&[], &[player(1, 9.0, &[], Some("PG"))]);
    assert!(l.seats.is_empty() && l.open.is_empty());
}
