//! The Draft lab board's rules, each worked by hand on a room small enough to follow with a pencil.
//!
//! The `draft_*` fixtures (`draft.rs`) hold whole boards the backend's Python built before step 5d
//! deleted it. They pin every number, but they can't say why a number is what it is, and nothing can
//! make new ones. The rules the Python's own tests stated are stated here instead, on the board the
//! service answers with: what a player is worth, where the replacement level sits, who a cap
//! blocks, who is still there at my next pick, what a pick card adds up to, and how this season's
//! games are folded in.
//!
//! The room: a points league that scores a point a point, with no calendar on file, so a player's
//! season is his points per game times the games projected for him (65 where nothing projects
//! them). Two teams start one player each, so the league starts two players and the third best is
//! the replacement level.

use fantasy::draft::{board, Card, Component, DraftAnswer, DraftRequest, PlayerOut};
use fantasy::draft_lineup::Who;
use serde_json::{json, Value};

/// A centre, projected: 30 points over 78 games, ESPN's first pick.
const WEMBY: i64 = 1;
/// A guard nothing projects: 22 points a game last season, so 65 games.
const GUARD: i64 = 2;
/// A forward, projected: 28 points over 74 games.
const WING: i64 = 3;
/// A rookie big, projected: 20 points over 70 games, no team and no ADP yet.
const ROOKIE: i64 = 4;
/// Last season's line and nothing else: no position on file, not on ESPN's board.
const STRANGER: i64 = 5;
/// A second centre off last season: 10 points a game.
const CENTRE: i64 = 6;

fn room() -> Value {
    json!({
        "season": "2026-27",
        "league": {
            "format": "points",
            "weights": [["pts", 1.0]],
            "default_weights": [["pts", 1.0]],
            "league_size": 2,
            "roster_slots": [["UT", 1], ["BE", 2]],
        },
        "players": [
            {"player_id": WEMBY, "line": {"pts": 30.0}, "source": "projection", "projected_gp": 78, "team": "SAS"},
            {"player_id": GUARD, "line": {"pts": 22.0}, "source": "baseline", "team": "DEN"},
            {"player_id": WING, "line": {"pts": 28.0}, "source": "projection", "projected_gp": 74, "team": "DEN"},
            {"player_id": ROOKIE, "line": {"pts": 20.0}, "source": "projection", "projected_gp": 70},
            {"player_id": STRANGER, "line": {"pts": 5.0}, "source": "baseline", "team": "DEN"},
            {"player_id": CENTRE, "line": {"pts": 10.0}, "source": "baseline", "team": "DEN"},
        ],
        "people": [
            {"player_id": WEMBY, "coarse": "C", "in_market": true, "rank": 1, "adp": 1.4},
            {"player_id": GUARD, "coarse": "G", "in_market": true, "rank": 6, "adp": 5.5,
             "current_team": "BOS"},
            {"player_id": WING, "coarse": "F", "in_market": true, "rank": 2, "adp": 2.9},
            {"player_id": ROOKIE, "coarse": "F-C", "in_market": true, "rank": 2},
            {"player_id": STRANGER},
            {"player_id": CENTRE, "coarse": "C"},
        ],
        "room": {},
    })
}

fn run(request: &Value) -> DraftAnswer {
    let request: DraftRequest = serde_json::from_value(request.clone()).expect("a request the board reads");
    board(&request, None).expect("a board")
}

fn row(answer: &DraftAnswer, id: i64) -> &PlayerOut {
    answer.players.iter().find(|p| p.player_id == id).unwrap_or_else(|| panic!("player {id} is on the board"))
}

fn card(answer: &DraftAnswer, id: i64) -> &Card {
    answer.recommendations.iter().find(|c| c.player_id == id).unwrap_or_else(|| panic!("player {id} has a card"))
}

fn term<'a>(card: &'a Card, key: &str) -> &'a Component {
    card.components.iter().find(|c| c.key == key).unwrap_or_else(|| panic!("the card has a {key} term"))
}

fn ids(cards: &[Card]) -> Vec<i64> {
    cards.iter().map(|c| c.player_id).collect()
}

/// One person on file, to change what is on file about him.
fn person(request: &mut Value, id: i64) -> &mut Value {
    request["people"]
        .as_array_mut()
        .expect("people")
        .iter_mut()
        .find(|p| p["player_id"] == json!(id))
        .unwrap_or_else(|| panic!("player {id} is on file"))
}

// ---- what a player is worth ---------------------------------------------------------------------

