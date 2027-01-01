//! The lineup's and the roster's rules on one small league, case by case: the frontend's own cases for
//! `lib/lineup-editor.ts` and `lib/drops.ts`, which these replace.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use fantasy::lineup_rules::{
    moves, stage, stage_moves, swap_partner, targets, unstage, unstage_moves, validate, Move, Role,
};
use fantasy::roster_rules::{add_refusal, drop_refusal, roster_room, unstage_from, Add, Drop, Holds, Named, Pending};
use fantasy::week::board::{LineupPlayer, LineupSlotDef, LineupState, Staged};
use fantasy::week::grid::Leave;
use fantasy::week::without_dropped;
use sport::Sport;

const PG: i64 = 0;
const SG: i64 = 1;
const G: i64 = 5;
const UT: i64 = 11;
const BE: i64 = 12;
const IR: i64 = 13;

fn player(id: i64, slot: i64, eligible: &[i64]) -> LineupPlayer {
    LineupPlayer {
        player_id: id,
        name: format!("P{id}"),
        lineup_slot_id: slot,
        eligible_slot_ids: eligible.to_vec(),
        ..Default::default()
    }
}

fn hurt(p: LineupPlayer) -> LineupPlayer {
    LineupPlayer { injured: true, injury_status: Some("OUT".into()), ..p }
}

fn started(p: LineupPlayer) -> LineupPlayer {
    LineupPlayer { locked: true, game_started: true, ..p }
}

/// PG, SG, G, two UT, two bench spots and one IR.
fn board(players: Vec<LineupPlayer>) -> LineupState {
    let slots = [(PG, "PG", 1), (SG, "SG", 1), (G, "G", 1), (UT, "UT", 2), (BE, "BE", 2), (IR, "IR", 1)];
    LineupState {
        nba_date: Some(november(10).to_string()),
        players,
        slots: slots
            .iter()
            .map(|&(slot_id, slot, count)| LineupSlotDef { slot_id, slot: slot.into(), count })
            .collect(),
        slot_counts: slots.iter().map(|&(id, _, count)| (id.to_string(), count)).collect(),
        can_write: true,
        ..Default::default()
    }
}

/// PG 1, SG 2 (his game has started), G 3, UT 4 and 5, one bench spot held by 6 (hurt), IR 7 (hurt).
fn roster() -> Vec<LineupPlayer> {
    vec![
        player(1, PG, &[PG, G, UT, BE]),
        started(player(2, SG, &[SG, G, UT, BE])),
        player(3, G, &[PG, SG, G, UT, BE]),
        player(4, UT, &[SG, UT, BE]),
        player(5, UT, &[PG, G, UT, BE]),
        hurt(player(6, BE, &[SG, G, UT, BE, IR])),
        hurt(player(7, IR, &[PG, G, UT, BE, IR])),
    ]
}

fn staged<const N: usize>(moves: [(i64, i64); N]) -> Staged {
    Staged::from(moves)
}

fn nothing() -> Staged {
    Staged::new()
}

fn codes(board: &LineupState, s: &Staged) -> Vec<&'static str> {
    validate(board, s).into_iter().map(|e| e.code).collect()
}

mod targets_and_swaps {
    use super::*;

    #[test]
    fn a_full_slot_is_open_when_a_holder_can_swap_back() {
        // UT, G and IR have a holder who can take the bench; SG's only holder is locked.
        assert_eq!(targets(&board(roster()), &nothing(), 6), [G, UT, IR]);
        assert_eq!(targets(&board(roster()), &nothing(), 5), [PG, G, BE]);
    }

    #[test]
    fn a_locked_player_goes_nowhere() {
        assert!(targets(&board(roster()), &nothing(), 2).is_empty());
    }

    #[test]
    fn a_slot_whose_holders_are_all_locked_is_closed() {
        let mut players = roster();
        players[3].locked = true;
        players[4].locked = true;
        assert!(!targets(&board(players), &nothing(), 6).contains(&UT));
    }

