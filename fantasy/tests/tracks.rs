//! Where a team's points come from against the league's rosters, and the total over its tiers.

use std::collections::{BTreeMap, BTreeSet};

use fantasy::price::Player;
use fantasy::tracks::{edge, group_shares, spread, starters, sums, tracks, Edge, TRACKS};
use fantasy::values::{tiers, Price};

fn slots(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

fn player(positions: &[&str]) -> Player {
    Player {
        name: "a player".into(),
        espn_id: None,
        player_id: None,
        team: None,
        slots: slots(positions),
        slot: None,
        projected: true,
        unplayed: false,
        nights: BTreeMap::new(),
        per_game: 0.0,
    }
}

fn price(value: f64, started: f64) -> Price {
    Price {
        per_game: 25.0,
        team_games: 3,
        games: 3.0,
        value,
        season_games: 3.0,
        season_value: value,
        started: Some(started),
        window_rank: 1,
        season_rank: 1,
        projected: true,
        unplayed: false,
        team: None,
    }
}

#[test]
fn a_number_among_the_leagues() {
    let t = spread("lineup", true, 30.0, &[10.0, 20.0, 30.0, 40.0, 50.0, 60.0], 4);
    assert_eq!((t.you, t.median, t.line, t.best, t.worst), (30.0, 35.0, 30.0, 60.0, 10.0));
    assert_eq!((t.rank, t.teams), (4, 6));
}

#[test]
fn fewer_is_better_runs_the_other_way() {
    let t = spread("bench", false, 20.0, &[10.0, 20.0, 30.0], 2);
    assert_eq!((t.best, t.line, t.worst, t.rank), (10.0, 20.0, 30.0, 2));
}

#[test]
fn a_tie_shares_the_better_rank() {
    assert_eq!(spread("lineup", true, 20.0, &[20.0, 20.0 + 1e-12, 10.0], 2).rank, 1);
}

#[test]
fn the_playoff_line_without_playoff_spots_is_the_middle_of_the_league() {
    assert_eq!(spread("lineup", true, 1.0, &[5.0, 4.0, 3.0, 2.0, 1.0], 0).line, 3.0);
    // and more spots than teams is the last one
    assert_eq!(spread("lineup", true, 1.0, &[2.0, 1.0], 6).line, 1.0);
}

#[test]
fn a_player_at_two_groups_counts_half_to_each() {
    assert_eq!(group_shares(&slots(&["PG", "SG", "G", "UT"])), [1.0, 0.0, 0.0]);
    assert_eq!(group_shares(&slots(&["PF", "C", "UT"])), [0.0, 0.5, 0.5]);
    assert_eq!(group_shares(&slots(&["UT"])), [0.0, 0.0, 0.0]);
}

#[test]
fn a_rosters_sums() {
    let players = [player(&["PG"]), player(&["PF", "C"]), player(&["C"])];
    let hurt = Price { team_games: 4, games: 2.0, ..price(50.0, 0.0) };
    let got = sums(&players, &[price(100.0, 100.0), price(80.0, 60.0), hurt], 2);
    // lineup, guards, forwards, centers, bench, depth past two starters, missed games
    assert_eq!(got, [160.0, 100.0, 30.0, 30.0, 70.0, 50.0, 50.0]);
}

#[test]
fn a_roster_with_no_one_past_its_starters_has_a_depth_of_plain_zero() {
    let got = sums(&[player(&["C"])], &[price(100.0, 100.0)], 2);
    assert!(got.iter().all(|n| n.to_bits() != (-0.0f64).to_bits()), "{got:?}");
}

#[test]
fn your_team_on_every_track() {
    let league = [[1.0; TRACKS.len()], [2.0; TRACKS.len()], [3.0; TRACKS.len()]];
    let got = tracks(&league, 2, 1);
    assert_eq!(got.iter().map(|t| t.id).collect::<Vec<_>>(), TRACKS.map(|t| t.0));
    // first where more is better, last on the bench and missed games
    assert_eq!(got.iter().map(|t| t.rank).collect::<Vec<_>>(), [1, 1, 1, 1, 3, 1, 3]);
}

#[test]
fn the_edge_over_your_starters_tiers() {
    let league = [(1, vec![90.0, 50.0, 10.0]), (2, vec![80.0, 70.0, 20.0]), (3, vec![70.0, 60.0])];
    let t = tiers(&league, Some(1));
    assert_eq!(t.iter().map(|t| t.vs_average).collect::<Vec<_>>(), [Some(10.0), Some(-10.0), Some(-5.0)]);
    let two = Edge { total: 0.0, ahead: 1, tiers: 2, best: Some(1), worst: Some(2) };
    assert_eq!(edge(&t, 2), Some(two));
    // a roster shorter than the league's deepest has no player on the last tier
    let short = tiers(&league, Some(3));
    assert_eq!(edge(&short, 3).map(|e| (e.tiers, e.best)), Some((2, None)));
    // and a team that isn't in the league has no edge at all
    assert_eq!(edge(&tiers(&league, None), 3), None);
}

#[test]
fn how_many_a_league_starts() {
    assert_eq!(starters(&["PG".to_string(), "UT".to_string()]), 2);
    assert_eq!(starters(&[]), 10);
}