#[test]
fn a_points_board_is_the_leagues_formula_over_each_line_and_his_games() {
    let answer = run(&room());

    // 30 x 78, 28 x 74, 22 x 65, 20 x 70, 10 x 65, 5 x 65: the big board, best season first
    let board: Vec<(i64, f64, f64)> = answer.players.iter().map(|p| (p.player_id, p.value, p.season_value)).collect();
    assert_eq!(
        board,
        [
            (WEMBY, 30.0, 2340.0),
            (WING, 28.0, 2072.0),
            (GUARD, 22.0, 1430.0),
            (ROOKIE, 20.0, 1400.0),
            (CENTRE, 10.0, 650.0),
            (STRANGER, 5.0, 325.0),
        ]
    );
    assert_eq!(answer.players.iter().map(|p| p.cv_rank).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
    assert_eq!(row(&answer, WEMBY).value_source, "projection");
    assert_eq!(row(&answer, GUARD).value_source, "baseline");
    assert_eq!((row(&answer, WEMBY).season_games, row(&answer, GUARD).season_games), (78.0, 65.0));
    assert_eq!((answer.counts.pool, answer.counts.projection, answer.counts.baseline), (6, 3, 3));

    // ESPN's rank less ours: positive is a player the market takes later than we would
    assert_eq!(row(&answer, GUARD).market_delta, Some(3));
    assert_eq!(row(&answer, ROOKIE).market_delta, Some(-2));
    assert_eq!(row(&answer, STRANGER).market_delta, None);

    // where he plays now wins over where his last season was; a rookie nothing places has no team
    assert_eq!(row(&answer, GUARD).team.as_deref(), Some("BOS"));
    assert_eq!(row(&answer, CENTRE).team.as_deref(), Some("DEN"));
    assert_eq!(row(&answer, ROOKIE).team, None);

    // a points league has no categories to score, need or punt, and before opening night no season
    let wemby = row(&answer, WEMBY);
    assert!(wemby.categories.is_none() && wemby.category_z.is_none() && wemby.score.is_none());
    assert!(wemby.fit_value.is_none() && wemby.fit_rank.is_none() && answer.fit.is_none());
    assert!(answer.in_season.is_none() && wemby.season_gp.is_none());
}

#[test]
fn drafted_players_leave_the_room_and_keep_their_place_on_the_big_board() {
    let mut request = room();
    // mine need not be repeated among the picked: both are gone
    request["room"] = json!({"picked": [WING], "mine": [WEMBY]});
    let answer = run(&request);

    let ranks: Vec<(i64, usize, bool)> = answer.players.iter().map(|p| (p.player_id, p.cv_rank, p.available)).collect();
    assert_eq!(
        ranks,
        [
            (WEMBY, 1, false),
            (WING, 2, false),
            (GUARD, 3, true),
            (ROOKIE, 4, true),
            (CENTRE, 5, true),
            (STRANGER, 6, true)
        ]
    );
    assert_eq!((row(&answer, WEMBY).room_rank, row(&answer, WING).room_score), (None, None));
    // the room ranks the four left from 1
    let left: Vec<Option<usize>> =
        [GUARD, ROOKIE, CENTRE, STRANGER].iter().map(|id| row(&answer, *id).room_rank).collect();
    assert_eq!(left, [Some(1), Some(2), Some(3), Some(4)]);
    assert_eq!(ids(&answer.recommendations), [GUARD, ROOKIE, CENTRE, STRANGER]);
}

#[test]
fn my_players_fill_the_leagues_slots_best_first() {
    let mut request = room();
    // the seventh pick took a player the database doesn't know yet
    request["room"] = json!({"mine": [STRANGER, WEMBY], "unlisted": [7]});
    let lineup = run(&request).lineup;
    let player = |id: i64| Some(Who { player_id: Some(id), pick: None });
    let pick = Some(Who { player_id: None, pick: Some(7) });
    let seats: Vec<_> = lineup.seats.iter().map(|s| (s.slot.as_str(), s.holder)).collect();
    assert_eq!(seats, [("UT", player(WEMBY)), ("BE", player(STRANGER)), ("BE", pick)]);
    assert!(lineup.open.is_empty() && lineup.overflow.is_empty());
}

#[test]
fn a_ranked_player_no_line_values_is_listed_beside_the_board_not_on_it() {
    let mut request = room();
    request["league"]["position_limits"] = json!({"C": 0});
    request["room"] = json!({"front": 1, "my_next_pick": 2});
    request["people"].as_array_mut().unwrap().extend([
        json!({"player_id": 9, "coarse": "C", "in_market": true, "rank": 3, "adp": 9.0,
               "current_team": "SAS", "injury": "OUT"}),
        // not on ESPN's board either: nothing to list
        json!({"player_id": 10, "coarse": "G"}),
    ]);
    let answer = run(&request);

    assert_eq!(answer.market_only.len(), 1);
    let rookie = &answer.market_only[0];
    assert_eq!((rookie.player_id, rookie.team.as_deref()), (9, Some("SAS")));
    // the same questions a valued row answers: there at my pick, capped out, hurt
    assert_eq!(
        (rookie.availability, rookie.cap_blocked, rookie.injury_status.as_deref()),
        (Some("likely"), true, Some("OUT"))
    );
    assert_eq!(answer.counts.pool, 6);
    assert_eq!(answer.players.iter().map(|p| p.cv_rank).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
}

// ---- the replacement level ----------------------------------------------------------------------

#[test]
fn the_replacement_level_is_the_first_player_past_the_leagues_starters() {
    // two teams, one starting seat each: Wemby and the wing start, the guard is the level
    let answer = run(&room());
    let over: Vec<(i64, Option<f64>)> = answer.players.iter().map(|p| (p.player_id, p.room_score)).collect();
    assert_eq!(
        over,
        [
            (WEMBY, Some(910.0)),
            (WING, Some(642.0)),
            (GUARD, Some(0.0)),
            (ROOKIE, Some(-30.0)),
            (CENTRE, Some(-780.0)),
            (STRANGER, Some(-1105.0)),
        ]
    );
    assert_eq!(term(card(&answer, WEMBY), "vorp").detail, "replacement is 1430.0, the last starter in a 2-team league");
}

#[test]
fn the_replacement_level_does_not_fall_as_the_starters_are_drafted() {
    // the level is the starter still to be filled, so a run on the top of the board hands the
    // players left no premium: one starter gone, then both, and the guard is still the level
    for picked in [json!([WEMBY]), json!([WEMBY, WING])] {
        let mut request = room();
        request["room"] = json!({"picked": picked});
        let answer = run(&request);
        assert_eq!(row(&answer, GUARD).room_score, Some(0.0));
        assert_eq!(row(&answer, ROOKIE).room_score, Some(-30.0));
    }

    // every seat in the league has its starter and the guard is gone too: the best player left is
    // the level himself
    let mut request = room();
    request["room"] = json!({"picked": [WEMBY, WING, GUARD]});
    let answer = run(&request);
    assert_eq!(row(&answer, ROOKIE).room_score, Some(0.0));
    assert_eq!(row(&answer, CENTRE).room_score, Some(-750.0));
}

#[test]
fn the_starters_are_the_lineups_seats_and_espns_ten_where_no_lineup_is_on_file() {
    // twelve players a point apart, 30 down to 19, nothing projected: 65 games each
    let pool = |league: Value| {
        let players: Vec<Value> = (0..12)
            .map(|i| json!({"player_id": 101 + i, "line": {"pts": 30.0 - i as f64}, "source": "baseline"}))
            .collect();
        json!({"season": "2026-27", "league": league, "players": players, "room": {}})
    };
    let league = |extra: Value| {
        let mut league = json!({"format": "points", "weights": [["pts", 1.0]], "default_weights": [["pts", 1.0]]});
        league.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        league
    };

    // one team, three seats that start (the bench and IR start nobody): the fourth player, 27 x 65
    let seated = run(&pool(league(json!({"league_size": 1, "roster_slots": [["UT", 3], ["BE", 2], ["IR", 1]]}))));
    assert_eq!(row(&seated, 101).room_score, Some(30.0 * 65.0 - 1755.0));
    assert_eq!(row(&seated, 104).room_score, Some(0.0));

    // no lineup on file: ESPN's default ten start, so the eleventh player, 20 x 65
    let unsynced = run(&pool(league(json!({"league_size": 1}))));
    assert_eq!(row(&unsynced, 101).room_score, Some(30.0 * 65.0 - 1300.0));
    assert_eq!(row(&unsynced, 111).room_score, Some(0.0));

    // no league size either: there is no last starter, so everyone is measured from zero
    let no_size = run(&pool(league(json!({}))));
    assert_eq!(row(&no_size, 101).room_score, Some(1950.0));
    assert_eq!(term(card(&no_size, 101), "vorp").detail, "no league size on file — measured from zero");
}

// ---- hard caps ----------------------------------------------------------------------------------

/// Who is left on the board that a cap keeps me from drafting.
fn blocked(answer: &DraftAnswer) -> Vec<i64> {
    let mut ids: Vec<i64> =
        answer.players.iter().filter(|p| p.available && p.cap_blocked).map(|p| p.player_id).collect();
    ids.sort();
    ids
}

#[test]
fn a_cap_counts_espns_primary_position_when_the_whole_roster_has_one() {
    let mut request = room();
    person(&mut request, WEMBY)["primary"] = json!("C");
    person(&mut request, WING)["primary"] = json!("PF");
    person(&mut request, ROOKIE)["primary"] = json!("PF");
    person(&mut request, CENTRE)["primary"] = json!("C");

    // one centre allowed and Wemby is mine: the other centre has no room, a PF is no centre
    request["league"]["position_limits"] = json!({"C": 1});
    request["room"] = json!({"mine": [WEMBY]});
    assert_eq!(blocked(&run(&request)), [CENTRE]);

    // a cap on one half of the forwards, which coarse positions could never tell apart
    request["league"]["position_limits"] = json!({"PF": 1});
    request["room"] = json!({"mine": [WING]});
    assert_eq!(blocked(&run(&request)), [ROOKIE]);
}

#[test]
fn one_rostered_player_espn_does_not_place_sends_the_count_to_coarse_positions() {
    let mut request = room();
    // only the second centre has ESPN's position; Wemby, on my roster, is a C by the coarse one
    person(&mut request, CENTRE)["primary"] = json!("C");
    request["league"]["position_limits"] = json!({"C": 1});
    request["room"] = json!({"mine": [WEMBY]});
    assert_eq!(blocked(&run(&request)), [CENTRE]);
}

#[test]
fn a_position_the_league_does_not_cap_is_never_blocked() {
    let mut request = room();
    // ESPN calls the rookie a PF, the coarse position a C-F; the league caps only centres. That
    // needs no roster count, so my unplaced centre doesn't route him through the coarse rule
    person(&mut request, ROOKIE)["primary"] = json!("PF");
    person(&mut request, ROOKIE)["coarse"] = json!("C-F");
    request["league"]["position_limits"] = json!({"C": 1});
    request["room"] = json!({"mine": [WEMBY]});
    assert_eq!(blocked(&run(&request)), [CENTRE]);
}

#[test]
fn coarse_positions_enforce_a_group_only_when_both_its_positions_are_capped() {
    let mut request = room();
    person(&mut request, STRANGER)["coarse"] = json!("G");
    person(&mut request, CENTRE)["coarse"] = json!("G-F");

    // only PG capped: a guard nobody can tell apart could be the uncapped SG
    request["league"]["position_limits"] = json!({"PG": 1});
    request["room"] = json!({"mine": [GUARD]});
    assert_eq!(blocked(&run(&request)), [] as [i64; 0]);

    // both capped at one: two guards in all, by the first part of a coarse position (G-F is a G)
    request["league"]["position_limits"] = json!({"PG": 1, "SG": 1});
    assert_eq!(blocked(&run(&request)), [] as [i64; 0]);
    request["room"] = json!({"mine": [GUARD, STRANGER]});
    assert_eq!(blocked(&run(&request)), [CENTRE]);
}

#[test]
fn a_cap_of_zero_blocks_an_empty_roster() {
    let mut request = room();
    request["league"]["position_limits"] = json!({"C": 0});
    // F-C is a forward: only the two centres are shut out
    assert_eq!(blocked(&run(&request)), [WEMBY, CENTRE]);
}

// ---- there at my next pick ----------------------------------------------------------------------

/// The answer for a player the market drafts at `adp`, in a league of `teams` where my next pick
/// is number `mine` and the draft stands at pick `front`.
fn band(teams: i64, adp: f64, mine: i64, front: i64) -> Option<&'static str> {
    let mut request = room();
    request["league"]["league_size"] = json!(teams);
    person(&mut request, WEMBY)["adp"] = json!(adp);
    request["room"] = json!({"front": front, "my_next_pick": mine});
    row(&run(&request), WEMBY).availability
}

#[test]
fn the_bands_sit_half_a_round_either_side_of_my_next_pick() {
    // ten teams, my pick is the 20th: five picks either way is half a round
    assert_eq!(band(10, 25.0, 20, 12), Some("likely"));
    assert_eq!(band(10, 24.9, 20, 12), Some("tossup"));
    assert_eq!(band(10, 15.1, 20, 12), Some("tossup"));
    assert_eq!(band(10, 15.0, 20, 12), Some("gone"));
}

#[test]
fn half_a_round_is_rounded_as_python_rounds_and_never_under_three_picks() {
    // nine teams: 4.5 rounds to the even 4
    assert_eq!(band(9, 24.0, 20, 12), Some("likely"));
    assert_eq!(band(9, 23.9, 20, 12), Some("tossup"));
    // seven teams: 3.5 rounds to the even 4 as well
    assert_eq!(band(7, 24.0, 20, 12), Some("likely"));
    assert_eq!(band(7, 23.0, 20, 12), Some("tossup"));
    // four teams: half a round is two picks, and the floor is three
    assert_eq!(band(4, 23.0, 20, 12), Some("likely"));
    assert_eq!(band(4, 22.0, 20, 12), Some("tossup"));
    assert_eq!(band(4, 17.0, 20, 12), Some("gone"));
}

#[test]
fn availability_reads_adp_first_then_espns_rank_and_says_nothing_without_either() {
    let mut request = room();
    request["league"]["league_size"] = json!(10);
    request["room"] = json!({"front": 12, "my_next_pick": 20});
    // an ADP of 30 beside a rank of 1: the crowd's number wins
    person(&mut request, WEMBY)["adp"] = json!(30.0);
    // no ADP: ESPN's rank stands in
    person(&mut request, ROOKIE)["rank"] = json!(14);
    // on ESPN's board with neither number
    *person(&mut request, GUARD) = json!({"player_id": GUARD, "in_market": true});
    // an ADP on file for a player ESPN's board doesn't carry
    *person(&mut request, STRANGER) = json!({"player_id": STRANGER, "adp": 40.0});
    let answer = run(&request);

    assert_eq!(row(&answer, WEMBY).availability, Some("likely"));
    assert_eq!(row(&answer, ROOKIE).availability, Some("gone"));
    assert_eq!(row(&answer, GUARD).availability, None);
    assert_eq!(row(&answer, STRANGER).availability, None);
}

/// A room held on December 1: ESPN ranks `ranked` this morning, in that order (Wemby sixth, unless
/// a test moves him), `picked` are gone, and ten teams are drafting.
fn morning(ranked: &[i64], picked: &[i64], front: i64, mine: i64) -> Value {
    let mut request = in_season(json!([]));
    request["league"]["league_size"] = json!(10);
    request["room"] = json!({"front": front, "my_next_pick": mine, "picked": picked});
    let ranks = ranked.iter().zip(1..).map(|(id, rank)| json!({"player_id": id, "in_market": true, "rank": rank}));
    request["people"] = ranks.collect();
    request
}

/// Forty players this morning, number `rank` ranked there. Wemby is the sixth; the others are no
/// player the board values.
fn forty() -> Vec<i64> {
    (1..=40).map(|rank| if rank == 6 { WEMBY } else { 100 + rank }).collect()
}

/// What the board says of the player ranked `rank`, valued or not.
fn lasts(request: &Value, rank: i64) -> Option<&'static str> {
    let answer = run(request);
    if rank == 6 {
        return row(&answer, WEMBY).availability;
    }
    answer.market_only.iter().find(|p| p.player_id == 100 + rank).expect("a ranked player").availability
}