    #[test]
    fn ir_takes_only_an_injured_player() {
        let mut players = roster();
        players.pop();
        assert!(targets(&board(players.clone()), &nothing(), 6).contains(&IR));
        // ESPN lists IR for everyone; its flag and its status are what decide.
        players[5].injured = false;
        players[5].injury_status = None;
        assert_eq!(targets(&board(players.clone()), &nothing(), 6), [G, UT]);
        players[5].injury_status = Some("SUSPENSION".into());
        assert!(!targets(&board(players), &nothing(), 6).contains(&IR));
    }

    #[test]
    fn every_slot_offered_can_be_sent() {
        let mut players = roster();
        for p in &mut players {
            p.eligible_slot_ids.push(IR);
        }
        let board = board(players);
        let mut checked = 0;
        for p in &board.players {
            for slot in targets(&board, &nothing(), p.player_id) {
                let after = stage(&board, &nothing(), p.player_id, slot);
                assert!(!after.is_empty() && validate(&board, &after).is_empty(), "{} at {slot}", p.name);
                checked += 1;
            }
        }
        assert!(checked > 10);
    }

    #[test]
    fn the_bench_takes_a_starter_past_its_count() {
        let mut players = roster();
        players[5].locked = true;
        players.push(LineupPlayer { locked: true, ..player(8, BE, &[UT, BE]) });
        let board = board(players);
        assert!(swap_partner(&board, &nothing(), 5, BE).is_none());
        let after = stage(&board, &nothing(), 5, BE);
        assert_eq!(after, staged([(5, BE)]));
        assert!(validate(&board, &after).is_empty());
    }
}

mod staging {
    use super::*;

    #[test]
    fn a_spare_place_takes_one_move_and_a_full_slot_a_swap() {
        let board = board(roster());
        assert_eq!(stage(&board, &nothing(), 4, BE), staged([(4, BE)]));
        assert_eq!(stage(&board, &nothing(), 6, G), staged([(6, G), (3, BE)]));
    }

    #[test]
    fn moves_build_on_the_ones_before() {
        let board = board(roster());
        let first = stage(&board, &nothing(), 6, UT);
        assert_eq!(first, staged([(6, UT), (4, BE)]));
        let second = stage(&board, &first, 5, G);
        assert_eq!(second, staged([(6, UT), (4, BE), (5, G), (3, UT)]));
        assert_eq!(moves(&board, &second).len(), 4);
        assert!(validate(&board, &second).is_empty());
    }

    #[test]
    fn a_move_back_home_or_into_a_closed_slot_changes_nothing() {
        let board = board(roster());
        assert_eq!(stage(&board, &staged([(4, BE)]), 4, UT), nothing());
        assert_eq!(stage(&board, &nothing(), 5, UT), nothing());
        assert_eq!(stage(&board, &nothing(), 6, SG), nothing());
        assert_eq!(stage(&board, &nothing(), 99, UT), nothing());
        // A locked player, and a slot ESPN doesn't let him sit in, though its holder could take his.
        assert_eq!(stage(&board, &nothing(), 2, BE), nothing());
        assert_eq!(stage(&board, &nothing(), 4, PG), nothing());
    }

    #[test]
    fn an_undo_takes_back_both_halves_of_a_swap_and_nothing_else() {
        let board = board(roster());
        let swap = stage(&board, &nothing(), 6, UT);
        assert_eq!(unstage(&board, &swap, 6), nothing());
        assert_eq!(unstage(&board, &swap, 4), nothing());
        assert_eq!(unstage(&board, &staged([(4, BE), (6, G), (3, BE)]), 4), staged([(6, G), (3, BE)]));
    }

