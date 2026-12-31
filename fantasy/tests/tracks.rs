//! Where a team's points come from against the league's rosters, and the total over its tiers.

use std::collections::{BTreeMap, BTreeSet};

use fantasy::price::Player;
use fantasy::tracks::{edge, group_shares, measures, spread, starters, sums, tracks, Edge, Measure};
use fantasy::values::{tiers, Price};
use sport::Sport::{self, Nba, Nfl};

const LINEUP: Measure = Measure { id: "lineup", position: None, higher: true };
const BENCH: Measure = Measure { id: "bench", position: None, higher: false };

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
        by_kind: Vec::new(),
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
    let t = spread(LINEUP, 30.0, &[10.0, 20.0, 30.0, 40.0, 50.0, 60.0], 4);
    assert_eq!((t.you, t.median, t.line, t.best, t.worst), (30.0, 35.0, 30.0, 60.0, 10.0));
    assert_eq!((t.rank, t.teams), (4, 6));
}

#[test]
fn fewer_is_better_runs_the_other_way() {
    let t = spread(BENCH, 20.0, &[10.0, 20.0, 30.0], 2);
    assert_eq!((t.best, t.line, t.worst, t.rank), (10.0, 20.0, 30.0, 2));
}

#[test]
fn a_tie_shares_the_better_rank() {
    assert_eq!(spread(LINEUP, 20.0, &[20.0, 20.0 + 1e-12, 10.0], 2).rank, 1);
}

#[test]
fn the_playoff_line_without_playoff_spots_is_the_middle_of_the_league() {
    assert_eq!(spread(LINEUP, 1.0, &[5.0, 4.0, 3.0, 2.0, 1.0], 0).line, 3.0);
    // and more spots than teams is the last one
    assert_eq!(spread(LINEUP, 1.0, &[2.0, 1.0], 6).line, 1.0);
}

#[test]
fn a_player_at_two_groups_counts_half_to_each() {
    let shares = |names: &[&str]| group_shares(&slots(names), &Nba.position_groups());
    assert_eq!(shares(&["PG", "SG", "G", "UT"]), [1.0, 0.0, 0.0]);
    assert_eq!(shares(&["PF", "C", "UT"]), [0.0, 0.5, 0.5]);
    assert_eq!(shares(&["UT"]), [0.0, 0.0, 0.0]);
}

#[test]
fn a_rosters_sums() {
    let players = [player(&["PG"]), player(&["PF", "C"]), player(&["C"])];
    let hurt = Price { team_games: 4, games: 2.0, ..price(50.0, 0.0) };
    let got = sums(Nba, &players, &[price(100.0, 100.0), price(80.0, 60.0), hurt], 2);
    // lineup, guards, forwards, centers, bench, depth past two starters, missed games
    assert_eq!(got, [160.0, 100.0, 30.0, 30.0, 70.0, 50.0, 50.0]);
}

#[test]
fn a_roster_with_no_one_past_its_starters_has_a_depth_of_plain_zero() {
    let got = sums(Nba, &[player(&["C"])], &[price(100.0, 100.0)], 2);
    assert!(got.iter().all(|n| n.to_bits() != (-0.0f64).to_bits()), "{got:?}");
}

#[test]
fn your_team_on_every_track() {
    let league = [1.0, 2.0, 3.0].map(|n| vec![n; measures(Nba).len()]);
    let got = tracks(Nba, &league, 2, 1);
    assert_eq!(
        got.iter().map(|t| t.id).collect::<Vec<_>>(),
        ["lineup", "guards", "forwards", "centers", "bench", "depth", "missed"]
    );
    assert!(got.iter().all(|t| t.position.is_none()));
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
    assert_eq!(starters(Nba, &["PG".to_string(), "UT".to_string()]), 2);
    // ESPN's usual lineup when nobody has read the league's own
    assert_eq!([Nba, Nfl].map(|sport| starters(sport, &[])), [10, 9]);
}

#[test]
fn a_football_teams_points_by_its_own_positions() {
    let players = [player(&["QB", "OP"]), player(&["RB", "RB/WR", "FLEX"]), player(&["WR", "RB/WR", "WR/TE", "FLEX"])];
    let roster = |qb, rb, wr| sums(Nfl, &players, &[price(20.0, qb), price(15.0, rb), price(12.0, wr)], 2);
    let got = tracks(Nfl, &[roster(20.0, 15.0, 0.0), roster(20.0, 0.0, 12.0)], 0, 1);
    let said: Vec<_> = got.iter().map(|t| (t.id, t.position, t.you, t.rank)).collect();
    // no lineup here scores from a tight end, a kicker or a defense, so none of them has a track
    let expected = [
        ("lineup", None, 35.0, 1),
        ("position", Some("QB"), 20.0, 1),
        ("position", Some("RB"), 15.0, 1),
        ("position", Some("WR"), 0.0, 2),
        ("bench", None, 12.0, 1),
        ("depth", None, 12.0, 1),
        ("missed", None, 0.0, 1),
    ];
    assert_eq!(said, expected);
}

#[test]
fn only_a_positions_track_names_one() {
    let league = |sport: Sport| vec![vec![1.0; measures(sport).len()]];
    let sent = |sport| serde_json::to_value(tracks(sport, &league(sport), 0, 1)).unwrap();
    let named =
        |sent: serde_json::Value| sent.as_array().unwrap().iter().filter(|t| t.get("position").is_some()).count();
    assert_eq!(named(sent(Nba)), 0);
    assert_eq!(named(sent(Nfl)), Nfl.slots().positions().len());
}