#[test]
fn in_season_espns_rank_this_morning_says_who_lasts_and_adp_says_nothing() {
    // pick 1 is on the clock and mine is the tenth: the sixth name on the list goes four picks before
    let mut request = morning(&forty(), &[], 1, 10);
    assert_eq!(lasts(&request, 6), Some("gone"));
    // whatever the crowd thought of him in October, late or early
    person(&mut request, WEMBY)["adp"] = json!(11.8);
    assert_eq!(lasts(&request, 6), Some("gone"));
    person(&mut request, WEMBY)["adp"] = json!(60.0);
    assert_eq!(lasts(&request, 6), Some("gone"));

    // three picks either way of the tenth decide it
    assert_eq!(lasts(&request, 7), Some("gone"));
    assert_eq!(lasts(&request, 8), Some("tossup"));
    assert_eq!(lasts(&request, 12), Some("tossup"));
    assert_eq!(lasts(&request, 13), Some("likely"));

    // a player ESPN ranks today counts, on October's snapshot or not; one it no longer ranks doesn't
    person(&mut request, WEMBY)["in_market"] = json!(false);
    assert_eq!(lasts(&request, 6), Some("gone"));
    person(&mut request, WEMBY)["rank"] = Value::Null;
    assert_eq!(lasts(&request, 6), None);
}