    #[test]
    fn an_undo_takes_back_the_moves_that_filled_his_slot() {
        // 8 took PG from 1, who then took G from 3: each has the next one's slot.
        let open = &[PG, G, UT, BE];
        let three = board(vec![player(1, PG, open), player(3, G, open), player(8, BE, open), player(9, BE, open)]);
        let round = stage(&three, &stage(&three, &nothing(), 8, PG), 1, G);
        assert_eq!(round, staged([(1, G), (3, BE), (8, PG)]));
        for id in [1, 3, 8] {
            let after = unstage(&three, &round, id);
            assert_eq!(validate(&three, &after), vec![], "undoing {id}");
        }
        assert_eq!(unstage(&three, &round, 1), nothing());
        // G was open: 1 moved there and 8 took his slot. Back at PG, he has 8's.
        let two = board(vec![player(1, PG, open), player(8, BE, open), player(9, BE, open)]);
        let run = stage(&two, &stage(&two, &nothing(), 1, G), 8, PG);
        assert_eq!(run, staged([(1, G), (8, PG)]));
        assert_eq!(unstage(&two, &run, 1), nothing());
        assert_eq!(unstage(&two, &run, 8), staged([(1, G)]));
        // Moves made one on another: 1 to G swaps 3 to PG, then 3 to UT swaps 5 to PG.
        let one = board(roster());
        let swaps = stage(&one, &stage(&one, &nothing(), 1, G), 3, UT);
        assert_eq!(swaps, staged([(1, G), (3, UT), (5, PG)]));
        assert_eq!(unstage(&one, &swaps, 3), nothing());
        // Dropped instead, he leaves the slot to 8.
        assert_eq!(unstage_from(&[Some(two)], &BTreeMap::from([(0, run)]), 1, 0)[&0], staged([(8, PG)]));
    }

    #[test]
    fn a_plans_moves_stage_and_come_back_as_a_whole() {
        let board = board(roster());
        let plan = [(6, UT), (4, BE), (99, UT), (1, PG)];
        let after = stage_moves(&board, &nothing(), &plan);
        assert_eq!(after, staged([(6, UT), (4, BE)]));
        assert_eq!(unstage_moves(&board, &after, &[6, 4]), nothing());
    }
}

mod sending {
    use super::*;

    #[test]
    fn starts_go_first_with_the_other_half_of_the_swap_behind() {
        let sent = moves(&board(roster()), &staged([(4, BE), (6, UT), (5, BE)]));
        assert_eq!(sent.iter().map(|m| m.player_id).collect::<Vec<_>>(), [6, 4, 5]);
        assert_eq!((sent[0].role(Sport::Nba), sent[1].role(Sport::Nba)), (Role::Start, Role::Bench));
    }

    #[test]
    fn a_move_into_or_off_ir_is_not_a_start() {
        let role = |from_slot_id, to_slot_id| Move { player_id: 1, from_slot_id, to_slot_id }.role(Sport::Nba);
        assert_eq!((role(IR, BE), role(BE, IR), role(PG, G)), (Role::Bench, Role::Shift, Role::Shift));
    }

    #[test]
    fn a_slot_over_its_count_is_named() {
        let errors = validate(&board(roster()), &staged([(6, UT)]));
        assert_eq!(errors.len(), 1);
        assert_eq!((errors[0].player_id, errors[0].code), (None, "CAPACITY"));
        assert_eq!(errors[0].message, "UT would hold 3 players (limit 2)");
    }

    #[test]
    fn each_player_who_cannot_move_is_named_before_any_slot_is_counted() {
        let errors = validate(&board(roster()), &staged([(2, BE), (1, SG)]));
        let of = |code| errors.iter().find(|e| e.code == code).unwrap();
        assert_eq!(errors.len(), 2);
        assert_eq!((of("LOCKED").player_id, &*of("LOCKED").message), (Some(2), "P2 is locked (game started)"));
        assert_eq!(of("INELIGIBLE").player_id, Some(1));
        assert_eq!(of("INELIGIBLE").message, "P1 isn't eligible at SG (eligible: PG, G, UT)");
    }

    /// 2 and 7 as if their games were on, 6 as if his weren't.
    fn evening() -> LineupState {
        let mut b = board(roster());
        for p in b.players.iter_mut().filter(|p| [2, 7].contains(&p.player_id)) {
            (p.injured, p.locked, p.game_started) = (true, true, true);
            p.eligible_slot_ids.push(IR);
        }
        b
    }