#[test]
fn in_season_it_takes_more_to_call_a_player_gone_as_the_draft_goes_on() {
    // my pick is the thirtieth: gone is a quarter of it before, and three picks after still lasts
    let request = morning(&forty(), &[], 1, 30);
    assert_eq!(lasts(&request, 23), Some("gone"));
    assert_eq!(lasts(&request, 24), Some("tossup"));
    assert_eq!(lasts(&request, 32), Some("tossup"));
    assert_eq!(lasts(&request, 33), Some("likely"));
}

#[test]
fn in_season_a_player_who_fell_past_his_rank_is_next_up_not_long_gone() {
    // twenty picks in, everybody ranked in the first twenty-one is gone but the sixth
    let picked: Vec<i64> = forty().into_iter().take(21).filter(|id| *id != WEMBY).collect();
    let on_the_clock = 21;
    // two picks to go before mine: he may well last them. Twelve to go: he won't
    assert_eq!(lasts(&morning(&forty(), &picked, on_the_clock, 23), 6), Some("tossup"));
    assert_eq!(lasts(&morning(&forty(), &picked, on_the_clock, 33), 6), Some("gone"));
    // the next name on the list is the second to go now, wherever the gone ones were ranked
    assert_eq!(lasts(&morning(&forty(), &picked, on_the_clock, 28), 22), Some("tossup"));
    assert_eq!(lasts(&morning(&forty(), &picked, on_the_clock, 29), 22), Some("gone"));
}

#[test]
fn on_the_clock_everyone_the_market_knows_is_there() {
    // in season as before it
    assert_eq!(lasts(&morning(&forty(), &[], 10, 10), 1), Some("likely"));
    // my pick is the one being made: even the first name off ESPN's board is mine to take
    assert_eq!(band(10, 1.0, 12, 12), Some("likely"));
    // one pick before it he is long gone
    assert_eq!(band(10, 1.0, 13, 12), Some("gone"));
}

#[test]
fn a_room_that_cannot_count_to_my_pick_gives_no_answer() {
    // no seat confirmed, a finished draft or the stateless board: no next pick of mine
    let mut request = room();
    request["room"] = json!({"front": 12});
    assert!(run(&request).players.iter().all(|p| p.availability.is_none()));

    // a pick but no league size to measure half a round by
    let mut request = room();
    request["league"]["league_size"] = Value::Null;
    request["room"] = json!({"front": 12, "my_next_pick": 20});
    assert!(run(&request).players.iter().all(|p| p.availability.is_none()));
}

// ---- the pick cards -----------------------------------------------------------------------------

#[test]
fn the_cards_are_the_five_best_i_can_still_draft_and_their_terms_add_up() {
    let answer = run(&room());

    assert_eq!(answer.rank_source, "cv");
    assert_eq!(ids(&answer.recommendations), [WEMBY, WING, GUARD, ROOKIE, CENTRE]);
    for card in &answer.recommendations {
        // a points league's card: what his season is worth (shown, not summed), then the terms
        let keys: Vec<(&str, bool)> = card.components.iter().map(|c| (c.key, c.in_score)).collect();
        assert_eq!(keys, [("season_value", false), ("vorp", true), ("injury", true), ("congestion", true)]);
        let summed: f64 = card.components.iter().filter(|c| c.in_score).map(|c| c.value).sum();
        assert_eq!(card.score, fantasy::r1(summed));
        assert_eq!(card.score, row(&answer, card.player_id).room_score.unwrap());
        assert_eq!(card.source, "cv");
    }

    let wemby = card(&answer, WEMBY);
    assert_eq!((wemby.value, wemby.season_value, wemby.vorp, wemby.score), (30.0, 2340.0, 910.0, 910.0));
    assert_eq!((wemby.cv_rank, wemby.market_rank), (1, Some(1)));
    assert_eq!(term(wemby, "season_value").detail, "30.0 per game over a projected season");
    assert_eq!(term(wemby, "injury").detail, "no injury flag");
    // the sentence leaves his name to the backend
    assert_eq!(wemby.reason, "+910.0 over replacement; ESPN has him #1");
    assert_eq!(card(&answer, CENTRE).reason, "-780.0 over replacement; unranked by ESPN");
}