    #[test]
    fn a_game_under_way_keeps_nobody_off_ir_nor_on_it() {
        let b = evening();
        assert!(targets(&b, &nothing(), 2).is_empty()); // IR is full, and its holder can't start tonight
        assert_eq!(targets(&b, &nothing(), 7), vec![BE]);
        let off = stage(&b, &nothing(), 7, BE);
        assert_eq!(targets(&b, &off, 2), vec![IR]);
        let both = stage(&b, &off, 2, IR);
        assert_eq!(both, staged([(7, BE), (2, IR)]));
        assert_eq!(targets(&b, &both, 2), vec![SG]); // back to where he is, and nowhere else
        assert_eq!(codes(&b, &both), Vec::<&str>::new());
        // A seat or the bench still counts tonight, and so does an ordinary lock.
        assert_eq!(codes(&b, &staged([(2, BE)])), vec!["LOCKED"]);
        assert_eq!(codes(&b, &staged([(7, UT), (4, BE)])), vec!["LOCKED"]);
        let mut closed = b.clone();
        closed.players.iter_mut().for_each(|p| p.game_started = false);
        assert_eq!(codes(&closed, &both), vec!["LOCKED", "LOCKED"]);
    }

    #[test]
    fn a_bench_player_trades_with_one_on_ir_whose_game_is_on() {
        let b = evening();
        assert_eq!(swap_partner(&b, &nothing(), 6, IR).map(|p| p.player_id), Some(7));
        assert_eq!(stage(&b, &nothing(), 6, IR), staged([(6, IR), (7, BE)]));
    }

    #[test]
    fn coming_off_ir_takes_a_roster_spot() {
        assert!(validate(&board(roster()), &staged([(7, BE)])).is_empty());
        let mut players = roster();
        players.push(player(8, BE, &[UT, BE]));
        let full = board(players);
        assert_eq!(codes(&full, &staged([(7, BE)])), ["ROSTER_FULL"]);
        assert!(validate(&full, &staged([(7, BE), (6, IR)])).is_empty());
    }

    #[test]
    fn a_suspension_does_not_open_ir_but_espns_flag_does() {
        let mut players = roster();
        players.pop();
        players[5].injured = false;
        players[5].injury_status = Some("SUSPENSION".into());
        let errors = validate(&board(players.clone()), &staged([(6, IR)]));
        assert_eq!(errors[0].code, "INELIGIBLE");
        assert_eq!(errors[0].message, "P6 can't go on IR — ESPN only allows players it lists as injured (OUT) there");
        players[5].injured = true;
        assert!(validate(&board(players), &staged([(6, IR)])).is_empty());
    }

    #[test]
    fn espns_unused_slots_are_never_edited() {
        let mut players = roster();
        players.push(player(9, 14, &[UT, BE]));
        let odd = board(players);
        assert_eq!(codes(&odd, &staged([(9, BE)])), ["UNTOUCHABLE_SLOT"]);
        assert!(targets(&odd, &nothing(), 9).is_empty());
    }
}

mod leaving {
    use super::*;

    #[test]
    fn a_dropped_player_is_gone_from_his_day_on() {
        let week = [None, Some(board(roster())), Some(board(roster()))];
        let after = without_dropped(&week, &[Leave { id: 1, from: 1 }, Leave { id: 4, from: 2 }]);
        let has = |day: usize, id| after[day].as_ref().unwrap().players.iter().any(|p| p.player_id == id);
        assert_eq!((has(1, 1), has(1, 4), has(2, 4)), (false, true, false));
        assert!(after[0].is_none());
        assert_eq!(without_dropped(&week, &[]), week);
    }

    #[test]
    fn his_moves_come_back_from_that_day_with_the_swaps_they_made() {
        let week = [None, Some(board(roster())), Some(board(roster()))];
        let swap = staged([(6, UT), (4, BE)]);
        let all = BTreeMap::from([(1, swap.clone()), (2, swap.clone()), (3, swap.clone())]);
        let after = unstage_from(&week, &all, 6, 2);
        // Day 1 he still plays; day 3 has no board to read the swap from.
        assert_eq!((&after[&1], &after[&2], &after[&3]), (&swap, &nothing(), &swap));
        assert_eq!(unstage_from(&week, &all, 1, 0), all);
    }

    #[test]
    fn open_spots_leave_ir_out() {
        assert_eq!(roster_room(&board(roster())), 1);
        let mut players = roster();
        players.push(player(8, BE, &[UT, BE]));
        assert_eq!(roster_room(&board(players)), 0);
    }
}