#[test]
fn a_capped_or_drafted_player_is_never_on_a_card() {
    let mut request = room();
    request["league"]["position_limits"] = json!({"C": 0});
    request["room"] = json!({"picked": [WING]});
    let answer = run(&request);

    assert_eq!(ids(&answer.recommendations), [GUARD, ROOKIE, STRANGER]);
    // a player I can't draft has no place in the room either
    assert_eq!((row(&answer, WEMBY).cap_blocked, row(&answer, WEMBY).room_rank), (true, None));
    // Wemby still fills one of the league's two starting seats (somebody will draft him), so one
    // starter is left to find among the three I can take: the second of them, the rookie
    assert_eq!(row(&answer, GUARD).room_score, Some(30.0));
    assert_eq!(row(&answer, ROOKIE).room_score, Some(0.0));
}

#[test]
fn espns_order_is_asked_for_and_needs_a_market_to_order_by() {
    let mut request = room();
    request["room"] = json!({"rank_source": "espn", "has_market": true});
    let answer = run(&request);

    // ESPN's ranks 1, 2, 2, 6: the tie at 2 goes to the better room score, the unranked come last
    assert_eq!(answer.rank_source, "espn");
    assert_eq!(ids(&answer.recommendations), [WEMBY, WING, ROOKIE, GUARD, CENTRE]);
    assert_eq!(
        card(&answer, WEMBY).reason,
        "ESPN's #1 and the best left on their board; CV has him +910.0 over replacement"
    );
    assert_eq!(
        card(&answer, CENTRE).reason,
        "unranked by ESPN and the best left on their board; CV has him -780.0 over replacement"
    );
    // the score on a card is the same whoever ordered it
    assert_eq!(card(&answer, ROOKIE).score, -30.0);

    // no snapshot ranks anybody: the room score orders the cards whatever was asked
    request["room"] = json!({"rank_source": "espn", "has_market": false});
    let answer = run(&request);
    assert_eq!(answer.rank_source, "cv");
    assert_eq!(ids(&answer.recommendations), [WEMBY, WING, GUARD, ROOKIE, CENTRE]);
    assert_eq!(card(&answer, WEMBY).source, "cv");
}

#[test]
fn an_injury_is_priced_once() {
    let mut request = room();
    // the wing's 74 projected games already leave out the ones he will miss; nothing projects the
    // guard's, so he takes the flat discount: 15% of his 1430 for OUT
    person(&mut request, WING)["injury"] = json!("OUT");
    person(&mut request, GUARD)["injury"] = json!("OUT");
    let answer = run(&request);

    let projected = term(card(&answer, WING), "injury");
    assert_eq!((projected.value, projected.in_score), (0.0, true));
    assert_eq!(projected.detail, "listed OUT — already in his 74 projected games");
    let unprojected = term(card(&answer, GUARD), "injury");
    assert_eq!(unprojected.value, -214.5);
    assert_eq!(unprojected.detail, "listed OUT");
    assert_eq!(card(&answer, GUARD).score, -214.5);
    assert_eq!(card(&answer, GUARD).reason, "+0.0 over replacement, -214.5 for OUT; ESPN has him #6");
    assert!(!card(&answer, WING).reason.contains("for OUT"));
    // the discount moves him below the rookie in the room, and not on the big board
    assert_eq!((row(&answer, ROOKIE).room_rank, row(&answer, GUARD).room_rank), (Some(3), Some(4)));
    assert_eq!((row(&answer, ROOKIE).cv_rank, row(&answer, GUARD).cv_rank), (4, 3));
    // the row shows the flag either way
    assert_eq!(row(&answer, WING).injury_status.as_deref(), Some("OUT"));
    assert_eq!(row(&answer, GUARD).injury_status.as_deref(), Some("OUT"));
}