fn named(id: i64, name: &str) -> Named {
    Named { id, name: name.into() }
}

fn november(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, day).unwrap()
}

/// One pickup waiting for the week's Thursday.
fn waiting(add: Named, drop: Option<i64>) -> Holds {
    let pending = vec![Pending { add, drop, date: november(12), id: None, lane: false }];
    Holds { pending, week: Some((november(9), november(15))), ..Default::default() }
}

mod drops {
    use super::*;

    fn drop<'a>(player: &'a Named, board: &'a LineupState) -> Drop<'a> {
        Drop { player, board: Some(board), after_tip: false, tomorrow: None, in_staged_add: false, sample: false }
    }

    #[test]
    fn a_free_player_on_a_writable_board_can_go() {
        assert_eq!(drop_refusal(&drop(&named(4, "Keegan Murray"), &board(roster())), &Holds::default()), None);
    }

    #[test]
    fn each_hold_says_what_it_is() {
        let (today, murray) = (board(roster()), named(4, "Keegan Murray"));
        let why = |holds: Holds| drop_refusal(&drop(&murray, &today), &holds).unwrap();
        let four = BTreeSet::from([4]);
        assert_eq!(
            why(Holds { protected: four.clone(), lane_holders: four.clone(), ..Default::default() }),
            "Keegan Murray is protected: unprotect him to drop him."
        );
        assert_eq!(
            why(Holds { lane_holders: four, ..Default::default() }),
            "A stream lane is streaming his spot: stop it to drop him."
        );
        assert_eq!(
            why(waiting(named(50, "Toumani Camara"), Some(4))),
            "Keegan Murray is already being dropped for Toumani Camara on Thu: cancel that pickup to drop him now."
        );
        let in_add = Drop { in_staged_add: true, ..drop(&murray, &today) };
        assert_eq!(drop_refusal(&in_add, &Holds::default()).unwrap(), "The add staged in the tray already drops him.");
    }

    #[test]
    fn a_board_that_takes_no_writes_holds_everyone_but_the_sample() {
        let murray = named(4, "Keegan Murray");
        let empty = LineupState::default();
        let none = Drop { board: None, ..drop(&murray, &empty) };
        assert_eq!(drop_refusal(&none, &Holds::default()).unwrap(), "Dropping from here needs an ESPN team.");
        let shut =
            LineupState { can_write: false, write_blocked_reason: Some("no_scoring_period".into()), ..board(roster()) };
        assert_eq!(
            drop_refusal(&drop(&murray, &shut), &Holds::default()).unwrap(),
            "ESPN hasn't opened today's lineup yet."
        );
        assert_eq!(drop_refusal(&Drop { sample: true, ..drop(&murray, &shut) }, &Holds::default()), None);
    }

    #[test]
    fn a_lock_holds_him_until_the_first_tip_has_passed() {
        let mut players = roster();
        players[3].locked = true;
        let today = board(players);
        let (locked, playing) = (named(4, "Keegan Murray"), named(2, "Desmond Bane"));
        let why = |d: &Drop| drop_refusal(d, &Holds::default());
        assert_eq!(why(&drop(&locked, &today)).unwrap(), "Keegan Murray is locked on ESPN today.");
        assert_eq!(
            why(&drop(&playing, &today)).unwrap(),
            "Desmond Bane is locked until tomorrow: his game has started."
        );
        assert_eq!(why(&Drop { after_tip: true, ..drop(&playing, &today) }), None);
    }

    #[test]
    fn after_the_tip_he_is_looked_for_on_tomorrows_board() {
        let (today, added) = (board(roster()), named(8, "Moussa Diabate"));
        let mut players = roster();
        players.push(player(8, BE, &[UT, BE]));
        let tomorrow = board(players);
        let why = |d: &Drop| drop_refusal(d, &Holds::default());
        assert_eq!(why(&drop(&added, &today)).unwrap(), "Moussa Diabate isn't on today's ESPN roster.");
        let late = Drop { after_tip: true, tomorrow: Some(&tomorrow), ..drop(&added, &today) };
        assert_eq!(why(&late), None);
        let nobody = named(77, "Nobody");
        assert_eq!(why(&Drop { player: &nobody, ..late }).unwrap(), "Nobody isn't on tomorrow's ESPN roster.");
        // Unread, today's board stands in for it.
        let unread = Drop { after_tip: true, ..drop(&nobody, &today) };
        assert_eq!(why(&unread).unwrap(), "Nobody isn't on today's ESPN roster.");
    }

    #[test]
    fn a_player_a_move_made_after_the_tip_drops_is_dropped_already() {
        // An add and drop made after today's tip: ESPN keeps him on today's roster, flagged as dropped,
        // and tomorrow's leaves him out.
        let today = board(roster());
        let tomorrow = board(roster().into_iter().filter(|p| p.player_id != 5).collect());
        let gone = named(5, "Jalen Gone");
        let late = Drop { after_tip: true, tomorrow: Some(&tomorrow), ..drop(&gone, &today) };
        let dropped = "Jalen Gone is dropped already: a move made earlier takes him off tomorrow's roster.";
        assert_eq!(drop_refusal(&late, &Holds::default()).unwrap(), dropped);
        // Nor can an add drop him, made now or waiting for a later day.
        let fa = named(40, "Free Agent");
        let add = |scheduled| Add {
            player: &fa,
            on_waivers: false,
            drop: Some(&gone),
            board: Some(&today),
            scheduled,
            after_tip: true,
            tomorrow: Some(&tomorrow),
            sample: false,
        };
        assert_eq!(add_refusal(&add(false), &Holds::default()).unwrap(), dropped);
        assert_eq!(add_refusal(&add(true), &Holds::default()).unwrap(), dropped);
        // Someone tomorrow's roster keeps can go.
        let stays = named(4, "Keeps His Spot");
        assert_eq!(drop_refusal(&Drop { player: &stays, ..late }, &Holds::default()), None);
    }
}

mod adding {
    use super::*;