#[test]
fn the_flat_discount_follows_how_long_the_flag_usually_lasts() {
    // of the guard's 1430: 15% out or on IR, 10% suspended or doubtful, 5% questionable or day to day
    for (status, cost) in [
        ("OUT", -214.5),
        ("INJURY_RESERVE", -214.5),
        ("SUSPENSION", -143.0),
        ("DOUBTFUL", -143.0),
        ("QUESTIONABLE", -71.5),
        ("day_to_day", -71.5),
        ("PROBABLE", 0.0),
    ] {
        let mut request = room();
        person(&mut request, GUARD)["injury"] = json!(status);
        let answer = run(&request);
        assert_eq!(term(card(&answer, GUARD), "injury").value, cost, "{status}");
    }

    // a flag on a player ESPN's board doesn't carry is not the snapshot's to give
    let mut request = room();
    person(&mut request, CENTRE)["injury"] = json!("OUT");
    assert_eq!(row(&run(&request), CENTRE).injury_status, None);
}

// ---- in season ----------------------------------------------------------------------------------

/// The room held on December 1, with this season's rows as sent.
fn in_season(season_rows: Value) -> Value {
    let mut request = room();
    request["first_day"] = json!("2026-12-01");
    request["season_rows"] = season_rows;
    request
}

#[test]
fn this_season_counts_by_games_played_against_the_priors_ten() {
    let answer = run(&in_season(json!([
        // ten games at 30 against the guard's 22: half and half, 26
        {"player_id": GUARD, "gp": 10, "line": {"pts": 30.0}, "fpts_avg": 30.0},
        // thirty games at 20 against the wing's 28: three parts in four, 22
        {"player_id": WING, "gp": 30, "line": {"pts": 20.0}, "fpts_avg": 20.0},
        // a row with no game played says nothing
        {"player_id": CENTRE, "gp": 0, "line": {"pts": 0.0}},
    ])));

    let guard = row(&answer, GUARD);
    assert_eq!((guard.value, guard.season_value, guard.fpts_avg), (26.0, 26.0 * 65.0, 26.0));
    assert_eq!((guard.season_gp, guard.season_fpts_avg), (Some(10), Some(30.0)));
    // still the line he came in on, moved: the source names where the prior came from
    assert_eq!(guard.value_source, "baseline");
    let wing = row(&answer, WING);
    assert_eq!((wing.value, wing.season_value), (22.0, 22.0 * 74.0));
    let centre = row(&answer, CENTRE);
    assert_eq!((centre.value, centre.season_gp), (10.0, None));
    // the guard's 1690 is now the second best season on the board, ahead of the wing's 1628
    assert_eq!(
        answer.players.iter().map(|p| p.player_id).collect::<Vec<_>>(),
        [WEMBY, GUARD, WING, ROOKIE, CENTRE, STRANGER]
    );

    let meta = answer.in_season.as_ref().expect("a board held in season says so");
    assert_eq!(meta.games_from.to_string(), "2026-12-01");
    // no live projection was read: the blend built the values
    assert_eq!((meta.model, meta.live, meta.live_as_of), ("season-blend-1", 0, None));
    assert_eq!((meta.prior_games, meta.blended, meta.season_only), (10, 2, 0));
}

#[test]
fn a_newcomer_is_valued_on_this_season_alone_once_he_has_ten_games() {
    let answer = run(&in_season(json!([
        {"player_id": 7, "gp": 10, "line": {"pts": 12.0}, "fpts_avg": 12.0, "team": "SAS"},
        // a hot nine games is not a season: nothing projects him, so nothing values him yet
        {"player_id": 8, "gp": 9, "line": {"pts": 40.0}, "fpts_avg": 40.0, "team": "SAS"},
    ])));

    let newcomer = row(&answer, 7);
    assert_eq!((newcomer.value, newcomer.season_value, newcomer.value_source.as_str()), (12.0, 12.0 * 65.0, "season"));
    assert_eq!((newcomer.season_gp, newcomer.team.as_deref()), (Some(10), Some("SAS")));
    assert!(answer.players.iter().all(|p| p.player_id != 8));
    let meta = answer.in_season.as_ref().unwrap();
    assert_eq!((meta.blended, meta.season_only), (0, 1));
    // a season-only row is neither a projection nor a baseline
    assert_eq!((answer.counts.pool, answer.counts.projection, answer.counts.baseline), (7, 3, 3));
}

#[test]
fn before_opening_night_this_seasons_rows_change_nothing() {
    let mut request = in_season(json!([{"player_id": GUARD, "gp": 10, "line": {"pts": 30.0}, "fpts_avg": 30.0}]));
    request["first_day"] = Value::Null;
    let answer = run(&request);
    assert_eq!((row(&answer, GUARD).value, row(&answer, GUARD).season_gp), (22.0, None));
    assert!(answer.in_season.is_none());
}