    fn add<'a>(player: &'a Named, drop: Option<&'a Named>, board: &'a LineupState) -> Add<'a> {
        Add {
            player,
            on_waivers: false,
            drop,
            board: Some(board),
            scheduled: false,
            after_tip: false,
            tomorrow: None,
            sample: false,
        }
    }

    fn full() -> LineupState {
        let mut players = roster();
        players.push(player(8, BE, &[UT, BE]));
        board(players)
    }

    #[test]
    fn an_add_needs_a_spot_or_a_drop() {
        let (wemby, murray) = (named(90, "Victor Wembanyama"), named(4, "Keegan Murray"));
        let why = |a: &Add| add_refusal(a, &Holds::default());
        assert_eq!(why(&add(&wemby, Some(&murray), &full())), None);
        assert_eq!(why(&add(&wemby, None, &full())).unwrap(), "Your roster is full: pick someone to drop.");
        assert_eq!(why(&add(&wemby, None, &board(roster()))), None);
    }

    #[test]
    fn after_the_tip_an_add_joins_tomorrows_roster() {
        let wemby = named(90, "Victor Wembanyama");
        let (today, tomorrow) = (full(), board(roster()));
        let why = |a: &Add| add_refusal(a, &Holds::default());
        // Someone dropped tonight plays the night out, and his spot is open from tomorrow.
        let late = Add { after_tip: true, tomorrow: Some(&tomorrow), ..add(&wemby, None, &today) };
        assert_eq!(why(&late), None);
        // Unread, today's board stands in for it.
        assert_eq!(why(&Add { tomorrow: None, ..late }).unwrap(), "Your roster is full: pick someone to drop.");
    }

    #[test]
    fn after_the_tip_a_drop_already_gone_from_tomorrow_frees_nothing() {
        let (wemby, gone) = (named(90, "Victor Wembanyama"), named(8, "Moussa Diabate"));
        let (today, tomorrow) = (full(), board(roster()));
        let late = Add { after_tip: true, tomorrow: Some(&tomorrow), ..add(&wemby, Some(&gone), &today) };
        let why = |a: &Add| add_refusal(a, &Holds::default());
        let dropped = "Moussa Diabate is dropped already: a move made earlier takes him off tomorrow's roster.";
        assert_eq!(why(&late).unwrap(), dropped);
        assert_eq!(why(&Add { after_tip: false, ..late }), None);
        // One today's roster doesn't have either.
        let nobody = named(77, "Nobody");
        assert_eq!(why(&Add { drop: Some(&nobody), ..late }).unwrap(), "Nobody isn't on tomorrow's roster.");
    }

    #[test]
    fn dropping_a_player_on_ir_makes_no_room() {
        let (wemby, hurt) = (named(90, "Victor Wembanyama"), named(7, "Kawhi Leonard"));
        let why = |a: &Add| add_refusal(a, &Holds::default());
        assert_eq!(
            why(&add(&wemby, Some(&hurt), &full())).unwrap(),
            "Your roster is full, and dropping Kawhi Leonard from IR frees no spot."
        );
        assert_eq!(why(&add(&wemby, Some(&hurt), &board(roster()))), None);
    }

    #[test]
    fn what_holds_the_drop_holds_the_add() {
        let (wemby, murray, today) = (named(90, "Victor Wembanyama"), named(4, "Keegan Murray"), full());
        let why = |holds: Holds| add_refusal(&add(&wemby, Some(&murray), &today), &holds).unwrap();
        let four = BTreeSet::from([4]);
        assert_eq!(
            why(Holds { protected: four.clone(), ..Default::default() }),
            "Keegan Murray is protected: unprotect him to drop him."
        );
        assert_eq!(
            why(Holds { lane_holders: four, ..Default::default() }),
            "A stream lane is streaming his spot: stop it to drop him."
        );
        assert_eq!(
            why(waiting(named(50, "Toumani Camara"), Some(4))),
            "Keegan Murray is already being dropped for Toumani Camara on Thu."
        );
    }

    #[test]
    fn a_scheduled_add_waits_out_waivers_and_is_not_made_twice() {
        let (wemby, murray, today) = (named(90, "Victor Wembanyama"), named(4, "Keegan Murray"), full());
        let now = Add { on_waivers: true, ..add(&wemby, Some(&murray), &today) };
        assert_eq!(add_refusal(&now, &Holds::default()).unwrap(), "Victor Wembanyama is on waivers.");
        let later = Add { scheduled: true, ..now };
        assert_eq!(add_refusal(&later, &Holds::default()), None);
        assert_eq!(
            add_refusal(&later, &waiting(wemby.clone(), None)).unwrap(),
            "Victor Wembanyama is already scheduled for Thu."
        );
        // Outside the week on screen a weekday would name the wrong day.
        let next_week = Holds { week: Some((november(2), november(8))), ..waiting(wemby.clone(), None) };
        assert_eq!(add_refusal(&later, &next_week).unwrap(), "Victor Wembanyama is already scheduled for 11/12.");
    }

    #[test]
    fn a_locked_drop_holds_an_add_made_before_the_first_tip() {
        let (wemby, bane, today) = (named(90, "Victor Wembanyama"), named(2, "Desmond Bane"), full());
        let now = add(&wemby, Some(&bane), &today);
        assert_eq!(add_refusal(&now, &Holds::default()).unwrap(), "Desmond Bane is locked until his game ends.");
        assert_eq!(add_refusal(&Add { after_tip: true, ..now }, &Holds::default()), None);
        let gone = named(77, "Nobody");
        let missing = add(&wemby, Some(&gone), &today);
        assert_eq!(add_refusal(&missing, &Holds::default()).unwrap(), "Nobody isn't on today's roster.");
    }

    #[test]
    fn a_team_that_is_not_on_espn_says_so() {
        let wemby = named(90, "Victor Wembanyama");
        let empty = LineupState::default();
        let none = Add { board: None, ..add(&wemby, None, &empty) };
        let why = |a: &Add| add_refusal(a, &Holds::default()).unwrap();
        assert_eq!(why(&none), "Add and drop from here need an ESPN team.");
        assert_eq!(why(&Add { scheduled: true, ..none }), "Scheduling a pickup needs an ESPN team.");
    }
}