#[test]
fn an_injury_newer_than_the_projection_is_charged_and_one_the_market_knew_is_not() {
    let mut request = in_season(json!([]));
    // today's report replaces the snapshot's flags in season. The wing was healthy when his 74
    // games were projected, so they don't know about this: 15% of his 2072. Wemby was already OUT
    // on the snapshot his 78 games were projected beside.
    person(&mut request, WEMBY)["injury"] = json!("OUT");
    request["live_injury"] = json!({"1": "OUT", "3": "OUT"});
    let answer = run(&request);

    let wing = term(card(&answer, WING), "injury");
    assert_eq!(wing.value, -310.8);
    assert_eq!(wing.detail, "listed OUT today, hurt since his projection was made");
    let wemby = term(card(&answer, WEMBY), "injury");
    assert_eq!(wemby.value, 0.0);
    assert_eq!(wemby.detail, "listed OUT — already in his 78 projected games");
    assert_eq!(answer.in_season.as_ref().unwrap().injured_since_projection, 1);
}

// ---- a category league --------------------------------------------------------------------------

fn category_room(punts: Value) -> Value {
    let line = |pts: f64, reb: f64, ast: f64| json!({"pts": pts, "reb": reb, "ast": ast});
    let mut request = room();
    request["league"]["format"] = json!("categories");
    request["league"]["weights"] = json!([]);
    request["league"]["categories"] = json!([
        {"key": "pts", "label": "PTS"}, {"key": "reb", "label": "REB"}, {"key": "ast", "label": "AST"},
    ]);
    let lines = [
        line(30.0, 11.0, 4.0),
        line(22.0, 3.0, 9.0),
        line(28.0, 7.0, 5.0),
        line(20.0, 9.0, 2.0),
        line(5.0, 2.0, 1.0),
        line(10.0, 10.0, 1.0),
    ];
    for (player, line) in request["players"].as_array_mut().unwrap().iter_mut().zip(lines) {
        player["line"] = line;
    }
    request["room"] = json!({"punts": punts});
    request
}

#[test]
fn a_category_value_is_the_summed_scores_on_the_fantasy_points_scale() {
    let answer = run(&category_room(json!([])));

    for p in &answer.players {
        let z = p.category_z.as_ref().expect("a score per category");
        assert_eq!(z.keys().map(String::as_str).collect::<Vec<_>>(), ["ast", "pts", "reb"]);
        let score = p.score.expect("their sum");
        assert!((score - z.values().sum::<f64>()).abs() < 2e-3);
        // 25 at the cohort's average, five a standard deviation, never under zero
        assert_eq!(p.value, fantasy::r1(25.0 + 5.0 * score).max(0.0), "player {}", p.player_id);
    }
    // the roster's needs, one per category, nothing punted; no seats to pace against
    let fit = answer.fit.as_ref().expect("a category league has a fit");
    assert_eq!(fit.needs.iter().map(|n| n.label.as_str()).collect::<Vec<_>>(), ["PTS", "REB", "AST"]);
    assert!(fit.punts.is_empty() && fit.needs.iter().all(|n| !n.punted));
    assert_eq!((fit.pace_source, fit.seats_drafted), ("tier", 0));
}

#[test]
fn a_punt_moves_the_score_through_its_own_term_and_a_category_the_league_lacks_is_dropped() {
    let balanced = run(&category_room(json!([])));
    let answer = run(&category_room(json!(["reb", "blk"])));

    // blocks are not one of this league's categories: only the rebounds are punted
    let fit = answer.fit.as_ref().unwrap();
    assert_eq!(fit.punts, ["reb"]);
    assert_eq!(fit.needs.iter().filter(|n| n.punted).map(|n| n.key.as_str()).collect::<Vec<_>>(), ["reb"]);

    for card in &answer.recommendations {
        let keys: Vec<(&str, bool)> = card.components.iter().map(|c| (c.key, c.in_score)).collect();
        assert_eq!(
            keys,
            [
                ("season_value", false),
                ("vorp", true),
                ("punts", true),
                ("injury", true),
                ("congestion", true),
                ("category_fit", false),
            ]
        );
        let summed: f64 = card.components.iter().filter(|c| c.in_score).map(|c| c.value).sum();
        assert_eq!(card.score, fantasy::r1(summed));
        // his balanced value and what he is worth over replacement are what they were: the punt
        // is a term of its own
        let before = row(&balanced, card.player_id);
        assert_eq!(card.season_value, before.season_value);
        assert_eq!(term(card, "punts").detail.split(':').next(), Some("without REB"));
    }
    // the big board doesn't move with a punt
    assert_eq!(
        answer.players.iter().map(|p| (p.player_id, p.value)).collect::<Vec<_>>(),
        balanced.players.iter().map(|p| (p.player_id, p.value)).collect::<Vec<_>>()
    );
    // the guard's game is assists and none of it rebounds, the centre's is all rebounds: the punt
    // pays one and costs the other
    assert!(term(card(&answer, GUARD), "punts").value > 0.0);
    let centre_before = row(&balanced, CENTRE).room_score.unwrap();
    assert!(row(&answer, CENTRE).room_score.unwrap() < centre_before);
}
